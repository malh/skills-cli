use std::time::{Duration, Instant};

use rat_menu::event::MenuOutcome;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};

use super::app::{
    ActiveView, AddField, AddRepoForm, DrawerTab, HoveredPane, InitField, ModalHitAction,
    ModalState, PaneFocus, TextInput, TreeEntry, TuiApp,
};

/// Processes a single key event against `TuiApp`.
pub(crate) fn handle_key(app: &mut TuiApp, key: KeyEvent) {
    if key.kind != KeyEventKind::Press {
        return;
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.should_quit = true;
        return;
    }

    if app.preview_search_active {
        handle_preview_search_key(app, key);
        return;
    }

    if !matches!(app.modal, ModalState::None) {
        handle_modal_key(app, key);
        return;
    }

    if app.menubar_focused {
        handle_menubar_key(app, key);
        return;
    }

    if app.active_view == ActiveView::Discover {
        if key.code == KeyCode::F(10) && !app.discover.search_focused {
            app.open_menubar();
            return;
        }
        if app.error_drawer_open {
            handle_error_drawer_key(app, key);
            return;
        }
        handle_discover_view_key(app, key);
        return;
    }

    if app.search_active {
        handle_search_key(app, key);
        return;
    }

    if key.code == KeyCode::F(10) {
        app.open_menubar();
        return;
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('p') {
        app.open_command_palette();
        return;
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('g') {
        app.toggle_active_scope();
        return;
    }

    if app.error_drawer_open {
        handle_error_drawer_key(app, key);
        return;
    }

    handle_normal_key(app, key);
}

fn handle_modal_key(app: &mut TuiApp, key: KeyEvent) {
    match &mut app.modal {
        ModalState::None => {}
        ModalState::Help { scroll, max_scroll } => match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') | KeyCode::Enter => {
                app.modal = ModalState::None;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                *scroll = scroll.saturating_add(1).min(*max_scroll);
            }
            KeyCode::Up | KeyCode::Char('k') => {
                *scroll = scroll.saturating_sub(1);
            }
            KeyCode::PageDown | KeyCode::Char('J') => {
                *scroll = scroll.saturating_add(8).min(*max_scroll);
            }
            KeyCode::PageUp | KeyCode::Char('K') => {
                *scroll = scroll.saturating_sub(8);
            }
            KeyCode::Home | KeyCode::Char('g') => *scroll = 0,
            KeyCode::End | KeyCode::Char('G') => *scroll = *max_scroll,
            _ => {}
        },
        ModalState::ConfirmRemove { .. } => match key.code {
            // Safety invariant: ONLY explicit `y` / `Y` confirms destructive removal.
            KeyCode::Char('y') | KeyCode::Char('Y') => app.confirm_remove(),
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {
                app.modal = ModalState::None;
                app.status_is_error = false;
                app.status_message = "Removal cancelled".to_string();
            }
            _ => {}
        },
        ModalState::FullscreenReader { scroll, max_scroll } => match key.code {
            KeyCode::Esc => {
                if !app.preview_search_input.is_empty() {
                    app.clear_preview_search();
                } else {
                    app.preview_scroll = (*scroll).min(app.max_preview_scroll);
                    app.modal = ModalState::None;
                }
            }
            KeyCode::Char('q') | KeyCode::Char('o') => {
                app.preview_scroll = (*scroll).min(app.max_preview_scroll);
                app.modal = ModalState::None;
            }
            KeyCode::Char('/') => {
                app.preview_search_active = true;
            }
            KeyCode::Char('n') => {
                app.jump_preview_match(true);
            }
            KeyCode::Char('N') => {
                app.jump_preview_match(false);
            }
            KeyCode::Char(']') => {
                app.cycle_skill_file(true);
            }
            KeyCode::Char('[') => {
                app.cycle_skill_file(false);
            }
            KeyCode::Char('p') => {
                app.open_file_picker();
            }
            KeyCode::Char('t') => {
                app.open_document_outline();
            }
            KeyCode::Char('y' | 'Y') => {
                app.copy_visible_code_block();
            }
            KeyCode::Down | KeyCode::Char('j') => {
                *scroll = scroll.saturating_add(1).min(*max_scroll);
            }
            KeyCode::Up | KeyCode::Char('k') => {
                *scroll = scroll.saturating_sub(1);
            }
            KeyCode::PageDown | KeyCode::Char('J') | KeyCode::Char(' ') => {
                *scroll = scroll.saturating_add(12).min(*max_scroll);
            }
            KeyCode::PageUp | KeyCode::Char('K') => {
                *scroll = scroll.saturating_sub(12);
            }
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                *scroll = scroll.saturating_add(12).min(*max_scroll);
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                *scroll = scroll.saturating_sub(12);
            }
            KeyCode::Home | KeyCode::Char('g') => *scroll = 0,
            KeyCode::End | KeyCode::Char('G') => *scroll = *max_scroll,
            _ => {}
        },
        ModalState::AddRepo(form) => {
            if form.submitting {
                if key.code == KeyCode::Esc {
                    app.modal = ModalState::None;
                }
                return;
            }

            match key.code {
                KeyCode::Esc => {
                    app.modal = ModalState::None;
                }
                KeyCode::Tab | KeyCode::Down => {
                    form.active_field = form.active_field.next(form.is_edit());
                }
                KeyCode::BackTab | KeyCode::Up => {
                    form.active_field = form.active_field.prev(form.is_edit());
                }
                KeyCode::Enter => {
                    app.submit_add_modal();
                }
                _ => {
                    if form.active_field == AddField::Scope {
                        if matches!(
                            key.code,
                            KeyCode::Char(' ' | 'h' | 'l') | KeyCode::Left | KeyCode::Right
                        ) {
                            form.target_scope = form.target_scope.toggle();
                            form.inline_error = None;
                        }
                    } else if let Some(input) = form.active_input_mut()
                        && apply_text_edit(input, key)
                    {
                        form.inline_error = None;
                    }
                }
            }
        }
        ModalState::InitProject(form) => {
            if form.submitting {
                if key.code == KeyCode::Esc {
                    app.modal = ModalState::None;
                }
                return;
            }

            match key.code {
                KeyCode::Esc => {
                    app.modal = ModalState::None;
                }
                KeyCode::Tab | KeyCode::Down => {
                    form.active_field = form.active_field.next();
                }
                KeyCode::BackTab | KeyCode::Up => {
                    form.active_field = form.active_field.prev();
                }
                KeyCode::Enter => {
                    app.submit_init_modal();
                }
                _ => match form.active_field {
                    InitField::StoreDir => {
                        if apply_text_edit(&mut form.store_dir, key) {
                            form.inline_error = None;
                        }
                    }
                    InitField::LinkDir => {
                        if apply_text_edit(&mut form.link_dir, key) {
                            form.inline_error = None;
                        }
                    }
                    InitField::MiseToggle => {
                        if matches!(
                            key.code,
                            KeyCode::Char(' ' | 'x')
                                | KeyCode::Left
                                | KeyCode::Right
                                | KeyCode::Char('h' | 'l')
                        ) {
                            form.mise = !form.mise;
                            form.inline_error = None;
                        }
                    }
                    InitField::MiseMode => match key.code {
                        KeyCode::Char(' ' | 'l') | KeyCode::Right => {
                            form.cycle_mode(true);
                            form.inline_error = None;
                        }
                        KeyCode::Char('h') | KeyCode::Left => {
                            form.cycle_mode(false);
                            form.inline_error = None;
                        }
                        _ => {}
                    },
                },
            }
        }
        ModalState::FilePicker(picker) => {
            if key.modifiers.contains(KeyModifiers::CONTROL) {
                match key.code {
                    KeyCode::Char('p' | 'k') => {
                        let count = picker.filtered_files(&app.skill_files).len();
                        if count > 0 {
                            picker.selected = (picker.selected + count - 1) % count;
                        }
                        return;
                    }
                    KeyCode::Char('n' | 'j') => {
                        let count = picker.filtered_files(&app.skill_files).len();
                        if count > 0 {
                            picker.selected = (picker.selected + 1) % count;
                        }
                        return;
                    }
                    _ => {}
                }
            }

            match key.code {
                KeyCode::Esc => {
                    app.modal = ModalState::None;
                }
                KeyCode::Up | KeyCode::BackTab => {
                    let count = picker.filtered_files(&app.skill_files).len();
                    if count > 0 {
                        picker.selected = (picker.selected + count - 1) % count;
                    }
                }
                KeyCode::Down | KeyCode::Tab => {
                    let count = picker.filtered_files(&app.skill_files).len();
                    if count > 0 {
                        picker.selected = (picker.selected + 1) % count;
                    }
                }
                KeyCode::Enter => {
                    let filtered = picker.filtered_files(&app.skill_files);
                    if let Some((file_idx, _, _)) =
                        filtered.get(picker.selected).or_else(|| filtered.first())
                    {
                        let chosen = *file_idx;
                        app.modal = ModalState::None;
                        app.select_skill_file(chosen);
                    }
                }
                _ => {
                    if apply_text_edit(&mut picker.query, key) {
                        picker.selected = 0;
                    }
                }
            }
        }
        ModalState::DocumentOutline(outline) => {
            let headings = &app.preview_cache.base_headings;
            if key.modifiers.contains(KeyModifiers::CONTROL) {
                match key.code {
                    KeyCode::Char('p' | 'k') => {
                        let count = outline.filtered_headings(headings).len();
                        if count > 0 {
                            outline.selected = (outline.selected + count - 1) % count;
                        }
                        return;
                    }
                    KeyCode::Char('n' | 'j') => {
                        let count = outline.filtered_headings(headings).len();
                        if count > 0 {
                            outline.selected = (outline.selected + 1) % count;
                        }
                        return;
                    }
                    _ => {}
                }
            }

            match key.code {
                KeyCode::Esc => {
                    let return_to_reader = outline.return_to_reader;
                    if return_to_reader {
                        app.modal = ModalState::FullscreenReader {
                            scroll: app.preview_scroll,
                            max_scroll: app.max_preview_scroll,
                        };
                    } else {
                        app.modal = ModalState::None;
                    }
                }
                KeyCode::Up | KeyCode::BackTab => {
                    let count = outline.filtered_headings(headings).len();
                    if count > 0 {
                        outline.selected = (outline.selected + count - 1) % count;
                    }
                }
                KeyCode::Down | KeyCode::Tab => {
                    let count = outline.filtered_headings(headings).len();
                    if count > 0 {
                        outline.selected = (outline.selected + 1) % count;
                    }
                }
                KeyCode::Enter => {
                    let return_to_reader = outline.return_to_reader;
                    let filtered = outline.filtered_headings(headings);
                    let target = filtered
                        .get(outline.selected)
                        .or_else(|| filtered.first())
                        .map(|(_, h, _)| h.line_idx);
                    if let Some(line_idx) = target {
                        app.jump_to_outline_line(line_idx, return_to_reader);
                    }
                }
                _ => {
                    if apply_text_edit(&mut outline.query, key) {
                        outline.selected = 0;
                    }
                }
            }
        }
        ModalState::CommandPalette(palette) => {
            if key.modifiers.contains(KeyModifiers::CONTROL) {
                match key.code {
                    KeyCode::Char('p' | 'k') => {
                        let count = palette.filtered_actions().len();
                        if count > 0 {
                            palette.selected = (palette.selected + count - 1) % count;
                        }
                        return;
                    }
                    KeyCode::Char('n' | 'j') => {
                        let count = palette.filtered_actions().len();
                        if count > 0 {
                            palette.selected = (palette.selected + 1) % count;
                        }
                        return;
                    }
                    _ => {}
                }
            }

            match key.code {
                KeyCode::Esc => {
                    app.modal = ModalState::None;
                }
                KeyCode::Up | KeyCode::BackTab => {
                    let count = palette.filtered_actions().len();
                    if count > 0 {
                        palette.selected = (palette.selected + count - 1) % count;
                    }
                }
                KeyCode::Down | KeyCode::Tab => {
                    let count = palette.filtered_actions().len();
                    if count > 0 {
                        palette.selected = (palette.selected + 1) % count;
                    }
                }
                KeyCode::Enter => {
                    let filtered = palette.filtered_actions();
                    if let Some((action, _)) =
                        filtered.get(palette.selected).or_else(|| filtered.first())
                    {
                        let chosen = *action;
                        app.execute_palette_action(chosen);
                    }
                }
                _ => {
                    if apply_text_edit(&mut palette.query, key) {
                        palette.selected = 0;
                    }
                }
            }
        }
    }
}

