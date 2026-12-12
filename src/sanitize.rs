#![allow(dead_code)]

use std::borrow::Cow;

pub(crate) const MAX_FIELD_CHARS: usize = 256;
pub(crate) const MAX_LINES_PER_CELL: usize = 4;
pub(crate) const MAX_RESULTS: usize = 200;
pub(crate) const MAX_DESCRIPTION_CHARS: usize = 512;

/// Strips ANSI/CSI/OSC/DCS escape sequences, C0/C1 control characters, DEL,
/// and Unicode bidirectional override/isolate characters.
/// Does not preserve newlines or tabs; use `strip_controls_multiline` when
/// multiline text is explicitly allowed.
pub(crate) fn strip_controls(input: &str) -> Cow<'_, str> {
    strip_controls_inner(input, false)
}

/// Same as `strip_controls`, but preserves `\n` and `\t` for contexts where
/// multiline text is explicitly permitted.
pub(crate) fn strip_controls_multiline(input: &str) -> Cow<'_, str> {
    strip_controls_inner(input, true)
}

fn strip_controls_inner(input: &str, allow_newlines_and_tabs: bool) -> Cow<'_, str> {
    if !input
        .chars()
        .any(|c| is_disallowed_char(c, allow_newlines_and_tabs))
    {
        return Cow::Borrowed(input);
    }

    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == 0x1b {
            i = skip_escape_sequence(bytes, i);
            continue;
        }
        // Safe: `i` is always at a UTF-8 char boundary because escape sequences
        // only consume ASCII bytes (0x00..=0x7f).
        let rest = &input[i..];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if !is_disallowed_char(ch, allow_newlines_and_tabs) {
            out.push(ch);
        }
        i += ch.len_utf8();
    }

    Cow::Owned(out)
}

fn is_disallowed_char(ch: char, allow_newlines_and_tabs: bool) -> bool {
    if allow_newlines_and_tabs && matches!(ch, '\n' | '\t') {
        return false;
    }
    ch.is_control() || is_bidi_control(ch)
}

fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' // Arabic Letter Mark
            | '\u{200E}' // Left-to-Right Mark
            | '\u{200F}' // Right-to-Left Mark
            | '\u{202A}'..='\u{202E}' // Bidi embeddings & overrides
            | '\u{2066}'..='\u{2069}' // Bidi isolates
    )
}

/// Advances past an ANSI escape sequence starting at `bytes[start] == 0x1b`.
fn skip_escape_sequence(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    if i >= bytes.len() {
        return i;
    }

    match bytes[i] {
        // CSI: ESC [ <param/intermediate bytes 0x20..=0x3f>* <final byte 0x40..=0x7e>
        b'[' => {
            i += 1;
            while i < bytes.len() {
                let b = bytes[i];
                if (0x40..=0x7e).contains(&b) {
                    return i + 1;
                }
                if !(0x20..=0x3f).contains(&b) {
                    return i;
                }
                i += 1;
            }
            i
        }
        // OSC: ESC ] ... (BEL | ESC \)
        b']' => skip_st_terminated(bytes, i + 1, true),
        // DCS (P), SOS (X), PM (^), APC (_): ESC <intro> ... ESC \
        b'P' | b'X' | b'^' | b'_' => skip_st_terminated(bytes, i + 1, false),
        // 2-byte ESC sequence (e.g. ESC ( B, ESC c, ESC 7, etc.)
        b if (0x20..=0x2f).contains(&b) => {
            i += 1;
            while i < bytes.len() && (0x20..=0x2f).contains(&bytes[i]) {
                i += 1;
            }
            if i < bytes.len() && (0x30..=0x7e).contains(&bytes[i]) {
                i += 1;
            }
            i
        }
        b if (0x30..=0x7e).contains(&b) => i + 1,
        _ => i,
    }
}

fn skip_st_terminated(bytes: &[u8], mut i: usize, allow_bel: bool) -> usize {
    while i < bytes.len() {
        if allow_bel && bytes[i] == 0x07 {
            return i + 1;
        }
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
            return i + 2;
        }
        // Stop before a non-ASCII UTF-8 lead byte if the sequence is unterminated
        // only when needed? No — OSC payloads can contain UTF-8 (e.g. window titles),
        // so scan until BEL/ST or end of input.
        i += 1;
    }
    i
}

/// Sanitizes untrusted remote text for single-line terminal table cells or
/// CLI status output: strips all ANSI/control/bidi sequences and truncates to
/// at most `max_chars` Unicode scalar values.
pub(crate) fn sanitize_terminal_field(input: &str, max_chars: usize) -> String {
    let clean = strip_controls(input);
    truncate_chars(&clean, max_chars).to_string()
}

