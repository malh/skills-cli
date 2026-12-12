use std::collections::BTreeMap;
use std::time::Duration;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::style::{Color, Modifier};
use tempfile::TempDir;

use crate::config::read_manifest;
use crate::error::SkillsError;
use crate::types::{CheckReport, RepoCheckStatus, SkillHealth, SkillStatusEntry};

use super::TuiOptions;
use super::app::{AddField, DrawerTab, ModalState, PaneFocus, QuickFilter, TreeEntry, TuiApp};
use super::input::{handle_key, handle_mouse};
use super::markdown::{parse_skill_doc, render_numbered_file, render_skill_doc};
use super::theme::Theme;
use super::widgets::draw;
use super::worker::{
    ErrorRecord, ModalFailureTarget, WorkerEvent, WorkerOutcome, WorkspaceSnapshot,
};
fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn type_str(app: &mut TuiApp, text: &str) {
    for ch in text.chars() {
        handle_key(app, key(KeyCode::Char(ch)));
    }
}

fn buffer_to_string(buf: &Buffer) -> String {
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn sample_fixture(dir: &TempDir) -> TuiApp {
    let alpha_skill_dir = dir.path().join(".agent/alpha-tools/ast-search");
    xx::file::mkdirp(&alpha_skill_dir).unwrap();
    let rich_md = r#"---
name: ast-search
version: "1.2.0"
tags: [rust, ast, cli]
description: >
  Structural code search and rewrite workflow
  powered by tree-sitter patterns.
---

# AST Search Guide

Use `ast-grep` with **structural patterns** for _fast_ code queries.

## Quick Rules

- [x] Prefer AST matching over regex
- [ ] Run `mise run ci` before shipping
  - Nested sub-item detail

```rust
fn main() {
    let ok = true;
}
```

| Flag | Purpose |
| --- | --- |
| `--lang` | Target language |

> Always verify rule tests before committing.
"#;
    let mut padded_md = rich_md.to_string();
    for idx in 1..=30 {
        padded_md.push_str(&format!(
            "\n### Section {idx}\nExtra line {idx} with `code_{idx}`.\n"
        ));
    }
    xx::file::write(alpha_skill_dir.join("SKILL.md"), padded_md).unwrap();

    let lint_skill_dir = dir.path().join(".agent/alpha-tools/hk-lint");
    xx::file::mkdirp(&lint_skill_dir).unwrap();
    xx::file::write(
        lint_skill_dir.join("SKILL.md"),
        "---\nname: hk-lint\ndescription: Hook linter\ntags:\n  - hooks\n  - git\n---\n# hk\nRun hooks.\n",
    )
    .unwrap();

    let beta_skill_dir = dir.path().join(".agent/beta-pack/deploy-helper");
    xx::file::mkdirp(&beta_skill_dir).unwrap();
    xx::file::write(
        beta_skill_dir.join("SKILL.md"),
        "---\nname: deploy-helper\ndescription: Deployment workflow\n---\n# Deploy\nShip safely.\n",
    )
    .unwrap();

    let mut app = TuiApp::load(
        dir.path(),
        TuiOptions {
            offline: true,
            no_color: false,
        },
    );
    app.theme = Theme::new(false);

    let snapshot = WorkspaceSnapshot {
        store_dir: ".agent".to_string(),
        link_dir: ".agents/skills".to_string(),
        has_manifest: true,
        manifest_repos: BTreeMap::new(),
        report: CheckReport {
            ok: false,
            repos: vec![
                RepoCheckStatus {
                    repo: "alpha-tools".to_string(),
                    source: "jdx/alpha-tools".to_string(),
                    git_ref: Some("main".to_string()),
                    locked_commit: Some("a1b2c3d4e5f6a1b2c3d4".to_string()),
                    remote_commit: Some("f6e5d4c3b2a1f6e5d4c3".to_string()),
                    update_available: true,
                    unlocked: false,
                    remote_error: None,
                    skills: vec![
                        SkillStatusEntry {
                            repo: "alpha-tools".to_string(),
                            skill: "ast-search".to_string(),
                            link_name: "ast-search".to_string(),
                            store_path: ".agent/alpha-tools/ast-search".to_string(),
                            link_path: ".agents/skills/ast-search".to_string(),
                            health: SkillHealth::Ok,
                            expected_hash: Some("deadbeef12345678".to_string()),
                            actual_hash: Some("deadbeef12345678".to_string()),
                        },
                        SkillStatusEntry {
                            repo: "alpha-tools".to_string(),
                            skill: "hk-lint".to_string(),
                            link_name: "hk-lint".to_string(),
                            store_path: ".agent/alpha-tools/hk-lint".to_string(),
                            link_path: ".agents/skills/hk-lint".to_string(),
                            health: SkillHealth::Modified,
                            expected_hash: Some("aaaa111122223333".to_string()),
                            actual_hash: Some("bbbb999988887777".to_string()),
                        },
                    ],
                },
                RepoCheckStatus {
                    repo: "beta-pack".to_string(),
                    source: "jdx/beta-pack".to_string(),
                    git_ref: None,
                    locked_commit: Some("99887766554433221100".to_string()),
                    remote_commit: Some("99887766554433221100".to_string()),
                    update_available: false,
                    unlocked: false,
                    remote_error: None,
                    skills: vec![SkillStatusEntry {
                        repo: "beta-pack".to_string(),
                        skill: "deploy-helper".to_string(),
                        link_name: "deploy-helper".to_string(),
                        store_path: ".agent/beta-pack/deploy-helper".to_string(),
                        link_path: ".agents/skills/deploy-helper".to_string(),
                        health: SkillHealth::Ok,
                        expected_hash: Some("1122334455667788".to_string()),
                        actual_hash: Some("1122334455667788".to_string()),
                    }],
                },
            ],
            stale_links: Vec::new(),
            link_error: None,
        },
    };
    app.apply_snapshot(snapshot);
    app
}

#[test]
fn responsive_layouts_80x24_stacked_and_140x40_wide_render_cleanly() {
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    // Select first skill (`ast-search`) so SKILL.md preview + metadata render.
    handle_key(&mut app, key(KeyCode::Char('j')));
    assert_eq!(
        app.selected_skill().map(|s| s.skill.as_str()),
        Some("ast-search")
    );

    // 1. Narrow 80x24 uses vertical stacked layout without clipping headers/modals.
    let mut narrow = Terminal::new(TestBackend::new(80, 24)).unwrap();
    narrow.draw(|f| draw(f, &mut app)).unwrap();
    assert_eq!(app.regions.tree_outer.x, app.regions.detail_outer.x);
    assert!(app.regions.detail_outer.y > app.regions.tree_outer.y);
    assert_eq!(app.regions.tree_outer.width, 80);

    let narrow_screen = buffer_to_string(narrow.backend().buffer());
    assert!(narrow_screen.contains("skills"));
    assert!(narrow_screen.contains("[OUT OF SYNC]"));
    assert!(narrow_screen.contains("alpha-tools"));
    assert!(narrow_screen.contains("◆ ast-search"));

    // 2. Wide 140x40 uses horizontal side-by-side split with scrollbar on tall SKILL.md.
    let mut wide = Terminal::new(TestBackend::new(140, 40)).unwrap();
    wide.draw(|f| draw(f, &mut app)).unwrap();
    assert_eq!(app.regions.tree_outer.y, app.regions.detail_outer.y);
    assert!(app.regions.detail_outer.x > app.regions.tree_outer.x);
    assert!(app.regions.tree_outer.width <= 52);
    assert!(app.regions.detail_outer.width >= 88);
    assert!(app.max_preview_scroll > 0);

    let wide_screen = buffer_to_string(wide.backend().buffer());
    assert!(wide_screen.contains("a1b2c3d"));
    assert!(wide_screen.contains("[UPD↑]"));
    assert!(wide_screen.contains("[modified]"));
    assert!(wide_screen.contains("[#rust]"));
    assert!(wide_screen.contains("[#ast]"));
    assert!(wide_screen.contains("AST Search Guide"));
}

#[test]
fn empty_state_help_modal_and_80x24_confirm_modal_never_clip() {
    let dir = TempDir::new().unwrap();
    let mut app = TuiApp::load(
        dir.path(),
        TuiOptions {
            offline: true,
            no_color: false,
        },
    );
    app.report.ok = false;
    app.report.link_error = Some("Skill link collision for \"dup\"".to_string());
    app.report.stale_links = vec!["old-link".to_string()];

    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let screen = buffer_to_string(terminal.backend().buffer());
    assert!(screen.contains("No skill repositories configured."));
    assert!(screen.contains("OUT OF SYNC"));
    assert!(screen.contains("2 issue(s)"));
    assert!(screen.contains("Skill link collision"));
    assert!(screen.contains("old-link"));

    // Help modal fits 80x24 and shows closing hint.
    handle_key(&mut app, key(KeyCode::Char('?')));
    assert!(matches!(app.modal, ModalState::Help { .. }));
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let help_screen = buffer_to_string(terminal.backend().buffer());
    assert!(help_screen.contains("skills TUI Keybindings"));
    assert!(help_screen.contains("Press Esc, ?, Enter, or q to close"));

    handle_key(&mut app, key(KeyCode::Esc));
    assert_eq!(app.modal, ModalState::None);
    assert!(!app.should_quit);

    // ConfirmRemove modal fits 80x24 and ignores Enter/Space (y-only safety).
    app.modal = ModalState::ConfirmRemove {
        repo: "demo".to_string(),
        skill: None,
    };
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let confirm_screen = buffer_to_string(terminal.backend().buffer());
    assert!(confirm_screen.contains("[y] Confirm"));
    assert!(confirm_screen.contains("[n / Esc] Cancel"));

    handle_key(&mut app, key(KeyCode::Enter));
    handle_key(&mut app, key(KeyCode::Char(' ')));
    assert!(matches!(app.modal, ModalState::ConfirmRemove { .. }));

    handle_key(&mut app, key(KeyCode::Char('n')));
    assert_eq!(app.modal, ModalState::None);

    handle_key(&mut app, key(KeyCode::Char('q')));
    assert!(app.should_quit);
}

#[test]
fn tab_focus_switching_and_fullscreen_reader_scroll_independently() {
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();

    // Tree focused initially: `j` moves selection from repo row 0 to skill row 1.
    assert_eq!(app.focus, PaneFocus::Tree);
    assert_eq!(app.list_state.selected(), Some(0));
    handle_key(&mut app, key(KeyCode::Char('j')));
    assert_eq!(app.list_state.selected(), Some(1));
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    assert_eq!(app.preview_scroll, 0);
    assert!(app.max_preview_scroll > 5);

    // `Tab` switches focus to Preview pane: `j`/`k` now scroll preview without moving tree selection.
    handle_key(&mut app, key(KeyCode::Tab));
    assert_eq!(app.focus, PaneFocus::Preview);
    handle_key(&mut app, key(KeyCode::Char('j')));
    handle_key(&mut app, key(KeyCode::Char('j')));
    assert_eq!(app.list_state.selected(), Some(1));
    assert_eq!(app.preview_scroll, 2);

    handle_key(&mut app, key(KeyCode::Char('k')));
    assert_eq!(app.preview_scroll, 1);

    // `o` opens FullscreenReader overlay and syncs scroll position back on close.
    handle_key(&mut app, key(KeyCode::Char('o')));
    assert!(matches!(app.modal, ModalState::FullscreenReader { .. }));
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let reader_screen = buffer_to_string(terminal.backend().buffer());
    assert!(reader_screen.contains("SKILL.md — alpha-tools/ast-search"));

    handle_key(&mut app, key(KeyCode::Char('j')));
    handle_key(&mut app, key(KeyCode::Char('j')));
    handle_key(&mut app, key(KeyCode::Char('o')));
    assert_eq!(app.modal, ModalState::None);
    assert_eq!(app.preview_scroll, 3);

    // `Tab` switches back to Tree pane.
    handle_key(&mut app, key(KeyCode::Tab));
    assert_eq!(app.focus, PaneFocus::Tree);
}

#[test]
fn live_search_highlights_matches_and_quick_filters_cycle() {
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();

    // Initially 2 repos + 3 skills = 5 entries.
    assert_eq!(app.entries.len(), 5);

    // `/` enters live search; typing "deploy" narrows tree to beta-pack + deploy-helper.
    handle_key(&mut app, key(KeyCode::Char('/')));
    assert!(app.search_active);
    type_str(&mut app, "deploy");
    assert_eq!(app.entries.len(), 2);
    match &app.entries[1] {
        TreeEntry::Skill { name_matches, .. } => {
            assert_eq!(name_matches, &vec![0, 1, 2, 3, 4, 5]);
        }
        TreeEntry::Repo { .. } | TreeEntry::File { .. } => panic!("expected skill entry"),
    }

    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let buf = terminal.backend().buffer();
    // Verify at least one cell in the tree region carries the search_match UNDERLINED+BOLD modifier.
    let expected_match_fg = app.theme.search_match().fg;
    let has_highlighted_cell = (app.regions.tree_list_inner.y
        ..app.regions.tree_list_inner.y + app.regions.tree_list_inner.height)
        .any(|y| {
            (app.regions.tree_list_inner.x
                ..app.regions.tree_list_inner.x + app.regions.tree_list_inner.width)
                .any(|x| {
                    let cell = &buf[(x, y)];
                    Some(cell.fg) == expected_match_fg
                        && cell.modifier.contains(Modifier::UNDERLINED)
                })
        });
    assert!(has_highlighted_cell);

    // Commit search with Enter, then Esc clears the committed search instead of quitting.
    handle_key(&mut app, key(KeyCode::Enter));
    assert!(!app.search_active);
    assert_eq!(app.entries.len(), 2);

    handle_key(&mut app, key(KeyCode::Esc));
    assert!(!app.should_quit);
    assert!(app.search_input.is_empty());
    assert_eq!(app.entries.len(), 5);

    // `f` cycles All -> Issues (only alpha-tools/hk-lint has Modified health) -> Updates (alpha-tools) -> All.
    handle_key(&mut app, key(KeyCode::Char('f')));
    assert_eq!(app.quick_filter, QuickFilter::Issues);
    assert_eq!(app.visible_repo_count, 1);
    assert_eq!(app.entries.len(), 2); // alpha-tools + hk-lint

    handle_key(&mut app, key(KeyCode::Char('f')));
    assert_eq!(app.quick_filter, QuickFilter::Updates);
    assert_eq!(app.visible_repo_count, 1);
    assert_eq!(app.entries.len(), 3); // alpha-tools + its 2 skills

    handle_key(&mut app, key(KeyCode::Char('f')));
    assert_eq!(app.quick_filter, QuickFilter::All);
    assert_eq!(app.entries.len(), 5);
}

#[test]
fn repo_collapse_expand_keyboard_and_mouse_interactions_work() {
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
    terminal.draw(|f| draw(f, &mut app)).unwrap();

    // Selected row 0 is `alpha-tools` (expanded: 5 entries total).
    assert_eq!(app.entries.len(), 5);

    // Space collapses `alpha-tools` -> 3 entries (alpha-tools, beta-pack, deploy-helper).
    handle_key(&mut app, key(KeyCode::Char(' ')));
    assert!(app.collapsed_repos.contains("alpha-tools"));
    assert_eq!(app.entries.len(), 3);

    // `l` expands `alpha-tools` again -> 5 entries; second `l` descends to first child skill.
    handle_key(&mut app, key(KeyCode::Char('l')));
    assert!(!app.collapsed_repos.contains("alpha-tools"));
    assert_eq!(app.entries.len(), 5);
    handle_key(&mut app, key(KeyCode::Char('l')));
    assert_eq!(app.list_state.selected(), Some(1));

    // `h` from a child skill jumps back up to parent repo; second `h` collapses it.
    handle_key(&mut app, key(KeyCode::Char('h')));
    assert_eq!(app.list_state.selected(), Some(0));
    handle_key(&mut app, key(KeyCode::Char('h')));
    assert!(app.collapsed_repos.contains("alpha-tools"));
    assert_eq!(app.entries.len(), 3);

    // Mouse left-click on `alpha-tools` row toggles it open, and mouse wheel on preview scrolls it.
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let list_rect = app.regions.tree_list_inner;
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: list_rect.x + 2,
            row: list_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert!(!app.collapsed_repos.contains("alpha-tools"));
    assert_eq!(app.entries.len(), 5);

    // Click row 1 (`ast-search`) and scroll wheel down over preview pane.
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: list_rect.x + 6,
            row: list_rect.y + 1,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.list_state.selected(), Some(1));
    terminal.draw(|f| draw(f, &mut app)).unwrap();

    let preview_rect = app.regions.preview_outer;
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: preview_rect.x + 4,
            row: preview_rect.y + 2,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.preview_scroll, 3);
}

