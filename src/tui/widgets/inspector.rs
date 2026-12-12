use std::path::Path;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Cell, Padding, Paragraph, Row, Scrollbar, ScrollbarOrientation, ScrollbarState,
    StatefulWidget, Table, Widget, Wrap,
};

use super::{
    code_copy_chip_rect, kv_line, modal_hint_line, paint_code_copy_chip_feedback,
    prewrap_inspector_lines_with_map, prewrap_plain_lines, render_vertical_scrollbar_buf,
    slice_input_window, truncate_left, truncate_right,
};
use crate::linker::{normalize_lexical, path_to_slash_string, relative_path, resolve_lexical};
use crate::tui::app::{
    HoveredPane, InlineAction, InlineButton, ModalState, PaneFocus, SkillDetailsControl,
    SkillDetailsMode, TextInput, TreeEntry, TuiApp,
};
use crate::tui::markdown::display_width;
use crate::tui::theme::Theme;
use crate::types::{CheckReport, SkillHealth, SkillStatusEntry};

pub(crate) fn render_detail_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &mut TuiApp,
) -> Option<(u16, u16)> {
    let focused = app.focus == PaneFocus::Preview;
    let hovered_inspector = app.hovered_pane == Some(HoveredPane::Inspector);
    let Some(entry) = app.selected_entry().cloned() else {
        app.max_preview_scroll = 0;
        app.max_skill_details_scroll = 0;
        frame.render_widget(
            EmptyInspector {
                has_manifest: app.has_manifest,
                report: &app.report,
                focused,
                hovered: hovered_inspector,
                theme: app.theme,
            },
            area,
        );
        return None;
    };

    match entry {
        TreeEntry::Repo { repo_idx, .. } => {
            app.max_skill_details_scroll = 0;
            render_repo_inspector(frame, area, app, repo_idx, focused, hovered_inspector);
            None
        }
        TreeEntry::Skill {
            repo_idx,
            skill_idx,
            ..
        }
        | TreeEntry::File {
            repo_idx,
            skill_idx,
            ..
        } => render_skill_inspector(frame, area, app, repo_idx, skill_idx, focused),
    }
}

pub(crate) struct PreviewSearchBar<'a> {
    pub(crate) input: &'a TextInput,
    pub(crate) active: bool,
    pub(crate) match_count: usize,
    pub(crate) match_idx: usize,
    pub(crate) allow_cursor: bool,
    pub(crate) theme: Theme,
}

impl StatefulWidget for PreviewSearchBar<'_> {
    type State = Option<(u16, u16)>;

    fn render(self, area: Rect, buf: &mut Buffer, cursor: &mut Self::State) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let theme = self.theme;
        let box_style = theme.input_box(self.active);
        let prefix_span = Span::styled("/ ", box_style.patch(theme.accent_bold()));
        let prefix_cols = prefix_span.width();

        let match_badge = if self.input.is_empty() {
            String::new()
        } else if self.match_count == 0 {
            " [match 0/0]".to_string()
        } else {
            format!(
                " [match {}/{}]",
                self.match_idx.min(self.match_count - 1) + 1,
                self.match_count
            )
        };
        let hint_tail = if self.active {
            " [Enter/Esc] "
        } else {
            " [n/N · Esc] "
        };
        let full_suffix = format!("{match_badge}{hint_tail}");
        let suffix_str = if usize::from(area.width) >= prefix_cols + display_width(&full_suffix) + 6
        {
            full_suffix
        } else if usize::from(area.width) >= prefix_cols + display_width(&match_badge) + 4 {
            match_badge
        } else {
            String::new()
        };

        let suffix_style = if !self.input.is_empty() && self.match_count == 0 {
            box_style.patch(theme.warn_bold())
        } else {
            box_style.patch(theme.muted())
        };
        let suffix_span = Span::styled(suffix_str, suffix_style);
        let suffix_cols = suffix_span.width();

        let max_input_cols = usize::from(area.width)
            .saturating_sub(prefix_cols + suffix_cols)
            .max(1);

        let (visible_query, cursor_offset) = slice_input_window(self.input, max_input_cols);
        let visible_span = Span::styled(visible_query, box_style);
        let pad = max_input_cols.saturating_sub(visible_span.width());

        let mut spans = vec![prefix_span, visible_span];
        if pad > 0 {
            spans.push(Span::styled(" ".repeat(pad), box_style));
        }
        if suffix_cols > 0 {
            spans.push(suffix_span);
        }
        Paragraph::new(Line::from(spans)).render(area, buf);

        if self.allow_cursor && self.active {
            let cx = area
                .x
                .saturating_add(u16::try_from(prefix_cols + cursor_offset).unwrap_or(0))
                .min(area.x + area.width.saturating_sub(1));
            *cursor = Some((cx, area.y));
        }
    }
}

struct EmptyInspector<'a> {
    has_manifest: bool,
    report: &'a CheckReport,
    focused: bool,
    hovered: bool,
    theme: Theme,
}

impl Widget for EmptyInspector<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let theme = self.theme;
        let focus_marker = if self.focused { "▸ " } else { "" };
        let mut lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                "Select a repository or skill to inspect its metadata and SKILL.md.",
                theme.muted(),
            )),
        ];
        if !self.has_manifest {
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled("Tip: ", theme.accent_bold()),
                Span::styled("Press ", theme.muted()),
                Span::styled("I", theme.key_hint()),
                Span::styled(
                    " to initialize skills-cli.toml (and optional mise.toml hooks).",
                    theme.muted(),
                ),
            ]));
        }
        append_global_warnings(&mut lines, self.report, theme);

        let title = Line::from(vec![
            Span::styled(format!(" {focus_marker}"), theme.accent_bold()),
            Span::styled(
                "Inspector ",
                if self.focused {
                    theme.bold()
                } else {
                    theme.muted()
                },
            ),
        ]);
        let block = Block::default()
            .borders(Borders::ALL)
            .padding(Padding::horizontal(1))
            .border_type(theme.pane_border_type(self.focused))
            .border_style(theme.pane_border_interactive(self.focused, self.hovered))
            .title(title);
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block)
            .render(area, buf);
    }
}

struct RepoInspector<'a> {
    app: &'a TuiApp,
    repo_idx: usize,
    focused: bool,
    hovered: bool,
}

struct RepoInspectorState {
    preview_scroll: u16,
    max_preview_scroll: u16,
    inline_buttons: Vec<InlineButton>,
    link_targets: Vec<(Rect, InlineAction)>,
    repo_skill_rows: Vec<(Rect, String, String)>,
}

