use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Clear, List, ListItem, ListState, Padding, Paragraph, Scrollbar,
    ScrollbarOrientation, ScrollbarState, StatefulWidget, Widget, Wrap,
};
use strum::VariantArray;

use super::inspector::{PreviewSearchBar, adjust_scroll_for_match, preview_match_badge_fragment};
use super::{
    centered_fixed_rect, code_copy_chip_rect, format_human_bytes, modal_hint_line,
    paint_code_copy_chip_feedback, prewrap_plain_lines, render_backdrop_scrim,
    render_vertical_scrollbar_buf, slice_input_window, styled_text_with_matches, truncate_right,
};
use crate::mise::MiseIntegrationMode;
use crate::tui::app::{
    ActiveJob, AddField, AddRepoForm, CommandPaletteState, FilePickerState, InitField,
    InitProjectForm, ModalHitAction, ModalHitTarget, ModalState, OutlinePickerState, RepoFormMode,
    SkillPackageFile, TextInput, TuiApp,
};
use crate::tui::markdown::{DocHeading, display_width};
use crate::tui::theme::Theme;
use crate::types::InstallScope;

pub(crate) fn render_active_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &mut TuiApp,
) -> Option<(u16, u16)> {
    match &app.modal {
        ModalState::None => None,
        ModalState::Help { .. } => {
            render_help_modal(frame, area, app);
            None
        }
        ModalState::ConfirmRemove { repo, skill } => {
            let repo = repo.clone();
            let skill = skill.clone();
            let mut state = ModalTargetsState::default();
            frame.render_stateful_widget(
                ConfirmModal {
                    repo: &repo,
                    skill: skill.as_deref(),
                    hovered_target: app.hovered_modal_target,
                    theme: app.theme,
                },
                area,
                &mut state,
            );
            app.regions.modal_outer = state.modal_outer;
            app.regions.modal_targets = state.targets;
            None
        }
        ModalState::AddRepo(_) => {
            let mut state = ModalTargetsState::default();
            if let ModalState::AddRepo(form) = &app.modal {
                frame.render_stateful_widget(
                    AddRepoModal {
                        form,
                        active_job: app.active_job.as_ref(),
                        hovered_target: app.hovered_modal_target,
                        theme: app.theme,
                    },
                    area,
                    &mut state,
                );
            }
            app.regions.modal_outer = state.modal_outer;
            app.regions.modal_targets = state.targets;
            state.cursor
        }
        ModalState::InitProject(_) => {
            let mut state = ModalTargetsState::default();
            if let ModalState::InitProject(form) = &app.modal {
                frame.render_stateful_widget(
                    InitProjectModal {
                        form,
                        active_job: app.active_job.as_ref(),
                        hovered_target: app.hovered_modal_target,
                        theme: app.theme,
                    },
                    area,
                    &mut state,
                );
            }
            app.regions.modal_outer = state.modal_outer;
            app.regions.modal_targets = state.targets;
            state.cursor
        }
        ModalState::CommandPalette(_) => {
            let mut state = ModalTargetsState::default();
            if let ModalState::CommandPalette(palette) = &app.modal {
                frame.render_stateful_widget(
                    CommandPaletteModal {
                        palette,
                        hovered_target: app.hovered_modal_target,
                        theme: app.theme,
                    },
                    area,
                    &mut state,
                );
            }
            app.regions.modal_outer = state.modal_outer;
            app.regions.modal_targets = state.targets;
            state.cursor
        }
        ModalState::FilePicker(_) => {
            let mut state = ModalTargetsState::default();
            if let ModalState::FilePicker(picker) = &app.modal {
                let skill_label = app
                    .selected_skill()
                    .map(|s| format!("{}/{}", s.repo, s.skill))
                    .unwrap_or_else(|| "skill".to_string());
                frame.render_stateful_widget(
                    FilePickerModal {
                        picker,
                        files: &app.skill_files,
                        active_file_idx: app.selected_file_idx,
                        skill_label: &skill_label,
                        hovered_target: app.hovered_modal_target,
                        theme: app.theme,
                    },
                    area,
                    &mut state,
                );
            }
            app.regions.modal_outer = state.modal_outer;
            app.regions.modal_targets = state.targets;
            state.cursor
        }
        ModalState::DocumentOutline(_) => {
            let mut state = ModalTargetsState::default();
            let headings = app.doc_headings().to_vec();
            let active_heading_idx = headings
                .iter()
                .rposition(|h| h.line_idx <= app.preview_scroll);
            let file_label = app
                .active_skill_file()
                .map_or("SKILL.md", |f| f.rel_path.as_str())
                .to_string();
            if let ModalState::DocumentOutline(outline) = &app.modal {
                frame.render_stateful_widget(
                    DocumentOutlineModal {
                        outline,
                        headings: &headings,
                        active_heading_idx,
                        file_label: &file_label,
                        hovered_target: app.hovered_modal_target,
                        theme: app.theme,
                    },
                    area,
                    &mut state,
                );
            }
            app.regions.modal_outer = state.modal_outer;
            app.regions.modal_targets = state.targets;
            state.cursor
        }
        ModalState::FullscreenReader { .. } => render_fullscreen_reader(frame, area, app),
    }
}

#[derive(Default)]
struct ModalTargetsState {
    modal_outer: Option<Rect>,
    targets: Vec<ModalHitTarget>,
    cursor: Option<(u16, u16)>,
}

fn modal_title_line(label: &str, theme: Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled(" ◆ ", theme.accent_bold()),
        Span::styled(format!("{label} "), theme.bold()),
    ])
}

struct HelpModal {
    theme: Theme,
}

struct HelpModalState {
    scroll: u16,
    max_scroll: u16,
    modal_outer: Option<Rect>,
}

impl StatefulWidget for HelpModal {
    type State = HelpModalState;

    fn render(self, area: Rect, buf: &mut Buffer, state: &mut Self::State) {
        let theme = self.theme;
        let modal = centered_fixed_rect(76, 23, area);
        state.modal_outer = Some(modal);
        render_backdrop_scrim(area, modal, buf, theme);
        Clear.render(modal, buf);

        let lines = vec![
            Line::from(Span::styled("skills TUI Keybindings", theme.brand())),
            Line::from(""),
            help_row(
                "1 / 2, F10, ^G",
                "Installed / Discover; Menu Bar; Project/Global",
                theme,
            ),
            help_row(": / Ctrl-P", "Open searchable Command Palette", theme),
            help_row(
                "Tab / Shift-Tab",
                "Switch focus between Tree and Preview",
                theme,
            ),
            help_row(
                "j / k, ↑ / ↓",
                "Move selection or scroll focused pane",
                theme,
            ),
            help_row(
                "Enter / Space",
                "Collapse/expand repo or open reader",
                theme,
            ),
            help_row(
                "h / l, ← / →",
                "Collapse/ascend or expand/descend tree",
                theme,
            ),
            help_row(
                "z / Z, g / G",
                "Fold repos / expand all files; jump first/last",
                theme,
            ),
            help_row(
                "< / > / =, drag",
                "Resize left/right split or reset (drag seam)",
                theme,
            ),
            help_row(
                "m / M, { / }",
                "Collapse/hide Skill Details panel; resize height",
                theme,
            ),
            help_row(
                "/ , p / t / o",
                "Search; files / heading outline / fullscreen",
                theme,
            ),
            help_row(
                "f / F, [ / ]",
                "Cycle view filter; prev / next skill file",
                theme,
            ),
            help_row(
                "I, a / E, d",
                "Init / Add or edit repository / Remove",
                theme,
            ),
            help_row(
                "u / U / A",
                "Update selected (U = force, A = update all)",
                theme,
            ),
            help_row(
                "i / L, r / c",
                "Install / sync links; refresh / check upstream",
                theme,
            ),
            help_row(
                "y / Y, v / O, e",
                "Copy path / code block; $EDITOR / URL; Diagnostics",
                theme,
            ),
            help_row("q / Esc / Ctrl-C", "Clear search/filter or quit", theme),
            Line::from(""),
            Line::from(Span::styled(
                "Press Esc, ?, Enter, or q to close",
                theme.muted(),
            )),
        ];

        let footer = modal_hint_line(&[("j/k", "scroll"), ("Esc/?/q", "close")], theme);
        let block = Block::default()
            .borders(Borders::ALL)
            .padding(Padding::horizontal(1))
            .border_type(theme.pane_border_type(true))
            .border_style(theme.modal_border())
            .title(modal_title_line("Help", theme))
            .title_bottom(footer.centered());
        let inner = block.inner(modal);
        let prewrapped = prewrap_plain_lines(&lines, usize::from(inner.width));
        let total_lines = u16::try_from(prewrapped.len()).unwrap_or(u16::MAX);
        let computed_max = total_lines.saturating_sub(inner.height);
        state.max_scroll = computed_max;
        state.scroll = state.scroll.min(computed_max);

        Paragraph::new(prewrapped)
            .scroll((state.scroll, 0))
            .block(block)
            .render(modal, buf);

        if total_lines > inner.height {
            render_vertical_scrollbar_buf(
                modal,
                buf,
                usize::from(computed_max) + 1,
                usize::from(state.scroll),
                theme.scrollbar_track(true),
                theme.scrollbar_thumb(true),
            );
        }
    }
}

