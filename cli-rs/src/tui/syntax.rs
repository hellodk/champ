//! Zero-dependency syntax highlighter mapped to WCAG-compliant TUI theme tokens.
//!
//! Supports Rust, TypeScript/JavaScript, Python, Go, JSON, YAML, TOML,
//! Bash/Shell, SQL, and unified Diffs across all 6 theme presets while emitting
//! plain unstyled text whenever `NO_COLOR` is enabled.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

use super::animations::no_color_enabled;
use super::state::TuiTheme;
use super::theme::ThemeTokens;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxLang {
    Rust,
    TypeScript,
    Python,
    Go,
    Json,
    Yaml,
    Toml,
    Bash,
    Sql,
    Diff,
    Generic,
}

impl SyntaxLang {
    /// Detect syntax language from a Markdown fence info string (e.g. ```` ```rust ````).
    pub fn from_fence_tag(tag: &str) -> Self {
        let first = tag
            .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match first.as_str() {
            "rs" | "rust" => Self::Rust,
            "ts" | "tsx" | "typescript" | "js" | "jsx" | "javascript" | "mjs" | "cjs" => {
                Self::TypeScript
            }
            "py" | "python" | "python3" | "pyi" => Self::Python,
            "go" | "golang" => Self::Go,
            "json" | "jsonc" | "json5" => Self::Json,
            "yaml" | "yml" => Self::Yaml,
            "toml" => Self::Toml,
            "sh" | "bash" | "zsh" | "shell" | "fish" | "console" | "shellsession" => Self::Bash,
            "sql" | "postgres" | "postgresql" | "sqlite" | "mysql" => Self::Sql,
            "diff" | "patch" => Self::Diff,
            _ => Self::Generic,
        }
    }

    /// Detect syntax language from a workspace file path extension.
    pub fn from_path(path: &str) -> Self {
        let ext = std::path::Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        Self::from_fence_tag(ext)
    }
}

/// Semantic syntax styles resolved for a theme and optional surface background.
#[derive(Debug, Clone, Copy)]
pub struct SyntaxPalette {
    pub plain: Style,
    pub keyword: Style,
    pub type_name: Style,
    pub string: Style,
    pub comment: Style,
    pub number: Style,
    pub key: Style,
    pub special: Style,
    pub diff_add: Style,
    pub diff_del: Style,
    pub diff_hunk: Style,
    pub diff_header: Style,
}

impl SyntaxPalette {
    pub fn from_tokens(tok: &ThemeTokens, bg: Option<Color>) -> Self {
        let apply_bg = |s: Style| match bg {
            Some(c) => s.bg(c),
            None => s,
        };
        Self {
            plain: apply_bg(Style::default().fg(tok.fg_primary)),
            keyword: apply_bg(Style::default().fg(tok.accent).add_modifier(Modifier::BOLD)),
            type_name: apply_bg(Style::default().fg(tok.sem_mcp)),
            string: apply_bg(Style::default().fg(tok.success)),
            comment: apply_bg(
                Style::default()
                    .fg(tok.fg_tertiary)
                    .add_modifier(Modifier::ITALIC),
            ),
            number: apply_bg(Style::default().fg(tok.warning)),
            key: apply_bg(Style::default().fg(tok.sem_read)),
            special: apply_bg(Style::default().fg(tok.sem_shell)),
            diff_add: Style::default().fg(tok.success).bg(tok.diff_add_bg),
            diff_del: Style::default().fg(tok.error).bg(tok.diff_del_bg),
            diff_hunk: apply_bg(Style::default().fg(tok.accent).add_modifier(Modifier::BOLD)),
            diff_header: apply_bg(
                Style::default()
                    .fg(tok.fg_primary)
                    .add_modifier(Modifier::BOLD),
            ),
        }
    }

    pub fn from_theme(theme: TuiTheme, bg: Option<Color>) -> Self {
        let tok = ThemeTokens::for_theme(theme);
        Self::from_tokens(&tok, bg)
    }
}

/// Highlight a single line of code with the provided `ThemeTokens` and optional background color.
///
/// Emits a single plain unstyled `Span` whenever `NO_COLOR` is active.
pub fn highlight_line(
    lang: SyntaxLang,
    line: &str,
    tok: &ThemeTokens,
    bg: Option<Color>,
) -> Vec<Span<'static>> {
    if no_color_enabled() {
        return vec![Span::raw(line.to_string())];
    }
    let palette = SyntaxPalette::from_tokens(tok, bg);
    highlight_line_with_palette(lang, line, &palette)
}