impl StatefulWidget for RepoInspector<'_> {
    type State = RepoInspectorState;

    fn render(self, area: Rect, buf: &mut Buffer, state: &mut Self::State) {
        let app = self.app;
        let theme = app.theme;
        let focused = self.focused;
        let focus_marker = if focused { "▸ " } else { "" };
        let repo = &app.report.repos[self.repo_idx];
        let manifest_cfg = app.manifest_repos.get(&repo.repo);
        let resolved_meta = app.resolved_meta_for(&repo.repo);

        let repo_badge = if repo.unlocked {
            Span::styled(" ◇ UNLOCKED ", theme.badge_unlocked())
        } else if repo.remote_error.is_some() {
            Span::styled(" ✗ ERROR ", theme.badge_error())
        } else if repo.update_available {
            Span::styled(" ↑ UPDATE ", theme.badge_warn())
        } else if repo.skills.iter().any(|s| s.health != SkillHealth::Ok) {
            Span::styled(" ! DRIFT ", theme.badge_warn())
        } else {
            Span::styled(" ● SYNCED ", theme.badge_ok())
        };

        let title = Line::from(vec![
            Span::styled(format!(" {focus_marker}"), theme.accent_bold()),
            Span::styled("Repository: ", theme.muted()),
            Span::styled(repo.repo.clone(), theme.bold()),
            Span::raw(" "),
        ]);

        let block = Block::default()
            .borders(Borders::ALL)
            .padding(Padding::horizontal(1))
            .border_type(theme.pane_border_type(focused))
            .border_style(theme.pane_border_interactive(focused, self.hovered))
            .title(title)
            .title(Line::from(repo_badge).right_aligned())
            .title_bottom(
                modal_hint_line(&[("E", "edit"), ("u", "update")], theme).right_aligned(),
            );
        let inner = block.inner(area);
        let inner_w = usize::from(inner.width);

        if inner.width == 0 || inner.height == 0 {
            block.render(area, buf);
            return;
        }

        let sync_state = if repo.unlocked {
            Span::styled(" unlocked — press `i` to install ", theme.badge_unlocked())
        } else if repo.remote_error.is_some() {
            Span::styled(
                " remote check failed — press `e` for details ",
                theme.badge_error(),
            )
        } else if repo.update_available {
            Span::styled(
                " ↑ update available — press `u` to update ",
                theme.badge_warn(),
            )
        } else {
            Span::styled(" ✓ synced with lockfile ", theme.badge_ok())
        };

        let remote_label = repo
            .remote_commit
            .as_deref()
            .unwrap_or(if app.offline_mode {
                "(offline — press `c` to check upstream)"
            } else {
                "-"
            });

        let upstream_is_hovered = app.hovered_link_target == Some(0)
            && resolved_meta.is_some_and(|m| !m.is_local && m.browse_url.is_some());
        let store_link_idx =
            usize::from(resolved_meta.is_some_and(|m| !m.is_local && m.browse_url.is_some()));
        let store_is_hovered = app.hovered_link_target == Some(store_link_idx);

        let upstream_line = match resolved_meta {
            Some(meta) if meta.is_local => Line::from(vec![
                Span::styled("Upstream  : ", theme.kv_label()),
                Span::styled(
                    meta.upstream_url.clone().unwrap_or_default(),
                    theme.path_link(),
                ),
                Span::styled(" (local)", theme.muted()),
            ]),
            Some(meta) if meta.upstream_url.is_some() => Line::from(vec![
                Span::styled("Upstream  : ", theme.kv_label()),
                Span::styled(
                    meta.upstream_url.clone().unwrap_or_default(),
                    if upstream_is_hovered {
                        theme.link_hover()
                    } else {
                        theme.link()
                    },
                ),
                Span::styled(
                    "⬈",
                    if upstream_is_hovered {
                        theme.link_hover()
                    } else {
                        theme.accent()
                    },
                ),
            ]),
            _ => Line::from(vec![
                Span::styled("Upstream  : ", theme.kv_label()),
                Span::styled("(local / unresolved source)", theme.muted()),
            ]),
        };

        let repo_store_path = format_repo_store_path(&app.cwd, &app.store_dir, &repo.repo);
        let repo_store_abs = app
            .cwd
            .join(&app.store_dir)
            .join(&repo.repo)
            .display()
            .to_string();

        let source_style =
            if repo.source.starts_with("https://") || repo.source.starts_with("http://") {
                theme.link()
            } else {
                Style::new()
            };

        let mut lines = vec![
            Line::from(vec![
                Span::styled("Repository: ", theme.kv_label()),
                Span::styled(repo.repo.clone(), theme.bold()),
            ]),
            Line::from(vec![
                Span::styled("Source    : ", theme.kv_label()),
                Span::styled(repo.source.clone(), source_style),
            ]),
            upstream_line,
            Line::from(vec![
                Span::styled("Store     : ", theme.kv_label()),
                Span::styled(
                    repo_store_path.clone(),
                    if store_is_hovered {
                        theme.link_hover()
                    } else {
                        theme.path_link()
                    },
                ),
            ]),
        ];

        if let Some(subpath) = resolved_meta.and_then(|m| m.subpath.as_deref()) {
            lines.push(kv_line("Subpath   ", subpath, theme));
        }

        lines.extend([
            kv_line(
                "Git ref   ",
                repo.git_ref.as_deref().unwrap_or("(default branch)"),
                theme,
            ),
            Line::from(vec![
                Span::styled("Locked SHA: ", theme.kv_label()),
                Span::styled(
                    repo.locked_commit
                        .as_deref()
                        .unwrap_or("(unlocked)")
                        .to_string(),
                    if repo.locked_commit.is_some() {
                        Style::new()
                    } else {
                        theme.muted()
                    },
                ),
            ]),
            Line::from(vec![
                Span::styled("Remote SHA: ", theme.kv_label()),
                Span::styled(
                    remote_label.to_string(),
                    if repo.remote_commit.is_some() {
                        Style::new()
                    } else {
                        theme.muted()
                    },
                ),
            ]),
        ]);

        if let Some(locked_sha) = repo.locked_commit.as_deref() {
            let short_lock = &locked_sha[..locked_sha.len().min(7)];
            let mut lineage_spans = vec![
                Span::styled("Lineage   : ", theme.kv_label()),
                Span::styled(short_lock.to_string(), theme.bold()),
            ];
            if let Some(rem_sha) = repo.remote_commit.as_deref() {
                let short_rem = &rem_sha[..rem_sha.len().min(7)];
                if repo.update_available {
                    lineage_spans.push(Span::styled(" ──▶ ", theme.warn_bold()));
                    lineage_spans.push(Span::styled(short_rem.to_string(), theme.warn_bold()));
                } else {
                    lineage_spans.push(Span::styled(" ──● ", theme.ok_bold()));
                    lineage_spans.push(Span::styled("HEAD synced", theme.ok()));
                }
            } else if app.offline_mode {
                lineage_spans.push(Span::styled(" ──○ offline", theme.muted()));
            }
            lines.push(Line::from(lineage_spans));
        }

        lines.push(Line::from(vec![
            Span::styled("Status    : ", theme.kv_label()),
            sync_state,
        ]));

        if let Some(cfg) = manifest_cfg {
            if let Some(skills) = &cfg.skills
                && !skills.is_empty()
            {
                lines.push(kv_line("Filter    ", &skills.join(", "), theme));
            }
            if let Some(exclude) = &cfg.exclude
                && !exclude.is_empty()
            {
                lines.push(kv_line("Exclude   ", &exclude.join(", "), theme));
            }
            if let Some(rename) = &cfg.rename
                && !rename.is_empty()
            {
                let pairs = rename
                    .iter()
                    .map(|(k, v)| format!("{k} → {v}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                lines.push(kv_line("Rename    ", &pairs, theme));
            }
        }

        if let Some(err) = &repo.remote_error {
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled("Remote error: ", theme.error_bold()),
                Span::raw(err.clone()),
            ]));
        }

        lines.push(Line::from(""));
        let section_title = format!(" Installed Skills ({}) ", repo.skills.len());
        let ok_skills = repo
            .skills
            .iter()
            .filter(|s| s.health == SkillHealth::Ok)
            .count();
        let bad_skills = repo.skills.len().saturating_sub(ok_skills);
        let mut sec_spans = vec![
            Span::styled("──", theme.chrome()),
            Span::styled(section_title, theme.accent_bold()),
        ];
        if !repo.skills.is_empty() && inner_w >= 48 {
            sec_spans.push(Span::styled("── ", theme.chrome()));
            sec_spans.push(Span::styled(format!("● {ok_skills} ok"), theme.ok()));
            if bad_skills > 0 {
                sec_spans.push(Span::styled(" · ", theme.chrome()));
                sec_spans.push(Span::styled(
                    format!("Δ {bad_skills} attention"),
                    theme.error_bold(),
                ));
            }
            sec_spans.push(Span::raw(" "));
        }
        let sec_used: usize = sec_spans.iter().map(Span::width).sum();
        let sec_trail = inner_w.saturating_sub(sec_used);
        if sec_trail > 0 {
            sec_spans.push(Span::styled("─".repeat(sec_trail), theme.chrome()));
        }
        lines.push(Line::from(sec_spans));

        if repo.skills.is_empty() {
            lines.push(Line::from(Span::styled(
                "  (no skills locked yet — press `i` to install)",
                theme.muted(),
            )));
        }

        let (mut meta_wrapped, row_map) = prewrap_inspector_lines_with_map(&lines, inner_w);
        let meta_h = meta_wrapped.len();

        let (table_buf, table_skill_ranges) = if repo.skills.is_empty() {
            (None, Vec::new())
        } else {
            let (tb, ranges) = render_installed_skills_table(
                &repo.skills,
                inner.width,
                app.hovered_repo_skill_row,
                theme,
            );
            (Some(tb), ranges)
        };
        let table_h = table_buf.as_ref().map_or(0, |b| usize::from(b.area.height));

        let mut warn_lines = Vec::new();
        append_global_warnings(&mut warn_lines, &app.report, theme);
        let warn_wrapped = prewrap_plain_lines(&warn_lines, inner_w);

        let total_content_rows = meta_h + table_h + warn_wrapped.len();
        let total_lines = u16::try_from(total_content_rows).unwrap_or(u16::MAX);
        state.max_preview_scroll = total_lines.saturating_sub(inner.height);
        state.preview_scroll = state.preview_scroll.min(state.max_preview_scroll);

        let scroll_y = usize::from(state.preview_scroll);
        let visible_row_y = |wrapped_idx: usize| -> Option<u16> {
            if wrapped_idx >= scroll_y && wrapped_idx - scroll_y < usize::from(inner.height) {
                u16::try_from(usize::from(inner.y) + (wrapped_idx - scroll_y)).ok()
            } else {
                None
            }
        };

        state.repo_skill_rows.clear();
        for (rel_table_y, row_height, skill_name) in table_skill_ranges {
            let doc_start = meta_h + rel_table_y;
            let doc_end = doc_start + row_height;
            let vis_start = doc_start.max(scroll_y);
            let vis_end = doc_end.min(scroll_y + usize::from(inner.height));
            if vis_start < vis_end
                && let (Ok(y), Ok(h)) = (
                    u16::try_from(usize::from(inner.y) + (vis_start - scroll_y)),
                    u16::try_from(vis_end - vis_start),
                )
            {
                state.repo_skill_rows.push((
                    Rect::new(inner.x, y, inner.width, h),
                    repo.repo.clone(),
                    skill_name,
                ));
            }
        }

        // Register clickable hyperlink targets & inline chips on Upstream and Store rows.
        if let Some(url) = resolved_meta.and_then(|m| m.browse_url.clone())
            && let Some(&(start_row, count)) = row_map.get(2)
        {
            if let Some(y) = visible_row_y(start_row) {
                let link_x = inner.x.saturating_add(12);
                let link_w =
                    u16::try_from(meta_wrapped[start_row].width().saturating_sub(12).max(1))
                        .unwrap_or(1)
                        .min(inner.width.saturating_sub(12));
                if link_w > 0 {
                    state.link_targets.push((
                        Rect::new(link_x, y, link_w, 1),
                        InlineAction::OpenUrl(url.clone()),
                    ));
                }
            }
            let target_row = start_row + count.saturating_sub(1);
            if let Some(line) = meta_wrapped.get_mut(target_row) {
                let row = InlineChipRow {
                    x: inner.x,
                    y: visible_row_y(target_row),
                    max_width: inner_w,
                    hovered_inline: app.hovered_inline_button,
                    theme,
                };
                push_inline_chip(
                    line,
                    " ⎘ ",
                    InlineAction::CopyText {
                        label: "URL".to_string(),
                        value: url,
                    },
                    row,
                    &mut state.inline_buttons,
                );
            }
        }
        if let Some(&(start_row, count)) = row_map.get(3) {
            if let Some(y) = visible_row_y(start_row) {
                let link_x = inner.x.saturating_add(12);
                let link_w = u16::try_from(display_width(&repo_store_path))
                    .unwrap_or(1)
                    .min(inner.width.saturating_sub(12));
                if link_w > 0 {
                    state.link_targets.push((
                        Rect::new(link_x, y, link_w, 1),
                        InlineAction::CopyText {
                            label: "store path".to_string(),
                            value: repo_store_abs.clone(),
                        },
                    ));
                }
            }
            let target_row = start_row + count.saturating_sub(1);
            if let Some(line) = meta_wrapped.get_mut(target_row) {
                push_inline_chip(
                    line,
                    " ⎘ ",
                    InlineAction::CopyText {
                        label: "store path".to_string(),
                        value: repo_store_abs,
                    },
                    InlineChipRow {
                        x: inner.x,
                        y: visible_row_y(target_row),
                        max_width: inner_w,
                        hovered_inline: app.hovered_inline_button,
                        theme,
                    },
                    &mut state.inline_buttons,
                );
            }
        }

        block.render(area, buf);

        for vy in 0..usize::from(inner.height) {
            let doc_y = scroll_y + vy;
            let Ok(dst_y) = u16::try_from(usize::from(inner.y) + vy) else {
                break;
            };
            let row_rect = Rect::new(inner.x, dst_y, inner.width, 1);
            if doc_y < meta_h {
                Paragraph::new(meta_wrapped[doc_y].clone()).render(row_rect, buf);
            } else if doc_y < meta_h + table_h {
                if let Some(tb) = &table_buf
                    && let Ok(src_y) = u16::try_from(doc_y - meta_h)
                {
                    for dx in 0..inner.width {
                        buf[(inner.x + dx, dst_y)] = tb[(dx, src_y)].clone();
                    }
                }
            } else {
                let warn_idx = doc_y - meta_h - table_h;
                if let Some(wline) = warn_wrapped.get(warn_idx) {
                    Paragraph::new(wline.clone()).render(row_rect, buf);
                }
            }
        }
        paint_hovered_link_target(&state.link_targets, app.hovered_link_target, buf, theme);

        if total_lines > inner.height {
            render_vertical_scrollbar_buf(
                area,
                buf,
                usize::from(state.max_preview_scroll) + 1,
                usize::from(state.preview_scroll),
                theme.scrollbar_track(focused),
                theme.scrollbar_thumb(focused),
            );
        }
    }
}

