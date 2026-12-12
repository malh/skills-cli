use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Padding, Paragraph, StatefulWidget, Widget};

use super::{
    modal_hint_line, prewrap_plain_lines, render_backdrop_scrim, render_vertical_scrollbar_buf,
    workspace_issue_count,
};
use crate::tui::app::{ActivityEntry, ActivityKind, DrawerTab, HoveredPane, ModalState, TuiApp};
use crate::tui::markdown::display_width;
use crate::tui::theme::Theme;
use crate::tui::worker::ErrorRecord;

struct DiagnosticsDrawer<'a> {
    drawer_tab: DrawerTab,
    hovered_drawer: bool,
    resize_active: bool,
    hovered_tab: Option<DrawerTab>,
    diag_record: Option<&'a ErrorRecord>,
    diag_count: usize,
    activity_log: &'a [ActivityEntry],
    theme: Theme,
}

struct DiagnosticsDrawerState {
    error_scroll: u16,
    max_error_scroll: u16,
    drawer_tabs: Vec<(Rect, DrawerTab)>,
}

impl StatefulWidget for DiagnosticsDrawer<'_> {
    type State = DiagnosticsDrawerState;

    fn render(self, drawer: Rect, buf: &mut Buffer, state: &mut Self::State) {
        let theme = self.theme;
        let has_diag = self.diag_record.is_some();
        let activity_count = self.activity_log.len();

        Clear.render(drawer, buf);

        let diag_tab_style = if self.hovered_tab == Some(DrawerTab::Diagnostics) {
            theme.tab_hover()
        } else if self.drawer_tab == DrawerTab::Diagnostics {
            if has_diag {
                theme.badge_error()
            } else {
                theme.file_tab_active()
            }
        } else {
            theme.file_tab_inactive()
        };
        let act_tab_style = if self.hovered_tab == Some(DrawerTab::Activity) {
            theme.tab_hover()
        } else if self.drawer_tab == DrawerTab::Activity {
            theme.file_tab_active()
        } else {
            theme.file_tab_inactive()
        };

        let diag_label = if theme.no_color {
            let m = if self.drawer_tab == DrawerTab::Diagnostics {
                "▸ "
            } else {
                ""
            };
            format!("{m}Diagnostics ({})", self.diag_count)
        } else {
            format!(" Diagnostics ({}) ", self.diag_count)
        };
        let act_label = if theme.no_color {
            let m = if self.drawer_tab == DrawerTab::Activity {
                "▸ "
            } else {
                ""
            };
            format!("{m}Activity Log ({activity_count})")
        } else {
            format!(" Activity Log ({activity_count}) ")
        };

        state.drawer_tabs.clear();
        let diag_x = drawer.x.saturating_add(2);
        let diag_w = u16::try_from(display_width(&diag_label)).unwrap_or(0);
        if diag_x.saturating_add(diag_w) < drawer.x.saturating_add(drawer.width) {
            state.drawer_tabs.push((
                Rect::new(diag_x, drawer.y, diag_w, 1),
                DrawerTab::Diagnostics,
            ));
        }
        let act_x = diag_x.saturating_add(diag_w).saturating_add(1);
        let act_w = u16::try_from(display_width(&act_label)).unwrap_or(0);
        if act_x.saturating_add(act_w) < drawer.x.saturating_add(drawer.width) {
            state
                .drawer_tabs
                .push((Rect::new(act_x, drawer.y, act_w, 1), DrawerTab::Activity));
        }

        let title_line = Line::from(vec![
            Span::raw(" "),
            Span::styled(diag_label, diag_tab_style),
            Span::raw(" "),
            Span::styled(act_label, act_tab_style),
            Span::raw(" "),
        ]);

        let border_is_err = self.drawer_tab == DrawerTab::Diagnostics && has_diag;
        let border_style = if border_is_err {
            theme.error_border()
        } else {
            theme.pane_border_interactive(true, self.hovered_drawer)
        };

        let footer_hints = modal_hint_line(
            &[
                ("Tab", "switch"),
                ("j/k", "scroll"),
                ("+/-", "height"),
                ("x", "dismiss"),
                ("e/Esc", "close"),
            ],
            theme,
        );

        let block = Block::default()
            .borders(Borders::ALL)
            .padding(Padding::horizontal(1))
            .border_type(theme.pane_border_type(true))
            .border_style(border_style)
            .title(title_line)
            .title_bottom(footer_hints.right_aligned());
        let inner = block.inner(drawer);

        let mut lines: Vec<Line<'static>> = Vec::new();
        match self.drawer_tab {
            DrawerTab::Diagnostics => {
                if let Some(record) = self.diag_record {
                    let heading = match &record.code {
                        Some(code) => format!(" ✗ {} ({code}) ", record.title),
                        None => format!(" ✗ {} ", record.title),
                    };
                    lines.push(Line::from(Span::styled(heading, theme.badge_error())));
                    lines.push(Line::from(""));
                    for l in record.detail.lines() {
                        lines.push(Line::from(l.to_string()));
                    }
                    if let Some(help) = &record.help
                        && !record.detail.contains(help)
                    {
                        lines.push(Line::from(""));
                        lines.push(Line::from(vec![
                            Span::styled("help: ", theme.accent_bold()),
                            Span::raw(help.clone()),
                        ]));
                    }
                } else {
                    lines.push(Line::from(Span::styled(
                        "✓ No active errors or workspace diagnostics.",
                        theme.ok_bold(),
                    )));
                    lines.push(Line::from(Span::styled(
                        "Press Tab to inspect timestamped worker outcomes in the Activity Log.",
                        theme.muted(),
                    )));
                }
            }
            DrawerTab::Activity => {
                if self.activity_log.is_empty() {
                    lines.push(Line::from(Span::styled(
                        "No worker actions recorded yet in this session.",
                        theme.muted(),
                    )));
                } else {
                    for (idx, entry) in self.activity_log.iter().rev().enumerate() {
                        if idx > 0 {
                            lines.push(Line::from(""));
                        }
                        let (glyph, style) = match entry.kind {
                            ActivityKind::Success => ("✓", theme.ok_bold()),
                            ActivityKind::Info => ("●", theme.accent_bold()),
                            ActivityKind::Error => ("✗", theme.error_bold()),
                        };
                        let mut row = vec![
                            Span::styled(format!("{} ", entry.timestamp), theme.muted()),
                            Span::styled(format!("{glyph} "), style),
                            Span::styled(entry.summary.clone(), style),
                        ];
                        if let Some(err) = &entry.error
                            && let Some(code) = &err.code
                        {
                            row.push(Span::styled(format!(" ({code})"), theme.muted()));
                        }
                        lines.push(Line::from(row));

                        if let Some(err) = &entry.error {
                            for detail_line in err.detail.lines() {
                                lines.push(Line::from(vec![
                                    Span::styled("  │ ", theme.chrome()),
                                    Span::raw(detail_line.to_string()),
                                ]));
                            }
                            if let Some(help) = &err.help
                                && !err.detail.contains(help)
                            {
                                lines.push(Line::from(vec![
                                    Span::styled("  │ ", theme.chrome()),
                                    Span::styled("help: ", theme.accent_bold()),
                                    Span::raw(help.clone()),
                                ]));
                            }
                        }
                    }
                }
            }
        }

        let prewrapped = prewrap_plain_lines(&lines, usize::from(inner.width));
        let total_lines = u16::try_from(prewrapped.len()).unwrap_or(u16::MAX);
        state.max_error_scroll = total_lines.saturating_sub(inner.height);
        state.error_scroll = state.error_scroll.min(state.max_error_scroll);

        Paragraph::new(prewrapped)
            .scroll((state.error_scroll, 0))
            .block(block)
            .render(drawer, buf);

        // Render tactile top-border resize handle grip away from the left tab chips.
        if drawer.width >= 20 {
            let grip_x = drawer.x + (drawer.width * 2) / 3;
            let grip_style = theme.split_handle(self.resize_active);
            for dx in [0u16, 2, 4] {
                let gx = grip_x.saturating_add(dx);
                if gx + 2 < drawer.x + drawer.width && buf[(gx, drawer.y)].symbol() == "─" {
                    buf[(gx, drawer.y)].set_symbol(if self.resize_active { "━" } else { "⋯" });
                    buf[(gx, drawer.y)].set_style(grip_style);
                }
            }
        }

        if total_lines > inner.height {
            let (track, thumb) = if border_is_err {
                (theme.error_scrollbar_track(), theme.error_scrollbar_thumb())
            } else {
                (theme.scrollbar_track(true), theme.scrollbar_thumb(true))
            };
            render_vertical_scrollbar_buf(
                drawer,
                buf,
                usize::from(state.max_error_scroll) + 1,
                usize::from(state.error_scroll),
                track,
                thumb,
            );
        }
    }
}

