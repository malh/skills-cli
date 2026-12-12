use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, StatefulWidget, Widget};

use super::truncate_right;
use crate::tui::app::{
    ActiveJob, ActiveView, FooterAction, FooterButton, PaletteAction, PaneFocus, TuiApp,
};
use crate::tui::markdown::display_width;
use crate::tui::theme::Theme;

pub(crate) struct FooterBar<'a> {
    active_view: ActiveView,
    discover_search_focused: bool,
    discover_status: Option<String>,
    active_job: Option<&'a ActiveJob>,
    status_message: &'a str,
    status_is_error: bool,
    has_diagnostics: bool,
    has_activity: bool,
    search_active: bool,
    preview_search_active: bool,
    error_drawer_open: bool,
    repos_empty: bool,
    focus: PaneFocus,
    has_selected_skill: bool,
    has_multiple_files: bool,
    hovered_footer_button: Option<usize>,
    hovered_status_row: bool,
    theme: Theme,
}

impl<'a> FooterBar<'a> {
    pub(crate) fn new(app: &'a TuiApp) -> Self {
        let discover_status = (app.active_view == ActiveView::Discover).then(|| {
            if let Some(installing) = &app.discover.installing {
                installing.clone()
            } else if app.offline_mode {
                "Offline mode — press Enter or click [Go online] to browse registries".to_string()
            } else if app.discover.searching {
                format!(
                    "Searching {} ({})...",
                    app.discover.source.label(),
                    app.discover.feed.label()
                )
            } else if !app.discover.query.is_empty() {
                let kind = if app.discover.showing_remote_results {
                    "results"
                } else {
                    "fuzzy matches"
                };
                format!(
                    "{} {kind} for \"{}\" ({})",
                    app.discover.results.len(),
                    app.discover.query.value.trim(),
                    app.discover.source.label()
                )
            } else {
                format!(
                    "{} · {} skill(s) ({})",
                    app.discover.feed.label(),
                    app.discover.results.len(),
                    app.discover.source.label()
                )
            }
        });
        Self {
            active_view: app.active_view,
            discover_search_focused: app.discover.search_focused,
            discover_status,
            active_job: app.active_job.as_ref(),
            status_message: &app.status_message,
            status_is_error: app.status_is_error,
            has_diagnostics: app.has_diagnostics(),
            has_activity: !app.activity_log.is_empty(),
            search_active: app.search_active,
            preview_search_active: app.preview_search_active,
            error_drawer_open: app.error_drawer_open,
            repos_empty: app.report.repos.is_empty(),
            focus: app.focus,
            has_selected_skill: app.selected_skill().is_some(),
            has_multiple_files: app.skill_files.len() > 1,
            hovered_footer_button: app.hovered_footer_button,
            hovered_status_row: app.hovered_status_row,
            theme: app.theme,
        }
    }
}

#[derive(Default)]
pub(crate) struct FooterState {
    pub(crate) status_row: Rect,
    pub(crate) footer_buttons: Vec<FooterButton>,
}