fn handle_search_key(app: &mut TuiApp, key: KeyEvent) {
    match key.code {
        KeyCode::Esc => {
            app.search_input.clear();
            app.search_active = false;
            app.rebuild_entries();
        }
        KeyCode::Enter => {
            app.search_active = false;
        }
        KeyCode::Down => app.move_selection(1),
        KeyCode::Up => app.move_selection(-1),
        KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.move_selection(1);
        }
        KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.move_selection(-1);
        }
        _ => {
            if apply_text_edit(&mut app.search_input, key) {
                app.rebuild_entries();
            }
        }
    }
}

fn handle_preview_search_key(app: &mut TuiApp, key: KeyEvent) {
    match key.code {
        KeyCode::Esc => {
            app.clear_preview_search();
        }
        KeyCode::Enter => {
            app.preview_search_active = false;
        }
        KeyCode::Down => app.jump_preview_match(true),
        KeyCode::Up => app.jump_preview_match(false),
        KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.jump_preview_match(true);
        }
        KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.jump_preview_match(false);
        }
        _ => {
            if apply_text_edit(&mut app.preview_search_input, key) {
                app.preview_match_idx = 0;
                app.preview_search_needs_jump = true;
            }
        }
    }
}

fn handle_error_drawer_key(app: &mut TuiApp, key: KeyEvent) {
    match key.code {
        KeyCode::Esc | KeyCode::Char('e') => {
            app.error_drawer_open = false;
        }
        KeyCode::Tab
        | KeyCode::BackTab
        | KeyCode::Left
        | KeyCode::Right
        | KeyCode::Char('[' | ']' | 'h' | 'l') => {
            app.drawer_tab = app.drawer_tab.toggle();
            app.error_scroll = 0;
        }
        KeyCode::Char('1') => {
            app.drawer_tab = DrawerTab::Diagnostics;
            app.error_scroll = 0;
        }
        KeyCode::Char('2') => {
            app.drawer_tab = DrawerTab::Activity;
            app.error_scroll = 0;
        }
        KeyCode::Char('x') => {
            app.last_error = None;
            app.error_drawer_open = false;
            if app.status_is_error {
                app.status_is_error = false;
                app.status_message = "Error cleared".to_string();
            }
        }
        KeyCode::Char('>' | '+' | '}') => {
            let cur = app
                .drawer_height_rows
                .or_else(|| app.regions.error_drawer.map(|r| r.height))
                .unwrap_or(12);
            let max_h = app.regions.body_area.height.saturating_sub(4).max(6);
            app.drawer_height_rows = Some(cur.saturating_add(2).min(max_h));
        }
        KeyCode::Char('<' | '-' | '{') => {
            let cur = app
                .drawer_height_rows
                .or_else(|| app.regions.error_drawer.map(|r| r.height))
                .unwrap_or(12);
            app.drawer_height_rows = Some(cur.saturating_sub(2).max(6));
        }
        KeyCode::Char('=') => {
            app.drawer_height_rows = None;
        }
        KeyCode::Down | KeyCode::Char('j') => app.scroll_error(1),
        KeyCode::Up | KeyCode::Char('k') => app.scroll_error(-1),
        KeyCode::PageDown | KeyCode::Char('J') => app.scroll_error(8),
        KeyCode::PageUp | KeyCode::Char('K') => app.scroll_error(-8),
        KeyCode::Home | KeyCode::Char('g') => app.error_scroll = 0,
        KeyCode::End | KeyCode::Char('G') => app.error_scroll = app.max_error_scroll,
        KeyCode::Char('q') => app.should_quit = true,
        _ => {}
    }
}

