use std::collections::HashMap;
use std::sync::LazyLock;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui_markdown::highlight::{CodeHighlighter, StyleSegment, TreeSitterHighlighter};
use ratatui_markdown::theme::CodeColors;

use super::theme::Theme;

/// Cumulative line cap for a single rendered Markdown or code preview.
const MAX_RENDERED_LINES: usize = 4_000;
/// Cumulative UTF-8 byte cap across all span text in a single rendered preview.
const MAX_RENDERED_BYTES: usize = 512 * 1024;
/// Maximum columns expanded for a Markdown pipe table.
const MAX_TABLE_COLUMNS: usize = 32;
/// Maximum total cells (`rows * columns`) expanded for a single Markdown pipe table.
const MAX_TABLE_CELLS: usize = 4_096;
/// Maximum visual blockquote nesting depth rendered in prefixes.
const MAX_QUOTE_DEPTH: usize = 8;
/// Maximum leading indent spaces rendered in list item hanging prefixes.
const MAX_LIST_INDENT: usize = 16;
/// Maximum recursive nesting depth for inline Markdown formatting spans.
const MAX_INLINE_RECURSION: usize = 8;

/// Accumulator for rendered preview lines that enforces cumulative line and byte budgets.
#[derive(Debug, Default)]
struct BoundedLines {
    lines: Vec<Line<'static>>,
    bytes: usize,
    truncated: bool,
}

impl BoundedLines {
    fn with_capacity(cap: usize) -> Self {
        Self {
            lines: Vec::with_capacity(cap.min(MAX_RENDERED_LINES)),
            bytes: 0,
            truncated: false,
        }
    }

    fn len(&self) -> usize {
        self.lines.len()
    }

    fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    fn is_exhausted(&self) -> bool {
        self.truncated
    }

    fn remaining_lines(&self) -> usize {
        if self.truncated {
            0
        } else {
            MAX_RENDERED_LINES.saturating_sub(self.lines.len())
        }
    }

    fn mark_truncated(&mut self) {
        self.truncated = true;
    }

    fn push_line(&mut self, line: Line<'static>) -> bool {
        if self.truncated {
            return false;
        }
        let line_bytes: usize = line.spans.iter().map(|s| s.content.len()).sum();
        if self.lines.len() >= MAX_RENDERED_LINES
            || self.bytes.saturating_add(line_bytes) > MAX_RENDERED_BYTES
        {
            self.truncated = true;
            return false;
        }
        self.bytes += line_bytes;
        self.lines.push(line);
        true
    }

    fn extend_lines(
        &mut self,
        lines: impl IntoIterator<Item = Line<'static>>,
        source_truncated: bool,
    ) -> bool {
        for line in lines {
            if !self.push_line(line) {
                return false;
            }
        }
        if source_truncated {
            self.truncated = true;
            return false;
        }
        true
    }

    fn finish(mut self, theme: Theme) -> Vec<Line<'static>> {
        if self.truncated {
            self.lines.push(Line::from(Span::styled(
                "… (preview truncated to rendering budget)",
                theme.muted(),
            )));
        }
        self.lines
    }
}

static SKILL_HIGHLIGHTER: LazyLock<SkillCodeHighlighter> = LazyLock::new(SkillCodeHighlighter::new);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DocFrontmatter {
    pub(crate) name: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) tags: Vec<String>,
    pub(crate) extras: Vec<(String, String)>,
}

impl DocFrontmatter {
    pub(crate) fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.description.is_none()
            && self.tags.is_empty()
            && self.extras.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ParsedSkillDoc {
    pub(crate) frontmatter: Option<DocFrontmatter>,
    pub(crate) body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocHeading {
    pub(crate) level: u8,
    pub(crate) title: String,
    pub(crate) line_idx: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocCodeBlock {
    pub(crate) lang: String,
    pub(crate) content: String,
    pub(crate) header_line_idx: u16,
    pub(crate) end_line_idx: u16,
    pub(crate) copy_chip_col: u16,
    pub(crate) copy_chip_width: u16,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct RenderedDoc {
    pub(crate) lines: Vec<Line<'static>>,
    pub(crate) headings: Vec<DocHeading>,
    pub(crate) code_blocks: Vec<DocCodeBlock>,
}

/// Composite syntax highlighter built on `ratatui_markdown::highlight::CodeHighlighter`:
/// combines tree-sitter AST highlighting for Rust, TOML, TypeScript/TSX, JavaScript, Bash,
/// YAML, JSON, Lua, Python, and Diff with dedicated lexical highlighters for Pkl and config files.
struct SkillCodeHighlighter {
    treesitter: TreeSitterHighlighter,
    pkl: PklHighlighter,
    fallback: FallbackConfigHighlighter,
}

impl SkillCodeHighlighter {
    fn new() -> Self {
        let colors = Theme::syntax_code_colors();
        Self {
            treesitter: TreeSitterHighlighter::new().with_code_colors(colors),
            pkl: PklHighlighter { colors },
            fallback: FallbackConfigHighlighter { colors },
        }
    }
}

impl CodeHighlighter for SkillCodeHighlighter {
    fn highlight(&self, lang: &str, code: &str) -> Vec<StyleSegment> {
        let canonical = normalize_code_lang(lang);
        if canonical.is_empty() {
            return Vec::new();
        }
        let ts_segments = self.treesitter.highlight(canonical, code);
        if !ts_segments.is_empty() {
            return ts_segments;
        }
        let pkl_segments = self.pkl.highlight(canonical, code);
        if !pkl_segments.is_empty() {
            return pkl_segments;
        }
        self.fallback.highlight(canonical, code)
    }
}

fn normalize_code_lang(raw: &str) -> &str {
    let token = raw
        .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
        .next()
        .unwrap_or("")
        .trim();
    if token.eq_ignore_ascii_case("rs") || token.eq_ignore_ascii_case("rust") {
        "rust"
    } else if token.eq_ignore_ascii_case("toml") {
        "toml"
    } else if token.eq_ignore_ascii_case("ts")
        || token.eq_ignore_ascii_case("mts")
        || token.eq_ignore_ascii_case("cts")
        || token.eq_ignore_ascii_case("typescript")
    {
        "typescript"
    } else if token.eq_ignore_ascii_case("tsx") {
        "tsx"
    } else if token.eq_ignore_ascii_case("js")
        || token.eq_ignore_ascii_case("mjs")
        || token.eq_ignore_ascii_case("cjs")
        || token.eq_ignore_ascii_case("jsx")
        || token.eq_ignore_ascii_case("javascript")
    {
        "javascript"
    } else if token.eq_ignore_ascii_case("sh")
        || token.eq_ignore_ascii_case("bash")
        || token.eq_ignore_ascii_case("zsh")
        || token.eq_ignore_ascii_case("shell")
        || token.eq_ignore_ascii_case("fish")
        || token.eq_ignore_ascii_case("console")
    {
        "bash"
    } else if token.eq_ignore_ascii_case("yaml") || token.eq_ignore_ascii_case("yml") {
        "yaml"
    } else if token.eq_ignore_ascii_case("json")
        || token.eq_ignore_ascii_case("jsonc")
        || token.eq_ignore_ascii_case("jsonl")
    {
        "json"
    } else if token.eq_ignore_ascii_case("lua") {
        "lua"
    } else if token.eq_ignore_ascii_case("py") || token.eq_ignore_ascii_case("python") {
        "python"
    } else if token.eq_ignore_ascii_case("diff") || token.eq_ignore_ascii_case("patch") {
        "diff"
    } else if token.eq_ignore_ascii_case("pkl") {
        "pkl"
    } else if token.eq_ignore_ascii_case("kdl")
        || token.eq_ignore_ascii_case("ini")
        || token.eq_ignore_ascii_case("cfg")
        || token.eq_ignore_ascii_case("conf")
        || token.eq_ignore_ascii_case("env")
        || token.eq_ignore_ascii_case("dockerfile")
    {
        "config"
    } else {
        token
    }
}

struct PklHighlighter {
    colors: CodeColors,
}

impl CodeHighlighter for PklHighlighter {
    fn highlight(&self, lang: &str, code: &str) -> Vec<StyleSegment> {
        if lang != "pkl" {
            return Vec::new();
        }

        let bytes = code.as_bytes();
        let len = bytes.len();
        let mut segments = Vec::new();
        let mut i = 0usize;

        let comment_style = Style::new()
            .fg(self.colors.comment)
            .add_modifier(Modifier::ITALIC);
        let keyword_style = Style::new()
            .fg(self.colors.keyword)
            .add_modifier(Modifier::BOLD);
        let string_style = Style::new().fg(self.colors.string);
        let escape_style = Style::new().fg(self.colors.string_escape);
        let number_style = Style::new().fg(self.colors.number);
        let const_style = Style::new().fg(self.colors.constant);
        let type_style = Style::new().fg(self.colors.r#type);
        let fn_style = Style::new().fg(self.colors.function);
        let prop_style = Style::new().fg(self.colors.property);
        let attr_style = Style::new().fg(self.colors.attribute);
        let punct_style = Style::new().fg(self.colors.punctuation);
        let op_style = Style::new().fg(self.colors.operator);

        while i < len {
            // 1. Line comment `// ...`
            if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
                let start = i;
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
                segments.push(StyleSegment {
                    start,
                    end: i,
                    style: comment_style,
                });
                continue;
            }

            // 2. Block comment `/* ... */`
            if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                let start = i;
                i += 2;
                while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(len);
                segments.push(StyleSegment {
                    start,
                    end: i,
                    style: comment_style,
                });
                continue;
            }

            // 3. Multiline `"""..."""` or single-line `"..."` strings
            if bytes[i] == b'"' {
                let is_triple = i + 2 < len && bytes[i + 1] == b'"' && bytes[i + 2] == b'"';
                let mut seg_start = i;
                i += if is_triple { 3 } else { 1 };
                while i < len {
                    if is_triple {
                        if i + 2 < len
                            && bytes[i] == b'"'
                            && bytes[i + 1] == b'"'
                            && bytes[i + 2] == b'"'
                        {
                            i += 3;
                            break;
                        }
                    } else if bytes[i] == b'"' || bytes[i] == b'\n' {
                        if bytes[i] == b'"' {
                            i += 1;
                        }
                        break;
                    }
                    if bytes[i] == b'\\' && i + 1 < len {
                        if seg_start < i {
                            segments.push(StyleSegment {
                                start: seg_start,
                                end: i,
                                style: string_style,
                            });
                        }
                        let esc_start = i;
                        if bytes[i + 1] == b'(' {
                            i += 2;
                            let mut depth = 1usize;
                            while i < len && depth > 0 {
                                if bytes[i] == b'(' {
                                    depth += 1;
                                } else if bytes[i] == b')' {
                                    depth -= 1;
                                }
                                i += 1;
                            }
                        } else {
                            let step = code[i + 1..].chars().next().map_or(1, char::len_utf8);
                            i += 1 + step;
                        }
                        segments.push(StyleSegment {
                            start: esc_start,
                            end: i,
                            style: escape_style,
                        });
                        seg_start = i;
                        continue;
                    }
                    let step = code[i..].chars().next().map_or(1, char::len_utf8);
                    i += step;
                }
                if seg_start < i {
                    segments.push(StyleSegment {
                        start: seg_start,
                        end: i,
                        style: string_style,
                    });
                }
                continue;
            }

            // 4. Annotation `@Name`
            if bytes[i] == b'@'
                && i + 1 < len
                && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_')
            {
                let start = i;
                i += 1;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                segments.push(StyleSegment {
                    start,
                    end: i,
                    style: attr_style,
                });
                continue;
            }

            // 5. Numeric literal
            if bytes[i].is_ascii_digit() {
                let start = i;
                i += 1;
                while i < len
                    && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'.'))
                {
                    i += 1;
                }
                segments.push(StyleSegment {
                    start,
                    end: i,
                    style: number_style,
                });
                continue;
            }

            // 6. Identifiers, keywords, types, functions, properties
            if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                let start = i;
                i += 1;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let ident = &code[start..i];
                let after = code[i..].trim_start_matches(' ');
                let style = if is_pkl_keyword(ident) {
                    Some(keyword_style)
                } else if matches!(ident, "true" | "false" | "null" | "nothing" | "unknown") {
                    Some(const_style)
                } else if is_pkl_builtin_type(ident)
                    || ident.chars().next().is_some_and(char::is_uppercase)
                {
                    Some(type_style)
                } else if after.starts_with('(') {
                    Some(fn_style)
                } else if after.starts_with('=') || after.starts_with('{') {
                    Some(prop_style)
                } else {
                    None
                };
                if let Some(st) = style {
                    segments.push(StyleSegment {
                        start,
                        end: i,
                        style: st,
                    });
                }
                continue;
            }

            // 7. Punctuation vs operators
            if matches!(
                bytes[i],
                b'{' | b'}' | b'[' | b']' | b'(' | b')' | b',' | b'.' | b':'
            ) {
                segments.push(StyleSegment {
                    start: i,
                    end: i + 1,
                    style: punct_style,
                });
                i += 1;
                continue;
            }
            if matches!(
                bytes[i],
                b'=' | b'+' | b'-' | b'*' | b'/' | b'!' | b'?' | b'|' | b'&' | b'<' | b'>'
            ) {
                segments.push(StyleSegment {
                    start: i,
                    end: i + 1,
                    style: op_style,
                });
                i += 1;
                continue;
            }

            let step = code[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
        }

        segments
    }
}

fn is_pkl_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "amends"
            | "extends"
            | "import"
            | "as"
            | "module"
            | "open"
            | "abstract"
            | "external"
            | "class"
            | "typealias"
            | "function"
            | "local"
            | "hidden"
            | "fixed"
            | "const"
            | "out"
            | "new"
            | "if"
            | "else"
            | "for"
            | "in"
            | "when"
            | "is"
            | "let"
            | "throw"
            | "trace"
            | "read"
            | "this"
            | "outer"
            | "super"
    )
}