/// Convenience wrapper for fenced code blocks rendered on `tok.elevated_bg`.
pub fn highlight_code_line_for_lang(
    lang: SyntaxLang,
    line: &str,
    tok: &ThemeTokens,
) -> Vec<Span<'static>> {
    highlight_line(lang, line, tok, Some(tok.elevated_bg))
}

fn highlight_line_with_palette(
    lang: SyntaxLang,
    line: &str,
    p: &SyntaxPalette,
) -> Vec<Span<'static>> {
    match lang {
        SyntaxLang::Diff => highlight_diff_line(line, p),
        SyntaxLang::Json => highlight_json_line(line, p),
        SyntaxLang::Yaml => highlight_yaml_line(line, p),
        SyntaxLang::Toml => highlight_toml_line(line, p),
        SyntaxLang::Bash => highlight_bash_line(line, p),
        SyntaxLang::Sql => highlight_sql_line(line, p),
        SyntaxLang::Rust | SyntaxLang::TypeScript | SyntaxLang::Python | SyntaxLang::Go => {
            highlight_c_like_or_py_line(lang, line, p)
        }
        SyntaxLang::Generic => highlight_c_like_or_py_line(SyntaxLang::Generic, line, p),
    }
}

fn flush_buf(buf: &mut String, style: Style, out: &mut Vec<Span<'static>>) {
    if !buf.is_empty() {
        out.push(Span::styled(std::mem::take(buf), style));
    }
}

fn highlight_diff_line(line: &str, p: &SyntaxPalette) -> Vec<Span<'static>> {
    if line.starts_with("+++") || line.starts_with("---") || line.starts_with("diff --git") {
        vec![Span::styled(line.to_string(), p.diff_header)]
    } else if line.starts_with("@@") {
        vec![Span::styled(line.to_string(), p.diff_hunk)]
    } else if line.starts_with('+') {
        vec![Span::styled(line.to_string(), p.diff_add)]
    } else if line.starts_with('-') {
        vec![Span::styled(line.to_string(), p.diff_del)]
    } else {
        vec![Span::styled(line.to_string(), p.plain)]
    }
}

fn read_quoted(chars: &[char], start: usize, quote: char) -> (String, usize) {
    let mut s = String::new();
    s.push(quote);
    let mut i = start + 1;
    let mut escaped = false;
    while i < chars.len() {
        let c = chars[i];
        s.push(c);
        i += 1;
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == quote {
            break;
        }
    }
    (s, i)
}

fn read_number(chars: &[char], start: usize) -> (String, usize) {
    let mut num = String::new();
    let mut i = start;
    if i < chars.len() && chars[i] == '-' {
        num.push('-');
        i += 1;
    }
    while i < chars.len()
        && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_')
    {
        num.push(chars[i]);
        i += 1;
    }
    (num, i)
}

fn highlight_json_line(line: &str, p: &SyntaxPalette) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut buf = String::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '/' && chars.get(i + 1) == Some(&'/') {
            flush_buf(&mut buf, p.plain, &mut spans);
            let rest: String = chars[i..].iter().collect();
            spans.push(Span::styled(rest, p.comment));
            return spans;
        }
        if ch == '"' {
            flush_buf(&mut buf, p.plain, &mut spans);
            let (s, next_i) = read_quoted(&chars, i, '"');
            let mut look = next_i;
            while look < chars.len() && chars[look].is_whitespace() {
                look += 1;
            }
            let is_key = chars.get(look) == Some(&':');
            spans.push(Span::styled(s, if is_key { p.key } else { p.string }));
            i = next_i;
            continue;
        }
        if ch.is_ascii_digit()
            || (ch == '-' && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit()))
        {
            flush_buf(&mut buf, p.plain, &mut spans);
            let (num, next_i) = read_number(&chars, i);
            spans.push(Span::styled(num, p.number));
            i = next_i;
            continue;
        }
        if ch.is_ascii_alphabetic() {
            flush_buf(&mut buf, p.plain, &mut spans);
            let mut word = String::new();
            while i < chars.len() && chars[i].is_ascii_alphabetic() {
                word.push(chars[i]);
                i += 1;
            }
            let style = if matches!(word.as_str(), "true" | "false" | "null") {
                p.keyword
            } else {
                p.plain
            };
            spans.push(Span::styled(word, style));
            continue;
        }
        buf.push(ch);
        i += 1;
    }
    flush_buf(&mut buf, p.plain, &mut spans);
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), p.plain));
    }
    spans
}

