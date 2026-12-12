use std::path::Path;

use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, StatefulWidget, Widget};

use super::{truncate_left, workspace_issue_count};
use crate::tui::app::{ActiveJob, HeaderAction, TuiApp};
use crate::tui::markdown::display_width;
use crate::tui::theme::Theme;
use crate::types::{CheckReport, InstallScope, SkillHealth};
use strum::VariantArray;

const PROGRESS_PULSE: &[&str] = &["▰▱▱", "▰▰▱", "▰▰▰", "▱▰▰", "▱▱▰", "▱▱▱"];

pub(crate) struct HeaderBar<'a> {
    active_scope: InstallScope,
    report: &'a CheckReport,
    has_manifest: bool,
    offline_mode: bool,
    active_job: Option<&'a ActiveJob>,
    custom_split: Option<u16>,
    hovered_button: Option<usize>,
    cwd: &'a Path,
    theme: Theme,
}

impl<'a> HeaderBar<'a> {
    pub(crate) fn new(app: &'a TuiApp) -> Self {
        Self {
            active_scope: app.active_scope,
            report: &app.report,
            has_manifest: app.has_manifest,
            offline_mode: app.offline_mode,
            active_job: app.active_job.as_ref(),
            custom_split: app.split_ratio_pct,
            hovered_button: app.hovered_header_button,
            cwd: &app.cwd,
            theme: app.theme,
        }
    }
}

#[derive(Default)]
pub(crate) struct HeaderState {
    pub(crate) buttons: Vec<(Rect, HeaderAction)>,
}

impl StatefulWidget for HeaderBar<'_> {
    type State = HeaderState;

    fn render(self, area: Rect, buf: &mut Buffer, state: &mut Self::State) {
        let theme = self.theme;
        state.buttons.clear();

        let repo_count = self.report.repos.len();
        let skill_count: usize = self.report.repos.iter().map(|r| r.skills.len()).sum();
        let updates_count = self
            .report
            .repos
            .iter()
            .filter(|r| r.update_available)
            .count();
        let issues_count = workspace_issue_count(self.report);

        let mut spans: Vec<Span<'static>> = vec![Span::raw(" ")];
        let mut cur_w: usize = 1;

        let push_clickable = |spans: &mut Vec<Span<'static>>,
                              buttons: &mut Vec<(Rect, HeaderAction)>,
                              cur_w: &mut usize,
                              label: String,
                              base_style: Style,
                              action: HeaderAction| {
            let w = display_width(&label);
            let idx = buttons.len();
            if let (Ok(x), Ok(rw)) = (
                u16::try_from(usize::from(area.x) + *cur_w),
                u16::try_from(w),
            ) {
                buttons.push((Rect::new(x, area.y, rw, 1), action));
            }
            let st = if self.hovered_button == Some(idx) {
                theme.tab_hover()
            } else {
                base_style
            };
            spans.push(Span::styled(label, st));
            *cur_w += w;
        };

        // Scope switcher pills: [Project] [Global]
        for (idx, &scope) in InstallScope::VARIANTS.iter().enumerate() {
            if idx > 0 {
                spans.push(Span::raw(" "));
                cur_w += 1;
            }
            let is_active = scope == self.active_scope;
            let label = if theme.no_color {
                if is_active {
                    format!("[{}]", scope.label())
                } else {
                    scope.label().to_string()
                }
            } else {
                format!(" {} ", scope.label())
            };
            let style = if is_active {
                theme.file_tab_active()
            } else {
                theme.file_tab_inactive()
            };
            push_clickable(
                &mut spans,
                &mut state.buttons,
                &mut cur_w,
                label,
                style,
                HeaderAction::SetScope(scope),
            );
        }
        spans.push(Span::styled(" │ ", theme.chrome()));
        cur_w += 3;

        let (badge_text, badge_style) = if !self.has_manifest && self.report.ok && repo_count == 0 {
            (" [INIT] ".to_string(), theme.badge_muted())
        } else if self.report.ok {
            (" [CLEAN] ".to_string(), theme.badge_ok())
        } else {
            (" [OUT OF SYNC] ".to_string(), theme.badge_warn())
        };
        push_clickable(
            &mut spans,
            &mut state.buttons,
            &mut cur_w,
            badge_text,
            badge_style,
            HeaderAction::ToggleDiagnostics,
        );

        // Visual per-skill health sparkbar (`▰▰▰`) — immediate at-a-glance workspace telemetry.
        let spark_spans = build_health_sparkbar(self.report, theme);
        if !spark_spans.is_empty() && area.width >= 76 {
            spans.push(Span::raw(" "));
            cur_w += 1;
            for sp in spark_spans {
                cur_w += sp.width();
                spans.push(sp);
            }
            spans.push(Span::raw("  "));
            cur_w += 2;
        } else {
            spans.push(Span::raw("  "));
            cur_w += 2;
        }

        let repo_noun = if repo_count == 1 { "repo" } else { "repos" };
        let skill_noun = if skill_count == 1 { "skill" } else { "skills" };
        let inventory_idx = state.buttons.len();
        let inv_hovered = self.hovered_button == Some(inventory_idx);
        let inv_text = format!("{repo_count} {repo_noun} · {skill_count} {skill_noun}");
        let inv_w = display_width(&inv_text);
        if let (Ok(x), Ok(rw)) = (
            u16::try_from(usize::from(area.x) + cur_w),
            u16::try_from(inv_w),
        ) {
            state
                .buttons
                .push((Rect::new(x, area.y, rw, 1), HeaderAction::FilterAll));
        }
        if inv_hovered {
            spans.push(Span::styled(inv_text, theme.tab_hover()));
        } else {
            spans.push(Span::styled(format!("{repo_count}"), theme.bold()));
            spans.push(Span::styled(format!(" {repo_noun}"), theme.muted()));
            spans.push(Span::styled(" · ", theme.chrome()));
            spans.push(Span::styled(format!("{skill_count}"), theme.bold()));
            spans.push(Span::styled(format!(" {skill_noun}"), theme.muted()));
        }
        cur_w += inv_w;

        spans.push(Span::styled(" · ", theme.chrome()));
        cur_w += 3;

        if updates_count > 0 {
            let upd_noun = if updates_count == 1 {
                "update"
            } else {
                "updates"
            };
            push_clickable(
                &mut spans,
                &mut state.buttons,
                &mut cur_w,
                format!("↑{updates_count} {upd_noun}"),
                theme.warn_bold(),
                HeaderAction::FilterUpdates,
            );
            spans.push(Span::styled(" · ", theme.chrome()));
            cur_w += 3;
        } else if area.width >= 108 {
            spans.push(Span::styled("up to date", theme.muted()));
            spans.push(Span::styled(" · ", theme.chrome()));
            cur_w += 13;
        }

        let issue_style = if issues_count > 0 {
            theme.error_bold()
        } else {
            theme.muted()
        };
        push_clickable(
            &mut spans,
            &mut state.buttons,
            &mut cur_w,
            format!("{issues_count} issue(s)"),
            issue_style,
            HeaderAction::FilterIssues,
        );

        let mode_label = if self.offline_mode {
            " ○ offline "
        } else {
            " ● online "
        };
        if cur_w + 3 + display_width(mode_label) <= usize::from(area.width) && area.width >= 92 {
            spans.push(Span::styled(" · ", theme.chrome()));
            cur_w += 3;
            push_clickable(
                &mut spans,
                &mut state.buttons,
                &mut cur_w,
                mode_label.to_string(),
                if self.offline_mode {
                    theme.badge_muted()
                } else {
                    theme.badge_ok()
                },
                HeaderAction::CheckUpstream,
            );
        }

        let left_line = Line::from(spans);
        let left_width = left_line.width();

        let right_line: Option<Line<'static>> = if let Some(job) = self.active_job {
            let pulse = PROGRESS_PULSE[job.tick % PROGRESS_PULSE.len()];
            let label = format!("{} {} ", job.spinner_frame(), job.label);
            let mut right_spans = vec![Span::styled(format!("{pulse} "), theme.chrome())];
            right_spans.extend(theme.shimmer_spans(&label, job.tick));
            Some(Line::from(right_spans))
        } else {
            let split_tag = self
                .custom_split
                .map(|pct| format!("⟷ {pct}% · "))
                .unwrap_or_default();
            let split_w = display_width(&split_tag);
            let cwd_str = self.cwd.display().to_string();
            let avail = usize::from(area.width).saturating_sub(left_width + split_w + 5);
            if avail >= 14 {
                let mut r_spans = Vec::new();
                if !split_tag.is_empty() {
                    r_spans.push(Span::styled(split_tag, theme.accent()));
                }
                r_spans.push(Span::styled("⌂ ", theme.chrome()));
                r_spans.push(Span::styled(
                    format!("{} ", truncate_left(&cwd_str, avail)),
                    theme.muted(),
                ));
                Some(Line::from(r_spans))
            } else {
                None
            }
        };

        if let Some(right) = right_line {
            let rw = u16::try_from(right.width()).unwrap_or(0);
            if area.width > rw + 12 {
                let [left_area, right_area] = area.layout(&Layout::horizontal([
                    Constraint::Fill(1),
                    Constraint::Length(rw),
                ]));
                Paragraph::new(left_line).render(left_area, buf);
                Paragraph::new(right)
                    .alignment(Alignment::Right)
                    .render(right_area, buf);
                return;
            }
        }

        Paragraph::new(left_line).render(area, buf);
    }
}

