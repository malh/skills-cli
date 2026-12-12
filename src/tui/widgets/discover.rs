use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Widget, Wrap};
use strum::VariantArray;

use super::{
    modal_hint_line, render_vertical_scrollbar_buf, slice_input_window, styled_text_with_matches,
    truncate_right,
};
use crate::search::format_metric_count;
use crate::tui::app::{
    DiscoverHitAction, DiscoverHitTarget, DiscoverPreviewState, DiscoverState, ModalState, TuiApp,
    match_query,
};
use crate::tui::markdown::display_width;
use crate::tui::theme::Theme;
use crate::types::{BrowseFeed, InstallScope, SearchProvider, SearchSource};

/// Renders the full-screen top-level Discover workspace (search bar, Trending/Top/Hot feeds,
/// source filters, results list, and live `SKILL.md` Markdown preview).
pub(crate) fn render_discover_view(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &mut TuiApp,
) -> Option<(u16, u16)> {
    app.regions.discover_targets.clear();
    app.discover.preview_pane_rect = Rect::default();

    if area.width < 12 || area.height < 4 {
        return None;
    }

    let theme = app.theme;
    let offline_mode = app.offline_mode;
    let hovered = app.hovered_discover_target;
    let modal_open = !matches!(app.modal, ModalState::None) || app.menubar_focused;
    let buf = frame.buffer_mut();

    let [toolbar_area, content_area] = area.layout(&Layout::vertical([
        Constraint::Length(4.min(area.height)),
        Constraint::Fill(1),
    ]));

    let target_scope = app.discover_target_scope;
    let mut targets: Vec<DiscoverHitTarget> = Vec::new();
    let cursor = render_discover_toolbar(
        toolbar_area,
        buf,
        ToolbarRenderCtx {
            discover: &app.discover,
            target_scope,
            offline_mode,
            modal_open,
            hovered,
            theme,
        },
        &mut targets,
    );

    if content_area.height >= 3 {
        if content_area.width >= 82 {
            let list_w = (content_area.width.saturating_mul(42) / 100).clamp(34, 54);
            let [list_pane, preview_pane] = content_area.layout(&Layout::horizontal([
                Constraint::Length(list_w),
                Constraint::Fill(1),
            ]));
            render_results_pane(
                list_pane,
                buf,
                &app.discover,
                offline_mode,
                hovered,
                &mut targets,
                theme,
            );
            app.discover.preview_pane_rect = preview_pane;
            render_preview_pane(
                preview_pane,
                buf,
                &mut app.discover,
                target_scope,
                hovered,
                &mut targets,
                theme,
            );
        } else {
            render_results_pane(
                content_area,
                buf,
                &app.discover,
                offline_mode,
                hovered,
                &mut targets,
                theme,
            );
        }
    }

    app.regions.discover_targets = targets;
    cursor
}

struct ToolbarRenderCtx<'a> {
    discover: &'a DiscoverState,
    target_scope: InstallScope,
    offline_mode: bool,
    modal_open: bool,
    hovered: Option<usize>,
    theme: Theme,
}

