use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
    StatefulWidget, Widget,
};

use super::app::{ActiveView, HoveredPane, ModalState, PaneFocus, TextInput, ToastKind, TuiApp};
use super::markdown::{DocCodeBlock, char_display_width, display_width};
use super::theme::Theme;
use crate::types::{CheckReport, SkillHealth};

mod discover;
mod drawer;
mod footer;
mod header;
mod inspector;
mod menubar;
mod modals;
mod repo_tree;

/// Renders the complete Ratatui dashboard frame via focused `Widget` / `StatefulWidget` components
/// and records mouse hit-test regions in `app.regions`.
pub(crate) fn draw(frame: &mut Frame<'_>, app: &mut TuiApp) {
    let area = frame.area();
    if area.width < 10 || area.height < 5 {
        return;
    }

    let (menubar_area, header_area, body_area, footer_area) =
        if app.active_view == ActiveView::Discover {
            if area.height >= 6 {
                let [menu, body, ftr] = area.layout(&Layout::vertical([
                    Constraint::Length(1),
                    Constraint::Fill(1),
                    Constraint::Length(2),
                ]));
                (Some(menu), None, body, ftr)
            } else {
                let [body, ftr] = area.layout(&Layout::vertical([
                    Constraint::Fill(1),
                    Constraint::Length(2),
                ]));
                (None, None, body, ftr)
            }
        } else if area.height >= 7 {
            let [menu, hdr, body, ftr] = area.layout(&Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Fill(1),
                Constraint::Length(2),
            ]));
            (Some(menu), Some(hdr), body, ftr)
        } else {
            let [hdr, body, ftr] = area.layout(&Layout::vertical([
                Constraint::Length(1),
                Constraint::Fill(1),
                Constraint::Length(2),
            ]));
            (None, Some(hdr), body, ftr)
        };

    let (menu_line, menu_popup) = menubar::build_menubar_widgets(app.active_view, area, app.theme);
    if let Some(menu_rect) = menubar_area {
        menubar::render_menubar_line(menu_line, menu_rect, frame.buffer_mut(), app);
    }

    app.regions.body_area = body_area;
    app.regions.header_buttons.clear();
    if let Some(hdr_rect) = header_area {
        let mut header_state = header::HeaderState {
            buttons: std::mem::take(&mut app.regions.header_buttons),
        };
        frame.render_stateful_widget(header::HeaderBar::new(app), hdr_rect, &mut header_state);
        app.regions.header_buttons = header_state.buttons;
    }

    app.regions.tree_outer = Rect::default();
    app.regions.tree_list_inner = Rect::default();
    app.regions.detail_outer = Rect::default();
    app.regions.skill_details_outer = None;
    app.regions.skill_details_split_handle = None;
    app.regions.skill_details_controls.clear();
    app.regions.preview_outer = Rect::default();
    app.regions.split_handle = Rect::default();
    app.regions.error_drawer = None;
    app.regions.drawer_resize_handle = None;
    app.regions.drawer_tabs.clear();
    app.regions.filter_buttons.clear();
    app.regions.file_tab_buttons.clear();
    app.regions.repo_skill_rows.clear();
    app.regions.inline_buttons.clear();
    app.regions.link_targets.clear();
    app.regions.modal_outer = None;
    app.regions.modal_targets.clear();
    app.regions.discover_targets.clear();

    let mut cursor: Option<(u16, u16)> = None;

    if app.active_view == ActiveView::Discover {
        if let Some(c) = discover::render_discover_view(frame, body_area, app) {
            cursor = Some(c);
        }
    } else {
        let is_stacked = body_area.width < 88;
        let [tree_area, detail_area] = if is_stacked {
            let tree_rows = if let Some(pct) = app.split_ratio_pct {
                let raw = u32::from(body_area.height) * u32::from(pct.clamp(22, 72)) / 100;
                u16::try_from(raw).unwrap_or(body_area.height / 2).clamp(
                    4.min(body_area.height),
                    body_area.height.saturating_sub(4).max(1),
                )
            } else {
                let tree_pct = if app.focus == PaneFocus::Tree { 46 } else { 36 };
                (body_area.height.saturating_mul(tree_pct) / 100).max(1)
            };
            body_area.layout(&Layout::vertical([
                Constraint::Length(tree_rows),
                Constraint::Fill(1),
            ]))
        } else {
            let tree_cols = if let Some(pct) = app.split_ratio_pct {
                let raw = u32::from(body_area.width) * u32::from(pct.clamp(22, 72)) / 100;
                u16::try_from(raw).unwrap_or(40).clamp(
                    22.min(body_area.width),
                    body_area.width.saturating_sub(26).max(1),
                )
            } else {
                (body_area.width.saturating_mul(38) / 100).clamp(34, 52)
            };
            body_area.layout(&Layout::horizontal([
                Constraint::Length(tree_cols),
                Constraint::Fill(1),
            ]))
        };

        app.regions.split_handle = if is_stacked {
            Rect::new(
                body_area.x.saturating_add(1),
                detail_area.y.saturating_sub(1),
                body_area.width.saturating_sub(2),
                2.min(body_area.height),
            )
        } else {
            Rect::new(
                tree_area
                    .x
                    .saturating_add(tree_area.width.saturating_sub(1)),
                body_area.y.saturating_add(1),
                2.min(body_area.width),
                body_area.height.saturating_sub(2),
            )
        };

        app.regions.tree_outer = tree_area;
        app.regions.detail_outer = detail_area;
        app.regions.preview_outer = detail_area;

        let mut tree_state = repo_tree::RepoTreeState {
            list_state: app.list_state,
            tree_list_inner: app.regions.tree_list_inner,
            tree_row_entries: std::mem::take(&mut app.regions.tree_row_entries),
            filter_buttons: std::mem::take(&mut app.regions.filter_buttons),
            cursor: None,
        };
        frame.render_stateful_widget(
            repo_tree::RepoTree {
                report: &app.report,
                entries: &app.entries,
                visible_repo_count: app.visible_repo_count,
                collapsed_repos: &app.collapsed_repos,
                expanded_skills: &app.expanded_skills,
                quick_filter: app.quick_filter,
                search_active: app.search_active,
                preview_search_active: app.preview_search_active,
                modal_open: !matches!(app.modal, ModalState::None) || app.menubar_focused,
                search_input: &app.search_input,
                has_manifest: app.has_manifest,
                focused: app.focus == PaneFocus::Tree,
                hovered_pane: app.hovered_pane == Some(HoveredPane::Tree),
                hovered_row: app.hovered_tree_row,
                hovered_filter: app.hovered_filter_button,
                theme: app.theme,
            },
            tree_area,
            &mut tree_state,
        );
        app.list_state = tree_state.list_state;
        app.regions.tree_list_inner = tree_state.tree_list_inner;
        app.regions.tree_row_entries = tree_state.tree_row_entries;
        app.regions.filter_buttons = tree_state.filter_buttons;
        if tree_state.cursor.is_some() {
            cursor = tree_state.cursor;
        }

        if let Some(c) = inspector::render_detail_pane(frame, detail_area, app) {
            cursor = Some(c);
        }

        render_split_sash(
            frame.buffer_mut(),
            body_area,
            tree_area,
            is_stacked,
            app.hovered_pane == Some(HoveredPane::SplitHandle) || app.dragging_split,
            app.effective_split_pct(),
            app.theme,
        );
    }

    if app.error_drawer_open {
        drawer::render_error_drawer(frame, body_area, app);
    }

    let mut footer_state = footer::FooterState {
        status_row: app.regions.status_row,
        footer_buttons: std::mem::take(&mut app.regions.footer_buttons),
    };
    frame.render_stateful_widget(footer::FooterBar::new(app), footer_area, &mut footer_state);
    app.regions.status_row = footer_state.status_row;
    app.regions.footer_buttons = footer_state.footer_buttons;

    if menubar_area.is_some() && app.menubar.popup_active() {
        frame.render_stateful_widget(menu_popup, Rect::default(), &mut app.menubar);
    }

    if let Some(modal_cursor) = modals::render_active_modal(frame, area, app) {
        cursor = Some(modal_cursor);
    }

    render_toast(frame.buffer_mut(), area, app);

    if let Some((cx, cy)) = cursor
        && cx < area.x.saturating_add(area.width)
        && cy < area.y.saturating_add(area.height)
    {
        frame.set_cursor_position((cx, cy));
    }
}

