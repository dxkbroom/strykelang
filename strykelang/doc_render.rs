//! Render raw hover-doc markdown (from `lsp::doc_text_for`) into a terminal
//! display string. Same visual surface as the `stryke docs` interactive
//! browser — bold topic heading, dim rule, bold-yellow inline `backticks`,
//! and fenced code with box chrome + Tree-sitter highlight colors — but
//! without the pager chrome (header/footer banner, page navigation hints),
//! so a single doc page can be returned by the `docs(TOPIC)` builtin and
//! printed inline at the REPL.
//!
//! Colors are conditional: callers pass `colored=true` only when stdout is
//! a TTY so piped / file-redirected output stays clean.

use std::{ops::Range, sync::OnceLock};

use tree_sitter::{Parser, Query, QueryCursor, StreamingIterator};

const ANSI_RESET: &str = "\x1b[0m";
const ANSI_DIM: &str = "\x1b[2m";
const ANSI_BOLD: &str = "\x1b[1m";
const ANSI_CYAN: &str = "\x1b[36m";
const ANSI_BRIGHT_CYAN: &str = "\x1b[96m";
const ANSI_BLUE: &str = "\x1b[34m";
const ANSI_MAGENTA: &str = "\x1b[35m";
const ANSI_YELLOW: &str = "\x1b[33m";
const ANSI_GREEN: &str = "\x1b[32m";
const ANSI_WHITE: &str = "\x1b[97m";

/// Palette for one highlight role (empty strings when `colored` is false).
struct Palette {
    reset: &'static str,
    dim: &'static str,
    bold: &'static str,
    cyan: &'static str,
    bright_cyan: &'static str,
    blue: &'static str,
    magenta: &'static str,
    yellow: &'static str,
    green: &'static str,
    white: &'static str,
}

