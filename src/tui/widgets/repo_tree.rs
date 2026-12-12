use std::collections::BTreeSet;

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, List, ListItem, ListState, Paragraph, StatefulWidget, Widget, Wrap,
};

use super::{
    format_human_bytes, modal_hint_line, render_vertical_scrollbar_buf, slice_input_window,
    styled_text_with_matches,
};
use crate::tui::app::{QuickFilter, TextInput, TreeEntry};
use crate::tui::markdown::display_width;
use crate::tui::theme::Theme;
use crate::types::{CheckReport, RepoCheckStatus, SkillHealth, SkillStatusEntry};

pub(crate) struct RepoTree<'a> {
    pub(crate) report: &'a CheckReport,
    pub(crate) entries: &'a [TreeEntry],
    pub(crate) visible_repo_count: usize,
    pub(crate) collapsed_repos: &'a BTreeSet<String>,
    pub(crate) expanded_skills: &'a BTreeSet<(String, String)>,
    pub(crate) quick_filter: QuickFilter,
    pub(crate) search_active: bool,
    pub(crate) preview_search_active: bool,
    pub(crate) modal_open: bool,
    pub(crate) search_input: &'a TextInput,
    pub(crate) has_manifest: bool,
    pub(crate) focused: bool,
    pub(crate) hovered_pane: bool,
    pub(crate) hovered_row: Option<usize>,
    pub(crate) hovered_filter: Option<QuickFilter>,
    pub(crate) theme: Theme,
}

pub(crate) struct RepoTreeState {
    pub(crate) list_state: ListState,
    pub(crate) tree_list_inner: Rect,
    pub(crate) tree_row_entries: Vec<Option<usize>>,
    pub(crate) filter_buttons: Vec<(Rect, QuickFilter)>,
    pub(crate) cursor: Option<(u16, u16)>,
}