fn is_pkl_builtin_type(ident: &str) -> bool {
    matches!(
        ident,
        "Any"
            | "String"
            | "Int"
            | "Int8"
            | "Int16"
            | "Int32"
            | "UInt"
            | "UInt8"
            | "UInt16"
            | "UInt32"
            | "Float"
            | "Number"
            | "Boolean"
            | "Duration"
            | "DataSize"
            | "Pair"
            | "Collection"
            | "List"
            | "Set"
            | "Map"
            | "Listing"
            | "Mapping"
            | "Dynamic"
            | "Typed"
            | "Regex"
    )
}

struct FallbackConfigHighlighter {
    colors: CodeColors,
}

impl CodeHighlighter for FallbackConfigHighlighter {
    fn highlight(&self, lang: &str, code: &str) -> Vec<StyleSegment> {
        if lang != "config" {
            return Vec::new();
        }
        let comment_style = Style::new()
            .fg(self.colors.comment)
            .add_modifier(Modifier::ITALIC);
        let section_style = Style::new()
            .fg(self.colors.keyword)
            .add_modifier(Modifier::BOLD);
        let key_style = Style::new().fg(self.colors.property);
        let str_style = Style::new().fg(self.colors.string);

        let mut segments = Vec::new();
        let mut offset = 0usize;
        for line in code.split('\n') {
            let trimmed_ws = line.len() - line.trim_start().len();
            let trimmed = &line[trimmed_ws..];
            let line_start = offset + trimmed_ws;
            let line_end = offset + line.len();

            if trimmed.starts_with('#') || trimmed.starts_with("//") {
                segments.push(StyleSegment {
                    start: line_start,
                    end: line_end,
                    style: comment_style,
                });
            } else if trimmed.starts_with('[') && trimmed.trim_end().ends_with(']') {
                segments.push(StyleSegment {
                    start: line_start,
                    end: line_end,
                    style: section_style,
                });
            } else if let Some(eq_idx) = line.find(['=', ':']) {
                let lhs = &line[..eq_idx];
                if !lhs.trim().is_empty() && !lhs.contains('"') {
                    segments.push(StyleSegment {
                        start: offset,
                        end: offset + eq_idx,
                        style: key_style,
                    });
                    let rhs_start = offset + eq_idx + 1;
                    if rhs_start < line_end {
                        segments.push(StyleSegment {
                            start: rhs_start,
                            end: line_end,
                            style: str_style,
                        });
                    }
                }
            }
            offset = line_end + 1;
        }
        segments
    }
}

/// Parses optional YAML frontmatter (`---` ... `---` / `...`) separately from the Markdown body.
pub(crate) fn parse_skill_doc(raw: &str) -> ParsedSkillDoc {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let Some((fm_lines, rest)) = split_frontmatter_block(text) else {
        return ParsedSkillDoc {
            frontmatter: None,
            body: text.to_string(),
        };
    };

    let fm = parse_frontmatter_fields(&fm_lines);
    let frontmatter = if fm.is_empty() { None } else { Some(fm) };
    let body = rest.trim_start_matches(['\r', '\n']).to_string();
    ParsedSkillDoc { frontmatter, body }
}

fn split_frontmatter_block(text: &str) -> Option<(Vec<&str>, &str)> {
    let first_nl = text.find('\n')?;
    let first_line = text[..first_nl].trim_end_matches('\r');
    if first_line.trim() != "---" {
        return None;
    }

    let mut fm_lines = Vec::new();
    let mut offset = first_nl + 1;
    let bytes = text.as_bytes();
    while offset <= bytes.len() {
        let next_nl = text[offset..]
            .find('\n')
            .map(|idx| offset + idx)
            .unwrap_or(bytes.len());
        let line = text[offset..next_nl].trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            let after = if next_nl < bytes.len() {
                &text[next_nl + 1..]
            } else {
                ""
            };
            return Some((fm_lines, after));
        }
        fm_lines.push(line);
        if next_nl == bytes.len() {
            break;
        }
        offset = next_nl + 1;
    }

    None
}

fn parse_frontmatter_fields(lines: &[&str]) -> DocFrontmatter {
    let mut fm = DocFrontmatter::default();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        if !line.starts_with([' ', '\t'])
            && !trimmed.starts_with('#')
            && let Some((raw_key, raw_rest)) = line.split_once(':')
        {
            let key = raw_key.trim();
            let val_raw = raw_rest.trim();

            if matches!(key, "tags" | "keywords" | "categories") {
                if val_raw.is_empty() {
                    let mut j = i + 1;
                    while j < lines.len() {
                        let next = lines[j];
                        let nt = next.trim();
                        if nt.is_empty() {
                            j += 1;
                            continue;
                        }
                        if next.starts_with([' ', '\t'])
                            && let Some(item) = nt.strip_prefix('-')
                        {
                            let cleaned = unquote_scalar(item.trim());
                            if !cleaned.is_empty() && !fm.tags.contains(&cleaned) {
                                fm.tags.push(cleaned);
                            }
                            j += 1;
                        } else {
                            break;
                        }
                    }
                    i = j;
                    continue;
                }

                for item in parse_inline_list(val_raw) {
                    if !fm.tags.contains(&item) {
                        fm.tags.push(item);
                    }
                }
            } else {
                let (parsed, next_idx) = parse_scalar_or_block(lines, i, val_raw);
                i = next_idx;
                if !parsed.is_empty() {
                    match key {
                        "name" => fm.name = Some(parsed),
                        "description" => fm.description = Some(parsed),
                        "version" | "author" | "license" | "allowed-tools" | "tools" | "model"
                            if fm.extras.len() < 4 =>
                        {
                            fm.extras.push((key.to_string(), parsed));
                        }
                        _ => {}
                    }
                }
                i += 1;
                continue;
            }
        }
        i += 1;
    }

    fm
}

fn parse_scalar_or_block(lines: &[&str], idx: usize, val_raw: &str) -> (String, usize) {
    if is_block_scalar(val_raw) {
        let mut parts = Vec::new();
        let mut j = idx + 1;
        while j < lines.len() {
            let next = lines[j];
            if next.trim().is_empty() || next.starts_with([' ', '\t']) {
                let t = next.trim();
                if !t.is_empty() {
                    parts.push(t);
                }
                j += 1;
            } else {
                break;
            }
        }
        (parts.join(" "), j.saturating_sub(1))
    } else {
        (unquote_scalar(val_raw), idx)
    }
}

fn is_block_scalar(val: &str) -> bool {
    let head = val.split('#').next().unwrap_or("").trim();
    let Some(rest) = head.strip_prefix('|').or_else(|| head.strip_prefix('>')) else {
        return false;
    };
    rest.chars().all(|c| matches!(c, '-' | '+' | '1'..='9'))
}

fn parse_inline_list(val_raw: &str) -> Vec<String> {
    let inner = val_raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(val_raw);
    inner
        .split(',')
        .map(|part| unquote_scalar(part.trim()))
        .filter(|s| !s.is_empty())
        .collect()
}

fn unquote_scalar(val: &str) -> String {
    let v = val.trim();
    if v.len() >= 2
        && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')))
    {
        return v[1..v.len() - 1].trim().to_string();
    }
    if let Some(idx) = v.find(" #") {
        v[..idx].trim().to_string()
    } else {
        v.to_string()
    }
}

/// Renders structured YAML frontmatter badges/metadata followed by pre-wrapped styled Markdown lines.
/// Every returned `Line` is guaranteed to have display width `<= pane_width` (when `pane_width > 0`),
/// making scroll limits and scrollbar thumb positions 100% exact without `Paragraph::wrap` estimates.
#[cfg(test)]
pub(crate) fn render_skill_doc(
    doc: &ParsedSkillDoc,
    theme: Theme,
    pane_width: usize,
) -> Vec<Line<'static>> {
    render_skill_doc_with_metadata(doc, theme, pane_width).lines
}

pub(crate) fn render_skill_doc_with_metadata(
    doc: &ParsedSkillDoc,
    theme: Theme,
    pane_width: usize,
) -> RenderedDoc {
    let effective_width = pane_width.max(12);
    let fill_width = pane_width.min(effective_width).min(84);
    let mut out = BoundedLines::default();
    let mut headings = Vec::new();
    let mut code_blocks = Vec::new();
    let rule_len = effective_width.saturating_sub(1).clamp(10, 76);

    if let Some(fm) = &doc.frontmatter {
        render_frontmatter_card(&mut out, fm, theme, effective_width, fill_width);
    }

    render_markdown_body(
        &mut out,
        &mut headings,
        &mut code_blocks,
        &doc.body,
        theme,
        effective_width,
        rule_len,
    );

    let mut lines = out.finish(theme);
    if lines.is_empty() {
        lines.push(Line::from(Span::styled("(Empty SKILL.md)", theme.muted())));
    }
    RenderedDoc {
        lines,
        headings,
        code_blocks,
    }
}