/// Renders `Installed Skills` using a genuine Ratatui `Table` widget with aligned column headers,
/// health pills, underlined symlink path links, and full-width row hover highlighting.
fn render_installed_skills_table(
    skills: &[SkillStatusEntry],
    width: u16,
    hovered_skill_idx: Option<usize>,
    theme: Theme,
) -> (Buffer, Vec<(usize, usize, String)>) {
    let inner_w = usize::from(width);
    let name_w = skills
        .iter()
        .map(|s| display_width(&s.skill))
        .max()
        .unwrap_or(5)
        .max(5);
    let health_w = skills
        .iter()
        .map(|s| display_width(s.health.as_ref()))
        .max()
        .unwrap_or(2)
        .max(2);
    let link_w = skills
        .iter()
        .map(|s| display_width(&s.link_path))
        .max()
        .unwrap_or(0);
    let store_w = skills
        .iter()
        .map(|s| display_width(&s.store_path))
        .max()
        .unwrap_or(0);

    let prefix_w = 4 + name_w + 2 + health_w;
    let fits_single_line = inner_w > 0 && prefix_w + 2 + link_w + 3 + store_w <= inner_w;
    let fits_two_line = inner_w > 0 && prefix_w + 2 + link_w <= inner_w && 16 + store_w <= inner_w;

    let row_h: usize = if fits_single_line {
        1
    } else if fits_two_line {
        2
    } else {
        3
    };
    let row_h_u16 = u16::try_from(row_h).unwrap_or(1);
    let header_h: usize = 1;
    let total_h = u16::try_from(header_h + skills.len() * row_h)
        .unwrap_or(u16::MAX)
        .max(1);
    let mut table_buf = Buffer::empty(Rect::new(0, 0, width, total_h));
    let mut ranges_out = Vec::with_capacity(skills.len());

    if fits_single_line {
        let col0_w = u16::try_from(4 + name_w).unwrap_or(12);
        let col1_w = u16::try_from(health_w).unwrap_or(2);
        let health_hdr = if health_w >= 6 { "HEALTH" } else { "ST" };
        let header = Row::new(vec![
            Cell::from(Span::styled("  SKILL", theme.muted())),
            Cell::from(Span::styled(health_hdr, theme.muted())),
            Cell::from(Span::styled("SYMLINK → STORE", theme.muted())),
        ])
        .height(1);

        let mut cur_y = header_h;
        let rows: Vec<Row<'static>> = skills
            .iter()
            .enumerate()
            .map(|(idx, skill)| {
                let is_hovered = hovered_skill_idx == Some(idx);
                let (glyph, glyph_style, pill_style) = skill_health_styles(skill.health, theme);
                let health_label = skill.health.as_ref().to_string();
                let link_pad = link_w.saturating_sub(display_width(&skill.link_path));

                let col0 = Cell::from(Line::from(vec![
                    Span::raw("  "),
                    Span::styled(format!("{glyph} "), glyph_style),
                    Span::styled(skill.skill.clone(), theme.surface_text_bold(is_hovered)),
                ]));
                let col1 = Cell::from(Line::from(Span::styled(health_label, pill_style)));
                let col2 = Cell::from(Line::from(vec![
                    Span::styled(skill.link_path.clone(), theme.path_link()),
                    Span::raw(" ".repeat(link_pad)),
                    Span::styled(" → ", theme.chrome()),
                    Span::styled(skill.store_path.clone(), theme.muted()),
                ]));

                ranges_out.push((cur_y, 1, skill.skill.clone()));
                cur_y += 1;

                let mut r = Row::new(vec![col0, col1, col2]).height(1);
                if is_hovered {
                    r = r.style(theme.tree_hover());
                }
                r
            })
            .collect();

        let table = Table::new(
            rows,
            [
                Constraint::Length(col0_w),
                Constraint::Length(col1_w),
                Constraint::Fill(1),
            ],
        )
        .header(header)
        .column_spacing(2);
        Widget::render(table, table_buf.area, &mut table_buf);
    } else {
        let hdr_health_w = skills
            .iter()
            .map(|s| display_width(s.health.as_ref()))
            .max()
            .unwrap_or(2);
        let hdr_name_w = skills
            .iter()
            .map(|s| display_width(&s.skill))
            .max()
            .unwrap_or(5)
            .max(5);
        let header_line = if fits_two_line {
            Line::from(vec![
                Span::styled(
                    format!("    {:<width$}  ", "SKILL", width = hdr_name_w),
                    theme.muted(),
                ),
                Span::styled(
                    format!("{:<width$}  ", "ST", width = hdr_health_w.max(2)),
                    theme.muted(),
                ),
                Span::styled("SYMLINK / STORE", theme.muted()),
            ])
        } else {
            Line::from(Span::styled("  SKILL / PATHS", theme.muted()))
        };
        let header = Row::new(vec![Cell::from(header_line)]).height(1);

        let mut cur_y = header_h;
        let rows: Vec<Row<'static>> = skills
            .iter()
            .enumerate()
            .map(|(idx, skill)| {
                let is_hovered = hovered_skill_idx == Some(idx);
                let (glyph, glyph_style, pill_style) = skill_health_styles(skill.health, theme);
                let health_label = skill.health.as_ref();

                let cell_lines = if fits_two_line {
                    let skill_name_max = skills
                        .iter()
                        .map(|s| display_width(&s.skill))
                        .max()
                        .unwrap_or(0);
                    let skill_health_max = skills
                        .iter()
                        .map(|s| display_width(s.health.as_ref()))
                        .max()
                        .unwrap_or(2);
                    let name_pad = skill_name_max.saturating_sub(display_width(&skill.skill));
                    let health_pad = skill_health_max.saturating_sub(display_width(health_label));
                    vec![
                        Line::from(vec![
                            Span::raw("  "),
                            Span::styled(format!("{glyph} "), glyph_style),
                            Span::styled(
                                format!("{}{}", skill.skill, " ".repeat(name_pad)),
                                theme.surface_text_bold(is_hovered),
                            ),
                            Span::raw("  "),
                            Span::styled(health_label.to_string(), pill_style),
                            Span::raw(" ".repeat(health_pad + 2)),
                            Span::styled(skill.link_path.clone(), theme.path_link()),
                        ]),
                        Line::from(vec![
                            Span::styled("      └─ store: ", theme.chrome()),
                            Span::styled(skill.store_path.clone(), theme.muted()),
                        ]),
                    ]
                } else {
                    let max_name = inner_w
                        .saturating_sub(6 + display_width(health_label))
                        .max(6);
                    let shown_name = truncate_right(&skill.skill, max_name);
                    let path_budget = inner_w.saturating_sub(14).max(8);
                    vec![
                        Line::from(vec![
                            Span::raw("  "),
                            Span::styled(format!("{glyph} "), glyph_style),
                            Span::styled(shown_name, theme.surface_text_bold(is_hovered)),
                            Span::raw("  "),
                            Span::styled(health_label.to_string(), pill_style),
                        ]),
                        Line::from(vec![
                            Span::styled("    ├─ link : ", theme.chrome()),
                            Span::styled(
                                truncate_left(&skill.link_path, path_budget),
                                theme.path_link(),
                            ),
                        ]),
                        Line::from(vec![
                            Span::styled("    └─ store: ", theme.chrome()),
                            Span::styled(
                                truncate_left(&skill.store_path, path_budget),
                                theme.muted(),
                            ),
                        ]),
                    ]
                };

                ranges_out.push((cur_y, row_h, skill.skill.clone()));
                cur_y += row_h;

                let mut r = Row::new(vec![Cell::from(cell_lines)]).height(row_h_u16);
                if is_hovered {
                    r = r.style(theme.tree_hover());
                }
                r
            })
            .collect();

        let table = Table::new(rows, [Constraint::Fill(1)]).header(header);
        Widget::render(table, table_buf.area, &mut table_buf);
    }

    (table_buf, ranges_out)
}