#[test]
fn markdown_frontmatter_parsing_and_no_color_palette_respect_constraints() {
    let raw = "---\nname: demo-skill\ndescription: Clean markdown preview\ntags: [cli, tui]\n---\n\n# Heading One\n\n- Bullet with `inline_code` and **bold** and snake_case_ident\n\n```sh\nmise run ci\n```\n";
    let parsed = parse_skill_doc(raw);
    let fm = parsed.frontmatter.as_ref().expect("frontmatter parsed");
    assert_eq!(fm.name.as_deref(), Some("demo-skill"));
    assert_eq!(fm.description.as_deref(), Some("Clean markdown preview"));
    assert_eq!(fm.tags, vec!["cli".to_string(), "tui".to_string()]);
    assert!(!parsed.body.contains("tags:"));

    let lines = render_skill_doc(&parsed, Theme::new(false), 72);
    let joined: String = lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("◆ demo-skill"));
    assert!(joined.contains("[#cli] [#tui]"));
    assert!(joined.contains("▌ Heading One"));
    assert!(joined.contains("• Bullet with inline_code and bold and snake_case_ident"));
    assert!(joined.contains("╭─ sh"));
    assert!(joined.contains("│ mise run ci"));

    // Verify NO_COLOR mode emits zero foreground/background colors across the entire rendered frame.
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    app.theme = Theme::new(true);
    handle_key(&mut app, key(KeyCode::Char('j')));

    let mut terminal = Terminal::new(TestBackend::new(100, 28)).unwrap();
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let buf = terminal.backend().buffer();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            assert_eq!(
                cell.fg,
                Color::Reset,
                "unexpected fg color at ({x}, {y}): {:?}",
                cell
            );
            assert_eq!(
                cell.bg,
                Color::Reset,
                "unexpected bg color at ({x}, {y}): {:?}",
                cell
            );
        }
    }
}

#[test]
fn add_modal_validates_inline_cancels_and_runs_worker_add_and_remove() {
    let workspace = TempDir::new().unwrap();
    let local_source = TempDir::new().unwrap();
    let skill_dir = local_source.path().join("hello-skill");
    xx::file::mkdirp(&skill_dir).unwrap();
    xx::file::write(
        skill_dir.join("SKILL.md"),
        "---\nname: hello-skill\ndescription: Local test skill\n---\n# Hello\nFrom local skill.\n",
    )
    .unwrap();

    let mut app = TuiApp::load(
        workspace.path(),
        TuiOptions {
            offline: true,
            no_color: false,
        },
    );
    let mut terminal = Terminal::new(TestBackend::new(100, 28)).unwrap();

    // 1. Open Add modal (`a`), test validation error on empty submit, then cancel with Esc.
    handle_key(&mut app, key(KeyCode::Char('a')));
    assert!(matches!(app.modal, ModalState::AddRepo(_)));
    handle_key(&mut app, key(KeyCode::Enter));
    match &app.modal {
        ModalState::AddRepo(form) => {
            assert!(
                form.inline_error
                    .as_deref()
                    .is_some_and(|e| e.contains("Source is required"))
            );
        }
        _ => panic!("expected AddRepo modal to remain open on validation error"),
    }

    // Invalid `--ref` starting with '-' triggers inline validation error too.
    type_str(&mut app, &local_source.path().display().to_string());
    handle_key(&mut app, key(KeyCode::Tab));
    type_str(&mut app, "-bad-ref");
    handle_key(&mut app, key(KeyCode::Enter));
    match &app.modal {
        ModalState::AddRepo(form) => {
            assert_eq!(form.active_field, AddField::GitRef);
            assert!(
                form.inline_error
                    .as_deref()
                    .is_some_and(|e| e.contains("Invalid git ref"))
            );
        }
        _ => panic!("expected AddRepo modal"),
    }

    handle_key(&mut app, key(KeyCode::Esc));
    assert_eq!(app.modal, ModalState::None);

    // 2. Open Add modal again, fill local source + custom alias name, and submit to background worker!
    handle_key(&mut app, key(KeyCode::Char('a')));
    type_str(&mut app, &local_source.path().display().to_string());
    handle_key(&mut app, key(KeyCode::Tab)); // GitRef (skip)
    handle_key(&mut app, key(KeyCode::Tab)); // Name
    type_str(&mut app, "local-pack");
    handle_key(&mut app, key(KeyCode::Enter));

    assert!(app.is_busy());
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    assert!(app.wait_for_worker_idle(Duration::from_secs(5)));

    assert_eq!(app.modal, ModalState::None);
    assert_eq!(app.report.repos.len(), 1);
    assert_eq!(app.report.repos[0].repo, "local-pack");
    assert_eq!(app.report.repos[0].skills.len(), 1);
    assert!(app.status_message.contains("Added local-pack"));

    // 3. Remove via `d` -> `Enter` (ignored!) -> `y` (executes on background worker).
    handle_key(&mut app, key(KeyCode::Char('d')));
    assert!(matches!(app.modal, ModalState::ConfirmRemove { .. }));
    handle_key(&mut app, key(KeyCode::Enter));
    assert!(matches!(app.modal, ModalState::ConfirmRemove { .. }));
    handle_key(&mut app, key(KeyCode::Char('y')));
    assert!(app.is_busy());
    assert!(app.wait_for_worker_idle(Duration::from_secs(5)));
    assert!(app.report.repos.is_empty());
    assert!(app.status_message.contains("Removed repository local-pack"));
}

#[test]
fn worker_progress_spinner_and_expandable_miette_error_drawer_work() {
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();

    // Simulate background progress event and spinner tick.
    app.apply_worker_event(WorkerEvent::Progress {
        message: "Updating all configured repositories...".to_string(),
    });
    assert!(app.is_busy());
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let busy_screen = buffer_to_string(terminal.backend().buffer());
    assert!(busy_screen.contains("⠋ Updating all configured repositories..."));

    app.tick_spinner();
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let tick_screen = buffer_to_string(terminal.backend().buffer());
    assert!(tick_screen.contains("⠙ Updating all configured repositories..."));

    // Simulate a rich miette diagnostic failure (LocalDrift) returning from the worker.
    let drift_err = SkillsError::LocalDrift {
        repo: "alpha-tools".to_string(),
        skills: "hk-lint".to_string(),
    };
    let record = ErrorRecord::from_skills_error("Update failed", &drift_err);
    app.apply_worker_event(WorkerEvent::Finished(Box::new(
        WorkerOutcome::ActionFailed {
            modal_target: ModalFailureTarget::None,
            error: record,
            snapshot: None,
        },
    )));
    assert!(!app.is_busy());
    assert!(app.status_is_error);

    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let err_footer_screen = buffer_to_string(terminal.backend().buffer());
    assert!(err_footer_screen.contains("[e: error details]"));

    // Press `e` to open expandable error drawer and verify diagnostic code + help text are visible.
    handle_key(&mut app, key(KeyCode::Char('e')));
    assert!(app.error_drawer_open);
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let drawer_screen = buffer_to_string(terminal.backend().buffer());
    assert!(drawer_screen.contains("skills::update::local_drift"));
    assert!(drawer_screen.contains("Refusing to overwrite locally modified skill(s)"));
    assert!(drawer_screen.contains("--force"));

    // Press `x` to dismiss error and close drawer.
    handle_key(&mut app, key(KeyCode::Char('x')));
    assert!(!app.error_drawer_open);
    assert!(app.last_error.is_none());
    assert!(!app.status_is_error);
}

#[test]
fn worker_install_link_update_selected_and_update_all_workflows_succeed() {
    let workspace = TempDir::new().unwrap();
    let local_source = TempDir::new().unwrap();
    let skill_dir = local_source.path().join("ops-skill");
    xx::file::mkdirp(&skill_dir).unwrap();
    xx::file::write(
        skill_dir.join("SKILL.md"),
        "---\nname: ops-skill\ndescription: Workflow test\n---\n# Ops\nBody.\n",
    )
    .unwrap();

    let mut app = TuiApp::load(
        workspace.path(),
        TuiOptions {
            offline: true,
            no_color: false,
        },
    );

    // Add local repository via Add modal (`a`).
    handle_key(&mut app, key(KeyCode::Char('a')));
    type_str(&mut app, &local_source.path().display().to_string());
    handle_key(&mut app, key(KeyCode::Enter));
    assert!(app.wait_for_worker_idle(Duration::from_secs(5)));
    assert_eq!(app.report.repos.len(), 1);

    // Sync symlinks (`L`).
    handle_key(&mut app, key(KeyCode::Char('L')));
    assert!(app.is_busy());
    assert!(app.wait_for_worker_idle(Duration::from_secs(5)));
    assert!(app.status_message.contains("Links synced"));

    // Install (`i`).
    handle_key(&mut app, key(KeyCode::Char('i')));
    assert!(app.is_busy());
    assert!(app.wait_for_worker_idle(Duration::from_secs(5)));
    assert!(app.status_message.contains("Installed 1 repo(s)"));

    // Update selected (`u`).
    handle_key(&mut app, key(KeyCode::Char('u')));
    assert!(app.is_busy());
    assert!(app.wait_for_worker_idle(Duration::from_secs(5)));
    assert!(!app.status_is_error);

    // Update all (`A`).
    handle_key(&mut app, key(KeyCode::Char('A')));
    assert!(app.is_busy());
    assert!(app.wait_for_worker_idle(Duration::from_secs(5)));
    assert!(app.status_message.contains("repo(s)"));

    // Refresh (`r`).
    handle_key(&mut app, key(KeyCode::Char('r')));
    assert!(app.is_busy());
    assert!(app.wait_for_worker_idle(Duration::from_secs(5)));
    assert!(app.status_message.contains("Refreshed (offline)"));
}

#[test]
fn input_cursor_aligns_with_rendered_cells_in_search_and_add_modal() {
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);

    for (cols, rows) in [(80, 24), (120, 32)] {
        let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();

        // 1. Search bar (`/`) cursor alignment: empty, ASCII, Left-arrow mid-text, and wide CJK.
        app.search_input.clear();
        app.search_active = false;
        app.modal = ModalState::None;

        handle_key(&mut app, key(KeyCode::Char('/')));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let pos0 = terminal.get_cursor_position().unwrap();
        let buf0 = terminal.backend().buffer();
        let row_prefix: String = (pos0.x - 3..pos0.x)
            .map(|x| buf0[(x, pos0.y)].symbol())
            .collect();
        assert_eq!(row_prefix, " / ");

        type_str(&mut app, "ast");
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let pos1 = terminal.get_cursor_position().unwrap();
        let buf1 = terminal.backend().buffer();
        assert_eq!(pos1.y, pos0.y);
        assert_eq!(pos1.x, pos0.x + 3);
        assert_eq!(buf1[(pos1.x - 1, pos1.y)].symbol(), "t");
        assert_eq!(buf1[(pos1.x, pos1.y)].symbol(), " ");

        handle_key(&mut app, key(KeyCode::Left));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let pos_mid = terminal.get_cursor_position().unwrap();
        let buf_mid = terminal.backend().buffer();
        assert_eq!(pos_mid.y, pos0.y);
        assert_eq!(buf_mid[(pos_mid.x, pos_mid.y)].symbol(), "t");
        assert_eq!(buf_mid[(pos_mid.x - 1, pos_mid.y)].symbol(), "s");

        handle_key(&mut app, key(KeyCode::Esc));

        // 2. Add Repository modal (`a`) cursor alignment across all 6 fields, edits, and scrolling.
        handle_key(&mut app, key(KeyCode::Char('a')));
        for expected_label in [
            "Source *", "Git ref ", "Alias   ", "Skills  ", "Exclude ", "Rename  ",
        ] {
            terminal.draw(|f| draw(f, &mut app)).unwrap();
            let cpos = terminal.get_cursor_position().unwrap();
            let cbuf = terminal.backend().buffer();
            let line_str: String = (0..cbuf.area.width)
                .map(|x| cbuf[(x, cpos.y)].symbol())
                .collect();
            assert!(
                line_str.contains(expected_label),
                "cursor row y={} did not contain field label {:?}: {:?}",
                cpos.y,
                expected_label,
                line_str
            );
            assert_eq!(cbuf[(cpos.x - 2, cpos.y)].symbol(), ":");
            assert_eq!(cbuf[(cpos.x - 1, cpos.y)].symbol(), " ");
            handle_key(&mut app, key(KeyCode::Tab));
        }

        // Advance past the `Scope` toggle row back to `Source *`.
        handle_key(&mut app, key(KeyCode::Tab));

        // Back on `Source *`: test typed ASCII, wide Unicode ("日本語"), mid-cursor, and overflow scroll.
        type_str(&mut app, "jdx/mise");
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let pos_src = terminal.get_cursor_position().unwrap();
        let buf_src = terminal.backend().buffer();
        assert_eq!(buf_src[(pos_src.x - 1, pos_src.y)].symbol(), "e");
        assert_eq!(buf_src[(pos_src.x, pos_src.y)].symbol(), " ");

        handle_key(&mut app, key(KeyCode::Left));
        handle_key(&mut app, key(KeyCode::Left));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let pos_src_mid = terminal.get_cursor_position().unwrap();
        let buf_src_mid = terminal.backend().buffer();
        assert_eq!(pos_src_mid.y, pos_src.y);
        assert_eq!(buf_src_mid[(pos_src_mid.x, pos_src_mid.y)].symbol(), "s");

        handle_key(&mut app, key(KeyCode::End));
        type_str(&mut app, "/日本語");
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let pos_cjk = terminal.get_cursor_position().unwrap();
        let buf_cjk = terminal.backend().buffer();
        assert_eq!(pos_cjk.y, pos_src.y);
        // `/` (1 col) + 3 double-width CJK chars (6 cols) = +7 cols after `"jdx/mise"`.
        assert_eq!(pos_cjk.x, pos_src.x + 7);
        assert_eq!(buf_cjk[(pos_cjk.x - 2, pos_cjk.y)].symbol(), "語");
        assert_eq!(buf_cjk[(pos_cjk.x, pos_cjk.y)].symbol(), " ");

        // Long input horizontal scrolling keeps cursor strictly after last visible char inside modal.
        type_str(
            &mut app,
            "/very/long/repository/subpath/that/scrolls/horizontally/cleanly/endZ",
        );
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let pos_long = terminal.get_cursor_position().unwrap();
        let buf_long = terminal.backend().buffer();
        assert_eq!(pos_long.y, pos_src.y);
        assert_eq!(buf_long[(pos_long.x - 1, pos_long.y)].symbol(), "Z");
        assert_eq!(buf_long[(pos_long.x, pos_long.y)].symbol(), " ");

        handle_key(&mut app, key(KeyCode::Esc));
    }
}