impl StatefulWidget for RepoTree<'_> {
    type State = RepoTreeState;

    fn render(self, area: Rect, buf: &mut Buffer, state: &mut Self::State) {
        let theme = self.theme;
        let focused = self.focused;
        let focus_marker = if focused { "▸ " } else { "" };
        let total_repos = self.report.repos.len();
        let count_str = if self.quick_filter != QuickFilter::All || !self.search_input.is_empty() {
            format!("{}/{total_repos}", self.visible_repo_count)
        } else {
            format!("{total_repos}")
        };
        let left_title_plain = format!(" {focus_marker}Repositories ({count_str}) ");
        let left_title_line = Line::from(vec![
            Span::styled(format!(" {focus_marker}"), theme.accent_bold()),
            Span::styled(
                "Repositories",
                if focused { theme.bold() } else { theme.muted() },
            ),
            Span::styled(format!(" ({count_str}) "), theme.muted()),
        ]);

        state.filter_buttons.clear();
        state.tree_row_entries.clear();
        let filter_pill_text: Vec<(QuickFilter, String)> = QuickFilter::ALL
            .iter()
            .map(|&f| {
                let text = if f == self.quick_filter {
                    if theme.no_color {
                        format!("[{f}]")
                    } else {
                        format!(" {f} ")
                    }
                } else {
                    f.to_string()
                };
                (f, text)
            })
            .collect();
        let pills_total_w: usize = filter_pill_text
            .iter()
            .map(|(_, t)| display_width(t))
            .sum::<usize>()
            + filter_pill_text.len().saturating_sub(1)
            + 2;
        let left_title_w = display_width(&left_title_plain);
        let show_all_pills = usize::from(area.width) >= left_title_w + pills_total_w + 3;

        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(theme.pane_border_type(focused))
            .border_style(theme.pane_border_interactive(focused, self.hovered_pane));

        if area.width >= 38 && area.height >= 12 && !self.report.repos.is_empty() {
            let hint = modal_hint_line(&[("Z", "files"), ("</>", "resize")], theme);
            if hint.width() + 4 <= usize::from(area.width) {
                block = block.title_bottom(hint.right_aligned());
            }
        }

        if show_all_pills {
            let mut right_spans = vec![Span::raw(" ")];
            let mut cur_x = area
                .x
                .saturating_add(area.width)
                .saturating_sub(1)
                .saturating_sub(u16::try_from(pills_total_w).unwrap_or(0))
                .saturating_add(1);
            for (idx, (f, label)) in filter_pill_text.into_iter().enumerate() {
                if idx > 0 {
                    right_spans.push(Span::raw(" "));
                    cur_x = cur_x.saturating_add(1);
                }
                let w = u16::try_from(display_width(&label)).unwrap_or(0);
                state
                    .filter_buttons
                    .push((Rect::new(cur_x, area.y, w, 1), f));
                cur_x = cur_x.saturating_add(w);
                let st = if self.hovered_filter == Some(f) {
                    theme.tab_hover()
                } else if f == self.quick_filter {
                    theme.active_chip()
                } else {
                    theme.muted()
                };
                right_spans.push(Span::styled(label, st));
            }
            right_spans.push(Span::raw(" "));
            block = block
                .title(left_title_line)
                .title(Line::from(right_spans).right_aligned());
        } else {
            let compact = if theme.no_color {
                format!("[{}]", self.quick_filter)
            } else {
                format!(" {} ", self.quick_filter)
            };
            let compact_w = u16::try_from(display_width(&compact)).unwrap_or(0);
            let title_x = area
                .x
                .saturating_add(1)
                .saturating_add(u16::try_from(left_title_w).unwrap_or(0));
            if title_x.saturating_add(compact_w) < area.x.saturating_add(area.width) {
                state.filter_buttons.push((
                    Rect::new(title_x, area.y, compact_w, 1),
                    self.quick_filter.next(),
                ));
            }
            let st = if self.hovered_filter.is_some() {
                theme.tab_hover()
            } else {
                theme.active_chip()
            };
            let mut title_spans = left_title_line.spans;
            title_spans.push(Span::styled(compact, st));
            title_spans.push(Span::raw(" "));
            block = block.title(Line::from(title_spans));
        }

        let inner = block.inner(area);
        block.render(area, buf);

        if inner.width == 0 || inner.height == 0 {
            state.tree_list_inner = inner;
            return;
        }

        let show_search = self.search_active || !self.search_input.is_empty();
        let list_area = if show_search && inner.height >= 2 {
            let [search_area, list_area] = inner.layout(&Layout::vertical([
                Constraint::Length(1),
                Constraint::Fill(1),
            ]));
            state.cursor = render_search_bar(
                search_area,
                buf,
                self.search_input,
                self.entries.len(),
                self.search_active,
                self.search_active && !self.preview_search_active && !self.modal_open,
                theme,
            );
            list_area
        } else {
            inner
        };
        state.tree_list_inner = list_area;

        if self.report.repos.is_empty() {
            let mut empty_lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    " No skill repositories configured.",
                    theme.bold(),
                )),
                Line::from(""),
                Line::from(vec![
                    Span::styled(" Press ", theme.muted()),
                    Span::styled("2", theme.key_hint()),
                    Span::styled(" to discover skills online, ", theme.muted()),
                    Span::styled("a", theme.key_hint()),
                    Span::styled(" to add a repo,", theme.muted()),
                ]),
                Line::from(vec![
                    Span::styled(" ", theme.muted()),
                    Span::styled("I", theme.key_hint()),
                    Span::styled(" to init skills-cli.toml, or ", theme.muted()),
                    Span::styled(":", theme.key_hint()),
                    Span::styled(" / ", theme.muted()),
                    Span::styled("Ctrl-P", theme.key_hint()),
                    Span::styled(" for commands.", theme.muted()),
                ]),
            ];
            if !self.has_manifest {
                empty_lines.push(Line::from(""));
                empty_lines.push(Line::from(Span::styled(
                    " (Workspace has no skills-cli.toml yet)",
                    theme.muted(),
                )));
            }
            Paragraph::new(empty_lines)
                .wrap(Wrap { trim: false })
                .render(list_area, buf);
            return;
        }

        if self.entries.is_empty() {
            let mut msg = vec![
                Line::from(""),
                Line::from(Span::styled(
                    " No entries match the active filter.",
                    theme.warn_bold(),
                )),
            ];
            if !self.search_input.is_empty() {
                msg.push(Line::from(vec![
                    Span::styled(" Search: ", theme.muted()),
                    Span::styled(format!("\"{}\"", self.search_input.value), theme.bold()),
                ]));
            }
            if self.quick_filter != QuickFilter::All {
                msg.push(Line::from(vec![
                    Span::styled(" Filter: ", theme.muted()),
                    Span::styled(self.quick_filter.to_string(), theme.accent_bold()),
                ]));
            }
            msg.push(Line::from(Span::styled(
                " Press Esc to clear search or f to cycle filter.",
                theme.muted(),
            )));
            Paragraph::new(msg)
                .wrap(Wrap { trim: false })
                .render(list_area, buf);
            return;
        }

        let spacer_count = self
            .entries
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(idx, e)| {
                matches!(e, TreeEntry::Repo { .. })
                    && !matches!(self.entries[idx - 1], TreeEntry::Repo { .. })
            })
            .count();
        let use_group_spacers = spacer_count > 0 && list_area.height >= 7;
        let total_visual_rows =
            self.entries.len() + if use_group_spacers { spacer_count } else { 0 };
        let needs_scrollbar = total_visual_rows > usize::from(list_area.height);

        let right_margin = usize::from(needs_scrollbar).max(1);
        let row_avail = usize::from(list_area.width)
            .saturating_sub(2)
            .saturating_sub(right_margin);

        let selected = state.list_state.selected();
        let mut visual_items: Vec<ListItem<'static>> = Vec::with_capacity(total_visual_rows);
        let mut visual_entry_map: Vec<Option<usize>> = Vec::with_capacity(total_visual_rows);
        let mut entry_to_visual: Vec<usize> = Vec::with_capacity(self.entries.len());

        for (idx, entry) in self.entries.iter().enumerate() {
            if use_group_spacers
                && idx > 0
                && matches!(entry, TreeEntry::Repo { .. })
                && !matches!(self.entries[idx - 1], TreeEntry::Repo { .. })
            {
                visual_items.push(ListItem::new(Line::from("")));
                visual_entry_map.push(None);
            }

            let vis_idx = visual_items.len();
            entry_to_visual.push(vis_idx);
            visual_entry_map.push(Some(idx));

            let is_selected = selected == Some(idx);
            let is_hovered = self.hovered_row == Some(idx) && !is_selected;
            let on_surface = is_selected || is_hovered;

            let item = match entry {
                TreeEntry::Repo {
                    repo_idx,
                    name_matches,
                } => build_repo_tree_item(
                    &self.report.repos[*repo_idx],
                    self.collapsed_repos
                        .contains(&self.report.repos[*repo_idx].repo),
                    name_matches,
                    on_surface,
                    row_avail,
                    theme,
                ),
                TreeEntry::Skill {
                    repo_idx,
                    skill_idx,
                    file_count,
                    is_last,
                    name_matches,
                } => {
                    let repo = &self.report.repos[*repo_idx];
                    let skill = &repo.skills[*skill_idx];
                    let expanded = self
                        .expanded_skills
                        .contains(&(repo.repo.clone(), skill.skill.clone()));
                    build_skill_tree_item(SkillItemLayout {
                        skill,
                        file_count: *file_count,
                        expanded,
                        is_last: *is_last,
                        name_matches,
                        on_surface,
                        avail_width: row_avail,
                        theme,
                    })
                }
                TreeEntry::File {
                    rel_path,
                    size_bytes,
                    is_markdown,
                    parent_is_last,
                    is_last,
                    name_matches,
                    ..
                } => build_file_tree_item(FileItemLayout {
                    rel_path,
                    size_bytes: *size_bytes,
                    is_markdown: *is_markdown,
                    parent_is_last: *parent_is_last,
                    is_last: *is_last,
                    name_matches,
                    on_surface,
                    avail_width: row_avail,
                    theme,
                }),
            };
            let styled_item = if is_hovered {
                item.style(theme.tree_hover())
            } else {
                item
            };
            visual_items.push(styled_item);
        }

        let visual_selected = selected.and_then(|s| entry_to_visual.get(s).copied());
        let prev_entry_off = state
            .list_state
            .offset()
            .min(self.entries.len().saturating_sub(1));
        let initial_vis_off = entry_to_visual.get(prev_entry_off).copied().unwrap_or(0);
        let mut visual_state = ListState::default()
            .with_offset(initial_vis_off)
            .with_selected(visual_selected);

        let list = List::new(visual_items)
            .highlight_style(theme.tree_highlight(focused))
            .highlight_symbol("▎ ");

        StatefulWidget::render(list, list_area, buf, &mut visual_state);

        let rendered_vis_off = visual_state.offset();
        if let Some(v_sel) = visual_selected
            && v_sel >= rendered_vis_off
            && v_sel - rendered_vis_off < usize::from(list_area.height)
            && list_area.width >= 2
            && let Ok(sel_y) = u16::try_from(usize::from(list_area.y) + (v_sel - rendered_vis_off))
        {
            let bar_style = theme.tree_selection_bar(focused);
            buf[(list_area.x, sel_y)].set_style(bar_style);
            buf[(list_area.x + 1, sel_y)].set_style(bar_style);
        }

        for rel_y in 0..usize::from(list_area.height) {
            state.tree_row_entries.push(
                visual_entry_map
                    .get(rendered_vis_off + rel_y)
                    .copied()
                    .flatten(),
            );
        }
        *state.list_state.offset_mut() = visual_entry_map
            .get(rendered_vis_off..)
            .and_then(|slice| slice.iter().find_map(|&e| e))
            .unwrap_or(0);

        if needs_scrollbar {
            let pos = selected.unwrap_or(0);
            render_vertical_scrollbar_buf(
                area,
                buf,
                self.entries.len(),
                pos,
                theme.scrollbar_track(focused),
                theme.scrollbar_thumb(focused),
            );
        }
    }
}