fn skill_health_styles(health: SkillHealth, theme: Theme) -> (&'static str, Style, Style) {
    match health {
        SkillHealth::Ok => ("●", theme.ok(), theme.ok_bold()),
        SkillHealth::Unlinked => ("○", theme.warn_bold(), theme.badge_warn()),
        SkillHealth::Modified => ("Δ", theme.error_bold(), theme.badge_error()),
        SkillHealth::Missing => ("✗", theme.error_bold(), theme.badge_error()),
        SkillHealth::BrokenLink => ("!", theme.error_bold(), theme.badge_error()),
    }
}

fn render_repo_inspector(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &mut TuiApp,
    repo_idx: usize,
    focused: bool,
    hovered: bool,
) {
    let mut state = RepoInspectorState {
        preview_scroll: app.preview_scroll,
        max_preview_scroll: app.max_preview_scroll,
        inline_buttons: std::mem::take(&mut app.regions.inline_buttons),
        link_targets: std::mem::take(&mut app.regions.link_targets),
        repo_skill_rows: std::mem::take(&mut app.regions.repo_skill_rows),
    };
    frame.render_stateful_widget(
        RepoInspector {
            app,
            repo_idx,
            focused,
            hovered,
        },
        area,
        &mut state,
    );
    app.preview_scroll = state.preview_scroll;
    app.max_preview_scroll = state.max_preview_scroll;
    app.regions.inline_buttons = state.inline_buttons;
    app.regions.link_targets = state.link_targets;
    app.regions.repo_skill_rows = state.repo_skill_rows;
}