fn assert_zero_colors(buf: &Buffer, context: &str) {
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            assert_eq!(
                cell.fg,
                Color::Reset,
                "unexpected fg color in {context} at ({x}, {y}): {cell:?}"
            );
            assert_eq!(
                cell.bg,
                Color::Reset,
                "unexpected bg color in {context} at ({x}, {y}): {cell:?}"
            );
        }
    }
}

#[test]
fn border_integrated_scrollbars_left_accent_and_horizontal_padding_polish() {
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    handle_key(&mut app, key(KeyCode::Char('j'))); // select ast-search

    let mut terminal = Terminal::new(TestBackend::new(140, 40)).unwrap();
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let buf = terminal.backend().buffer();
    let screen = buffer_to_string(buf);

    // 1. Tree selection uses clean left accent bar `▎ ` without `▸ ▾` or `▸ ▸` clash.
    assert!(screen.contains("▎  ├─ ▸ ● ast-search"));
    assert!(!screen.contains("▸ ▾"));
    assert!(!screen.contains("▸ ▸"));

    // 2. Scrollbar uses border-integrated thin symbols (`│` track, `┃` thumb), never chunky `█` or `║`.
    assert!(!screen.contains('█'));
    assert!(!screen.contains('║'));
    let preview_right_x = app.regions.preview_outer.x + app.regions.preview_outer.width - 1;
    let has_thin_thumb = (app.regions.preview_outer.y + 1
        ..app.regions.preview_outer.y + app.regions.preview_outer.height - 1)
        .any(|y| buf[(preview_right_x, y)].symbol() == "┃");
    assert!(
        has_thin_thumb,
        "expected thin scrollbar thumb ┃ on preview right border"
    );

    // 3. Padding::horizontal(1) keeps inner text separated by a blank column from vertical box borders.
    let preview_left_x = app.regions.preview_outer.x;
    for y in app.regions.preview_outer.y + 1
        ..app.regions.preview_outer.y + app.regions.preview_outer.height - 1
    {
        assert_eq!(buf[(preview_left_x, y)].symbol(), "│");
        assert_eq!(
            buf[(preview_left_x + 1, y)].symbol(),
            " ",
            "expected 1-col left horizontal padding inside SKILL.md preview at row {y}"
        );
        assert_eq!(
            buf[(preview_right_x - 1, y)].symbol(),
            " ",
            "expected 1-col right horizontal padding inside SKILL.md preview at row {y}"
        );
    }
}

#[test]
fn markdown_prewrap_hanging_indents_aligned_tables_and_exact_bottom_scroll() {
    let raw = r#"---
name: layout-spec
description: Word-wrapped frontmatter description that stays neatly aligned behind its quote bar across multiple wrapped rows.
---

# Typography Check

- Bullet item with enough words to wrap cleanly across multiple narrow lines with exact two-space hanging indentation.
12. Ordered item with enough words to wrap cleanly across multiple narrow lines with four-space hanging indentation.
- [x] Completed task item that wraps cleanly with hanging indentation under the task label.

> Blockquote paragraph with enough words to wrap across multiple narrow lines while preserving the continuation bar.

| Command | Mode | Description |
| :--- | :---: | ---: |
| `skills init` | write | Initialize `skills-cli.toml` and optional `mise.toml` |
| `skills check` | read | Verify hashes and upstream commits |

FINAL_SENTINEL_LINE_OMEGA
"#;

    let doc = parse_skill_doc(raw);
    let pane_w = 46usize;
    let lines = render_skill_doc(&doc, Theme::new(false), pane_w);

    let plain_lines: Vec<String> = lines
        .iter()
        .map(|l| {
            assert!(
                l.width() <= pane_w,
                "pre-wrapped line exceeded pane_width {pane_w} (width={}): {:?}",
                l.width(),
                l
            );
            l.spans.iter().map(|s| s.content.as_ref()).collect()
        })
        .collect();

    // 1. Verify bullet hanging indent (`• ` followed by `  ` continuation).
    let bullet_idx = plain_lines
        .iter()
        .position(|l| l.starts_with("• Bullet item"))
        .expect("bullet start");
    assert!(
        plain_lines[bullet_idx + 1].starts_with("  ")
            && !plain_lines[bullet_idx + 1].starts_with("   "),
        "expected 2-space hanging indent under `• `, got: {:?}",
        plain_lines[bullet_idx + 1]
    );

    // 2. Verify ordered list hanging indent (`12. ` followed by `    ` continuation).
    let ordered_idx = plain_lines
        .iter()
        .position(|l| l.starts_with("12. Ordered item"))
        .expect("ordered start");
    assert!(
        plain_lines[ordered_idx + 1].starts_with("    "),
        "expected 4-space hanging indent under `12. `, got: {:?}",
        plain_lines[ordered_idx + 1]
    );

    // 3. Verify blockquote continuation (`▎ ` on wrapped rows).
    let quote_idx = plain_lines
        .iter()
        .position(|l| l.starts_with("▎ Blockquote paragraph"))
        .expect("blockquote start");
    assert!(
        plain_lines[quote_idx + 1].starts_with("▎ "),
        "expected `▎ ` continuation on wrapped blockquote line, got: {:?}",
        plain_lines[quote_idx + 1]
    );

    // 4. Verify aligned table column dividers (`│` and `┼` line up across every row of the table).
    let table_rows: Vec<&String> = plain_lines
        .iter()
        .filter(|l| (l.starts_with("│ ") && l.ends_with(" │")) || l.starts_with("├─"))
        .collect();
    assert!(
        table_rows.len() >= 4,
        "expected header, separator, and data rows"
    );

    let divider_positions = |row: &str| -> Vec<usize> {
        row.chars()
            .enumerate()
            .filter_map(|(idx, ch)| matches!(ch, '│' | '├' | '┼' | '┤').then_some(idx))
            .collect()
    };
    let expected_dividers = divider_positions(table_rows[0]);
    assert_eq!(
        expected_dividers.len(),
        4,
        "3-column table has 4 vertical boundaries"
    );
    for trow in &table_rows[1..] {
        assert_eq!(
            divider_positions(trow),
            expected_dividers,
            "table column dividers misaligned on row: {trow}"
        );
    }

    // Verify table header row is bolded.
    let header_line_idx = plain_lines
        .iter()
        .position(|l| l.starts_with("│ ") && l.contains("Command"))
        .expect("table header line");
    let cmd_span = lines[header_line_idx]
        .spans
        .iter()
        .find(|s| s.content.contains("Command"))
        .expect("Command span");
    assert!(cmd_span.style.add_modifier.contains(Modifier::BOLD));

    // 5. Exact bottom-of-document scroll positioning in TestBackend (`G` lands sentinel on exact last row).
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    let skill_md = dir.path().join(".agent/alpha-tools/ast-search/SKILL.md");
    let mut long_md = raw.trim_end().to_string();
    long_md.truncate(long_md.rfind("FINAL_SENTINEL_LINE_OMEGA").unwrap());
    for n in 1..=18 {
        long_md.push_str(&format!(
            "\nParagraph {n} with word-wrapped prose describing declarative skill management and reproducible lockfile verification across workspaces.\n"
        ));
    }
    long_md.push_str("\nFINAL_SENTINEL_LINE_OMEGA\n");
    xx::file::write(&skill_md, &long_md).unwrap();
    app.cached_skill_dir = None;
    handle_key(&mut app, key(KeyCode::Char('j'))); // select ast-search

    for (w, h) in [(80, 24), (120, 30)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        app.preview_scroll = 0;
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(app.max_preview_scroll > 5);

        // Focus Preview and jump to bottom (`G`).
        app.focus = PaneFocus::Preview;
        handle_key(&mut app, key(KeyCode::Char('G')));
        assert_eq!(app.preview_scroll, app.max_preview_scroll);
        terminal.draw(|f| draw(f, &mut app)).unwrap();

        let buf = terminal.backend().buffer();
        let preview = app.regions.preview_outer;
        let last_inner_y = preview.y + preview.height - 2;
        let bottom_row: String = (preview.x + 1..preview.x + preview.width - 1)
            .map(|x| buf[(x, last_inner_y)].symbol())
            .collect();
        assert!(
            bottom_row.contains("FINAL_SENTINEL_LINE_OMEGA"),
            "expected FINAL_SENTINEL_LINE_OMEGA on exact bottom preview row at {w}x{h}, got: {bottom_row:?}"
        );
        // Thumb `┃` reaches the bottom track cell when scrolled to max_preview_scroll.
        assert_eq!(
            buf[(preview.x + preview.width - 1, last_inner_y)].symbol(),
            "┃"
        );
    }
}

#[test]
fn in_preview_and_fullscreen_reader_document_search_highlights_and_jumps() {
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    let skill_md = dir.path().join(".agent/alpha-tools/ast-search/SKILL.md");
    let mut doc = String::from(
        "---\nname: ast-search\ndescription: Search test\n---\n# Guide\nFirst needle_token here.\n",
    );
    for idx in 1..=25 {
        doc.push_str(&format!("\nFiller line {idx} for scrolling.\n"));
    }
    doc.push_str("\nMiddle needle_token occurrence.\n");
    for idx in 26..=50 {
        doc.push_str(&format!("\nFiller line {idx} for scrolling.\n"));
    }
    doc.push_str("\nFinal needle_token at bottom.\n");
    xx::file::write(&skill_md, doc).unwrap();
    app.cached_skill_dir = None;

    // Select skill and switch focus to Preview pane.
    handle_key(&mut app, key(KeyCode::Char('j')));
    handle_key(&mut app, key(KeyCode::Tab));
    assert_eq!(app.focus, PaneFocus::Preview);

    let mut terminal = Terminal::new(TestBackend::new(120, 28)).unwrap();
    terminal.draw(|f| draw(f, &mut app)).unwrap();

    // Pressing `/` in Preview pane searches inside preview instead of resetting focus to Tree!
    handle_key(&mut app, key(KeyCode::Char('/')));
    assert_eq!(app.focus, PaneFocus::Preview);
    assert!(!app.search_active);
    assert!(app.preview_search_active);

    type_str(&mut app, "needle_token");
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    assert_eq!(app.preview_match_lines.len(), 3);
    let screen1 = buffer_to_string(terminal.backend().buffer());
    assert!(screen1.contains("[match 1/3]"));

    // Cursor aligns right after `/ needle_token` inside preview search bar.
    let cpos = terminal.get_cursor_position().unwrap();
    assert_eq!(
        terminal.backend().buffer()[(cpos.x - 1, cpos.y)].symbol(),
        "n"
    );

    // Commit search (`Enter`), jump next with `n`, jump previous with `N`.
    handle_key(&mut app, key(KeyCode::Enter));
    assert!(!app.preview_search_active);

    handle_key(&mut app, key(KeyCode::Char('n')));
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    assert_eq!(app.preview_match_idx, 1);
    assert!(app.preview_scroll > 0);
    assert!(buffer_to_string(terminal.backend().buffer()).contains("[match 2/3]"));

    handle_key(&mut app, key(KeyCode::Char('n')));
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    assert_eq!(app.preview_match_idx, 2);
    assert!(buffer_to_string(terminal.backend().buffer()).contains("[match 3/3]"));

    handle_key(&mut app, key(KeyCode::Char('N')));
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    assert_eq!(app.preview_match_idx, 1);
    assert!(buffer_to_string(terminal.backend().buffer()).contains("[match 2/3]"));

    // `Esc` clears in-document search without quitting.
    handle_key(&mut app, key(KeyCode::Esc));
    assert!(!app.should_quit);
    assert!(app.preview_search_input.is_empty());
    assert!(app.preview_match_lines.is_empty());

    // Open FullscreenReader (`o`) and verify `/`, `n`/`N`, and two-stage `Esc` work there too.
    handle_key(&mut app, key(KeyCode::Char('o')));
    assert!(matches!(app.modal, ModalState::FullscreenReader { .. }));
    handle_key(&mut app, key(KeyCode::Char('/')));
    type_str(&mut app, "needle_token");
    handle_key(&mut app, key(KeyCode::Enter));
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    assert!(buffer_to_string(terminal.backend().buffer()).contains("[match 1/3]"));

    handle_key(&mut app, key(KeyCode::Char('n')));
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    assert!(buffer_to_string(terminal.backend().buffer()).contains("[match 2/3]"));

    // First Esc clears reader search; second Esc closes FullscreenReader.
    handle_key(&mut app, key(KeyCode::Esc));
    assert!(app.preview_search_input.is_empty());
    assert!(matches!(app.modal, ModalState::FullscreenReader { .. }));
    handle_key(&mut app, key(KeyCode::Esc));
    assert_eq!(app.modal, ModalState::None);
}