fn render_help_modal(frame: &mut Frame<'_>, area: Rect, app: &mut TuiApp) {
    let theme = app.theme;
    let mut modal_outer = None;
    if let ModalState::Help { scroll, max_scroll } = &mut app.modal {
        let mut state = HelpModalState {
            scroll: *scroll,
            max_scroll: *max_scroll,
            modal_outer: None,
        };
        frame.render_stateful_widget(HelpModal { theme }, area, &mut state);
        *scroll = state.scroll;
        *max_scroll = state.max_scroll;
        modal_outer = state.modal_outer;
    }
    app.regions.modal_outer = modal_outer;
}

fn help_row(keys: &str, desc: &str, theme: Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{keys:<20}"), theme.key_hint()),
        Span::raw(desc.to_string()),
    ])
}

struct ConfirmModal<'a> {
    repo: &'a str,
    skill: Option<&'a str>,
    hovered_target: Option<usize>,
    theme: Theme,
}

impl StatefulWidget for ConfirmModal<'_> {
    type State = ModalTargetsState;

    fn render(self, area: Rect, buf: &mut Buffer, state: &mut Self::State) {
        let theme = self.theme;
        let modal = centered_fixed_rect(62, 11, area);
        state.modal_outer = Some(modal);
        render_backdrop_scrim(area, modal, buf, theme);
        Clear.render(modal, buf);

        let title = Line::from(vec![
            Span::styled(" ✗ ", theme.error_bold()),
            Span::styled("Confirm Removal ", theme.bold()),
        ]);
        let footer = modal_hint_line(&[("y", "confirm"), ("n/Esc", "cancel")], theme);
        let block = Block::default()
            .borders(Borders::ALL)
            .padding(Padding::horizontal(1))
            .border_type(theme.pane_border_type(true))
            .border_style(theme.error_border())
            .title(title)
            .title_bottom(footer.centered());
        let inner = block.inner(modal);
        block.render(modal, buf);

        if inner.width < 8 || inner.height < 3 {
            return;
        }

        let target = match self.skill {
            Some(s) => format!("skill \"{}/{s}\"", self.repo),
            None => format!("repository \"{}\" and all its skills", self.repo),
        };

        let [body_area, actions_area] = inner.layout(&Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(1),
        ]));

        let body_lines = vec![
            Line::from(""),
            Line::from(vec![
                Span::raw("Remove "),
                Span::styled(target, theme.bold()),
                Span::raw("?"),
            ]),
            Line::from(Span::styled(
                "Updates skills-cli.toml, skills-cli.lock, store_dir, and symlinks.",
                theme.muted(),
            )),
        ];
        Paragraph::new(body_lines)
            .wrap(Wrap { trim: true })
            .render(body_area, buf);

        let yes_label = " [y] Confirm ";
        let no_label = " [n / Esc] Cancel ";
        let yes_w = u16::try_from(display_width(yes_label)).unwrap_or(0);
        let no_w = u16::try_from(display_width(no_label)).unwrap_or(0);
        let yes_x = actions_area.x;
        let no_x = yes_x.saturating_add(yes_w).saturating_add(2);

        let yes_idx = state.targets.len();
        state.targets.push(ModalHitTarget {
            rect: Rect::new(yes_x, actions_area.y, yes_w, 1),
            action: ModalHitAction::ConfirmYes,
        });
        let no_idx = state.targets.len();
        state.targets.push(ModalHitTarget {
            rect: Rect::new(no_x, actions_area.y, no_w, 1),
            action: ModalHitAction::ConfirmNo,
        });

        let yes_style = if self.hovered_target == Some(yes_idx) {
            theme.tab_hover()
        } else {
            theme.badge_error()
        };
        let no_style = if self.hovered_target == Some(no_idx) {
            theme.tab_hover()
        } else {
            theme.badge_ok()
        };

        Paragraph::new(Line::from(vec![
            Span::styled(yes_label, yes_style),
            Span::raw("  "),
            Span::styled(no_label, no_style),
        ]))
        .render(actions_area, buf);
    }
}

struct AddRepoModal<'a> {
    form: &'a AddRepoForm,
    active_job: Option<&'a ActiveJob>,
    hovered_target: Option<usize>,
    theme: Theme,
}