fn highlight_yaml_line(line: &str, p: &SyntaxPalette) -> Vec<Span<'static>> {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        return vec![Span::styled(line.to_string(), p.comment)];
    }
    if trimmed == "---" || trimmed == "..." {
        return vec![Span::styled(line.to_string(), p.keyword)];
    }
    let mut spans = Vec::new();
    // Split leading key: value if present outside quotes.
    let mut split_at = None;
    let mut in_quote: Option<char> = None;
    for (idx, ch) in line.char_indices() {
        match in_quote {
            Some(q) if ch == q => in_quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => in_quote = Some(ch),
            None if ch == '#' => break,
            None if ch == ':' => {
                let after = &line[idx + 1..];
                if after.is_empty() || after.starts_with(' ') || after.starts_with('\t') {
                    split_at = Some(idx);
                    break;
                }
            }
            None => {}
        }
    }
    let rest = if let Some(colon) = split_at {
        let before = &line[..colon];
        let trimmed_before = before.trim_start();
        let indent_len = before.len() - trimmed_before.len();
        if indent_len > 0 {
            spans.push(Span::styled(before[..indent_len].to_string(), p.plain));
        }
        if let Some(after_dash) = trimmed_before.strip_prefix("- ") {
            spans.push(Span::styled("- ".to_string(), p.keyword));
            spans.push(Span::styled(after_dash.to_string(), p.key));
        } else {
            spans.push(Span::styled(trimmed_before.to_string(), p.key));
        }
        spans.push(Span::styled(":".to_string(), p.plain));
        &line[colon + 1..]
    } else {
        line
    };

    if !rest.is_empty() {
        highlight_yaml_value(rest, p, &mut spans);
    }
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), p.plain));
    }
    spans
}

fn highlight_yaml_value(text: &str, p: &SyntaxPalette, spans: &mut Vec<Span<'static>>) {
    let chars: Vec<char> = text.chars().collect();
    let mut buf = String::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '#' && (i == 0 || chars[i - 1].is_whitespace()) {
            flush_buf(&mut buf, p.plain, spans);
            let rest: String = chars[i..].iter().collect();
            spans.push(Span::styled(rest, p.comment));
            return;
        }
        if ch == '"' || ch == '\'' {
            flush_buf(&mut buf, p.plain, spans);
            let (s, next_i) = read_quoted(&chars, i, ch);
            spans.push(Span::styled(s, p.string));
            i = next_i;
            continue;
        }
        if ch.is_ascii_digit()
            && (i == 0 || chars[i - 1].is_whitespace() || matches!(chars[i - 1], '[' | ',' | ':'))
        {
            flush_buf(&mut buf, p.plain, spans);
            let (num, next_i) = read_number(&chars, i);
            spans.push(Span::styled(num, p.number));
            i = next_i;
            continue;
        }
        if ch.is_ascii_alphabetic()
            && (i == 0 || chars[i - 1].is_whitespace() || matches!(chars[i - 1], '[' | ',' | ':'))
        {
            let mut j = i;
            let mut word = String::new();
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                word.push(chars[j]);
                j += 1;
            }
            let at_boundary = j == chars.len()
                || chars[j].is_whitespace()
                || matches!(chars[j], ',' | ']' | '}');
            if at_boundary
                && matches!(
                    word.as_str(),
                    "true" | "false" | "null" | "yes" | "no" | "True" | "False" | "Null"
                )
            {
                flush_buf(&mut buf, p.plain, spans);
                spans.push(Span::styled(word, p.keyword));
                i = j;
                continue;
            }
        }
        buf.push(ch);
        i += 1;
    }
    flush_buf(&mut buf, p.plain, spans);
}

fn highlight_toml_line(line: &str, p: &SyntaxPalette) -> Vec<Span<'static>> {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        return vec![Span::styled(line.to_string(), p.comment)];
    }
    if trimmed.starts_with('[') && trimmed.trim_end().ends_with(']') {
        return vec![Span::styled(line.to_string(), p.keyword)];
    }
    if let Some(eq) = line.find('=') {
        let mut spans = vec![
            Span::styled(line[..eq].to_string(), p.key),
            Span::styled("=".to_string(), p.plain),
        ];
        highlight_yaml_value(&line[eq + 1..], p, &mut spans);
        return spans;
    }
    let mut spans = Vec::new();
    highlight_yaml_value(line, p, &mut spans);
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), p.plain));
    }
    spans
}

