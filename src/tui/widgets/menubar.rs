use rat_menu::menubar::{Menubar, MenubarLine, MenubarPopup, MenubarState};
use rat_menu::{MenuBuilder, MenuStructure, MenuStyle};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, StatefulWidget, Widget};

use crate::tui::app::{ActiveView, TuiApp};
use crate::tui::markdown::display_width;
use crate::tui::theme::Theme;

/// Dynamic menu structure reflecting the active top-level view (`Installed` vs `Discover`)
/// while providing classic dropdown submenus (`Repo ▾`, `Sync ▾`, `View ▾`, `Help ▾`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct SkillsMenuStructure {
    pub(crate) active_view: ActiveView,
}

impl MenuStructure<'static> for SkillsMenuStructure {
    fn menus(&'static self, menu: &mut MenuBuilder<'static>) {
        let installed_label = if self.active_view == ActiveView::Installed {
            " ▸ 1 _Installed "
        } else {
            " 1 _Installed "
        };
        let discover_label = if self.active_view == ActiveView::Discover {
            " ▸ 2 _Discover "
        } else {
            " 2 _Discover "
        };
        menu.item_parsed(installed_label)
            .item_parsed(discover_label)
            .item_parsed(" _Repo ▾ ")
            .item_parsed(" _Sync ▾ ")
            .item_parsed(" _View ▾ ")
            .item_parsed(" _Help ▾ ");
    }

    fn submenu(&'static self, n: usize, submenu: &mut MenuBuilder<'static>) {
        match n {
            // Repo
            2 => {
                submenu
                    .item_parsed("_Add repository...|a")
                    .item_parsed("_Edit selected...|E")
                    .item_parsed("_Init project...|I")
                    .item_parsed("\\___")
                    .item_parsed("_Remove selected...|d");
            }
            // Sync
            3 => {
                submenu
                    .item_parsed("_Install locked skills|i")
                    .item_parsed("_Update selected|u")
                    .item_parsed("Update _all|A")
                    .item_parsed("_Force-update selected|U")
                    .item_parsed("\\___")
                    .item_parsed("Sync _links|L")
                    .item_parsed("_Check upstream|c")
                    .item_parsed("Refresh _offline|r");
            }
            // View
            4 => {
                submenu
                    .item_parsed("_Command Palette|:")
                    .item_parsed("_Switch Scope (Project/Global)|^G")
                    .item_parsed("Toggle _Diagnostics|e")
                    .item_parsed("Cycle _Filter|f")
                    .item_parsed("\\___")
                    .item_parsed("Fold/Expand _Repos|z")
                    .item_parsed("Expand _Skill Files|Z")
                    .item_parsed("Toggle Skill _Details|m")
                    .item_parsed("_Reset Split|=");
            }
            // Help
            5 => {
                submenu
                    .item_parsed("_Keyboard Shortcuts|?")
                    .item_parsed("\\___")
                    .item_parsed("_Quit|q");
            }
            _ => {}
        }
    }

    fn has_submenu(&'static self, n: usize) -> bool {
        matches!(n, 2..=5)
    }
}

static MENU_INSTALLED: SkillsMenuStructure = SkillsMenuStructure {
    active_view: ActiveView::Installed,
};

static MENU_DISCOVER: SkillsMenuStructure = SkillsMenuStructure {
    active_view: ActiveView::Discover,
};

pub(crate) fn menu_structure_for(active_view: ActiveView) -> &'static SkillsMenuStructure {
    match active_view {
        ActiveView::Installed => &MENU_INSTALLED,
        ActiveView::Discover => &MENU_DISCOVER,
    }
}