fn handle_normal_key(app: &mut TuiApp, key: KeyEvent) {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('d') => {
                app.scroll_preview(10);
                return;
            }
            KeyCode::Char('u') => {
                app.scroll_preview(-10);
                return;
            }
            _ => {}
        }
    }

    if key.modifiers.contains(KeyModifiers::ALT) {
        match key.code {
            KeyCode::Left | KeyCode::Char('h') => {
                app.adjust_split_ratio(-4);
                return;
            }
            KeyCode::Right | KeyCode::Char('l') => {
                app.adjust_split_ratio(4);
                return;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                app.adjust_skill_details_height(-1);
                return;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                app.adjust_skill_details_height(1);
                return;
            }
            _ => {}
        }
    }

    match key.code {
        KeyCode::Char('q') => app.should_quit = true,
        KeyCode::Esc => {
            if app.focus == PaneFocus::Preview && !app.preview_search_input.is_empty() {
                app.clear_preview_search();
                app.status_is_error = false;
                app.status_message = "Cleared document search".to_string();
            } else if !app.search_input.is_empty() {
                app.search_input.clear();
                app.rebuild_entries();
                app.status_is_error = false;
                app.status_message = "Cleared search filter".to_string();
            } else if !app.preview_search_input.is_empty() {
                app.clear_preview_search();
                app.status_is_error = false;
                app.status_message = "Cleared document search".to_string();
            } else {
                app.should_quit = true;
            }
        }
        KeyCode::Tab | KeyCode::BackTab => {
            app.focus = app.focus.toggle();
        }
        KeyCode::Down | KeyCode::Char('j') => match app.focus {
            PaneFocus::Tree => app.move_selection(1),
            PaneFocus::Preview => app.scroll_preview(1),
        },
        KeyCode::Up | KeyCode::Char('k') => match app.focus {
            PaneFocus::Tree => app.move_selection(-1),
            PaneFocus::Preview => app.scroll_preview(-1),
        },
        KeyCode::Home | KeyCode::Char('g') => match app.focus {
            PaneFocus::Tree => app.select_first(),
            PaneFocus::Preview => app.preview_scroll = 0,
        },
        KeyCode::End | KeyCode::Char('G') => match app.focus {
            PaneFocus::Tree => app.select_last(),
            PaneFocus::Preview => app.preview_scroll = app.max_preview_scroll,
        },
        KeyCode::PageDown | KeyCode::Char('J') => app.scroll_preview(10),
        KeyCode::PageUp | KeyCode::Char('K') => app.scroll_preview(-10),
        KeyCode::Enter => match app.focus {
            PaneFocus::Tree => {
                if !app.toggle_selected_repo_collapse() {
                    app.open_fullscreen_reader();
                }
            }
            PaneFocus::Preview => app.open_fullscreen_reader(),
        },
        KeyCode::Char(' ') => match app.focus {
            PaneFocus::Tree => {
                if !app.toggle_selected_repo_collapse() {
                    app.scroll_preview(10);
                }
            }
            PaneFocus::Preview => app.scroll_preview(10),
        },
        KeyCode::Left | KeyCode::Char('h') => match app.focus {
            PaneFocus::Tree => app.collapse_or_parent(),
            PaneFocus::Preview => app.focus = PaneFocus::Tree,
        },
        KeyCode::Right | KeyCode::Char('l') => match app.focus {
            PaneFocus::Tree => app.expand_or_descend(),
            PaneFocus::Preview => {}
        },
        KeyCode::Char('z') => app.toggle_collapse_all(),
        KeyCode::Char('Z') => app.toggle_expand_all_skills(),
        KeyCode::Char('m') => app.toggle_skill_details_collapse(),
        KeyCode::Char('M') => app.toggle_skill_details_visible(),
        KeyCode::Char('{') => app.adjust_skill_details_height(-1),
        KeyCode::Char('}') => app.adjust_skill_details_height(1),
        KeyCode::Char('<') => app.adjust_split_ratio(-4),
        KeyCode::Char('>') => app.adjust_split_ratio(4),
        KeyCode::Char('=') => app.reset_split_ratio(),
        KeyCode::Char('/') => match app.focus {
            PaneFocus::Tree => {
                app.search_active = true;
            }
            PaneFocus::Preview => {
                app.preview_search_active = true;
            }
        },
        KeyCode::Char('n') if !app.preview_search_input.is_empty() => {
            app.jump_preview_match(true);
        }
        KeyCode::Char('N') if !app.preview_search_input.is_empty() => {
            app.jump_preview_match(false);
        }
        KeyCode::Char('[') => app.cycle_skill_file(false),
        KeyCode::Char(']') => app.cycle_skill_file(true),
        KeyCode::Char('p') => app.open_file_picker(),
        KeyCode::Char('t') => app.open_document_outline(),
        KeyCode::Char(':') => app.open_command_palette(),
        KeyCode::Char('f') => app.cycle_quick_filter(true),
        KeyCode::Char('F') => app.cycle_quick_filter(false),
        KeyCode::Char('1') => app.switch_view(ActiveView::Installed),
        KeyCode::Char('2') => app.open_discover_view(false),
        KeyCode::Char('a') => {
            app.modal = ModalState::AddRepo(Box::new(AddRepoForm::for_scope(app.active_scope)));
        }
        KeyCode::Char('E') => app.open_edit_repo_modal(),
        KeyCode::Char('I') => app.open_init_modal(),
        KeyCode::Char('r') => app.request_refresh(true),
        KeyCode::Char('c') => app.request_refresh(false),
        KeyCode::Char('i') => app.request_install(),
        KeyCode::Char('u') => app.request_update_selected(false),
        KeyCode::Char('U') => app.request_update_selected(true),
        KeyCode::Char('A') => app.request_update_all(false),
        KeyCode::Char('L' | 's') => app.request_link(),
        KeyCode::Char('o') => app.open_fullscreen_reader(),
        KeyCode::Char('O') => app.open_upstream_in_browser(),
        KeyCode::Char('y') => app.copy_selected_path(),
        KeyCode::Char('Y') => app.copy_visible_code_block(),
        KeyCode::Char('v') => app.request_open_in_editor(),
        KeyCode::Char('e') => app.toggle_diagnostics_drawer(),
        KeyCode::Char('d') => {
            if let Some(skill) = app.selected_skill() {
                app.modal = ModalState::ConfirmRemove {
                    repo: skill.repo.clone(),
                    skill: Some(skill.skill.clone()),
                };
            } else if let Some(repo) = app.selected_repo() {
                app.modal = ModalState::ConfirmRemove {
                    repo: repo.repo.clone(),
                    skill: None,
                };
            }
        }
        KeyCode::Char('?') => {
            app.modal = ModalState::Help {
                scroll: 0,
                max_scroll: 0,
            };
        }
        _ => {}
    }
}