fn highlight_bash_line(line: &str, p: &SyntaxPalette) -> Vec<Span<'static>> {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        return vec![Span::styled(line.to_string(), p.comment)];
    }
    let mut spans = Vec::new();
    let mut buf = String::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '#' && (i == 0 || chars[i - 1].is_whitespace()) {
            flush_buf(&mut buf, p.plain, &mut spans);
            let rest: String = chars[i..].iter().collect();
            spans.push(Span::styled(rest, p.comment));
            return spans;
        }
        if ch == '"' || ch == '\'' {
            flush_buf(&mut buf, p.plain, &mut spans);
            let (s, next_i) = read_quoted(&chars, i, ch);
            spans.push(Span::styled(s, p.string));
            i = next_i;
            continue;
        }
        if ch == '$' {
            flush_buf(&mut buf, p.plain, &mut spans);
            let mut var = String::from("$");
            i += 1;
            if i < chars.len() && chars[i] == '{' {
                while i < chars.len() {
                    let c = chars[i];
                    var.push(c);
                    i += 1;
                    if c == '}' {
                        break;
                    }
                }
            } else {
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    var.push(chars[i]);
                    i += 1;
                }
            }
            spans.push(Span::styled(var, p.special));
            continue;
        }
        if ch == '-'
            && (i == 0 || chars[i - 1].is_whitespace())
            && chars
                .get(i + 1)
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == '-')
        {
            flush_buf(&mut buf, p.plain, &mut spans);
            let mut flag = String::new();
            while i < chars.len() && !chars[i].is_whitespace() && chars[i] != '=' {
                flag.push(chars[i]);
                i += 1;
            }
            spans.push(Span::styled(flag, p.key));
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' {
            flush_buf(&mut buf, p.plain, &mut spans);
            let mut word = String::new();
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '-')
            {
                word.push(chars[i]);
                i += 1;
            }
            let style = if is_bash_keyword(&word) {
                p.keyword
            } else {
                p.plain
            };
            spans.push(Span::styled(word, style));
            continue;
        }
        if ch.is_ascii_digit() {
            flush_buf(&mut buf, p.plain, &mut spans);
            let (num, next_i) = read_number(&chars, i);
            spans.push(Span::styled(num, p.number));
            i = next_i;
            continue;
        }
        buf.push(ch);
        i += 1;
    }
    flush_buf(&mut buf, p.plain, &mut spans);
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), p.plain));
    }
    spans
}

fn highlight_sql_line(line: &str, p: &SyntaxPalette) -> Vec<Span<'static>> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("--") {
        return vec![Span::styled(line.to_string(), p.comment)];
    }
    let mut spans = Vec::new();
    let mut buf = String::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '-' && chars.get(i + 1) == Some(&'-') {
            flush_buf(&mut buf, p.plain, &mut spans);
            let rest: String = chars[i..].iter().collect();
            spans.push(Span::styled(rest, p.comment));
            return spans;
        }
        if ch == '\'' || ch == '"' {
            flush_buf(&mut buf, p.plain, &mut spans);
            let (s, next_i) = read_quoted(&chars, i, ch);
            spans.push(Span::styled(s, if ch == '\'' { p.string } else { p.key }));
            i = next_i;
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' {
            flush_buf(&mut buf, p.plain, &mut spans);
            let mut word = String::new();
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                word.push(chars[i]);
                i += 1;
            }
            let upper = word.to_ascii_uppercase();
            let style = if is_sql_keyword(&upper) {
                p.keyword
            } else if is_sql_type(&upper) {
                p.type_name
            } else {
                p.plain
            };
            spans.push(Span::styled(word, style));
            continue;
        }
        if ch.is_ascii_digit() {
            flush_buf(&mut buf, p.plain, &mut spans);
            let (num, next_i) = read_number(&chars, i);
            spans.push(Span::styled(num, p.number));
            i = next_i;
            continue;
        }
        buf.push(ch);
        i += 1;
    }
    flush_buf(&mut buf, p.plain, &mut spans);
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), p.plain));
    }
    spans
}