/// Renders a selected skill as TWO dedicated, independent panels on the right side:
/// 1. **Skill Details Panel** (`skill_details_outer`) — collapsible (`m`), hideable (`M`), and
///    drag/keyboard-resizable (`{`/`}` or drag `⋯─⋯─⋯`), with underlined clickable URL & path links.
/// 2. **Document Preview Panel** (`preview_outer`) — independent bordered document viewport with
///    live active-section radar, `§ Outline` chip, border-integrated scrollbar, and clickable links.
fn render_skill_inspector(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &mut TuiApp,
    repo_idx: usize,
    skill_idx: usize,
    focused: bool,
) -> Option<(u16, u16)> {
    let theme = app.theme;
    let repo = &app.report.repos[repo_idx];
    let skill = &repo.skills[skill_idx];
    let skill_name = skill.skill.clone();
    let repo_name = skill.repo.clone();
    let store_rel = skill.store_path.clone();
    let link_rel = skill.link_path.clone();
    let health = skill.health;
    let expected_hash = skill.expected_hash.clone();
    let actual_hash = skill.actual_hash.clone();
    let locked_sha_short = repo
        .locked_commit
        .as_deref()
        .map(|s| s[..s.len().min(7)].to_string());
    let git_ref = repo.git_ref.clone();
    let browse_url = app
        .resolved_meta_for(&repo_name)
        .and_then(|m| m.browse_url.clone());

    let health_span = match health {
        SkillHealth::Ok => Span::styled(" ● ok ", theme.badge_ok()),
        SkillHealth::Unlinked => Span::styled(" ○ unlinked ", theme.badge_warn()),
        SkillHealth::Modified => Span::styled(" Δ modified ", theme.badge_error()),
        SkillHealth::Missing => Span::styled(" ✗ missing ", theme.badge_error()),
        SkillHealth::BrokenLink => Span::styled(" ! broken-link ", theme.badge_error()),
    };

    let store_abs = app.cwd.join(&store_rel);
    let link_abs = app.cwd.join(&link_rel);
    let active_file_path = store_abs.join(
        app.active_skill_file()
            .map_or("SKILL.md", |f| f.rel_path.as_str()),
    );
    let file_count = app.skill_files.len().max(1);
    let inner_w = usize::from(area.width.saturating_sub(4));

    let effective_mode = if area.height < 8 {
        SkillDetailsMode::Hidden
    } else {
        app.skill_details_mode
    };

    // Build metadata rows for the dedicated Skill Details panel when visible.
    let compact_details = area.height < 15;
    let mut details_lines: Vec<Line<'static>> = Vec::new();
    let mut store_row_idx: Option<usize> = None;
    let mut link_row_idx: Option<usize> = None;
    let mut upstream_row_idx: Option<usize> = None;
    let mut files_row_idx: Option<usize> = None;

    if effective_mode == SkillDetailsMode::Expanded {
        if compact_details {
            details_lines.push(Line::from(vec![
                Span::styled("Store ", theme.kv_label()),
                Span::styled(
                    truncate_left(&store_rel, inner_w.saturating_sub(26).max(10)),
                    theme.path_link(),
                ),
                Span::styled("  ·  ", theme.chrome()),
                Span::styled("Link ", theme.kv_label()),
                Span::styled(
                    truncate_left(&link_rel, inner_w.saturating_sub(26).max(10)),
                    theme.path_link(),
                ),
            ]));
            let mut int_line = build_integrity_line(
                expected_hash.as_deref(),
                actual_hash.as_deref(),
                locked_sha_short.as_deref(),
                git_ref.as_deref(),
                theme,
            );
            if file_count > 1 {
                int_line.spans.push(Span::styled(
                    format!("  ·  {file_count} file(s)"),
                    theme.muted(),
                ));
            }
            details_lines.push(int_line);
            if file_count > 1 {
                files_row_idx = Some(details_lines.len());
                details_lines.push(Line::from(""));
            }
        } else {
            store_row_idx = Some(details_lines.len());
            let store_hovered = app.hovered_link_target == Some(0);
            details_lines.push(Line::from(vec![
                Span::styled("Store    : ", theme.kv_label()),
                Span::styled(
                    store_rel.clone(),
                    if store_hovered {
                        theme.link_hover()
                    } else {
                        theme.path_link()
                    },
                ),
            ]));

            link_row_idx = Some(details_lines.len());
            let link_hovered = app.hovered_link_target == Some(1);
            details_lines.push(Line::from(vec![
                Span::styled("Symlink  : ", theme.kv_label()),
                Span::styled(
                    link_rel.clone(),
                    if link_hovered {
                        theme.link_hover()
                    } else {
                        theme.path_link()
                    },
                ),
            ]));

            if let Some(url) = &browse_url {
                upstream_row_idx = Some(details_lines.len());
                let up_hovered = app.hovered_link_target == Some(2);
                details_lines.push(Line::from(vec![
                    Span::styled("Upstream : ", theme.kv_label()),
                    Span::styled(
                        url.clone(),
                        if up_hovered {
                            theme.link_hover()
                        } else {
                            theme.link()
                        },
                    ),
                    Span::styled(
                        "⬈",
                        if up_hovered {
                            theme.link_hover()
                        } else {
                            theme.accent()
                        },
                    ),
                ]));
            }

            details_lines.push(build_integrity_line(
                expected_hash.as_deref(),
                actual_hash.as_deref(),
                locked_sha_short.as_deref(),
                git_ref.as_deref(),
                theme,
            ));
            files_row_idx = Some(details_lines.len());
            details_lines.push(Line::from(""));
        }
        append_global_warnings(&mut details_lines, &app.report, theme);
    } else if effective_mode == SkillDetailsMode::Collapsed {
        let short_sha = expected_hash
            .as_deref()
            .map(|s| s.chars().take(10).collect::<String>())
            .unwrap_or_else(|| "-".to_string());
        let mut summary_spans = vec![
            Span::styled(format!("✓ {short_sha}…"), theme.ok()),
            Span::styled("  ·  ", theme.chrome()),
            Span::styled(
                truncate_left(&link_rel, inner_w.saturating_sub(36).max(12)),
                if app.hovered_link_target == Some(0) {
                    theme.link_hover()
                } else {
                    theme.path_link()
                },
            ),
        ];
        if let Some(url) = &browse_url
            && inner_w >= 54
        {
            let up_hovered = app.hovered_link_target == Some(1);
            summary_spans.push(Span::styled("  ·  ", theme.chrome()));
            summary_spans.push(Span::styled(
                truncate_right(url, inner_w.saturating_sub(43).max(14)),
                if up_hovered {
                    theme.link_hover()
                } else {
                    theme.link()
                },
            ));
            summary_spans.push(Span::styled(
                "⬈",
                if up_hovered {
                    theme.link_hover()
                } else {
                    theme.accent()
                },
            ));
        }
        details_lines.push(Line::from(summary_spans));
    }

    let (details_rect, preview_rect) = match effective_mode {
        SkillDetailsMode::Hidden => {
            app.max_skill_details_scroll = 0;
            (None, area)
        }
        SkillDetailsMode::Collapsed => {
            app.max_skill_details_scroll = 0;
            let h = 3u16.min(area.height.saturating_sub(5).max(1));
            let [d, p] = area.layout(&Layout::vertical([
                Constraint::Length(h),
                Constraint::Fill(1),
            ]));
            (Some(d), p)
        }
        SkillDetailsMode::Expanded => {
            let auto_rows = u16::try_from(details_lines.len()).unwrap_or(4) + 2;
            let max_h = area.height.saturating_sub(6).max(4);
            let default_h = if compact_details {
                auto_rows.min(5)
            } else {
                auto_rows
            };
            let h = app
                .skill_details_height
                .unwrap_or(default_h)
                .clamp(4.min(area.height), max_h);
            let [d, p] = area.layout(&Layout::vertical([
                Constraint::Length(h),
                Constraint::Fill(1),
            ]));
            (Some(d), p)
        }
    };

    app.regions.skill_details_outer = details_rect;
    app.regions.preview_outer = preview_rect;

    let hovered_details = details_rect.is_some()
        && (app.hovered_pane == Some(HoveredPane::SkillDetails)
            || app.hovered_pane == Some(HoveredPane::SkillDetailsSplitHandle)
            || app.dragging_skill_details);
    let details_active = (focused && hovered_details) || app.dragging_skill_details;
    let preview_active = focused && !details_active;

    // Render dedicated Skill Details Panel when visible (`Expanded` or `Collapsed`).
    if let Some(d_rect) = details_rect {
        let is_collapsed = effective_mode == SkillDetailsMode::Collapsed;
        let chevron = if is_collapsed { "▸ " } else { "▾ " };
        let fold_chip = if is_collapsed { " m open " } else { " m fold " };
        let hide_chip = " M hide ";

        let left_title_plain = format!(" {chevron}Skill: {skill_name} ({repo_name}) ");
        let left_title_w = u16::try_from(display_width(&left_title_plain)).unwrap_or(0);
        if d_rect.x.saturating_add(1).saturating_add(left_title_w)
            < d_rect.x.saturating_add(d_rect.width)
        {
            app.regions.skill_details_controls.push((
                Rect::new(d_rect.x + 1, d_rect.y, left_title_w, 1),
                SkillDetailsControl::ToggleCollapse,
            ));
        }

        let title_hovered = app.hovered_skill_details_control == Some(0);
        let left_title = if title_hovered {
            Line::from(Span::styled(left_title_plain, theme.tab_hover()))
        } else {
            Line::from(vec![
                Span::styled(format!(" {chevron}"), theme.accent_bold()),
                Span::styled("Skill: ", theme.muted()),
                Span::styled(skill_name.clone(), theme.bold()),
                Span::styled(format!(" ({repo_name}) "), theme.muted()),
            ])
        };

        // Right-aligned status pill + clickable `[m fold]` & `[M hide]` control chips.
        let show_ctrl_chips = usize::from(d_rect.width)
            >= usize::from(left_title_w)
                + health_span.width()
                + display_width(fold_chip)
                + display_width(hide_chip)
                + 6;

        let right_title = if show_ctrl_chips {
            let fold_w = u16::try_from(display_width(fold_chip)).unwrap_or(0);
            let hide_w = u16::try_from(display_width(hide_chip)).unwrap_or(0);
            let right_edge = d_rect.x.saturating_add(d_rect.width).saturating_sub(2);
            let hide_x = right_edge.saturating_sub(hide_w);
            let fold_x = hide_x.saturating_sub(1).saturating_sub(fold_w);

            let fold_ctrl_idx = app.regions.skill_details_controls.len();
            app.regions.skill_details_controls.push((
                Rect::new(fold_x, d_rect.y, fold_w, 1),
                SkillDetailsControl::ToggleCollapse,
            ));
            let hide_ctrl_idx = app.regions.skill_details_controls.len();
            app.regions.skill_details_controls.push((
                Rect::new(hide_x, d_rect.y, hide_w, 1),
                SkillDetailsControl::ToggleHide,
            ));

            let fold_style = if app.hovered_skill_details_control == Some(fold_ctrl_idx) {
                theme.tab_hover()
            } else {
                theme.badge_muted()
            };
            let hide_style = if app.hovered_skill_details_control == Some(hide_ctrl_idx) {
                theme.tab_hover()
            } else {
                theme.badge_muted()
            };

            Line::from(vec![
                Span::raw(" "),
                health_span.clone(),
                Span::raw(" "),
                Span::styled(fold_chip, fold_style),
                Span::raw(" "),
                Span::styled(hide_chip, hide_style),
                Span::raw(" "),
            ])
        } else {
            Line::from(health_span.clone())
        };

        let details_block = Block::default()
            .borders(Borders::ALL)
            .padding(Padding::horizontal(1))
            .border_type(theme.pane_border_type(details_active))
            .border_style(theme.pane_border_interactive(details_active, hovered_details))
            .title(left_title)
            .title(right_title.right_aligned());
        let d_inner = details_block.inner(d_rect);

        if effective_mode == SkillDetailsMode::Expanded {
            let d_scroll = usize::from(app.skill_details_scroll);
            let vis_row_y = |row_idx: usize| -> Option<u16> {
                if row_idx >= d_scroll && row_idx - d_scroll < usize::from(d_inner.height) {
                    u16::try_from(usize::from(d_inner.y) + (row_idx - d_scroll)).ok()
                } else {
                    None
                }
            };

            if let Some(idx) = store_row_idx {
                let y_opt = vis_row_y(idx);
                if let Some(y) = y_opt {
                    let lx = d_inner.x.saturating_add(11);
                    let lw = u16::try_from(display_width(&store_rel))
                        .unwrap_or(1)
                        .min(d_inner.width.saturating_sub(11));
                    if lw > 0 {
                        app.regions.link_targets.push((
                            Rect::new(lx, y, lw, 1),
                            InlineAction::OpenInEditor(active_file_path.clone()),
                        ));
                    }
                }
                let row = InlineChipRow {
                    x: d_inner.x,
                    y: y_opt,
                    max_width: usize::from(d_inner.width),
                    hovered_inline: app.hovered_inline_button,
                    theme,
                };
                push_inline_chip(
                    &mut details_lines[idx],
                    " ⎘ ",
                    InlineAction::CopyText {
                        label: "store path".to_string(),
                        value: store_abs.display().to_string(),
                    },
                    row,
                    &mut app.regions.inline_buttons,
                );
                push_inline_chip(
                    &mut details_lines[idx],
                    " ✎ ",
                    InlineAction::OpenInEditor(active_file_path),
                    row,
                    &mut app.regions.inline_buttons,
                );
            }
            if let Some(idx) = link_row_idx {
                let y_opt = vis_row_y(idx);
                if let Some(y) = y_opt {
                    let lx = d_inner.x.saturating_add(11);
                    let lw = u16::try_from(display_width(&link_rel))
                        .unwrap_or(1)
                        .min(d_inner.width.saturating_sub(11));
                    if lw > 0 {
                        app.regions.link_targets.push((
                            Rect::new(lx, y, lw, 1),
                            InlineAction::CopyText {
                                label: "symlink path".to_string(),
                                value: link_abs.display().to_string(),
                            },
                        ));
                    }
                }
                push_inline_chip(
                    &mut details_lines[idx],
                    " ⎘ ",
                    InlineAction::CopyText {
                        label: "symlink path".to_string(),
                        value: link_abs.display().to_string(),
                    },
                    InlineChipRow {
                        x: d_inner.x,
                        y: y_opt,
                        max_width: usize::from(d_inner.width),
                        hovered_inline: app.hovered_inline_button,
                        theme,
                    },
                    &mut app.regions.inline_buttons,
                );
            }
            if let (Some(idx), Some(url)) = (upstream_row_idx, browse_url.clone()) {
                let y_opt = vis_row_y(idx);
                if let Some(y) = y_opt {
                    let lx = d_inner.x.saturating_add(11);
                    let lw = u16::try_from(display_width(&url) + 1)
                        .unwrap_or(1)
                        .min(d_inner.width.saturating_sub(11));
                    if lw > 0 {
                        app.regions
                            .link_targets
                            .push((Rect::new(lx, y, lw, 1), InlineAction::OpenUrl(url.clone())));
                    }
                }
                let row = InlineChipRow {
                    x: d_inner.x,
                    y: y_opt,
                    max_width: usize::from(d_inner.width),
                    hovered_inline: app.hovered_inline_button,
                    theme,
                };
                push_inline_chip(
                    &mut details_lines[idx],
                    " ⎘ ",
                    InlineAction::CopyText {
                        label: "URL".to_string(),
                        value: url,
                    },
                    row,
                    &mut app.regions.inline_buttons,
                );
            }
            if let Some(idx) = files_row_idx {
                let y_opt = vis_row_y(idx);
                let mut file_tabs = std::mem::take(&mut app.regions.file_tab_buttons);
                let mut inline_buttons = std::mem::take(&mut app.regions.inline_buttons);
                details_lines[idx] = build_interactive_package_files_line(
                    app,
                    d_inner.x,
                    y_opt,
                    usize::from(d_inner.width),
                    &mut file_tabs,
                    &mut inline_buttons,
                );
                app.regions.file_tab_buttons = file_tabs;
                app.regions.inline_buttons = inline_buttons;
            }

            let total_d_lines = u16::try_from(details_lines.len()).unwrap_or(0);
            app.max_skill_details_scroll = total_d_lines.saturating_sub(d_inner.height);
            app.skill_details_scroll = app.skill_details_scroll.min(app.max_skill_details_scroll);

            let buf = frame.buffer_mut();
            Paragraph::new(details_lines)
                .scroll((app.skill_details_scroll, 0))
                .block(details_block)
                .render(d_rect, buf);
            paint_hovered_link_target(
                &app.regions.link_targets,
                app.hovered_link_target,
                buf,
                theme,
            );

            if total_d_lines > d_inner.height {
                render_vertical_scrollbar_buf(
                    d_rect,
                    buf,
                    usize::from(app.max_skill_details_scroll) + 1,
                    usize::from(app.skill_details_scroll),
                    theme.scrollbar_track(details_active),
                    theme.scrollbar_thumb(details_active),
                );
            }

            // Record & render horizontal resize handle on Skill Details bottom border.
            let seam_y = d_rect.y.saturating_add(d_rect.height.saturating_sub(1));
            app.regions.skill_details_split_handle = Some(Rect::new(
                d_rect.x.saturating_add(1),
                seam_y,
                d_rect.width.saturating_sub(2),
                1,
            ));
            let resize_active = app.hovered_pane == Some(HoveredPane::SkillDetailsSplitHandle)
                || app.dragging_skill_details;
            let mid_x = d_rect.x + d_rect.width / 2;
            if resize_active {
                let hud = format!(" ↕ Details: {} rows (= reset) ", d_rect.height);
                let hud_w = u16::try_from(display_width(&hud)).unwrap_or(0);
                if hud_w + 4 <= d_rect.width {
                    let hx = mid_x.saturating_sub(hud_w / 2);
                    Paragraph::new(Line::from(Span::styled(hud, theme.split_hud())))
                        .render(Rect::new(hx, seam_y, hud_w, 1), buf);
                }
            } else if d_rect.width >= 16 {
                let grip_style = theme.split_handle(false);
                for dx in [-2i16, 0, 2] {
                    if let Ok(gx) = u16::try_from(i32::from(mid_x) + i32::from(dx))
                        && gx > d_rect.x
                        && gx + 1 < d_rect.x + d_rect.width
                        && buf[(gx, seam_y)].symbol() == "─"
                    {
                        buf[(gx, seam_y)].set_symbol("⋯");
                        buf[(gx, seam_y)].set_style(grip_style);
                    }
                }
            }
        } else {
            // Collapsed 1-line summary capsule with clickable symlink & upstream links.
            if d_inner.height >= 1 {
                let short_sha = expected_hash
                    .as_deref()
                    .map(|s| s.chars().take(10).collect::<String>())
                    .unwrap_or_else(|| "-".to_string());
                let prefix_w = display_width(&format!("✓ {short_sha}…  ·  "));
                let shown_link = truncate_left(&link_rel, inner_w.saturating_sub(36).max(12));
                let shown_link_w = display_width(&shown_link);
                if let (Ok(lx), Ok(lw)) = (
                    u16::try_from(usize::from(d_inner.x) + prefix_w),
                    u16::try_from(shown_link_w),
                ) && lx.saturating_add(lw) <= d_inner.x.saturating_add(d_inner.width)
                {
                    app.regions.link_targets.push((
                        Rect::new(lx, d_inner.y, lw, 1),
                        InlineAction::CopyText {
                            label: "symlink path".to_string(),
                            value: link_abs.display().to_string(),
                        },
                    ));
                }
                if let Some(url) = &browse_url
                    && inner_w >= 54
                {
                    let url_off = prefix_w + shown_link_w + 5;
                    let shown_url = truncate_right(url, inner_w.saturating_sub(43).max(14));
                    if let (Ok(ux), Ok(uw)) = (
                        u16::try_from(usize::from(d_inner.x) + url_off),
                        u16::try_from(display_width(&shown_url) + 1),
                    ) && ux.saturating_add(uw) <= d_inner.x.saturating_add(d_inner.width)
                    {
                        app.regions.link_targets.push((
                            Rect::new(ux, d_inner.y, uw, 1),
                            InlineAction::OpenUrl(url.clone()),
                        ));
                    }
                }
            }
            let buf = frame.buffer_mut();
            Paragraph::new(details_lines)
                .block(details_block)
                .render(d_rect, buf);
            paint_hovered_link_target(
                &app.regions.link_targets,
                app.hovered_link_target,
                buf,
                theme,
            );
        }
    }

    // Render dedicated Document Preview Panel (`preview_rect`).
    let p_inner = preview_rect.inner(Margin::new(2, 1));
    let p_inner_w = usize::from(p_inner.width);

    let show_doc_search = app.preview_search_active || !app.preview_search_input.is_empty();
    let has_search_row = show_doc_search && p_inner.height >= 2;
    let viewport_h = if has_search_row {
        p_inner.height.saturating_sub(1)
    } else {
        p_inner.height
    };

    let total_lines = {
        let md_lines = app.cached_preview_lines(p_inner_w, prewrap_plain_lines);
        u16::try_from(md_lines.len()).unwrap_or(u16::MAX)
    };
    app.max_preview_scroll = total_lines.saturating_sub(viewport_h);

    if app.preview_search_needs_jump && matches!(app.modal, ModalState::None) {
        app.preview_search_needs_jump = false;
        if let Some(&target_line) = app.preview_match_lines.get(app.preview_match_idx) {
            app.preview_scroll = adjust_scroll_for_match(
                app.preview_scroll,
                target_line,
                viewport_h,
                app.max_preview_scroll,
            );
        }
    }
    app.preview_scroll = app.preview_scroll.min(app.max_preview_scroll);

    let active_file_label = app
        .active_skill_file()
        .map_or("SKILL.md", |f| f.rel_path.as_str())
        .to_string();
    let active_is_md = app.active_skill_file().is_none_or(|f| f.is_markdown);
    let has_headings = !app.doc_headings().is_empty();
    let active_heading_title = app
        .active_doc_heading(app.preview_scroll)
        .map(|h| h.title.clone());
    let match_part = preview_match_badge_fragment(app);
    let bottom_line = build_preview_bottom_line(
        &match_part,
        app.preview_scroll,
        app.max_preview_scroll,
        total_lines,
        has_headings,
        usize::from(preview_rect.width),
        theme,
    );

    let focus_marker = if preview_active { "▸ " } else { "" };
    let file_glyph = if active_is_md { "◆" } else { "◇" };
    let file_title_core = if file_count > 1 {
        format!(
            "{active_file_label} [{}/{file_count}]",
            app.selected_file_idx + 1
        )
    } else {
        active_file_label
    };

    let mut p_title_spans = vec![
        Span::styled(format!(" {focus_marker}"), theme.accent_bold()),
        Span::styled(format!("{file_glyph} "), theme.accent()),
        Span::styled(file_title_core, theme.accent_bold()),
    ];
    if effective_mode == SkillDetailsMode::Hidden {
        p_title_spans.push(Span::styled(
            format!(" — Skill: {skill_name} ({repo_name})"),
            theme.muted(),
        ));
    }

    // Build interactive right-aligned header controls on the Preview panel top border.
    let mut right_chips: Vec<(String, PreviewBorderHit)> = Vec::new();
    if has_headings {
        right_chips.push((
            " § Outline ".to_string(),
            PreviewBorderHit::Inline(InlineAction::OpenOutline),
        ));
    }
    if file_count > 1 {
        right_chips.push((
            " ◀ ".to_string(),
            PreviewBorderHit::Inline(InlineAction::PrevFile),
        ));
        right_chips.push((
            " ▶ ".to_string(),
            PreviewBorderHit::Inline(InlineAction::NextFile),
        ));
        right_chips.push((
            " All Files ".to_string(),
            PreviewBorderHit::Inline(InlineAction::OpenFilePicker),
        ));
    }
    if effective_mode == SkillDetailsMode::Hidden && area.height >= 8 {
        right_chips.push((
            " + Details (M) ".to_string(),
            PreviewBorderHit::Control(SkillDetailsControl::ShowDetails),
        ));
    }

    let right_chips_w: usize = right_chips
        .iter()
        .map(|(lbl, _)| display_width(lbl) + 1)
        .sum::<usize>()
        + if effective_mode == SkillDetailsMode::Hidden {
            health_span.width() + 2
        } else {
            1
        };

    if let Some(sec_title) = &active_heading_title {
        let cur_left_w: usize = p_title_spans.iter().map(Span::width).sum();
        let avail_sec =
            usize::from(preview_rect.width).saturating_sub(cur_left_w + right_chips_w + 8);
        if avail_sec >= 10 {
            p_title_spans.push(Span::styled(" · § ", theme.muted()));
            p_title_spans.push(Span::styled(
                truncate_right(sec_title, avail_sec),
                theme.muted(),
            ));
        }
    }
    p_title_spans.push(Span::raw(" "));
    let left_p_w: usize = p_title_spans.iter().map(Span::width).sum();

    let mut p_right_spans: Vec<Span<'static>> = Vec::new();
    if left_p_w + right_chips_w + 2 <= usize::from(preview_rect.width) && !right_chips.is_empty() {
        let total_right_cols: usize = (if effective_mode == SkillDetailsMode::Hidden {
            health_span.width() + 1
        } else {
            0
        }) + right_chips
            .iter()
            .enumerate()
            .map(|(i, (lbl, _))| usize::from(i > 0) + display_width(lbl))
            .sum::<usize>()
            + 2; // leading + trailing space

        let mut cur_x = preview_rect
            .x
            .saturating_add(preview_rect.width)
            .saturating_sub(1)
            .saturating_sub(u16::try_from(total_right_cols).unwrap_or(0))
            .saturating_add(1);
        p_right_spans.push(Span::raw(" "));
        if effective_mode == SkillDetailsMode::Hidden {
            let hw = u16::try_from(health_span.width()).unwrap_or(0);
            p_right_spans.push(health_span);
            p_right_spans.push(Span::raw(" "));
            cur_x = cur_x.saturating_add(hw + 1);
        }
        for (i, (lbl, hit)) in right_chips.into_iter().enumerate() {
            if i > 0 {
                p_right_spans.push(Span::raw(" "));
                cur_x = cur_x.saturating_add(1);
            }
            let w = u16::try_from(display_width(&lbl)).unwrap_or(0);
            let rect = Rect::new(cur_x, preview_rect.y, w, 1);
            cur_x = cur_x.saturating_add(w);
            let is_hovered = match hit {
                PreviewBorderHit::Inline(act) => {
                    let idx = app.regions.inline_buttons.len();
                    app.regions
                        .inline_buttons
                        .push(InlineButton { rect, action: act });
                    app.hovered_inline_button == Some(idx)
                }
                PreviewBorderHit::Control(ctrl) => {
                    let idx = app.regions.skill_details_controls.len();
                    app.regions.skill_details_controls.push((rect, ctrl));
                    app.hovered_skill_details_control == Some(idx)
                }
            };
            p_right_spans.push(Span::styled(
                lbl,
                if is_hovered {
                    theme.inline_chip_hover()
                } else {
                    theme.inline_chip()
                },
            ));
        }
        p_right_spans.push(Span::raw(" "));
    }

    let hovered_preview = app.hovered_pane == Some(HoveredPane::Inspector);
    let mut preview_block = Block::default()
        .borders(Borders::ALL)
        .padding(Padding::horizontal(1))
        .border_type(theme.pane_border_type(preview_active))
        .border_style(theme.pane_border_interactive(preview_active, hovered_preview))
        .title(Line::from(p_title_spans))
        .title_bottom(bottom_line.right_aligned());
    if !p_right_spans.is_empty() {
        preview_block = preview_block.title(Line::from(p_right_spans).right_aligned());
    }

    app.last_preview_viewport_h = viewport_h;
    let allow_cursor = matches!(app.modal, ModalState::None);
    let scroll_pos = app.preview_scroll;
    let max_scroll = app.max_preview_scroll;
    let hovered_link_idx = app.hovered_link_target;
    let hovered_inline_idx = app.hovered_inline_button;

    let mut cursor = None;
    let buf = frame.buffer_mut();
    preview_block.render(preview_rect, buf);

    if p_inner.width > 0 && p_inner.height > 0 {
        let content_rect = if has_search_row {
            let [search_row, content_row] = p_inner.layout(&Layout::vertical([
                Constraint::Length(1),
                Constraint::Fill(1),
            ]));
            PreviewSearchBar {
                input: &app.preview_search_input,
                active: app.preview_search_active,
                match_count: app.preview_match_lines.len(),
                match_idx: app.preview_match_idx,
                allow_cursor,
                theme,
            }
            .render(search_row, buf, &mut cursor);
            content_row
        } else {
            p_inner
        };

        let mut link_targets = std::mem::take(&mut app.regions.link_targets);
        let mut inline_buttons = std::mem::take(&mut app.regions.inline_buttons);
        let md_lines = app.cached_preview_lines(p_inner_w, prewrap_plain_lines);
        Paragraph::new(md_lines.to_vec())
            .scroll((scroll_pos, 0))
            .render(content_rect, buf);

        register_visible_markdown_links(
            md_lines,
            usize::from(scroll_pos),
            content_rect,
            buf,
            hovered_link_idx,
            theme,
            &mut link_targets,
        );
        for block in app.doc_code_blocks() {
            if let Some(rect) = code_copy_chip_rect(block, usize::from(scroll_pos), content_rect) {
                let btn_idx = inline_buttons.len();
                let hovered = hovered_inline_idx == Some(btn_idx);
                let recently_copied = app.is_code_block_recently_copied(block.header_line_idx);
                paint_code_copy_chip_feedback(
                    rect,
                    content_rect,
                    buf,
                    hovered,
                    recently_copied,
                    theme,
                );
                inline_buttons.push(InlineButton {
                    rect,
                    action: InlineAction::CopyCodeBlock {
                        lang: block.lang.clone(),
                        content: block.content.clone(),
                        header_line_idx: block.header_line_idx,
                    },
                });
            }
        }
        app.regions.link_targets = link_targets;
        app.regions.inline_buttons = inline_buttons;

        if total_lines > viewport_h && content_rect.height > 0 {
            let sb_rect = Rect::new(
                preview_rect.x,
                content_rect.y,
                preview_rect.width,
                content_rect.height,
            );
            let mut sb_state =
                ScrollbarState::new(usize::from(max_scroll) + 1).position(usize::from(scroll_pos));
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(Some("│"))
                .track_style(theme.scrollbar_track(preview_active))
                .thumb_symbol("┃")
                .thumb_style(theme.scrollbar_thumb(preview_active))
                .render(sb_rect, buf, &mut sb_state);
        }
    }

    cursor
}