impl StatefulWidget for AddRepoModal<'_> {
    type State = ModalTargetsState;

    fn render(self, area: Rect, buf: &mut Buffer, state: &mut Self::State) {
        let form = self.form;
        let theme = self.theme;
        let modal = centered_fixed_rect(74, 20, area);
        state.modal_outer = Some(modal);
        render_backdrop_scrim(area, modal, buf, theme);
        Clear.render(modal, buf);

        let (title_text, submit_verb) = match &form.mode {
            RepoFormMode::Add => (
                format!("Add Skill Repository ({})", form.target_scope.label()),
                "add",
            ),
            RepoFormMode::Edit { original_name } => {
                (format!("Edit Repository: {original_name}"), "save & sync")
            }
        };
        let footer = modal_hint_line(
            &[
                ("Tab/↑↓", "field"),
                ("Enter", submit_verb),
                ("Esc", "cancel"),
            ],
            theme,
        );

        let block = Block::default()
            .borders(Borders::ALL)
            .padding(Padding::horizontal(1))
            .border_type(theme.pane_border_type(true))
            .border_style(theme.modal_border())
            .title(modal_title_line(&title_text, theme))
            .title_bottom(footer.centered());
        let inner = block.inner(modal);
        block.render(modal, buf);

        if inner.width < 16 || inner.height < 8 {
            return;
        }

        let fields: [(AddField, &str, &TextInput, &str); 6] = [
            (
                AddField::Source,
                "Source *",
                &form.source,
                "owner/repo, owner/repo@skill, git URL, or ./path",
            ),
            (
                AddField::GitRef,
                "Git ref ",
                &form.git_ref,
                "optional --ref (branch, tag, or commit SHA)",
            ),
            (
                AddField::Name,
                "Alias   ",
                &form.name,
                "optional --name (override folder slug)",
            ),
            (
                AddField::Skills,
                "Skills  ",
                &form.skills,
                "optional --skill (comma-separated filter)",
            ),
            (
                AddField::Exclude,
                "Exclude ",
                &form.exclude,
                "optional --exclude (comma-separated globs)",
            ),
            (
                AddField::Rename,
                "Rename  ",
                &form.rename,
                "optional --rename (from=to, comma-separated)",
            ),
        ];

        let spacing: u16 = if inner.height >= 16 { 2 } else { 1 };
        let first_field_offset: u16 = if inner.height >= 12 { 2 } else { 1 };

        let subtitle_rect = Rect::new(inner.x, inner.y, inner.width, 1);
        let subtitle_text = if form.is_edit() {
            "Update skills-cli.toml fields and re-sync lockfile & symlinks"
        } else {
            "Source: owner/repo, owner/repo@skill, git URL, or ./local/path"
        };
        let subtitle = truncate_right(subtitle_text, usize::from(inner.width));
        Paragraph::new(Line::from(Span::styled(subtitle, theme.muted())))
            .render(subtitle_rect, buf);

        let mut last_field_bottom = inner.y.saturating_add(first_field_offset);

        for (idx, (kind, label, input, placeholder)) in fields.iter().enumerate() {
            let idx_u16 = u16::try_from(idx).unwrap_or(0);
            let row_y = inner
                .y
                .saturating_add(first_field_offset)
                .saturating_add(idx_u16.saturating_mul(spacing));
            if row_y >= inner.y + inner.height {
                break;
            }
            let field_rect = Rect::new(inner.x, row_y, inner.width, 1);
            last_field_bottom = row_y.saturating_add(1);

            let target_idx = state.targets.len();
            state.targets.push(ModalHitTarget {
                rect: field_rect,
                action: ModalHitAction::SelectAddField(*kind),
            });

            let is_active = form.active_field == *kind;
            let is_hovered = !is_active && self.hovered_target == Some(target_idx);
            let marker = if is_active { "▎ " } else { "  " };
            let label_style = if is_active {
                theme.active_field_label()
            } else {
                theme.kv_label()
            };

            let mut row_spans = vec![
                Span::styled(
                    marker,
                    if is_active {
                        theme.accent_bold()
                    } else {
                        theme.muted()
                    },
                ),
                Span::styled((*label).to_string(), label_style),
                Span::styled(": ", theme.muted()),
            ];
            let prefix_cols: usize = row_spans.iter().map(Span::width).sum();
            let field_box_cols = usize::from(field_rect.width)
                .saturating_sub(prefix_cols)
                .max(1);

            let cursor_offset = if input.is_empty() {
                let ph = truncate_right(placeholder, field_box_cols);
                let pad = field_box_cols.saturating_sub(display_width(&ph));
                let ph_style = theme.input_placeholder(is_active);
                row_spans.push(Span::styled(ph, ph_style));
                if pad > 0 {
                    row_spans.push(Span::styled(" ".repeat(pad), ph_style));
                }
                0
            } else {
                let (visible, cur_off) = slice_input_window(input, field_box_cols);
                let pad = field_box_cols.saturating_sub(display_width(&visible));
                let box_style = theme.input_box(is_active);
                row_spans.push(Span::styled(visible, box_style));
                if pad > 0 {
                    row_spans.push(Span::styled(" ".repeat(pad), box_style));
                }
                cur_off
            };

            let mut row_widget = Paragraph::new(Line::from(row_spans));
            if is_hovered {
                row_widget = row_widget.style(theme.tree_hover());
            }
            row_widget.render(field_rect, buf);

            if is_active && !form.submitting {
                let col_x = field_rect
                    .x
                    .saturating_add(u16::try_from(prefix_cols + cursor_offset).unwrap_or(0))
                    .min(field_rect.x + field_rect.width.saturating_sub(1));
                state.cursor = Some((col_x, field_rect.y));
            }
        }

        // Scope selector row when adding a new repository (`Project` vs `Global`).
        if !form.is_edit() {
            let scope_y = if spacing >= 2 && last_field_bottom + 2 < inner.y + inner.height {
                last_field_bottom.saturating_add(1)
            } else {
                last_field_bottom
            };
            if scope_y < inner.y + inner.height {
                last_field_bottom = scope_y.saturating_add(1);
                let is_active = form.active_field == AddField::Scope;
                let marker = if is_active { "▎ " } else { "  " };
                let label_style = if is_active {
                    theme.active_field_label()
                } else {
                    theme.kv_label()
                };
                let mut scope_spans = vec![
                    Span::styled(
                        marker,
                        if is_active {
                            theme.accent_bold()
                        } else {
                            theme.muted()
                        },
                    ),
                    Span::styled("Scope   ", label_style),
                    Span::styled(": ", theme.muted()),
                ];
                let mut cur_x: usize = scope_spans.iter().map(Span::width).sum();
                for (idx, &scope) in InstallScope::VARIANTS.iter().enumerate() {
                    if idx > 0 {
                        scope_spans.push(Span::raw(" "));
                        cur_x += 1;
                    }
                    let selected = form.target_scope == scope;
                    let pill = if theme.no_color {
                        if selected {
                            format!("[{}]", scope.label())
                        } else {
                            format!(" {} ", scope.label())
                        }
                    } else {
                        format!(" {} ", scope.label())
                    };
                    let pw = display_width(&pill);
                    let target_idx = state.targets.len();
                    if let (Ok(x), Ok(w)) = (
                        u16::try_from(usize::from(inner.x) + cur_x),
                        u16::try_from(pw),
                    ) {
                        state.targets.push(ModalHitTarget {
                            rect: Rect::new(x, scope_y, w, 1),
                            action: ModalHitAction::SetAddScope(scope),
                        });
                    }
                    let st = if self.hovered_target == Some(target_idx) {
                        theme.tab_hover()
                    } else if selected {
                        theme.file_tab_active()
                    } else {
                        theme.file_tab_inactive()
                    };
                    scope_spans.push(Span::styled(pill, st));
                    cur_x += pw;
                }
                let hint = if form.target_scope == InstallScope::Global {
                    "  (~/.agents)"
                } else {
                    "  (./skills-cli.toml)"
                };
                scope_spans.push(Span::styled(hint, theme.muted()));
                Paragraph::new(Line::from(scope_spans))
                    .render(Rect::new(inner.x, scope_y, inner.width, 1), buf);
            }
        }

        let status_y = if spacing >= 2 || last_field_bottom + 1 < inner.y + inner.height {
            last_field_bottom.saturating_add(1)
        } else {
            last_field_bottom
        };
        if status_y < inner.y + inner.height {
            let status_rect = Rect::new(
                inner.x,
                status_y,
                inner.width,
                (inner.y + inner.height).saturating_sub(status_y),
            );
            if form.submitting {
                let frame_str = self.active_job.map_or("⠋", ActiveJob::spinner_frame);
                let tick = self.active_job.map_or(0, |j| j.tick);
                let fallback = if form.is_edit() {
                    "Updating repository..."
                } else {
                    "Adding repository..."
                };
                let msg = self.active_job.map_or(fallback, |j| j.label.as_str());
                let text = format!("{frame_str} {msg} (Esc to close modal while running)");
                Paragraph::new(Line::from(theme.shimmer_spans(&text, tick)))
                    .wrap(Wrap { trim: false })
                    .render(status_rect, buf);
            } else if let Some(err) = &form.inline_error {
                Paragraph::new(Line::from(vec![
                    Span::styled(" ✗ ", theme.badge_error()),
                    Span::raw(" "),
                    Span::styled(err.clone(), theme.error()),
                ]))
                .wrap(Wrap { trim: false })
                .render(status_rect, buf);
            }
        }
    }
}

struct InitProjectModal<'a> {
    form: &'a InitProjectForm,
    active_job: Option<&'a ActiveJob>,
    hovered_target: Option<usize>,
    theme: Theme,
}

