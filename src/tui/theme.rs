use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use ratatui::widgets::BorderType;
use ratatui_markdown::theme::{CodeColors, Generation, RichTextTheme};
use tui_shimmer::shimmer_spans_with_style_at_phase;

// Ultra-minimal Linear / Vercel monochrome palette:
// - True neutral grayscale chrome (zero blue/purple cast, zero loud colored borders).
// - Zero opaque background blocks at rest (`Color::Reset` everywhere).
// - Single restrained slate-blue accent reserved strictly for active markers, brand, and links.
// - Quiet, desaturated semantic colors calibrated for both dark and light terminals.
const NEUTRAL_BORDER: Color = Color::Rgb(82, 82, 88);
const NEUTRAL_BORDER_FOCUS: Color = Color::Rgb(152, 152, 160);
const NEUTRAL_MUTED: Color = Color::Rgb(128, 128, 136);
const SCRIM_FG: Color = Color::Rgb(92, 92, 98);

const ACCENT: Color = Color::Rgb(124, 158, 210);
const ACCENT_SUBTLE: Color = Color::Rgb(110, 140, 188);

const OK: Color = Color::Rgb(94, 158, 122);
const WARN: Color = Color::Rgb(196, 152, 82);
const ERROR: Color = Color::Rgb(198, 102, 108);

// Restrained mid-luminance syntax accents (for code blocks on native `Color::Reset` bg).
const SYNTAX_TEAL: Color = Color::Rgb(94, 154, 160);
const SYNTAX_PROPERTY: Color = Color::Rgb(132, 152, 188);

/// Cohesive, minimal semantic palette designed for both dark and light terminals,
/// degrading cleanly to pure typographic modifiers (`Color::Reset`) under `NO_COLOR` / `--no-color`.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Theme {
    pub(crate) no_color: bool,
}

impl Theme {
    pub(crate) const fn new(no_color: bool) -> Self {
        Self { no_color }
    }

    fn fg(self, style: Style, color: Color) -> Style {
        if self.no_color {
            style
        } else {
            style.fg(color)
        }
    }

    pub(crate) fn brand(self) -> Style {
        Style::new().bold()
    }

    pub(crate) fn bold(self) -> Style {
        Style::new().bold()
    }

    pub(crate) fn italic(self) -> Style {
        Style::new().italic()
    }

    pub(crate) fn chrome(self) -> Style {
        if self.no_color {
            Style::new().dim()
        } else {
            Style::new().fg(NEUTRAL_BORDER)
        }
    }

    pub(crate) fn muted(self) -> Style {
        if self.no_color {
            Style::new().dim()
        } else {
            Style::new().fg(NEUTRAL_MUTED)
        }
    }

    pub(crate) fn kv_label(self) -> Style {
        self.muted()
    }

    pub(crate) fn surface_text(self, _on_surface: bool) -> Style {
        Style::new()
    }

    pub(crate) fn surface_text_bold(self, _on_surface: bool) -> Style {
        Style::new().bold()
    }

    pub(crate) fn accent(self) -> Style {
        self.fg(Style::new(), ACCENT)
    }

    pub(crate) fn accent_bold(self) -> Style {
        self.fg(Style::new().bold(), ACCENT)
    }

    pub(crate) fn ok(self) -> Style {
        self.fg(Style::new(), OK)
    }

    pub(crate) fn ok_bold(self) -> Style {
        self.fg(Style::new().bold(), OK)
    }

    pub(crate) fn warn(self) -> Style {
        self.fg(Style::new(), WARN)
    }

    pub(crate) fn warn_bold(self) -> Style {
        if self.no_color {
            Style::new().bold().underlined()
        } else {
            Style::new().fg(WARN).bold()
        }
    }

    pub(crate) fn error(self) -> Style {
        self.fg(Style::new(), ERROR)
    }

    pub(crate) fn error_bold(self) -> Style {
        self.fg(Style::new().bold(), ERROR)
    }

    pub(crate) fn badge_ok(self) -> Style {
        self.ok()
    }

    pub(crate) fn badge_warn(self) -> Style {
        self.warn_bold()
    }

    pub(crate) fn badge_error(self) -> Style {
        if self.no_color {
            Style::new().reversed().bold()
        } else {
            Style::new().fg(ERROR).bold()
        }
    }