/// Quotes `input` for the current platform's shell when it is not already a
/// safe allow-listed identifier.
pub(crate) fn quote_shell_arg_if_needed(input: &str) -> String {
    let clean = strip_controls(input);
    if is_safe_identifier(&clean) {
        return clean.into_owned();
    }
    #[cfg(windows)]
    {
        shell_quote_powershell(&clean)
    }
    #[cfg(not(windows))]
    {
        shell_quote_posix(&clean)
    }
}

/// Truncates `input` to at most `max_chars` Unicode scalar values on a valid
/// UTF-8 character boundary.
pub(crate) fn truncate_chars(input: &str, max_chars: usize) -> &str {
    match input.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => &input[..byte_idx],
        None => input,
    }
}

/// Returns `true` if `input` is non-empty, does not start with `'-'`, and
/// consists solely of `[A-Za-z0-9._/@:+-]`.
pub(crate) fn is_safe_identifier(input: &str) -> bool {
    !input.is_empty()
        && !input.starts_with('-')
        && input.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'@' | b':' | b'+' | b'-')
        })
}

/// Single-quotes `input` for POSIX shells (`sh`, `bash`, `zsh`), escaping
/// embedded single quotes as `'\''`.
pub(crate) fn shell_quote_posix(input: &str) -> String {
    let mut quoted = String::with_capacity(input.len() + 2);
    quoted.push('\'');
    for ch in input.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

/// Single-quotes `input` for PowerShell, escaping embedded ASCII and Unicode
/// smart single-quote delimiters by doubling them.
pub(crate) fn shell_quote_powershell(input: &str) -> String {
    let mut quoted = String::with_capacity(input.len() + 2);
    quoted.push('\'');
    for ch in input.chars() {
        if is_powershell_single_quote(ch) {
            quoted.push(ch);
            quoted.push(ch);
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

fn is_powershell_single_quote(ch: char) -> bool {
    matches!(ch, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}')
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn strip_controls_borrows_clean_strings() {
        let s = "hello world 123";
        assert!(matches!(
            strip_controls(s),
            Cow::Borrowed("hello world 123")
        ));
    }

    #[test]
    fn strip_controls_removes_ansi_osc_c0_c1_and_bidi() {
        let dirty = "\x1b[31mred\x1b[0m \x1b]8;;https://evil.test\x07link\x1b]8;;\x1b\\ a\nb\tc\x7f\u{009b}31m\u{202e}rtl\u{2066}iso";
        assert_eq!(strip_controls(dirty), "red link abc31mrtliso");
    }

    #[test]
    fn strip_controls_multiline_keeps_newlines_and_tabs_only() {
        let dirty = "line1\r\n\tline2\x1b[32m!\x1b[0m\x00";
        assert_eq!(strip_controls_multiline(dirty), "line1\n\tline2!");
    }

    #[test]
    fn truncate_chars_handles_multibyte_boundaries() {
        assert_eq!(truncate_chars("héllo🦀world", 6), "héllo🦀");
        assert_eq!(truncate_chars("abc", 10), "abc");
        assert_eq!(truncate_chars("abc", 0), "");
    }

    #[test]
    fn is_safe_identifier_validates_allow_list() {
        assert!(is_safe_identifier("owner/repo@skill-1.0_a:b+c"));
        assert!(!is_safe_identifier(""));
        assert!(!is_safe_identifier("-flag"));
        assert!(!is_safe_identifier("foo;bar"));
        assert!(!is_safe_identifier("foo$(id)"));
        assert!(!is_safe_identifier("foo bar"));
        assert!(!is_safe_identifier("foo\nbar"));
    }

    #[test]
    fn shell_quote_escapes_single_quotes_and_metacharacters() {
        assert_eq!(shell_quote_posix("a'b; $(id)"), "'a'\\''b; $(id)'");
        assert_eq!(shell_quote_posix(""), "''");
        assert_eq!(shell_quote_powershell("a'b; $(id)"), "'a''b; $(id)'");
        assert_eq!(
            shell_quote_powershell("x\u{2019}; Write-Output PWNED; #"),
            "'x\u{2019}\u{2019}; Write-Output PWNED; #'"
        );
        assert_eq!(
            shell_quote_powershell("\u{2018}\u{201A}\u{201B}"),
            "'\u{2018}\u{2018}\u{201A}\u{201A}\u{201B}\u{201B}'"
        );
        assert_eq!(shell_quote_powershell(""), "''");
    }
}