impl StatefulWidget for InitProjectModal<'_> {
    type State = ModalTargetsState;

    fn render(self, area: Rect, buf: &mut Buffer, state: &mut Self::State) {
        let form = self.form;
        let theme = self.theme;
        let modal = centered_fixed_rect(70, 15, area);
        state.modal_outer = Some(modal);
        render_backdrop_scrim(area, modal, buf, theme);
        Clear.render(modal, buf);

        let footer = modal_hint_line(
            &[
                ("Tab/↑↓", "field"),
                ("Space", "toggle"),
                ("Enter", "init"),
                ("Esc", "cancel"),
            ],
            theme,
        );

        let block = Block::default()
            .borders(Borders::ALL)
            .padding(Padding::horizontal(1))
            .border_type(theme.pane_border_type(true))
            .border_style(theme.modal_border())
            .title(modal_title_line("Initialize Project", theme))
            .title_bottom(footer.centered());
        let inner = block.inner(modal);
        block.render(modal, buf);

        if inner.width < 16 || inner.height < 6 {
            return;
        }

        let subtitle = truncate_right(
            "Create or update skills-cli.toml and optional mise.toml managed tasks",
            usize::from(inner.width),
        );
        Paragraph::new(Line::from(Span::styled(subtitle, theme.muted())))
            .render(Rect::new(inner.x, inner.y, inner.width, 1), buf);

        let spacing: u16 = if inner.height >= 12 { 2 } else { 1 };
        let first_offset: u16 = if inner.height >= 10 { 2 } else { 1 };
        let mut last_bottom = inner.y.saturating_add(first_offset);

        let text_fields = [
            (InitField::StoreDir, "Store dir", &form.store_dir, ".agent"),
            (
                InitField::LinkDir,
                "Link dir ",
                &form.link_dir,
                ".agents/skills",
            ),
        ];

        for (idx, (field, label, input, placeholder)) in text_fields.iter().enumerate() {
            let row_y = inner
                .y
                .saturating_add(first_offset)
                .saturating_add(u16::try_from(idx).unwrap_or(0).saturating_mul(spacing));
            if row_y >= inner.y + inner.height {
                break;
            }
            let field_rect = Rect::new(inner.x, row_y, inner.width, 1);
            last_bottom = row_y.saturating_add(1);

            let target_idx = state.targets.len();
            state.targets.push(ModalHitTarget {
                rect: field_rect,
                action: ModalHitAction::SelectInitField(*field),
            });

            let is_active = form.active_field == *field;
            let is_hovered = !is_active && self.hovered_target == Some(target_idx);
            let marker = if is_active { "▎ " } else { "  " };
            let label_style = if is_active {
                theme.active_field_label()
            } else {
                theme.kv_label()
            };
            let mut row_spans = vec![
                Span::styled(
                    marker,
                    if is_active {
                        theme.accent_bold()
                    } else {
                        theme.muted()
                    },
                ),
                Span::styled((*label).to_string(), label_style),
                Span::styled(": ", theme.muted()),
            ];
            let prefix_cols: usize = row_spans.iter().map(Span::width).sum();
            let box_cols = usize::from(field_rect.width)
                .saturating_sub(prefix_cols)
                .max(1);

            let cursor_offset = if input.is_empty() {
                let ph = truncate_right(placeholder, box_cols);
                let pad = box_cols.saturating_sub(display_width(&ph));
                let ph_style = theme.input_placeholder(is_active);
                row_spans.push(Span::styled(ph, ph_style));
                if pad > 0 {
                    row_spans.push(Span::styled(" ".repeat(pad), ph_style));
                }
                0
            } else {
                let (visible, cur_off) = slice_input_window(input, box_cols);
                let pad = box_cols.saturating_sub(display_width(&visible));
                let box_style = theme.input_box(is_active);
                row_spans.push(Span::styled(visible, box_style));
                if pad > 0 {
                    row_spans.push(Span::styled(" ".repeat(pad), box_style));
                }
                cur_off
            };
            let mut row_widget = Paragraph::new(Line::from(row_spans));
            if is_hovered {
                row_widget = row_widget.style(theme.tree_hover());
            }
            row_widget.render(field_rect, buf);

            if is_active && !form.submitting {
                let col_x = field_rect
                    .x
                    .saturating_add(u16::try_from(prefix_cols + cursor_offset).unwrap_or(0))
                    .min(field_rect.x + field_rect.width.saturating_sub(1));
                state.cursor = Some((col_x, field_rect.y));
            }
        }

        // Row 2: mise.toml toggle
        let toggle_y = inner
            .y
            .saturating_add(first_offset)
            .saturating_add(2u16.saturating_mul(spacing));
        if toggle_y < inner.y + inner.height {
            let toggle_rect = Rect::new(inner.x, toggle_y, inner.width, 1);
            let target_idx = state.targets.len();
            state.targets.push(ModalHitTarget {
                rect: toggle_rect,
                action: ModalHitAction::ToggleInitMise,
            });
            let is_active = form.active_field == InitField::MiseToggle;
            let is_hovered = self.hovered_target == Some(target_idx);
            let marker = if is_active { "▎ " } else { "  " };
            let label_style = if is_active {
                theme.active_field_label()
            } else {
                theme.kv_label()
            };
            let check = if form.mise {
                Span::styled(" [x] Enabled ", theme.badge_ok())
            } else {
                Span::styled(" [ ] Disabled ", theme.badge_muted())
            };
            let line = Line::from(vec![
                Span::styled(
                    marker,
                    if is_active {
                        theme.accent_bold()
                    } else {
                        theme.muted()
                    },
                ),
                Span::styled("mise.toml", label_style),
                Span::styled(": ", theme.muted()),
                check,
                Span::styled("  (Space/Click to toggle)", theme.muted()),
            ]);
            let mut w = Paragraph::new(line);
            if is_hovered {
                w = w.style(theme.tree_hover());
            }
            w.render(toggle_rect, buf);
            last_bottom = toggle_y.saturating_add(1);
        }

        // Row 3: mise integration mode pills
        let mode_y = inner
            .y
            .saturating_add(first_offset)
            .saturating_add(3u16.saturating_mul(spacing));
        if mode_y < inner.y + inner.height {
            let is_active = form.active_field == InitField::MiseMode;
            let marker = if is_active { "▎ " } else { "  " };
            let label_style = if is_active {
                theme.active_field_label()
            } else {
                theme.kv_label()
            };
            let mut spans = vec![
                Span::styled(
                    marker,
                    if is_active {
                        theme.accent_bold()
                    } else {
                        theme.muted()
                    },
                ),
                Span::styled("mise mode", label_style),
                Span::styled(": ", theme.muted()),
            ];
            let mut cur_w: usize = spans.iter().map(Span::width).sum();
            for (idx, &mode) in MiseIntegrationMode::VARIANTS.iter().enumerate() {
                if idx > 0 {
                    spans.push(Span::raw(" "));
                    cur_w += 1;
                }
                let selected = form.mise_mode == mode;
                let name = mode.as_ref();
                let text = if theme.no_color {
                    if selected {
                        format!("[{name}]")
                    } else {
                        name.to_string()
                    }
                } else {
                    format!(" {name} ")
                };
                let text_w = display_width(&text);
                let target_idx = state.targets.len();
                if let (Ok(x), Ok(w)) = (
                    u16::try_from(usize::from(inner.x) + cur_w),
                    u16::try_from(text_w),
                ) {
                    state.targets.push(ModalHitTarget {
                        rect: Rect::new(x, mode_y, w, 1),
                        action: ModalHitAction::SetInitMiseMode(mode),
                    });
                }
                let is_hovered = self.hovered_target == Some(target_idx);
                let st = if is_hovered {
                    theme.tab_hover()
                } else if !form.mise {
                    theme.muted()
                } else if selected {
                    theme.file_tab_active()
                } else {
                    theme.file_tab_inactive()
                };
                spans.push(Span::styled(text, st));
                cur_w += text_w;
            }
            Paragraph::new(Line::from(spans))
                .render(Rect::new(inner.x, mode_y, inner.width, 1), buf);
            last_bottom = mode_y.saturating_add(1);
        }

        let status_y = if last_bottom + 1 < inner.y + inner.height {
            last_bottom + 1
        } else {
            last_bottom
        };
        if status_y < inner.y + inner.height {
            let status_rect = Rect::new(
                inner.x,
                status_y,
                inner.width,
                (inner.y + inner.height).saturating_sub(status_y),
            );
            if form.submitting {
                let frame_str = self.active_job.map_or("⠋", ActiveJob::spinner_frame);
                let tick = self.active_job.map_or(0, |j| j.tick);
                let msg = self
                    .active_job
                    .map_or("Initializing...", |j| j.label.as_str());
                let text = format!("{frame_str} {msg}");
                Paragraph::new(Line::from(theme.shimmer_spans(&text, tick)))
                    .render(status_rect, buf);
            } else if let Some(err) = &form.inline_error {
                Paragraph::new(Line::from(vec![
                    Span::styled(" ✗ ", theme.badge_error()),
                    Span::raw(" "),
                    Span::styled(err.clone(), theme.error()),
                ]))
                .wrap(Wrap { trim: false })
                .render(status_rect, buf);
            }
        }
    }
}