    pub(crate) fn badge_unlocked(self) -> Style {
        if self.no_color {
            Style::new().bold().italic()
        } else {
            Style::new().fg(ACCENT).italic()
        }
    }

    pub(crate) fn badge_muted(self) -> Style {
        self.muted()
    }

    pub(crate) fn spinner(self) -> Style {
        self.fg(Style::new().bold(), ACCENT)
    }

    /// Deterministic animated shimmer sweep across active worker status labels.
    /// Emits pure `Color::Reset` bold spans when `NO_COLOR` is active.
    pub(crate) fn shimmer_spans(self, text: &str, tick: usize) -> Vec<Span<'static>> {
        if self.no_color {
            return vec![Span::styled(text.to_string(), Style::new().bold())];
        }
        // `tui_shimmer`'s active sweep window lies in phase `0.15..0.40` (1.0s out of 4.0s).
        // Driving phase continuously across that active window keeps every worker tick smoothly animated.
        let step = (tick % 20) as f32 / 20.0;
        let phase = 0.15 + step * 0.25;
        shimmer_spans_with_style_at_phase(text, self.spinner(), phase)
    }

    pub(crate) fn key_hint(self) -> Style {
        Style::new().bold()
    }

    pub(crate) fn key_pill(self) -> Style {
        Style::new().bold()
    }

    pub(crate) fn pane_border_interactive(self, focused: bool, hovered: bool) -> Style {
        if focused {
            if self.no_color {
                Style::new().bold()
            } else {
                Style::new().fg(NEUTRAL_BORDER_FOCUS)
            }
        } else if hovered {
            if self.no_color {
                Style::new().bold()
            } else {
                Style::new().fg(NEUTRAL_MUTED)
            }
        } else {
            self.chrome()
        }
    }

    pub(crate) fn status_row_hover(self) -> Style {
        Style::new().underlined()
    }

    pub(crate) fn tab_hover(self) -> Style {
        if self.no_color {
            Style::new().reversed().bold()
        } else {
            Style::new().bold().underlined()
        }
    }

    pub(crate) fn file_tab_active(self) -> Style {
        if self.no_color {
            Style::new().reversed().bold()
        } else {
            Style::new().bold().underlined()
        }
    }

    pub(crate) fn file_tab_inactive(self) -> Style {
        self.muted()
    }

    pub(crate) fn pane_border_type(self, focused: bool) -> BorderType {
        if self.no_color && focused {
            BorderType::Thick
        } else {
            BorderType::Rounded
        }
    }

    pub(crate) fn scrollbar_track(self, focused: bool) -> Style {
        if focused { self.muted() } else { self.chrome() }
    }

    pub(crate) fn scrollbar_thumb(self, focused: bool) -> Style {
        if focused {
            if self.no_color {
                Style::new().bold()
            } else {
                Style::new().fg(NEUTRAL_BORDER_FOCUS).bold()
            }
        } else {
            self.fg(Style::new(), NEUTRAL_MUTED)
        }
    }

    pub(crate) fn error_scrollbar_track(self) -> Style {
        self.fg(Style::new().dim(), ERROR)
    }

    pub(crate) fn error_scrollbar_thumb(self) -> Style {
        self.fg(Style::new().bold(), ERROR)
    }

    pub(crate) fn modal_border(self) -> Style {
        if self.no_color {
            Style::new().bold()
        } else {
            Style::new().fg(NEUTRAL_BORDER_FOCUS)
        }
    }

    pub(crate) fn split_handle(self, active: bool) -> Style {
        if self.no_color {
            if active {
                Style::new().reversed().bold()
            } else {
                Style::new().dim()
            }
        } else if active {
            Style::new().fg(ACCENT).bold()
        } else {
            Style::new().fg(NEUTRAL_BORDER)
        }
    }

    pub(crate) fn split_hud(self) -> Style {
        if self.no_color {
            Style::new().reversed().bold()
        } else {
            Style::new().fg(ACCENT).reversed().bold()
        }
    }

    pub(crate) fn card_surface(self) -> Style {
        Style::new()
    }

    pub(crate) fn menubar_surface(self) -> Style {
        Style::new()
    }

    pub(crate) fn menubar_active_tab(self) -> Style {
        self.file_tab_active()
    }

    pub(crate) fn menubar_hint(self) -> Style {
        self.muted()
    }

    pub(crate) fn card_accent_bar(self) -> Style {
        self.fg(Style::new(), NEUTRAL_BORDER_FOCUS)
    }

    pub(crate) fn error_border(self) -> Style {
        self.fg(Style::new().bold(), ERROR)
    }

    pub(crate) fn toast_surface(self) -> Style {
        Style::new()
    }

    pub(crate) fn toast_border_ok(self) -> Style {
        self.fg(Style::new(), OK)
    }

    pub(crate) fn toast_border_error(self) -> Style {
        self.fg(Style::new(), ERROR)
    }

    pub(crate) fn scrim_fg(self) -> Color {
        if self.no_color {
            Color::Reset
        } else {
            SCRIM_FG
        }
    }

    pub(crate) fn input_box(self, active: bool) -> Style {
        if active {
            Style::new().bold()
        } else {
            Style::new()
        }
    }

    pub(crate) fn input_placeholder(self, _active: bool) -> Style {
        self.muted()
    }

    pub(crate) fn tree_highlight(self, focused: bool) -> Style {
        if self.no_color && focused {
            Style::new().reversed().bold()
        } else {
            Style::new().bold()
        }
    }

    pub(crate) fn tree_selection_bar(self, focused: bool) -> Style {
        if self.no_color {
            Style::new().bold()
        } else if focused {
            Style::new().fg(ACCENT).bold()
        } else {
            Style::new().fg(NEUTRAL_MUTED)
        }
    }

    pub(crate) fn search_match(self) -> Style {
        self.fg(Style::new().bold().underlined(), WARN)
    }

    pub(crate) fn search_match_current(self) -> Style {
        if self.no_color {
            Style::new().reversed().bold().underlined()
        } else {
            Style::new().fg(WARN).reversed().bold()
        }
    }

    pub(crate) fn active_chip(self) -> Style {
        self.file_tab_active()
    }

    pub(crate) fn active_field_label(self) -> Style {
        Style::new().bold().underlined()
    }

    pub(crate) fn button_key(self) -> Style {
        if self.no_color {
            Style::new().reversed().bold()
        } else {
            Style::new().bold()
        }
    }

    pub(crate) fn button_label(self) -> Style {
        self.muted()
    }

    pub(crate) fn button_key_hover(self) -> Style {
        if self.no_color {
            Style::new().reversed().bold().underlined()
        } else {
            Style::new().fg(ACCENT).bold().underlined()
        }
    }

    pub(crate) fn button_label_hover(self) -> Style {
        if self.no_color {
            Style::new().reversed().bold()
        } else {
            Style::new().bold().underlined()
        }
    }

    pub(crate) fn tree_hover(self) -> Style {
        Style::new().underlined()
    }

    pub(crate) fn inline_chip(self) -> Style {
        if self.no_color {
            Style::new().underlined()
        } else {
            Style::new().fg(NEUTRAL_MUTED).bold()
        }
    }

    pub(crate) fn inline_chip_hover(self) -> Style {
        if self.no_color {
            Style::new().reversed().bold()
        } else {
            Style::new().fg(ACCENT).reversed().bold()
        }
    }

    pub(crate) fn frontmatter_name(self) -> Style {
        Style::new().bold()
    }

    pub(crate) fn frontmatter_desc(self) -> Style {
        Style::new()
    }

    pub(crate) fn tag_chip(self) -> Style {
        self.muted()
    }

    pub(crate) fn md_h1(self) -> Style {
        Style::new().bold().underlined()
    }

    pub(crate) fn md_h2(self) -> Style {
        Style::new().bold()
    }

    pub(crate) fn md_h3(self) -> Style {
        self.fg(Style::new().bold(), NEUTRAL_BORDER_FOCUS)
    }

    pub(crate) fn md_table_header(self) -> Style {
        Style::new().bold()
    }

    pub(crate) fn code_surface(self) -> Style {
        Style::new()
    }

    pub(crate) fn code_gutter(self) -> Style {
        self.chrome()
    }

    pub(crate) fn code_lang_badge(self) -> Style {
        self.muted()
    }

    pub(crate) fn md_inline_code(self) -> Style {
        if self.no_color {
            Style::new().bold().underlined()
        } else {
            Style::new().fg(ACCENT).bold()
        }
    }

    pub(crate) fn md_quote(self) -> Style {
        self.fg(Style::new().italic(), NEUTRAL_MUTED)
    }

    pub(crate) fn quote_bar(self) -> Style {
        self.chrome()
    }

    pub(crate) fn md_bullet(self) -> Style {
        self.muted()
    }

    pub(crate) fn link(self) -> Style {
        self.fg(Style::new().underlined(), ACCENT)
    }

    pub(crate) fn link_url_tail(self) -> Style {
        if self.no_color {
            Style::new().dim().underlined()
        } else {
            Style::new().fg(ACCENT_SUBTLE).underlined()
        }
    }

    pub(crate) fn path_link(self) -> Style {
        self.fg(Style::new().underlined(), SYNTAX_TEAL)
    }

    pub(crate) fn link_hover(self) -> Style {
        if self.no_color {
            Style::new().reversed().bold().underlined()
        } else {
            Style::new().fg(ACCENT).reversed().bold().underlined()
        }
    }

    pub(crate) fn md_link(self) -> Style {
        self.link()
    }

    pub(crate) fn md_strikethrough(self) -> Style {
        self.fg(
            Style::new().add_modifier(Modifier::CROSSED_OUT),
            NEUTRAL_MUTED,
        )
    }

    pub(crate) const fn syntax_code_colors() -> CodeColors {
        CodeColors {
            comment: NEUTRAL_MUTED,
            keyword: ACCENT,
            string: OK,
            string_escape: SYNTAX_TEAL,
            number: WARN,
            constant: WARN,
            function: ACCENT_SUBTLE,
            r#type: SYNTAX_TEAL,
            variable: Color::Reset,
            property: SYNTAX_PROPERTY,
            operator: NEUTRAL_MUTED,
            punctuation: NEUTRAL_BORDER,
            attribute: WARN,
            tag: ACCENT,
            label: ERROR,
            error: ERROR,
        }
    }

    const fn reset_code_colors() -> CodeColors {
        CodeColors {
            comment: Color::Reset,
            keyword: Color::Reset,
            string: Color::Reset,
            string_escape: Color::Reset,
            number: Color::Reset,
            constant: Color::Reset,
            function: Color::Reset,
            r#type: Color::Reset,
            variable: Color::Reset,
            property: Color::Reset,
            operator: Color::Reset,
            punctuation: Color::Reset,
            attribute: Color::Reset,
            tag: Color::Reset,
            label: Color::Reset,
            error: Color::Reset,
        }
    }

    const fn c(self, color: Color) -> Color {
        if self.no_color { Color::Reset } else { color }
    }
}