pub(crate) fn render_error_drawer(frame: &mut Frame<'_>, body_area: Rect, app: &mut TuiApp) {
    let diag_record = app.diagnostic_error_for_drawer();
    let diag_count = usize::from(app.last_error.is_some()) + workspace_issue_count(&app.report);

    let default_h = (body_area.height.saturating_mul(58) / 100).clamp(8, 17);
    let drawer_h = app
        .drawer_height_rows
        .unwrap_or(default_h)
        .clamp(6.min(body_area.height), body_area.height);
    let drawer = Rect::new(
        body_area.x,
        body_area.y + body_area.height.saturating_sub(drawer_h),
        body_area.width,
        drawer_h,
    );
    app.regions.error_drawer = Some(drawer);
    app.regions.drawer_resize_handle = Some(Rect::new(
        drawer.x + 1,
        drawer.y,
        drawer.width.saturating_sub(2),
        1,
    ));

    if matches!(app.modal, ModalState::None) {
        render_backdrop_scrim(body_area, drawer, frame.buffer_mut(), app.theme);
    }

    let mut state = DiagnosticsDrawerState {
        error_scroll: app.error_scroll,
        max_error_scroll: app.max_error_scroll,
        drawer_tabs: std::mem::take(&mut app.regions.drawer_tabs),
    };
    frame.render_stateful_widget(
        DiagnosticsDrawer {
            drawer_tab: app.drawer_tab,
            hovered_drawer: app.hovered_pane == Some(HoveredPane::Drawer),
            resize_active: app.hovered_pane == Some(HoveredPane::DrawerResizeHandle)
                || app.dragging_drawer,
            hovered_tab: app.hovered_drawer_tab,
            diag_record: diag_record.as_ref(),
            diag_count,
            activity_log: &app.activity_log,
            theme: app.theme,
        },
        drawer,
        &mut state,
    );
    app.error_scroll = state.error_scroll;
    app.max_error_scroll = state.max_error_scroll;
    app.regions.drawer_tabs = state.drawer_tabs;
}