struct CommandPaletteModal<'a> {
    palette: &'a CommandPaletteState,
    hovered_target: Option<usize>,
    theme: Theme,
}

impl StatefulWidget for CommandPaletteModal<'_> {
    type State = ModalTargetsState;

    fn render(self, area: Rect, buf: &mut Buffer, state: &mut Self::State) {
        let palette = self.palette;
        let theme = self.theme;
        let modal = centered_fixed_rect(74, 18, area);
        state.modal_outer = Some(modal);
        render_backdrop_scrim(area, modal, buf, theme);
        Clear.render(modal, buf);

        let footer = modal_hint_line(
            &[("↑↓", "select"), ("Enter/Click", "run"), ("Esc", "close")],
            theme,
        );
        let block = Block::default()
            .borders(Borders::ALL)
            .padding(Padding::horizontal(1))
            .border_type(theme.pane_border_type(true))
            .border_style(theme.modal_border())
            .title(modal_title_line("Command Palette", theme))
            .title_bottom(footer.centered());
        let inner = block.inner(modal);
        block.render(modal, buf);

        if inner.width < 12 || inner.height < 3 {
            return;
        }

        let [input_row, sep_row, list_row] = inner.layout(&Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Fill(1),
        ]));

        let box_style = theme.input_box(true);
        let ph_style = theme.input_placeholder(true);
        let prefix = Span::styled(" ▸ ", box_style.patch(theme.accent_bold()));
        let prefix_cols = prefix.width();
        let filtered = palette.filtered_actions();
        let count_suffix = format!(" ({}) ", filtered.len());
        let suffix_cols = if usize::from(input_row.width) > prefix_cols + count_suffix.len() + 8 {
            count_suffix.len()
        } else {
            0
        };
        let input_cols = usize::from(input_row.width)
            .saturating_sub(prefix_cols + suffix_cols)
            .max(1);

        let mut input_spans = vec![prefix];
        let cursor_offset = if palette.query.is_empty() {
            let ph = truncate_right("Type an action or shortcut...", input_cols);
            let pad = input_cols.saturating_sub(display_width(&ph));
            input_spans.push(Span::styled(ph, ph_style));
            if pad > 0 {
                input_spans.push(Span::styled(" ".repeat(pad), ph_style));
            }
            if suffix_cols > 0 {
                input_spans.push(Span::styled(count_suffix, ph_style));
            }
            0
        } else {
            let (vis, cur_off) = slice_input_window(&palette.query, input_cols);
            let vis_w = display_width(&vis);
            let pad = input_cols.saturating_sub(vis_w);
            input_spans.push(Span::styled(vis, box_style));
            if pad > 0 {
                input_spans.push(Span::styled(" ".repeat(pad), box_style));
            }
            if suffix_cols > 0 {
                input_spans.push(Span::styled(count_suffix, box_style.patch(theme.muted())));
            }
            cur_off
        };
        Paragraph::new(Line::from(input_spans)).render(input_row, buf);

        let cx = input_row
            .x
            .saturating_add(u16::try_from(prefix_cols + cursor_offset).unwrap_or(0))
            .min(input_row.x + input_row.width.saturating_sub(1));
        state.cursor = Some((cx, input_row.y));

        Paragraph::new(Line::from(Span::styled(
            "─".repeat(usize::from(sep_row.width)),
            theme.chrome(),
        )))
        .render(sep_row, buf);

        if filtered.is_empty() {
            Paragraph::new(Line::from(Span::styled(
                "  No matching commands.",
                theme.warn_bold(),
            )))
            .render(list_row, buf);
            return;
        }

        let sel = palette.selected.min(filtered.len() - 1);
        let needs_sb = filtered.len() > usize::from(list_row.height);
        let avail = usize::from(list_row.width)
            .saturating_sub(2)
            .saturating_sub(usize::from(needs_sb));

        let items: Vec<ListItem<'static>> = filtered
            .iter()
            .enumerate()
            .map(|(idx, (action, matches))| {
                let is_selected = idx == sel;
                let is_hovered = self.hovered_target == Some(idx) && !is_selected;
                let on_surface = is_selected || is_hovered;
                let key_badge = if theme.no_color {
                    format!("[{}]", action.key_hint())
                } else {
                    format!(" {} ", action.key_hint())
                };
                let key_len = display_width(&key_badge);
                let max_title = avail.saturating_sub(key_len + 2).max(8);
                let (mut title_spans, rendered_len) = styled_text_with_matches(
                    action.title(),
                    matches,
                    theme.surface_text(on_surface),
                    theme,
                    max_title,
                );
                let mut spans = Vec::with_capacity(title_spans.len() + 3);
                spans.append(&mut title_spans);
                let gap = avail.saturating_sub(rendered_len + key_len).max(1);
                spans.push(Span::raw(" ".repeat(gap)));
                spans.push(Span::styled(key_badge, theme.key_pill()));
                let item = ListItem::new(Line::from(spans));
                if is_hovered {
                    item.style(theme.tree_hover())
                } else {
                    item
                }
            })
            .collect();

        let mut list_state = ListState::default();
        list_state.select(Some(sel));
        StatefulWidget::render(
            List::new(items)
                .highlight_style(theme.tree_highlight(true))
                .highlight_symbol("▎ "),
            list_row,
            buf,
            &mut list_state,
        );

        let offset = list_state.offset();
        accentuate_modal_selection_bar(list_row, buf, sel, offset, theme);

        let visible_rows = usize::from(list_row.height);
        for (rel_y, (action, _)) in filtered.iter().skip(offset).take(visible_rows).enumerate() {
            if let Ok(y) = u16::try_from(usize::from(list_row.y) + rel_y) {
                state.targets.push(ModalHitTarget {
                    rect: Rect::new(list_row.x, y, list_row.width, 1),
                    action: ModalHitAction::PaletteExecute {
                        index: offset + rel_y,
                        action: *action,
                    },
                });
            }
        }

        if needs_sb {
            let sb_rect = Rect::new(modal.x, list_row.y, modal.width, list_row.height);
            let mut sb_state = ScrollbarState::new(filtered.len()).position(sel);
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(Some("│"))
                .track_style(theme.scrollbar_track(true))
                .thumb_symbol("┃")
                .thumb_style(theme.scrollbar_thumb(true))
                .render(sb_rect, buf, &mut sb_state);
        }
    }
}

struct FilePickerModal<'a> {
    picker: &'a FilePickerState,
    files: &'a [SkillPackageFile],
    active_file_idx: usize,
    skill_label: &'a str,
    hovered_target: Option<usize>,
    theme: Theme,
}