/// Computes the visible screen hitbox for a code block's `⎘ Copy` header chip.
pub(crate) fn code_copy_chip_rect(
    block: &DocCodeBlock,
    scroll_y: usize,
    content_rect: Rect,
) -> Option<Rect> {
    if block.copy_chip_width == 0 || content_rect.width == 0 || content_rect.height == 0 {
        return None;
    }
    let header_line = usize::from(block.header_line_idx);
    let vis_end = scroll_y.saturating_add(usize::from(content_rect.height));
    if header_line < scroll_y || header_line >= vis_end {
        return None;
    }
    let rel_y = header_line.saturating_sub(scroll_y);
    let row_y = content_rect.y.saturating_add(u16::try_from(rel_y).ok()?);
    let rx = content_rect.x.saturating_add(block.copy_chip_col);
    let max_x = content_rect.x.saturating_add(content_rect.width);
    if rx >= max_x {
        return None;
    }
    let rw = block.copy_chip_width.min(max_x.saturating_sub(rx));
    (rw > 0).then_some(Rect::new(rx, row_y, rw, 1))
}

/// Paints hover highlight or transient `✓ Copied` feedback directly onto a visible code block's
/// copy chip cells without invalidating the cached Markdown layout.
pub(crate) fn paint_code_copy_chip_feedback(
    rect: Rect,
    content_rect: Rect,
    buf: &mut Buffer,
    hovered: bool,
    recently_copied: bool,
    theme: Theme,
) {
    if recently_copied {
        let style = theme.badge_ok();
        let max_x = content_rect.x.saturating_add(content_rect.width);
        let (draw_x, label) = if rect.width >= 8
            && rect.x >= content_rect.x.saturating_add(2)
            && rect.x.saturating_sub(2).saturating_add(10) <= max_x
            && buf[(rect.x - 1, rect.y)].symbol() == "─"
            && buf[(rect.x - 2, rect.y)].symbol() == "─"
        {
            (rect.x - 2, " ✓ Copied ")
        } else if rect.width >= 8 {
            (rect.x, " ✓ Done ")
        } else if rect.width >= 3 {
            (rect.x, " ✓ ")
        } else {
            return;
        };
        let draw_w = u16::try_from(display_width(label))
            .unwrap_or(0)
            .min(max_x.saturating_sub(draw_x));
        if draw_w > 0 {
            Paragraph::new(Line::from(Span::styled(label, style)))
                .render(Rect::new(draw_x, rect.y, draw_w, 1), buf);
        }
        return;
    }

    if hovered {
        let hover_st = theme.inline_chip_hover();
        for hx in rect.x..rect.x.saturating_add(rect.width) {
            buf[(hx, rect.y)].set_style(hover_st);
        }
    }
}

