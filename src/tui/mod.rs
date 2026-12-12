use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ratatui::DefaultTerminal;
use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event};
use ratatui::crossterm::execute;

use crate::error::{Result, SkillsError};
use crate::types::InstallScope;

mod app;
mod input;
mod markdown;
mod theme;
mod widgets;
mod worker;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, Default)]
pub struct TuiOptions {
    pub offline: bool,
    pub no_color: bool,
}

static MOUSE_CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Installs a one-time panic hook layer on top of `ratatui::try_init()`'s hook
/// to also disable mouse capture and restore stderr logging when a panic occurs
/// while the TUI session is active (and not suspended for an external editor).
fn ensure_tui_panic_hook() {
    static HOOK_INSTALLED: Once = Once::new();
    HOOK_INSTALLED.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if MOUSE_CAPTURE_ACTIVE.swap(false, Ordering::SeqCst) {
                let _ = execute!(io::stdout(), DisableMouseCapture, Show);
                crate::logger::set_tui_active(false);
            }
            prev(info);
        }));
    });
}

struct TuiSession {
    terminal: DefaultTerminal,
    suspended: bool,
}

impl TuiSession {
    fn enter() -> Result<Self> {
        crate::logger::set_tui_active(true);
        let mut terminal = match ratatui::try_init() {
            Ok(term) => term,
            Err(err) => {
                crate::logger::set_tui_active(false);
                return Err(SkillsError::io("initializing ratatui terminal", err));
            }
        };
        ensure_tui_panic_hook();

        if let Err(err) = execute!(terminal.backend_mut(), EnableMouseCapture) {
            let _ = ratatui::try_restore();
            crate::logger::set_tui_active(false);
            return Err(SkillsError::io("enabling mouse capture", err));
        }
        MOUSE_CAPTURE_ACTIVE.store(true, Ordering::SeqCst);

        Ok(Self {
            terminal,
            suspended: false,
        })
    }

    fn suspend_for_editor(&mut self, path: &Path) -> Result<std::result::Result<(), String>> {
        self.suspended = true;
        MOUSE_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
        let _ = execute!(self.terminal.backend_mut(), DisableMouseCapture, Show);
        let _ = ratatui::try_restore();
        crate::logger::set_tui_active(false);

        let parts = crate::env::editor_command_parts();
        let bin = parts[0].as_str();
        let args = &parts[1..];

        let outcome = Command::new(bin)
            .args(args)
            .arg(path)
            .status()
            .map_err(|e| format!("{bin}: {e}"))
            .and_then(|status| {
                if status.success() {
                    Ok(())
                } else {
                    Err(format!("{bin} exited with {status}"))
                }
            });

        crate::logger::set_tui_active(true);
        self.terminal = match ratatui::try_init() {
            Ok(term) => term,
            Err(err) => {
                crate::logger::set_tui_active(false);
                return Err(SkillsError::io("restoring terminal after editor", err));
            }
        };
        if let Err(err) = execute!(self.terminal.backend_mut(), EnableMouseCapture) {
            let _ = ratatui::try_restore();
            crate::logger::set_tui_active(false);
            return Err(SkillsError::io("re-enabling mouse capture", err));
        }
        MOUSE_CAPTURE_ACTIVE.store(true, Ordering::SeqCst);
        self.suspended = false;

        Ok(outcome)
    }
}

impl Drop for TuiSession {
    fn drop(&mut self) {
        if !self.suspended {
            MOUSE_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
            let _ = execute!(self.terminal.backend_mut(), DisableMouseCapture);
            ratatui::restore();
        }
        crate::logger::set_tui_active(false);
    }
}

/// Runs the interactive Ratatui dashboard in the current terminal (Project scope).
pub fn run_tui(cwd: &Path, options: TuiOptions) -> Result<()> {
    let global_dir = crate::env::global_skills_dir();
    run_tui_with_scope(cwd, &global_dir, InstallScope::Project, options)
}

/// Runs the interactive Ratatui dashboard with explicit Project and Global workspace roots.
pub fn run_tui_with_scope(
    project_dir: &Path,
    global_dir: &Path,
    initial_scope: InstallScope,
    options: TuiOptions,
) -> Result<()> {
    let mut session = TuiSession::enter()?;
    let mut app = app::TuiApp::load_with_scope(project_dir, global_dir, initial_scope, options);
    let mut needs_redraw = true;

    while !app.should_quit {
        if app.poll_worker() || app.expire_toast_if_needed() {
            needs_redraw = true;
        }

        if needs_redraw {
            session
                .terminal
                .draw(|frame| widgets::draw(frame, &mut app))
                .map_err(|e| SkillsError::io("rendering TUI frame", e))?;
            needs_redraw = false;
        }

        let timeout = if app.is_busy() {
            Duration::from_millis(60)
        } else if app.has_active_toast() {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(250)
        };

        if event::poll(timeout).map_err(|e| SkillsError::io("polling terminal events", e))? {
            // Drain coalesced bursts (e.g. rapid mouse movement or wheel ticks) before redrawing.
            loop {
                match event::read().map_err(|e| SkillsError::io("reading terminal event", e))? {
                    Event::Key(key) => {
                        input::handle_key(&mut app, key);
                        needs_redraw = true;
                    }
                    Event::Mouse(mouse) => {
                        input::handle_mouse(&mut app, mouse);
                        needs_redraw = true;
                    }
                    Event::Resize(_, _) => {
                        needs_redraw = true;
                    }
                    _ => {}
                }
                if app.should_quit
                    || app.pending_editor_path.is_some()
                    || !event::poll(Duration::ZERO)
                        .map_err(|e| SkillsError::io("polling queued terminal events", e))?
                {
                    break;
                }
            }
        } else if app.is_busy() {
            app.tick_spinner();
            needs_redraw = true;
        }

        if let Some(path) = app.pending_editor_path.take() {
            let outcome = session.suspend_for_editor(&path)?;
            app.finish_editor_session(&path, outcome);
            needs_redraw = true;
        }
    }

    Ok(())
}