impl StatefulWidget for FooterBar<'_> {
    type State = FooterState;

    fn render(self, area: Rect, buf: &mut Buffer, state: &mut Self::State) {
        let theme = self.theme;
        let [status_row, buttons_row] = area.layout(&Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
        ]));

        state.status_row = status_row;

        // Row 0: Live shimmer spinner / status toast / error alert with [e] drawer affordance
        let mut status_spans = Vec::new();
        if let Some(job) = self.active_job {
            let label = format!(" {} {}", job.spinner_frame(), job.label);
            status_spans.extend(theme.shimmer_spans(&label, job.tick));
        } else if self.status_is_error {
            let hint = " [e: error details] ";
            let max_msg = usize::from(area.width)
                .saturating_sub(display_width(hint) + 6)
                .max(12);
            status_spans.push(Span::raw(" "));
            status_spans.push(Span::styled(" ✗ ", theme.badge_error()));
            status_spans.push(Span::raw(" "));
            status_spans.push(Span::styled(
                truncate_right(self.status_message, max_msg),
                theme.error_bold(),
            ));
            status_spans.push(Span::raw("  "));
            status_spans.push(Span::styled(hint, theme.badge_warn()));
        } else if let Some(disc_msg) = &self.discover_status {
            let max_msg = usize::from(area.width).saturating_sub(5).max(12);
            status_spans.push(Span::styled(" ● ", theme.accent_bold()));
            status_spans.push(Span::styled(
                truncate_right(disc_msg, max_msg),
                theme.surface_text(self.hovered_status_row),
            ));
        } else {
            let hint = if self.has_diagnostics {
                " [e: issues] "
            } else if self.has_activity && area.width >= 96 {
                " [e: log] "
            } else {
                ""
            };
            let max_msg = usize::from(area.width)
                .saturating_sub(display_width(hint) + 5)
                .max(12);
            let dot_style = if self.has_diagnostics {
                theme.warn_bold()
            } else {
                theme.ok_bold()
            };
            status_spans.push(Span::styled(" ● ", dot_style));
            status_spans.push(Span::styled(
                truncate_right(self.status_message, max_msg),
                theme.surface_text(self.hovered_status_row),
            ));
            if !hint.is_empty() {
                status_spans.push(Span::raw("  "));
                status_spans.push(Span::styled(
                    hint,
                    if self.has_diagnostics {
                        theme.badge_warn()
                    } else {
                        theme.badge_muted()
                    },
                ));
            }
        }
        let mut status_widget = Paragraph::new(Line::from(status_spans));
        if self.hovered_status_row {
            status_widget = status_widget.style(theme.status_row_hover());
        }
        status_widget.render(status_row, buf);

        // Row 1: Balanced, uncluttered keycap pills + clean typographic labels with hover lift
        state.footer_buttons.clear();
        let compact = area.width < 96;
        let buttons = self.contextual_buttons(compact);
        let gap_cols = if compact { 1usize } else { 2usize };

        let mut key_spans = vec![Span::raw(" ")];
        let mut used = 1usize;
        let limit = usize::from(area.width);

        for (idx, (k, desc, action)) in buttons.iter().enumerate() {
            let gap = if idx > 0 { gap_cols } else { 0 };
            let key_part = format!(" {k} ");
            let label_part = format!(" {desc}");
            let btn_w = display_width(&key_part) + display_width(&label_part);
            if used + gap + btn_w > limit {
                break;
            }
            if gap > 0 {
                key_spans.push(Span::raw(" ".repeat(gap)));
                used += gap;
            }
            if let Some(act) = *action
                && let (Ok(x), Ok(w)) = (
                    u16::try_from(usize::from(buttons_row.x) + used),
                    u16::try_from(btn_w),
                )
            {
                let btn_idx = state.footer_buttons.len();
                let hovered = self.hovered_footer_button == Some(btn_idx);
                state.footer_buttons.push(FooterButton {
                    rect: Rect::new(x, buttons_row.y, w, 1),
                    action: act,
                });
                key_spans.push(Span::styled(
                    key_part,
                    if hovered {
                        theme.button_key_hover()
                    } else {
                        theme.button_key()
                    },
                ));
                key_spans.push(Span::styled(
                    if hovered {
                        format!(" {desc}")
                    } else {
                        label_part
                    },
                    if hovered {
                        theme.button_label_hover()
                    } else {
                        theme.button_label()
                    },
                ));
            } else {
                key_spans.push(Span::styled(key_part, theme.button_key()));
                key_spans.push(Span::styled(label_part, theme.button_label()));
            }
            used += btn_w;
        }

        Paragraph::new(Line::from(key_spans)).render(buttons_row, buf);
    }
}