impl StatefulWidget for FilePickerModal<'_> {
    type State = ModalTargetsState;

    fn render(self, area: Rect, buf: &mut Buffer, state: &mut Self::State) {
        let picker = self.picker;
        let theme = self.theme;
        let modal = centered_fixed_rect(78, 20, area);
        state.modal_outer = Some(modal);
        render_backdrop_scrim(area, modal, buf, theme);
        Clear.render(modal, buf);

        let title_str = format!("Skill Files: {} ({})", self.skill_label, self.files.len());
        let footer = modal_hint_line(
            &[("↑↓", "select"), ("Enter/Click", "open"), ("Esc", "close")],
            theme,
        );
        let block = Block::default()
            .borders(Borders::ALL)
            .padding(Padding::horizontal(1))
            .border_type(theme.pane_border_type(true))
            .border_style(theme.modal_border())
            .title(modal_title_line(&title_str, theme))
            .title_bottom(footer.centered());
        let inner = block.inner(modal);
        block.render(modal, buf);

        if inner.width < 12 || inner.height < 3 {
            return;
        }

        let [input_row, sep_row, list_row] = inner.layout(&Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Fill(1),
        ]));

        let box_style = theme.input_box(true);
        let ph_style = theme.input_placeholder(true);
        let prefix = Span::styled(" ▸ ", box_style.patch(theme.accent_bold()));
        let prefix_cols = prefix.width();
        let filtered = picker.filtered_files(self.files);
        let count_suffix = format!(" ({}/{}) ", filtered.len(), self.files.len());
        let suffix_cols = if usize::from(input_row.width) > prefix_cols + count_suffix.len() + 8 {
            count_suffix.len()
        } else {
            0
        };
        let input_cols = usize::from(input_row.width)
            .saturating_sub(prefix_cols + suffix_cols)
            .max(1);

        let mut input_spans = vec![prefix];
        let cursor_offset = if picker.query.is_empty() {
            let ph = truncate_right(
                "Filter files by path (e.g. references, main.rs)...",
                input_cols,
            );
            let pad = input_cols.saturating_sub(display_width(&ph));
            input_spans.push(Span::styled(ph, ph_style));
            if pad > 0 {
                input_spans.push(Span::styled(" ".repeat(pad), ph_style));
            }
            if suffix_cols > 0 {
                input_spans.push(Span::styled(count_suffix, ph_style));
            }
            0
        } else {
            let (vis, cur_off) = slice_input_window(&picker.query, input_cols);
            let vis_w = display_width(&vis);
            let pad = input_cols.saturating_sub(vis_w);
            input_spans.push(Span::styled(vis, box_style));
            if pad > 0 {
                input_spans.push(Span::styled(" ".repeat(pad), box_style));
            }
            if suffix_cols > 0 {
                input_spans.push(Span::styled(count_suffix, box_style.patch(theme.muted())));
            }
            cur_off
        };
        Paragraph::new(Line::from(input_spans)).render(input_row, buf);

        let cx = input_row
            .x
            .saturating_add(u16::try_from(prefix_cols + cursor_offset).unwrap_or(0))
            .min(input_row.x + input_row.width.saturating_sub(1));
        state.cursor = Some((cx, input_row.y));

        Paragraph::new(Line::from(Span::styled(
            "─".repeat(usize::from(sep_row.width)),
            theme.chrome(),
        )))
        .render(sep_row, buf);

        if filtered.is_empty() {
            Paragraph::new(Line::from(Span::styled(
                "  No matching files in this skill package.",
                theme.warn_bold(),
            )))
            .render(list_row, buf);
            return;
        }

        let sel = picker.selected.min(filtered.len() - 1);
        let needs_sb = filtered.len() > usize::from(list_row.height);
        let avail = usize::from(list_row.width)
            .saturating_sub(2)
            .saturating_sub(usize::from(needs_sb));

        let items: Vec<ListItem<'static>> = filtered
            .iter()
            .enumerate()
            .map(|(idx, &(file_idx, file, ref matches))| {
                let is_selected = idx == sel;
                let is_hovered = self.hovered_target == Some(idx) && !is_selected;
                let on_surface = is_selected || is_hovered;

                let ext = file
                    .rel_path
                    .rsplit_once('.')
                    .map(|(_, e)| e.to_ascii_lowercase())
                    .unwrap_or_default();
                let (icon, icon_style) = if file.rel_path == "SKILL.md" {
                    ("◆ ", theme.accent_bold())
                } else if file.is_markdown {
                    ("◆ ", theme.accent())
                } else if matches!(
                    ext.as_str(),
                    "toml" | "yaml" | "yml" | "json" | "pkl" | "kdl"
                ) {
                    ("◈ ", theme.warn())
                } else {
                    ("◇ ", theme.muted())
                };

                let ext_tag = if ext.is_empty() {
                    String::new()
                } else {
                    format!(" {ext} ")
                };
                let size_badge = format!("{:>5}", format_human_bytes(file.size_bytes));
                let active_badge = if file_idx == self.active_file_idx {
                    "● "
                } else {
                    ""
                };
                let right_len = display_width(active_badge)
                    + (if ext_tag.is_empty() {
                        0
                    } else {
                        display_width(&ext_tag) + 1
                    })
                    + display_width(&size_badge);
                let max_path = avail.saturating_sub(2 + right_len + 2).max(8);

                let text_style = if file_idx == self.active_file_idx {
                    theme.surface_text_bold(on_surface)
                } else {
                    theme.surface_text(on_surface)
                };

                let mut spans = Vec::with_capacity(8);
                spans.push(Span::styled(icon, icon_style));

                let rendered_len = if matches.is_empty()
                    && display_width(&file.rel_path) <= max_path
                    && let Some((dir, base)) = file.rel_path.rsplit_once('/')
                {
                    let dir_part = format!("{dir}/");
                    let w = display_width(&dir_part) + display_width(base);
                    spans.push(Span::styled(dir_part, theme.muted()));
                    spans.push(Span::styled(base.to_string(), text_style));
                    w
                } else {
                    let (mut path_spans, len) = styled_text_with_matches(
                        &file.rel_path,
                        matches,
                        text_style,
                        theme,
                        max_path,
                    );
                    spans.append(&mut path_spans);
                    len
                };

                let gap = avail.saturating_sub(2 + rendered_len + right_len).max(1);
                spans.push(Span::raw(" ".repeat(gap)));
                if !active_badge.is_empty() {
                    spans.push(Span::styled(active_badge, theme.ok_bold()));
                }
                if !ext_tag.is_empty() {
                    spans.push(Span::styled(ext_tag, theme.badge_muted()));
                    spans.push(Span::raw(" "));
                }
                spans.push(Span::styled(size_badge, theme.muted()));

                let item = ListItem::new(Line::from(spans));
                if is_hovered {
                    item.style(theme.tree_hover())
                } else {
                    item
                }
            })
            .collect();

        let mut list_state = ListState::default();
        list_state.select(Some(sel));
        StatefulWidget::render(
            List::new(items)
                .highlight_style(theme.tree_highlight(true))
                .highlight_symbol("▎ "),
            list_row,
            buf,
            &mut list_state,
        );

        let offset = list_state.offset();
        accentuate_modal_selection_bar(list_row, buf, sel, offset, theme);

        let visible_rows = usize::from(list_row.height);
        for (rel_y, &(file_idx, _, _)) in
            filtered.iter().skip(offset).take(visible_rows).enumerate()
        {
            if let Ok(y) = u16::try_from(usize::from(list_row.y) + rel_y) {
                state.targets.push(ModalHitTarget {
                    rect: Rect::new(list_row.x, y, list_row.width, 1),
                    action: ModalHitAction::PickFile {
                        index: offset + rel_y,
                        file_idx,
                    },
                });
            }
        }

        if needs_sb {
            let sb_rect = Rect::new(modal.x, list_row.y, modal.width, list_row.height);
            let mut sb_state = ScrollbarState::new(filtered.len()).position(sel);
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(Some("│"))
                .track_style(theme.scrollbar_track(true))
                .thumb_symbol("┃")
                .thumb_style(theme.scrollbar_thumb(true))
                .render(sb_rect, buf, &mut sb_state);
        }
    }
}

fn accentuate_modal_selection_bar(
    list_row: Rect,
    buf: &mut Buffer,
    selected: usize,
    offset: usize,
    theme: Theme,
) {
    if selected >= offset
        && selected - offset < usize::from(list_row.height)
        && list_row.width >= 2
        && let Ok(sel_y) = u16::try_from(usize::from(list_row.y) + (selected - offset))
    {
        let bar_style = theme.tree_selection_bar(true);
        buf[(list_row.x, sel_y)].set_style(bar_style);
        buf[(list_row.x + 1, sel_y)].set_style(bar_style);
    }
}