/// Renders a non-Markdown companion file inside a skill package as a syntax-highlighted,
/// line-numbered code surface block pre-wrapped cleanly to `pane_width`.
#[cfg(test)]
pub(crate) fn render_numbered_file(
    rel_path: &str,
    content: &str,
    theme: Theme,
    pane_width: usize,
) -> Vec<Line<'static>> {
    render_numbered_file_with_metadata(rel_path, content, theme, pane_width).lines
}

pub(crate) fn render_numbered_file_with_metadata(
    rel_path: &str,
    content: &str,
    theme: Theme,
    pane_width: usize,
) -> RenderedDoc {
    let effective_width = pane_width.max(16);
    let surface_fill_width = pane_width.min(effective_width);
    let text = content.strip_prefix('\u{feff}').unwrap_or(content);
    let raw_lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).collect();
    let clean_lines: Vec<String> = raw_lines.iter().map(|l| l.replace('\t', "    ")).collect();
    let ext = extract_file_lang(rel_path);

    let mut prefix_spans = vec![
        Span::styled("╭─ ", theme.chrome()),
        Span::styled(rel_path.to_string(), theme.accent_bold()),
    ];
    if ext.is_empty() {
        prefix_spans.push(Span::raw(" "));
    } else {
        prefix_spans.push(Span::styled(format!(" ({ext}) "), theme.muted()));
    }
    let frame_w = effective_width.min(84);
    let (header_line, copy_chip_col, copy_chip_width) =
        build_code_header_line(prefix_spans, frame_w, effective_width, theme);

    let mut out = BoundedLines::with_capacity(clean_lines.len() + 2);
    out.push_line(header_line);
    render_highlighted_code_rows(
        &mut out,
        &clean_lines,
        &ext,
        "(empty file)",
        theme,
        effective_width,
        surface_fill_width,
    );
    let cap = frame_w.saturating_sub(1).max(4);
    out.push_line(Line::from(Span::styled(
        format!("╰{}", "─".repeat(cap)),
        theme.chrome(),
    )));

    let lines = out.finish(theme);
    let end_line_idx = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let code_blocks = vec![DocCodeBlock {
        lang: if ext.is_empty() {
            rel_path.to_string()
        } else {
            ext
        },
        content: raw_lines.join("\n"),
        header_line_idx: 0,
        end_line_idx,
        copy_chip_col,
        copy_chip_width,
    }];

    RenderedDoc {
        lines,
        headings: Vec::new(),
        code_blocks,
    }
}

fn build_code_header_line(
    mut header_spans: Vec<Span<'static>>,
    frame_w: usize,
    pane_width: usize,
    theme: Theme,
) -> (Line<'static>, u16, u16) {
    let target_w = frame_w.min(pane_width);
    let used_hdr = spans_width(&header_spans);
    let full_chip = " ⎘ Copy ";
    let full_w = display_width(full_chip);
    let compact_chip = " ⎘ ";
    let compact_w = display_width(compact_chip);

    if used_hdr + 2 + full_w < target_w {
        let lead = target_w - used_hdr - full_w - 1;
        header_spans.push(Span::styled("─".repeat(lead), theme.chrome()));
        let col = used_hdr + lead;
        header_spans.push(Span::styled(full_chip, theme.inline_chip()));
        header_spans.push(Span::styled("─", theme.chrome()));
        return (
            Line::from(header_spans),
            u16::try_from(col).unwrap_or(u16::MAX),
            u16::try_from(full_w).unwrap_or(0),
        );
    }

    if used_hdr + 1 + compact_w <= target_w {
        let lead = target_w - used_hdr - compact_w;
        header_spans.push(Span::styled("─".repeat(lead), theme.chrome()));
        let col = used_hdr + lead;
        header_spans.push(Span::styled(compact_chip, theme.inline_chip()));
        return (
            Line::from(header_spans),
            u16::try_from(col).unwrap_or(u16::MAX),
            u16::try_from(compact_w).unwrap_or(0),
        );
    }

    let trail = target_w.saturating_sub(used_hdr);
    if trail > 0 {
        header_spans.push(Span::styled("─".repeat(trail), theme.chrome()));
    }
    (Line::from(header_spans), 0, 0)
}

fn extract_file_lang(rel_path: &str) -> String {
    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    if let Some((_, ext)) = file_name.rsplit_once('.') {
        ext.to_ascii_lowercase()
    } else if file_name.eq_ignore_ascii_case("dockerfile") {
        "dockerfile".to_string()
    } else {
        String::new()
    }
}

fn render_highlighted_code_rows(
    out: &mut BoundedLines,
    clean_lines: &[String],
    lang: &str,
    empty_placeholder: &str,
    theme: Theme,
    effective_width: usize,
    surface_fill_width: usize,
) {
    if out.is_exhausted() {
        return;
    }
    let total = clean_lines.len().max(1);
    let digits = total.to_string().len().max(2);
    let base_code_style = theme.code_surface();
    let gutter_style = theme.code_gutter();

    if clean_lines.is_empty() {
        let gutter = format!("{:>width$} │ ", 1, width = digits);
        let mut row = vec![
            Span::styled(gutter, gutter_style),
            Span::styled(
                empty_placeholder.to_string(),
                base_code_style.patch(theme.muted()),
            ),
        ];
        pad_code_surface_row(&mut row, surface_fill_width, theme);
        out.push_line(Line::from(row));
        return;
    }

    let capped_lines = if clean_lines.len() > out.remaining_lines() {
        &clean_lines[..out.remaining_lines()]
    } else {
        clean_lines
    };
    let full_source = capped_lines.join("\n");
    let mut segments = SKILL_HIGHLIGHTER.highlight(lang, &full_source);
    segments.sort_by_key(|s| s.start);

    let cont_gutter = format!("{} │ ", " ".repeat(digits));
    let mut line_byte_start = 0usize;
    let mut seg_cursor = 0usize;

    for (idx, line_str) in capped_lines.iter().enumerate() {
        if out.is_exhausted() {
            break;
        }
        let line_no = idx + 1;
        let line_byte_end = line_byte_start + line_str.len();
        while seg_cursor < segments.len() && segments[seg_cursor].end <= line_byte_start {
            seg_cursor += 1;
        }

        let spans = build_highlighted_line_spans(
            line_str,
            line_byte_start,
            &segments[seg_cursor..],
            base_code_style,
            theme,
        );
        let first_gutter = format!("{line_no:>digits$} │ ");
        let (wrapped, truncated) = wrap_styled_spans_exact(
            &spans,
            vec![Span::styled(first_gutter, gutter_style)],
            vec![Span::styled(cont_gutter.clone(), gutter_style)],
            effective_width,
            out.remaining_lines(),
        );
        for mut line in wrapped {
            pad_code_surface_row(&mut line.spans, surface_fill_width, theme);
            if !out.push_line(line) {
                return;
            }
        }
        if truncated {
            out.mark_truncated();
            return;
        }

        line_byte_start = line_byte_end + 1;
    }

    if capped_lines.len() < clean_lines.len() {
        out.mark_truncated();
    }
}

fn build_highlighted_line_spans(
    line_str: &str,
    line_byte_start: usize,
    segments: &[StyleSegment],
    base_code_style: Style,
    theme: Theme,
) -> Vec<Span<'static>> {
    if line_str.is_empty() {
        return vec![Span::styled(String::new(), base_code_style)];
    }

    let line_byte_end = line_byte_start + line_str.len();
    let mut spans = Vec::new();
    let mut pos = 0usize;

    for seg in segments {
        if seg.start >= line_byte_end {
            break;
        }
        if seg.end <= line_byte_start {
            continue;
        }
        let rel_start = seg
            .start
            .saturating_sub(line_byte_start)
            .min(line_str.len());
        let rel_end = seg.end.saturating_sub(line_byte_start).min(line_str.len());
        if rel_end <= pos
            || rel_start >= rel_end
            || !line_str.is_char_boundary(rel_start)
            || !line_str.is_char_boundary(rel_end)
        {
            continue;
        }

        if rel_start > pos && line_str.is_char_boundary(pos) {
            spans.push(Span::styled(
                line_str[pos..rel_start].to_string(),
                base_code_style,
            ));
        }

        let token_style = adapt_syntax_style(seg.style, base_code_style, theme);
        spans.push(Span::styled(
            line_str[rel_start..rel_end].to_string(),
            token_style,
        ));
        pos = rel_end;
    }

    if pos < line_str.len() && line_str.is_char_boundary(pos) {
        spans.push(Span::styled(line_str[pos..].to_string(), base_code_style));
    }
    if spans.is_empty() {
        spans.push(Span::styled(line_str.to_string(), base_code_style));
    }
    spans
}

fn adapt_syntax_style(token_style: Style, base_code_style: Style, theme: Theme) -> Style {
    if theme.no_color {
        let mut plain = Style::new();
        if token_style.add_modifier.contains(Modifier::ITALIC) {
            plain = plain.italic().dim();
        }
        if token_style.add_modifier.contains(Modifier::BOLD) {
            plain = plain.bold();
        }
        plain
    } else {
        base_code_style.patch(token_style)
    }
}

fn pad_code_surface_row(spans: &mut Vec<Span<'static>>, target_width: usize, theme: Theme) {
    if theme.no_color || target_width == 0 {
        return;
    }
    let used = spans_width(spans);
    if used < target_width {
        spans.push(Span::styled(
            " ".repeat(target_width - used),
            theme.code_surface(),
        ));
    }
}