/// Renders a floating transient toast notification in the bottom-right corner above the footer,
/// visible over both the split dashboard and fullscreen overlays.
fn render_toast(buf: &mut Buffer, area: Rect, app: &TuiApp) {
    let Some(toast) = &app.toast else {
        return;
    };
    if area.width < 20 || area.height < 6 {
        return;
    }

    let theme = app.theme;
    let (badge, badge_style, border_style, msg_style) = match toast.kind {
        ToastKind::Success => (
            " ✓ ",
            theme.badge_ok(),
            theme.toast_border_ok(),
            theme.toast_surface(),
        ),
        ToastKind::Error => (
            " ✗ ",
            theme.badge_error(),
            theme.toast_border_error(),
            theme.toast_surface().patch(theme.error_bold()),
        ),
    };

    let max_box_w = area.width.saturating_sub(4).clamp(16, 64);
    let badge_w = display_width(badge);
    let max_msg_w = usize::from(max_box_w)
        .saturating_sub(2 + 2 + badge_w + 1)
        .max(6);
    let msg_text = truncate_right(&toast.message, max_msg_w);
    let inner_w = 1 + badge_w + 1 + display_width(&msg_text) + 1;
    let toast_w = u16::try_from(inner_w + 2)
        .unwrap_or(max_box_w)
        .min(max_box_w);
    let toast_h = 3u16;

    let x = area
        .x
        .saturating_add(area.width.saturating_sub(toast_w + 2));
    let y = area
        .y
        .saturating_add(area.height.saturating_sub(2 + toast_h))
        .max(area.y.saturating_add(1));
    let toast_rect = Rect::new(x, y, toast_w, toast_h);

    Clear.render(toast_rect, buf);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(theme.pane_border_type(true))
        .border_style(border_style)
        .style(theme.toast_surface());
    let inner = block.inner(toast_rect);
    block.render(toast_rect, buf);

    if inner.width > 0 && inner.height > 0 {
        let line = Line::from(vec![
            Span::styled(" ", theme.toast_surface()),
            Span::styled(badge, badge_style),
            Span::styled(" ", theme.toast_surface()),
            Span::styled(msg_text, msg_style),
        ]);
        Paragraph::new(line)
            .style(theme.toast_surface())
            .render(inner, buf);
    }
}