fn build_health_sparkbar(report: &CheckReport, theme: Theme) -> Vec<Span<'static>> {
    let mut states: Vec<u8> = Vec::new();
    for repo in &report.repos {
        if repo.skills.is_empty() {
            if repo.unlocked || repo.remote_error.is_some() {
                states.push(2);
            } else if repo.update_available {
                states.push(1);
            } else {
                states.push(0);
            }
        } else {
            for skill in &repo.skills {
                let st = match skill.health {
                    SkillHealth::Ok if repo.update_available => 1,
                    SkillHealth::Ok => 0,
                    SkillHealth::Unlinked => 1,
                    SkillHealth::Modified | SkillHealth::Missing | SkillHealth::BrokenLink => 2,
                };
                states.push(st);
            }
        }
    }
    if states.is_empty() {
        return Vec::new();
    }

    // Condense into at most 8 segments (worst status in each bucket wins) so even 50-skill workspaces stay crisp.
    let seg_count = states.len().min(8);
    let mut spans = Vec::with_capacity(seg_count);
    for seg in 0..seg_count {
        let start = seg * states.len() / seg_count;
        let end = ((seg + 1) * states.len() / seg_count).max(start + 1);
        let worst = states[start..end].iter().copied().max().unwrap_or(0);
        let (glyph, style) = match (theme.no_color, worst) {
            (true, 0) => ("▪", theme.bold()),
            (true, 1) => ("▫", theme.muted()),
            (true, _) => ("×", theme.bold()),
            (false, 0) => ("▰", theme.ok()),
            (false, 1) => ("▰", theme.warn()),
            (false, _) => ("▰", theme.error_bold()),
        };
        spans.push(Span::styled(glyph, style));
    }
    spans
}