/// Highlights all case-insensitive occurrences of `query` across pre-wrapped lines.
/// Returns `(highlighted_lines, match_line_indices)` where each entry in `match_line_indices`
/// is the 0-based line index of that match.
pub(crate) fn highlight_lines_for_search(
    lines: &[Line<'static>],
    query: &str,
    current_match: usize,
    theme: Theme,
) -> (Vec<Line<'static>>, Vec<u16>) {
    let q_chars: Vec<char> = query.chars().map(|c| c.to_ascii_lowercase()).collect();
    if q_chars.is_empty() {
        return (lines.to_vec(), Vec::new());
    }

    let mut out_lines = Vec::with_capacity(lines.len());
    let mut match_lines = Vec::new();
    let mut match_counter = 0usize;

    for (line_idx, line) in lines.iter().enumerate() {
        let mut chars: Vec<(char, Style)> = Vec::new();
        for span in &line.spans {
            for ch in span.content.chars() {
                chars.push((ch, span.style));
            }
        }

        if chars.len() < q_chars.len() {
            out_lines.push(line.clone());
            continue;
        }

        let lower: Vec<char> = chars.iter().map(|(c, _)| c.to_ascii_lowercase()).collect();
        let mut highlights: Vec<Option<bool>> = vec![None; chars.len()];
        let mut pos = 0usize;
        let mut found_in_line = false;
        while pos + q_chars.len() <= lower.len() {
            if lower[pos..pos + q_chars.len()] == q_chars[..] {
                let is_current = match_counter == current_match;
                for slot in &mut highlights[pos..pos + q_chars.len()] {
                    *slot = Some(is_current);
                }
                match_lines.push(u16::try_from(line_idx).unwrap_or(u16::MAX));
                match_counter += 1;
                found_in_line = true;
                pos += q_chars.len();
            } else {
                pos += 1;
            }
        }

        if !found_in_line {
            out_lines.push(line.clone());
            continue;
        }

        let mut rebuilt_spans: Vec<Span<'static>> = Vec::new();
        let mut buf = String::new();
        let mut cur_style: Option<Style> = None;

        for ((ch, base_style), hl) in chars.into_iter().zip(highlights) {
            let eff_style = match hl {
                Some(true) => base_style.patch(theme.search_match_current()),
                Some(false) => base_style.patch(theme.search_match()),
                None => base_style,
            };
            if cur_style == Some(eff_style) {
                buf.push(ch);
            } else {
                if let Some(st) = cur_style
                    && !buf.is_empty()
                {
                    rebuilt_spans.push(Span::styled(std::mem::take(&mut buf), st));
                }
                cur_style = Some(eff_style);
                buf.push(ch);
            }
        }
        if let Some(st) = cur_style
            && !buf.is_empty()
        {
            rebuilt_spans.push(Span::styled(buf, st));
        }
        out_lines.push(Line::from(rebuilt_spans));
    }

    (out_lines, match_lines)
}

fn pad_card_surface_row(spans: &mut Vec<Span<'static>>, target_width: usize, theme: Theme) {
    if theme.no_color || target_width == 0 {
        return;
    }
    let used = spans_width(spans);
    if used < target_width {
        spans.push(Span::styled(
            " ".repeat(target_width - used),
            theme.card_surface(),
        ));
    }
}

fn render_frontmatter_card(
    out: &mut BoundedLines,
    fm: &DocFrontmatter,
    theme: Theme,
    pane_width: usize,
    fill_width: usize,
) {
    let card_w = pane_width.min(84);
    let card_surface = theme.card_surface();
    let card_bar = theme.card_accent_bar();

    let mut top_spans = vec![Span::styled("╭─ ", theme.chrome())];
    if let Some(name) = &fm.name {
        top_spans.push(Span::styled(format!("◆ {name}"), theme.frontmatter_name()));
    } else {
        top_spans.push(Span::styled("◆ skill", theme.frontmatter_name()));
    }
    for (k, v) in &fm.extras {
        top_spans.push(Span::raw("  "));
        top_spans.push(Span::styled(format!("{k}: "), theme.muted()));
        let val_style = if v.starts_with("https://") || v.starts_with("http://") {
            theme.link()
        } else {
            theme.accent()
        };
        top_spans.push(Span::styled(v.clone(), val_style));
    }
    top_spans.push(Span::raw(" "));
    let top_used = spans_width(&top_spans);
    if top_used <= card_w {
        let trail = card_w.saturating_sub(top_used);
        if trail > 0 {
            top_spans.push(Span::styled("─".repeat(trail), theme.chrome()));
        }
        out.push_line(Line::from(top_spans));
    } else {
        let mut inner_hdr = Vec::new();
        if let Some(name) = &fm.name {
            inner_hdr.push(Span::styled(format!("◆ {name}"), theme.frontmatter_name()));
        }
        for (k, v) in &fm.extras {
            if !inner_hdr.is_empty() {
                inner_hdr.push(Span::raw("  "));
            }
            inner_hdr.push(Span::styled(format!("{k}: "), theme.muted()));
            inner_hdr.push(Span::styled(v.clone(), theme.accent()));
        }
        let (wrapped, truncated) = wrap_styled_spans(
            &inner_hdr,
            vec![Span::styled("╭─ ", theme.chrome())],
            vec![Span::styled("┃  ", card_bar)],
            card_w,
            out.remaining_lines(),
        );
        out.extend_lines(wrapped, truncated);
    }

    if let Some(desc) = &fm.description {
        let desc_spans =
            parse_inline_spans(desc, card_surface.patch(theme.frontmatter_desc()), theme);
        let (wrapped, truncated) = wrap_styled_spans(
            &desc_spans,
            vec![Span::styled("┃ ", card_bar)],
            vec![Span::styled("┃ ", card_bar)],
            card_w,
            out.remaining_lines(),
        );
        for mut line in wrapped {
            pad_card_surface_row(&mut line.spans, fill_width, theme);
            if !out.push_line(line) {
                return;
            }
        }
        if truncated {
            out.mark_truncated();
            return;
        }
    }

    if !fm.tags.is_empty() {
        let mut tag_spans = Vec::new();
        for (idx, tag) in fm.tags.iter().enumerate() {
            if idx > 0 {
                tag_spans.push(Span::styled(" ", card_surface));
            }
            tag_spans.push(Span::styled(format!("[#{tag}]"), theme.tag_chip()));
        }
        let (wrapped, truncated) = wrap_styled_spans(
            &tag_spans,
            vec![
                Span::styled("┃ ", card_bar),
                Span::styled("tags ", card_surface.patch(theme.muted())),
            ],
            vec![
                Span::styled("┃ ", card_bar),
                Span::styled("     ", card_surface),
            ],
            card_w,
            out.remaining_lines(),
        );
        for mut line in wrapped {
            pad_card_surface_row(&mut line.spans, fill_width, theme);
            if !out.push_line(line) {
                return;
            }
        }
        if truncated {
            out.mark_truncated();
            return;
        }
    }

    let bottom_len = card_w.saturating_sub(1).max(4);
    out.push_line(Line::from(Span::styled(
        format!("╰{}", "─".repeat(bottom_len)),
        theme.chrome(),
    )));
    out.push_line(Line::from(""));
}

pub(crate) fn display_width(s: &str) -> usize {
    Span::raw(s).width()
}

pub(crate) fn char_display_width(ch: char) -> usize {
    let mut buf = [0u8; 4];
    Span::raw(ch.encode_utf8(&mut buf) as &str).width()
}

fn span_str_width(s: &str) -> usize {
    display_width(s)
}

fn char_width(ch: char) -> usize {
    char_display_width(ch)
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(Span::width).sum()
}

fn push_styled_char(spans: &mut Vec<Span<'static>>, ch: char, style: Style) {
    if let Some(last) = spans.last_mut()
        && last.style == style
    {
        last.content.to_mut().push(ch);
        return;
    }
    spans.push(Span::styled(ch.to_string(), style));
}

fn push_styled_slice(spans: &mut Vec<Span<'static>>, piece: &[(char, Style)]) {
    for &(ch, style) in piece {
        push_styled_char(spans, ch, style);
    }
}

struct WrapToken {
    is_ws: bool,
    chars: Vec<(char, Style)>,
    width: usize,
}

fn tokenize_styled_spans(content: &[Span<'static>]) -> Vec<WrapToken> {
    let mut tokens: Vec<WrapToken> = Vec::new();
    for span in content {
        for ch in span.content.chars() {
            let is_ws = ch.is_whitespace();
            let w = if is_ws { 1 } else { char_width(ch) };
            if let Some(last) = tokens.last_mut()
                && last.is_ws == is_ws
            {
                last.chars.push((ch, span.style));
                last.width += w;
            } else {
                tokens.push(WrapToken {
                    is_ws,
                    chars: vec![(ch, span.style)],
                    width: w,
                });
            }
        }
    }
    tokens
}

/// Word-wraps styled inline spans to `max_width`, prepending `first_prefix` on row 0
/// and `rest_prefix` (hanging indent / quote bar) on wrapped continuation rows.
/// Returns `(lines, truncated)` when `max_lines` is reached.
fn wrap_styled_spans(
    content: &[Span<'static>],
    first_prefix: Vec<Span<'static>>,
    rest_prefix: Vec<Span<'static>>,
    max_width: usize,
    max_lines: usize,
) -> (Vec<Line<'static>>, bool) {
    if max_lines == 0 {
        return (Vec::new(), true);
    }
    let effective_max = max_width.max(8);
    let tokens = tokenize_styled_spans(content);

    let first_pw = spans_width(&first_prefix);
    let rest_pw = spans_width(&rest_prefix);
    let first_avail = effective_max.saturating_sub(first_pw).max(4);
    let rest_avail = effective_max.saturating_sub(rest_pw).max(4);

    if tokens.is_empty() {
        return (vec![Line::from(first_prefix)], false);
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut cur_spans = first_prefix;
    let mut cur_used = 0usize;
    let mut cur_budget = first_avail;
    let mut pending_space: Option<Style> = None;

    for tok in tokens {
        let tok_chars = tok.chars;
        let tok_w = tok.width;
        if tok.is_ws {
            if cur_used > 0
                && let Some(&(_, st)) = tok_chars.first()
            {
                pending_space = Some(st);
            }
            continue;
        }
        let space_w = usize::from(pending_space.is_some() && cur_used > 0);
        if cur_used > 0 && cur_used + space_w + tok_w <= cur_budget {
            if let Some(sp_style) = pending_space.take() {
                push_styled_char(&mut cur_spans, ' ', sp_style);
                cur_used += 1;
            }
            push_styled_slice(&mut cur_spans, &tok_chars);
            cur_used += tok_w;
            continue;
        }

        if cur_used > 0 {
            lines.push(Line::from(std::mem::take(&mut cur_spans)));
            if lines.len() >= max_lines {
                return (lines, true);
            }
            cur_spans.clone_from(&rest_prefix);
            cur_used = 0;
            cur_budget = rest_avail;
        }
        pending_space = None;

        if tok_w <= cur_budget {
            push_styled_slice(&mut cur_spans, &tok_chars);
            cur_used = tok_w;
        } else {
            // Hard-break an oversized token (e.g. long URL or hash) at column boundary.
            for (ch, st) in tok_chars {
                let cw = char_width(ch);
                if cur_used > 0 && cur_used + cw > cur_budget {
                    lines.push(Line::from(std::mem::take(&mut cur_spans)));
                    if lines.len() >= max_lines {
                        return (lines, true);
                    }
                    cur_spans.clone_from(&rest_prefix);
                    cur_used = 0;
                    cur_budget = rest_avail;
                }
                push_styled_char(&mut cur_spans, ch, st);
                cur_used += cw;
            }
        }
    }

    if cur_used > 0 || lines.is_empty() {
        if lines.len() >= max_lines {
            return (lines, true);
        }
        lines.push(Line::from(cur_spans));
    }
    (lines, false)
}

/// Exact character-preserving line wrapper for preformatted code lines (preserves leading spaces).
/// Returns `(lines, truncated)` when `max_lines` is reached.
fn wrap_styled_spans_exact(
    content: &[Span<'static>],
    first_prefix: Vec<Span<'static>>,
    rest_prefix: Vec<Span<'static>>,
    max_width: usize,
    max_lines: usize,
) -> (Vec<Line<'static>>, bool) {
    if max_lines == 0 {
        return (Vec::new(), true);
    }
    let effective_max = max_width.max(8);
    let first_avail = effective_max
        .saturating_sub(spans_width(&first_prefix))
        .max(4);
    let rest_avail = effective_max
        .saturating_sub(spans_width(&rest_prefix))
        .max(4);

    let mut chars: Vec<(char, Style)> = Vec::new();
    for span in content {
        for ch in span.content.chars() {
            chars.push((ch, span.style));
        }
    }
    if chars.is_empty() {
        return (vec![Line::from(first_prefix)], false);
    }

    let mut lines = Vec::new();
    let mut cur_spans = first_prefix;
    let mut cur_used = 0usize;
    let mut cur_budget = first_avail;

    for (ch, st) in chars {
        let cw = char_width(ch);
        if cur_used > 0 && cur_used + cw > cur_budget {
            lines.push(Line::from(std::mem::take(&mut cur_spans)));
            if lines.len() >= max_lines {
                return (lines, true);
            }
            cur_spans.clone_from(&rest_prefix);
            cur_used = 0;
            cur_budget = rest_avail;
        }
        push_styled_char(&mut cur_spans, ch, st);
        cur_used += cw;
    }

    if cur_used > 0 || lines.is_empty() {
        if lines.len() >= max_lines {
            return (lines, true);
        }
        lines.push(Line::from(cur_spans));
    }
    (lines, false)
}

fn render_markdown_body(
    out: &mut BoundedLines,
    headings: &mut Vec<DocHeading>,
    code_blocks: &mut Vec<DocCodeBlock>,
    body: &str,
    theme: Theme,
    pane_width: usize,
    rule_len: usize,
) {
    let raw_lines: Vec<&str> = body.lines().map(|l| l.trim_end_matches('\r')).collect();
    let mut i = 0usize;
    let mut prev_blank = false;

    while i < raw_lines.len() && !out.is_exhausted() {
        let line = raw_lines[i];
        let trimmed = line.trim();

        // 1. Fenced code blocks (` ``` ` or ` ~~~ `) with tree-sitter/Pkl syntax highlighting & gutters
        if let Some((fence, lang)) = parse_fence_open(trimmed) {
            prev_blank = false;
            let header_line_idx = u16::try_from(out.len()).unwrap_or(u16::MAX);
            let lang_label = if lang.is_empty() { "code" } else { lang };
            let frame_w = pane_width.min(84);
            let prefix_spans = vec![
                Span::styled("╭─ ", theme.chrome()),
                Span::styled(lang_label.to_string(), theme.code_lang_badge()),
                Span::raw(" "),
            ];
            let (header_line, copy_chip_col, copy_chip_width) =
                build_code_header_line(prefix_spans, frame_w, pane_width, theme);
            if !out.push_line(header_line) {
                break;
            }

            i += 1;
            let mut raw_code_lines = Vec::new();
            let mut code_lines = Vec::new();
            while i < raw_lines.len() {
                let code_line = raw_lines[i];
                let code_trimmed = code_line.trim();
                if let Some(rest) = code_trimmed.strip_prefix(fence)
                    && rest.trim().is_empty()
                {
                    i += 1;
                    break;
                }
                raw_code_lines.push(code_line);
                code_lines.push(code_line.replace('\t', "    "));
                i += 1;
            }

            render_highlighted_code_rows(
                out,
                &code_lines,
                lang,
                "",
                theme,
                pane_width,
                frame_w.min(pane_width),
            );

            let cap_len = frame_w.saturating_sub(1).max(4);
            out.push_line(Line::from(Span::styled(
                format!("╰{}", "─".repeat(cap_len)),
                theme.chrome(),
            )));
            let end_line_idx = u16::try_from(out.len()).unwrap_or(u16::MAX);
            code_blocks.push(DocCodeBlock {
                lang: lang.to_string(),
                content: raw_code_lines.join("\n"),
                header_line_idx,
                end_line_idx,
                copy_chip_col,
                copy_chip_width,
            });
            continue;
        }

        // 2. Blank lines
        if trimmed.is_empty() {
            if !prev_blank && !out.is_empty() {
                out.push_line(Line::from(""));
                prev_blank = true;
            }
            i += 1;
            continue;
        }
        prev_blank = false;

        // 3. Horizontal rule
        if is_horizontal_rule(trimmed) {
            out.push_line(Line::from(Span::styled(
                "─".repeat(rule_len),
                theme.chrome(),
            )));
            i += 1;
            continue;
        }

        // 4. ATX headings
        if let Some((level, heading_text)) = parse_atx_heading(trimmed) {
            let line_idx = u16::try_from(out.len()).unwrap_or(u16::MAX);
            let (prefix, style) = match level {
                1 => ("▌ ", theme.md_h1()),
                2 => ("▪ ", theme.md_h2()),
                3 => ("▸ ", theme.md_h3()),
                _ => ("· ", theme.bold()),
            };
            let inline = parse_inline_spans(heading_text, style, theme);
            let plain_title: String = inline.iter().map(|s| s.content.as_ref()).collect();
            if !plain_title.trim().is_empty() {
                headings.push(DocHeading {
                    level: u8::try_from(level).unwrap_or(4),
                    title: plain_title,
                    line_idx,
                });
            }
            let first_p = if prefix.is_empty() {
                Vec::new()
            } else {
                vec![Span::styled(prefix.to_string(), style)]
            };
            let rest_p = if prefix.is_empty() {
                Vec::new()
            } else {
                vec![Span::raw(" ".repeat(span_str_width(prefix)))]
            };
            let (wrapped, truncated) =
                wrap_styled_spans(&inline, first_p, rest_p, pane_width, out.remaining_lines());
            out.extend_lines(wrapped, truncated);
            i += 1;
            continue;
        }

        // 5. Blockquotes (join contiguous lines of equal depth, wrap with `▎ ` continuation)
        if let Some((depth, first_quote)) = parse_blockquote(trimmed) {
            let mut joined = first_quote.trim().to_string();
            i += 1;
            while i < raw_lines.len() {
                let next_trimmed = raw_lines[i].trim();
                if let Some((next_depth, next_rest)) = parse_blockquote(next_trimmed)
                    && next_depth == depth
                    && !next_rest.trim().is_empty()
                {
                    if !joined.is_empty() {
                        joined.push(' ');
                    }
                    joined.push_str(next_rest.trim());
                    i += 1;
                } else {
                    break;
                }
            }
            // Clamp visual quote depth to pane width so deep `>>>...` chains cannot
            // crowd out content width or multiply prefix allocations across wrapped lines.
            let max_visual_depth = pane_width
                .saturating_sub(8)
                .checked_div(4)
                .unwrap_or(1)
                .clamp(1, MAX_QUOTE_DEPTH);
            let visual_depth = depth.min(max_visual_depth);
            let bar = "▎ ".repeat(visual_depth);
            let inline = parse_inline_spans(&joined, theme.md_quote(), theme);
            let (wrapped, truncated) = wrap_styled_spans(
                &inline,
                vec![Span::styled(bar.clone(), theme.quote_bar())],
                vec![Span::styled(bar, theme.quote_bar())],
                pane_width,
                out.remaining_lines(),
            );
            out.extend_lines(wrapped, truncated);
            continue;
        }

        // 6. Contiguous pipe-table block (`| ... |`)
        if is_pipe_table_line(trimmed) {
            let start = i;
            while i < raw_lines.len() && is_pipe_table_line(raw_lines[i].trim()) {
                i += 1;
            }
            render_pipe_table(&raw_lines[start..i], out, theme, pane_width);
            continue;
        }

        // 7. List & task items with exact hanging indent
        if let Some(parsed_item) = parse_list_item_parts(line, theme, pane_width) {
            let mut item_text = parsed_item.body.to_string();
            i += 1;
            while i < raw_lines.len() {
                let next_raw = raw_lines[i];
                let next_trim = next_raw.trim();
                if next_trim.is_empty()
                    || parse_fence_open(next_trim).is_some()
                    || is_horizontal_rule(next_trim)
                    || parse_atx_heading(next_trim).is_some()
                    || parse_blockquote(next_trim).is_some()
                    || is_pipe_table_line(next_trim)
                    || parse_list_item_parts(next_raw, theme, pane_width).is_some()
                {
                    break;
                }
                let next_indent = leading_indent_spaces(next_raw);
                if next_indent >= 2 {
                    if !item_text.is_empty() {
                        item_text.push(' ');
                    }
                    item_text.push_str(next_trim);
                    i += 1;
                } else {
                    break;
                }
            }
            let inline = parse_inline_spans(&item_text, Style::default(), theme);
            let hanging_w = spans_width(&parsed_item.first_prefix);
            let rest_prefix = vec![Span::raw(" ".repeat(hanging_w))];
            let (wrapped, truncated) = wrap_styled_spans(
                &inline,
                parsed_item.first_prefix,
                rest_prefix,
                pane_width,
                out.remaining_lines(),
            );
            out.extend_lines(wrapped, truncated);
            continue;
        }

        // 8. Paragraphs (reflow contiguous plain lines unless hard-broken with trailing spaces/`\`)
        let mut para = trimmed.to_string();
        let mut hard_break = line.ends_with("  ") || line.ends_with('\\');
        if line.ends_with('\\') && para.len() > 1 {
            para.pop();
        }
        i += 1;
        while !hard_break && i < raw_lines.len() {
            let next_raw = raw_lines[i];
            let next_trim = next_raw.trim();
            if next_trim.is_empty()
                || parse_fence_open(next_trim).is_some()
                || is_horizontal_rule(next_trim)
                || parse_atx_heading(next_trim).is_some()
                || parse_blockquote(next_trim).is_some()
                || is_pipe_table_line(next_trim)
                || parse_list_item_parts(next_raw, theme, pane_width).is_some()
            {
                break;
            }
            para.push(' ');
            para.push_str(next_trim);
            hard_break = next_raw.ends_with("  ") || next_raw.ends_with('\\');
            if next_raw.ends_with('\\') && para.len() > 1 {
                para.pop();
            }
            i += 1;
        }
        let inline = parse_inline_spans(&para, Style::default(), theme);
        let (wrapped, truncated) = wrap_styled_spans(
            &inline,
            Vec::new(),
            Vec::new(),
            pane_width,
            out.remaining_lines(),
        );
        out.extend_lines(wrapped, truncated);
    }
}

fn parse_fence_open(trimmed: &str) -> Option<(&'static str, &str)> {
    if let Some(rest) = trimmed.strip_prefix("```") {
        let lang = rest.split_whitespace().next().unwrap_or("");
        Some(("```", lang))
    } else if let Some(rest) = trimmed.strip_prefix("~~~") {
        let lang = rest.split_whitespace().next().unwrap_or("");
        Some(("~~~", lang))
    } else {
        None
    }
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    for marker in ['-', '*', '_'] {
        let count = trimmed.chars().filter(|&c| c == marker).count();
        if count >= 3 && trimmed.chars().all(|c| c == marker || c == ' ') {
            return true;
        }
    }
    false
}

fn parse_atx_heading(trimmed: &str) -> Option<(usize, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = &trimmed[hashes..];
        if let Some(stripped) = rest.strip_prefix(' ') {
            return Some((hashes, stripped.trim()));
        }
    }
    None
}

fn parse_blockquote(trimmed: &str) -> Option<(usize, &str)> {
    if !trimmed.starts_with('>') {
        return None;
    }
    let mut rest = trimmed;
    let mut depth = 0usize;
    while let Some(after) = rest.strip_prefix('>') {
        depth += 1;
        rest = after.strip_prefix(' ').unwrap_or(after);
    }
    Some((depth.max(1), rest))
}

fn leading_indent_spaces(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

struct ListItemParts<'a> {
    first_prefix: Vec<Span<'static>>,
    body: &'a str,
}

fn parse_list_item_parts(line: &str, theme: Theme, pane_width: usize) -> Option<ListItemParts<'_>> {
    let max_indent = pane_width.saturating_sub(8) / 2;
    let indent_spaces = leading_indent_spaces(line).min(max_indent.min(MAX_LIST_INDENT));
    let trimmed = line.trim_start();

    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(marker) {
            let mut first_prefix = Vec::new();
            if indent_spaces > 0 {
                first_prefix.push(Span::raw(" ".repeat(indent_spaces)));
            }
            if let Some(task) = rest.strip_prefix("[ ] ") {
                first_prefix.push(Span::styled("☐ ".to_string(), theme.warn_bold()));
                return Some(ListItemParts {
                    first_prefix,
                    body: task,
                });
            }
            if let Some(task) = rest
                .strip_prefix("[x] ")
                .or_else(|| rest.strip_prefix("[X] "))
            {
                first_prefix.push(Span::styled("☑ ".to_string(), theme.ok_bold()));
                return Some(ListItemParts {
                    first_prefix,
                    body: task,
                });
            }
            let bullet = if indent_spaces >= 2 { "◦ " } else { "• " };
            first_prefix.push(Span::styled(bullet.to_string(), theme.md_bullet()));
            return Some(ListItemParts {
                first_prefix,
                body: rest,
            });
        }
    }

    let digit_bytes = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_bytes > 0 && digit_bytes <= 4 {
        let after_digits = &trimmed[digit_bytes..];
        if let Some(rest) = after_digits
            .strip_prefix(". ")
            .or_else(|| after_digits.strip_prefix(") "))
        {
            let delim = &after_digits[..1];
            let num = &trimmed[..digit_bytes];
            let mut first_prefix = Vec::new();
            if indent_spaces > 0 {
                first_prefix.push(Span::raw(" ".repeat(indent_spaces)));
            }
            first_prefix.push(Span::styled(format!("{num}{delim} "), theme.md_bullet()));
            return Some(ListItemParts {
                first_prefix,
                body: rest,
            });
        }
    }

    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColAlign {
    Left,
    Center,
    Right,
}

fn is_pipe_table_line(trimmed: &str) -> bool {
    trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.len() > 2
}

fn split_pipe_cells(trimmed: &str, max_cols: usize) -> (Vec<String>, bool) {
    let inner = &trimmed[1..trimmed.len() - 1];
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut in_ticks = false;
    let mut chars = inner.chars().peekable();
    let mut cols_truncated = false;
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            cur.push('|');
            let _ = chars.next();
            continue;
        }
        if ch == '`' {
            in_ticks = !in_ticks;
            cur.push(ch);
            continue;
        }
        if ch == '|' && !in_ticks {
            if cells.len() + 1 >= max_cols {
                cols_truncated = true;
                break;
            }
            cells.push(std::mem::take(&mut cur).trim().to_string());
        } else {
            cur.push(ch);
        }
    }
    if cells.len() < max_cols {
        cells.push(cur.trim().to_string());
    }
    (cells, cols_truncated)
}

fn parse_table_separator(cells: &[String]) -> Option<Vec<ColAlign>> {
    if cells.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(cells.len());
    for cell in cells {
        let t = cell.trim();
        if t.is_empty() {
            return None;
        }
        let dash_count = t.chars().filter(|&c| c == '-').count();
        if dash_count == 0 || !t.chars().all(|c| matches!(c, '-' | ':' | ' ')) {
            return None;
        }
        let left = t.starts_with(':');
        let right = t.ends_with(':');
        aligns.push(match (left, right) {
            (true, true) => ColAlign::Center,
            (false, true) => ColAlign::Right,
            _ => ColAlign::Left,
        });
    }
    Some(aligns)
}

fn render_pipe_table(raw_rows: &[&str], out: &mut BoundedLines, theme: Theme, pane_width: usize) {
    enum ParsedRow {
        Separator,
        Cells(Vec<String>),
    }

    if out.is_exhausted() {
        return;
    }

    let max_initial_rows = raw_rows.len().min(MAX_TABLE_CELLS);
    let mut parsed_rows = Vec::with_capacity(max_initial_rows);
    let mut col_count = 0usize;
    let mut alignments: Vec<ColAlign> = Vec::new();
    let mut first_sep_idx: Option<usize> = None;
    let mut table_truncated = raw_rows.len() > max_initial_rows;

    for (idx, raw) in raw_rows.iter().take(max_initial_rows).enumerate() {
        let (cells, cols_capped) = split_pipe_cells(raw.trim(), MAX_TABLE_COLUMNS);
        if cols_capped {
            table_truncated = true;
        }
        col_count = col_count.max(cells.len()).min(MAX_TABLE_COLUMNS);
        if let Some(aligns) = parse_table_separator(&cells) {
            if first_sep_idx.is_none() {
                first_sep_idx = Some(idx);
                alignments = aligns;
            }
            parsed_rows.push(ParsedRow::Separator);
        } else {
            parsed_rows.push(ParsedRow::Cells(cells));
        }
    }

    if col_count == 0 {
        return;
    }

    // Enforce total expanded cell budget (`rows * col_count <= MAX_TABLE_CELLS`) before
    // computing column widths or expanding sparse rows.
    let max_rows_for_budget = (MAX_TABLE_CELLS / col_count).max(1);
    if parsed_rows.len() > max_rows_for_budget {
        parsed_rows.truncate(max_rows_for_budget);
        table_truncated = true;
    }

    alignments.truncate(col_count);
    while alignments.len() < col_count {
        alignments.push(ColAlign::Left);
    }
    let has_header = first_sep_idx.is_some_and(|idx| idx > 0);

    let mut natural = vec![3usize; col_count];
    for (row_idx, row) in parsed_rows.iter().enumerate() {
        if let ParsedRow::Cells(cells) = row {
            let is_header = has_header && first_sep_idx == Some(row_idx + 1);
            let base = if is_header {
                theme.md_table_header()
            } else {
                Style::default()
            };
            for (c_idx, cell) in cells.iter().take(col_count).enumerate() {
                let spans = parse_inline_spans(cell, base, theme);
                natural[c_idx] = natural[c_idx].max(spans_width(&spans));
            }
        }
    }

    // Frame overhead: `│ ` (2) + (col_count - 1) * ` │ ` (3) + ` │` (2) = 3 * col_count + 1.
    let frame_overhead = 3 * col_count + 1;
    let budget = pane_width.saturating_sub(frame_overhead);
    let col_widths = compute_table_col_widths(&natural, budget);
    let segs: Vec<String> = col_widths.iter().map(|&w| "─".repeat(w)).collect();
    let fits_box = frame_overhead + col_widths.iter().sum::<usize>() <= pane_width;

    if fits_box
        && !out.push_line(Line::from(Span::styled(
            format!("╭─{}─╮", segs.join("─┬─")),
            theme.chrome(),
        )))
    {
        return;
    }

    for (row_idx, row) in parsed_rows.iter().enumerate() {
        if out.is_exhausted() {
            return;
        }
        match row {
            ParsedRow::Separator => {
                if !out.push_line(Line::from(Span::styled(
                    format!("├─{}─┤", segs.join("─┼─")),
                    theme.chrome(),
                ))) {
                    return;
                }
            }
            ParsedRow::Cells(cells) => {
                let is_header = has_header && first_sep_idx == Some(row_idx + 1);
                let base = if is_header {
                    theme.md_table_header()
                } else {
                    Style::default()
                };
                let max_cell_lines = out.remaining_lines().max(1);
                let mut wrapped_cols: Vec<Vec<Line<'static>>> = Vec::with_capacity(col_count);
                let mut row_height = 1usize;
                for (c_idx, &col_w) in col_widths.iter().enumerate() {
                    let cell_str = cells.get(c_idx).map_or("", String::as_str);
                    let inline = parse_inline_spans(cell_str, base, theme);
                    let (wrapped, cell_truncated) = wrap_table_cell(&inline, col_w, max_cell_lines);
                    if cell_truncated {
                        table_truncated = true;
                    }
                    row_height = row_height.max(wrapped.len());
                    wrapped_cols.push(wrapped);
                }

                for sub_row in 0..row_height {
                    let mut spans = vec![Span::styled("│ ".to_string(), theme.chrome())];
                    for (c_idx, &col_w) in col_widths.iter().enumerate() {
                        if c_idx > 0 {
                            spans.push(Span::styled(" │ ".to_string(), theme.chrome()));
                        }
                        let cell_line = wrapped_cols[c_idx].get(sub_row);
                        let content_w = cell_line.map_or(0, Line::width);
                        let pad = col_w.saturating_sub(content_w);
                        let (left_pad, right_pad) = match alignments[c_idx] {
                            ColAlign::Left => (0, pad),
                            ColAlign::Right => (pad, 0),
                            ColAlign::Center => (pad / 2, pad - pad / 2),
                        };
                        if left_pad > 0 {
                            spans.push(Span::raw(" ".repeat(left_pad)));
                        }
                        if let Some(cl) = cell_line {
                            spans.extend(cl.spans.iter().cloned());
                        }
                        if right_pad > 0 {
                            spans.push(Span::raw(" ".repeat(right_pad)));
                        }
                    }
                    spans.push(Span::styled(" │".to_string(), theme.chrome()));
                    if !out.push_line(Line::from(spans)) {
                        return;
                    }
                }
            }
        }
    }

    if fits_box {
        out.push_line(Line::from(Span::styled(
            format!("╰─{}─╯", segs.join("─┴─")),
            theme.chrome(),
        )));
    }
    if table_truncated {
        out.push_line(Line::from(Span::styled(
            "… (table truncated to preview limit)",
            theme.muted(),
        )));
    }
}

fn compute_table_col_widths(natural: &[usize], budget: usize) -> Vec<usize> {
    let cols = natural.len();
    if cols == 0 {
        return Vec::new();
    }
    let min_col = if budget >= cols * 3 {
        3
    } else if budget >= cols {
        budget / cols
    } else {
        1
    };
    let total_natural: usize = natural.iter().sum();
    if total_natural <= budget {
        return natural.iter().map(|&w| w.max(min_col)).collect();
    }
    if budget <= cols * min_col {
        return vec![min_col; cols];
    }

    let mut widths = vec![0usize; cols];
    let mut fixed = vec![false; cols];
    let mut remaining_budget = budget;
    let mut remaining_cols = cols;

    loop {
        let fair = remaining_budget / remaining_cols.max(1);
        let mut settled_any = false;
        for idx in 0..cols {
            if !fixed[idx] && natural[idx] <= fair {
                let w = natural[idx].max(min_col);
                widths[idx] = w;
                fixed[idx] = true;
                remaining_budget = remaining_budget.saturating_sub(w);
                remaining_cols = remaining_cols.saturating_sub(1);
                settled_any = true;
            }
        }
        if !settled_any || remaining_cols == 0 {
            break;
        }
    }

    if let Some(equal_share) = remaining_budget.checked_div(remaining_cols) {
        let unsettled_nat: usize = (0..cols)
            .filter(|&idx| !fixed[idx])
            .map(|idx| natural[idx])
            .sum();
        let mut assigned = 0usize;
        let unsettled_indices: Vec<usize> = (0..cols).filter(|&idx| !fixed[idx]).collect();
        for (pos, &idx) in unsettled_indices.iter().enumerate() {
            if pos + 1 == unsettled_indices.len() {
                widths[idx] = remaining_budget.saturating_sub(assigned).max(min_col);
            } else {
                let share = (remaining_budget * natural[idx])
                    .checked_div(unsettled_nat)
                    .unwrap_or(equal_share)
                    .max(min_col);
                widths[idx] = share;
                assigned += share;
            }
        }
    }

    widths
}

fn wrap_table_cell(
    content: &[Span<'static>],
    col_width: usize,
    max_lines: usize,
) -> (Vec<Line<'static>>, bool) {
    if max_lines == 0 {
        return (Vec::new(), true);
    }
    let max_w = col_width.max(1);
    let tokens = tokenize_styled_spans(content);
    if tokens.is_empty() {
        return (vec![Line::from("")], false);
    }

    let mut lines = Vec::new();
    let mut cur_spans: Vec<Span<'static>> = Vec::new();
    let mut cur_used = 0usize;
    let mut pending_space: Option<Style> = None;

    for tok in tokens {
        let tok_chars = tok.chars;
        let tok_w = tok.width;
        if tok.is_ws {
            if cur_used > 0
                && let Some(&(_, st)) = tok_chars.first()
            {
                pending_space = Some(st);
            }
            continue;
        }
        let space_w = usize::from(pending_space.is_some() && cur_used > 0);
        if cur_used > 0 && cur_used + space_w + tok_w <= max_w {
            if let Some(sp_st) = pending_space.take() {
                push_styled_char(&mut cur_spans, ' ', sp_st);
                cur_used += 1;
            }
            push_styled_slice(&mut cur_spans, &tok_chars);
            cur_used += tok_w;
            continue;
        }
        if cur_used > 0 {
            lines.push(Line::from(std::mem::take(&mut cur_spans)));
            if lines.len() >= max_lines {
                return (lines, true);
            }
            cur_used = 0;
        }
        pending_space = None;
        if tok_w <= max_w {
            push_styled_slice(&mut cur_spans, &tok_chars);
            cur_used = tok_w;
        } else {
            for (ch, st) in tok_chars {
                let cw = char_width(ch);
                if cur_used > 0 && cur_used + cw > max_w {
                    lines.push(Line::from(std::mem::take(&mut cur_spans)));
                    if lines.len() >= max_lines {
                        return (lines, true);
                    }
                    cur_used = 0;
                }
                push_styled_char(&mut cur_spans, ch, st);
                cur_used += cw;
            }
        }
    }
    if cur_used > 0 || lines.is_empty() {
        if lines.len() >= max_lines {
            return (lines, true);
        }
        lines.push(Line::from(cur_spans));
    }
    (lines, false)
}

/// Parses inline Markdown spans (`` `code` ``, `***bold+italic***`, `**bold**`, `*italic*`,
/// `~~strikethrough~~`, `[label](url)`, and backslash escapes) in linear time.
pub(crate) fn parse_inline_spans(text: &str, base: Style, theme: Theme) -> Vec<Span<'static>> {
    parse_inline_spans_depth(text, base, theme, 0)
}

fn parse_inline_spans_depth(
    text: &str,
    base: Style,
    theme: Theme,
    depth: usize,
) -> Vec<Span<'static>> {
    if depth >= MAX_INLINE_RECURSION {
        return vec![Span::styled(text.to_string(), base)];
    }

    let mut spans = Vec::new();
    let mut plain = String::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;

    let link_matches = precompute_markdown_links(text);
    let backtick_runs = precompute_backtick_runs(text);
    let mut no_triple_star = false;
    let mut no_triple_under = false;
    let mut no_double_star = false;
    let mut no_double_under = false;
    let mut no_tilde = false;
    let mut no_italic_star_until = 0usize;
    let mut no_italic_under_until = 0usize;

    let flush_plain = |plain: &mut String, spans: &mut Vec<Span<'static>>| {
        if !plain.is_empty() {
            spans.push(Span::styled(std::mem::take(plain), base));
        }
    };

    while i < bytes.len() {
        // 0. Backslash escape (`\*`, `` \` ``, `\_`, `\[`, etc.)
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_punctuation() {
            plain.push(bytes[i + 1] as char);
            i += 2;
            continue;
        }

        // 1. Inline code span (`...` or ``...``)
        if bytes[i] == b'`' {
            let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            let content_start = i + ticks;
            if let Some(close_pos) = find_next_backtick_run(&backtick_runs, ticks, content_start) {
                flush_plain(&mut plain, &mut spans);
                let raw_code = &text[content_start..close_pos];
                let code = if raw_code.len() >= 2
                    && raw_code.starts_with(' ')
                    && raw_code.ends_with(' ')
                {
                    &raw_code[1..raw_code.len() - 1]
                } else {
                    raw_code
                };
                let display = if theme.no_color {
                    format!("`{code}`")
                } else {
                    code.to_string()
                };
                spans.push(Span::styled(display, base.patch(theme.md_inline_code())));
                i = close_pos + ticks;
                continue;
            }
            // Emit the entire unmatched backtick run at once so nested ticks aren't re-evaluated.
            plain.push_str(&text[i..content_start]);
            i = content_start;
            continue;
        }

        // 2. Bold + Italic (***...*** or ___...___)
        if i + 5 < bytes.len()
            && ((bytes[i] == b'*'
                && bytes[i + 1] == b'*'
                && bytes[i + 2] == b'*'
                && !no_triple_star)
                || (bytes[i] == b'_'
                    && bytes[i + 1] == b'_'
                    && bytes[i + 2] == b'_'
                    && !no_triple_under))
        {
            let is_star = bytes[i] == b'*';
            let delim = &text[i..i + 3];
            let content_start = i + 3;
            match text[content_start..].find(delim) {
                Some(end_rel) if end_rel > 0 => {
                    flush_plain(&mut plain, &mut spans);
                    let inner = &text[content_start..content_start + end_rel];
                    spans.extend(parse_inline_spans_depth(
                        inner,
                        base.patch(theme.bold().patch(theme.italic())),
                        theme,
                        depth + 1,
                    ));
                    i = content_start + end_rel + 3;
                    continue;
                }
                None => {
                    if is_star {
                        no_triple_star = true;
                    } else {
                        no_triple_under = true;
                    }
                }
                Some(_) => {}
            }
        }

        // 3. Bold (**...** or __...__)
        if i + 3 < bytes.len()
            && ((bytes[i] == b'*' && bytes[i + 1] == b'*' && !no_double_star)
                || (bytes[i] == b'_' && bytes[i + 1] == b'_' && !no_double_under))
        {
            let is_star = bytes[i] == b'*';
            let delim = &text[i..i + 2];
            let content_start = i + 2;
            match text[content_start..].find(delim) {
                Some(end_rel) if end_rel > 0 => {
                    flush_plain(&mut plain, &mut spans);
                    let inner = &text[content_start..content_start + end_rel];
                    spans.extend(parse_inline_spans_depth(
                        inner,
                        base.patch(theme.bold()),
                        theme,
                        depth + 1,
                    ));
                    i = content_start + end_rel + 2;
                    continue;
                }
                None => {
                    if is_star {
                        no_double_star = true;
                    } else {
                        no_double_under = true;
                    }
                }
                Some(_) => {}
            }
        }

        // 4. Strikethrough (~~...~~)
        if i + 3 < bytes.len() && bytes[i] == b'~' && bytes[i + 1] == b'~' && !no_tilde {
            let content_start = i + 2;
            match text[content_start..].find("~~") {
                Some(end_rel) if end_rel > 0 => {
                    flush_plain(&mut plain, &mut spans);
                    let inner = &text[content_start..content_start + end_rel];
                    spans.extend(parse_inline_spans_depth(
                        inner,
                        base.patch(theme.md_strikethrough()),
                        theme,
                        depth + 1,
                    ));
                    i = content_start + end_rel + 2;
                    continue;
                }
                None => {
                    no_tilde = true;
                }
                Some(_) => {}
            }
        }

        // 5. Angle-bracket autolink `<https://...>` / `<http://...>`
        if bytes[i] == b'<'
            && (text[i + 1..].starts_with("https://") || text[i + 1..].starts_with("http://"))
            && let Some(end_rel) = find_autolink_close(&text[i + 1..])
        {
            flush_plain(&mut plain, &mut spans);
            let url = &text[i + 1..i + 1 + end_rel];
            spans.push(Span::styled(url.to_string(), base.patch(theme.link())));
            spans.push(Span::styled("⬈".to_string(), base.patch(theme.accent())));
            i += end_rel + 2;
            continue;
        }

        // 6. Markdown link [label](url) — O(1) lookup from precomputed delimiter table
        if bytes[i] == b'['
            && let Some(&(close_bracket, close_paren)) = link_matches.get(&i)
        {
            flush_plain(&mut plain, &mut spans);
            let label = &text[i + 1..close_bracket];
            let url = text[close_bracket + 2..close_paren].trim();
            let clean_label = label
                .strip_prefix('`')
                .and_then(|s| s.strip_suffix('`'))
                .unwrap_or(label);
            spans.push(Span::styled(
                clean_label.to_string(),
                base.patch(theme.md_link()),
            ));
            if url.starts_with("https://") || url.starts_with("http://") {
                spans.push(Span::styled("⬈".to_string(), base.patch(theme.accent())));
            }
            if !url.is_empty() && url != label && url != clean_label {
                spans.push(Span::styled(" (".to_string(), base.patch(theme.muted())));
                spans.push(Span::styled(
                    url.to_string(),
                    base.patch(theme.link_url_tail()),
                ));
                spans.push(Span::styled(")".to_string(), base.patch(theme.muted())));
            }
            i = close_paren + 1;
            continue;
        }

        // 7. Bare URLs `https://...` / `http://...`
        if (text[i..].starts_with("https://") || text[i..].starts_with("http://"))
            && is_bare_url_boundary(text, i)
            && let Some(url_len) = scan_bare_url_len(&text[i..])
        {
            flush_plain(&mut plain, &mut spans);
            let url = &text[i..i + url_len];
            spans.push(Span::styled(url.to_string(), base.patch(theme.link())));
            spans.push(Span::styled("⬈".to_string(), base.patch(theme.accent())));
            i += url_len;
            continue;
        }

        // 8. Italic (*...* or word-boundary _..._)
        if (bytes[i] == b'*' || bytes[i] == b'_') && is_valid_italic_open(text, i) {
            let is_star = bytes[i] == b'*';
            let failed_until = if is_star {
                no_italic_star_until
            } else {
                no_italic_under_until
            };
            if i >= failed_until {
                let marker = bytes[i] as char;
                let content_start = i + 1;
                match find_italic_close(&text[content_start..], marker) {
                    Ok(end_rel) => {
                        flush_plain(&mut plain, &mut spans);
                        let inner = &text[content_start..content_start + end_rel];
                        spans.push(Span::styled(inner.to_string(), base.patch(theme.italic())));
                        i = content_start + end_rel + 1;
                        continue;
                    }
                    Err(scanned_to_rel) => {
                        let boundary = content_start + scanned_to_rel;
                        if is_star {
                            no_italic_star_until = boundary;
                        } else {
                            no_italic_under_until = boundary;
                        }
                    }
                }
            }
        }

        if let Some(ch) = text[i..].chars().next() {
            plain.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    flush_plain(&mut plain, &mut spans);
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), base));
    }
    spans
}

