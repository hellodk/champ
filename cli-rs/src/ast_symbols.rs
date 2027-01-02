//! Token-aware AST symbol extraction and cross-file reference-weighted repo mapping.
//!
//! Parses Rust, TypeScript/JavaScript, Python, and Go with comment/string-aware
//! lexers and scope stacks (plus fallback extractors for other languages), then
//! ranks files and declarations by cross-file identifier reference frequency so
//! `repo_map` fits the highest-value symbols within a configurable token budget.

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AstSymbol {
    /// 1-based line number of the declaration.
    pub line: usize,
    /// Qualified declaration name (e.g. `AuthService::verify`, `Parser.parse`).
    pub name: String,
    /// Bare identifier name used for cross-file reference matching.
    pub bare_name: String,
    /// Semantic kind (`function`, `method`, `struct`, `enum`, `trait`, `class`, `interface`, `type`, `module`, `block`).
    pub kind: &'static str,
    /// Compact normalized signature line (truncated to keep maps concise).
    pub signature: String,
}

#[derive(Debug, Clone)]
pub struct FileSymbolEntry {
    pub rel_path: String,
    pub symbols: Vec<AstSymbol>,
    /// Distinct non-keyword identifiers referenced inside the file body.
    pub referenced_idents: HashSet<String>,
}

/// Extract AST declarations for a file given its lowercase extension and source text.
pub fn extract_ast_symbols(ext: &str, content: &str) -> Vec<AstSymbol> {
    match ext {
        "rs" => extract_rust_symbols(content),
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => extract_ts_js_symbols(content),
        "py" => extract_python_symbols(content),
        "go" => extract_go_symbols(content),
        _ => extract_fallback_symbols(ext, content),
    }
}

/// Compatibility helper returning `(0-based line, qualified_name, coarse_kind)` for chunking.
pub fn extract_declarations_compat(ext: &str, content: &str) -> Vec<(usize, String, &'static str)> {
    extract_ast_symbols(ext, content)
        .into_iter()
        .map(|s| {
            let coarse = match s.kind {
                "function" | "method" => "function",
                "block" => "block",
                _ => "class",
            };
            (s.line.saturating_sub(1), s.name, coarse)
        })
        .collect()
}

/// Extract distinct identifier tokens from source code while stripping comments and strings.
pub fn extract_referenced_identifiers(ext: &str, content: &str) -> HashSet<String> {
    let tokens = tokenize_code(ext, content);
    let mut idents = HashSet::new();
    for tok in tokens {
        if let TokenKind::Ident(s) = tok.kind {
            if s.len() >= 3 && !is_common_keyword(&s) {
                idents.insert(s);
            }
        }
    }
    idents
}