fn paint_hovered_link_target(
    link_targets: &[(Rect, InlineAction)],
    hovered_link_target: Option<usize>,
    buf: &mut Buffer,
    theme: Theme,
) {
    let Some(idx) = hovered_link_target else {
        return;
    };
    let Some((rect, _)) = link_targets.get(idx) else {
        return;
    };
    let hover_st = theme.link_hover();
    for y in rect.y..rect.y.saturating_add(rect.height) {
        for x in rect.x..rect.x.saturating_add(rect.width) {
            buf[(x, y)].set_style(hover_st);
        }
    }
}

enum PreviewBorderHit {
    Inline(InlineAction),
    Control(SkillDetailsControl),
}

/// Scans visible rendered Markdown lines for `https://...` / `http://...` URLs (including `[label](url)`
/// pairs!) so hovering highlights the link and clicking opens it directly in the browser.
fn register_visible_markdown_links(
    lines: &[Line<'static>],
    scroll_y: usize,
    content_rect: Rect,
    buf: &mut Buffer,
    hovered_link_target: Option<usize>,
    theme: Theme,
    link_targets: &mut Vec<(Rect, InlineAction)>,
) {
    let vis_rows = usize::from(content_rect.height);
    for (rel_y, line) in lines.iter().skip(scroll_y).take(vis_rows).enumerate() {
        let Ok(row_y) = u16::try_from(usize::from(content_rect.y) + rel_y) else {
            break;
        };
        let mut col_x = usize::from(content_rect.x);
        let max_x = usize::from(content_rect.x + content_rect.width);

        for (s_idx, span) in line.spans.iter().enumerate() {
            let sw = span.width();
            if col_x >= max_x {
                break;
            }
            let text = span.content.as_ref();
            let direct_url = if text.starts_with("https://") || text.starts_with("http://") {
                Some(text.to_string())
            } else if span
                .style
                .add_modifier
                .contains(ratatui::style::Modifier::UNDERLINED)
            {
                // Pair `[label] ↗ (https://...)` label spans with their adjacent URL span on the line.
                line.spans
                    .iter()
                    .skip(s_idx + 1)
                    .take(4)
                    .find_map(|next_sp| {
                        let nt = next_sp.content.as_ref();
                        (nt.starts_with("https://") || nt.starts_with("http://"))
                            .then(|| nt.to_string())
                    })
            } else {
                None
            };

            if let Some(url) = direct_url {
                let extra_icon_w = line
                    .spans
                    .get(s_idx + 1)
                    .filter(|next_sp| next_sp.content.as_ref() == "⬈")
                    .map_or(0, Span::width);
                let clamped_w = (sw + extra_icon_w).min(max_x.saturating_sub(col_x));
                if let (Ok(rx), Ok(rw)) = (u16::try_from(col_x), u16::try_from(clamped_w))
                    && rw > 0
                {
                    let target_idx = link_targets.len();
                    let rect = Rect::new(rx, row_y, rw, 1);
                    link_targets.push((rect, InlineAction::OpenUrl(url)));
                    if hovered_link_target == Some(target_idx) {
                        let hover_st = theme.link_hover();
                        for hx in rx..rx.saturating_add(rw) {
                            buf[(hx, row_y)].set_style(hover_st);
                        }
                    }
                }
            }
            col_x += sw;
        }
    }
}

fn build_preview_bottom_line(
    match_part: &str,
    scroll_pos: u16,
    max_scroll: u16,
    total_lines: u16,
    has_headings: bool,
    panel_width: usize,
    theme: Theme,
) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    if !match_part.is_empty() {
        spans.push(Span::styled(
            match_part.trim_end_matches(" · ").to_string(),
            theme.warn_bold(),
        ));
        spans.push(Span::styled(" · ", theme.chrome()));
    }
    if max_scroll > 0 {
        if panel_width >= 58 {
            let cells = 5usize;
            let filled = (((usize::from(scroll_pos) * (cells - 1)) / usize::from(max_scroll)) + 1)
                .clamp(1, cells);
            spans.push(Span::styled("▰".repeat(filled), theme.accent()));
            if filled < cells {
                spans.push(Span::styled("▱".repeat(cells - filled), theme.chrome()));
            }
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(
            format!("{}/{}", scroll_pos + 1, total_lines),
            theme.muted(),
        ));
        spans.push(Span::styled(" · ", theme.chrome()));
    }
    if has_headings && panel_width >= 52 {
        spans.push(Span::styled("t", theme.key_hint()));
        spans.push(Span::styled(" outline", theme.muted()));
        spans.push(Span::styled(" · ", theme.chrome()));
    }
    spans.push(Span::styled("o", theme.key_hint()));
    spans.push(Span::styled(" fullscreen ", theme.muted()));
    Line::from(spans)
}