/// Applies cursor/text editing keys to a `TextInput`. Returns `true` if `value` changed.
fn apply_text_edit(input: &mut TextInput, key: KeyEvent) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('u') => {
                let changed = !input.is_empty();
                input.clear();
                return changed;
            }
            KeyCode::Char('w') => {
                let before_len = input.value.len();
                input.delete_prev_word();
                return input.value.len() != before_len;
            }
            KeyCode::Char('a') => {
                input.move_home();
                return false;
            }
            KeyCode::Char('e') => {
                input.move_end();
                return false;
            }
            _ => return false,
        }
    }

    match key.code {
        KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::ALT) && !ch.is_control() => {
            input.insert_char(ch);
            true
        }
        KeyCode::Backspace => input.backspace(),
        KeyCode::Delete => input.delete_char(),
        KeyCode::Left => {
            input.move_left();
            false
        }
        KeyCode::Right => {
            input.move_right();
            false
        }
        KeyCode::Home => {
            input.move_home();
            false
        }
        KeyCode::End => {
            input.move_end();
            false
        }
        _ => false,
    }
}

/// Processes mouse wheel scrolling, hover feedback, and pane/widget clicks across all panels and modals.
pub(crate) fn handle_mouse(app: &mut TuiApp, mouse: MouseEvent) {
    let pos = Position::new(mouse.column, mouse.row);

    if !matches!(app.modal, ModalState::None) {
        app.dragging_split = false;
        app.dragging_skill_details = false;
        app.dragging_drawer = false;
        handle_modal_mouse(app, mouse, pos);
        return;
    }

    if handle_menubar_mouse(app, mouse, pos) {
        return;
    }

    if app.active_view == ActiveView::Discover && !app.error_drawer_open {
        handle_discover_view_mouse(app, mouse, pos);
        return;
    }

    if app.dragging_split {
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                app.set_split_from_pointer(pos.x, pos.y);
                return;
            }
            MouseEventKind::Up(MouseButton::Left) => {
                app.dragging_split = false;
                return;
            }
            _ => {
                app.dragging_split = false;
            }
        }
    }

    if app.dragging_skill_details {
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                app.set_skill_details_height_from_pointer(pos.y);
                return;
            }
            MouseEventKind::Up(MouseButton::Left) => {
                app.dragging_skill_details = false;
                return;
            }
            _ => {
                app.dragging_skill_details = false;
            }
        }
    }

    if app.dragging_drawer {
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                app.set_drawer_height_from_pointer(pos.y);
                return;
            }
            MouseEventKind::Up(MouseButton::Left) => {
                app.dragging_drawer = false;
                return;
            }
            _ => {
                app.dragging_drawer = false;
            }
        }
    }

    if app.error_drawer_open
        && let Some(drawer) = app.regions.error_drawer
        && rect_contains(drawer, pos)
    {
        match mouse.kind {
            MouseEventKind::ScrollDown => app.scroll_error(2),
            MouseEventKind::ScrollUp => app.scroll_error(-2),
            MouseEventKind::Moved => {
                app.clear_hover();
                let tab_hit = app
                    .regions
                    .drawer_tabs
                    .iter()
                    .find(|(rect, _)| rect_contains(*rect, pos))
                    .map(|(_, tab)| *tab);
                app.hovered_drawer_tab = tab_hit;
                if tab_hit.is_none()
                    && app
                        .regions
                        .drawer_resize_handle
                        .is_some_and(|r| rect_contains(r, pos))
                {
                    app.hovered_pane = Some(HoveredPane::DrawerResizeHandle);
                } else {
                    app.hovered_pane = Some(HoveredPane::Drawer);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some((_, tab)) = app
                    .regions
                    .drawer_tabs
                    .iter()
                    .find(|(rect, _)| rect_contains(*rect, pos))
                    .copied()
                {
                    app.drawer_tab = tab;
                    app.error_scroll = 0;
                } else if app
                    .regions
                    .drawer_resize_handle
                    .is_some_and(|r| rect_contains(r, pos))
                {
                    app.dragging_drawer = true;
                    app.hovered_pane = Some(HoveredPane::DrawerResizeHandle);
                }
            }
            MouseEventKind::Down(MouseButton::Right)
                if app
                    .regions
                    .drawer_resize_handle
                    .is_some_and(|r| rect_contains(r, pos)) =>
            {
                app.drawer_height_rows = None;
            }
            _ => {}
        }
        return;
    }

    match mouse.kind {
        MouseEventKind::ScrollDown => {
            if app
                .regions
                .skill_details_outer
                .is_some_and(|r| rect_contains(r, pos))
                && app.max_skill_details_scroll > 0
            {
                app.scroll_skill_details(2);
            } else if rect_contains(app.regions.detail_outer, pos)
                || rect_contains(app.regions.preview_outer, pos)
            {
                app.scroll_preview(3);
            } else if rect_contains(app.regions.tree_outer, pos) {
                app.move_selection(1);
            } else {
                match app.focus {
                    PaneFocus::Tree => app.move_selection(1),
                    PaneFocus::Preview => app.scroll_preview(3),
                }
            }
        }
        MouseEventKind::ScrollUp => {
            if app
                .regions
                .skill_details_outer
                .is_some_and(|r| rect_contains(r, pos))
                && app.max_skill_details_scroll > 0
            {
                app.scroll_skill_details(-2);
            } else if rect_contains(app.regions.detail_outer, pos)
                || rect_contains(app.regions.preview_outer, pos)
            {
                app.scroll_preview(-3);
            } else if rect_contains(app.regions.tree_outer, pos) {
                app.move_selection(-1);
            } else {
                match app.focus {
                    PaneFocus::Tree => app.move_selection(-1),
                    PaneFocus::Preview => app.scroll_preview(-3),
                }
            }
        }
        MouseEventKind::Down(MouseButton::Right)
            if rect_contains(app.regions.split_handle, pos) =>
        {
            app.reset_split_ratio();
        }
        MouseEventKind::Down(MouseButton::Right)
            if app
                .regions
                .skill_details_split_handle
                .is_some_and(|r| rect_contains(r, pos)) =>
        {
            app.reset_skill_details_height();
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some((_, action)) = app
                .regions
                .header_buttons
                .iter()
                .find(|(r, _)| rect_contains(*r, pos))
                .copied()
            {
                app.execute_header_action(action);
                return;
            }
            if let Some((_, filter)) = app
                .regions
                .filter_buttons
                .iter()
                .find(|(r, _)| rect_contains(*r, pos))
                .copied()
            {
                app.focus = PaneFocus::Tree;
                app.set_quick_filter(filter);
                return;
            }
            if let Some((_, ctrl)) = app
                .regions
                .skill_details_controls
                .iter()
                .find(|(r, _)| rect_contains(*r, pos))
                .copied()
            {
                app.execute_skill_details_control(ctrl);
                return;
            }
            if rect_contains(app.regions.split_handle, pos) {
                let now = Instant::now();
                if app
                    .last_split_click
                    .is_some_and(|prev| now.duration_since(prev) <= Duration::from_millis(400))
                {
                    app.reset_split_ratio();
                    app.last_split_click = None;
                } else {
                    app.dragging_split = true;
                    app.hovered_pane = Some(HoveredPane::SplitHandle);
                    app.last_split_click = Some(now);
                }
                return;
            }
            if app
                .regions
                .skill_details_split_handle
                .is_some_and(|r| rect_contains(r, pos))
            {
                let now = Instant::now();
                if app
                    .last_skill_details_split_click
                    .is_some_and(|prev| now.duration_since(prev) <= Duration::from_millis(400))
                {
                    app.reset_skill_details_height();
                    app.last_skill_details_split_click = None;
                } else {
                    app.dragging_skill_details = true;
                    app.hovered_pane = Some(HoveredPane::SkillDetailsSplitHandle);
                    app.last_skill_details_split_click = Some(now);
                }
                return;
            }
            if let Some((_, file_idx)) = app
                .regions
                .file_tab_buttons
                .iter()
                .find(|(r, _)| rect_contains(*r, pos))
                .copied()
            {
                app.focus = PaneFocus::Preview;
                app.select_skill_file(file_idx);
                return;
            }
            if let Some(btn) = app
                .regions
                .inline_buttons
                .iter()
                .find(|b| rect_contains(b.rect, pos))
                .cloned()
            {
                app.execute_inline_action(btn.action);
                return;
            }
            if let Some((_, action)) = app
                .regions
                .link_targets
                .iter()
                .find(|(r, _)| rect_contains(*r, pos))
                .cloned()
            {
                app.execute_inline_action(action);
                return;
            }
            if let Some((_, repo_name, skill_name)) = app
                .regions
                .repo_skill_rows
                .iter()
                .find(|(r, _, _)| rect_contains(*r, pos))
                .cloned()
            {
                app.select_skill_by_name(&repo_name, &skill_name);
                return;
            }
            if let Some(btn) = app
                .regions
                .footer_buttons
                .iter()
                .find(|b| rect_contains(b.rect, pos))
                .copied()
            {
                app.execute_footer_action(btn.action);
                return;
            }
            if app.search_active {
                app.search_active = false;
            }
            if app.preview_search_active {
                app.preview_search_active = false;
            }
            if rect_contains(app.regions.status_row, pos) {
                app.toggle_diagnostics_drawer();
                return;
            }
            if app.error_drawer_open {
                app.error_drawer_open = false;
            }

            if rect_contains(app.regions.tree_list_inner, pos) {
                app.focus = PaneFocus::Tree;
                let rel_row = usize::from(pos.y.saturating_sub(app.regions.tree_list_inner.y));
                let mapped = if app.regions.tree_row_entries.is_empty() {
                    let fallback = app.list_state.offset().saturating_add(rel_row);
                    (fallback < app.entries.len()).then_some(fallback)
                } else {
                    app.regions.tree_row_entries.get(rel_row).copied().flatten()
                };
                if let Some(target_idx) = mapped
                    && target_idx < app.entries.len()
                {
                    let already_selected = app.list_state.selected() == Some(target_idx);
                    let chevron_click = pos.x <= app.regions.tree_list_inner.x.saturating_add(7);
                    app.select_index(target_idx);
                    let is_foldable = match app.selected_entry() {
                        Some(TreeEntry::Repo { .. }) => true,
                        Some(TreeEntry::Skill { file_count, .. }) => *file_count >= 1,
                        _ => false,
                    };
                    if (already_selected || chevron_click) && is_foldable {
                        app.toggle_selected_repo_collapse();
                    }
                }
            } else if rect_contains(app.regions.tree_outer, pos) {
                app.focus = PaneFocus::Tree;
            } else if rect_contains(app.regions.detail_outer, pos) {
                app.focus = PaneFocus::Preview;
            }
        }
        MouseEventKind::Moved => {
            app.hovered_drawer_tab = None;
            app.hovered_modal_target = None;
            app.hovered_header_button = app
                .regions
                .header_buttons
                .iter()
                .position(|(r, _)| rect_contains(*r, pos));
            app.hovered_footer_button = app
                .regions
                .footer_buttons
                .iter()
                .position(|b| rect_contains(b.rect, pos));
            app.hovered_inline_button = app
                .regions
                .inline_buttons
                .iter()
                .position(|b| rect_contains(b.rect, pos));
            app.hovered_link_target = app
                .regions
                .link_targets
                .iter()
                .position(|(r, _)| rect_contains(*r, pos));
            app.hovered_skill_details_control = app
                .regions
                .skill_details_controls
                .iter()
                .position(|(r, _)| rect_contains(*r, pos));
            app.hovered_filter_button = app
                .regions
                .filter_buttons
                .iter()
                .find(|(r, _)| rect_contains(*r, pos))
                .map(|(_, f)| *f);
            app.hovered_file_tab = app
                .regions
                .file_tab_buttons
                .iter()
                .find(|(r, _)| rect_contains(*r, pos))
                .map(|(_, idx)| *idx);
            app.hovered_repo_skill_row = app
                .regions
                .repo_skill_rows
                .iter()
                .position(|(r, _, _)| rect_contains(*r, pos));
            app.hovered_status_row = rect_contains(app.regions.status_row, pos);
            let on_split = app.hovered_filter_button.is_none()
                && app.hovered_inline_button.is_none()
                && app.hovered_skill_details_control.is_none()
                && rect_contains(app.regions.split_handle, pos);
            let on_skill_details_split = !on_split
                && app.hovered_inline_button.is_none()
                && app.hovered_skill_details_control.is_none()
                && app
                    .regions
                    .skill_details_split_handle
                    .is_some_and(|r| rect_contains(r, pos));
            app.hovered_tree_row = if !on_split && rect_contains(app.regions.tree_list_inner, pos) {
                let rel_row = usize::from(pos.y.saturating_sub(app.regions.tree_list_inner.y));
                if app.regions.tree_row_entries.is_empty() {
                    let target_idx = app.list_state.offset().saturating_add(rel_row);
                    (target_idx < app.entries.len()).then_some(target_idx)
                } else {
                    app.regions.tree_row_entries.get(rel_row).copied().flatten()
                }
            } else {
                None
            };
            app.hovered_pane = if on_split {
                Some(HoveredPane::SplitHandle)
            } else if on_skill_details_split {
                Some(HoveredPane::SkillDetailsSplitHandle)
            } else if app.hovered_status_row {
                Some(HoveredPane::StatusRow)
            } else if rect_contains(app.regions.tree_outer, pos) {
                Some(HoveredPane::Tree)
            } else if app
                .regions
                .skill_details_outer
                .is_some_and(|r| rect_contains(r, pos))
            {
                Some(HoveredPane::SkillDetails)
            } else if rect_contains(app.regions.detail_outer, pos)
                || rect_contains(app.regions.preview_outer, pos)
            {
                Some(HoveredPane::Inspector)
            } else {
                None
            };
            if !on_split
                && !on_skill_details_split
                && !app.search_active
                && !app.preview_search_active
            {
                if rect_contains(app.regions.tree_outer, pos) {
                    app.focus = PaneFocus::Tree;
                } else if rect_contains(app.regions.detail_outer, pos)
                    || rect_contains(app.regions.preview_outer, pos)
                {
                    app.focus = PaneFocus::Preview;
                }
            }
        }
        _ => {}
    }
}