/// Rank files and declarations by cross-file reference graph weight and format
/// a concise repository map that fits within `max_chars` (derived from token budget).
pub fn rank_and_format_repo_map(
    sub: &str,
    scanned_files: usize,
    entries: Vec<FileSymbolEntry>,
    max_chars: usize,
) -> String {
    if entries.is_empty() {
        return format!(
            "No indexed symbol declarations found under '{sub}' (scanned {scanned_files} file(s)).\n"
        );
    }

    // Build cross-file identifier reference counts: how many *other* files reference each symbol.
    let mut ref_counts: HashMap<String, usize> = HashMap::new();
    for entry in &entries {
        for ident in &entry.referenced_idents {
            *ref_counts.entry(ident.clone()).or_insert(0) += 1;
        }
    }

    let mut ranked_files: Vec<(f64, String, Vec<(usize, AstSymbol)>)> = Vec::with_capacity(entries.len());
    for entry in entries {
        let mut file_score = 0.0f64;
        let mut scored_syms: Vec<(usize, AstSymbol)> = Vec::with_capacity(entry.symbols.len());
        for sym in entry.symbols {
            let total_refs = ref_counts.get(&sym.bare_name).copied().unwrap_or(0);
            // Subtract self-file occurrence so only external references boost rank.
            let external_refs = total_refs.saturating_sub(1);
            let kind_bonus = match sym.kind {
                "trait" | "interface" | "struct" | "class" | "enum" => 2,
                "function" | "method" => 1,
                _ => 0,
            };
            let sym_weight = external_refs * 3 + kind_bonus;
            file_score += (external_refs as f64) * 3.0 + (kind_bonus as f64) * 0.5;
            scored_syms.push((sym_weight, sym));
        }
        // Small boost for entry-point / core library files.
        let lower_path = entry.rel_path.to_ascii_lowercase();
        if lower_path.ends_with("/lib.rs")
            || lower_path.ends_with("/mod.rs")
            || lower_path.ends_with("/main.rs")
            || lower_path.ends_with("/index.ts")
            || lower_path.ends_with("/__init__.py")
            || lower_path == "lib.rs"
            || lower_path == "main.rs"
        {
            file_score += 2.5;
        }
        // Down-weight test files slightly relative to core implementation files.
        if lower_path.contains("/tests/")
            || lower_path.starts_with("tests/")
            || lower_path.contains(".test.")
            || lower_path.contains(".spec.")
        {
            file_score *= 0.5;
        }
        scored_syms.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.line.cmp(&b.1.line)));
        ranked_files.push((file_score, entry.rel_path, scored_syms));
    }

    ranked_files.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
    });

    let mut dir_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for (_, rel, _) in &ranked_files {
        let top = match rel.split_once('/') {
            Some((first, _)) => format!("{first}/"),
            None => "(root)".to_string(),
        };
        *dir_counts.entry(top).or_insert(0) += 1;
    }
    let dir_summary = dir_counts
        .iter()
        .map(|(d, c)| format!("{d} ({c})"))
        .collect::<Vec<_>>()
        .join(", ");

    let mut out = format!(
        "Repository symbol map under '{sub}' ({} file(s) with declarations, {scanned_files} scanned, reference-ranked):\nTop-level modules: {dir_summary}\n",
        ranked_files.len()
    );
    let mut truncated = false;
    for (score, rel, syms) in ranked_files {
        let mut block = if score >= 3.0 {
            format!("\n{rel} (refs={:.0})\n", score)
        } else {
            format!("\n{rel}\n")
        };
        for (_, sym) in syms.into_iter().take(32) {
            block.push_str(&format!(
                "  L{}: [{}] {}\n",
                sym.line, sym.kind, sym.name
            ));
        }
        if out.len() + block.len() > max_chars {
            truncated = true;
            break;
        }
        out.push_str(&block);
    }
    if truncated {
        out.push_str(
            "\n... [repo_map truncated to token/char budget; pass `path` or higher `max_tokens`/`max_chars` to inspect further]\n",
        );
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    Ident(String),
    Punct(char),
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    line: usize,
}