fn build_interactive_package_files_line(
    app: &TuiApp,
    row_x: u16,
    row_y: Option<u16>,
    inner_width: usize,
    file_tabs: &mut Vec<(Rect, usize)>,
    inline_buttons: &mut Vec<InlineButton>,
) -> Line<'static> {
    let theme = app.theme;
    let total = app.skill_files.len().max(1);
    let mut spans = vec![
        Span::styled("Package  : ", theme.kv_label()),
        Span::styled(format!("{total} file(s)"), theme.bold()),
    ];
    if total == 1 {
        spans.push(Span::raw(" "));
        let single_pill = if theme.no_color {
            "[SKILL.md]".to_string()
        } else {
            " ◆ SKILL.md ".to_string()
        };
        spans.push(Span::styled(single_pill, theme.file_tab_inactive()));
        return Line::from(spans);
    }

    let mut used: usize = spans.iter().map(Span::width).sum();
    let hint = "  (p browse)";
    let hint_w = display_width(hint);

    for (idx, file) in app.skill_files.iter().enumerate() {
        let sep = if idx == 0 { "  " } else { " " };
        let is_selected = idx == app.selected_file_idx;
        let is_hovered = app.hovered_file_tab == Some(idx);
        let glyph = if file.is_markdown { "◆" } else { "◇" };
        let tab_label = if theme.no_color {
            if is_selected {
                format!("[{}]", file.rel_path)
            } else {
                file.rel_path.clone()
            }
        } else {
            format!(" {glyph} {} ", file.rel_path)
        };
        let sep_w = display_width(sep);
        let tab_w = display_width(&tab_label);
        let after_more_w = if idx + 1 < total {
            display_width(&format!(" +{} more ", total - (idx + 1))) + 2
        } else {
            0
        };
        if used + sep_w + tab_w + after_more_w > inner_width {
            let remaining = total.saturating_sub(idx);
            let more_str = format!(" +{remaining} more ");
            let more_w = display_width(&more_str);
            if remaining > 0 && used + 1 + more_w <= inner_width {
                spans.push(Span::raw(" "));
                used += 1;
                let btn_idx = inline_buttons.len();
                let hovered = app.hovered_inline_button == Some(btn_idx);
                if let Some(y) = row_y
                    && let (Ok(x), Ok(w)) = (
                        u16::try_from(usize::from(row_x) + used),
                        u16::try_from(more_w),
                    )
                {
                    inline_buttons.push(InlineButton {
                        rect: Rect::new(x, y, w, 1),
                        action: InlineAction::OpenFilePicker,
                    });
                }
                spans.push(Span::styled(
                    more_str,
                    if hovered {
                        theme.inline_chip_hover()
                    } else {
                        theme.inline_chip()
                    },
                ));
                used += more_w;
            }
            break;
        }
        spans.push(Span::raw(sep));
        used += sep_w;

        if let Some(y) = row_y
            && let (Ok(x), Ok(w)) = (
                u16::try_from(usize::from(row_x) + used),
                u16::try_from(tab_w),
            )
        {
            file_tabs.push((Rect::new(x, y, w, 1), idx));
        }

        let style = if is_hovered {
            theme.tab_hover()
        } else if is_selected {
            theme.file_tab_active()
        } else {
            theme.file_tab_inactive()
        };
        spans.push(Span::styled(tab_label, style));
        used += tab_w;
    }
    if used + hint_w <= inner_width {
        spans.push(Span::styled("  (", theme.muted()));
        spans.push(Span::styled("p", theme.key_hint()));
        spans.push(Span::styled(" browse)", theme.muted()));
    }
    Line::from(spans)
}