fn handle_modal_mouse(app: &mut TuiApp, mouse: MouseEvent, pos: Position) {
    match mouse.kind {
        MouseEventKind::Moved => {
            app.clear_hover();
            if app
                .regions
                .modal_outer
                .is_some_and(|r| rect_contains(r, pos))
            {
                app.hovered_pane = Some(HoveredPane::Modal);
            }
            let hit_idx = app
                .regions
                .modal_targets
                .iter()
                .position(|t| rect_contains(t.rect, pos));
            app.hovered_modal_target = hit_idx;
            if let (Some(hit), ModalState::CommandPalette(palette)) = (hit_idx, &mut app.modal)
                && let Some(ModalHitAction::PaletteExecute { index, .. }) =
                    app.regions.modal_targets.get(hit).map(|t| &t.action)
            {
                let count = palette.filtered_actions().len();
                if *index < count {
                    palette.selected = *index;
                }
            }
            if let (Some(hit), ModalState::FilePicker(picker)) = (hit_idx, &mut app.modal)
                && let Some(ModalHitAction::PickFile { index, .. }) =
                    app.regions.modal_targets.get(hit).map(|t| &t.action)
            {
                let count = picker.filtered_files(&app.skill_files).len();
                if *index < count {
                    picker.selected = *index;
                }
            }
            if let (Some(hit), ModalState::DocumentOutline(outline)) = (hit_idx, &mut app.modal)
                && let Some(ModalHitAction::JumpHeading { index, .. }) =
                    app.regions.modal_targets.get(hit).map(|t| &t.action)
            {
                let count = outline
                    .filtered_headings(&app.preview_cache.base_headings)
                    .len();
                if *index < count {
                    outline.selected = *index;
                }
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some(target) = app
                .regions
                .modal_targets
                .iter()
                .find(|t| rect_contains(t.rect, pos))
                .cloned()
            {
                app.execute_modal_hit(target.action);
            } else if let Some(outer) = app.regions.modal_outer
                && !rect_contains(outer, pos)
            {
                app.execute_modal_hit(ModalHitAction::CloseModal);
            }
        }
        MouseEventKind::ScrollDown => match &mut app.modal {
            ModalState::FullscreenReader { scroll, max_scroll } => {
                *scroll = scroll.saturating_add(3).min(*max_scroll);
            }
            ModalState::Help { scroll, max_scroll } => {
                *scroll = scroll.saturating_add(2).min(*max_scroll);
            }
            ModalState::CommandPalette(palette) => {
                let count = palette.filtered_actions().len();
                if count > 0 {
                    palette.selected = (palette.selected + 1) % count;
                }
            }
            ModalState::FilePicker(picker) => {
                let count = picker.filtered_files(&app.skill_files).len();
                if count > 0 {
                    picker.selected = (picker.selected + 1) % count;
                }
            }
            ModalState::DocumentOutline(outline) => {
                let count = outline
                    .filtered_headings(&app.preview_cache.base_headings)
                    .len();
                if count > 0 {
                    outline.selected = (outline.selected + 1) % count;
                }
            }
            _ => {}
        },
        MouseEventKind::ScrollUp => match &mut app.modal {
            ModalState::FullscreenReader { scroll, .. } => {
                *scroll = scroll.saturating_sub(3);
            }
            ModalState::Help { scroll, .. } => {
                *scroll = scroll.saturating_sub(2);
            }
            ModalState::CommandPalette(palette) => {
                let count = palette.filtered_actions().len();
                if count > 0 {
                    palette.selected = (palette.selected + count - 1) % count;
                }
            }
            ModalState::FilePicker(picker) => {
                let count = picker.filtered_files(&app.skill_files).len();
                if count > 0 {
                    picker.selected = (picker.selected + count - 1) % count;
                }
            }
            ModalState::DocumentOutline(outline) => {
                let count = outline
                    .filtered_headings(&app.preview_cache.base_headings)
                    .len();
                if count > 0 {
                    outline.selected = (outline.selected + count - 1) % count;
                }
            }
            _ => {}
        },
        _ => {}
    }
}

fn handle_menubar_key(app: &mut TuiApp, key: KeyEvent) {
    if matches!(key.code, KeyCode::Esc | KeyCode::F(10)) {
        app.close_menubar();
        return;
    }
    let ev = Event::Key(key);
    match rat_menu::menubar::handle_events(&mut app.menubar, true, &ev) {
        MenuOutcome::Activated(idx) => app.execute_menubar_top(idx),
        MenuOutcome::MenuActivated(menu_idx, item_idx) => {
            app.execute_menubar_submenu(menu_idx, item_idx);
        }
        MenuOutcome::Hide => app.close_menubar(),
        MenuOutcome::Selected(_)
        | MenuOutcome::MenuSelected(_, _)
        | MenuOutcome::Changed
        | MenuOutcome::Unchanged
        | MenuOutcome::Continue => {}
    }
}

fn handle_menubar_mouse(app: &mut TuiApp, mouse: MouseEvent, pos: Position) -> bool {
    let in_bar = rect_contains(app.menubar.area, pos);
    let in_popup = app.menubar.popup_active() && rect_contains(app.menubar.popup.popup.area, pos);

    if !in_bar && !in_popup {
        if app.menubar_focused && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
            app.close_menubar();
            return true;
        }
        return false;
    }

    if matches!(mouse.kind, MouseEventKind::Moved) {
        app.clear_hover();
        if in_bar {
            let hovered = app
                .menubar
                .bar
                .item_areas
                .iter()
                .position(|r| rect_contains(*r, pos));
            app.hovered_menubar_item = hovered;
            // Smooth desktop-style menu switching: when a dropdown is open, hovering another
            // dropdown menu item automatically switches the open dropdown.
            if app.menubar_focused
                && app.menubar.popup_active()
                && let Some(idx) = hovered
                && app.menubar.submenu.get(idx).copied().unwrap_or(false)
                && app.menubar.bar.selected() != Some(idx)
            {
                app.menubar.bar.select(Some(idx));
                app.menubar.popup.select(Some(0));
            }
        } else if in_popup
            && let Some(sub_idx) = app
                .menubar
                .popup
                .item_areas
                .iter()
                .position(|r| rect_contains(*r, pos))
        {
            app.menubar.popup.select(Some(sub_idx));
        }
        return true;
    }

    let ev = Event::Mouse(mouse);
    match rat_menu::menubar::handle_events(&mut app.menubar, app.menubar_focused, &ev) {
        MenuOutcome::MenuActivated(menu_idx, item_idx) => {
            app.execute_menubar_submenu(menu_idx, item_idx);
            true
        }
        MenuOutcome::Activated(idx) => {
            app.execute_menubar_top(idx);
            true
        }
        MenuOutcome::Selected(idx) => {
            if app.menubar.submenu.get(idx).copied().unwrap_or(false) {
                app.menubar_focused = true;
            } else {
                app.execute_menubar_top(idx);
            }
            true
        }
        MenuOutcome::Hide => {
            app.close_menubar();
            true
        }
        MenuOutcome::MenuSelected(_, _) | MenuOutcome::Changed | MenuOutcome::Unchanged => true,
        MenuOutcome::Continue => in_bar || in_popup,
    }
}