/// Scans an angle-bracket autolink target, stopping at the first `>`, `<`, or whitespace
/// so unmatched `<https://...` prefixes never rescan the remaining paragraph.
fn find_autolink_close(rest: &str) -> Option<usize> {
    for (idx, ch) in rest.char_indices() {
        if ch == '>' {
            return Some(idx);
        }
        if ch == '<' || ch.is_whitespace() {
            return None;
        }
    }
    None
}

/// Precomputes all valid `[label](url)` delimiter matches in `text` in `O(n)` time.
/// Maps each opening `[` byte offset to `(close_bracket_idx, close_paren_idx)`.
fn precompute_markdown_links(text: &str) -> HashMap<usize, (usize, usize)> {
    let bytes = text.as_bytes();
    if !bytes.contains(&b'[')
        || !bytes.contains(&b']')
        || !bytes.contains(&b'(')
        || !bytes.contains(&b')')
    {
        return HashMap::new();
    }

    // Pass 1: Match `(` ... `)` pairs that could close a link target (`](...)`).
    // Only track parentheses once a `](` opens a candidate target; reset at `\n`.
    let mut paren_stack: Vec<usize> = Vec::new();
    let mut paren_match: HashMap<usize, usize> = HashMap::new();
    for (idx, &b) in bytes.iter().enumerate() {
        match b {
            b'\n' => paren_stack.clear(),
            b'(' => {
                if !paren_stack.is_empty() || (idx > 0 && bytes[idx - 1] == b']') {
                    paren_stack.push(idx);
                }
            }
            b')' => {
                if let Some(open) = paren_stack.pop() {
                    paren_match.insert(open, idx);
                }
            }
            _ => {}
        }
    }

    if paren_match.is_empty() {
        return HashMap::new();
    }

    // Pass 2: Match balanced `[` ... `]` pairs (respecting `\` escapes, resetting at `\n`).
    let mut bracket_stack: Vec<usize> = Vec::new();
    let mut link_matches: HashMap<usize, (usize, usize)> = HashMap::new();
    let mut idx = 0usize;
    while idx < bytes.len() {
        match bytes[idx] {
            b'\\' if idx + 1 < bytes.len() => {
                idx += 2;
                continue;
            }
            b'\n' => bracket_stack.clear(),
            b'[' => bracket_stack.push(idx),
            b']' => {
                if let Some(open) = bracket_stack.pop()
                    && idx > open + 1
                    && bytes.get(idx + 1).copied() == Some(b'(')
                    && let Some(&close_paren) = paren_match.get(&(idx + 1))
                {
                    link_matches.insert(open, (idx, close_paren));
                }
            }
            _ => {}
        }
        idx += 1;
    }

    link_matches
}