fn highlight_c_like_or_py_line(
    lang: SyntaxLang,
    line: &str,
    p: &SyntaxPalette,
) -> Vec<Span<'static>> {
    let trimmed = line.trim_start();
    if lang == SyntaxLang::Python && trimmed.starts_with('#') {
        return vec![Span::styled(line.to_string(), p.comment)];
    }
    if lang == SyntaxLang::Generic && (trimmed.starts_with("# ") || trimmed == "#") {
        return vec![Span::styled(line.to_string(), p.comment)];
    }
    if lang != SyntaxLang::Python && trimmed.starts_with("//") {
        return vec![Span::styled(line.to_string(), p.comment)];
    }

    let mut spans = Vec::new();
    let mut buf = String::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        // Line comments
        if lang != SyntaxLang::Python && ch == '/' && chars.get(i + 1) == Some(&'/') {
            flush_buf(&mut buf, p.plain, &mut spans);
            let rest: String = chars[i..].iter().collect();
            spans.push(Span::styled(rest, p.comment));
            return spans;
        }
        if lang != SyntaxLang::Python && ch == '/' && chars.get(i + 1) == Some(&'*') {
            flush_buf(&mut buf, p.plain, &mut spans);
            let mut comment = String::from("/*");
            i += 2;
            while i < chars.len() {
                comment.push(chars[i]);
                if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    comment.push('/');
                    i += 2;
                    break;
                }
                i += 1;
            }
            spans.push(Span::styled(comment, p.comment));
            continue;
        }
        if lang == SyntaxLang::Python && ch == '#' {
            flush_buf(&mut buf, p.plain, &mut spans);
            let rest: String = chars[i..].iter().collect();
            spans.push(Span::styled(rest, p.comment));
            return spans;
        }
        // Python decorator
        if lang == SyntaxLang::Python
            && ch == '@'
            && (i == 0 || chars[i - 1].is_whitespace())
            && chars
                .get(i + 1)
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == '_')
        {
            flush_buf(&mut buf, p.plain, &mut spans);
            let mut dec = String::from("@");
            i += 1;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '.')
            {
                dec.push(chars[i]);
                i += 1;
            }
            spans.push(Span::styled(dec, p.special));
            continue;
        }
        // Rust attribute `#[...]` or `#![...]`
        if lang == SyntaxLang::Rust
            && ch == '#'
            && (chars.get(i + 1) == Some(&'[')
                || (chars.get(i + 1) == Some(&'!') && chars.get(i + 2) == Some(&'[')))
        {
            flush_buf(&mut buf, p.plain, &mut spans);
            let mut attr = String::new();
            while i < chars.len() {
                let c = chars[i];
                attr.push(c);
                i += 1;
                if c == ']' {
                    break;
                }
            }
            spans.push(Span::styled(attr, p.special));
            continue;
        }
        // Strings (double quotes, backticks in TS/Go, single quotes except Rust lifetimes)
        if ch == '"'
            || (ch == '`' && matches!(lang, SyntaxLang::TypeScript | SyntaxLang::Go))
            || (ch == '\'' && !is_rust_lifetime(lang, &chars, i))
        {
            flush_buf(&mut buf, p.plain, &mut spans);
            let (s, next_i) = read_quoted(&chars, i, ch);
            spans.push(Span::styled(s, p.string));
            i = next_i;
            continue;
        }
        // Rust lifetimes like `'a`, `'static`
        if ch == '\'' && is_rust_lifetime(lang, &chars, i) {
            flush_buf(&mut buf, p.plain, &mut spans);
            let mut lt = String::from("'");
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                lt.push(chars[i]);
                i += 1;
            }
            spans.push(Span::styled(lt, p.special));
            continue;
        }
        // Identifiers / keywords / types / Rust macros
        if ch.is_ascii_alphabetic() || ch == '_' {
            flush_buf(&mut buf, p.plain, &mut spans);
            let mut word = String::new();
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                word.push(chars[i]);
                i += 1;
            }
            if lang == SyntaxLang::Rust && chars.get(i) == Some(&'!') {
                word.push('!');
                i += 1;
                spans.push(Span::styled(word, p.special));
                continue;
            }
            let style = classify_identifier(lang, &word, p);
            spans.push(Span::styled(word, style));
            continue;
        }
        // Numbers
        if ch.is_ascii_digit() {
            flush_buf(&mut buf, p.plain, &mut spans);
            let (num, next_i) = read_number(&chars, i);
            spans.push(Span::styled(num, p.number));
            i = next_i;
            continue;
        }
        buf.push(ch);
        i += 1;
    }
    flush_buf(&mut buf, p.plain, &mut spans);
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), p.plain));
    }
    spans
}

fn is_rust_lifetime(lang: SyntaxLang, chars: &[char], idx: usize) -> bool {
    if lang != SyntaxLang::Rust {
        return false;
    }
    // Single-char literal like `'a'` or `'\n'` has a closing `'` within 2-3 chars.
    if chars.get(idx + 1) == Some(&'\\') {
        return false;
    }
    if chars.get(idx + 2) == Some(&'\'') {
        return false;
    }
    chars
        .get(idx + 1)
        .is_some_and(|c| c.is_ascii_alphabetic() || *c == '_')
}