pub(crate) fn preview_match_badge_fragment(app: &TuiApp) -> String {
    if app.preview_search_input.value.trim().is_empty() {
        return String::new();
    }
    let total = app.preview_match_lines.len();
    if total == 0 {
        "match 0/0 · ".to_string()
    } else {
        format!(
            "match {}/{total} · ",
            app.preview_match_idx.min(total - 1) + 1
        )
    }
}

pub(crate) fn adjust_scroll_for_match(
    current_scroll: u16,
    target_line: u16,
    viewport_h: u16,
    max_scroll: u16,
) -> u16 {
    if viewport_h == 0 {
        return 0;
    }
    if target_line >= current_scroll && target_line < current_scroll.saturating_add(viewport_h) {
        return current_scroll.min(max_scroll);
    }
    target_line.saturating_sub(viewport_h / 4).min(max_scroll)
}

fn format_repo_store_path(cwd: &Path, store_dir: &str, repo_name: &str) -> String {
    if cwd.is_absolute() {
        let store_root = resolve_lexical(cwd, Path::new(store_dir));
        path_to_slash_string(&relative_path(cwd, &store_root.join(repo_name)))
    } else {
        path_to_slash_string(&normalize_lexical(&Path::new(store_dir).join(repo_name)))
    }
}

fn build_integrity_line(
    expected_hash: Option<&str>,
    actual_hash: Option<&str>,
    locked_sha_short: Option<&str>,
    git_ref: Option<&str>,
    theme: Theme,
) -> Line<'static> {
    let short = |opt: Option<&str>| -> String {
        match opt {
            Some(s) => s.chars().take(12).collect(),
            None => "-".to_string(),
        }
    };
    let expected = short(expected_hash);
    let actual = short(actual_hash);

    let detail = match (expected_hash, actual_hash) {
        (Some(e), Some(a)) if e == a => Span::styled(format!("✓ sha256 {expected}…"), theme.ok()),
        (Some(_), Some(_)) => Span::styled(
            format!("✗ drift (lock {expected}… ≠ disk {actual}…)"),
            theme.error_bold(),
        ),
        (Some(_), None) => Span::styled(
            format!("✗ missing on disk (lock {expected}…)"),
            theme.error_bold(),
        ),
        _ => Span::styled("unlocked", theme.muted()),
    };

    let mut spans = vec![Span::styled("Integrity: ", theme.kv_label()), detail];
    if let Some(sha) = locked_sha_short {
        spans.push(Span::styled("  ·  ", theme.chrome()));
        spans.push(Span::styled(sha.to_string(), theme.muted()));
        if let Some(r) = git_ref {
            spans.push(Span::styled(format!(" @{r}"), theme.muted()));
        }
    }
    Line::from(spans)
}

fn append_global_warnings(lines: &mut Vec<Line<'static>>, report: &CheckReport, theme: Theme) {
    if let Some(err) = &report.link_error {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled("Link error: ", theme.error_bold()),
            Span::raw(err.clone()),
        ]));
    }
    if !report.stale_links.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled("Stale managed symlinks: ", theme.warn_bold()),
            Span::raw(report.stale_links.join(", ")),
        ]));
    }
}

#[derive(Clone, Copy)]
struct InlineChipRow {
    x: u16,
    y: Option<u16>,
    max_width: usize,
    hovered_inline: Option<usize>,
    theme: Theme,
}

fn push_inline_chip(
    line: &mut Line<'static>,
    label: &'static str,
    action: InlineAction,
    row: InlineChipRow,
    inline_buttons: &mut Vec<InlineButton>,
) {
    let cur_w = line.width();
    let chip_w = display_width(label);
    if cur_w + 1 + chip_w > row.max_width {
        return;
    }
    line.spans.push(Span::raw(" "));
    let btn_idx = inline_buttons.len();
    let hovered = row.hovered_inline == Some(btn_idx);
    if let Some(y) = row.y
        && let (Ok(x), Ok(w)) = (
            u16::try_from(usize::from(row.x) + cur_w + 1),
            u16::try_from(chip_w),
        )
    {
        inline_buttons.push(InlineButton {
            rect: Rect::new(x, y, w, 1),
            action,
        });
    }
    line.spans.push(Span::styled(
        label,
        if hovered {
            row.theme.inline_chip_hover()
        } else {
            row.theme.inline_chip()
        },
    ));
}