impl FooterBar<'_> {
    fn contextual_buttons(
        &self,
        compact: bool,
    ) -> &'static [(&'static str, &'static str, Option<FooterAction>)] {
        if self.active_view == ActiveView::Discover {
            if self.discover_search_focused {
                return &[
                    ("Enter", "Search", None),
                    ("Tab", "Source", Some(FooterAction::DiscoverCycleSource)),
                    ("Esc", "Browse", None),
                    ("Ctrl-U", "Clear", Some(FooterAction::ClearSearch)),
                ];
            }
            return &[
                ("/", "Search", Some(FooterAction::DiscoverFocusSearch)),
                ("f", "Feed", Some(FooterAction::DiscoverCycleFeed)),
                ("Tab", "Source", Some(FooterAction::DiscoverCycleSource)),
                (
                    "S",
                    "Scope",
                    Some(FooterAction::Palette(PaletteAction::ToggleScope)),
                ),
                ("i", "Install", Some(FooterAction::DiscoverInstall)),
                ("a", "Customize", Some(FooterAction::DiscoverCustomize)),
                ("o", "Open", Some(FooterAction::DiscoverOpenUrl)),
                (
                    "1",
                    "Installed",
                    Some(FooterAction::Palette(PaletteAction::ShowInstalled)),
                ),
                (":", "Cmds", Some(FooterAction::OpenCommandPalette)),
                (
                    "?",
                    "Help",
                    Some(FooterAction::Palette(PaletteAction::ShowHelp)),
                ),
                (
                    "q",
                    "Quit",
                    Some(FooterAction::Palette(PaletteAction::Quit)),
                ),
            ];
        }
        if self.search_active || self.preview_search_active {
            &[
                ("Enter", "Apply", None),
                ("Esc", "Clear", Some(FooterAction::ClearSearch)),
            ]
        } else if self.error_drawer_open {
            &[
                ("Tab", "Switch", Some(FooterAction::SwitchDrawerTab)),
                ("x", "Dismiss", Some(FooterAction::DismissError)),
                ("e", "Close", Some(FooterAction::CloseDrawer)),
            ]
        } else if self.repos_empty {
            &[
                (
                    "2",
                    "Discover",
                    Some(FooterAction::Palette(PaletteAction::DiscoverSkills)),
                ),
                (
                    "a",
                    "Add",
                    Some(FooterAction::Palette(PaletteAction::AddRepository)),
                ),
                (
                    "I",
                    "Init",
                    Some(FooterAction::Palette(PaletteAction::InitProject)),
                ),
                (
                    "i",
                    "Install",
                    Some(FooterAction::Palette(PaletteAction::InstallSkills)),
                ),
                (":", "Cmds", Some(FooterAction::OpenCommandPalette)),
                (
                    "?",
                    "Help",
                    Some(FooterAction::Palette(PaletteAction::ShowHelp)),
                ),
                (
                    "q",
                    "Quit",
                    Some(FooterAction::Palette(PaletteAction::Quit)),
                ),
            ]
        } else if self.focus == PaneFocus::Preview && self.has_multiple_files {
            &[
                (
                    "p",
                    "Files",
                    Some(FooterAction::Palette(PaletteAction::BrowseSkillFiles)),
                ),
                (
                    "o",
                    "Read",
                    Some(FooterAction::Palette(PaletteAction::OpenReader)),
                ),
                (
                    "v",
                    "Edit",
                    Some(FooterAction::Palette(PaletteAction::OpenInEditor)),
                ),
                (
                    "y",
                    "Copy",
                    Some(FooterAction::Palette(PaletteAction::CopyPath)),
                ),
                (
                    "/",
                    "Find",
                    Some(FooterAction::Palette(PaletteAction::SearchDocument)),
                ),
                (
                    "Tab",
                    "Tree",
                    Some(FooterAction::Palette(PaletteAction::TogglePaneFocus)),
                ),
                (":", "Cmds", Some(FooterAction::OpenCommandPalette)),
                (
                    "?",
                    "Help",
                    Some(FooterAction::Palette(PaletteAction::ShowHelp)),
                ),
                (
                    "q",
                    "Quit",
                    Some(FooterAction::Palette(PaletteAction::Quit)),
                ),
            ]
        } else if self.focus == PaneFocus::Preview {
            &[
                (
                    "o",
                    "Read",
                    Some(FooterAction::Palette(PaletteAction::OpenReader)),
                ),
                (
                    "v",
                    "Edit",
                    Some(FooterAction::Palette(PaletteAction::OpenInEditor)),
                ),
                (
                    "y",
                    "Copy",
                    Some(FooterAction::Palette(PaletteAction::CopyPath)),
                ),
                (
                    "/",
                    "Find",
                    Some(FooterAction::Palette(PaletteAction::SearchDocument)),
                ),
                (
                    "Tab",
                    "Tree",
                    Some(FooterAction::Palette(PaletteAction::TogglePaneFocus)),
                ),
                (":", "Cmds", Some(FooterAction::OpenCommandPalette)),
                (
                    "?",
                    "Help",
                    Some(FooterAction::Palette(PaletteAction::ShowHelp)),
                ),
                (
                    "q",
                    "Quit",
                    Some(FooterAction::Palette(PaletteAction::Quit)),
                ),
            ]
        } else if self.has_selected_skill && self.has_multiple_files {
            if compact {
                &[
                    (
                        "p",
                        "Files",
                        Some(FooterAction::Palette(PaletteAction::BrowseSkillFiles)),
                    ),
                    (
                        "o",
                        "Read",
                        Some(FooterAction::Palette(PaletteAction::OpenReader)),
                    ),
                    (
                        "v",
                        "Edit",
                        Some(FooterAction::Palette(PaletteAction::OpenInEditor)),
                    ),
                    (
                        "u",
                        "Update",
                        Some(FooterAction::Palette(PaletteAction::UpdateSelected)),
                    ),
                    (
                        "/",
                        "Search",
                        Some(FooterAction::Palette(PaletteAction::SearchTree)),
                    ),
                    (":", "Cmds", Some(FooterAction::OpenCommandPalette)),
                    (
                        "?",
                        "Help",
                        Some(FooterAction::Palette(PaletteAction::ShowHelp)),
                    ),
                    (
                        "q",
                        "Quit",
                        Some(FooterAction::Palette(PaletteAction::Quit)),
                    ),
                ]
            } else {
                &[
                    (
                        "p",
                        "Files",
                        Some(FooterAction::Palette(PaletteAction::BrowseSkillFiles)),
                    ),
                    (
                        "o",
                        "Read",
                        Some(FooterAction::Palette(PaletteAction::OpenReader)),
                    ),
                    (
                        "v",
                        "Edit",
                        Some(FooterAction::Palette(PaletteAction::OpenInEditor)),
                    ),
                    (
                        "y",
                        "Copy",
                        Some(FooterAction::Palette(PaletteAction::CopyPath)),
                    ),
                    (
                        "u",
                        "Update",
                        Some(FooterAction::Palette(PaletteAction::UpdateSelected)),
                    ),
                    (
                        "d",
                        "Remove",
                        Some(FooterAction::Palette(PaletteAction::RemoveSelected)),
                    ),
                    (
                        "/",
                        "Search",
                        Some(FooterAction::Palette(PaletteAction::SearchTree)),
                    ),
                    (":", "Cmds", Some(FooterAction::OpenCommandPalette)),
                    (
                        "?",
                        "Help",
                        Some(FooterAction::Palette(PaletteAction::ShowHelp)),
                    ),
                    (
                        "q",
                        "Quit",
                        Some(FooterAction::Palette(PaletteAction::Quit)),
                    ),
                ]
            }
        } else if self.has_selected_skill {
            if compact {
                &[
                    (
                        "o",
                        "Read",
                        Some(FooterAction::Palette(PaletteAction::OpenReader)),
                    ),
                    (
                        "v",
                        "Edit",
                        Some(FooterAction::Palette(PaletteAction::OpenInEditor)),
                    ),
                    (
                        "u",
                        "Update",
                        Some(FooterAction::Palette(PaletteAction::UpdateSelected)),
                    ),
                    (
                        "d",
                        "Remove",
                        Some(FooterAction::Palette(PaletteAction::RemoveSelected)),
                    ),
                    (
                        "/",
                        "Search",
                        Some(FooterAction::Palette(PaletteAction::SearchTree)),
                    ),
                    (":", "Cmds", Some(FooterAction::OpenCommandPalette)),
                    (
                        "?",
                        "Help",
                        Some(FooterAction::Palette(PaletteAction::ShowHelp)),
                    ),
                    (
                        "q",
                        "Quit",
                        Some(FooterAction::Palette(PaletteAction::Quit)),
                    ),
                ]
            } else {
                &[
                    (
                        "o",
                        "Read",
                        Some(FooterAction::Palette(PaletteAction::OpenReader)),
                    ),
                    (
                        "v",
                        "Edit",
                        Some(FooterAction::Palette(PaletteAction::OpenInEditor)),
                    ),
                    (
                        "y",
                        "Copy",
                        Some(FooterAction::Palette(PaletteAction::CopyPath)),
                    ),
                    (
                        "O",
                        "URL",
                        Some(FooterAction::Palette(PaletteAction::OpenUpstreamUrl)),
                    ),
                    (
                        "u",
                        "Update",
                        Some(FooterAction::Palette(PaletteAction::UpdateSelected)),
                    ),
                    (
                        "d",
                        "Remove",
                        Some(FooterAction::Palette(PaletteAction::RemoveSelected)),
                    ),
                    (
                        "/",
                        "Search",
                        Some(FooterAction::Palette(PaletteAction::SearchTree)),
                    ),
                    (":", "Cmds", Some(FooterAction::OpenCommandPalette)),
                    (
                        "?",
                        "Help",
                        Some(FooterAction::Palette(PaletteAction::ShowHelp)),
                    ),
                    (
                        "q",
                        "Quit",
                        Some(FooterAction::Palette(PaletteAction::Quit)),
                    ),
                ]
            }
        } else if compact {
            &[
                (
                    "2",
                    "Discover",
                    Some(FooterAction::Palette(PaletteAction::DiscoverSkills)),
                ),
                (
                    "a",
                    "Add",
                    Some(FooterAction::Palette(PaletteAction::AddRepository)),
                ),
                (
                    "E",
                    "Edit",
                    Some(FooterAction::Palette(PaletteAction::EditRepository)),
                ),
                (
                    "u",
                    "Update",
                    Some(FooterAction::Palette(PaletteAction::UpdateSelected)),
                ),
                (
                    "i",
                    "Install",
                    Some(FooterAction::Palette(PaletteAction::InstallSkills)),
                ),
                (
                    "/",
                    "Search",
                    Some(FooterAction::Palette(PaletteAction::SearchTree)),
                ),
                (":", "Cmds", Some(FooterAction::OpenCommandPalette)),
                (
                    "?",
                    "Help",
                    Some(FooterAction::Palette(PaletteAction::ShowHelp)),
                ),
                (
                    "q",
                    "Quit",
                    Some(FooterAction::Palette(PaletteAction::Quit)),
                ),
            ]
        } else {
            &[
                (
                    "2",
                    "Discover",
                    Some(FooterAction::Palette(PaletteAction::DiscoverSkills)),
                ),
                (
                    "a",
                    "Add",
                    Some(FooterAction::Palette(PaletteAction::AddRepository)),
                ),
                (
                    "E",
                    "Edit",
                    Some(FooterAction::Palette(PaletteAction::EditRepository)),
                ),
                (
                    "u",
                    "Update",
                    Some(FooterAction::Palette(PaletteAction::UpdateSelected)),
                ),
                (
                    "i",
                    "Install",
                    Some(FooterAction::Palette(PaletteAction::InstallSkills)),
                ),
                (
                    "c",
                    "Check",
                    Some(FooterAction::Palette(PaletteAction::CheckUpstream)),
                ),
                (
                    "L",
                    "Link",
                    Some(FooterAction::Palette(PaletteAction::SyncLinks)),
                ),
                (
                    "d",
                    "Remove",
                    Some(FooterAction::Palette(PaletteAction::RemoveSelected)),
                ),
                ("Enter", "Fold", Some(FooterAction::ToggleFold)),
                (":", "Cmds", Some(FooterAction::OpenCommandPalette)),
                (
                    "?",
                    "Help",
                    Some(FooterAction::Palette(PaletteAction::ShowHelp)),
                ),
                (
                    "q",
                    "Quit",
                    Some(FooterAction::Palette(PaletteAction::Quit)),
                ),
            ]
        }
    }
}