fn handle_discover_view_key(app: &mut TuiApp, key: KeyEvent) {
    if app.discover.search_focused {
        handle_discover_search_key(app, key);
        return;
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('p') => {
                app.open_command_palette();
                return;
            }
            KeyCode::Char('g') => {
                app.discover_toggle_target_scope();
                return;
            }
            KeyCode::Char('d') => {
                app.discover_scroll_preview(8);
                return;
            }
            KeyCode::Char('u') => {
                app.discover_scroll_preview(-8);
                return;
            }
            _ => {}
        }
    }

    match key.code {
        KeyCode::Char('1') => app.switch_view(ActiveView::Installed),
        KeyCode::Char('2') => {}
        KeyCode::Char('q') => app.should_quit = true,
        KeyCode::Esc => {
            if !app.discover.query.is_empty() {
                app.discover_clear_query();
            } else {
                app.switch_view(ActiveView::Installed);
            }
        }
        KeyCode::Char('/' | 's') => {
            app.discover.search_focused = true;
        }
        KeyCode::Down | KeyCode::Char('j') => app.discover_move_selection(1),
        KeyCode::Up | KeyCode::Char('k') => app.discover_move_selection(-1),
        KeyCode::Home | KeyCode::Char('g') => app.discover_select_index(0),
        KeyCode::End | KeyCode::Char('G') if !app.discover.results.is_empty() => {
            app.discover_select_index(app.discover.results.len() - 1);
        }
        KeyCode::PageDown | KeyCode::Char('J' | ' ') => app.discover_scroll_preview(8),
        KeyCode::PageUp | KeyCode::Char('K') => app.discover_scroll_preview(-8),
        KeyCode::Char('f') => app.discover_cycle_feed(),
        KeyCode::Char('S') => app.discover_toggle_target_scope(),
        KeyCode::Tab | KeyCode::Char('t') => app.discover_cycle_source(true),
        KeyCode::BackTab => app.discover_cycle_source(false),
        KeyCode::Char('i') => app.discover_install_selected(),
        KeyCode::Char('a') => app.discover_customize_selected(),
        KeyCode::Char('o' | 'O') => app.discover_open_selected_url(),
        KeyCode::Char('e') => app.toggle_diagnostics_drawer(),
        KeyCode::Char(':') => app.open_command_palette(),
        KeyCode::Char('?') => {
            app.modal = ModalState::Help {
                scroll: 0,
                max_scroll: 0,
            };
        }
        KeyCode::Enter => {
            if app.offline_mode {
                app.discover_go_online();
            } else if app.discover.results.is_empty() || app.discover.is_query_dirty() {
                app.discover_trigger_search_now();
            } else {
                app.discover_install_selected();
            }
        }
        _ => {}
    }
}