/// Renders a subtle tactile resize grip on the split seam between panels (leaving `detail_area`'s
/// border intact) and pops a live ratio HUD pill (` ⟷ 38% │ 62% `) while hovered or dragged.
fn render_split_sash(
    buf: &mut Buffer,
    body_area: Rect,
    tree_area: Rect,
    is_stacked: bool,
    active: bool,
    pct: u16,
    theme: Theme,
) {
    let grip_style = theme.split_handle(active);
    if is_stacked {
        if tree_area.height < 2 || tree_area.width < 12 {
            return;
        }
        let seam_y = tree_area.y + tree_area.height - 1;
        let mid_x = tree_area.x + tree_area.width / 2;
        if active {
            let hud = format!(" ↕ {pct}% / {}% ", 100u16.saturating_sub(pct));
            let hud_w = u16::try_from(display_width(&hud)).unwrap_or(0);
            if hud_w + 4 <= tree_area.width {
                let hx = mid_x.saturating_sub(hud_w / 2);
                Paragraph::new(Line::from(Span::styled(hud, theme.split_hud())))
                    .render(Rect::new(hx, seam_y, hud_w, 1), buf);
                return;
            }
        }
        for dx in [0i16, -2, 2] {
            let gx = i32::from(mid_x) + i32::from(dx);
            if let Ok(x) = u16::try_from(gx)
                && x > tree_area.x
                && x + 1 < tree_area.x + tree_area.width
                && buf[(x, seam_y)].symbol() == "─"
            {
                buf[(x, seam_y)].set_symbol(if active { "━" } else { "⋯" });
                buf[(x, seam_y)].set_style(grip_style);
            }
        }
    } else {
        if tree_area.width < 4 || tree_area.height < 6 {
            return;
        }
        let seam_x = tree_area.x + tree_area.width - 1;
        let mid_y = tree_area.y + tree_area.height / 2;
        for dy in [-1i16, 0, 1] {
            let gy = i32::from(mid_y) + i32::from(dy);
            if let Ok(y) = u16::try_from(gy)
                && y > tree_area.y
                && y + 1 < tree_area.y + tree_area.height
                && buf[(seam_x, y)].symbol() == "│"
            {
                buf[(seam_x, y)].set_symbol(if active { "┃" } else { "⋮" });
                buf[(seam_x, y)].set_style(grip_style);
            }
        }
        if active {
            let hud = format!(" ⟷ {pct}%│{}% ", 100u16.saturating_sub(pct));
            let hud_w = u16::try_from(display_width(&hud)).unwrap_or(0);
            let max_x = body_area.x.saturating_add(body_area.width);
            let hx = seam_x.saturating_sub(hud_w / 2).max(body_area.x);
            if hx.saturating_add(hud_w) <= max_x {
                Paragraph::new(Line::from(Span::styled(hud, theme.split_hud())))
                    .render(Rect::new(hx, body_area.y, hud_w, 1), buf);
            }
        }
    }
}