fn is_pascal_type(word: &str) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_uppercase() && chars.any(|c| c.is_ascii_lowercase())
}

fn classify_identifier(lang: SyntaxLang, word: &str, p: &SyntaxPalette) -> Style {
    match lang {
        SyntaxLang::Rust => {
            if is_rust_keyword(word) {
                p.keyword
            } else if is_rust_type(word) || is_pascal_type(word) {
                p.type_name
            } else {
                p.plain
            }
        }
        SyntaxLang::TypeScript => {
            if is_ts_keyword(word) {
                p.keyword
            } else if is_ts_type(word) || is_pascal_type(word) {
                p.type_name
            } else {
                p.plain
            }
        }
        SyntaxLang::Python => {
            if is_python_keyword(word) {
                p.keyword
            } else if is_python_type(word) || is_pascal_type(word) {
                p.type_name
            } else {
                p.plain
            }
        }
        SyntaxLang::Go => {
            if is_go_keyword(word) {
                p.keyword
            } else if is_go_type(word) || is_pascal_type(word) {
                p.type_name
            } else {
                p.plain
            }
        }
        _ => {
            if is_generic_keyword(word) {
                p.keyword
            } else if is_pascal_type(word) {
                p.type_name
            } else {
                p.plain
            }
        }
    }
}

fn is_rust_keyword(w: &str) -> bool {
    matches!(
        w,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
    )
}

fn is_rust_type(w: &str) -> bool {
    matches!(
        w,
        "bool"
            | "char"
            | "str"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "f32"
            | "f64"
            | "String"
            | "Vec"
            | "Option"
            | "Result"
            | "Some"
            | "None"
            | "Ok"
            | "Err"
            | "Box"
            | "Arc"
            | "Rc"
            | "HashMap"
            | "BTreeMap"
            | "HashSet"
            | "Path"
            | "PathBuf"
    )
}

fn is_ts_keyword(w: &str) -> bool {
    matches!(
        w,
        "abstract"
            | "as"
            | "async"
            | "await"
            | "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "default"
            | "delete"
            | "do"
            | "else"
            | "enum"
            | "export"
            | "extends"
            | "false"
            | "finally"
            | "for"
            | "from"
            | "function"
            | "if"
            | "implements"
            | "import"
            | "in"
            | "instanceof"
            | "interface"
            | "let"
            | "namespace"
            | "new"
            | "null"
            | "of"
            | "private"
            | "protected"
            | "public"
            | "readonly"
            | "return"
            | "static"
            | "super"
            | "switch"
            | "this"
            | "throw"
            | "true"
            | "try"
            | "type"
            | "typeof"
            | "undefined"
            | "var"
            | "while"
            | "yield"
    )
}

fn is_ts_type(w: &str) -> bool {
    matches!(
        w,
        "string"
            | "number"
            | "boolean"
            | "void"
            | "any"
            | "unknown"
            | "never"
            | "object"
            | "bigint"
            | "symbol"
            | "Promise"
            | "Record"
            | "Array"
            | "Map"
            | "Set"
    )
}

fn is_python_keyword(w: &str) -> bool {
    matches!(
        w,
        "and"
            | "as"
            | "assert"
            | "async"
            | "await"
            | "break"
            | "class"
            | "continue"
            | "def"
            | "del"
            | "elif"
            | "else"
            | "except"
            | "False"
            | "finally"
            | "for"
            | "from"
            | "global"
            | "if"
            | "import"
            | "in"
            | "is"
            | "lambda"
            | "None"
            | "nonlocal"
            | "not"
            | "or"
            | "pass"
            | "raise"
            | "return"
            | "True"
            | "try"
            | "while"
            | "with"
            | "yield"
    )
}

fn is_python_type(w: &str) -> bool {
    matches!(
        w,
        "int"
            | "str"
            | "float"
            | "bool"
            | "list"
            | "dict"
            | "tuple"
            | "set"
            | "bytes"
            | "object"
            | "self"
            | "cls"
            | "Optional"
            | "Any"
            | "Union"
            | "List"
            | "Dict"
    )
}

fn is_go_keyword(w: &str) -> bool {
    matches!(
        w,
        "break"
            | "case"
            | "chan"
            | "const"
            | "continue"
            | "default"
            | "defer"
            | "else"
            | "fallthrough"
            | "false"
            | "for"
            | "func"
            | "go"
            | "goto"
            | "if"
            | "import"
            | "interface"
            | "iota"
            | "map"
            | "nil"
            | "package"
            | "range"
            | "return"
            | "select"
            | "struct"
            | "switch"
            | "true"
            | "type"
            | "var"
    )
}