fn handle_discover_search_key(app: &mut TuiApp, key: KeyEvent) {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('n') => {
                app.discover_move_selection(1);
                return;
            }
            KeyCode::Char('p') => {
                app.discover_move_selection(-1);
                return;
            }
            KeyCode::Char('j' | 'd') => {
                app.discover_scroll_preview(6);
                return;
            }
            KeyCode::Char('k') => {
                app.discover_scroll_preview(-6);
                return;
            }
            KeyCode::Char('i') => {
                app.discover_install_selected();
                return;
            }
            KeyCode::Char('t') => {
                app.discover_customize_selected();
                return;
            }
            KeyCode::Char('f') => {
                app.discover_cycle_feed();
                return;
            }
            KeyCode::Char('g') => {
                app.discover_toggle_target_scope();
                return;
            }
            KeyCode::Char('o') => {
                app.discover_open_selected_url();
                return;
            }
            _ => {}
        }
    }

    match key.code {
        KeyCode::Esc => {
            app.discover.search_focused = false;
        }
        KeyCode::Tab => app.discover_cycle_source(true),
        KeyCode::BackTab => app.discover_cycle_source(false),
        KeyCode::Down => app.discover_move_selection(1),
        KeyCode::Up => app.discover_move_selection(-1),
        KeyCode::PageDown => app.discover_scroll_preview(8),
        KeyCode::PageUp => app.discover_scroll_preview(-8),
        KeyCode::Enter => {
            if app.offline_mode {
                app.discover_go_online();
            } else if app.discover.pending_search_at.is_some()
                || app.discover.is_query_dirty()
                || app.discover.results.is_empty()
            {
                app.discover_trigger_search_now();
            }
            app.discover.search_focused = false;
        }
        _ => {
            if apply_text_edit(&mut app.discover.query, key) {
                app.discover_schedule_search();
            }
        }
    }
}