struct DocumentOutlineModal<'a> {
    outline: &'a OutlinePickerState,
    headings: &'a [DocHeading],
    active_heading_idx: Option<usize>,
    file_label: &'a str,
    hovered_target: Option<usize>,
    theme: Theme,
}

impl StatefulWidget for DocumentOutlineModal<'_> {
    type State = ModalTargetsState;

    fn render(self, area: Rect, buf: &mut Buffer, state: &mut Self::State) {
        let outline = self.outline;
        let theme = self.theme;
        let modal = centered_fixed_rect(76, 20, area);
        state.modal_outer = Some(modal);
        render_backdrop_scrim(area, modal, buf, theme);
        Clear.render(modal, buf);

        let title_str = format!(
            "Document Outline: {} ({})",
            self.file_label,
            self.headings.len()
        );
        let footer = modal_hint_line(
            &[("↑↓", "select"), ("Enter/Click", "jump"), ("Esc", "close")],
            theme,
        );
        let block = Block::default()
            .borders(Borders::ALL)
            .padding(Padding::horizontal(1))
            .border_type(theme.pane_border_type(true))
            .border_style(theme.modal_border())
            .title(modal_title_line(&title_str, theme))
            .title_bottom(footer.centered());
        let inner = block.inner(modal);
        block.render(modal, buf);

        if inner.width < 12 || inner.height < 3 {
            return;
        }

        let [input_row, sep_row, list_row] = inner.layout(&Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Fill(1),
        ]));

        let box_style = theme.input_box(true);
        let ph_style = theme.input_placeholder(true);
        let prefix = Span::styled(" § ", box_style.patch(theme.accent_bold()));
        let prefix_cols = prefix.width();
        let filtered = outline.filtered_headings(self.headings);
        let count_suffix = format!(" ({}/{}) ", filtered.len(), self.headings.len());
        let suffix_cols = if usize::from(input_row.width) > prefix_cols + count_suffix.len() + 8 {
            count_suffix.len()
        } else {
            0
        };
        let input_cols = usize::from(input_row.width)
            .saturating_sub(prefix_cols + suffix_cols)
            .max(1);

        let mut input_spans = vec![prefix];
        let cursor_offset = if outline.query.is_empty() {
            let ph = truncate_right("Filter headings to jump to section...", input_cols);
            let pad = input_cols.saturating_sub(display_width(&ph));
            input_spans.push(Span::styled(ph, ph_style));
            if pad > 0 {
                input_spans.push(Span::styled(" ".repeat(pad), ph_style));
            }
            if suffix_cols > 0 {
                input_spans.push(Span::styled(count_suffix, ph_style));
            }
            0
        } else {
            let (vis, cur_off) = slice_input_window(&outline.query, input_cols);
            let vis_w = display_width(&vis);
            let pad = input_cols.saturating_sub(vis_w);
            input_spans.push(Span::styled(vis, box_style));
            if pad > 0 {
                input_spans.push(Span::styled(" ".repeat(pad), box_style));
            }
            if suffix_cols > 0 {
                input_spans.push(Span::styled(count_suffix, box_style.patch(theme.muted())));
            }
            cur_off
        };
        Paragraph::new(Line::from(input_spans)).render(input_row, buf);

        let cx = input_row
            .x
            .saturating_add(u16::try_from(prefix_cols + cursor_offset).unwrap_or(0))
            .min(input_row.x + input_row.width.saturating_sub(1));
        state.cursor = Some((cx, input_row.y));

        Paragraph::new(Line::from(Span::styled(
            "─".repeat(usize::from(sep_row.width)),
            theme.chrome(),
        )))
        .render(sep_row, buf);

        if filtered.is_empty() {
            Paragraph::new(Line::from(Span::styled(
                "  No matching headings.",
                theme.warn_bold(),
            )))
            .render(list_row, buf);
            return;
        }

        let sel = outline.selected.min(filtered.len() - 1);
        let needs_sb = filtered.len() > usize::from(list_row.height);
        let avail = usize::from(list_row.width)
            .saturating_sub(2)
            .saturating_sub(usize::from(needs_sb));

        let items: Vec<ListItem<'static>> = filtered
            .iter()
            .enumerate()
            .map(|(idx, &(heading_idx, heading, ref matches))| {
                let is_selected = idx == sel;
                let is_hovered = self.hovered_target == Some(idx) && !is_selected;
                let on_surface = is_selected || is_hovered;
                let is_current = self.active_heading_idx == Some(heading_idx);

                let indent_cols = usize::from(heading.level.saturating_sub(1).min(3)) * 2;
                let (marker, marker_style, title_style) = match heading.level {
                    1 => (
                        "▌ ",
                        theme.accent_bold(),
                        theme.surface_text_bold(on_surface),
                    ),
                    2 => ("▪ ", theme.md_h2(), theme.surface_text(on_surface)),
                    3 => ("▸ ", theme.md_h3(), theme.surface_text(on_surface)),
                    _ => ("· ", theme.muted(), theme.surface_text(on_surface)),
                };

                let cur_tag = if is_current { "● " } else { "" };
                let line_badge = format!("L{:<3}", heading.line_idx + 1);
                let right_w = display_width(cur_tag) + display_width(&line_badge);
                let prefix_w = indent_cols + display_width(marker);
                let max_title = avail.saturating_sub(prefix_w + right_w + 2).max(8);

                let (mut title_spans, rendered_w) = styled_text_with_matches(
                    &heading.title,
                    matches,
                    title_style,
                    theme,
                    max_title,
                );

                let mut spans = Vec::with_capacity(title_spans.len() + 6);
                if indent_cols > 0 {
                    spans.push(Span::raw(" ".repeat(indent_cols)));
                }
                spans.push(Span::styled(marker, marker_style));
                spans.append(&mut title_spans);

                let used = prefix_w + rendered_w;
                let gap = avail.saturating_sub(used + right_w).max(1);
                spans.push(Span::raw(" ".repeat(gap)));
                if !cur_tag.is_empty() {
                    spans.push(Span::styled(cur_tag, theme.ok_bold()));
                }
                spans.push(Span::styled(line_badge, theme.muted()));

                let item = ListItem::new(Line::from(spans));
                if is_hovered {
                    item.style(theme.tree_hover())
                } else {
                    item
                }
            })
            .collect();

        let mut list_state = ListState::default();
        list_state.select(Some(sel));
        StatefulWidget::render(
            List::new(items)
                .highlight_style(theme.tree_highlight(true))
                .highlight_symbol("▎ "),
            list_row,
            buf,
            &mut list_state,
        );

        let offset = list_state.offset();
        accentuate_modal_selection_bar(list_row, buf, sel, offset, theme);

        let visible_rows = usize::from(list_row.height);
        for (rel_y, &(_, heading, _)) in filtered.iter().skip(offset).take(visible_rows).enumerate()
        {
            if let Ok(y) = u16::try_from(usize::from(list_row.y) + rel_y) {
                state.targets.push(ModalHitTarget {
                    rect: Rect::new(list_row.x, y, list_row.width, 1),
                    action: ModalHitAction::JumpHeading {
                        index: offset + rel_y,
                        line_idx: heading.line_idx,
                    },
                });
            }
        }

        if needs_sb {
            let sb_rect = Rect::new(modal.x, list_row.y, modal.width, list_row.height);
            let mut sb_state = ScrollbarState::new(filtered.len()).position(sel);
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(Some("│"))
                .track_style(theme.scrollbar_track(true))
                .thumb_symbol("┃")
                .thumb_style(theme.scrollbar_thumb(true))
                .render(sb_rect, buf, &mut sb_state);
        }
    }
}