fn render_discover_toolbar(
    area: Rect,
    buf: &mut Buffer,
    ctx: ToolbarRenderCtx<'_>,
    targets: &mut Vec<DiscoverHitTarget>,
) -> Option<(u16, u16)> {
    let ToolbarRenderCtx {
        discover,
        target_scope,
        offline_mode,
        modal_open,
        hovered,
        theme,
    } = ctx;
    let title_badge = if discover.searching {
        format!(" {} loading ", discover.spinner_frame())
    } else if !discover.results.is_empty() {
        if discover.query.is_empty() {
            format!(" {} · {} ", discover.feed.label(), discover.results.len())
        } else if discover.showing_remote_results {
            format!(" {} result(s) ", discover.results.len())
        } else {
            format!(" {} fuzzy ", discover.results.len())
        }
    } else if offline_mode {
        " offline ".to_string()
    } else {
        String::new()
    };

    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(theme.pane_border_type(discover.search_focused))
        .border_style(theme.pane_border_interactive(discover.search_focused, false))
        .title(Line::from(vec![
            Span::styled(" ⌕ ", theme.accent_bold()),
            Span::styled("Discover Skills ", theme.bold()),
        ]));

    if !title_badge.is_empty() {
        let style = if offline_mode && !discover.searching {
            theme.badge_warn()
        } else {
            theme.muted()
        };
        block = block.title(Line::from(Span::styled(title_badge, style)).right_aligned());
    }

    let inner = block.inner(area);
    block.render(area, buf);
    if inner.width < 8 || inner.height == 0 {
        return None;
    }

    let (search_row, pills_row) = if inner.height >= 2 {
        let [s, p] = inner.layout(&Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
        ]));
        (s, Some(p))
    } else {
        (inner, None)
    };

    // Clickable search bar target
    targets.push(DiscoverHitTarget {
        rect: search_row,
        action: DiscoverHitAction::FocusSearch,
    });

    let active = discover.search_focused && discover.installing.is_none() && !modal_open;
    let box_style = theme.input_box(active);
    let ph_style = theme.input_placeholder(active);
    let prefix = Span::styled(" / ", box_style.patch(theme.accent_bold()));
    let prefix_cols = prefix.width();

    let status_text = if discover.searching {
        format!(" {} searching ", discover.spinner_frame())
    } else if active {
        " [Enter: search · Esc: browse] ".to_string()
    } else if discover.query.is_empty() {
        " [/ search] ".to_string()
    } else {
        " [/ edit · Esc clear] ".to_string()
    };
    let status_cols =
        if usize::from(search_row.width) > prefix_cols + display_width(&status_text) + 12 {
            display_width(&status_text)
        } else {
            0
        };
    let input_cols = usize::from(search_row.width)
        .saturating_sub(prefix_cols + status_cols)
        .max(1);

    let mut spans = vec![prefix];
    let cursor_offset = if discover.query.is_empty() {
        let ph = truncate_right(
            "Fuzzy-filter trending skills or search skills.sh & GitHub (e.g. rust, ratatui, mcp)...",
            input_cols,
        );
        let pad = input_cols.saturating_sub(display_width(&ph));
        spans.push(Span::styled(ph, ph_style));
        if pad > 0 {
            spans.push(Span::styled(" ".repeat(pad), ph_style));
        }
        0
    } else {
        let (vis, cur_off) = slice_input_window(&discover.query, input_cols);
        let pad = input_cols.saturating_sub(display_width(&vis));
        spans.push(Span::styled(vis, box_style));
        if pad > 0 {
            spans.push(Span::styled(" ".repeat(pad), box_style));
        }
        cur_off
    };

    if status_cols > 0 {
        if discover.searching {
            spans.extend(theme.shimmer_spans(&status_text, discover.spinner_tick));
        } else {
            spans.push(Span::styled(status_text, box_style.patch(theme.muted())));
        }
    }
    Paragraph::new(Line::from(spans)).render(search_row, buf);

    let cursor = if active {
        let cx = search_row
            .x
            .saturating_add(u16::try_from(prefix_cols + cursor_offset).unwrap_or(0))
            .min(search_row.x + search_row.width.saturating_sub(1));
        Some((cx, search_row.y))
    } else {
        None
    };

    if let Some(row) = pills_row {
        render_filter_pills_row(
            row,
            buf,
            FilterPillsCtx {
                discover,
                target_scope,
                offline_mode,
                hovered,
                theme,
            },
            targets,
        );
    }

    cursor
}

struct FilterPillsCtx<'a> {
    discover: &'a DiscoverState,
    target_scope: InstallScope,
    offline_mode: bool,
    hovered: Option<usize>,
    theme: Theme,
}