fn render_search_bar(
    area: Rect,
    buf: &mut Buffer,
    input: &TextInput,
    entry_count: usize,
    active: bool,
    show_cursor: bool,
    theme: Theme,
) -> Option<(u16, u16)> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let box_style = theme.input_box(active);
    let prefix_span = Span::styled(" / ", box_style.patch(theme.accent_bold()));
    let prefix_cols = prefix_span.width();

    let full_suffix = format!(" ({entry_count}) [Esc] ");
    let suffix_str = if usize::from(area.width) >= prefix_cols + display_width(&full_suffix) + 6 {
        full_suffix
    } else {
        String::new()
    };
    let suffix_span = Span::styled(suffix_str, box_style.patch(theme.muted()));
    let suffix_cols = suffix_span.width();

    let max_input_cols = usize::from(area.width)
        .saturating_sub(prefix_cols + suffix_cols)
        .max(1);

    let (visible_query, cursor_offset) = slice_input_window(input, max_input_cols);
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

    show_cursor.then(|| {
        let cx = area
            .x
            .saturating_add(u16::try_from(prefix_cols + cursor_offset).unwrap_or(0))
            .min(area.x + area.width.saturating_sub(1));
        (cx, area.y)
    })
}

fn build_repo_tree_item(
    repo: &RepoCheckStatus,
    collapsed: bool,
    name_matches: &[usize],
    on_surface: bool,
    avail_width: usize,
    theme: Theme,
) -> ListItem<'static> {
    let chevron = if collapsed { "▸ " } else { "▾ " };
    let sha = repo
        .locked_commit
        .as_deref()
        .map(|s| &s[..s.len().min(7)])
        .unwrap_or("-");
    let any_skill_unhealthy = repo.skills.iter().any(|s| s.health != SkillHealth::Ok);

    let (tag, tag_style) = if repo.unlocked {
        ("[UNLK]", theme.badge_unlocked())
    } else if repo.remote_error.is_some() {
        ("[ERR!]", theme.badge_error())
    } else if repo.update_available {
        ("[UPD↑]", theme.badge_warn())
    } else if any_skill_unhealthy {
        ("[WARN]", theme.badge_warn())
    } else {
        ("[ OK ]", theme.badge_ok())
    };

    let collapsed_suffix = if collapsed {
        format!(" ({})", repo.skills.len())
    } else {
        String::new()
    };

    let right_col = format!(" {sha:>7} {tag}");
    let right_len = display_width(&right_col);
    let fixed_left = 2 + display_width(&collapsed_suffix);
    let max_name = avail_width.saturating_sub(right_len + fixed_left).max(6);

    let (mut spans, rendered_name_len) = styled_text_with_matches(
        &repo.repo,
        name_matches,
        theme.surface_text_bold(on_surface),
        theme,
        max_name,
    );
    let mut row = Vec::with_capacity(spans.len() + 6);
    row.push(Span::styled(chevron.to_string(), theme.accent_bold()));
    row.append(&mut spans);
    if !collapsed_suffix.is_empty() {
        row.push(Span::styled(collapsed_suffix, theme.muted()));
    }

    let mut used_left = fixed_left + rendered_name_len;
    if let Some(git_ref) = &repo.git_ref {
        let ref_tag = format!(" @{git_ref}");
        let ref_w = display_width(&ref_tag);
        if used_left + ref_w + right_len + 2 <= avail_width {
            row.push(Span::styled(ref_tag, theme.muted()));
            used_left += ref_w;
        }
    }

    if avail_width > used_left + right_len {
        row.push(Span::raw(" ".repeat(avail_width - used_left - right_len)));
        row.push(Span::styled(format!(" {sha:>7} "), theme.muted()));
        row.push(Span::styled(tag.to_string(), tag_style));
    } else {
        row.push(Span::raw(" "));
        row.push(Span::styled(tag.to_string(), tag_style));
    }

    ListItem::new(Line::from(row))
}