fn render_fullscreen_reader(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &mut TuiApp,
) -> Option<(u16, u16)> {
    let theme = app.theme;
    let reader_area = Rect::new(
        area.x,
        area.y,
        area.width,
        area.height.saturating_sub(1).max(4),
    );
    app.regions.modal_outer = Some(reader_area);
    render_backdrop_scrim(area, reader_area, frame.buffer_mut(), theme);
    frame.render_widget(Clear, reader_area);

    let active_rel = app
        .active_skill_file()
        .map_or("SKILL.md", |f| f.rel_path.as_str())
        .to_string();
    let file_count = app.skill_files.len().max(1);
    let title_label = match app.selected_skill() {
        Some(s) if file_count > 1 => format!(
            " ▸ {active_rel} — {}/{} [{}/{file_count}] ",
            s.repo,
            s.skill,
            app.selected_file_idx + 1
        ),
        Some(s) => format!(" ▸ {active_rel} — {}/{} ", s.repo, s.skill),
        None => format!(" ▸ {active_rel} Reader "),
    };

    let inner = reader_area.inner(Margin::new(2, 1));
    let inner_width = usize::from(inner.width);

    let show_file_tabs = file_count > 1 && inner.height >= 3;
    let show_doc_search = app.preview_search_active || !app.preview_search_input.is_empty();
    let after_tabs_h = if show_file_tabs {
        inner.height.saturating_sub(1)
    } else {
        inner.height
    };
    let has_search_row = show_doc_search && after_tabs_h >= 2;
    let viewport_h = if has_search_row {
        after_tabs_h.saturating_sub(1)
    } else {
        after_tabs_h
    };
    app.last_reader_viewport_h = viewport_h;

    let total_lines = {
        let lines = app.cached_preview_lines(inner_width, prewrap_plain_lines);
        u16::try_from(lines.len()).unwrap_or(u16::MAX)
    };
    let computed_max = total_lines.saturating_sub(viewport_h);

    let need_jump = app.preview_search_needs_jump;
    if need_jump {
        app.preview_search_needs_jump = false;
    }
    let jump_target = if need_jump {
        app.preview_match_lines.get(app.preview_match_idx).copied()
    } else {
        None
    };

    let current_scroll = match &mut app.modal {
        ModalState::FullscreenReader { scroll, max_scroll } => {
            *max_scroll = computed_max;
            if let Some(target_line) = jump_target {
                *scroll = adjust_scroll_for_match(*scroll, target_line, viewport_h, computed_max);
            }
            *scroll = (*scroll).min(computed_max);
            *scroll
        }
        _ => 0,
    };

    let match_part = preview_match_badge_fragment(app);
    let mut bottom_spans = vec![Span::raw(" ")];
    if !match_part.is_empty() {
        bottom_spans.push(Span::styled(
            match_part.trim_end_matches(" · ").to_string(),
            theme.warn_bold(),
        ));
        bottom_spans.push(Span::styled(" · ", theme.chrome()));
    }
    bottom_spans.push(Span::styled(
        format!("{}/{}", current_scroll + 1, total_lines.max(1)),
        theme.muted(),
    ));
    bottom_spans.push(Span::styled(" · ", theme.chrome()));
    bottom_spans.push(Span::styled("/", theme.key_hint()));
    bottom_spans.push(Span::styled(" search · ", theme.muted()));
    if !app.doc_headings().is_empty() {
        bottom_spans.push(Span::styled("t", theme.key_hint()));
        bottom_spans.push(Span::styled(" outline · ", theme.muted()));
    }
    if !app.doc_code_blocks().is_empty() {
        bottom_spans.push(Span::styled("y", theme.key_hint()));
        bottom_spans.push(Span::styled(" copy code · ", theme.muted()));
    }
    bottom_spans.push(Span::styled("[/]", theme.key_hint()));
    bottom_spans.push(Span::styled(" files · ", theme.muted()));
    bottom_spans.push(Span::styled("o/Esc", theme.key_hint()));
    bottom_spans.push(Span::styled(" close ", theme.muted()));

    let block = Block::default()
        .borders(Borders::ALL)
        .padding(Padding::horizontal(1))
        .border_type(theme.pane_border_type(true))
        .border_style(theme.modal_border())
        .title(Span::styled(title_label, theme.bold()))
        .title_bottom(Line::from(bottom_spans).right_aligned());

    let mut cursor = None;
    let buf = frame.buffer_mut();
    block.render(reader_area, buf);

    if inner.width > 0 && inner.height > 0 {
        let after_tabs = if show_file_tabs {
            let [tab_row, rest] = inner.layout(&Layout::vertical([
                Constraint::Length(1),
                Constraint::Fill(1),
            ]));
            let mut spans = Vec::new();
            let mut used = 0usize;
            for (idx, file) in app.skill_files.iter().enumerate() {
                let sep = if idx == 0 { "" } else { " " };
                let glyph = if file.is_markdown { "◆" } else { "◇" };
                let label = if theme.no_color {
                    if idx == app.selected_file_idx {
                        format!("[{}]", file.rel_path)
                    } else {
                        file.rel_path.clone()
                    }
                } else {
                    format!(" {glyph} {} ", file.rel_path)
                };
                let sep_w = display_width(sep);
                let label_w = display_width(&label);
                if used + sep_w + label_w > usize::from(tab_row.width) {
                    break;
                }
                if !sep.is_empty() {
                    spans.push(Span::raw(sep));
                    used += sep_w;
                }
                let target_idx = app.regions.modal_targets.len();
                if let (Ok(x), Ok(w)) = (
                    u16::try_from(usize::from(tab_row.x) + used),
                    u16::try_from(label_w),
                ) {
                    app.regions.modal_targets.push(ModalHitTarget {
                        rect: Rect::new(x, tab_row.y, w, 1),
                        action: ModalHitAction::SelectFileTab(idx),
                    });
                }
                let st = if app.hovered_modal_target == Some(target_idx) {
                    theme.tab_hover()
                } else if idx == app.selected_file_idx {
                    theme.file_tab_active()
                } else {
                    theme.file_tab_inactive()
                };
                spans.push(Span::styled(label, st));
                used += label_w;
            }
            Paragraph::new(Line::from(spans)).render(tab_row, buf);
            rest
        } else {
            inner
        };

        let content_rect = if has_search_row {
            let [search_row, content_row] = after_tabs.layout(&Layout::vertical([
                Constraint::Length(1),
                Constraint::Fill(1),
            ]));
            PreviewSearchBar {
                input: &app.preview_search_input,
                active: app.preview_search_active,
                match_count: app.preview_match_lines.len(),
                match_idx: app.preview_match_idx,
                allow_cursor: true,
                theme,
            }
            .render(search_row, buf, &mut cursor);
            content_row
        } else {
            after_tabs
        };

        let hovered_modal_idx = app.hovered_modal_target;
        let mut modal_targets = std::mem::take(&mut app.regions.modal_targets);
        let lines = app.cached_preview_lines(inner_width, prewrap_plain_lines);
        Paragraph::new(lines.to_vec())
            .scroll((current_scroll, 0))
            .render(content_rect, buf);

        for block in app.doc_code_blocks() {
            if let Some(rect) =
                code_copy_chip_rect(block, usize::from(current_scroll), content_rect)
            {
                let target_idx = modal_targets.len();
                let hovered = hovered_modal_idx == Some(target_idx);
                let recently_copied = app.is_code_block_recently_copied(block.header_line_idx);
                paint_code_copy_chip_feedback(
                    rect,
                    content_rect,
                    buf,
                    hovered,
                    recently_copied,
                    theme,
                );
                modal_targets.push(ModalHitTarget {
                    rect,
                    action: ModalHitAction::CopyCodeBlock {
                        lang: block.lang.clone(),
                        content: block.content.clone(),
                        header_line_idx: block.header_line_idx,
                    },
                });
            }
        }
        app.regions.modal_targets = modal_targets;
    }

    if total_lines > viewport_h {
        render_vertical_scrollbar_buf(
            reader_area,
            buf,
            usize::from(computed_max) + 1,
            usize::from(current_scroll),
            theme.scrollbar_track(true),
            theme.scrollbar_thumb(true),
        );
    }

    cursor
}