pub(crate) fn build_menubar_widgets(
    active_view: ActiveView,
    boundary: Rect,
    theme: Theme,
) -> (MenubarLine<'static>, MenubarPopup<'static>) {
    let structure = menu_structure_for(active_view);
    let bar_surface = theme.menubar_surface();
    let title = Line::from(vec![
        Span::styled(" ◆ skills ", bar_surface.patch(theme.brand())),
        Span::styled("│", bar_surface.patch(theme.chrome())),
    ]);

    let popup_block = Block::default()
        .borders(Borders::ALL)
        .border_type(theme.pane_border_type(true))
        .border_style(theme.modal_border())
        .style(theme.card_surface());

    let popup_surface = if theme.no_color {
        theme.surface_text(false)
    } else {
        theme.card_surface().patch(theme.surface_text(true))
    };
    let highlight = if theme.no_color {
        theme.bold().add_modifier(Modifier::UNDERLINED)
    } else {
        theme.accent_bold().add_modifier(Modifier::UNDERLINED)
    };

    let styles = MenuStyle {
        style: bar_surface,
        title: Some(bar_surface.patch(theme.brand())),
        highlight: Some(bar_surface.patch(highlight)),
        right: Some(theme.menubar_hint()),
        focus: Some(theme.menubar_active_tab()),
        disabled: Some(theme.menubar_hint()),
        popup_style: Some(popup_surface),
        popup_block: Some(popup_block),
        popup_border: Some(theme.modal_border()),
        popup_highlight: Some(highlight),
        popup_right: Some(theme.key_hint()),
        popup_focus: Some(theme.menubar_active_tab()),
        popup_separator: Some(theme.chrome()),
        popup_disabled: Some(theme.muted()),
        ..Default::default()
    };

    Menubar::new(structure)
        .title(title)
        .popup_boundary(boundary)
        .styles(styles)
        .into_widgets()
}

/// Renders the top menu bar line and overlays active-view pill styling, hover highlight,
/// visual divider between Views and Dropdown Menus, and the right-aligned `F10 Menu` cue.
pub(crate) fn render_menubar_line(
    menu_line: MenubarLine<'static>,
    area: Rect,
    buf: &mut Buffer,
    app: &mut TuiApp,
) {
    let theme = app.theme;
    let active_view = app.active_view;
    let hovered_item = app.hovered_menubar_item;
    let menubar_focused = app.menubar_focused;
    let state: &mut MenubarState = &mut app.menubar;
    menu_line.render(area, buf, state);

    let active_idx = match active_view {
        ActiveView::Installed => 0usize,
        ActiveView::Discover => 1usize,
    };

    // Paint active view pill when the menubar itself isn't focusing another item.
    if (!menubar_focused || state.bar.selected() == Some(active_idx))
        && let Some(&rect) = state.bar.item_areas.get(active_idx)
    {
        paint_rect_style(rect, area, buf, theme.menubar_active_tab());
    }

    // Paint subtle hover lift on any hovered menu item.
    if let Some(h_idx) = hovered_item
        && state.bar.selected() != Some(h_idx)
        && h_idx != active_idx
        && let Some(&rect) = state.bar.item_areas.get(h_idx)
    {
        paint_rect_style(rect, area, buf, theme.tab_hover());
    }

    // Visual vertical divider in the 1-cell gap between Views (`Discover`) and Dropdown Menus (`Repo ▾`).
    if let (Some(disc_rect), Some(repo_rect)) =
        (state.bar.item_areas.get(1), state.bar.item_areas.get(2))
        && repo_rect.x > disc_rect.right()
    {
        let sep_x = disc_rect.right();
        if sep_x < area.right() && area.y < buf.area.bottom() {
            buf[(sep_x, area.y)]
                .set_symbol("│")
                .set_style(theme.menubar_surface().patch(theme.chrome()));
        }
    }

    // Right-aligned `F10 Menu` cue when space permits without colliding with menu items.
    let last_right = state
        .bar
        .item_areas
        .last()
        .map_or(area.x, |r| r.x.saturating_add(r.width));
    let hint_label = if menubar_focused {
        " Esc Close "
    } else {
        " F10 Menu "
    };
    let hint_w = u16::try_from(display_width(hint_label)).unwrap_or(0);
    if hint_w > 0 && area.right().saturating_sub(last_right) >= hint_w + 2 {
        let hx = area.right().saturating_sub(hint_w);
        let hint_style = if menubar_focused {
            theme.menubar_active_tab()
        } else {
            theme.menubar_hint()
        };
        Paragraph::new(Line::from(Span::styled(hint_label, hint_style)))
            .render(Rect::new(hx, area.y, hint_w, 1), buf);
    }
}

fn paint_rect_style(rect: Rect, bounds: Rect, buf: &mut Buffer, style: ratatui::style::Style) {
    let clamped = rect.intersection(bounds);
    for y in clamped.y..clamped.bottom() {
        for x in clamped.x..clamped.right() {
            buf[(x, y)].set_style(style);
        }
    }
}