#[test]
fn skill_package_companion_file_browser_renders_md_numbered_code_and_skips_binary_oversized() {
    let dir = TempDir::new().unwrap();
    let skill_dir = dir.path().join(".agent/alpha-tools/ast-search");
    xx::file::mkdirp(skill_dir.join("references")).unwrap();
    xx::file::mkdirp(skill_dir.join("scripts")).unwrap();
    xx::file::mkdirp(skill_dir.join("assets")).unwrap();

    let mut app = sample_fixture(&dir);
    xx::file::write(
        skill_dir.join("references/patterns.md"),
        "---\nname: pattern-ref\n---\n# Pattern Reference\nCompanion markdown body.\n",
    )
    .unwrap();
    xx::file::write(
        skill_dir.join("scripts/verify.sh"),
        "#!/usr/bin/env bash\n# Run verification\nset -euo pipefail\nmise run ci\n",
    )
    .unwrap();
    std::fs::write(
        skill_dir.join("assets/icon.bin"),
        b"\x89PNG\x00\x01\x02binary",
    )
    .unwrap();
    std::fs::write(
        skill_dir.join("assets/zzz_huge.txt"),
        vec![b'a'; 300 * 1024],
    )
    .unwrap();

    app.cached_skill_dir = None;
    handle_key(&mut app, key(KeyCode::Char('j'))); // select ast-search
    assert_eq!(app.skill_files.len(), 5);
    assert_eq!(app.skill_files[0].rel_path, "SKILL.md");
    assert_eq!(app.skill_files[1].rel_path, "assets/icon.bin");
    assert_eq!(app.skill_files[2].rel_path, "assets/zzz_huge.txt");
    assert_eq!(app.skill_files[3].rel_path, "references/patterns.md");
    assert_eq!(app.skill_files[4].rel_path, "scripts/verify.sh");

    let mut terminal = Terminal::new(TestBackend::new(130, 34)).unwrap();
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let initial_screen = buffer_to_string(terminal.backend().buffer());
    assert!(initial_screen.contains("5 file(s)"));
    assert!(initial_screen.contains("SKILL.md [1/5"));

    // `]` -> assets/icon.bin (binary skipped safely)
    handle_key(&mut app, key(KeyCode::Char(']')));
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    assert!(
        buffer_to_string(terminal.backend().buffer()).contains("Binary file \"assets/icon.bin\"")
    );

    // `]` -> assets/zzz_huge.txt (oversized skipped safely)
    handle_key(&mut app, key(KeyCode::Char(']')));
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    assert!(
        buffer_to_string(terminal.backend().buffer())
            .contains("Skipping oversized file \"assets/zzz_huge.txt\"")
    );

    // `]` -> references/patterns.md (rendered with Markdown renderer)
    handle_key(&mut app, key(KeyCode::Char(']')));
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let ref_screen = buffer_to_string(terminal.backend().buffer());
    assert!(ref_screen.contains("◆ pattern-ref"));
    assert!(ref_screen.contains("▌ Pattern Reference"));

    // `]` -> scripts/verify.sh (rendered as line-numbered code block)
    handle_key(&mut app, key(KeyCode::Char(']')));
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let code_screen = buffer_to_string(terminal.backend().buffer());
    assert!(code_screen.contains("╭─ scripts/verify.sh (sh)"));
    assert!(code_screen.contains(" 1 │ #!/usr/bin/env bash"));
    assert!(code_screen.contains(" 4 │ mise run ci"));

    // `[` cycles backward to references/patterns.md, and `]` wraps back after scripts/verify.sh to SKILL.md.
    handle_key(&mut app, key(KeyCode::Char('[')));
    assert_eq!(
        app.active_skill_file().map(|f| f.rel_path.as_str()),
        Some("references/patterns.md")
    );
    handle_key(&mut app, key(KeyCode::Char(']')));
    handle_key(&mut app, key(KeyCode::Char(']')));
    assert_eq!(
        app.active_skill_file().map(|f| f.rel_path.as_str()),
        Some("SKILL.md")
    );
}

#[test]
fn init_extended_add_edit_repo_command_palette_activity_log_and_no_color_work() {
    let workspace = TempDir::new().unwrap();
    let local_source = TempDir::new().unwrap();
    for sname in ["alpha", "beta", "gamma"] {
        let sdir = local_source.path().join(sname);
        xx::file::mkdirp(&sdir).unwrap();
        xx::file::write(
            sdir.join("SKILL.md"),
            format!("---\nname: {sname}\ndescription: Skill {sname}\n---\n# {sname}\nBody.\n"),
        )
        .unwrap();
    }

    let mut app = TuiApp::load(
        workspace.path(),
        TuiOptions {
            offline: true,
            no_color: false,
        },
    );
    assert!(!app.has_manifest);

    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|f| draw(f, &mut app)).unwrap();

    // 1. Open Command Palette (`Ctrl-P`), filter for "Initialize project", and dispatch it!
    handle_key(
        &mut app,
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
    );
    assert!(matches!(app.modal, ModalState::CommandPalette(_)));
    type_str(&mut app, "Initialize project");
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    let pal_cpos = terminal.get_cursor_position().unwrap();
    assert_eq!(
        terminal.backend().buffer()[(pal_cpos.x - 1, pal_cpos.y)].symbol(),
        "t"
    );
    handle_key(&mut app, key(KeyCode::Enter));
    assert!(matches!(app.modal, ModalState::InitProject(_)));

    // Toggle mise.toml integration ON (`Space` on active MiseToggle field) and submit on worker!
    handle_key(&mut app, key(KeyCode::Char(' ')));
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    assert!(buffer_to_string(terminal.backend().buffer()).contains("[x] Enabled"));
    handle_key(&mut app, key(KeyCode::Enter));
    assert!(app.wait_for_worker_idle(Duration::from_secs(5)));
    assert_eq!(app.modal, ModalState::None);
    assert!(app.has_manifest);
    assert!(workspace.path().join("skills-cli.toml").exists());
    let mise_toml = xx::file::read_to_string(workspace.path().join("mise.toml")).unwrap();
    assert!(mise_toml.contains("# >>> skills >>>"));

    // 2. Extended AddRepo (`a`) with Exclude (`gamma`) and Rename (`alpha=alpha-pro`).
    handle_key(&mut app, key(KeyCode::Char('a')));
    type_str(&mut app, &local_source.path().display().to_string());
    handle_key(&mut app, key(KeyCode::Tab)); // GitRef
    handle_key(&mut app, key(KeyCode::Tab)); // Alias
    type_str(&mut app, "suite-pack");
    handle_key(&mut app, key(KeyCode::Tab)); // Skills
    handle_key(&mut app, key(KeyCode::Tab)); // Exclude
    type_str(&mut app, "gamma");
    handle_key(&mut app, key(KeyCode::Tab)); // Rename
    type_str(&mut app, "alpha=alpha-pro");
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    handle_key(&mut app, key(KeyCode::Enter));
    assert!(app.wait_for_worker_idle(Duration::from_secs(5)));

    assert_eq!(app.modal, ModalState::None);
    assert_eq!(app.report.repos.len(), 1);
    let installed_names: Vec<&str> = app.report.repos[0]
        .skills
        .iter()
        .map(|s| s.skill.as_str())
        .collect();
    assert_eq!(installed_names, vec!["alpha-pro", "beta"]);

    // 3. Edit Repository (`E`) prefills existing skills-cli.toml config and updates on worker!
    handle_key(&mut app, key(KeyCode::Char('E')));
    match &app.modal {
        ModalState::AddRepo(form) => {
            assert!(form.is_edit());
            assert_eq!(form.name.value, "suite-pack");
            assert_eq!(form.exclude.value, "gamma");
            assert_eq!(form.rename.value, "alpha=alpha-pro");
        }
        _ => panic!("expected Edit Repository modal"),
    }
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    assert!(buffer_to_string(terminal.backend().buffer()).contains("Edit Repository: suite-pack"));

    // Navigate to Exclude field (`Source` -> `GitRef` -> `Alias` -> `Skills` -> `Exclude`), change `gamma` -> `beta`.
    for _ in 0..4 {
        handle_key(&mut app, key(KeyCode::Tab));
    }
    handle_key(
        &mut app,
        KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
    );
    type_str(&mut app, "beta");
    handle_key(&mut app, key(KeyCode::Enter));
    assert!(app.wait_for_worker_idle(Duration::from_secs(5)));
    assert_eq!(app.modal, ModalState::None);

    let updated_names: Vec<&str> = app.report.repos[0]
        .skills
        .iter()
        .map(|s| s.skill.as_str())
        .collect();
    assert_eq!(updated_names, vec!["alpha-pro", "gamma"]);
    let manifest = read_manifest(workspace.path()).unwrap().unwrap();
    assert_eq!(
        manifest.repos["suite-pack"].exclude,
        Some(vec!["beta".to_string()])
    );

    // 4. Unified Diagnostics & Activity Log drawer (`e`) retains timestamped outcomes & miette errors.
    let drift_err = SkillsError::LocalDrift {
        repo: "suite-pack".to_string(),
        skills: "alpha-pro".to_string(),
    };
    app.record_error(ErrorRecord::from_skills_error("Update failed", &drift_err));
    assert!(app.activity_log.len() >= 4);

    let mut wide = Terminal::new(TestBackend::new(140, 40)).unwrap();
    handle_key(&mut app, key(KeyCode::Char('e')));
    assert!(app.error_drawer_open);
    assert_eq!(app.drawer_tab, DrawerTab::Diagnostics);
    wide.draw(|f| draw(f, &mut app)).unwrap();
    assert!(
        buffer_to_string(wide.backend().buffer()).contains("Activity Log ("),
        "expected tabbed Diagnostics & Activity Log header"
    );

    // Switch to Activity Log tab (`Tab`) and verify timestamped worker outcomes + miette code appear.
    handle_key(&mut app, key(KeyCode::Tab));
    assert_eq!(app.drawer_tab, DrawerTab::Activity);
    wide.draw(|f| draw(f, &mut app)).unwrap();
    let act_screen = buffer_to_string(wide.backend().buffer());
    assert!(act_screen.contains("Created skills-cli.toml"));
    assert!(act_screen.contains("Added suite-pack"));
    assert!(act_screen.contains("Updated suite-pack"));
    assert!(act_screen.contains("skills::update::local_drift"));

    // 5. Verify NO_COLOR across Activity Log drawer, Command Palette (`:`), and 80x24 + 140x40 views.
    app.theme = Theme::new(true);
    wide.draw(|f| draw(f, &mut app)).unwrap();
    assert_zero_colors(wide.backend().buffer(), "140x40 activity drawer NO_COLOR");
    handle_key(&mut app, key(KeyCode::Esc)); // close drawer

    handle_key(&mut app, key(KeyCode::Char(':')));
    assert!(matches!(app.modal, ModalState::CommandPalette(_)));
    terminal.draw(|f| draw(f, &mut app)).unwrap();
    assert_zero_colors(
        terminal.backend().buffer(),
        "80x24 command palette NO_COLOR",
    );
}

#[test]
fn repo_inspector_displays_upstream_url_local_fallback_store_path_and_clean_skill_rows() {
    let dir = TempDir::new().unwrap();
    let local_src = dir.path().join("vendor-rex");
    xx::file::mkdirp(&local_src).unwrap();

    let mut app = TuiApp::load(
        dir.path(),
        TuiOptions {
            offline: true,
            no_color: false,
        },
    );
    let snapshot = WorkspaceSnapshot {
        store_dir: ".agents/store".to_string(),
        link_dir: ".agents/skills".to_string(),
        has_manifest: true,
        manifest_repos: BTreeMap::new(),
        report: CheckReport {
            ok: true,
            repos: vec![
                RepoCheckStatus {
                    repo: "agent-skill".to_string(),
                    source: "ast-grep/agent-skill".to_string(),
                    git_ref: None,
                    locked_commit: Some("0613dc7f82bbfb3b557380b54726b92f73358460".to_string()),
                    remote_commit: None,
                    update_available: false,
                    unlocked: false,
                    remote_error: None,
                    skills: vec![
                        SkillStatusEntry {
                            repo: "agent-skill".to_string(),
                            skill: "ast-grep".to_string(),
                            link_name: "ast-grep".to_string(),
                            store_path: ".agents/store/agent-skill/ast-grep".to_string(),
                            link_path: ".agents/skills/ast-grep".to_string(),
                            health: SkillHealth::Ok,
                            expected_hash: Some("66228b33a8e8".to_string()),
                            actual_hash: Some("66228b33a8e8".to_string()),
                        },
                        SkillStatusEntry {
                            repo: "agent-skill".to_string(),
                            skill: "ast-grep-outline".to_string(),
                            link_name: "ast-grep-outline".to_string(),
                            store_path: ".agents/store/agent-skill/ast-grep-outline".to_string(),
                            link_path: ".agents/skills/ast-grep-outline".to_string(),
                            health: SkillHealth::Ok,
                            expected_hash: Some("240558dce665".to_string()),
                            actual_hash: Some("240558dce665".to_string()),
                        },
                    ],
                },
                RepoCheckStatus {
                    repo: "rex".to_string(),
                    source: "./vendor-rex".to_string(),
                    git_ref: None,
                    locked_commit: None,
                    remote_commit: None,
                    update_available: false,
                    unlocked: false,
                    remote_error: None,
                    skills: vec![SkillStatusEntry {
                        repo: "rex".to_string(),
                        skill: "rex".to_string(),
                        link_name: "rex".to_string(),
                        store_path: ".agents/store/rex/rex".to_string(),
                        link_path: ".agents/skills/rex".to_string(),
                        health: SkillHealth::Ok,
                        expected_hash: Some("af6aa1ff7541".to_string()),
                        actual_hash: Some("af6aa1ff7541".to_string()),
                    }],
                },
            ],
            stale_links: Vec::new(),
            link_error: None,
        },
    };
    app.apply_snapshot(snapshot);

    // 1. Wide layout (160x32): single-line aligned skill rows with `link -> store`, raw Source, resolved Upstream, and Store.
    let mut wide = Terminal::new(TestBackend::new(160, 32)).unwrap();
    wide.draw(|f| draw(f, &mut app)).unwrap();
    let wide_screen = buffer_to_string(wide.backend().buffer());
    assert!(wide_screen.contains("Source    : ast-grep/agent-skill"));
    assert!(wide_screen.contains("Upstream  : https://github.com/ast-grep/agent-skill.git"));
    assert!(wide_screen.contains("Store     : .agents/store/agent-skill"));
    assert!(
        wide_screen.contains(
            ".agents/skills/ast-grep-outline → .agents/store/agent-skill/ast-grep-outline"
        )
    );

    // 2. Medium layout (110x32): clean 2-line skill formatting (`└─ store:`) without mid-path hard wrapping.
    let mut med = Terminal::new(TestBackend::new(110, 32)).unwrap();
    med.draw(|f| draw(f, &mut app)).unwrap();
    let med_screen = buffer_to_string(med.backend().buffer());
    assert!(med_screen.contains("● ast-grep-outline  ok  .agents/skills/ast-grep-outline"));
    assert!(med_screen.contains("└─ store: .agents/store/agent-skill/ast-grep-outline"));

    // 3. Select local-path repo (`rex`) and verify clean local-path Upstream fallback + repo store path.
    app.select_repo_by_name("rex");
    wide.draw(|f| draw(f, &mut app)).unwrap();
    let local_screen = buffer_to_string(wide.backend().buffer());
    assert!(local_screen.contains("Source    : ./vendor-rex"));
    assert!(local_screen.contains("vendor-rex (local)"));
    assert!(local_screen.contains("Store     : .agents/store/rex"));
}

