use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use console::style;
use log::{Level, LevelFilter, Metadata, Record};

use crate::env;

static TERM_LEVEL: AtomicUsize = AtomicUsize::new(LevelFilter::Warn as usize);
static TUI_ACTIVE: AtomicBool = AtomicBool::new(false);

fn usize_to_level_filter(n: usize) -> LevelFilter {
    match n {
        0 => LevelFilter::Off,
        1 => LevelFilter::Error,
        2 => LevelFilter::Warn,
        3 => LevelFilter::Info,
        4 => LevelFilter::Debug,
        5 => LevelFilter::Trace,
        _ => LevelFilter::Warn,
    }
}

fn load_term_level() -> LevelFilter {
    usize_to_level_filter(TERM_LEVEL.load(Ordering::Relaxed))
}

struct Logger;

static LOGGER: Logger = Logger;

impl log::Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= load_term_level()
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) || TUI_ACTIVE.load(Ordering::Relaxed) {
            return;
        }
        let level = load_term_level();
        let label = match record.level() {
            Level::Error => style("ERROR").red().bold().for_stderr().to_string(),
            Level::Warn => style("WARN").yellow().bold().for_stderr().to_string(),
            Level::Info => style("INFO").cyan().for_stderr().to_string(),
            Level::Debug => style("DEBUG").magenta().for_stderr().to_string(),
            Level::Trace => style("TRACE").dim().for_stderr().to_string(),
        };
        match level {
            LevelFilter::Trace => {
                let target = style(format!("[{}]", record.target()))
                    .dim()
                    .for_stderr()
                    .to_string();
                eprintln!("{label} {target} {}", record.args());
            }
            LevelFilter::Debug => {
                eprintln!("{label} {}", record.args());
            }
            _ => {
                let prefix = match record.level() {
                    Level::Error => style("skills").red().for_stderr().to_string(),
                    Level::Warn => style("skills").yellow().for_stderr().to_string(),
                    _ => style("skills").dim().for_stderr().to_string(),
                };
                match record.level() {
                    Level::Info => eprintln!("{prefix} {}", record.args()),
                    _ => eprintln!("{prefix} {label} {}", record.args()),
                }
            }
        }
    }

    fn flush(&self) {}
}

/// Initializes the global logger using `SKILLS_LOG` / `RUST_LOG` defaults.
pub fn init() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let level = *env::SKILLS_LOG;
        TERM_LEVEL.store(level as usize, Ordering::Relaxed);
        let _ = log::set_logger(&LOGGER).map(|()| log::set_max_level(level));
    });
}

/// Updates the active terminal log level after CLI flags are parsed.
pub fn set_level(level: LevelFilter) {
    TERM_LEVEL.store(level as usize, Ordering::Relaxed);
    log::set_max_level(level);
}

/// Suppresses direct stderr log lines while the fullscreen TUI holds raw mode.
pub(crate) fn set_tui_active(active: bool) {
    TUI_ACTIVE.store(active, Ordering::Relaxed);
}