impl RichTextTheme for Theme {
    fn generation(&self) -> Generation {
        Generation(if self.no_color { 2 } else { 1 })
    }

    fn get_text_color(&self) -> Color {
        Color::Reset
    }

    fn get_muted_text_color(&self) -> Color {
        self.c(NEUTRAL_MUTED)
    }

    fn get_background_color(&self) -> Color {
        Color::Reset
    }

    fn get_primary_color(&self) -> Color {
        self.c(ACCENT)
    }

    fn get_secondary_color(&self) -> Color {
        self.c(NEUTRAL_BORDER_FOCUS)
    }

    fn get_info_color(&self) -> Color {
        self.c(ACCENT_SUBTLE)
    }

    fn get_border_color(&self) -> Color {
        self.c(NEUTRAL_BORDER)
    }

    fn get_focused_border_color(&self) -> Color {
        self.c(NEUTRAL_BORDER_FOCUS)
    }

    fn get_popup_selected_background(&self) -> Color {
        Color::Reset
    }

    fn get_popup_selected_text_color(&self) -> Color {
        self.c(ACCENT)
    }

    fn get_json_key_color(&self) -> Color {
        self.c(ACCENT)
    }

    fn get_json_string_color(&self) -> Color {
        self.c(OK)
    }

    fn get_json_number_color(&self) -> Color {
        self.c(WARN)
    }

    fn get_json_bool_color(&self) -> Color {
        self.c(ACCENT_SUBTLE)
    }

    fn get_json_null_color(&self) -> Color {
        self.c(NEUTRAL_MUTED)
    }

    fn get_accent_yellow(&self) -> Color {
        self.c(WARN)
    }

    fn get_code_colors(&self) -> CodeColors {
        if self.no_color {
            Self::reset_code_colors()
        } else {
            Self::syntax_code_colors()
        }
    }
}