struct SkillItemLayout<'a> {
    skill: &'a SkillStatusEntry,
    file_count: usize,
    expanded: bool,
    is_last: bool,
    name_matches: &'a [usize],
    on_surface: bool,
    avail_width: usize,
    theme: Theme,
}

fn build_skill_tree_item(ctx: SkillItemLayout<'_>) -> ListItem<'static> {
    let SkillItemLayout {
        skill,
        file_count,
        expanded,
        is_last,
        name_matches,
        on_surface,
        avail_width,
        theme,
    } = ctx;

    let branch = if is_last { " └─ " } else { " ├─ " };
    let (glyph, glyph_style, badge_text, badge_style) = match skill.health {
        SkillHealth::Ok => ("● ", theme.ok(), "ok".to_string(), theme.muted()),
        SkillHealth::Unlinked => (
            "○ ",
            theme.warn_bold(),
            format!("[{}]", skill.health),
            theme.badge_warn(),
        ),
        SkillHealth::Modified => (
            "Δ ",
            theme.error_bold(),
            format!("[{}]", skill.health),
            theme.badge_error(),
        ),
        SkillHealth::Missing => (
            "✗ ",
            theme.error_bold(),
            format!("[{}]", skill.health),
            theme.badge_error(),
        ),
        SkillHealth::BrokenLink => (
            "! ",
            theme.error_bold(),
            format!("[{}]", skill.health),
            theme.badge_error(),
        ),
    };

    // Every skill is a real expandable package folder (`▸ ` / `▾ `) — even 1-file `SKILL.md` skills!
    let fold_chevron = if expanded { "▾ " } else { "▸ " };
    let files_suffix = if file_count > 1 {
        format!(" ({file_count})")
    } else {
        String::new()
    };

    let rename_suffix = if skill.link_name != skill.skill {
        format!(" → {}", skill.link_name)
    } else {
        String::new()
    };

    let right_len = 1 + display_width(&badge_text);
    let prefix_len = 4 + display_width(fold_chevron) + 2;
    let files_len = display_width(&files_suffix);
    let max_name_and_extras = avail_width
        .saturating_sub(prefix_len + right_len + files_len)
        .max(6);
    let rename_len = display_width(&rename_suffix);
    let max_name = if max_name_and_extras > rename_len + 6 {
        max_name_and_extras - rename_len
    } else {
        max_name_and_extras
    };

    let (mut name_spans, rendered_name_len) = styled_text_with_matches(
        &skill.skill,
        name_matches,
        theme.surface_text(on_surface),
        theme,
        max_name,
    );

    let mut row = Vec::with_capacity(name_spans.len() + 8);
    row.push(Span::styled(branch.to_string(), theme.chrome()));
    row.push(Span::styled(fold_chevron.to_string(), theme.accent()));
    row.push(Span::styled(glyph.to_string(), glyph_style));
    row.append(&mut name_spans);

    let mut used_left = prefix_len + rendered_name_len;
    if !files_suffix.is_empty() && used_left + files_len + right_len <= avail_width {
        row.push(Span::styled(files_suffix, theme.muted()));
        used_left += files_len;
    }
    if !rename_suffix.is_empty() && used_left + rename_len + right_len <= avail_width {
        row.push(Span::styled(rename_suffix, theme.muted()));
        used_left += rename_len;
    }

    if avail_width > used_left + right_len {
        row.push(Span::raw(" ".repeat(avail_width - used_left - right_len)));
    }
    row.push(Span::raw(" "));
    row.push(Span::styled(badge_text, badge_style));

    ListItem::new(Line::from(row))
}

struct FileItemLayout<'a> {
    rel_path: &'a str,
    size_bytes: u64,
    is_markdown: bool,
    parent_is_last: bool,
    is_last: bool,
    name_matches: &'a [usize],
    on_surface: bool,
    avail_width: usize,
    theme: Theme,
}