impl Palette {
    fn new(colored: bool) -> Self {
        if colored {
            Self {
                reset: ANSI_RESET,
                dim: ANSI_DIM,
                bold: ANSI_BOLD,
                cyan: ANSI_CYAN,
                bright_cyan: ANSI_BRIGHT_CYAN,
                blue: ANSI_BLUE,
                magenta: ANSI_MAGENTA,
                yellow: ANSI_YELLOW,
                green: ANSI_GREEN,
                white: ANSI_WHITE,
            }
        } else {
            Self {
                reset: "",
                dim: "",
                bold: "",
                cyan: "",
                bright_cyan: "",
                blue: "",
                magenta: "",
                yellow: "",
                green: "",
                white: "",
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Keyword,
    Function,
    Type,
    String,
    Number,
    Comment,
    Parameter,
    Code,
}

#[derive(Debug)]
struct Highlight {
    span: Range<usize>,
    kind: Kind,
}

/// Render a doc page (heading + rule + body) for terminal display.
/// `text` is the raw markdown returned by `lsp::doc_text_for`. When
/// `colored` is false, ANSI sequences are stripped to empty strings so
/// the output is plain UTF-8 suitable for files / pipes / non-tty sinks.
pub fn render_doc(topic: &str, text: &str, colored: bool) -> String {
    let p = Palette::new(colored);
    let rule_len = topic.chars().count().clamp(20, 76);
    let mut out = String::with_capacity(text.len() + 256);
    out.push_str(&format!(
        "{bold}{cyan}{topic}{reset}\n",
        bold = p.bold,
        cyan = p.bright_cyan,
        topic = topic,
        reset = p.reset
    ));
    out.push_str(&format!(
        "{dim}{}{reset}\n",
        "─".repeat(rule_len),
        dim = p.dim,
        reset = p.reset
    ));
    out.push_str(&render_body_with_palette(text, &p, ""));
    out
}

/// Render markdown body lines (prose + fenced code) with optional leading
/// indent on every emitted line. Shared by `render_doc` and the interactive
/// `stryke docs` pager content path.
pub fn render_body(text: &str, colored: bool, indent: &str) -> String {
    render_body_with_palette(text, &Palette::new(colored), indent)
}

fn render_body_with_palette(text: &str, p: &Palette, indent: &str) -> String {
    let mut out = String::with_capacity(text.len() + 256);
    let mut lines = text.split('\n').peekable();
    while let Some(line) = lines.next() {
        if let Some(info) = line.strip_prefix("```") {
            let lang = info.trim();
            let mut code_lines: Vec<&str> = Vec::new();
            for next in lines.by_ref() {
                if next.starts_with("```") {
                    break;
                }
                code_lines.push(next);
            }
            out.push_str(&render_fenced_code(lang, &code_lines.join("\n"), p, indent));
            continue;
        }
        if line.trim().is_empty() {
            out.push('\n');
        } else {
            // Inline code: bold yellow.
            let inline = format!("{}{}", p.bold, p.yellow);
            out.push_str(indent);
            out.push_str(&render_inline_code(line, &inline, p.reset));
            out.push('\n');
        }
    }
    out
}

/// Fence chrome: title bar, `│`-prefixed highlighted lines, footer.
/// `code` may contain embedded newlines; trailing newline optional.
pub fn render_fenced_block(lang: &str, code: &str, colored: bool, indent: &str) -> String {
    render_fenced_code(lang, code, &Palette::new(colored), indent)
}

fn render_fenced_code(lang: &str, code: &str, p: &Palette, indent: &str) -> String {
    // Doc fences are often labeled `perl` for historical LSP reasons; show
    // `stryke` so the chrome matches the language the user is reading.
    let title = match lang {
        "" | "perl" | "pl" | "stryke" | "strykelang" | "stk" => "stryke",
        other => other,
    };
    let highlights = if is_stryke_lang(lang) {
        highlight_fragment(code).unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut out = String::new();
    out.push_str(indent);
    out.push_str(&format!(
        "  {bold}{blue}┌ {title}{reset}\n",
        bold = p.bold,
        blue = p.blue,
        title = title,
        reset = p.reset
    ));
    let body = code.strip_suffix('\n').unwrap_or(code);
    let mut offset = 0;
    for line in body.split('\n') {
        out.push_str(indent);
        out.push_str(&format!(
            "  {dim}│{reset} ",
            dim = p.dim,
            reset = p.reset
        ));
        out.push_str(&paint_line(line, offset, &highlights, p));
        out.push('\n');
        // Advance past the line and the newline that followed it in `code`
        // (or past just the line when this is the last segment).
        offset += line.len();
        if offset < code.len() && code.as_bytes().get(offset) == Some(&b'\n') {
            offset += 1;
        }
    }
    out.push_str(indent);
    out.push_str(&format!(
        "  {dim}└{reset}\n",
        dim = p.dim,
        reset = p.reset
    ));
    out
}

fn is_stryke_lang(lang: &str) -> bool {
    matches!(
        lang,
        "" | "perl" | "pl" | "stryke" | "strykelang" | "stk"
    )
}

fn paint(p: &Palette, kind: Kind, text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let color = match kind {
        Kind::Keyword => p.magenta,
        Kind::Function => p.blue,
        Kind::Type => p.cyan,
        Kind::String => p.green,
        Kind::Number => p.yellow,
        Kind::Comment => p.dim,
        Kind::Parameter => p.green,
        Kind::Code => p.white,
    };
    format!("{color}{text}{reset}", color = color, text = text, reset = p.reset)
}

fn paint_line(line: &str, offset: usize, highlights: &[Highlight], p: &Palette) -> String {
    let end = offset + line.len();
    let mut out = String::with_capacity(line.len() + 32);
    let mut consumed = 0;
    for highlight in highlights
        .iter()
        .take_while(|item| item.span.start < end)
    {
        let start = highlight.span.start.saturating_sub(offset).max(consumed);
        let stop = highlight.span.end.saturating_sub(offset).min(line.len());
        if start >= stop {
            continue;
        }
        out.push_str(&paint(p, Kind::Code, &line[consumed..start]));
        out.push_str(&paint(p, highlight.kind, &line[start..stop]));
        consumed = stop;
    }
    out.push_str(&paint(p, Kind::Code, &line[consumed..]));
    out
}

fn kind_for_capture(name: &str) -> Option<Kind> {
    match name {
        "keyword"
        | "keyword.function"
        | "keyword.return"
        | "keyword.operator"
        | "keyword.phaser"
        | "keyword.type"
        | "conditional"
        | "conditional.ternary"
        | "repeat"
        | "exception"
        | "include"
        | "constant.builtin" => Some(Kind::Keyword),
        "comment" | "text" | "preproc" => Some(Kind::Comment),
        "number" => Some(Kind::Number),
        "string"
        | "string.escape"
        | "string.regex"
        | "string.special"
        | "character"
        | "character.special" => Some(Kind::String),
        "type" | "type.interface" => Some(Kind::Type),
        "function"
        | "function.call"
        | "function.builtin"
        | "method"
        | "method.call"
        | "attribute" => Some(Kind::Function),
        "variable.parameter"
        | "variable.scalar"
        | "variable.array"
        | "variable.hash"
        | "variable.builtin"
        | "variable" => Some(Kind::Parameter),
        _ => None,
    }
}

fn highlight_query() -> &'static Query {
    static QUERY: OnceLock<Query> = OnceLock::new();
    QUERY.get_or_init(|| {
        let language = tree_sitter::Language::new(tree_sitter_strykelang::LANGUAGE);
        Query::new(&language, tree_sitter_strykelang::HIGHLIGHTS_QUERY)
            .expect("stryke highlights.scm must match the grammar")
    })
}

/// Collect highlight spans for a fence body via the StrykeLang Tree-sitter
/// grammar and its `highlights.scm` query.
fn highlight_fragment(code: &str) -> Result<Vec<Highlight>, String> {
    let language = tree_sitter::Language::new(tree_sitter_strykelang::LANGUAGE);
    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| e.to_string())?;
    let tree = parser
        .parse(code, None)
        .ok_or_else(|| "tree-sitter parse returned None".to_string())?;
    let query = highlight_query();
    let mut cursor = QueryCursor::new();
    let mut captures = cursor.captures(query, tree.root_node(), code.as_bytes());
    let mut highlights = Vec::new();
    while let Some((matched, index)) = captures.next() {
        let capture = matched.captures[*index];
        let name = query.capture_names()[capture.index as usize];
        let Some(mut kind) = kind_for_capture(name) else {
            continue;
        };
        let span = capture.node.byte_range();
        if span.is_empty() || span.end > code.len() {
            continue;
        }
        let text = &code[span.clone()];
        let node_kind = capture.node.kind();
        // Multiplication `* 2` is often parsed as a typeglob; skip those.
        if node_kind == "glob"
            && text.starts_with('*')
            && text[1..].chars().next().is_some_and(|c| c.is_whitespace())
        {
            continue;
        }
        // Bare `_` in blocks is the implicit arg, not a function name.
        if text == "_" {
            kind = Kind::Parameter;
        }
        // Numeric barewords (`2` inside a misparsed glob) paint as numbers.
        if matches!(kind, Kind::Parameter) && text.chars().all(|c| c.is_ascii_digit()) {
            kind = Kind::Number;
        }
        highlights.push(Highlight { span, kind });
    }
    highlights.sort_by_key(|h| (h.span.start, h.span.end));
    Ok(highlights)
}

/// Replace `` `backtick` `` spans with `color`-prefixed / `reset`-suffixed
/// runs. Unmatched trailing backticks pass through unchanged so doc text
/// containing literal `` ` `` (e.g. shell snippets) doesn't corrupt the
/// terminal state.
pub fn render_inline_code(line: &str, color: &str, reset: &str) -> String {
    let mut out = String::with_capacity(line.len() + 64);
    let mut in_tick = false;
    for ch in line.chars() {
        if ch == '`' {
            if in_tick {
                out.push_str(reset);
            } else {
                out.push_str(color);
            }
            in_tick = !in_tick;
        } else {
            out.push(ch);
        }
    }
    if in_tick {
        out.push_str(reset);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_mode_strips_ansi() {
        let r = render_doc("pmap", "Hello `world`", false);
        assert!(
            !r.contains('\x1b'),
            "plain mode must not emit ANSI: {:?}",
            r
        );
        assert!(r.contains("pmap"));
        assert!(r.contains("Hello world"), "body text preserved: {:?}", r);
    }

    #[test]
    fn colored_mode_wraps_inline_ticks() {
        let r = render_doc("pmap", "Hello `world`", true);
        assert!(
            r.contains("\x1b[1m\x1b[33m") || r.contains("\x1b[33m"),
            "inline code must be bold yellow: {:?}",
            r
        );
        assert!(r.contains("\x1b[0m"), "colored must reset: {:?}", r);
    }

    #[test]
    fn code_fence_uses_box_chrome_and_hides_markers() {
        let r = render_doc("pmap", "intro\n```perl\nmy $x = 1\n```\nafter", true);
        assert!(!r.contains("```"), "fence markers must be hidden: {:?}", r);
        assert!(r.contains('┌'), "must draw title bar: {:?}", r);
        assert!(r.contains('│'), "must draw gutter: {:?}", r);
        assert!(r.contains('└'), "must draw footer: {:?}", r);
        assert!(
            r.contains("stryke"),
            "perl fences display as stryke: {:?}",
            r
        );
    }

    #[test]
    fn code_fence_highlights_keyword_and_sigil() {
        let r = render_doc("t", "```\nvar @out = pmap { _ * 2 }\n```", true);
        assert!(
            r.contains("\x1b[35m"),
            "keyword should be magenta: {:?}",
            r
        );
        assert!(
            r.contains("\x1b[32m"),
            "sigil should use green/parameter: {:?}",
            r
        );
        let green_runs = r.matches("\x1b[32m").count();
        let magenta_runs = r.matches("\x1b[35m").count();
        assert!(
            magenta_runs >= 1 && green_runs >= 1,
            "expected mixed colors, got magenta={magenta_runs} green={green_runs}: {r:?}"
        );
    }

    #[test]
    fn treesitter_highlights_typed_params() {
        let r = render_doc("t", "```\nfn add($x: Int, $y: Int) { $x }\n```", true);
        let cyan = r.matches("\x1b[36m").count();
        assert!(
            cyan >= 1,
            "Int annotations should be cyan Type, got {cyan}: {r:?}"
        );
    }

    #[test]
    fn highlight_fragment_finds_keywords() {
        let source = "var $x = 1\n";
        let highlights = highlight_fragment(source).expect("parse");
        assert!(
            highlights.iter().any(|h| {
                h.kind == Kind::Keyword && &source[h.span.clone()] == "var"
            }),
            "expected keyword var in {highlights:?} for {source:?}"
        );
        assert!(
            highlights.iter().any(|h| h.kind == Kind::Number),
            "expected a number highlight in {highlights:?}"
        );
    }

    #[test]
    fn multiply_is_not_washed_as_glob_parameter() {
        let source = "var @out = pmap { _ * 2 } 1:1_000_000\n";
        let highlights = highlight_fragment(source).expect("parse");
        assert!(
            !highlights
                .iter()
                .any(|h| &source[h.span.clone()] == "* 2"),
            "multiplication must not stay a single glob capture: {highlights:?}"
        );
        assert!(
            highlights
                .iter()
                .any(|h| h.kind == Kind::Parameter && &source[h.span.clone()] == "_"),
            "bare _ should be Parameter: {highlights:?}"
        );
        assert!(
            highlights
                .iter()
                .any(|h| h.kind == Kind::Number && &source[h.span.clone()] == "2"),
            "literal 2 should be Number: {highlights:?}"
        );
    }
}