/// Precomputes sorted byte offsets of all maximal backtick runs grouped by run length
/// in a single `O(n)` pass so distinct unmatched backtick lengths never rescan the suffix.
fn precompute_backtick_runs(text: &str) -> HashMap<usize, Vec<usize>> {
    let bytes = text.as_bytes();
    if !bytes.contains(&b'`') {
        return HashMap::new();
    }
    let mut runs: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'`' {
            let run = bytes[idx..].iter().take_while(|&&b| b == b'`').count();
            runs.entry(run).or_default().push(idx);
            idx += run;
        } else {
            idx += 1;
        }
    }
    runs
}

/// Finds the first backtick run of exact length `ticks` starting at or after `from_pos`.
fn find_next_backtick_run(
    runs: &HashMap<usize, Vec<usize>>,
    ticks: usize,
    from_pos: usize,
) -> Option<usize> {
    let positions = runs.get(&ticks)?;
    let slot = positions.partition_point(|&pos| pos < from_pos);
    positions.get(slot).copied()
}

fn is_bare_url_boundary(text: &str, pos: usize) -> bool {
    if pos == 0 {
        return true;
    }
    let prev = text[..pos].chars().next_back().unwrap_or(' ');
    prev.is_whitespace() || matches!(prev, '(' | '[' | '"' | '\'' | '<' | ':')
}