fn render_filter_pills_row(
    row: Rect,
    buf: &mut Buffer,
    ctx: FilterPillsCtx<'_>,
    targets: &mut Vec<DiscoverHitTarget>,
) {
    let FilterPillsCtx {
        discover,
        target_scope,
        offline_mode,
        hovered,
        theme,
    } = ctx;
    let mut spans: Vec<Span<'static>> = vec![Span::raw(" ")];
    let mut used = 1usize;
    let limit = usize::from(row.width);

    let browsing_feed = discover.query.is_empty() && !discover.showing_remote_results;
    for &feed in BrowseFeed::VARIANTS {
        let is_active = browsing_feed && feed == discover.feed;
        let label = if theme.no_color {
            if is_active {
                format!("[{}]", feed.label())
            } else {
                format!(" {} ", feed.label())
            }
        } else {
            format!(" {} ", feed.label())
        };
        let label_w = display_width(&label);
        if used + label_w + 1 > limit {
            break;
        }
        let target_idx = targets.len();
        if let (Ok(x), Ok(w)) = (
            u16::try_from(usize::from(row.x) + used),
            u16::try_from(label_w),
        ) {
            targets.push(DiscoverHitTarget {
                rect: Rect::new(x, row.y, w, 1),
                action: DiscoverHitAction::SelectFeed(feed),
            });
        }
        let pill_style = if hovered == Some(target_idx) {
            theme.tab_hover()
        } else if is_active {
            theme.active_chip()
        } else {
            theme.file_tab_inactive()
        };
        spans.push(Span::styled(label, pill_style));
        spans.push(Span::raw(" "));
        used += label_w + 1;
    }

    if used + 3 < limit {
        spans.push(Span::styled("│ ", theme.chrome()));
        used += 2;
    }

    for &src in SearchSource::VARIANTS {
        let is_active = src == discover.source;
        let label = if theme.no_color {
            if is_active {
                format!("[{}]", src.label())
            } else {
                format!(" {} ", src.label())
            }
        } else {
            format!(" {} ", src.label())
        };
        let label_w = display_width(&label);
        if used + label_w + 1 > limit {
            break;
        }
        let target_idx = targets.len();
        if let (Ok(x), Ok(w)) = (
            u16::try_from(usize::from(row.x) + used),
            u16::try_from(label_w),
        ) {
            targets.push(DiscoverHitTarget {
                rect: Rect::new(x, row.y, w, 1),
                action: DiscoverHitAction::SelectSource(src),
            });
        }
        let pill_style = if hovered == Some(target_idx) {
            theme.tab_hover()
        } else if is_active {
            theme.file_tab_active()
        } else {
            theme.file_tab_inactive()
        };
        spans.push(Span::styled(label, pill_style));
        spans.push(Span::raw(" "));
        used += label_w + 1;
    }

    // Install target scope pills: To: [Project] [Global]
    let to_prefix = "│ To: ";
    if used + display_width(to_prefix) + 18 < limit {
        spans.push(Span::styled("│ ", theme.chrome()));
        spans.push(Span::styled("To: ", theme.kv_label()));
        used += display_width(to_prefix);

        for &scope in InstallScope::VARIANTS {
            let is_active = scope == target_scope;
            let label = if theme.no_color {
                if is_active {
                    format!("[{}]", scope.label())
                } else {
                    format!(" {} ", scope.label())
                }
            } else {
                format!(" {} ", scope.label())
            };
            let lw = display_width(&label);
            if used + lw + 1 > limit {
                break;
            }
            let target_idx = targets.len();
            if let (Ok(x), Ok(w)) = (u16::try_from(usize::from(row.x) + used), u16::try_from(lw)) {
                targets.push(DiscoverHitTarget {
                    rect: Rect::new(x, row.y, w, 1),
                    action: DiscoverHitAction::SetTargetScope(scope),
                });
            }
            let st = if hovered == Some(target_idx) {
                theme.tab_hover()
            } else if is_active {
                theme.badge_ok()
            } else {
                theme.file_tab_inactive()
            };
            spans.push(Span::styled(label, st));
            spans.push(Span::raw(" "));
            used += lw + 1;
        }
    }

    if offline_mode {
        let btn = " [Enter] Go online ";
        let bw = display_width(btn);
        if used + bw < limit {
            spans.push(Span::raw(" "));
            used += 1;
            let target_idx = targets.len();
            if let (Ok(x), Ok(w)) = (u16::try_from(usize::from(row.x) + used), u16::try_from(bw)) {
                targets.push(DiscoverHitTarget {
                    rect: Rect::new(x, row.y, w, 1),
                    action: DiscoverHitAction::GoOnline,
                });
            }
            let st = if hovered == Some(target_idx) {
                theme.inline_chip_hover()
            } else {
                theme.badge_warn()
            };
            spans.push(Span::styled(btn, st));
        }
    } else if let Some(first_warn) = discover.warnings.first() {
        let warn_text = format!("⚠ {}: {}", first_warn.provider, first_warn.message);
        let avail = limit.saturating_sub(used + 1);
        if avail >= 14 {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                truncate_right(&warn_text, avail),
                theme.warn(),
            ));
        }
    }

    Paragraph::new(Line::from(spans)).render(row, buf);
}