#[test]
fn editor_copy_path_and_upstream_url_helpers_work_for_remote_and_local_repos() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("skills-cli.toml"), "").unwrap();
    let skill_dir = dir.path().join(".agents/store/agent-skill/ast-grep");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(skill_dir.join("SKILL.md"), "# ast-grep\n").unwrap();

    let mut app = TuiApp::load(
        dir.path(),
        TuiOptions {
            offline: true,
            no_color: true,
        },
    );
    app.apply_snapshot(WorkspaceSnapshot {
        store_dir: ".agents/store".to_string(),
        link_dir: ".agents/skills".to_string(),
        has_manifest: true,
        manifest_repos: BTreeMap::new(),
        report: CheckReport {
            ok: true,
            repos: vec![
                RepoCheckStatus {
                    repo: "agent-skill".to_string(),
                    source: "ast-grep/agent-skill".to_string(),
                    git_ref: None,
                    locked_commit: None,
                    remote_commit: None,
                    update_available: false,
                    unlocked: false,
                    remote_error: None,
                    skills: vec![SkillStatusEntry {
                        repo: "agent-skill".to_string(),
                        skill: "ast-grep".to_string(),
                        link_name: "ast-grep".to_string(),
                        store_path: ".agents/store/agent-skill/ast-grep".to_string(),
                        link_path: ".agents/skills/ast-grep".to_string(),
                        health: SkillHealth::Ok,
                        expected_hash: None,
                        actual_hash: None,
                    }],
                },
                RepoCheckStatus {
                    repo: "local-pack".to_string(),
                    source: "./vendor-pack".to_string(),
                    git_ref: None,
                    locked_commit: None,
                    remote_commit: None,
                    update_available: false,
                    unlocked: false,
                    remote_error: None,
                    skills: Vec::new(),
                },
            ],
            stale_links: Vec::new(),
            link_error: None,
        },
    });

    // Repo selected: upstream URL resolves to browsable GitHub URL; `v` targets skills-cli.toml.
    assert_eq!(
        app.selected_upstream_url().as_deref(),
        Some("https://github.com/ast-grep/agent-skill")
    );
    assert_eq!(
        app.selected_target_path(),
        Some(dir.path().join(".agents/store/agent-skill"))
    );
    handle_key(&mut app, key(KeyCode::Char('v')));
    assert_eq!(
        app.pending_editor_path.take(),
        Some(dir.path().join("skills-cli.toml"))
    );

    // Move to skill entry: `v` targets SKILL.md and upstream URL inherits parent repo URL.
    handle_key(&mut app, key(KeyCode::Down));
    assert_eq!(
        app.selected_upstream_url().as_deref(),
        Some("https://github.com/ast-grep/agent-skill")
    );
    handle_key(&mut app, key(KeyCode::Char('v')));
    assert_eq!(
        app.pending_editor_path.take(),
        Some(skill_dir.join("SKILL.md"))
    );

    // Local repo has no upstream web URL.
    app.select_repo_by_name("local-pack");
    assert_eq!(app.selected_upstream_url(), None);

    // Finish editor session updates status and logs activity.
    app.finish_editor_session(&skill_dir.join("SKILL.md"), Ok(()));
    assert!(!app.status_is_error);
    assert!(app.status_message.contains("Closed editor"));
    assert!(!app.activity_log.is_empty());

    // Hovering over a panel switches focus; hovering over a footer button sets hover state.
    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let detail_pos = app.regions.detail_outer;
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: detail_pos.x + 1,
            row: detail_pos.y + 1,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.focus, PaneFocus::Preview);
    assert_eq!(app.hovered_footer_button, None);

    let tree_pos = app.regions.tree_outer;
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: tree_pos.x + 1,
            row: tree_pos.y + 1,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.focus, PaneFocus::Tree);

    // Re-draw so Tree-focused footer buttons are active, then hover & click `Add`.
    term.draw(|f| draw(f, &mut app)).unwrap();
    let (add_idx, add_btn) = app
        .regions
        .footer_buttons
        .iter()
        .enumerate()
        .find(|(_, b)| {
            matches!(
                b.action,
                super::app::FooterAction::Palette(super::app::PaletteAction::AddRepository)
            )
        })
        .map(|(i, b)| (i, *b))
        .expect("Add footer button should be rendered");
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: add_btn.rect.x + 1,
            row: add_btn.rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.hovered_footer_button, Some(add_idx));
    term.draw(|f| draw(f, &mut app)).unwrap();
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: add_btn.rect.x + 1,
            row: add_btn.rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert!(matches!(app.modal, ModalState::AddRepo(_)));
}

#[test]
fn inline_chips_align_after_wrapping_and_hover_clears_when_leaving_regions() {
    let dir = TempDir::new().unwrap();
    let mut app = TuiApp::load(
        dir.path(),
        TuiOptions {
            offline: true,
            no_color: false,
        },
    );
    // Long GitHub source + subpath forces `Source` to wrap onto 2 lines at 80x24.
    app.apply_snapshot(WorkspaceSnapshot {
        store_dir: ".agent".to_string(),
        link_dir: ".agents/skills".to_string(),
        has_manifest: true,
        manifest_repos: BTreeMap::new(),
        report: CheckReport {
            ok: true,
            repos: vec![RepoCheckStatus {
                repo: "long-repo".to_string(),
                source: "https://github.com/organization-with-a-very-long-name/repository-with-a-long-name/tree/main/packages/skills/subpath".to_string(),
                git_ref: Some("main".to_string()),
                locked_commit: Some("a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2".to_string()),
                remote_commit: None,
                update_available: false,
                unlocked: false,
                remote_error: None,
                skills: Vec::new(),
            }],
            stale_links: Vec::new(),
            link_error: None,
        },
    });

    for (w, h) in [(80, 24), (140, 40)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer();

        assert!(
            !app.regions.inline_buttons.is_empty(),
            "expected inline action chips at {w}x{h}"
        );
        for btn in &app.regions.inline_buttons {
            let rendered: String = (btn.rect.x..btn.rect.x + btn.rect.width)
                .map(|x| buf[(x, btn.rect.y)].symbol())
                .collect();
            assert!(
                rendered.contains('↗') || rendered.contains('⎘'),
                "inline button rect {:?} at {w}x{h} did not match rendered chip: {:?}",
                btn.rect,
                rendered
            );
        }
    }

    // Hover over first inline button, then move to header row (outside tree/footer/inline) and verify hover clears.
    let btn0 = app.regions.inline_buttons[0].rect;
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: btn0.x + 1,
            row: btn0.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.hovered_inline_button, Some(0));

    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.hovered_inline_button, None);
    assert_eq!(app.hovered_footer_button, None);
    assert_eq!(app.hovered_tree_row, None);
}

#[test]
fn degenerate_small_viewports_never_panic_across_modals() {
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    handle_key(&mut app, key(KeyCode::Char('j'))); // select skill

    for (w, h) in [(8, 4), (10, 5), (24, 10), (40, 12)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        app.modal = ModalState::None;
        app.error_drawer_open = false;
        terminal.draw(|f| draw(f, &mut app)).unwrap();

        app.error_drawer_open = true;
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        app.error_drawer_open = false;

        handle_key(&mut app, key(KeyCode::Char('?')));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        handle_key(&mut app, key(KeyCode::Esc));

        handle_key(&mut app, key(KeyCode::Char(':')));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        handle_key(&mut app, key(KeyCode::Esc));

        handle_key(&mut app, key(KeyCode::Char('a')));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        handle_key(&mut app, key(KeyCode::Esc));

        handle_key(&mut app, key(KeyCode::Char('I')));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        handle_key(&mut app, key(KeyCode::Esc));

        handle_key(&mut app, key(KeyCode::Char('o')));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        handle_key(&mut app, key(KeyCode::Esc));
    }
}

#[test]
fn dropping_tui_app_while_worker_is_busy_joins_cleanly() {
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    app.request_refresh(true);
    assert!(app.is_busy());
    // Dropping `app` closes the request channel and joins the worker thread cleanly.
    drop(app);
}

#[test]
fn snapshot_layouts_80x24_and_140x40_remain_stable() {
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    handle_key(&mut app, key(KeyCode::Char('j'))); // select ast-search and load SKILL.md from TempDir
    app.cwd = std::path::PathBuf::from("/workspace/demo");
    app.status_message = "Ready (offline) — attention needed".to_string();

    let trimmed = |buf: &Buffer| -> String {
        (0..buf.area.height)
            .map(|y| {
                let row: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
                row.trim_end().to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let mut narrow = Terminal::new(TestBackend::new(80, 24)).unwrap();
    narrow.draw(|f| draw(f, &mut app)).unwrap();
    insta::assert_snapshot!("dashboard_80x24", trimmed(narrow.backend().buffer()));

    let mut wide = Terminal::new(TestBackend::new(140, 40)).unwrap();
    wide.draw(|f| draw(f, &mut app)).unwrap();
    insta::assert_snapshot!("dashboard_140x40", trimmed(wide.backend().buffer()));
}

#[test]
fn unified_skill_panel_and_universal_mouse_hover_across_all_panels_and_modals() {
    let dir = TempDir::new().unwrap();
    let skill_dir = dir.path().join(".agent/alpha-tools/ast-search");
    xx::file::mkdirp(skill_dir.join("scripts")).unwrap();

    let mut app = sample_fixture(&dir);
    xx::file::write(
        skill_dir.join("scripts/verify.sh"),
        "#!/usr/bin/env bash\necho ok\n",
    )
    .unwrap();
    app.cached_skill_dir = None;

    let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();

    // 1. Repo selected -> clicking & hovering an installed skill row in RepoInspector jumps straight to it!
    term.draw(|f| draw(f, &mut app)).unwrap();
    let repo_detail_rect = app.regions.detail_outer;
    assert!(
        !app.regions.repo_skill_rows.is_empty(),
        "expected clickable skill rows inside RepoInspector"
    );
    let (skill_row_rect, _, first_skill_name) = app.regions.repo_skill_rows[0].clone();
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: skill_row_rect.x + 2,
            row: skill_row_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.hovered_repo_skill_row, Some(0));
    assert_eq!(app.focus, PaneFocus::Preview);

    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: skill_row_rect.x + 2,
            row: skill_row_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(
        app.selected_skill().map(|s| s.skill.as_str()),
        Some(first_skill_name.as_str())
    );

    // 2. Selecting a skill renders a dedicated Skill Details panel above the independent Preview panel!
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert_eq!(app.regions.detail_outer, repo_detail_rect);
    let skill_details_rect = app
        .regions
        .skill_details_outer
        .expect("Skill Details panel should be rendered above Preview");
    assert_eq!(skill_details_rect.y, repo_detail_rect.y);
    assert!(app.regions.preview_outer.y > skill_details_rect.y);
    assert_eq!(
        skill_details_rect.height + app.regions.preview_outer.height,
        repo_detail_rect.height
    );
    let skill_screen = buffer_to_string(term.backend().buffer());
    assert!(skill_screen.contains("Skill: ast-search (alpha-tools)"));

    // Hovering over the Skill Details panel hovers SkillDetails; hovering Preview hovers Inspector.
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: skill_details_rect.x + 3,
            row: skill_details_rect.y + 1,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.focus, PaneFocus::Preview);
    assert_eq!(
        app.hovered_pane,
        Some(super::app::HoveredPane::SkillDetails)
    );
    term.draw(|f| draw(f, &mut app)).unwrap();
    let active_border_fg = app.theme.pane_border_interactive(true, true).fg.unwrap();
    let idle_border_fg = app.theme.chrome().fg.unwrap();
    let preview_rect = app.regions.preview_outer;
    assert_eq!(
        term.backend().buffer()[(skill_details_rect.x, skill_details_rect.y)].fg,
        active_border_fg,
        "hovering Skill Details should highlight the top info panel border"
    );
    assert_eq!(
        term.backend().buffer()[(preview_rect.x, preview_rect.y)].fg,
        idle_border_fg,
        "hovering Skill Details should de-highlight the bottom SKILL.md preview border"
    );

    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: preview_rect.x + 3,
            row: preview_rect.y + 1,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.hovered_pane, Some(super::app::HoveredPane::Inspector));
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert_eq!(
        term.backend().buffer()[(skill_details_rect.x, skill_details_rect.y)].fg,
        idle_border_fg,
        "hovering Preview should de-highlight the top info panel border"
    );
    assert_eq!(
        term.backend().buffer()[(preview_rect.x, preview_rect.y)].fg,
        active_border_fg,
        "hovering Preview should highlight the bottom SKILL.md preview border"
    );

    // 3. Hover & click companion file tab inside unified Skill Inspector switches files directly!
    assert_eq!(app.regions.file_tab_buttons.len(), 2);
    let (second_tab_rect, second_tab_idx) = app.regions.file_tab_buttons[1];
    assert_eq!(second_tab_idx, 1);
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: second_tab_rect.x + 1,
            row: second_tab_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.hovered_file_tab, Some(1));
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: second_tab_rect.x + 1,
            row: second_tab_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.selected_file_idx, 1);
    assert_eq!(
        app.active_skill_file().map(|f| f.rel_path.as_str()),
        Some("scripts/verify.sh")
    );

    // 4. Hover & click QuickFilter pill (`Issues`) in Repositories panel top border.
    term.draw(|f| draw(f, &mut app)).unwrap();
    let (issues_rect, _) = app
        .regions
        .filter_buttons
        .iter()
        .find(|(_, f)| *f == QuickFilter::Issues)
        .copied()
        .expect("Issues filter pill should be rendered");
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: issues_rect.x + 1,
            row: issues_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.hovered_filter_button, Some(QuickFilter::Issues));
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: issues_rect.x + 1,
            row: issues_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.quick_filter, QuickFilter::Issues);

    // 5. Hover & click StatusRow opens Diagnostics Drawer; hovering & clicking Drawer tab switches to Activity Log.
    let status_rect = app.regions.status_row;
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: status_rect.x + 2,
            row: status_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert!(app.hovered_status_row);
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: status_rect.x + 2,
            row: status_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert!(app.error_drawer_open);
    term.draw(|f| draw(f, &mut app)).unwrap();

    let (act_tab_rect, _) = app
        .regions
        .drawer_tabs
        .iter()
        .find(|(_, t)| *t == DrawerTab::Activity)
        .copied()
        .expect("Activity Log tab rect should exist");
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: act_tab_rect.x + 2,
            row: act_tab_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.hovered_drawer_tab, Some(DrawerTab::Activity));
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: act_tab_rect.x + 2,
            row: act_tab_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.drawer_tab, DrawerTab::Activity);
    app.error_drawer_open = false;

    // 6. Command Palette hover updates selection and click executes; ConfirmRemove hover & click cancels.
    handle_key(&mut app, key(KeyCode::Char(':')));
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert!(app.regions.modal_targets.len() >= 3);
    let second_cmd_rect = app.regions.modal_targets[1].rect;
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: second_cmd_rect.x + 2,
            row: second_cmd_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.hovered_modal_target, Some(1));
    if let ModalState::CommandPalette(p) = &app.modal {
        assert_eq!(p.selected, 1);
    } else {
        panic!("expected CommandPalette");
    }
    // Click outside modal closes it.
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.modal, ModalState::None);

    // ConfirmRemove hover + click Cancel closes modal.
    app.modal = ModalState::ConfirmRemove {
        repo: "alpha-tools".to_string(),
        skill: None,
    };
    term.draw(|f| draw(f, &mut app)).unwrap();
    let cancel_rect = app
        .regions
        .modal_targets
        .iter()
        .find(|t| t.action == super::app::ModalHitAction::ConfirmNo)
        .expect("Cancel target should exist")
        .rect;
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: cancel_rect.x + 1,
            row: cancel_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert!(app.hovered_modal_target.is_some());
    // Verify NO_COLOR remains zero-color even with hover active.
    app.theme = Theme::new(true);
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert_zero_colors(term.backend().buffer(), "hovered confirm modal NO_COLOR");
    app.theme = Theme::new(false);

    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: cancel_rect.x + 1,
            row: cancel_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.modal, ModalState::None);
}