pub(crate) fn format_human_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1}K", bytes as f64 / 1024.0)
    } else {
        format!("{:.1}M", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Dims backdrop cells outside `overlay` so floating modals and drawers visually pop off the
/// dashboard without painting an opaque full-screen fill (preserving light/dark legibility and
/// emitting zero foreground/background colors under `NO_COLOR`).
pub(crate) fn render_backdrop_scrim(area: Rect, overlay: Rect, buf: &mut Buffer, theme: Theme) {
    let scrim_fg = theme.scrim_fg();
    let ox_end = overlay.x.saturating_add(overlay.width);
    let oy_end = overlay.y.saturating_add(overlay.height);

    for y in area.y..area.y.saturating_add(area.height) {
        for x in area.x..area.x.saturating_add(area.width) {
            if x >= overlay.x && x < ox_end && y >= overlay.y && y < oy_end {
                continue;
            }
            let cell = &mut buf[(x, y)];
            cell.fg = scrim_fg;
            cell.bg = Color::Reset;
            cell.modifier.insert(Modifier::DIM);
            cell.modifier
                .remove(Modifier::BOLD | Modifier::REVERSED | Modifier::UNDERLINED);
        }
    }
}

/// Builds a unified bottom hint footer line (` ↑↓ select · Enter run · Esc close `) for modals.
pub(crate) fn modal_hint_line(hints: &[(&str, &str)], theme: Theme) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    for (idx, (k, label)) in hints.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" · ", theme.chrome()));
        }
        spans.push(Span::styled((*k).to_string(), theme.key_hint()));
        spans.push(Span::styled(format!(" {label}"), theme.muted()));
    }
    spans.push(Span::raw(" "));
    Line::from(spans)
}

pub(crate) fn workspace_issue_count(report: &CheckReport) -> usize {
    report
        .repos
        .iter()
        .flat_map(|r| r.skills.iter())
        .filter(|s| s.health != SkillHealth::Ok)
        .count()
        + report
            .repos
            .iter()
            .filter(|r| r.unlocked || r.remote_error.is_some())
            .count()
        + report.stale_links.len()
        + usize::from(report.link_error.is_some())
}

pub(crate) fn render_vertical_scrollbar_buf(
    area: Rect,
    buf: &mut Buffer,
    content_len: usize,
    position: usize,
    track_style: Style,
    thumb_style: Style,
) {
    if area.height <= 2 || content_len <= 1 {
        return;
    }
    let mut state = ScrollbarState::new(content_len).position(position);
    let sb_area = area.inner(Margin {
        vertical: 1,
        horizontal: 0,
    });
    Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .begin_symbol(None)
        .end_symbol(None)
        .track_symbol(Some("│"))
        .track_style(track_style)
        .thumb_symbol("┃")
        .thumb_style(thumb_style)
        .render(sb_area, buf, &mut state);
}

pub(crate) fn kv_line<'a>(label: &'a str, value: &str, theme: Theme) -> Line<'a> {
    Line::from(vec![
        Span::styled(format!("{label}: "), theme.kv_label()),
        Span::raw(value.to_string()),
    ])
}

