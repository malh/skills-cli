use comfy_table::{Cell, Color, ContentArrangement, Table, presets};
use console::style;

use crate::sanitize::{MAX_FIELD_CHARS, sanitize_terminal_field};

// Unified Linear / Vercel Minimal CLI table colors (matching `tui::theme`).
pub(crate) const TABLE_ACCENT: Color = Color::Rgb {
    r: 124,
    g: 158,
    b: 210,
};
pub(crate) const TABLE_OK: Color = Color::Rgb {
    r: 94,
    g: 158,
    b: 122,
};
pub(crate) const TABLE_WARN: Color = Color::Rgb {
    r: 196,
    g: 152,
    b: 82,
};
pub(crate) const TABLE_ERROR: Color = Color::Rgb {
    r: 198,
    g: 102,
    b: 108,
};
pub(crate) const TABLE_MUTED: Color = Color::Rgb {
    r: 128,
    g: 128,
    b: 136,
};

// Closest 256-color ANSI equivalents for `console::style` (automatically stripped under `NO_COLOR`).
const ANSI_ACCENT: u8 = 104;
const ANSI_OK: u8 = 72;
const ANSI_WARN: u8 = 179;
const ANSI_ERROR: u8 = 167;

/// Builds a table cell from untrusted remote/external text after stripping
/// terminal control sequences and capping length so `comfy-table` cannot pass
/// through raw escapes or amplify memory on pathological inputs.
pub(crate) fn safe_cell(s: &str) -> Cell {
    Cell::new(sanitize_terminal_field(s, MAX_FIELD_CHARS))
}

/// Builds a borderless jdx-style table (`presets::NOTHING`).
pub(crate) fn borderless_table() -> Table {
    let mut table = Table::new();
    table
        .load_style(presets::NOTHING)
        .set_content_arrangement(ContentArrangement::Disabled);
    table
}

/// Prints a `comfy-table` with leading/trailing cell padding trimmed while
/// preserving ANSI escape sequences.
pub(crate) fn print_table(table: Table) {
    for line in table.to_string().lines() {
        println!("{}", trim_ansi_line(line));
    }
}

pub(crate) fn dim(s: &str) -> String {
    style(s).dim().to_string()
}

pub(crate) fn bold(s: &str) -> String {
    style(s).bold().to_string()
}

pub(crate) fn accent(s: &str) -> String {
    style(s).color256(ANSI_ACCENT).to_string()
}

pub(crate) fn ok(s: &str) -> String {
    style(s).color256(ANSI_OK).to_string()
}

pub(crate) fn warn(s: &str) -> String {
    style(s).color256(ANSI_WARN).to_string()
}

pub(crate) fn warn_bold(s: &str) -> String {
    style(s).color256(ANSI_WARN).bold().to_string()
}

pub(crate) fn error(s: &str) -> String {
    style(s).color256(ANSI_ERROR).to_string()
}

fn trim_ansi_line(line: &str) -> String {
    let s = line.trim_start();
    if s.is_empty() {
        return String::new();
    }
    let plain = console::strip_ansi_codes(s);
    let visible_end = plain.trim_end().chars().count();

    let mut result = String::with_capacity(s.len());
    let mut visible = 0usize;
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            result.push(ch);
            if matches!(chars.peek(), Some('[')) {
                if let Some(bracket) = chars.next() {
                    result.push(bracket);
                }
                for c in chars.by_ref() {
                    result.push(c);
                    if c.is_ascii() && (0x40..=0x7e).contains(&(c as u8)) {
                        break;
                    }
                }
            } else if let Some(c) = chars.next() {
                result.push(c);
            }
        } else {
            if visible >= visible_end {
                continue;
            }
            result.push(ch);
            visible += 1;
        }
    }
    result
}