fn is_go_type(w: &str) -> bool {
    matches!(
        w,
        "any"
            | "bool"
            | "byte"
            | "error"
            | "float32"
            | "float64"
            | "int"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "rune"
            | "string"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "uintptr"
    )
}

fn is_bash_keyword(w: &str) -> bool {
    matches!(
        w,
        "if" | "then"
            | "else"
            | "elif"
            | "fi"
            | "for"
            | "in"
            | "do"
            | "done"
            | "while"
            | "until"
            | "case"
            | "esac"
            | "function"
            | "return"
            | "export"
            | "local"
            | "readonly"
            | "unset"
            | "set"
            | "exit"
            | "echo"
            | "printf"
            | "cd"
            | "sudo"
            | "true"
            | "false"
    )
}

fn is_sql_keyword(w: &str) -> bool {
    matches!(
        w,
        "SELECT"
            | "FROM"
            | "WHERE"
            | "JOIN"
            | "LEFT"
            | "RIGHT"
            | "INNER"
            | "OUTER"
            | "FULL"
            | "CROSS"
            | "ON"
            | "AS"
            | "AND"
            | "OR"
            | "NOT"
            | "IN"
            | "IS"
            | "NULL"
            | "INSERT"
            | "INTO"
            | "VALUES"
            | "UPDATE"
            | "SET"
            | "DELETE"
            | "CREATE"
            | "TABLE"
            | "INDEX"
            | "DROP"
            | "ALTER"
            | "ADD"
            | "GROUP"
            | "BY"
            | "ORDER"
            | "ASC"
            | "DESC"
            | "LIMIT"
            | "OFFSET"
            | "HAVING"
            | "DISTINCT"
            | "UNION"
            | "ALL"
            | "CASE"
            | "WHEN"
            | "THEN"
            | "ELSE"
            | "END"
            | "PRIMARY"
            | "KEY"
            | "FOREIGN"
            | "REFERENCES"
            | "TRUE"
            | "FALSE"
            | "WITH"
            | "RETURNING"
    )
}

fn is_sql_type(w: &str) -> bool {
    matches!(
        w,
        "INT"
            | "INTEGER"
            | "BIGINT"
            | "SMALLINT"
            | "TEXT"
            | "VARCHAR"
            | "CHAR"
            | "BOOLEAN"
            | "BOOL"
            | "TIMESTAMP"
            | "TIMESTAMPTZ"
            | "DATE"
            | "JSON"
            | "JSONB"
            | "UUID"
            | "FLOAT"
            | "DOUBLE"
            | "NUMERIC"
            | "DECIMAL"
            | "BYTEA"
    )
}