#[test]
fn browse_all_skill_files_via_expandable_tree_divider_controls_and_file_picker() {
    let dir = TempDir::new().unwrap();
    let skill_dir = dir.path().join(".agent/alpha-tools/ast-search");
    xx::file::mkdirp(skill_dir.join("references")).unwrap();
    xx::file::mkdirp(skill_dir.join("scripts")).unwrap();
    xx::file::mkdirp(skill_dir.join("assets/templates")).unwrap();

    xx::file::write(
        skill_dir.join("references/architecture.md"),
        "# Architecture\nDetailed guide.\n",
    )
    .unwrap();
    xx::file::write(
        skill_dir.join("scripts/verify.sh"),
        "#!/usr/bin/env bash\necho verify\n",
    )
    .unwrap();
    xx::file::write(
        skill_dir.join("assets/templates/main.rs"),
        "fn main() {\n    println!(\"hello\");\n}\n",
    )
    .unwrap();

    let mut app = sample_fixture(&dir);
    // Select `ast-search` (has 4 files: SKILL.md + 3 companions).
    handle_key(&mut app, key(KeyCode::Char('j')));
    assert_eq!(app.skill_files.len(), 4);

    let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let collapsed_screen = buffer_to_string(term.backend().buffer());
    assert!(collapsed_screen.contains("▸ ● ast-search (4)"));
    assert!(collapsed_screen.contains("All Files"));

    // 1. Expand multi-file skill in left tree (`l`) and descend (`l`) into its files!
    handle_key(&mut app, key(KeyCode::Char('l')));
    assert!(
        app.expanded_skills
            .contains(&("alpha-tools".to_string(), "ast-search".to_string()))
    );
    // 2 repos + 3 skills + 4 files = 9 entries
    assert_eq!(app.entries.len(), 9);
    handle_key(&mut app, key(KeyCode::Char('l'))); // descend to SKILL.md
    handle_key(&mut app, key(KeyCode::Char('j'))); // move to assets/templates/main.rs
    assert_eq!(
        app.active_skill_file().map(|f| f.rel_path.as_str()),
        Some("assets/templates/main.rs")
    );
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert!(buffer_to_string(term.backend().buffer()).contains("println!(\"hello\")"));

    // `h` jumps back up to parent skill, second `h` collapses skill files.
    handle_key(&mut app, key(KeyCode::Char('h')));
    assert!(matches!(
        app.selected_entry(),
        Some(TreeEntry::Skill { .. })
    ));
    handle_key(&mut app, key(KeyCode::Char('h')));
    assert!(app.expanded_skills.is_empty());
    assert_eq!(app.entries.len(), 5);

    // 2. Tree live search `/` matches companion files and auto-expands the skill!
    handle_key(&mut app, key(KeyCode::Char('/')));
    type_str(&mut app, "architecture");
    assert!(app.entries.iter().any(|e| matches!(
        e,
        TreeEntry::File { rel_path, .. } if rel_path == "references/architecture.md"
    )));
    handle_key(&mut app, key(KeyCode::Esc));

    // 3. Open fuzzy File Picker (`p`), filter for "verify", hover & click to preview `scripts/verify.sh`.
    handle_key(&mut app, key(KeyCode::Char('p')));
    assert!(matches!(app.modal, ModalState::FilePicker(_)));
    type_str(&mut app, "verify");
    term.draw(|f| draw(f, &mut app)).unwrap();
    let picker_screen = buffer_to_string(term.backend().buffer());
    assert!(picker_screen.contains("Skill Files: alpha-tools/ast-search (4)"));
    assert!(picker_screen.contains("scripts/verify.sh"));
    assert_eq!(app.regions.modal_targets.len(), 1);

    let file_row = app.regions.modal_targets[0].rect;
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: file_row.x + 2,
            row: file_row.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.hovered_modal_target, Some(0));
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: file_row.x + 2,
            row: file_row.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.modal, ModalState::None);
    assert_eq!(
        app.active_skill_file().map(|f| f.rel_path.as_str()),
        Some("scripts/verify.sh")
    );

    // 4. Clicking `◀` / `▶` inline buttons on the divider cycles files cleanly.
    term.draw(|f| draw(f, &mut app)).unwrap();
    let prev_btn = app
        .regions
        .inline_buttons
        .iter()
        .find(|b| b.action == super::app::InlineAction::PrevFile)
        .expect("PrevFile divider button should exist")
        .rect;
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: prev_btn.x + 1,
            row: prev_btn.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(
        app.active_skill_file().map(|f| f.rel_path.as_str()),
        Some("references/architecture.md")
    );
}

#[test]
fn snapshot_multi_file_preview_file_picker_and_command_palette_overlays() {
    let dir = TempDir::new().unwrap();
    let skill_dir = dir.path().join(".agent/alpha-tools/ast-search");
    xx::file::mkdirp(skill_dir.join("references")).unwrap();
    xx::file::mkdirp(skill_dir.join("scripts")).unwrap();
    xx::file::mkdirp(skill_dir.join("assets/templates")).unwrap();

    xx::file::write(
        skill_dir.join("references/architecture.md"),
        "---\nname: architecture\ntags: [design, tui]\n---\n# Architecture\nClean 2-panel dashboard.\n",
    )
    .unwrap();
    xx::file::write(
        skill_dir.join("scripts/verify.sh"),
        "#!/usr/bin/env bash\nset -euo pipefail\nmise run ci\n",
    )
    .unwrap();
    xx::file::write(
        skill_dir.join("assets/templates/main.rs"),
        "// Entry template\nuse std::path::Path;\n\nfn main() {\n    let root = Path::new(\".agent\");\n    println!(\"{}\", root.display());\n}\n",
    )
    .unwrap();
    xx::file::write(
        skill_dir.join("hk.pkl"),
        "amends \"hk:/Config.pkl\"\n\nlocal strict = true\n",
    )
    .unwrap();

    let mut app = sample_fixture(&dir);

    // Select `ast-search`, expand its package files in the tree, and preview `assets/templates/main.rs` from TempDir.
    handle_key(&mut app, key(KeyCode::Char('j')));
    handle_key(&mut app, key(KeyCode::Char('l'))); // expand skill files
    handle_key(&mut app, key(KeyCode::Char('l'))); // descend to SKILL.md
    handle_key(&mut app, key(KeyCode::Char('j'))); // select assets/templates/main.rs
    assert_eq!(
        app.active_skill_file().map(|f| f.rel_path.as_str()),
        Some("assets/templates/main.rs")
    );
    app.cwd = std::path::PathBuf::from("/workspace/demo");
    app.status_message = "Ready (offline) — attention needed".to_string();

    let trimmed = |buf: &Buffer| -> String {
        (0..buf.area.height)
            .map(|y| {
                let row: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
                row.trim_end().to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let mut preview_term = Terminal::new(TestBackend::new(140, 34)).unwrap();
    preview_term.draw(|f| draw(f, &mut app)).unwrap();
    insta::assert_snapshot!(
        "multi_file_skill_preview",
        trimmed(preview_term.backend().buffer())
    );

    // Open FilePicker (`p`) and verify backdrop scrim dimming + snapshot.
    handle_key(&mut app, key(KeyCode::Char('p')));
    assert!(matches!(app.modal, ModalState::FilePicker(_)));
    let mut overlay_term = Terminal::new(TestBackend::new(120, 28)).unwrap();
    overlay_term.draw(|f| draw(f, &mut app)).unwrap();
    let picker_buf = overlay_term.backend().buffer();
    assert!(
        picker_buf[(0, 0)].modifier.contains(Modifier::DIM)
            && picker_buf[(0, 0)].bg == Color::Reset,
        "expected dimmed backdrop scrim outside FilePicker modal"
    );
    insta::assert_snapshot!("file_picker_overlay", trimmed(picker_buf));

    app.theme = Theme::new(true);
    overlay_term.draw(|f| draw(f, &mut app)).unwrap();
    assert_zero_colors(overlay_term.backend().buffer(), "file picker NO_COLOR");
    app.theme = Theme::new(false);
    handle_key(&mut app, key(KeyCode::Esc));

    // Open CommandPalette (`:`), filter for "update", and snapshot overlay.
    handle_key(&mut app, key(KeyCode::Char(':')));
    type_str(&mut app, "update");
    overlay_term.draw(|f| draw(f, &mut app)).unwrap();
    let palette_buf = overlay_term.backend().buffer();
    assert!(
        palette_buf[(0, 0)].modifier.contains(Modifier::DIM)
            && palette_buf[(0, 0)].bg == Color::Reset,
        "expected dimmed backdrop scrim outside CommandPalette modal"
    );
    insta::assert_snapshot!("command_palette_overlay", trimmed(palette_buf));
}

#[test]
fn syntax_highlighting_covers_fenced_blocks_and_companion_languages_with_no_color_fallback() {
    let samples: &[(&str, &str)] = &[
        (
            "src/lib.rs",
            "// Rust comment\npub fn compute(x: usize) -> usize {\n    let label = \"ok\";\n    x + 42\n}\n",
        ),
        (
            "skills-cli.toml",
            "# Manifest\nstore_dir = \".agent\"\n\n[repos.demo]\nsource = \"jdx/demo\"\n",
        ),
        (
            "index.ts",
            "// TypeScript\nexport interface SkillSpec {\n  readonly name: string;\n  version: number;\n}\n",
        ),
        (
            "cli.js",
            "// JavaScript\nexport function run(flag = true) {\n  return flag ? \"ready\" : 0;\n}\n",
        ),
        (
            "scripts/check.sh",
            "#!/usr/bin/env bash\n# Verify workspace\nfor item in a b; do\n  echo \"$item\"\ndone\n",
        ),
        (
            "config.yaml",
            "# YAML config\nname: skills\nenabled: true\nretries: 3\n",
        ),
        (
            "package.json",
            "{\n  \"name\": \"skills\",\n  \"private\": true,\n  \"version\": 2\n}\n",
        ),
        (
            "hooks/install.lua",
            "-- Lua hook\nlocal function sync(ctx)\n  if ctx.ok then\n    return \"clean\"\n  end\nend\n",
        ),
        (
            "hk.pkl",
            "// Pkl hook config\namends \"hk:/Config.pkl\"\n\nlocal timeout = 30\nhidden fixed label: String = \"ci\"\n",
        ),
    ];

    let color_theme = Theme::new(false);
    let no_color_theme = Theme::new(true);
    let code_bg = color_theme.code_surface().bg;
    let default_code_fg = color_theme.code_surface().fg;

    for &(rel_path, code) in samples {
        let lines = render_numbered_file(rel_path, code, color_theme, 72);
        assert!(lines.len() >= 4, "expected framed lines for {rel_path}");
        for line in &lines {
            assert!(
                line.width() <= 72,
                "line exceeded pane_width for {rel_path}: {line:?}"
            );
        }

        // Verify syntax highlighting emitted at least 2 distinct token foregrounds on the code surface.
        let mut distinct_syntax_fgs = std::collections::BTreeSet::new();
        for line in &lines[1..lines.len() - 1] {
            for span in &line.spans {
                assert_eq!(
                    span.style.bg, code_bg,
                    "expected subtle code-block surface bg on every code span for {rel_path}"
                );
                if span.style.fg != default_code_fg
                    && span.style.fg != color_theme.code_gutter().fg
                    && let Some(fg) = span.style.fg
                {
                    distinct_syntax_fgs.insert(format!("{fg:?}"));
                }
            }
        }
        assert!(
            distinct_syntax_fgs.len() >= 2,
            "expected multi-token syntax highlighting for {rel_path}, got: {distinct_syntax_fgs:?}"
        );

        // Verify NO_COLOR mode emits zero colors while preserving exact line widths.
        let nc_lines = render_numbered_file(rel_path, code, no_color_theme, 72);
        for line in &nc_lines {
            assert!(line.width() <= 72);
            for span in &line.spans {
                assert!(
                    span.style.fg.is_none() && span.style.bg.is_none(),
                    "unexpected color in NO_COLOR numbered file {rel_path}: {span:?}"
                );
            }
        }
    }

    // Also verify fenced code blocks inside SKILL.md highlight `.rs` and `.pkl` cleanly.
    let md = "---\nname: polyglot\n---\n# Code\n\n```rs\nfn demo() -> bool { true }\n```\n\n```pkl\namends \"hk:/Config.pkl\"\nlocal count = 3\n```\n";
    let parsed = parse_skill_doc(md);
    let md_lines = render_skill_doc(&parsed, color_theme, 68);
    let has_highlighted_fenced_tokens = md_lines.iter().any(|l| {
        l.spans
            .iter()
            .any(|s| s.style.bg == code_bg && s.style.fg != default_code_fg)
    });
    assert!(has_highlighted_fenced_tokens);
}

#[test]
fn resizable_panels_single_file_tree_expansion_header_telemetry_and_document_outline_work() {
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    let mut term = Terminal::new(TestBackend::new(140, 38)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();

    let default_tree_w = app.regions.tree_outer.width;
    assert_eq!(default_tree_w, 52);

    // 1. Hovering the split handle pops the live ratio HUD (`⟷`) and dragging widens the left panel!
    let seam = app.regions.split_handle;
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: seam.x,
            row: seam.y + 4,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.hovered_pane, Some(super::app::HoveredPane::SplitHandle));
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert!(buffer_to_string(term.backend().buffer()).contains("⟷"));

    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: seam.x,
            row: seam.y + 4,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert!(app.dragging_split);
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 84,
            row: seam.y + 4,
            modifiers: KeyModifiers::NONE,
        },
    );
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 84,
            row: seam.y + 4,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert!(!app.dragging_split);
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert!(
        app.regions.tree_outer.width >= 80,
        "expected widened tree panel after drag, got {}",
        app.regions.tree_outer.width
    );

    // Keyboard `<` narrows, `>` widens, and `=` resets back to default 52 cols!
    let after_drag_w = app.regions.tree_outer.width;
    handle_key(&mut app, key(KeyCode::Char('<')));
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert!(app.regions.tree_outer.width < after_drag_w);

    handle_key(&mut app, key(KeyCode::Char('=')));
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert_eq!(app.regions.tree_outer.width, default_tree_w);

    // 2. Single-file skills (`deploy-helper`, only `SKILL.md`) expand cleanly in the tree!
    app.select_skill_by_name("beta-pack", "deploy-helper");
    assert_eq!(app.skill_files.len(), 1);
    handle_key(&mut app, key(KeyCode::Char('l'))); // expands single-file skill!
    assert!(
        app.expanded_skills
            .contains(&("beta-pack".to_string(), "deploy-helper".to_string()))
    );
    term.draw(|f| draw(f, &mut app)).unwrap();
    let expanded_single_screen = buffer_to_string(term.backend().buffer());
    assert!(expanded_single_screen.contains("▾ ● deploy-helper"));
    assert!(expanded_single_screen.contains("└─ ◆ SKILL.md"));

    // Second `l` descends onto `SKILL.md` file row; `Enter` on file row opens FullscreenReader!
    handle_key(&mut app, key(KeyCode::Char('l')));
    assert!(matches!(
        app.selected_entry(),
        Some(TreeEntry::File { rel_path, .. }) if rel_path == "SKILL.md"
    ));
    handle_key(&mut app, key(KeyCode::Enter));
    assert!(matches!(app.modal, ModalState::FullscreenReader { .. }));
    handle_key(&mut app, key(KeyCode::Esc));

    // `Z` expands all skill files across every repo, and second `Z` collapses all skill files.
    handle_key(&mut app, key(KeyCode::Char('Z')));
    assert_eq!(app.expanded_skills.len(), 3);
    handle_key(&mut app, key(KeyCode::Char('Z')));
    assert!(app.expanded_skills.is_empty());

    // 3. Interactive Header Telemetry pills filter directly on click!
    term.draw(|f| draw(f, &mut app)).unwrap();
    let (upd_rect, _) = app
        .regions
        .header_buttons
        .iter()
        .find(|(_, act)| *act == super::app::HeaderAction::FilterUpdates)
        .copied()
        .expect("FilterUpdates header pill should exist");
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: upd_rect.x + 1,
            row: upd_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.quick_filter, QuickFilter::Updates);
    app.set_quick_filter(QuickFilter::All);

    // 4. Live Active-Section Radar & Interactive Document Outline (`t`) jump directly to headings!
    app.select_skill_by_name("alpha-tools", "ast-search");
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert!(
        buffer_to_string(term.backend().buffer()).contains("§ AST Search Guide"),
        "expected live active-section radar on divider"
    );

    handle_key(&mut app, key(KeyCode::Char('t')));
    assert!(matches!(app.modal, ModalState::DocumentOutline(_)));
    type_str(&mut app, "Section 15");
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert!(buffer_to_string(term.backend().buffer()).contains("Document Outline: SKILL.md"));

    // Verify NO_COLOR compliance on DocumentOutline modal.
    app.theme = Theme::new(true);
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert_zero_colors(term.backend().buffer(), "document outline NO_COLOR");
    app.theme = Theme::new(false);

    handle_key(&mut app, key(KeyCode::Enter));
    assert_eq!(app.modal, ModalState::None);
    assert!(app.preview_scroll > 20, "expected jump to Section 15");
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert!(
        buffer_to_string(term.backend().buffer()).contains("§ Section 15"),
        "expected section radar to update to § Section 15 after outline jump"
    );
}