fn scan_bare_url_len(s: &str) -> Option<usize> {
    let mut end = 0usize;
    let mut open_parens = 0usize;
    let mut close_parens = 0usize;
    let mut open_brackets = 0usize;
    let mut close_brackets = 0usize;
    for (idx, ch) in s.char_indices() {
        if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'' | '`') {
            break;
        }
        match ch {
            '(' => open_parens += 1,
            ')' => close_parens += 1,
            '[' => open_brackets += 1,
            ']' => close_brackets += 1,
            _ => {}
        }
        end = idx + ch.len_utf8();
    }
    while end > 0 {
        let last = s[..end].chars().next_back().unwrap_or(' ');
        if matches!(last, '.' | ',' | ';' | ':' | '!' | '?') {
            end -= last.len_utf8();
        } else if last == ')' {
            if close_parens > open_parens {
                close_parens -= 1;
                end -= 1;
            } else {
                break;
            }
        } else if last == ']' {
            if close_brackets > open_brackets {
                close_brackets -= 1;
                end -= 1;
            } else {
                break;
            }
        } else {
            break;
        }
    }
    let min_prefix = if s.starts_with("https://") { 9 } else { 8 };
    (end > min_prefix).then_some(end)
}

fn is_valid_italic_open(text: &str, pos: usize) -> bool {
    let marker = text.as_bytes()[pos];
    let after = text[pos + 1..].chars().next();
    let Some(next_ch) = after else {
        return false;
    };
    if next_ch.is_whitespace() || next_ch == marker as char {
        return false;
    }
    if marker == b'_' && pos > 0 {
        let prev_ch = text[..pos].chars().next_back().unwrap_or(' ');
        if prev_ch.is_alphanumeric() {
            return false;
        }
    }
    true
}