fn render_results_pane(
    area: Rect,
    buf: &mut Buffer,
    discover: &DiscoverState,
    offline_mode: bool,
    hovered: Option<usize>,
    targets: &mut Vec<DiscoverHitTarget>,
    theme: Theme,
) {
    let focused = !discover.search_focused;
    let title_label = if discover.query.is_empty() {
        format!(" {} ({}) ", discover.feed.label(), discover.results.len())
    } else {
        format!(" Results ({}) ", discover.results.len())
    };
    let footer = modal_hint_line(
        &[("j/k", "move"), ("i", "install"), ("a", "customize")],
        theme,
    );
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(theme.pane_border_type(focused))
        .border_style(theme.pane_border_interactive(focused, false))
        .title(Line::from(vec![
            Span::styled(if focused { " ▸" } else { " " }, theme.accent_bold()),
            Span::styled(
                title_label,
                if focused { theme.bold() } else { theme.muted() },
            ),
        ]));
    if area.width >= 36 && area.height >= 6 {
        block = block.title_bottom(footer.right_aligned());
    }

    let inner = block.inner(area);
    block.render(area, buf);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    if let Some(err) = &discover.error {
        let lines = vec![
            Line::from(""),
            Line::from(Span::styled(" ✗ Search failed", theme.error_bold())),
            Line::from(""),
            Line::from(Span::styled(format!(" {err}"), theme.muted())),
        ];
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .render(inner, buf);
        return;
    }

    if discover.searching && discover.results.is_empty() {
        let label = format!(
            " {} Loading {} ({})...",
            discover.spinner_frame(),
            discover.feed.label(),
            discover.source.label()
        );
        let lines = vec![
            Line::from(""),
            Line::from(theme.shimmer_spans(&label, discover.spinner_tick)),
        ];
        Paragraph::new(lines).render(inner, buf);
        return;
    }

    if discover.results.is_empty() {
        let lines = if offline_mode {
            vec![
                Line::from(""),
                Line::from(Span::styled(" Offline mode is active.", theme.warn_bold())),
                Line::from(""),
                Line::from(Span::styled(
                    " Press Enter (or click [Go online]) to load Trending & Top skills.",
                    theme.muted(),
                )),
            ]
        } else if discover.query.is_empty() {
            vec![
                Line::from(""),
                Line::from(Span::styled(" No skills loaded yet.", theme.muted())),
                Line::from(Span::styled(
                    " Press Enter to refresh or / to search.",
                    theme.muted(),
                )),
            ]
        } else {
            vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!(" No skills found for \"{}\".", discover.query.value.trim()),
                    theme.warn_bold(),
                )),
                Line::from(Span::styled(
                    " Press Enter to query all registries, or Tab to switch source.",
                    theme.muted(),
                )),
            ]
        };
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .render(inner, buf);
        return;
    }

    let sel = discover.selected.min(discover.results.len() - 1);
    let rows_per_item = if inner.height >= 8 { 2usize } else { 1usize };
    let visible_slots = (usize::from(inner.height) / rows_per_item).max(1);
    let offset = if sel >= visible_slots {
        sel + 1 - visible_slots
    } else {
        0
    };
    let end = (offset + visible_slots).min(discover.results.len());
    let needs_sb = discover.results.len() > visible_slots;
    let avail = usize::from(inner.width)
        .saturating_sub(2)
        .saturating_sub(usize::from(needs_sb));

    let query_str = discover.query.value.trim();

    for (vis_pos, idx) in (offset..end).enumerate() {
        let item = &discover.results[idx];
        let y = inner
            .y
            .saturating_add(u16::try_from(vis_pos * rows_per_item).unwrap_or(0));
        let row_h = u16::try_from(rows_per_item)
            .unwrap_or(1)
            .min(inner.y.saturating_add(inner.height).saturating_sub(y));
        if row_h == 0 {
            break;
        }
        let row_rect = Rect::new(
            inner.x,
            y,
            inner.width.saturating_sub(u16::from(needs_sb)),
            row_h,
        );

        let target_idx = targets.len();
        targets.push(DiscoverHitTarget {
            rect: row_rect,
            action: DiscoverHitAction::SelectResult(idx),
        });

        let is_selected = idx == sel;
        let is_hovered = hovered == Some(target_idx) && !is_selected;
        let on_surface = is_selected || is_hovered;

        let row_bg_style = if is_selected {
            theme.tree_highlight(focused)
        } else if is_hovered {
            theme.tree_hover()
        } else {
            Style::default()
        };

        for fill_y in row_rect.y..row_rect.y.saturating_add(row_rect.height) {
            for fill_x in row_rect.x..row_rect.x.saturating_add(row_rect.width) {
                buf[(fill_x, fill_y)].set_style(row_bg_style);
            }
            if is_selected {
                buf[(row_rect.x, fill_y)]
                    .set_symbol("▎")
                    .set_style(theme.tree_selection_bar(focused));
            }
        }

        let name_matches = match_query(&item.name, query_str)
            .map(|(_, m)| m)
            .unwrap_or_default();

        let metric_badge = if let Some(change) = item.change
            && change > 0
            && discover.feed == BrowseFeed::Hot
            && discover.query.is_empty()
        {
            format!("+{}", format_metric_count(change.unsigned_abs()))
        } else if let Some(inst) = item.installs {
            format!("↓{}", format_metric_count(inst))
        } else if let Some(stars) = item.stars {
            format!("★{}", format_metric_count(stars))
        } else {
            String::new()
        };
        let installed_badge =
            compact_installed_badge(item.already_installed, &item.installed_scopes);
        let official_badge = if item.official { " ★" } else { "" };
        let right_len = display_width(&metric_badge) + display_width(installed_badge);
        let max_name = avail
            .saturating_sub(right_len + display_width(official_badge) + 2)
            .max(6);

        let name_style = theme.surface_text_bold(on_surface);
        let (mut name_spans, rendered_name_w) =
            styled_text_with_matches(&item.name, &name_matches, name_style, theme, max_name);

        let mut line1_spans = vec![Span::raw("  ")];
        line1_spans.append(&mut name_spans);
        if !official_badge.is_empty() {
            line1_spans.push(Span::styled(official_badge, theme.accent_bold()));
        }
        let used_left = rendered_name_w + display_width(official_badge);
        let gap = avail.saturating_sub(used_left + right_len).max(1);
        line1_spans.push(Span::raw(" ".repeat(gap)));
        if !metric_badge.is_empty() {
            line1_spans.push(Span::styled(metric_badge, theme.warn()));
        }
        if !installed_badge.is_empty() {
            line1_spans.push(Span::styled(installed_badge, theme.ok_bold()));
        }

        Paragraph::new(Line::from(line1_spans))
            .render(Rect::new(row_rect.x, row_rect.y, row_rect.width, 1), buf);

        if row_h >= 2 {
            let prov_label = match item.provider {
                SearchProvider::SkillsSh => "skills.sh",
                SearchProvider::Github => "github",
            };
            let prov_w = display_width(prov_label);
            let max_src = avail.saturating_sub(prov_w + 3).max(6);
            let src_matches = match_query(&item.source, query_str)
                .map(|(_, m)| m)
                .unwrap_or_default();
            let (mut src_spans, src_w) =
                styled_text_with_matches(&item.source, &src_matches, theme.muted(), theme, max_src);
            let gap2 = avail.saturating_sub(src_w + prov_w).max(1);

            let mut line2_spans = vec![Span::raw("  ")];
            line2_spans.append(&mut src_spans);
            line2_spans.push(Span::raw(" ".repeat(gap2)));
            line2_spans.push(Span::styled(prov_label, theme.chrome()));
            Paragraph::new(Line::from(line2_spans)).render(
                Rect::new(row_rect.x, row_rect.y.saturating_add(1), row_rect.width, 1),
                buf,
            );
        }
    }

    if needs_sb {
        render_vertical_scrollbar_buf(
            area,
            buf,
            discover.results.len(),
            sel,
            theme.scrollbar_track(focused),
            theme.scrollbar_thumb(focused),
        );
    }
}