#[test]
fn skill_details_panel_collapse_hide_resize_and_colored_underlined_links_work() {
    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    let skill_md = dir.path().join(".agent/alpha-tools/ast-search/SKILL.md");
    xx::file::write(
        &skill_md,
        "---\nname: ast-search\ndescription: Visit https://ast-grep.github.io for pattern docs.\n---\n# Links\nRead [Ratatui Guide](https://ratatui.rs/concepts/) and <https://mise.jdx.dev> or https://example.org/spec.\n",
    )
    .unwrap();
    app.cached_skill_dir = None;
    handle_key(&mut app, key(KeyCode::Char('j'))); // select ast-search

    let mut term = Terminal::new(TestBackend::new(140, 38)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();

    // 1. Expanded Skill Details panel has its own height + drag resize handle.
    let expanded_h = app.regions.skill_details_outer.unwrap().height;
    assert!(expanded_h >= 6);
    let details_seam = app
        .regions
        .skill_details_split_handle
        .expect("Skill Details resize handle should exist");

    // Drag Skill Details bottom border taller (`y + 3`), then shrink with `{`, then collapse (`m`), then hide (`M`).
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: details_seam.x + 10,
            row: details_seam.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert!(app.dragging_skill_details);
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: details_seam.x + 10,
            row: details_seam.y + 3,
            modifiers: KeyModifiers::NONE,
        },
    );
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: details_seam.x + 10,
            row: details_seam.y + 3,
            modifiers: KeyModifiers::NONE,
        },
    );
    term.draw(|f| draw(f, &mut app)).unwrap();
    let dragged_h = app.regions.skill_details_outer.unwrap().height;
    assert!(dragged_h > expanded_h);

    handle_key(&mut app, key(KeyCode::Char('{')));
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert_eq!(
        app.regions.skill_details_outer.unwrap().height,
        dragged_h - 1
    );

    // Collapse (`m`) -> compact 3-row summary capsule!
    handle_key(&mut app, key(KeyCode::Char('m')));
    assert_eq!(
        app.skill_details_mode,
        super::app::SkillDetailsMode::Collapsed
    );
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert_eq!(app.regions.skill_details_outer.unwrap().height, 3);

    // Hide (`M`) -> Skill Details disappears completely and Preview fills 100% of detail_outer!
    handle_key(&mut app, key(KeyCode::Char('M')));
    assert_eq!(app.skill_details_mode, super::app::SkillDetailsMode::Hidden);
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert!(app.regions.skill_details_outer.is_none());
    assert_eq!(app.regions.preview_outer, app.regions.detail_outer);
    assert!(buffer_to_string(term.backend().buffer()).contains("+ Details (M)"));

    // Click `+ Details (M)` chip on Preview top border to restore Skill Details!
    let (restore_rect, _) = app
        .regions
        .skill_details_controls
        .iter()
        .find(|(_, c)| *c == super::app::SkillDetailsControl::ShowDetails)
        .copied()
        .expect("ShowDetails restore button should exist");
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: restore_rect.x + 2,
            row: restore_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(
        app.skill_details_mode,
        super::app::SkillDetailsMode::Expanded
    );
    handle_key(&mut app, key(KeyCode::Char('='))); // reset height
    term.draw(|f| draw(f, &mut app)).unwrap();

    // 2. Verify web URLs and path links are colored (`link().fg` / `path_link().fg`), underlined, and clickable!
    let buf = term.backend().buffer();
    let link_fg = app.theme.link().fg.unwrap();
    let path_fg = app.theme.path_link().fg.unwrap();

    let has_underlined_web_links = (0..buf.area.height).any(|y| {
        (0..buf.area.width).any(|x| {
            let c = &buf[(x, y)];
            c.fg == link_fg && c.modifier.contains(Modifier::UNDERLINED)
        })
    });
    let has_underlined_path_links = (0..buf.area.height).any(|y| {
        (0..buf.area.width).any(|x| {
            let c = &buf[(x, y)];
            c.fg == path_fg && c.modifier.contains(Modifier::UNDERLINED)
        })
    });
    assert!(
        has_underlined_web_links,
        "expected colored underlined web links"
    );
    assert!(
        has_underlined_path_links,
        "expected colored underlined path links"
    );
    assert!(
        app.regions.link_targets.len() >= 5,
        "expected clickable link targets across Skill Details and Markdown preview, got {}",
        app.regions.link_targets.len()
    );

    // Verify NO_COLOR mode keeps links underlined while emitting zero colors!
    app.theme = Theme::new(true);
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert_zero_colors(term.backend().buffer(), "skill details + links NO_COLOR");
}