/// Returns `Ok(end_rel)` on a valid closing italic delimiter, or `Err(scanned_to_rel)`
/// indicating how far the scan reached before failing (newline or end of slice).
fn find_italic_close(rest: &str, marker: char) -> Result<usize, usize> {
    for (idx, ch) in rest.char_indices() {
        if ch == '\n' {
            return Err(idx + 1);
        }
        if ch == marker && idx > 0 {
            let prev = rest[..idx].chars().next_back().unwrap_or(' ');
            if prev.is_whitespace() {
                continue;
            }
            if marker == '_' {
                let after = rest[idx + ch.len_utf8()..].chars().next();
                if after.is_some_and(char::is_alphanumeric) {
                    continue;
                }
            }
            return Ok(idx);
        }
    }
    Err(rest.len())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn unmatched_brackets_parse_in_linear_time() {
        let theme = Theme::new(true);
        let inputs = [
            "[".repeat(100_000),
            "[a".repeat(50_000),
            format!("{}](", "[".repeat(50_000)),
        ];
        for input in &inputs {
            let start = Instant::now();
            let spans = parse_inline_spans(input, Style::default(), theme);
            assert!(
                start.elapsed().as_secs() < 2,
                "unmatched brackets took {:?} (expected linear time)",
                start.elapsed()
            );
            let combined: String = spans.iter().map(|s| s.content.as_ref()).collect();
            assert_eq!(combined, *input);
        }

        let autolinks = "<https://example.com".repeat(10_000);
        let start = Instant::now();
        let spans = parse_inline_spans(&autolinks, Style::default(), theme);
        assert!(
            start.elapsed().as_secs() < 2,
            "unclosed autolinks took {:?} (expected linear time)",
            start.elapsed()
        );
        assert!(!spans.is_empty());

        // Distinct unmatched backtick run lengths (1, 2, 3, ..., 400).
        let mut distinct_ticks = String::new();
        for len in 1..=400 {
            for _ in 0..len {
                distinct_ticks.push('`');
            }
            distinct_ticks.push('a');
        }
        let start = Instant::now();
        let spans = parse_inline_spans(&distinct_ticks, Style::default(), theme);
        assert!(
            start.elapsed().as_secs() < 2,
            "distinct unmatched backtick runs took {:?} (expected linear time)",
            start.elapsed()
        );
        let combined: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(combined, distinct_ticks);
    }

    #[test]
    fn trailing_url_brackets_scan_in_linear_time() {
        let base = "https://example.com/path";
        let with_parens = format!("{base}{}", ")".repeat(100_000));
        let start = Instant::now();
        assert_eq!(scan_bare_url_len(&with_parens), Some(base.len()));
        assert!(
            start.elapsed().as_secs() < 2,
            "trailing parens took {:?} (expected linear time)",
            start.elapsed()
        );

        let with_brackets = format!("{base}{}", "]".repeat(100_000));
        let start = Instant::now();
        assert_eq!(scan_bare_url_len(&with_brackets), Some(base.len()));
        assert!(
            start.elapsed().as_secs() < 2,
            "trailing brackets took {:?} (expected linear time)",
            start.elapsed()
        );

        let wiki = "https://en.wikipedia.org/wiki/Rust_(programming_language)))";
        assert_eq!(
            scan_bare_url_len(wiki),
            Some("https://en.wikipedia.org/wiki/Rust_(programming_language)".len())
        );
    }

    #[test]
    fn markdown_links_with_escapes_and_nested_parens_parse() {
        let theme = Theme::new(true);
        let text = r"See [Rust \[1\]](https://example.com/a_(b)) and [a](unclosed [ok](https://ok.example).";
        let spans = parse_inline_spans(text, Style::default(), theme);
        let combined: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(combined.contains(r"Rust \[1\]⬈ (https://example.com/a_(b))"));
        assert!(combined.contains("ok⬈ (https://ok.example)"));
    }

    #[test]
    fn sparse_wide_table_is_bounded_by_column_and_cell_limits() {
        let theme = Theme::new(true);
        let mut body = String::new();
        // 500-column header followed by 2,000 sparse 1-column rows.
        body.push('|');
        for idx in 0..500 {
            body.push_str(&format!("c{idx}|"));
        }
        body.push('\n');
        body.push('|');
        for _ in 0..500 {
            body.push_str("---|");
        }
        body.push('\n');
        for _ in 0..2_000 {
            body.push_str("|x|\n");
        }

        let doc = ParsedSkillDoc {
            frontmatter: None,
            body,
        };
        let start = Instant::now();
        let rendered = render_skill_doc_with_metadata(&doc, theme, 80);
        assert!(
            start.elapsed().as_secs() < 2,
            "sparse wide table took {:?}",
            start.elapsed()
        );
        assert!(rendered.lines.len() <= MAX_RENDERED_LINES + 1);
        let total_bytes: usize = rendered
            .lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .map(|s| s.content.len())
            .sum();
        assert!(total_bytes <= MAX_RENDERED_BYTES + 256);
        let text: String = rendered
            .lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("truncated"));
    }

    #[test]
    fn deep_blockquote_prefix_is_clamped_to_pane_width() {
        let theme = Theme::new(true);
        let prefix = "> ".repeat(500);
        let content = "word ".repeat(200);
        let doc = ParsedSkillDoc {
            frontmatter: None,
            body: format!("{prefix}{content}"),
        };
        let rendered = render_skill_doc_with_metadata(&doc, theme, 40);
        assert!(!rendered.lines.is_empty());
        assert!(rendered.lines.len() <= MAX_RENDERED_LINES + 1);
        for line in &rendered.lines {
            assert!(
                line.width() <= 40,
                "blockquote line exceeded pane width: {}",
                line.width()
            );
        }
    }

    #[test]
    fn cumulative_render_budget_truncates_oversized_document() {
        let theme = Theme::new(true);
        let mut body = String::new();
        for idx in 0..10_000 {
            body.push_str(&format!("- Item number {idx} with some text\n"));
        }
        let doc = ParsedSkillDoc {
            frontmatter: None,
            body,
        };
        let rendered = render_skill_doc_with_metadata(&doc, theme, 80);
        assert_eq!(rendered.lines.len(), MAX_RENDERED_LINES + 1);
        let last: String = rendered
            .lines
            .last()
            .expect("truncation notice")
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(last.contains("preview truncated"));
    }

    #[test]
    fn discover_rendered_preview_cache_reuses_and_invalidates() {
        use super::super::app::DiscoverRenderedPreviewCache;

        let mut cache = DiscoverRenderedPreviewCache::default();
        let theme = Theme::new(false);
        let first_ptr = cache.get_or_render("# Hello\n\nWorld", theme, 60).as_ptr();
        let second_ptr = cache.get_or_render("# Hello\n\nWorld", theme, 60).as_ptr();
        assert_eq!(
            first_ptr, second_ptr,
            "unchanged inputs should reuse cached lines"
        );

        let key_before = cache.key.clone();
        let _ = cache.get_or_render("# Hello\n\nWorld", theme, 40);
        assert_ne!(cache.key, key_before, "width change must invalidate cache");

        let key_after_width = cache.key.clone();
        let _ = cache.get_or_render("# Hello\n\nDifferent", theme, 40);
        assert_ne!(
            cache.key, key_after_width,
            "content change must invalidate cache"
        );
    }
}