fn build_file_tree_item(ctx: FileItemLayout<'_>) -> ListItem<'static> {
    let FileItemLayout {
        rel_path,
        size_bytes,
        is_markdown,
        parent_is_last,
        is_last,
        name_matches,
        on_surface,
        avail_width,
        theme,
    } = ctx;

    let trunk = if parent_is_last { "    " } else { " │  " };
    let branch = if is_last { "└─ " } else { "├─ " };
    let ext = rel_path
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let (icon, icon_style) = if rel_path == "SKILL.md" {
        ("◆ ", theme.accent_bold())
    } else if is_markdown {
        ("◆ ", theme.accent())
    } else if matches!(
        ext.as_str(),
        "toml" | "yaml" | "yml" | "json" | "pkl" | "kdl"
    ) {
        ("◈ ", theme.warn())
    } else {
        ("◇ ", theme.muted())
    };

    let size_str = if size_bytes > 0 {
        format_human_bytes(size_bytes)
    } else {
        String::new()
    };
    let size_w = display_width(&size_str);
    let prefix_w = display_width(trunk) + display_width(branch) + display_width(icon);
    let show_size = size_w > 0 && avail_width >= prefix_w + size_w + 16;
    let right_reserve = if show_size { size_w + 2 } else { 0 };
    let max_name = avail_width.saturating_sub(prefix_w + right_reserve).max(6);

    let mut row = Vec::with_capacity(8);
    row.push(Span::styled(format!("{trunk}{branch}"), theme.chrome()));
    row.push(Span::styled(icon.to_string(), icon_style));

    let rendered_w = if name_matches.is_empty()
        && display_width(rel_path) <= max_name
        && let Some((dir, base)) = rel_path.rsplit_once('/')
    {
        let dir_part = format!("{dir}/");
        let w = display_width(&dir_part) + display_width(base);
        row.push(Span::styled(dir_part, theme.muted()));
        row.push(Span::styled(
            base.to_string(),
            theme.surface_text(on_surface),
        ));
        w
    } else {
        let (mut name_spans, w) = styled_text_with_matches(
            rel_path,
            name_matches,
            if rel_path == "SKILL.md" {
                theme.surface_text_bold(on_surface)
            } else {
                theme.surface_text(on_surface)
            },
            theme,
            max_name,
        );
        row.append(&mut name_spans);
        w
    };

    let used_left = prefix_w + rendered_w;
    if show_size && avail_width > used_left + size_w {
        row.push(Span::raw(" ".repeat(avail_width - used_left - size_w)));
        row.push(Span::styled(size_str, theme.muted()));
    }
    ListItem::new(Line::from(row))
}