#[test]
fn markdown_code_blocks_copy_with_hover_toast_keyboard_reader_and_no_color() {
    let dir = TempDir::new().unwrap();
    let skill_dir = dir.path().join(".agent/alpha-tools/code-guide");
    std::fs::create_dir_all(&skill_dir).unwrap();
    let md = r#"---
name: code-guide
description: Copyable code blocks demo.
---

# Code Guide

Run this shell command:

```bash
mise run ci
cargo test
```

And use this Rust snippet:

```rust
fn greet(name: &str) {
    println!("hello {name}");
}
```
"#;
    std::fs::write(skill_dir.join("SKILL.md"), md).unwrap();

    let mut app = TuiApp::load(
        dir.path(),
        TuiOptions {
            offline: true,
            no_color: false,
        },
    );
    app.test_clipboard_log = Some(Vec::new());
    app.apply_snapshot(WorkspaceSnapshot {
        store_dir: ".agent".to_string(),
        link_dir: ".agents/skills".to_string(),
        has_manifest: true,
        manifest_repos: BTreeMap::new(),
        report: CheckReport {
            ok: true,
            repos: vec![RepoCheckStatus {
                repo: "alpha-tools".to_string(),
                source: "jdx/alpha-tools".to_string(),
                git_ref: None,
                locked_commit: Some("a1b2c3d".to_string()),
                remote_commit: None,
                update_available: false,
                unlocked: false,
                remote_error: None,
                skills: vec![SkillStatusEntry {
                    repo: "alpha-tools".to_string(),
                    skill: "code-guide".to_string(),
                    link_name: "code-guide".to_string(),
                    store_path: ".agent/alpha-tools/code-guide".to_string(),
                    link_path: ".agents/skills/code-guide".to_string(),
                    health: SkillHealth::Ok,
                    expected_hash: None,
                    actual_hash: None,
                }],
            }],
            stale_links: Vec::new(),
            link_error: None,
        },
    });

    // Select the skill so its Markdown renders in Preview.
    handle_key(&mut app, key(KeyCode::Down));
    let mut term = Terminal::new(TestBackend::new(140, 42)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();

    // Both fenced blocks should expose clickable `⎘ Copy` inline buttons.
    let copy_buttons: Vec<_> = app
        .regions
        .inline_buttons
        .iter()
        .filter(|b| matches!(b.action, super::app::InlineAction::CopyCodeBlock { .. }))
        .cloned()
        .collect();
    assert_eq!(copy_buttons.len(), 2, "expected 2 code block copy buttons");

    let first_btn = copy_buttons[0].clone();
    let second_btn = copy_buttons[1].clone();

    // Hovering the first `⎘ Copy` chip should highlight it with `inline_chip_hover()`.
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Moved,
            column: first_btn.rect.x + 2,
            row: first_btn.rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    term.draw(|f| draw(f, &mut app)).unwrap();
    let hover_cell = &term.backend().buffer()[(first_btn.rect.x + 2, first_btn.rect.y)];
    let expected_hover = app.theme.inline_chip_hover();
    assert_eq!(hover_cell.fg, expected_hover.fg.unwrap_or(Color::Reset));
    assert_eq!(hover_cell.bg, expected_hover.bg.unwrap_or(Color::Reset));
    assert!(
        hover_cell.modifier.contains(expected_hover.add_modifier),
        "expected hover cell modifiers {:?} to contain {:?}",
        hover_cell.modifier,
        expected_hover.add_modifier
    );

    // Clicking the first `⎘ Copy` chip copies exact bash code (no gutters) and shows toast + `✓ Copied`.
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: first_btn.rect.x + 2,
            row: first_btn.rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(
        app.test_clipboard_log.as_deref(),
        Some(&["mise run ci\ncargo test".to_string()][..])
    );
    assert!(app.has_active_toast());
    term.draw(|f| draw(f, &mut app)).unwrap();
    let screen = buffer_to_string(term.backend().buffer());
    assert!(
        screen.contains("Copied bash block (2 lines)"),
        "expected floating copy toast in buffer:\n{screen}"
    );
    assert!(
        screen.contains("✓ Copied"),
        "expected inline `✓ Copied` feedback on copied code block header:\n{screen}"
    );

    // NO_COLOR mode with active toast and `✓ Copied` chip must emit zero colors!
    app.theme = Theme::new(true);
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert_zero_colors(term.backend().buffer(), "code copy toast NO_COLOR");
    app.theme = Theme::new(false);

    // Clicking the second code block's chip copies exact indented Rust code.
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: second_btn.rect.x + 2,
            row: second_btn.rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(
        app.test_clipboard_log
            .as_ref()
            .unwrap()
            .last()
            .map(String::as_str),
        Some("fn greet(name: &str) {\n    println!(\"hello {name}\");\n}")
    );

    // Expiring the toast clears both the overlay and transient chip badge.
    if let Some(toast) = &mut app.toast {
        toast.duration = std::time::Duration::ZERO;
    }
    assert!(app.expire_toast_if_needed());
    assert!(app.toast.is_none());

    // Keyboard `Y` in Preview copies the visible code block and spawns a toast.
    handle_key(&mut app, key(KeyCode::Char('Y')));
    assert!(app.toast.is_some());
    assert_eq!(app.test_clipboard_log.as_ref().unwrap().len(), 3);

    // Open Fullscreen Reader (`o`), click the Rust code block's `⎘ Copy` chip inside the modal,
    // and verify the toast renders on top of the reader modal!
    app.toast = None;
    handle_key(&mut app, key(KeyCode::Char('o')));
    assert!(matches!(
        app.modal,
        super::app::ModalState::FullscreenReader { .. }
    ));
    term.draw(|f| draw(f, &mut app)).unwrap();
    let reader_rust_target = app
        .regions
        .modal_targets
        .iter()
        .find(|t| {
            matches!(
                &t.action,
                super::app::ModalHitAction::CopyCodeBlock { lang, .. } if lang == "rust"
            )
        })
        .cloned()
        .expect("expected clickable rust code block copy target in FullscreenReader");
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: reader_rust_target.rect.x + 2,
            row: reader_rust_target.rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    term.draw(|f| draw(f, &mut app)).unwrap();
    let reader_screen = buffer_to_string(term.backend().buffer());
    assert!(
        reader_screen.contains("Copied rust block (3 lines)"),
        "expected toast over FullscreenReader:\n{reader_screen}"
    );

    // Keyboard `y` in FullscreenReader also copies code block; clipboard error triggers error toast.
    app.test_clipboard_error = Some("no display".to_string());
    handle_key(&mut app, key(KeyCode::Char('y')));
    assert!(app.status_is_error);
    assert_eq!(
        app.toast.as_ref().map(|t| t.kind),
        Some(super::app::ToastKind::Error)
    );
    term.draw(|f| draw(f, &mut app)).unwrap();
    let err_screen = buffer_to_string(term.backend().buffer());
    assert!(
        err_screen.contains("Clipboard unavailable (no display)"),
        "expected error toast in buffer:\n{err_screen}"
    );
}

#[test]
fn top_menubar_and_discover_view_work_across_keyboard_mouse_no_color_and_viewports() {
    use super::app::{ActiveView, DiscoverHitAction, HeaderAction};
    use crate::types::{
        BrowseFeed, InstallScope, SearchProvider, SearchReport, SearchResult, SearchSource,
        SearchWarning, SkillPreview,
    };

    let dir = TempDir::new().unwrap();
    let mut app = sample_fixture(&dir);
    let mut term = Terminal::new(TestBackend::new(136, 36)).unwrap();

    // 1. Top `rat-menu` Menu Bar renders all top-level items & opens Repo dropdown via click/F10.
    term.draw(|f| draw(f, &mut app)).unwrap();
    let initial_screen = buffer_to_string(term.backend().buffer());
    for label in ["Installed", "Discover", "Repo", "Sync", "View", "Help"] {
        assert!(
            initial_screen.contains(label),
            "expected top menu bar item `{label}`:\n{initial_screen}"
        );
    }

    // Open Repo dropdown menu via click on item 2 (`Repo`), verify popup items + NO_COLOR compliance.
    let repo_menu_rect = app.menubar.bar.item_areas[2];
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: repo_menu_rect.x + 1,
            row: repo_menu_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert!(app.menubar_focused);
    assert!(app.menubar.popup_active());
    term.draw(|f| draw(f, &mut app)).unwrap();
    let menu_open_screen = buffer_to_string(term.backend().buffer());
    assert!(
        menu_open_screen.contains("Add repository..."),
        "expected Repo dropdown popup:\n{menu_open_screen}"
    );
    app.theme = Theme::new(true);
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert_zero_colors(term.backend().buffer(), "top menubar + popup NO_COLOR");
    app.theme = Theme::new(false);
    handle_key(&mut app, key(KeyCode::Esc));
    assert!(!app.menubar_focused);

    // 2. Clicking top-level `Discover` item in the menu bar switches directly to ActiveView::Discover.
    let discover_menu_rect = app.menubar.bar.item_areas[1];
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: discover_menu_rect.x + 1,
            row: discover_menu_rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.active_view, ActiveView::Discover);
    assert!(!app.menubar_focused);

    // Offline mode offers clickable `[Enter] Go online`.
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert!(
        app.regions
            .discover_targets
            .iter()
            .any(|t| t.action == DiscoverHitAction::GoOnline),
        "expected clickable Go online pill while offline"
    );

    // Switch back to Installed via `1`, confirm `D` does NOT open Discover or delete, then `2` for Discover.
    handle_key(&mut app, key(KeyCode::Char('1')));
    assert_eq!(app.active_view, ActiveView::Installed);
    handle_key(&mut app, key(KeyCode::Char('D')));
    assert_eq!(app.active_view, ActiveView::Installed);
    assert_eq!(app.modal, ModalState::None);
    handle_key(&mut app, key(KeyCode::Char('2')));
    assert_eq!(app.active_view, ActiveView::Discover);

    // 3. Load Trending leaderboard and test instant 0ms fuzzy search in Search-focused mode.
    app.discover.active_search_id = 41;
    app.discover.searching = true;
    let results = vec![
        SearchResult {
            provider: SearchProvider::SkillsSh,
            providers: vec![SearchProvider::SkillsSh, SearchProvider::Github],
            source: "apollographql/skills".to_string(),
            skill: Some("rust-best-practices".to_string()),
            name: "rust-best-practices".to_string(),
            description: Some("Official Apollo Rust guide".to_string()),
            url: "https://skills.sh/apollographql/skills/rust-best-practices".to_string(),
            installs: Some(25_885),
            stars: Some(640),
            change: None,
            official: true,
            already_installed: false,
            installed_scopes: Vec::new(),
            install_command: "skills add apollographql/skills --skill rust-best-practices"
                .to_string(),
        },
        SearchResult {
            provider: SearchProvider::Github,
            providers: vec![SearchProvider::Github],
            source: "jdx/alpha-tools".to_string(),
            skill: Some("ast-search".to_string()),
            name: "ast-search".to_string(),
            description: Some("Structural AST search".to_string()),
            url: "https://github.com/jdx/alpha-tools".to_string(),
            installs: None,
            stars: Some(120),
            change: Some(85),
            official: true,
            already_installed: true,
            installed_scopes: vec![InstallScope::Project],
            install_command: "skills add jdx/alpha-tools --skill ast-search".to_string(),
        },
    ];

    app.apply_discover_event(WorkerEvent::Finished(Box::new(
        WorkerOutcome::LeaderboardLoaded {
            request_id: 41,
            feed: BrowseFeed::Trending,
            source: SearchSource::All,
            result: Ok(SearchReport {
                query: "trending".to_string(),
                source: SearchSource::All,
                total: results.len(),
                results: results.clone(),
                warnings: Vec::new(),
            }),
        },
    )));
    assert_eq!(app.discover.results.len(), 2);

    // Press `/` to focus search; typing `1` or `d` edits query safely instead of switching views/deleting.
    handle_key(&mut app, key(KeyCode::Char('/')));
    assert!(app.discover.search_focused);
    type_str(&mut app, "rbp");
    assert_eq!(app.active_view, ActiveView::Discover);
    assert_eq!(app.discover.results.len(), 1);
    assert_eq!(app.discover.results[0].name, "rust-best-practices");
    assert!(!app.discover.showing_remote_results);

    // Ctrl-U clears search and restores Trending leaderboard; Esc exits search focus to browse mode.
    handle_key(
        &mut app,
        KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
    );
    assert_eq!(app.discover.results.len(), 2);
    handle_key(&mut app, key(KeyCode::Esc));
    assert!(!app.discover.search_focused);

    // 4. Click `Top` feed pill and apply remote search results + SKILL.md Markdown preview.
    term.draw(|f| draw(f, &mut app)).unwrap();
    let top_pill = app
        .regions
        .discover_targets
        .iter()
        .find(|t| t.action == DiscoverHitAction::SelectFeed(BrowseFeed::AllTime))
        .cloned()
        .expect("Top feed pill should be clickable");
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: top_pill.rect.x + 1,
            row: top_pill.rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.discover.feed, BrowseFeed::AllTime);

    app.discover.active_search_id = 42;
    app.discover.searching = true;
    // Stale request_id must be ignored.
    app.apply_discover_event(WorkerEvent::Finished(Box::new(
        WorkerOutcome::SearchCompleted {
            request_id: 999,
            query: "stale".to_string(),
            source: SearchSource::All,
            result: Ok(SearchReport {
                query: "stale".to_string(),
                source: SearchSource::All,
                total: 0,
                results: Vec::new(),
                warnings: Vec::new(),
            }),
        },
    )));
    assert!(app.discover.searching);

    app.apply_discover_event(WorkerEvent::Finished(Box::new(
        WorkerOutcome::SearchCompleted {
            request_id: 42,
            query: "rust".to_string(),
            source: SearchSource::All,
            result: Ok(SearchReport {
                query: "rust".to_string(),
                source: SearchSource::All,
                total: results.len(),
                results,
                warnings: vec![SearchWarning {
                    provider: SearchProvider::Github,
                    message: "partial warning".to_string(),
                }],
            }),
        },
    )));

    let preview_id = app.discover.active_preview_id;
    let long_md = format!(
        "---\nname: rust-best-practices\ndescription: Idiomatic Rust practices\n---\n# Rust Best Practices\n\n{}\n",
        (1..=40)
            .map(|n| format!("## Tip {n}\nUse zero-cost abstractions in section {n}.\n"))
            .collect::<String>()
    );
    app.apply_discover_event(WorkerEvent::Finished(Box::new(
        WorkerOutcome::PreviewFetched {
            request_id: preview_id,
            source: "apollographql/skills".to_string(),
            skill: Some("rust-best-practices".to_string()),
            result: Ok(SkillPreview {
                source: "apollographql/skills".to_string(),
                skill: Some("rust-best-practices".to_string()),
                file_path: "skills/rust-best-practices/SKILL.md".to_string(),
                raw_url: "https://raw.githubusercontent.com/apollographql/skills/HEAD/skills/rust-best-practices/SKILL.md".to_string(),
                content: long_md,
                is_fallback: false,
            }),
        },
    )));

    term.draw(|f| draw(f, &mut app)).unwrap();
    let screen = buffer_to_string(term.backend().buffer());
    assert!(
        !screen.contains("[OUT OF SYNC]") && !screen.contains("2 repos · 3 skills"),
        "Discover view should not show Installed workspace header telemetry:\n{screen}"
    );
    assert!(
        app.regions.header_buttons.is_empty(),
        "Discover view should not register Installed header telemetry hitboxes"
    );
    assert!(screen.contains("Discover Skills"), "screen:\n{screen}");
    assert!(screen.contains("rust-best-practices"), "screen:\n{screen}");
    assert!(screen.contains("25.9k"), "screen:\n{screen}");
    assert!(screen.contains("Rust Best Practices"), "screen:\n{screen}");
    assert!(
        screen.contains("skills/rust-best-practices/SKILL.md"),
        "screen:\n{screen}"
    );
    assert!(
        screen.contains("[i] Install (Project)"),
        "screen:\n{screen}"
    );
    assert!(screen.contains("[a] Customize"), "screen:\n{screen}");

    // Toggle Discover target scope to Global via `S` and verify `[i] Install (Global)` & `skills -g add`.
    handle_key(&mut app, key(KeyCode::Char('S')));
    assert_eq!(app.discover_target_scope, InstallScope::Global);
    term.draw(|f| draw(f, &mut app)).unwrap();
    let global_screen = buffer_to_string(term.backend().buffer());
    assert!(
        global_screen.contains("[i] Install (Global)") && global_screen.contains("skills -g add "),
        "expected Global install target on Discover:\n{global_screen}"
    );
    // Toggle back to Project via clickable pill.
    let proj_pill = app
        .regions
        .discover_targets
        .iter()
        .find(|t| t.action == DiscoverHitAction::SetTargetScope(InstallScope::Project))
        .cloned()
        .expect("Project target scope pill should be clickable");
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: proj_pill.rect.x + 1,
            row: proj_pill.rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.discover_target_scope, InstallScope::Project);

    // 5. Scroll SKILL.md preview via PageDown and mouse wheel.
    handle_key(&mut app, key(KeyCode::PageDown));
    assert!(app.discover.preview_scroll > 0);
    let preview_rect = app.discover.preview_pane_rect;
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: preview_rect.x + 2,
            row: preview_rect.y + 4,
            modifiers: KeyModifiers::NONE,
        },
    );

    // 6. Verify NO_COLOR zero-color invariant across Discover view + top menu bar.
    app.theme = Theme::new(true);
    term.draw(|f| draw(f, &mut app)).unwrap();
    assert_zero_colors(term.backend().buffer(), "discover view NO_COLOR");
    app.theme = Theme::new(false);

    // 7. Verify narrow single-pane fallback and degenerate tiny viewports never panic.
    for (w, h) in [(72, 20), (40, 12), (20, 8), (10, 5)] {
        let mut tiny = Terminal::new(TestBackend::new(w, h)).unwrap();
        tiny.draw(|f| draw(f, &mut app)).unwrap();
    }

    // 8. Click GitHub source pill & second result row, then `a` opens pre-filled AddRepoForm.
    term.draw(|f| draw(f, &mut app)).unwrap();
    let gh_pill = app
        .regions
        .discover_targets
        .iter()
        .find(|t| t.action == DiscoverHitAction::SelectSource(SearchSource::Github))
        .cloned()
        .expect("GitHub source pill should be clickable");
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: gh_pill.rect.x + 1,
            row: gh_pill.rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.discover.source, SearchSource::Github);
    app.discover.searching = false;

    term.draw(|f| draw(f, &mut app)).unwrap();
    let second_row = app
        .regions
        .discover_targets
        .iter()
        .find(|t| t.action == DiscoverHitAction::SelectResult(1))
        .cloned()
        .expect("second result row should be clickable");
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: second_row.rect.x + 2,
            row: second_row.rect.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.discover.selected, 1);

    // Switch target to Global before pressing `a`, so AddRepoForm opens pre-populated with Global scope.
    app.discover_set_target_scope(InstallScope::Global);
    handle_key(&mut app, key(KeyCode::Char('a')));
    match &app.modal {
        ModalState::AddRepo(form) => {
            assert_eq!(form.source.value, "jdx/alpha-tools");
            assert_eq!(form.skills.value, "ast-search");
            assert_eq!(form.target_scope, InstallScope::Global);
        }
        other => panic!("expected pre-filled AddRepo modal, got {other:?}"),
    }
    handle_key(&mut app, key(KeyCode::Esc));

    // 9. Simulated Discover install completion to Global shows floating toast & stays cleanly on Discover.
    app.discover.installing = Some("Installing...".to_string());
    let snapshot = super::worker::collect_snapshot(dir.path(), true).unwrap();
    app.apply_worker_event(WorkerEvent::Finished(Box::new(WorkerOutcome::Added {
        repo_name: "alpha-tools".to_string(),
        skill_count: 2,
        scope: InstallScope::Global,
        snapshot,
    })));
    assert_eq!(app.active_view, ActiveView::Discover);
    assert!(app.discover.installing.is_none());
    assert_eq!(
        app.toast.as_ref().map(|t| t.kind),
        Some(super::app::ToastKind::Success)
    );
    assert!(
        app.toast
            .as_ref()
            .is_some_and(|t| t.message.contains("Installed alpha-tools to Global"))
    );

    // 10. Switch back to Installed view and toggle Project <-> Global via header pill.
    handle_key(&mut app, key(KeyCode::Char('1')));
    assert_eq!(app.active_view, ActiveView::Installed);
    assert_eq!(app.active_scope, InstallScope::Project);
    term.draw(|f| draw(f, &mut app)).unwrap();
    let (global_hdr, _) = app
        .regions
        .header_buttons
        .iter()
        .find(|(_, act)| *act == HeaderAction::SetScope(InstallScope::Global))
        .copied()
        .expect("Global scope pill should exist on Installed header");
    handle_mouse(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: global_hdr.x + 1,
            row: global_hdr.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(app.active_scope, InstallScope::Global);
    assert_eq!(app.cwd, app.global_dir);
    assert!(!app.has_manifest);
}