pub(crate) fn styled_text_with_matches(
    text: &str,
    match_indices: &[usize],
    base_style: Style,
    theme: Theme,
    max_cols: usize,
) -> (Vec<Span<'static>>, usize) {
    let chars: Vec<(char, usize)> = text.chars().map(|c| (c, char_display_width(c))).collect();
    let total_w: usize = chars.iter().map(|&(_, w)| w).sum();
    let truncated = total_w > max_cols;
    let budget = if truncated {
        max_cols.saturating_sub(1)
    } else {
        max_cols
    };

    let mut spans = Vec::new();
    let mut current = String::new();
    let mut current_matched = false;
    let mut used_w = 0usize;
    let mut first = true;

    for (idx, &(ch, cw)) in chars.iter().enumerate() {
        if used_w + cw > budget {
            break;
        }
        let is_match = match_indices.binary_search(&idx).is_ok();
        if first {
            first = false;
            current_matched = is_match;
            current.push(ch);
        } else if is_match == current_matched {
            current.push(ch);
        } else {
            let style = if current_matched {
                base_style.patch(theme.search_match())
            } else {
                base_style
            };
            spans.push(Span::styled(std::mem::take(&mut current), style));
            current_matched = is_match;
            current.push(ch);
        }
        used_w += cw;
    }

    if !current.is_empty() {
        let style = if current_matched {
            base_style.patch(theme.search_match())
        } else {
            base_style
        };
        spans.push(Span::styled(current, style));
    }

    if truncated && max_cols > 0 {
        spans.push(Span::styled("…".to_string(), theme.muted()));
        used_w += 1;
    }

    (spans, used_w)
}