fn render_preview_pane(
    area: Rect,
    buf: &mut Buffer,
    discover: &mut DiscoverState,
    target_scope: InstallScope,
    hovered: Option<usize>,
    targets: &mut Vec<DiscoverHitTarget>,
    theme: Theme,
) {
    let preview_title = match &discover.preview {
        DiscoverPreviewState::Loaded(p) => {
            if p.is_fallback {
                format!(" {} (README fallback) ", p.file_path)
            } else {
                format!(" {} ", p.file_path)
            }
        }
        _ => " SKILL.md Preview ".to_string(),
    };
    let footer = modal_hint_line(&[("PgUp/Dn", "scroll"), ("o", "open URL")], theme);
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(theme.pane_border_type(false))
        .border_style(theme.pane_border_interactive(false, false))
        .title(Line::from(Span::styled(preview_title, theme.bold())));
    if area.width >= 34 && area.height >= 6 {
        block = block.title_bottom(footer.right_aligned());
    }

    let inner = block.inner(area);
    block.render(area, buf);

    if inner.width < 10 || inner.height < 4 {
        return;
    }

    let padded = Rect::new(
        inner.x.saturating_add(1),
        inner.y,
        inner.width.saturating_sub(2),
        inner.height,
    );
    let Some(item) = discover.selected_result().cloned() else {
        Paragraph::new(Line::from(Span::styled(
            "Select a skill to preview SKILL.md",
            theme.muted(),
        )))
        .render(padded, buf);
        return;
    };

    let [meta_area, action_area, sep_area, doc_area] = padded.layout(&Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
    ]));

    // Metadata line 1: Title + badges + metrics
    let mut m1 = vec![Span::styled(
        truncate_right(
            &item.name,
            usize::from(meta_area.width).saturating_sub(18).max(8),
        ),
        theme.brand(),
    )];
    if item.already_installed {
        m1.push(Span::raw(" "));
        m1.push(Span::styled(
            full_installed_badge(&item.installed_scopes),
            theme.badge_ok(),
        ));
    }
    if item.official {
        m1.push(Span::raw(" "));
        m1.push(Span::styled(" ★ official ", theme.tag_chip()));
    }
    if let Some(installs) = item.installs {
        m1.push(Span::styled(
            format!("  ↓{} installs", format_metric_count(installs)),
            theme.warn(),
        ));
    }
    if let Some(stars) = item.stars {
        m1.push(Span::styled(
            format!("  ★ {}", format_metric_count(stars)),
            theme.warn(),
        ));
    }
    Paragraph::new(Line::from(m1))
        .render(Rect::new(meta_area.x, meta_area.y, meta_area.width, 1), buf);

    // Metadata line 2: source + clickable ⬈ upstream link
    let link_label = format!("⬈ {}", item.url);
    let src_part = format!("{}  ", item.source);
    let src_w = display_width(&src_part);
    let avail_link = usize::from(meta_area.width).saturating_sub(src_w);
    let link_display = truncate_right(&link_label, avail_link.max(6));
    let link_w = display_width(&link_display);

    let link_target_idx = targets.len();
    if let (Ok(lx), Ok(lw)) = (
        u16::try_from(usize::from(meta_area.x) + src_w),
        u16::try_from(link_w),
    ) && lw > 0
        && lx < meta_area.x.saturating_add(meta_area.width)
    {
        targets.push(DiscoverHitTarget {
            rect: Rect::new(
                lx,
                meta_area.y.saturating_add(1),
                lw.min(
                    meta_area
                        .x
                        .saturating_add(meta_area.width)
                        .saturating_sub(lx),
                ),
                1,
            ),
            action: DiscoverHitAction::OpenUrl(item.url.clone()),
        });
    }
    let link_style = if hovered == Some(link_target_idx) {
        theme.link_hover()
    } else {
        theme.link()
    };

    Paragraph::new(Line::from(vec![
        Span::styled(src_part, theme.muted()),
        Span::styled(link_display, link_style),
    ]))
    .render(
        Rect::new(
            meta_area.x,
            meta_area.y.saturating_add(1),
            meta_area.width,
            1,
        ),
        buf,
    );

    // Action chips row: [i] Install (Project/Global) · [a] Customize · [o] ⬈ Open
    if let Some(installing) = &discover.installing {
        let label = format!("{} {installing}", discover.spinner_frame());
        Paragraph::new(Line::from(
            theme.shimmer_spans(&label, discover.spinner_tick),
        ))
        .render(action_area, buf);
    } else {
        let already_in_target = item.installed_scopes.contains(&target_scope);
        let install_label = if already_in_target {
            format!(" [i] Re-install ({}) ", target_scope.label())
        } else {
            format!(" [i] Install ({}) ", target_scope.label())
        };
        let buttons: [(String, DiscoverHitAction, bool); 3] = [
            (install_label, DiscoverHitAction::InstallSelected, true),
            (
                " [a] Customize ".to_string(),
                DiscoverHitAction::CustomizeSelected,
                false,
            ),
            (
                " [o] ⬈ Open ".to_string(),
                DiscoverHitAction::OpenUrl(item.url.clone()),
                false,
            ),
        ];
        let mut act_spans: Vec<Span<'static>> = Vec::new();
        let mut used = 0usize;
        let limit = usize::from(action_area.width);
        for (idx, (label, action, primary)) in buttons.into_iter().enumerate() {
            let gap = if idx > 0 { 1usize } else { 0 };
            let w = display_width(&label);
            if used + gap + w > limit {
                break;
            }
            if gap > 0 {
                act_spans.push(Span::raw(" "));
                used += gap;
            }
            let target_idx = targets.len();
            if let (Ok(x), Ok(rw)) = (
                u16::try_from(usize::from(action_area.x) + used),
                u16::try_from(w),
            ) {
                targets.push(DiscoverHitTarget {
                    rect: Rect::new(x, action_area.y, rw, 1),
                    action,
                });
            }
            let st = if hovered == Some(target_idx) {
                theme.inline_chip_hover()
            } else if primary {
                theme.badge_ok()
            } else {
                theme.inline_chip()
            };
            act_spans.push(Span::styled(label, st));
            used += w;
        }
        let scoped_cmd = if target_scope == InstallScope::Global {
            item.install_command
                .replacen("skills add ", "skills -g add ", 1)
        } else {
            item.install_command.clone()
        };
        let cmd = format!("  {scoped_cmd}");
        let rem = limit.saturating_sub(used);
        if rem >= 14 {
            act_spans.push(Span::styled(truncate_right(&cmd, rem), theme.muted()));
        }
        Paragraph::new(Line::from(act_spans)).render(action_area, buf);
    }

    // Divider
    Paragraph::new(Line::from(Span::styled(
        "─".repeat(usize::from(sep_area.width)),
        theme.chrome(),
    )))
    .render(sep_area, buf);

    if doc_area.height == 0 || doc_area.width == 0 {
        return;
    }

    match &discover.preview {
        DiscoverPreviewState::Idle => {
            discover.max_preview_scroll = 0;
            Paragraph::new(Line::from(Span::styled(
                "Select a skill to load its SKILL.md preview.",
                theme.muted(),
            )))
            .render(doc_area, buf);
        }
        DiscoverPreviewState::Loading { .. } => {
            discover.max_preview_scroll = 0;
            let label = format!("{} Fetching SKILL.md preview...", discover.spinner_frame());
            Paragraph::new(Line::from(
                theme.shimmer_spans(&label, discover.spinner_tick),
            ))
            .render(doc_area, buf);
        }
        DiscoverPreviewState::Loaded(preview) => {
            let content_w = usize::from(doc_area.width).saturating_sub(1).max(10);
            let lines =
                discover
                    .rendered_preview_cache
                    .get_or_render(&preview.content, theme, content_w);
            let total = u16::try_from(lines.len()).unwrap_or(u16::MAX);
            let max_scroll = total.saturating_sub(doc_area.height);
            discover.max_preview_scroll = max_scroll;
            discover.preview_scroll = discover.preview_scroll.min(max_scroll);

            let start = usize::from(discover.preview_scroll).min(lines.len());
            let end = start
                .saturating_add(usize::from(doc_area.height))
                .min(lines.len());
            let visible_lines = lines[start..end].to_vec();

            let text_area = Rect::new(
                doc_area.x,
                doc_area.y,
                doc_area
                    .width
                    .saturating_sub(u16::from(total > doc_area.height)),
                doc_area.height,
            );
            Paragraph::new(visible_lines).render(text_area, buf);

            if total > doc_area.height {
                render_vertical_scrollbar_buf(
                    doc_area,
                    buf,
                    usize::from(max_scroll) + 1,
                    usize::from(discover.preview_scroll),
                    theme.scrollbar_track(false),
                    theme.scrollbar_thumb(false),
                );
            }
        }
        DiscoverPreviewState::Unavailable(reason) => {
            discover.max_preview_scroll = 0;
            let mut lines = Vec::new();
            if let Some(desc) = &item.description {
                lines.push(Line::from(Span::styled(desc.clone(), theme.bold())));
                lines.push(Line::from(""));
            }
            lines.push(Line::from(vec![
                Span::styled("Install: ", theme.kv_label()),
                Span::styled(item.install_command.clone(), theme.accent()),
            ]));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("Preview unavailable: {reason}"),
                theme.muted(),
            )));
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .render(doc_area, buf);
        }
    }
}

fn compact_installed_badge(already_installed: bool, scopes: &[InstallScope]) -> &'static str {
    if !already_installed {
        return "";
    }
    let proj = scopes.contains(&InstallScope::Project);
    let glob = scopes.contains(&InstallScope::Global);
    match (proj, glob) {
        (true, true) => " ✓ both",
        (true, false) => " ✓ proj",
        (false, true) => " ✓ glob",
        (false, false) => " ✓",
    }
}

fn full_installed_badge(scopes: &[InstallScope]) -> &'static str {
    let proj = scopes.contains(&InstallScope::Project);
    let glob = scopes.contains(&InstallScope::Global);
    match (proj, glob) {
        (true, true) => " ✓ project+global ",
        (true, false) => " ✓ project ",
        (false, true) => " ✓ global ",
        (false, false) => " ✓ installed ",
    }
}