fn handle_discover_view_mouse(app: &mut TuiApp, mouse: MouseEvent, pos: Position) {
    match mouse.kind {
        MouseEventKind::Moved => {
            app.clear_hover();
            app.hovered_header_button = app
                .regions
                .header_buttons
                .iter()
                .position(|(r, _)| rect_contains(*r, pos));
            app.hovered_footer_button = app
                .regions
                .footer_buttons
                .iter()
                .position(|b| rect_contains(b.rect, pos));
            app.hovered_status_row = rect_contains(app.regions.status_row, pos);
            app.hovered_discover_target = app
                .regions
                .discover_targets
                .iter()
                .position(|t| rect_contains(t.rect, pos));
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some((_, action)) = app
                .regions
                .header_buttons
                .iter()
                .find(|(r, _)| rect_contains(*r, pos))
                .copied()
            {
                app.execute_header_action(action);
                return;
            }
            if let Some(btn) = app
                .regions
                .footer_buttons
                .iter()
                .find(|b| rect_contains(b.rect, pos))
                .copied()
            {
                app.execute_footer_action(btn.action);
                return;
            }
            if rect_contains(app.regions.status_row, pos) {
                app.toggle_diagnostics_drawer();
                return;
            }
            if let Some(target) = app
                .regions
                .discover_targets
                .iter()
                .find(|t| rect_contains(t.rect, pos))
                .cloned()
            {
                app.execute_discover_hit(target.action);
            } else {
                app.discover.search_focused = false;
            }
        }
        MouseEventKind::ScrollDown => {
            if rect_contains(app.discover.preview_pane_rect, pos) {
                app.discover_scroll_preview(3);
            } else {
                app.discover_move_selection(1);
            }
        }
        MouseEventKind::ScrollUp => {
            if rect_contains(app.discover.preview_pane_rect, pos) {
                app.discover_scroll_preview(-3);
            } else {
                app.discover_move_selection(-1);
            }
        }
        _ => {}
    }
}

fn rect_contains(rect: Rect, pos: Position) -> bool {
    rect.width > 0
        && rect.height > 0
        && pos.x >= rect.x
        && pos.x < rect.x.saturating_add(rect.width)
        && pos.y >= rect.y
        && pos.y < rect.y.saturating_add(rect.height)
}