fn is_generic_keyword(w: &str) -> bool {
    is_rust_keyword(w) || is_ts_keyword(w) || is_python_keyword(w) || is_go_keyword(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_tokens_across_all_six_themes() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var_os("NO_COLOR");
        std::env::remove_var("NO_COLOR");

        for theme in TuiTheme::ALL {
            let tok = ThemeTokens::for_theme(theme);
            let rs = highlight_code_line_for_lang(
                SyntaxLang::Rust,
                "pub fn demo(x: usize) -> Result<String, i32> { let s = \"ok\"; 42 } // note",
                &tok,
            );
            assert!(
                rs.iter()
                    .any(|s| s.content == "fn" && s.style.fg == Some(tok.accent)),
                "missing keyword highlight for {theme:?}"
            );
            assert!(
                rs.iter()
                    .any(|s| s.content == "\"ok\"" && s.style.fg == Some(tok.success)),
                "missing string highlight for {theme:?}"
            );
            assert!(
                rs.iter()
                    .any(|s| s.content == "usize" && s.style.fg == Some(tok.sem_mcp)),
                "missing type highlight for {theme:?}"
            );
            assert!(
                rs.iter()
                    .any(|s| s.content == "42" && s.style.fg == Some(tok.warning)),
                "missing number highlight for {theme:?}"
            );
            assert!(
                rs.iter()
                    .any(|s| s.content.starts_with("//") && s.style.fg == Some(tok.fg_tertiary)),
                "missing comment highlight for {theme:?}"
            );
        }

        if let Some(v) = saved {
            std::env::set_var("NO_COLOR", v);
        }
    }

    #[test]
    fn supports_multiple_languages_and_diff_lines() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var_os("NO_COLOR");
        std::env::remove_var("NO_COLOR");

        let tok = ThemeTokens::dark();

        let py = highlight_code_line_for_lang(SyntaxLang::Python, "def f(x: int): return 'hi' # c", &tok);
        assert!(py.iter().any(|s| s.content == "def" && s.style.fg == Some(tok.accent)));
        assert!(py.iter().any(|s| s.content == "int" && s.style.fg == Some(tok.sem_mcp)));
        assert!(py.iter().any(|s| s.content == "'hi'" && s.style.fg == Some(tok.success)));
        assert!(py.iter().any(|s| s.content == "# c" && s.style.fg == Some(tok.fg_tertiary)));

        let js = highlight_code_line_for_lang(SyntaxLang::TypeScript, "const x: string = `ok`;", &tok);
        assert!(js.iter().any(|s| s.content == "const" && s.style.fg == Some(tok.accent)));
        assert!(js.iter().any(|s| s.content == "string" && s.style.fg == Some(tok.sem_mcp)));
        assert!(js.iter().any(|s| s.content == "`ok`" && s.style.fg == Some(tok.success)));

        let go = highlight_code_line_for_lang(SyntaxLang::Go, "func main() { var n int = 7 }", &tok);
        assert!(go.iter().any(|s| s.content == "func" && s.style.fg == Some(tok.accent)));
        assert!(go.iter().any(|s| s.content == "int" && s.style.fg == Some(tok.sem_mcp)));

        let json = highlight_code_line_for_lang(SyntaxLang::Json, "  \"enabled\": true,", &tok);
        assert!(json.iter().any(|s| s.content == "\"enabled\"" && s.style.fg == Some(tok.sem_read)));
        assert!(json.iter().any(|s| s.content == "true" && s.style.fg == Some(tok.accent)));

        let yaml = highlight_code_line_for_lang(SyntaxLang::Yaml, "retries: 3 # max", &tok);
        assert!(yaml.iter().any(|s| s.content == "retries" && s.style.fg == Some(tok.sem_read)));
        assert!(yaml.iter().any(|s| s.content == "3" && s.style.fg == Some(tok.warning)));

        let bash = highlight_code_line_for_lang(SyntaxLang::Bash, "export FOO=\"bar\" $HOME --verbose", &tok);
        assert!(bash.iter().any(|s| s.content == "export" && s.style.fg == Some(tok.accent)));
        assert!(bash.iter().any(|s| s.content == "$HOME" && s.style.fg == Some(tok.sem_shell)));
        assert!(bash.iter().any(|s| s.content == "--verbose" && s.style.fg == Some(tok.sem_read)));

        let sql = highlight_code_line_for_lang(SyntaxLang::Sql, "SELECT id FROM users WHERE age > 18 -- all", &tok);
        assert!(sql.iter().any(|s| s.content == "SELECT" && s.style.fg == Some(tok.accent)));
        assert!(sql.iter().any(|s| s.content == "18" && s.style.fg == Some(tok.warning)));

        let diff_add = highlight_code_line_for_lang(SyntaxLang::Diff, "+added line", &tok);
        assert_eq!(diff_add[0].style.fg, Some(tok.success));
        assert_eq!(diff_add[0].style.bg, Some(tok.diff_add_bg));
        let diff_del = highlight_code_line_for_lang(SyntaxLang::Diff, "-removed line", &tok);
        assert_eq!(diff_del[0].style.fg, Some(tok.error));
        assert_eq!(diff_del[0].style.bg, Some(tok.diff_del_bg));
        let diff_hunk = highlight_code_line_for_lang(SyntaxLang::Diff, "@@ -1,2 +1,2 @@", &tok);
        assert_eq!(diff_hunk[0].style.fg, Some(tok.accent));

        if let Some(v) = saved {
            std::env::set_var("NO_COLOR", v);
        }
    }

    #[test]
    fn no_color_emits_plain_unstyled_text() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var_os("NO_COLOR");
        std::env::set_var("NO_COLOR", "1");

        let tok = ThemeTokens::for_theme(TuiTheme::Dark);
        let spans = highlight_code_line_for_lang(SyntaxLang::Rust, "pub fn hi() {}", &tok);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "pub fn hi() {}");
        assert_eq!(spans[0].style, Style::default());

        if let Some(v) = saved {
            std::env::set_var("NO_COLOR", v);
        } else {
            std::env::remove_var("NO_COLOR");
        }
    }
}