/// Comment- and string-aware tokenizer for C/Rust/TS/Go/Python-family languages.
fn tokenize_code(ext: &str, src: &str) -> Vec<Token> {
    let hash_comments = matches!(ext, "py" | "rb" | "sh" | "bash" | "yaml" | "yml" | "toml");
    let rust_raw_strings = ext == "rs";
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut out = Vec::new();

    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Line comments
        if !hash_comments && b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if hash_comments && b == b'#' {
            i += 1;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comments /* ... */ (nested in Rust)
        if !hash_comments && b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            i += 2;
            while i < len && depth > 0 {
                if bytes[i] == b'\n' {
                    line += 1;
                    i += 1;
                } else if rust_raw_strings && bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*'
                {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Python triple-quoted strings
        if ext == "py"
            && (b == b'"' || b == b'\'')
            && i + 2 < len
            && bytes[i + 1] == b
            && bytes[i + 2] == b
        {
            let q = b;
            i += 3;
            while i < len {
                if bytes[i] == b'\n' {
                    line += 1;
                    i += 1;
                } else if bytes[i] == b'\\' {
                    i += 2;
                } else if i + 2 < len && bytes[i] == q && bytes[i + 1] == q && bytes[i + 2] == q {
                    i += 3;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Rust raw strings r#"..."#
        if rust_raw_strings && b == b'r' {
            let mut j = i + 1;
            let mut hashes = 0usize;
            while j < len && bytes[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            if j < len && bytes[j] == b'"' {
                i = j + 1;
                while i < len {
                    if bytes[i] == b'\n' {
                        line += 1;
                        i += 1;
                    } else if bytes[i] == b'"' {
                        let mut k = i + 1;
                        let mut seen = 0usize;
                        while k < len && seen < hashes && bytes[k] == b'#' {
                            seen += 1;
                            k += 1;
                        }
                        if seen == hashes {
                            i = k;
                            break;
                        }
                        i += 1;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
        }
        // Quoted strings ("...", '...', `...`)
        if b == b'"' || b == b'`' || (b == b'\'' && !rust_raw_strings) {
            let q = b;
            i += 1;
            while i < len {
                if bytes[i] == b'\n' {
                    line += 1;
                    i += 1;
                    if q != b'`' {
                        break;
                    }
                } else if bytes[i] == b'\\' && q != b'`' {
                    i += 2;
                } else if bytes[i] == q {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Rust char literal vs lifetime ('a vs 'x')
        if rust_raw_strings && b == b'\'' {
            if i + 2 < len && bytes[i + 1] == b'\\' {
                i += 2;
                while i < len && bytes[i] != b'\'' && bytes[i] != b'\n' {
                    i += 1;
                }
                if i < len && bytes[i] == b'\'' {
                    i += 1;
                }
                continue;
            }
            if i + 2 < len && bytes[i + 2] == b'\'' {
                i += 3;
                continue;
            }
            // Otherwise it's a lifetime token like `'a` — skip the quote and ident.
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            continue;
        }
        // Identifiers
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if let Ok(ident) = std::str::from_utf8(&bytes[start..i]) {
                out.push(Token {
                    kind: TokenKind::Ident(ident.to_string()),
                    line,
                });
            }
            continue;
        }
        // Numbers (skip)
        if b.is_ascii_digit() {
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            continue;
        }
        out.push(Token {
            kind: TokenKind::Punct(b as char),
            line,
        });
        i += 1;
    }
    out
}

fn line_snippet(lines: &[&str], line_1based: usize) -> String {
    lines
        .get(line_1based.saturating_sub(1))
        .map(|l| l.trim().chars().take(120).collect())
        .unwrap_or_default()
}

fn extract_rust_symbols(src: &str) -> Vec<AstSymbol> {
    let tokens = tokenize_code("rs", src);
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    let mut brace_depth: i32 = 0;
    let mut scopes: Vec<(String, i32)> = Vec::new();
    let mut pending_scope: Option<String> = None;

    let mut i = 0usize;
    while i < tokens.len() {
        match &tokens[i].kind {
            TokenKind::Punct('{') => {
                if let Some(owner) = pending_scope.take() {
                    scopes.push((owner, brace_depth));
                }
                brace_depth += 1;
                i += 1;
                continue;
            }
            TokenKind::Punct('}') => {
                brace_depth = (brace_depth - 1).max(0);
                while let Some((_, d)) = scopes.last() {
                    if brace_depth <= *d {
                        scopes.pop();
                    } else {
                        break;
                    }
                }
                i += 1;
                continue;
            }
            TokenKind::Punct(';') => {
                pending_scope = None;
                i += 1;
                continue;
            }
            TokenKind::Ident(kw) => {
                let line = tokens[i].line;
                if kw == "impl" {
                    // Parse `impl<T> Trait for Type<T> {` or `impl<T> Type<T> {`
                    let mut j = i + 1;
                    // Skip optional generics `<...>`
                    j = skip_angle_brackets(&tokens, j);
                    let mut last_type: Option<String> = None;
                    let mut saw_for = false;
                    while j < tokens.len() {
                        match &tokens[j].kind {
                            TokenKind::Punct('{') | TokenKind::Punct(';') => break,
                            TokenKind::Ident(w) if w == "where" => break,
                            TokenKind::Ident(w) if w == "for" => {
                                saw_for = true;
                                last_type = None;
                                j += 1;
                            }
                            TokenKind::Punct('<') => {
                                j = skip_angle_brackets(&tokens, j);
                            }
                            TokenKind::Ident(w) => {
                                if saw_for || last_type.is_none() || w.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                                    last_type = Some(w.clone());
                                }
                                j += 1;
                            }
                            _ => j += 1,
                        }
                    }
                    if let Some(target) = last_type {
                        pending_scope = Some(target);
                    }
                    i = j;
                    continue;
                }
                if kw == "fn" {
                    if let Some(Token {
                        kind: TokenKind::Ident(name),
                        ..
                    }) = tokens.get(i + 1)
                    {
                        let (qualified, kind) = if let Some((owner, _)) = scopes.last() {
                            (format!("{owner}::{name}"), "method")
                        } else {
                            (name.clone(), "function")
                        };
                        out.push(AstSymbol {
                            line,
                            name: qualified,
                            bare_name: name.clone(),
                            kind,
                            signature: line_snippet(&lines, line),
                        });
                        i += 2;
                        continue;
                    }
                }
                if matches!(kw.as_str(), "struct" | "enum" | "trait" | "type" | "mod") {
                    if let Some(Token {
                        kind: TokenKind::Ident(name),
                        ..
                    }) = tokens.get(i + 1)
                    {
                        // Skip `mod tests` inner test modules? Keep all named modules,
                        // and push module scope if it opens `{`.
                        let kind = match kw.as_str() {
                            "struct" => "struct",
                            "enum" => "enum",
                            "trait" => "trait",
                            "type" => "type",
                            _ => "module",
                        };
                        if kw == "trait" || kw == "mod" {
                            pending_scope = Some(name.clone());
                        }
                        out.push(AstSymbol {
                            line,
                            name: name.clone(),
                            bare_name: name.clone(),
                            kind,
                            signature: line_snippet(&lines, line),
                        });
                        i += 2;
                        continue;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

fn skip_angle_brackets(tokens: &[Token], mut idx: usize) -> usize {
    if !matches!(tokens.get(idx), Some(Token { kind: TokenKind::Punct('<'), .. })) {
        return idx;
    }
    let mut depth = 0i32;
    while idx < tokens.len() {
        match tokens[idx].kind {
            TokenKind::Punct('<') => depth += 1,
            TokenKind::Punct('>') => {
                depth -= 1;
                if depth <= 0 {
                    return idx + 1;
                }
            }
            TokenKind::Punct('{') | TokenKind::Punct(';') => return idx,
            _ => {}
        }
        idx += 1;
    }
    idx
}

fn extract_ts_js_symbols(src: &str) -> Vec<AstSymbol> {
    let tokens = tokenize_code("ts", src);
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    let mut brace_depth: i32 = 0;
    let mut class_scopes: Vec<(String, i32)> = Vec::new();
    let mut pending_class: Option<String> = None;

    let mut i = 0usize;
    while i < tokens.len() {
        match &tokens[i].kind {
            TokenKind::Punct('{') => {
                if let Some(cls) = pending_class.take() {
                    class_scopes.push((cls, brace_depth));
                }
                brace_depth += 1;
                i += 1;
                continue;
            }
            TokenKind::Punct('}') => {
                brace_depth = (brace_depth - 1).max(0);
                while let Some((_, d)) = class_scopes.last() {
                    if brace_depth <= *d {
                        class_scopes.pop();
                    } else {
                        break;
                    }
                }
                i += 1;
                continue;
            }
            TokenKind::Ident(kw) => {
                let line = tokens[i].line;
                if kw == "function" {
                    let mut name_idx = i + 1;
                    if matches!(
                        tokens.get(name_idx),
                        Some(Token {
                            kind: TokenKind::Punct('*'),
                            ..
                        })
                    ) {
                        name_idx += 1;
                    }
                    if let Some(Token {
                        kind: TokenKind::Ident(name),
                        ..
                    }) = tokens.get(name_idx)
                    {
                        out.push(AstSymbol {
                            line,
                            name: name.clone(),
                            bare_name: name.clone(),
                            kind: "function",
                            signature: line_snippet(&lines, line),
                        });
                        i = name_idx + 1;
                        continue;
                    }
                } else if matches!(kw.as_str(), "class" | "interface" | "type" | "enum") {
                    if let Some(Token {
                        kind: TokenKind::Ident(name),
                        ..
                    }) = tokens.get(i + 1)
                    {
                        let kind = match kw.as_str() {
                            "class" => "class",
                            "interface" => "interface",
                            "enum" => "enum",
                            _ => "type",
                        };
                        if kw == "class" {
                            pending_class = Some(name.clone());
                        }
                        out.push(AstSymbol {
                            line,
                            name: name.clone(),
                            bare_name: name.clone(),
                            kind,
                            signature: line_snippet(&lines, line),
                        });
                        i += 2;
                        continue;
                    }
                } else if matches!(kw.as_str(), "const" | "let" | "var") && brace_depth == 0 {
                    // Detect `export const foo = (...) =>` or `const foo = async (...) =>`
                    if let Some(Token {
                        kind: TokenKind::Ident(name),
                        ..
                    }) = tokens.get(i + 1)
                    {
                        let mut j = i + 2;
                        let mut saw_eq = false;
                        let mut is_fn = false;
                        let limit = (i + 24).min(tokens.len());
                        while j < limit {
                            match &tokens[j].kind {
                                TokenKind::Punct('=') => {
                                    if matches!(
                                        tokens.get(j + 1),
                                        Some(Token {
                                            kind: TokenKind::Punct('>'),
                                            ..
                                        })
                                    ) {
                                        if saw_eq {
                                            is_fn = true;
                                        }
                                        break;
                                    }
                                    saw_eq = true;
                                }
                                TokenKind::Ident(w) if saw_eq && w == "function" => {
                                    is_fn = true;
                                    break;
                                }
                                TokenKind::Punct(';') => break,
                                _ => {}
                            }
                            j += 1;
                        }
                        if is_fn {
                            out.push(AstSymbol {
                                line,
                                name: name.clone(),
                                bare_name: name.clone(),
                                kind: "function",
                                signature: line_snippet(&lines, line),
                            });
                            i += 2;
                            continue;
                        }
                    }
                } else if let Some((owner, class_depth)) = class_scopes.last().cloned() {
                    // Class method directly inside class body (depth == class_depth + 1)
                    if brace_depth == class_depth + 1
                        && !is_ts_control_or_modifier(kw)
                        && matches!(
                            tokens.get(i + 1),
                            Some(Token {
                                kind: TokenKind::Punct('(') | TokenKind::Punct('<'),
                                ..
                            })
                        )
                    {
                        out.push(AstSymbol {
                            line,
                            name: format!("{owner}.{kw}"),
                            bare_name: kw.clone(),
                            kind: "method",
                            signature: line_snippet(&lines, line),
                        });
                        i += 1;
                        continue;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

fn is_ts_control_or_modifier(w: &str) -> bool {
    matches!(
        w,
        "if" | "for"
            | "while"
            | "switch"
            | "catch"
            | "return"
            | "throw"
            | "new"
            | "typeof"
            | "public"
            | "private"
            | "protected"
            | "readonly"
            | "static"
            | "async"
            | "abstract"
            | "override"
            | "get"
            | "set"
            | "super"
    )
}

fn extract_python_symbols(src: &str) -> Vec<AstSymbol> {
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    let mut class_stack: Vec<(String, usize)> = Vec::new();
    let mut in_triple_double = false;
    let mut in_triple_single = false;

    for (idx, raw_line) in lines.iter().enumerate() {
        let trimmed = raw_line.trim_start();
        // Track multiline docstrings so `def fake()` inside a docstring is ignored.
        if in_triple_double {
            if trimmed.contains("\"\"\"") {
                in_triple_double = false;
            }
            continue;
        }
        if in_triple_single {
            if trimmed.contains("'''") {
                in_triple_single = false;
            }
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("\"\"\"") {
            if !rest.contains("\"\"\"") {
                in_triple_double = true;
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("'''") {
            if !rest.contains("'''") {
                in_triple_single = true;
            }
            continue;
        }
        let indent = raw_line.len() - trimmed.len();
        while let Some((_, cls_indent)) = class_stack.last() {
            if indent <= *cls_indent {
                class_stack.pop();
            } else {
                break;
            }
        }
        let line_no = idx + 1;
        if let Some(rest) = trimmed.strip_prefix("class ") {
            if let Some(name) = take_ident(rest) {
                out.push(AstSymbol {
                    line: line_no,
                    name: name.clone(),
                    bare_name: name.clone(),
                    kind: "class",
                    signature: trimmed.chars().take(120).collect(),
                });
                class_stack.push((name, indent));
            }
        } else if let Some(rest) = trimmed
            .strip_prefix("async def ")
            .or_else(|| trimmed.strip_prefix("def "))
        {
            if let Some(name) = take_ident(rest) {
                let (qualified, kind) = if let Some((owner, _)) = class_stack.last() {
                    (format!("{owner}.{name}"), "method")
                } else {
                    (name.clone(), "function")
                };
                out.push(AstSymbol {
                    line: line_no,
                    name: qualified,
                    bare_name: name,
                    kind,
                    signature: trimmed.chars().take(120).collect(),
                });
            }
        }
    }
    out
}

fn extract_go_symbols(src: &str) -> Vec<AstSymbol> {
    let tokens = tokenize_code("go", src);
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < tokens.len() {
        if let TokenKind::Ident(kw) = &tokens[i].kind {
            let line = tokens[i].line;
            if kw == "func" {
                let mut j = i + 1;
                let mut receiver: Option<String> = None;
                if matches!(
                    tokens.get(j),
                    Some(Token {
                        kind: TokenKind::Punct('('),
                        ..
                    })
                ) {
                    // Receiver `(s *Server)` or `(Server)`
                    j += 1;
                    let mut last_ident = None;
                    while j < tokens.len() {
                        match &tokens[j].kind {
                            TokenKind::Punct(')') => {
                                j += 1;
                                break;
                            }
                            TokenKind::Ident(id) => {
                                last_ident = Some(id.clone());
                                j += 1;
                            }
                            _ => j += 1,
                        }
                    }
                    receiver = last_ident;
                }
                if let Some(Token {
                    kind: TokenKind::Ident(name),
                    ..
                }) = tokens.get(j)
                {
                    let (qualified, kind) = if let Some(recv) = receiver {
                        (format!("{recv}.{name}"), "method")
                    } else {
                        (name.clone(), "function")
                    };
                    out.push(AstSymbol {
                        line,
                        name: qualified,
                        bare_name: name.clone(),
                        kind,
                        signature: line_snippet(&lines, line),
                    });
                    i = j + 1;
                    continue;
                }
            } else if kw == "type" {
                if let Some(Token {
                    kind: TokenKind::Ident(name),
                    ..
                }) = tokens.get(i + 1)
                {
                    let kind = match tokens.get(i + 2).map(|t| &t.kind) {
                        Some(TokenKind::Ident(k)) if k == "struct" => "struct",
                        Some(TokenKind::Ident(k)) if k == "interface" => "interface",
                        _ => "type",
                    };
                    out.push(AstSymbol {
                        line,
                        name: name.clone(),
                        bare_name: name.clone(),
                        kind,
                        signature: line_snippet(&lines, line),
                    });
                    i += 2;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

fn extract_fallback_symbols(ext: &str, src: &str) -> Vec<AstSymbol> {
    let mut out = Vec::new();
    for (idx, line) in src.lines().enumerate() {
        if let Some((sym, kind)) = crate::index_cmd::detect_declaration(ext, line) {
            out.push(AstSymbol {
                line: idx + 1,
                name: sym.clone(),
                bare_name: sym,
                kind,
                signature: line.trim().chars().take(120).collect(),
            });
        }
    }
    out
}

fn take_ident(s: &str) -> Option<String> {
    let ident: String = s
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if ident.is_empty() {
        None
    } else {
        Some(ident)
    }
}

fn is_common_keyword(s: &str) -> bool {
    matches!(
        s,
        "pub"
            | "let"
            | "mut"
            | "const"
            | "var"
            | "for"
            | "while"
            | "loop"
            | "match"
            | "else"
            | "return"
            | "async"
            | "await"
            | "true"
            | "false"
            | "None"
            | "Some"
            | "Result"
            | "Option"
            | "String"
            | "Vec"
            | "self"
            | "Self"
            | "impl"
            | "struct"
            | "enum"
            | "trait"
            | "type"
            | "use"
            | "mod"
            | "import"
            | "from"
            | "export"
            | "default"
            | "class"
            | "interface"
            | "function"
            | "def"
            | "func"
            | "package"
            | "where"
            | "this"
            | "null"
            | "undefined"
            | "void"
            | "string"
            | "number"
            | "boolean"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_rust_symbols_ignoring_comments_and_strings() {
        let src = r#"
// fn fake_in_comment() {}
/* struct FakeBlockComment {} */
const FAKE: &str = "pub fn fake_in_string() {}";

pub struct AuthService<T> {
    inner: T,
}

pub trait TokenValidator {
    fn validate(&self, tok: &str) -> bool;
}

impl<T> TokenValidator for AuthService<T> {
    fn validate(&self, tok: &str) -> bool {
        !tok.is_empty()
    }
}

pub async fn bootstrap() {}
"#;
        let syms = extract_ast_symbols("rs", src);
        let names: Vec<&str> = syms.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"AuthService"), "got {names:?}");
        assert!(names.contains(&"TokenValidator"), "got {names:?}");
        assert!(names.contains(&"AuthService::validate"), "got {names:?}");
        assert!(names.contains(&"bootstrap"), "got {names:?}");
        assert!(!names.iter().any(|n| n.contains("fake")), "got {names:?}");
    }

    #[test]
    fn extracts_typescript_symbols_and_methods() {
        let src = r#"
// export function fakeComment() {}
export interface UserRecord {
  id: string;
}
export class UserStore {
  async findById(id: string): Promise<UserRecord | null> {
    const s = "class FakeInString {}";
    return null;
  }
}
export const formatUser = (u: UserRecord) => u.id;
export async function loadUsers() {}
"#;
        let syms = extract_ast_symbols("ts", src);
        let names: Vec<&str> = syms.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"UserRecord"), "got {names:?}");
        assert!(names.contains(&"UserStore"), "got {names:?}");
        assert!(names.contains(&"UserStore.findById"), "got {names:?}");
        assert!(names.contains(&"formatUser"), "got {names:?}");
        assert!(names.contains(&"loadUsers"), "got {names:?}");
        assert!(!names.iter().any(|n| n.contains("Fake") || n.contains("fake")));
    }

    #[test]
    fn extracts_python_symbols_ignoring_docstrings() {
        let src = r#"
"""
def fake_docstring_fn():
    pass
"""

class Pipeline:
    async def run(self):
        return True

def helper_fn(x):
    return x + 1
"#;
        let syms = extract_ast_symbols("py", src);
        let names: Vec<&str> = syms.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Pipeline", "Pipeline.run", "helper_fn"]);
    }

    #[test]
    fn extracts_go_structs_interfaces_and_receiver_methods() {
        let src = r#"
package server

// func FakeComment() {}
type Router interface {
    Serve() error
}

type Server struct {
    addr string
}

func (s *Server) Start() error {
    return nil
}

func NewServer() *Server {
    return &Server{}
}
"#;
        let syms = extract_ast_symbols("go", src);
        let names: Vec<&str> = syms.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Router", "Server", "Server.Start", "NewServer"]
        );
    }

    #[test]
    fn reference_graph_ranks_most_referenced_core_file_first() {
        let core_src = "pub struct CoreEngine {}\nimpl CoreEngine { pub fn execute(&self) {} }\n";
        let leaf_src = "pub fn leaf_only() {}\n";
        let caller1 = "use crate::core::CoreEngine; fn a(e: CoreEngine) { e.execute(); }\n";
        let caller2 = "use crate::core::CoreEngine; fn b(e: CoreEngine) { e.execute(); }\n";
        let entries = vec![
            FileSymbolEntry {
                rel_path: "src/leaf.rs".into(),
                symbols: extract_ast_symbols("rs", leaf_src),
                referenced_idents: extract_referenced_identifiers("rs", leaf_src),
            },
            FileSymbolEntry {
                rel_path: "src/core.rs".into(),
                symbols: extract_ast_symbols("rs", core_src),
                referenced_idents: extract_referenced_identifiers("rs", core_src),
            },
            FileSymbolEntry {
                rel_path: "src/a.rs".into(),
                symbols: extract_ast_symbols("rs", caller1),
                referenced_idents: extract_referenced_identifiers("rs", caller1),
            },
            FileSymbolEntry {
                rel_path: "src/b.rs".into(),
                symbols: extract_ast_symbols("rs", caller2),
                referenced_idents: extract_referenced_identifiers("rs", caller2),
            },
        ];
        let map = rank_and_format_repo_map(".", 4, entries, 4_000);
        let core_pos = map.find("src/core.rs").expect("core.rs present");
        let leaf_pos = map.find("src/leaf.rs").expect("leaf.rs present");
        assert!(
            core_pos < leaf_pos,
            "expected heavily referenced src/core.rs before src/leaf.rs:\n{map}"
        );
    }
}