/// Pre-wraps styled lines cleanly to `max_width` so scroll height equals `lines.len()` exactly.
pub(crate) fn prewrap_plain_lines(lines: &[Line<'_>], max_width: usize) -> Vec<Line<'static>> {
    if max_width == 0 {
        return lines
            .iter()
            .map(|l| {
                Line::from(
                    l.spans
                        .iter()
                        .map(|s| Span::styled(s.content.to_string(), s.style))
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
    }

    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        if line.width() <= max_width {
            out.push(Line::from(
                line.spans
                    .iter()
                    .map(|s| Span::styled(s.content.to_string(), s.style))
                    .collect::<Vec<_>>(),
            ));
            continue;
        }

        let mut cur_spans: Vec<Span<'static>> = Vec::new();
        let mut cur_w = 0usize;
        for span in &line.spans {
            for ch in span.content.chars() {
                let cw = char_display_width(ch);
                if cur_w > 0 && cur_w + cw > max_width {
                    out.push(Line::from(std::mem::take(&mut cur_spans)));
                    cur_w = 0;
                }
                if let Some(last) = cur_spans.last_mut()
                    && last.style == span.style
                {
                    last.content.to_mut().push(ch);
                } else {
                    cur_spans.push(Span::styled(ch.to_string(), span.style));
                }
                cur_w += cw;
            }
        }
        if !cur_spans.is_empty() {
            out.push(Line::from(cur_spans));
        }
    }
    out
}

/// Pre-wraps inspector metadata lines to `max_width`, preserving hanging indentation
/// under `Key       : ` prefixes and returning the wrapped row range `(start_row, row_count)`
/// for each input line so mouse hit-tests align accurately even after wrapping.
pub(crate) fn prewrap_inspector_lines_with_map(
    lines: &[Line<'_>],
    max_width: usize,
) -> (Vec<Line<'static>>, Vec<(usize, usize)>) {
    if max_width == 0 {
        let wrapped = prewrap_plain_lines(lines, 0);
        let map = (0..wrapped.len()).map(|i| (i, 1)).collect();
        return (wrapped, map);
    }

    let mut out = Vec::with_capacity(lines.len());
    let mut row_map = Vec::with_capacity(lines.len());

    for line in lines {
        let start_row = out.len();
        if line.width() <= max_width {
            out.push(Line::from(
                line.spans
                    .iter()
                    .map(|s| Span::styled(s.content.to_string(), s.style))
                    .collect::<Vec<_>>(),
            ));
            row_map.push((start_row, 1));
            continue;
        }

        let hanging_w = line
            .spans
            .first()
            .filter(|s| s.content.ends_with(": ") && s.width() <= max_width / 3)
            .map_or(0, Span::width);

        let mut cur_spans: Vec<Span<'static>> = Vec::new();
        let mut cur_w = 0usize;
        for span in &line.spans {
            for ch in span.content.chars() {
                let cw = char_display_width(ch);
                if cur_w > 0 && cur_w + cw > max_width {
                    out.push(Line::from(std::mem::take(&mut cur_spans)));
                    if hanging_w > 0 {
                        cur_spans.push(Span::raw(" ".repeat(hanging_w)));
                        cur_w = hanging_w;
                    } else {
                        cur_w = 0;
                    }
                }
                if let Some(last) = cur_spans.last_mut()
                    && last.style == span.style
                {
                    last.content.to_mut().push(ch);
                } else {
                    cur_spans.push(Span::styled(ch.to_string(), span.style));
                }
                cur_w += cw;
            }
        }
        if !cur_spans.is_empty() {
            out.push(Line::from(cur_spans));
        }
        row_map.push((start_row, out.len().saturating_sub(start_row).max(1)));
    }

    (out, row_map)
}

pub(crate) fn slice_input_window(input: &TextInput, max_cols: usize) -> (String, usize) {
    if max_cols == 0 || input.value.is_empty() {
        return (String::new(), 0);
    }

    let char_widths: Vec<(char, usize)> = input
        .value
        .chars()
        .map(|c| (c, char_display_width(c)))
        .collect();
    let cursor_char_idx = input.value[..input.cursor]
        .chars()
        .count()
        .min(char_widths.len());
    let usable_before = max_cols.saturating_sub(1);
    let total_width: usize = char_widths.iter().map(|&(_, w)| w).sum();

    if total_width <= usable_before {
        let cursor_offset: usize = char_widths[..cursor_char_idx].iter().map(|&(_, w)| w).sum();
        return (input.value.clone(), cursor_offset);
    }

    let right_reserve = if cursor_char_idx < char_widths.len() {
        char_widths[cursor_char_idx..]
            .iter()
            .map(|&(_, w)| w)
            .sum::<usize>()
            .min(4.min(usable_before / 3))
    } else {
        0
    };
    let budget_before = usable_before.saturating_sub(right_reserve);

    let mut start_idx = cursor_char_idx;
    let mut before_w = 0usize;
    while start_idx > 0 {
        let prev_w = char_widths[start_idx - 1].1;
        if before_w + prev_w > budget_before {
            break;
        }
        start_idx -= 1;
        before_w += prev_w;
    }

    let mut end_idx = cursor_char_idx;
    let mut window_w = before_w;
    while end_idx < char_widths.len() {
        let next_w = char_widths[end_idx].1;
        if window_w + next_w > max_cols {
            break;
        }
        window_w += next_w;
        end_idx += 1;
    }

    while start_idx > 0 {
        let prev_w = char_widths[start_idx - 1].1;
        if window_w + prev_w > max_cols || before_w + prev_w > usable_before {
            break;
        }
        start_idx -= 1;
        before_w += prev_w;
        window_w += prev_w;
    }

    let visible: String = char_widths[start_idx..end_idx]
        .iter()
        .map(|&(c, _)| c)
        .collect();
    (visible, before_w)
}

pub(crate) fn truncate_right(s: &str, max_cols: usize) -> String {
    if display_width(s) <= max_cols {
        return s.to_string();
    }
    if max_cols <= 1 {
        return "…".to_string();
    }
    let budget = max_cols - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let w = char_display_width(ch);
        if used + w > budget {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

pub(crate) fn truncate_left(s: &str, max_cols: usize) -> String {
    if display_width(s) <= max_cols {
        return s.to_string();
    }
    if max_cols <= 1 {
        return "…".to_string();
    }
    let budget = max_cols - 1;
    let mut rev_chars = Vec::new();
    let mut used = 0usize;
    for ch in s.chars().rev() {
        let w = char_display_width(ch);
        if used + w > budget {
            break;
        }
        rev_chars.push(ch);
        used += w;
    }
    rev_chars.reverse();
    let tail: String = rev_chars.into_iter().collect();
    format!("…{tail}")
}

pub(crate) fn centered_fixed_rect(max_width: u16, max_height: u16, r: Rect) -> Rect {
    let width = max_width.min(r.width.saturating_sub(2)).max(1);
    let height = max_height.min(r.height.saturating_sub(2)).max(1);
    let x = r.x + r.width.saturating_sub(width) / 2;
    let y = r.y + r.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}
