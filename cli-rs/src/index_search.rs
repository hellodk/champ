//! Lexical + vector read path over persisted `.idx` caches (TS VectorStore format v1).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::Deserialize;
use serde_json::Value;

use crate::index_cmd::{index_cache_path, read_index_manifest, IndexManifest};

#[derive(Debug, Clone)]
pub(crate) struct VectorChunk {
    pub(crate) file_path: String,
    pub(crate) chunk_text: String,
    pub(crate) start_line: u32,
    pub(crate) end_line: u32,
    pub(crate) symbol_name: Option<String>,
    pub(crate) chunk_type: String,
    pub(crate) embedding: Vec<f32>,
}

#[derive(Debug, Deserialize)]
struct VectorHeader {
    version: u32,
    count: u32,
    dim: u32,
    #[serde(rename = "embeddingModelId", default)]
    embedding_model_id: Option<String>,
    chunks: Vec<VectorChunkMeta>,
}

#[derive(Debug, Deserialize)]
struct VectorChunkMeta {
    #[serde(rename = "k")]
    _key: String,
    #[serde(rename = "filePath")]
    file_path: String,
    #[serde(rename = "chunkText")]
    chunk_text: String,
    #[serde(rename = "startLine")]
    start_line: u32,
    #[serde(rename = "endLine")]
    end_line: u32,
    #[serde(rename = "symbolName")]
    symbol_name: Option<String>,
    #[serde(rename = "chunkType")]
    chunk_type: String,
}

#[derive(Debug, Clone)]
pub(crate) struct LoadedVectorIndex {
    pub(crate) embedding_model_id: Option<String>,
    pub(crate) chunks: Vec<VectorChunk>,
    pub(crate) norms: Vec<f32>,
    pub(crate) simhashes: Vec<u64>,
}

type VectorIndexCacheKey = (PathBuf, u64, u128);

fn vector_index_cache() -> &'static Mutex<HashMap<VectorIndexCacheKey, Arc<LoadedVectorIndex>>> {
    static CACHE: OnceLock<Mutex<HashMap<VectorIndexCacheKey, Arc<LoadedVectorIndex>>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn load_vector_index_with_meta_cached(path: &Path) -> Result<Arc<LoadedVectorIndex>, String> {
    let meta = fs::metadata(path).map_err(|e| format!("stat index: {e}"))?;
    let size = meta.len();
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let key = (path.to_path_buf(), size, mtime_ns);
    if let Ok(cache) = vector_index_cache().lock() {
        if let Some(hit) = cache.get(&key) {
            return Ok(Arc::clone(hit));
        }
    }
    let loaded = Arc::new(load_vector_index_with_meta(path)?);
    if let Ok(mut cache) = vector_index_cache().lock() {
        cache.retain(|(p, _, _), _| p != path);
        cache.insert(key, Arc::clone(&loaded));
    }
    Ok(loaded)
}

fn detect_index_staleness(workspace: &Path, manifest: &IndexManifest) -> Option<String> {
    const MAX_HASH_BYTES: u64 = 512 * 1024;
    let mut resized = 0usize;
    let mut modified = 0usize;
    let mut missing = 0usize;
    for (rel, state) in &manifest.files {
        let abs = workspace.join(rel);
        match fs::metadata(&abs) {
            Ok(meta) => {
                if meta.len() != state.size {
                    resized += 1;
                } else {
                    let cur_mtime_ns = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos());
                    // Metadata-first fast path: skip SHA-256 when size and mtime both match.
                    if state.mtime_ns.is_some() && cur_mtime_ns == state.mtime_ns {
                        continue;
                    }
                    if meta.len() <= MAX_HASH_BYTES && !state.sha256.is_empty() {
                        if let Ok(bytes) = fs::read(&abs) {
                            if crate::index_cmd::sha256_hex(&bytes) != state.sha256 {
                                modified += 1;
                            }
                        }
                    }
                }
            }
            Err(_) => missing += 1,
        }
    }
    if resized == 0 && modified == 0 && missing == 0 {
        None
    } else {
        Some(format!(
            "Note: index may be stale ({resized} resized, {modified} modified, {missing} missing file(s)); run `champ index --rebuild` for fresh results.\n"
        ))
    }
}

pub(crate) fn load_vector_index(path: &Path) -> Result<Vec<VectorChunk>, String> {
    Ok(load_vector_index_with_meta(path)?.chunks)
}

pub(crate) fn load_vector_index_with_meta(path: &Path) -> Result<LoadedVectorIndex, String> {
    let raw = fs::read(path).map_err(|e| format!("read index: {e}"))?;
    let nl = raw
        .iter()
        .position(|&b| b == b'\n')
        .ok_or("invalid index: no header")?;
    let meta: VectorHeader =
        serde_json::from_slice(&raw[..nl]).map_err(|e| format!("index header: {e}"))?;
    if meta.version != 1 || meta.count as usize != meta.chunks.len() || meta.dim == 0 {
        return Err("unsupported or corrupt index header".into());
    }
    let dim = meta.dim as usize;
    let emb_start = nl + 1;
    let need = emb_start + meta.chunks.len() * dim * 4;
    if raw.len() < need {
        return Err("index file truncated".into());
    }
    let mut out = Vec::with_capacity(meta.chunks.len());
    let mut norms = Vec::with_capacity(meta.chunks.len());
    let mut simhashes = Vec::with_capacity(meta.chunks.len());
    for (i, c) in meta.chunks.into_iter().enumerate() {
        let offset = emb_start + i * dim * 4;
        let bytes = &raw[offset..offset + dim * 4];
        let mut embedding = Vec::with_capacity(dim);
        let mut norm_sq = 0f32;
        for j in 0..dim {
            let start = j * 4;
            let v = f32::from_le_bytes([
                bytes[start],
                bytes[start + 1],
                bytes[start + 2],
                bytes[start + 3],
            ]);
            norm_sq += v * v;
            embedding.push(v);
        }
        norms.push(norm_sq.sqrt());
        simhashes.push(compute_simhash64(&embedding));
        out.push(VectorChunk {
            file_path: c.file_path,
            chunk_text: c.chunk_text,
            start_line: c.start_line,
            end_line: c.end_line,
            symbol_name: c.symbol_name,
            chunk_type: c.chunk_type,
            embedding,
        });
    }
    Ok(LoadedVectorIndex {
        embedding_model_id: meta.embedding_model_id,
        chunks: out,
        norms,
        simhashes,
    })
}

fn vector_norm(v: &[f32]) -> f32 {
    v.iter().map(|x| x * x).sum::<f32>().sqrt()
}

fn cosine_with_norms(a: &[f32], na: f32, b: &[f32], nb: f32) -> f32 {
    if a.len() != b.len() || a.is_empty() || na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    dot / (na * nb)
}

#[cfg(test)]
fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0f32;
    let mut na = 0f32;
    let mut nb = 0f32;
    for i in 0..a.len() {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    if na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    dot / (na.sqrt() * nb.sqrt())
}

fn should_skip_keyword_dir(path: &Path, workspace: &Path) -> bool {
    if path == workspace {
        return false;
    }
    if let Ok(rel) = path.strip_prefix(workspace) {
        let rel_s = rel.to_string_lossy().replace('\\', "/");
        if matches!(
            rel_s.as_str(),
            ".champ/sessions"
                | ".champ/checkpoints"
                | ".champ/worktrees"
                | ".champ/logs"
                | ".champ/jobs"
        ) {
            return true;
        }
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    crate::agent::tools::is_ignored_dir_name(name)
}

fn should_skip_keyword_file(path: &Path, workspace: &Path) -> bool {
    if path
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(crate::agent::tools::is_ignored_artifact_file_name)
    {
        return true;
    }
    let Ok(rel) = path.strip_prefix(workspace) else {
        return false;
    };
    let rel_s = rel.to_string_lossy().replace('\\', "/");
    if let Some(rest) = rel_s.strip_prefix(".champ/") {
        if !rest.contains('/')
            && (rest.ends_with(".json") || rest.ends_with(".jsonl") || rest.ends_with(".lock"))
        {
            return true;
        }
    }
    false
}

fn keyword_term_weight(term: &str) -> f32 {
    if term.contains(':')
        || term.contains('/')
        || term.contains('-')
        || term.contains('_')
        || term.chars().any(|c| c.is_ascii_digit())
    {
        1.5
    } else {
        1.0
    }
}

fn is_keyword_stop_word(term: &str) -> bool {
    matches!(
        term,
        "the" | "and" | "for" | "with" | "from" | "this" | "that" | "into"
            | "are" | "was" | "can" | "you" | "tell" | "what" | "how" | "being"
    )
}

fn split_camel_case(token: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = token.chars().collect();
    for i in 0..chars.len() {
        let ch = chars[i];
        let prev = i.checked_sub(1).map(|j| chars[j]);
        let next = chars.get(i + 1).copied();
        let boundary = if let Some(p) = prev {
            (p.is_ascii_lowercase() && ch.is_ascii_uppercase())
                || (p.is_ascii_uppercase()
                    && ch.is_ascii_uppercase()
                    && next.is_some_and(|n| n.is_ascii_lowercase()))
        } else {
            false
        };
        if boundary && !cur.is_empty() {
            parts.push(cur.to_ascii_lowercase());
            cur.clear();
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        parts.push(cur.to_ascii_lowercase());
    }
    parts
}

fn expand_query_terms(query: &str) -> Vec<(String, f32)> {
    let mut terms: Vec<(String, f32)> = Vec::new();
    let push_unique = |list: &mut Vec<(String, f32)>, term: String, weight: f32| {
        if term.len() <= 2 || is_keyword_stop_word(&term) {
            return;
        }
        if !list.iter().any(|(t, _)| t == &term) {
            list.push((term, weight));
        }
    };
    for raw in query.split_whitespace() {
        let lower = raw.to_ascii_lowercase();
        let base_weight = keyword_term_weight(&lower);
        push_unique(&mut terms, lower.clone(), base_weight);
        for sub in raw.split(|c: char| !c.is_alphanumeric() && c != '_') {
            if sub.len() <= 2 {
                continue;
            }
            let sub_lower = sub.to_ascii_lowercase();
            if sub_lower != lower {
                push_unique(&mut terms, sub_lower, 0.75);
            }
            for part in split_camel_case(sub) {
                if part.len() > 2 && part != raw.to_ascii_lowercase() {
                    push_unique(&mut terms, part, 0.6);
                }
            }
        }
    }
    terms
}

fn is_comment_line(trimmed: &str) -> bool {
    trimmed.starts_with("//")
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
        || trimmed.starts_with("# ")
        || trimmed == "#"
        || trimmed.starts_with("-- ")
}

fn is_test_or_doc_relpath(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower.ends_with(".md")
        || lower.ends_with(".mdx")
        || lower.ends_with(".rst")
        || lower.contains("/tests/")
        || lower.contains("/__tests__/")
        || lower.starts_with("tests/")
        || lower.contains(".test.")
        || lower.contains(".spec.")
}

fn line_tokens(line: &str) -> Vec<String> {
    line.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-' && c != '.')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect()
}

fn keyword_hits(workspace: &Path, query: &str, top_k: usize) -> Vec<(String, u32, String, f32)> {
    let terms = expand_query_terms(query);
    if terms.is_empty() {
        return Vec::new();
    }
    let total_weight: f32 = terms.iter().map(|(_, w)| *w).sum();
    let mut hits: Vec<(String, u32, String, f32)> = Vec::new();
    let manifest = read_index_manifest(&index_cache_path(workspace));
    let files: Vec<String> = manifest
        .map(|m| m.files.keys().cloned().collect())
        .unwrap_or_default();
    let scan_paths: Vec<PathBuf> = if files.is_empty() {
        walkdir::WalkDir::new(workspace)
            .max_depth(8)
            .into_iter()
            .filter_entry(|e| {
                !e.file_type().is_dir() || !should_skip_keyword_dir(e.path(), workspace)
            })
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file() && !should_skip_keyword_file(e.path(), workspace))
            .map(|e| e.path().to_path_buf())
            .collect()
    } else {
        files.iter().map(|rel| workspace.join(rel)).collect()
    };
    let retain_cap = top_k.saturating_mul(4).max(top_k);
    for path in scan_paths {
        if !path.is_file() {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let rel = path
            .strip_prefix(workspace)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| path.display().to_string());
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_low_priority_file = is_test_or_doc_relpath(&rel);
        for (i, line) in text.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = line.to_lowercase();
            let tokens = line_tokens(line);
            let matched_weight: f32 = terms
                .iter()
                .filter(|(t, _)| tokens.iter().any(|tok| tok == t) || lower.contains(t.as_str()))
                .map(|(t, w)| {
                    if tokens.iter().any(|tok| {
                        tok == t
                            || tok
                                .split(|c: char| !c.is_alphanumeric() && c != '_')
                                .any(|p| p == t)
                    }) || t.contains('/')
                        || t.contains(':')
                        || t.contains('.')
                    {
                        *w
                    } else {
                        *w * 0.75
                    }
                })
                .sum();
            if matched_weight == 0.0 {
                continue;
            }
            let mut score = matched_weight / total_weight;
            // Language-aware adjustments: boost declarations, down-weight comments/tests/docs.
            if crate::index_cmd::detect_declaration(&ext, line).is_some() {
                score *= 1.25;
            }
            if is_comment_line(trimmed) {
                score *= 0.6;
            }
            if is_low_priority_file {
                score *= 0.85;
            }
            hits.push((rel.clone(), (i + 1) as u32, line.to_string(), score));
            if hits.len() > retain_cap.saturating_mul(2) {
                sort_keyword_hits(&mut hits);
                hits.truncate(retain_cap);
            }
        }
    }
    sort_keyword_hits(&mut hits);
    hits.truncate(top_k);
    hits
}

fn sort_keyword_hits(hits: &mut [(String, u32, String, f32)]) {
    hits.sort_by(|a, b| {
        b.3.partial_cmp(&a.3)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
            .then_with(|| a.1.cmp(&b.1))
    });
}

const LOW_CONFIDENCE_KEYWORD_THRESHOLD: f32 = 0.45;

fn format_search_header(
    query: &str,
    semantic_used: bool,
    keyword_used: bool,
    best_keyword_score: Option<f32>,
) -> String {
    if semantic_used && keyword_used {
        return format!("Semantic search results for: \"{query}\" (hybrid: vector + keyword)\n");
    }
    if semantic_used {
        return format!("Semantic search results for: \"{query}\" (vector)\n");
    }
    let mut header = format!(
        "Keyword fallback search for: \"{query}\" (no vector index used — run `champ index --rebuild` for semantic + FTS5 search)\n"
    );
    if let Some(best) = best_keyword_score {
        if best < LOW_CONFIDENCE_KEYWORD_THRESHOLD {
            header.push_str(&format!(
                "Note: Low-confidence lexical matches only (best score {best:.2}); verify relevance before relying on these files.\n"
            ));
        }
    }
    header
}

const RRF_K: f32 = 60.0;
const SEMANTIC_SNIPPET_DEFAULT_MAX_CHARS: usize = 2_400;
const ANN_PREFILTER_THRESHOLD: usize = 2_000;

fn snippet_max_chars() -> usize {
    std::env::var("CHAMP_SEARCH_SNIPPET_CHARS")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .map(|n| n.clamp(400, 8_000))
        .unwrap_or(SEMANTIC_SNIPPET_DEFAULT_MAX_CHARS)
}

/// 64-bit sign-projection SimHash for fast approximate pre-filtering on large corpora.
fn compute_simhash64(vec: &[f32]) -> u64 {
    if vec.is_empty() {
        return 0;
    }
    let mut sig = 0u64;
    for bit in 0..64u32 {
        let mut acc = 0.0f32;
        let mut i = bit as usize;
        while i < vec.len() {
            acc += vec[i];
            i += 64;
        }
        if acc >= 0.0 {
            sig |= 1u64 << bit;
        }
    }
    sig
}

#[derive(Debug, Clone)]
struct FusedHit {
    path: String,
    start: u32,
    end: u32,
    symbol: Option<String>,
    text: String,
    rrf_score: f32,
    semantic_detail: Option<(f32, f32, f32, f32)>,
    keyword_score: Option<f32>,
    sources: Vec<&'static str>,
}

fn ranges_overlap(a_start: u32, a_end: u32, b_start: u32, b_end: u32) -> bool {
    a_start <= b_end && b_start <= a_end
}

fn fuse_rrf_hits(
    semantic: Vec<(String, u32, u32, Option<String>, String, f32, f32, f32, f32)>,
    keyword: Vec<(String, u32, String, f32)>,
    top_k: usize,
) -> Vec<FusedHit> {
    let mut fused: Vec<FusedHit> = Vec::new();

    for (rank, (path, start, end, symbol, text, total, sim, sym_boost, path_boost)) in
        semantic.into_iter().enumerate()
    {
        let contrib = 1.0 / (RRF_K + (rank + 1) as f32);
        if let Some(existing) = fused
            .iter_mut()
            .find(|h| h.path == path && ranges_overlap(h.start, h.end, start, end))
        {
            existing.rrf_score += contrib;
            if existing.semantic_detail.is_none() {
                existing.semantic_detail = Some((total, sim, sym_boost, path_boost));
            }
            if !existing.sources.contains(&"semantic") {
                existing.sources.push("semantic");
            }
        } else {
            fused.push(FusedHit {
                path,
                start,
                end,
                symbol,
                text,
                rrf_score: contrib,
                semantic_detail: Some((total, sim, sym_boost, path_boost)),
                keyword_score: None,
                sources: vec!["semantic"],
            });
        }
    }

    for (rank, (path, line, text, kw_score)) in keyword.into_iter().enumerate() {
        let contrib = 1.0 / (RRF_K + (rank + 1) as f32);
        if let Some(existing) = fused
            .iter_mut()
            .find(|h| h.path == path && ranges_overlap(h.start, h.end, line, line))
        {
            existing.rrf_score += contrib;
            existing.keyword_score = Some(existing.keyword_score.map_or(kw_score, |s| s.max(kw_score)));
            if !existing.sources.contains(&"keyword") {
                existing.sources.push("keyword");
            }
        } else {
            fused.push(FusedHit {
                path,
                start: line,
                end: line,
                symbol: None,
                text,
                rrf_score: contrib,
                semantic_detail: None,
                keyword_score: Some(kw_score),
                sources: vec!["keyword"],
            });
        }
    }

    fused.sort_by(|a, b| {
        b.rrf_score
            .partial_cmp(&a.rrf_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.start.cmp(&b.start))
    });
    fused.truncate(top_k);
    fused
}

/// Deterministic multi-signal reranker applied after RRF fusion.
/// Rewards exact symbol/path hits, phrase proximity, multi-term coverage, and
/// dual-channel agreement while gently down-weighting test/doc noise.
fn rerank_fused_hits(hits: &mut [FusedHit], q_terms: &[String]) {
    if q_terms.is_empty() || hits.len() <= 1 {
        return;
    }
    let wants_tests_or_docs = q_terms
        .iter()
        .any(|t| matches!(t.as_str(), "test" | "tests" | "spec" | "doc" | "docs" | "readme"));
    let joined_phrase = if q_terms.len() >= 2 {
        Some(q_terms.join(" "))
    } else {
        None
    };
    for h in hits.iter_mut() {
        let path_l = h.path.to_ascii_lowercase();
        let sym_l = h.symbol.as_deref().unwrap_or("").to_ascii_lowercase();
        let text_l = h.text.to_ascii_lowercase();
        let mut bonus = 0.0f32;
        let mut covered = 0usize;
        for t in q_terms {
            if !sym_l.is_empty() && sym_l == *t {
                bonus += 0.03;
            } else if !sym_l.is_empty() && sym_l.contains(t.as_str()) {
                bonus += 0.015;
            }
            if path_l.contains(t.as_str()) {
                bonus += 0.008;
            }
            if sym_l.contains(t.as_str()) || path_l.contains(t.as_str()) || text_l.contains(t.as_str())
            {
                covered += 1;
            }
        }
        let coverage = covered as f32 / q_terms.len() as f32;
        bonus += coverage * 0.012;
        if let Some(ref phrase) = joined_phrase {
            if text_l.contains(phrase.as_str()) {
                bonus += 0.01;
            }
        }
        if h.sources.len() > 1 {
            bonus += 0.015;
        }
        if !wants_tests_or_docs && is_test_or_doc_relpath(&h.path) {
            bonus -= 0.008;
        }
        h.rrf_score += bonus;
    }
    hits.sort_by(|a, b| {
        b.rrf_score
            .partial_cmp(&a.rrf_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.start.cmp(&b.start))
    });
}

pub async fn codebase_search(
    workspace: &Path,
    query: &str,
    top_k: usize,
) -> Result<String, String> {
    codebase_search_with_explain(workspace, query, top_k, false).await
}

pub async fn codebase_search_with_explain(
    workspace: &Path,
    query: &str,
    top_k: usize,
    explain: bool,
) -> Result<String, String> {
    codebase_search_filtered(workspace, query, top_k, explain, |_| true).await
}

pub async fn codebase_search_filtered<F>(
    workspace: &Path,
    query: &str,
    top_k: usize,
    explain: bool,
    allow_path: F,
) -> Result<String, String>
where
    F: Fn(&str) -> bool,
{
    let query = query.trim();
    if query.is_empty() {
        return Err("query is required".into());
    }
    let top_k = top_k.clamp(1, 20);
    let candidate_k = (top_k * 2).clamp(top_k, 40);
    let q_terms: Vec<String> = expand_query_terms(query)
        .into_iter()
        .map(|(t, _)| t)
        .collect();
    let index_path = index_cache_path(workspace);
    let manifest = read_index_manifest(&index_path);
    let mut semantic_used = false;
    let mut semantic_hits: Vec<(String, u32, u32, Option<String>, String, f32, f32, f32, f32)> =
        Vec::new();

    if index_path.is_file() {
        if let Ok(loaded) = load_vector_index_with_meta_cached(&index_path) {
            if let Ok(ep) = resolve_embedding_endpoint() {
                let current_identity =
                    format!("{}|{}", ep.base_url.trim_end_matches('/'), ep.model);
                let model_ok = loaded
                    .embedding_model_id
                    .as_deref()
                    .is_none_or(|m| m == ep.model);
                let identity_ok = manifest
                    .as_ref()
                    .and_then(|m| m.embedding_identity.as_deref())
                    == Some(current_identity.as_str());
                if model_ok && identity_ok {
                    if let Ok(query_emb) = embed_query(query).await {
                        let expected_dim = loaded
                            .chunks
                            .first()
                            .map(|c| c.embedding.len())
                            .unwrap_or(0);
                        if expected_dim > 0 && query_emb.len() == expected_dim {
                            semantic_used = true;
                            let q_norm = vector_norm(&query_emb);
                            let candidate_indices: Vec<usize> =
                                if loaded.chunks.len() > ANN_PREFILTER_THRESHOLD {
                                    let q_sig = compute_simhash64(&query_emb);
                                    let mut scored: Vec<(u32, usize)> = loaded
                                        .chunks
                                        .iter()
                                        .enumerate()
                                        .filter(|(_, c)| allow_path(&c.file_path))
                                        .map(|(idx, c)| {
                                            let sig = loaded
                                                .simhashes
                                                .get(idx)
                                                .copied()
                                                .unwrap_or_else(|| compute_simhash64(&c.embedding));
                                            ((q_sig ^ sig).count_ones(), idx)
                                        })
                                        .collect();
                                    let keep = (candidate_k * 16).max(512);
                                    if scored.len() > keep {
                                        scored.select_nth_unstable_by_key(keep, |&(d, _)| d);
                                        scored.truncate(keep);
                                    }
                                    scored.into_iter().map(|(_, idx)| idx).collect()
                                } else {
                                    (0..loaded.chunks.len()).collect()
                                };
                            for idx in candidate_indices {
                                let c = &loaded.chunks[idx];
                                if !allow_path(&c.file_path) {
                                    continue;
                                }
                                let c_norm = loaded
                                    .norms
                                    .get(idx)
                                    .copied()
                                    .unwrap_or_else(|| vector_norm(&c.embedding));
                                let sim = cosine_with_norms(&query_emb, q_norm, &c.embedding, c_norm);
                                let sym_lower =
                                    c.symbol_name.as_deref().unwrap_or("").to_ascii_lowercase();
                                let path_lower = c.file_path.to_ascii_lowercase();
                                let sym_boost = if !sym_lower.is_empty()
                                    && q_terms.iter().any(|t| sym_lower.contains(t))
                                {
                                    0.15
                                } else {
                                    0.0
                                };
                                let path_boost = if q_terms.iter().any(|t| path_lower.contains(t)) {
                                    0.08
                                } else {
                                    0.0
                                };
                                semantic_hits.push((
                                    c.file_path.clone(),
                                    c.start_line,
                                    c.end_line,
                                    c.symbol_name.clone(),
                                    c.chunk_text.clone(),
                                    sim + sym_boost + path_boost,
                                    sim,
                                    sym_boost,
                                    path_boost,
                                ));
                            }
                            semantic_hits.sort_by(|a, b| {
                                b.5.partial_cmp(&a.5).unwrap_or(std::cmp::Ordering::Equal)
                            });
                            semantic_hits.truncate(candidate_k);
                        }
                    }
                }
            }
        }
    }

    let fts_path = crate::index_fts::fts_db_path(&index_path);
    let raw_kw = if fts_path.is_file() {
        match crate::index_fts::search_fts_index(&fts_path, &q_terms, candidate_k) {
            Ok(hits) => hits,
            Err(_) => keyword_hits(workspace, query, candidate_k),
        }
    } else {
        keyword_hits(workspace, query, candidate_k)
    };
    let kw: Vec<(String, u32, String, f32)> = raw_kw
        .into_iter()
        .filter(|(rel, _, _, _)| allow_path(rel))
        .collect();
    let keyword_used = !kw.is_empty();
    let best_kw = kw.first().map(|h| h.3);

    let mut lines = vec![format_search_header(
        query,
        semantic_used,
        keyword_used,
        best_kw,
    )];
    if semantic_used {
        if let Some(ref m) = manifest {
            if let Some(stale_note) = detect_index_staleness(workspace, m) {
                lines.push(stale_note);
            }
        }
    }

    if !semantic_used && !keyword_used {
        lines.push(
            "No matches found. Build an index with `champ index --rebuild` or try a different query.\n"
                .into(),
        );
        return Ok(lines.join("\n"));
    }

    let mut fused = fuse_rrf_hits(semantic_hits, kw, candidate_k);
    rerank_fused_hits(&mut fused, &q_terms);
    fused.truncate(top_k);
    for (idx, h) in fused.into_iter().enumerate() {
        let n = idx + 1;
        let sym_note = h
            .symbol
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| format!(" ({s})"))
            .unwrap_or_default();
        let loc = if h.start == h.end {
            format!("{}:{}", h.path, h.start)
        } else {
            format!("{}:{}-{}", h.path, h.start, h.end)
        };
        let sources = h.sources.join("+");
        let display_score = if h.sources.len() == 1 && h.sources[0] == "keyword" {
            h.keyword_score.unwrap_or(h.rrf_score)
        } else if h.sources.len() == 1 && h.sources[0] == "semantic" {
            h.semantic_detail.map(|d| d.0).unwrap_or(h.rrf_score)
        } else {
            h.rrf_score
        };
        if explain {
            let mut details = vec![format!("rrf={:.4}", h.rrf_score)];
            if let Some((_, sim, sym_b, path_b)) = h.semantic_detail {
                details.push(format!("sim={sim:.2} sym={sym_b:+.2} path={path_b:+.2}"));
            }
            if let Some(ks) = h.keyword_score {
                details.push(format!("term_overlap={ks:.2}"));
            }
            lines.push(format!(
                "### [{n}] {loc}{sym_note} — sources: {sources}; score: {display_score:.2} ({})",
                details.join("; ")
            ));
        } else {
            lines.push(format!(
                "### [{n}] {loc}{sym_note} — sources: {sources}; score: {display_score:.2}"
            ));
        }
        lines.push("```".into());
        let snip_limit = snippet_max_chars();
        let snip: String = h.text.chars().take(snip_limit).collect();
        lines.push(snip);
        if h.text.chars().count() > snip_limit {
            lines.push("… (truncated)".into());
        }
        lines.push("```\n".into());
    }
    Ok(lines.join("\n"))
}

pub async fn embed_texts(
    ep: &EmbeddingEndpoint,
    inputs: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    let url = embeddings_url(&ep.base_url);
    let client = crate::tls::apply_tls_and_proxy(
        reqwest::Client::builder().timeout(std::time::Duration::from_secs(60)),
    )?
    .build()
    .map_err(|e| e.to_string())?;
    let body = serde_json::json!({
        "model": ep.model,
        "input": inputs,
    });
    let mut req = client.post(&url).json(&body);
    if let Some(key) = ep.api_key.as_ref() {
        if !key.is_empty() {
            req = req.bearer_auth(key);
        }
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("embedding request failed: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let err_body = resp.text().await.unwrap_or_default();
        return Err(format!("embedding HTTP {status}: {err_body}"));
    }
    let val: Value = resp.json().await.map_err(|e| e.to_string())?;
    let data = val
        .get("data")
        .and_then(|d| d.as_array())
        .ok_or_else(|| "embedding response missing data".to_string())?;
    let mut ordered: Vec<(usize, Vec<f32>)> = Vec::with_capacity(data.len());
    for (fallback_idx, item) in data.iter().enumerate() {
        let idx = item
            .get("index")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(fallback_idx);
        let emb = item
            .get("embedding")
            .and_then(|e| e.as_array())
            .ok_or_else(|| "embedding item missing vector".to_string())?
            .iter()
            .filter_map(|v| v.as_f64().map(|f| f as f32))
            .collect::<Vec<f32>>();
        ordered.push((idx, emb));
    }
    ordered.sort_by_key(|(idx, _)| *idx);
    Ok(ordered.into_iter().map(|(_, v)| v).collect())
}

async fn embed_query(text: &str) -> Result<Vec<f32>, String> {
    let ep = resolve_embedding_endpoint()?;
    let mut vecs = embed_texts(&ep, &[text.to_string()]).await?;
    vecs.pop()
        .ok_or_else(|| "embedding response contained zero vectors".to_string())
}

pub fn embeddings_url(base: &str) -> String {
    let b = base.trim_end_matches('/');
    if b.ends_with("/v1") {
        format!("{b}/embeddings")
    } else {
        format!("{b}/v1/embeddings")
    }
}

pub struct EmbeddingEndpoint {
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
}

pub fn resolve_embedding_endpoint() -> Result<EmbeddingEndpoint, String> {
    if let (Ok(base_url), Ok(model)) = (
        std::env::var("CHAMP_BASE_URL"),
        std::env::var("CHAMP_EMBEDDING_MODEL"),
    ) {
        if !base_url.trim().is_empty() && !model.trim().is_empty() {
            return Ok(EmbeddingEndpoint {
                base_url,
                model,
                api_key: std::env::var("CHAMP_API_KEY").ok(),
            });
        }
    }
    use crate::config_cmd::{config_path, read_providers_document};
    let reg = read_providers_document()?;
    let assignments = reg.get("assignments").and_then(|a| a.as_object());
    let emb = assignments
        .and_then(|a| a.get("embedding"))
        .and_then(|e| e.as_object());
    let endpoint_id = emb
        .and_then(|e| e.get("endpointId"))
        .and_then(|v| v.as_str())
        .or_else(|| {
            reg.get("endpoints")
                .and_then(|e| e.as_array())
                .and_then(|a| a.first())
                .and_then(|o| o.get("id"))
                .and_then(|v| v.as_str())
        });
    let model = emb
        .and_then(|e| e.get("model"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| {
            fs::read_to_string(config_path())
                .ok()
                .and_then(|t| serde_yaml::from_str::<serde_yaml::Value>(&t).ok())
                .and_then(|d| {
                    d.get("indexing")
                        .and_then(|i| i.get("embeddingModel"))
                        .and_then(|m| m.as_str())
                        .map(str::to_string)
                })
        })
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "no embedding model configured (run `champ provider list`, then `champ model assign embedding <endpoint-id>/<model>` or set indexing.embeddingModel in ~/.champ/config.yaml)".to_string()
        })?;

    let endpoints = reg
        .get("endpoints")
        .and_then(|e| e.as_array())
        .cloned()
        .unwrap_or_default();
    let endpoint = endpoints
        .iter()
        .find(|e| endpoint_id.is_none_or(|id| e.get("id").and_then(|v| v.as_str()) == Some(id)))
        .ok_or_else(|| "no embedding endpoint in providers.json".to_string())?;
    let base_url = endpoint
        .get("baseUrl")
        .and_then(|v| v.as_str())
        .unwrap_or("http://127.0.0.1:11434/v1")
        .to_string();
    let api_key = endpoint
        .get("credential")
        .and_then(|c| c.get("kind"))
        .and_then(|k| k.as_str())
        .filter(|&k| k == "env")
        .and_then(|_| endpoint.get("credential"))
        .and_then(|c| c.get("name"))
        .and_then(|n| n.as_str())
        .and_then(|name| std::env::var(name).ok());
    Ok(EmbeddingEndpoint {
        base_url,
        model,
        api_key,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cosine_identical_vectors_score_one() {
        let v = vec![1.0f32, 0.0, 0.0];
        assert!((cosine_similarity(&v, &v) - 1.0).abs() < 0.001);
    }

    #[test]
    fn keyword_hits_finds_terms_and_ignores_git_node_modules_worktrees() {
        let dir = std::env::temp_dir().join(format!("champ-kw-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
        fs::create_dir_all(dir.join(".worktrees/wt1")).unwrap();
        fs::create_dir_all(dir.join(".champ/sessions")).unwrap();
        fs::write(dir.join("alpha.rs"), "fn authenticate_user() {}\n").unwrap();
        fs::write(dir.join(".git/config"), "authenticate_user\n").unwrap();
        fs::write(dir.join("node_modules/pkg/index.js"), "authenticate_user\n").unwrap();
        fs::write(
            dir.join(".worktrees/wt1/dup.rs"),
            "fn authenticate_user() {}\n",
        )
        .unwrap();
        fs::write(dir.join(".champ/state.json"), "authenticate_user\n").unwrap();
        fs::write(dir.join(".champ/sessions/s1.jsonl"), "authenticate_user\n").unwrap();
        let hits = keyword_hits(&dir, "authenticate", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, "alpha.rs");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn keyword_hits_does_not_truncate_exact_match_behind_partial_hits() {
        let dir = std::env::temp_dir().join(format!("champ-kw-rank-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let noise = "quay.io/hellodk/base-image:golang-1.26\n".repeat(40);
        fs::write(dir.join("00_noise.txt"), noise).unwrap();
        fs::write(
            dir.join("zz_exact.txt"),
            "FROM quay.io/hellodk/base-image:node-22.23.4-20261104-plain # cve\n",
        )
        .unwrap();

        let hits = keyword_hits(
            &dir,
            "quay.io/hellodk/base-image node-22.23.4-20261104-plain cve",
            3,
        );
        assert!(!hits.is_empty());
        assert_eq!(hits[0].0, "zz_exact.txt");
        assert!(hits[0].3 > 0.9);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn keyword_hits_weights_identifier_terms_higher_than_plain_words() {
        let dir = std::env::temp_dir().join(format!("champ-kw-weight-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a_plain.txt"), "vulnerability report\n").unwrap();
        fs::write(dir.join("b_ident.txt"), "node-22.23.4-20261104-plain\n").unwrap();

        let hits = keyword_hits(&dir, "vulnerability node-22.23.4-20261104-plain", 5);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].0, "b_ident.txt");
        assert!(hits[0].3 > hits[1].3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_search_header_labels_keyword_fallback_honestly_and_warns_low_confidence() {
        let low = format_search_header("node image cve", false, true, Some(0.25));
        assert!(low.starts_with("Keyword fallback search for:"));
        assert!(low.contains("no vector index used"));
        assert!(low.contains("Low-confidence lexical matches only (best score 0.25)"));

        let high = format_search_header("verify_session_token", false, true, Some(1.0));
        assert!(high.starts_with("Keyword fallback search for:"));
        assert!(!high.contains("Low-confidence"));

        let hybrid = format_search_header("auth", true, true, Some(0.2));
        assert!(hybrid.starts_with("Semantic search results for:"));
        assert!(hybrid.contains("hybrid: vector + keyword"));
    }

    #[test]
    fn expand_query_terms_splits_camel_case_identifiers() {
        let terms: Vec<String> = expand_query_terms("verifySessionToken")
            .into_iter()
            .map(|(t, _)| t)
            .collect();
        assert!(terms.contains(&"verifysessiontoken".to_string()));
        assert!(terms.contains(&"verify".to_string()));
        assert!(terms.contains(&"session".to_string()));
        assert!(terms.contains(&"token".to_string()));
    }

    #[test]
    fn fuse_rrf_hits_merges_overlapping_channels_and_ranks_dual_match_first() {
        let sem = vec![
            (
                "src/other.rs".into(),
                1,
                10,
                Some("other".into()),
                "other".into(),
                0.9,
                0.9,
                0.0,
                0.0,
            ),
            (
                "src/auth.rs".into(),
                10,
                30,
                Some("verify".into()),
                "fn verify() {}".into(),
                0.85,
                0.85,
                0.0,
                0.0,
            ),
        ];
        let kw = vec![
            ("src/auth.rs".into(), 15, "fn verify() {}".into(), 1.0),
            ("src/noise.rs".into(), 5, "verify comment".into(), 0.5),
        ];
        let fused = fuse_rrf_hits(sem, kw, 10);
        assert_eq!(fused.len(), 3);
        assert_eq!(fused[0].path, "src/auth.rs");
        assert!(fused[0].sources.contains(&"semantic"));
        assert!(fused[0].sources.contains(&"keyword"));
    }

    #[test]
    fn rerank_fused_hits_boosts_exact_symbol_and_coverage() {
        let mut hits = vec![
            FusedHit {
                path: "src/misc.rs".into(),
                start: 1,
                end: 10,
                symbol: Some("other".into()),
                text: "unrelated".into(),
                rrf_score: 0.016,
                semantic_detail: None,
                keyword_score: Some(0.5),
                sources: vec!["keyword"],
            },
            FusedHit {
                path: "src/auth.rs".into(),
                start: 1,
                end: 10,
                symbol: Some("verify_token".into()),
                text: "pub fn verify_token()".into(),
                rrf_score: 0.015,
                semantic_detail: None,
                keyword_score: Some(0.5),
                sources: vec!["semantic", "keyword"],
            },
        ];
        rerank_fused_hits(&mut hits, &["verify_token".into()]);
        assert_eq!(hits[0].path, "src/auth.rs");
    }

    #[test]
    fn retrieval_benchmark_recall_at_3_and_mrr() {
        let dir =
            std::env::temp_dir().join(format!("champ-retrieval-bench-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("infra")).unwrap();

        let files: &[(&str, &str)] = &[
            (
                "src/auth.rs",
                "pub fn verifySessionToken(token: &str) -> bool { check_hmac_signature(token) }\n",
            ),
            (
                "src/billing.rs",
                "pub fn calculate_invoice_proration(days: u32, monthly_cents: u64) -> u64 { monthly_cents * days as u64 / 30 }\n",
            ),
            (
                "src/retry.rs",
                "pub fn exponential_backoff_delay_ms(attempt: u32) -> u64 { 100u64.saturating_mul(1 << attempt.min(6)) }\n",
            ),
            (
                "src/audit.rs",
                "pub fn write_audit_event(actor: &str, action: &str) { append_jsonl_record(actor, action); }\n",
            ),
            (
                "src/compaction.rs",
                "pub fn shrink_oversized_tool_outputs(target_tokens: usize) { slice_preserving_tail(target_tokens); }\n",
            ),
            (
                "src/rate_limit.rs",
                "pub struct TokenBucketLimiter { capacity: u32, refill_per_sec: u32 }\n",
            ),
            (
                "infra/main.tf",
                "resource \"aws_s3_bucket\" \"artifact_archive\" { bucket = \"champ-artifacts\" }\n",
            ),
            (
                "infra/Dockerfile",
                "FROM rust:1.85-slim AS builder\nRUN cargo build --release --locked\n",
            ),
            (
                "src/config.rs",
                "pub fn load_workspace_settings(path: &str) -> Result<(), String> { parse_yaml_config(path) }\n",
            ),
            (
                "src/noise.md",
                "General architecture notes about services, tokens, buckets, retries, and configuration.\n",
            ),
        ];
        for (rel, body) in files {
            fs::write(dir.join(rel), body).unwrap();
        }

        let cases: &[(&str, &str)] = &[
            ("verifySessionToken", "src/auth.rs"),
            ("hmac signature check", "src/auth.rs"),
            ("invoice proration calculation", "src/billing.rs"),
            ("exponential backoff delay", "src/retry.rs"),
            ("append_jsonl_record audit event", "src/audit.rs"),
            ("shrink_oversized_tool_outputs", "src/compaction.rs"),
            ("TokenBucketLimiter refill", "src/rate_limit.rs"),
            ("aws_s3_bucket artifact_archive", "infra/main.tf"),
            ("cargo build release locked", "infra/Dockerfile"),
            ("parse_yaml_config workspace settings", "src/config.rs"),
        ];

        let mut hits_at_3 = 0usize;
        let mut reciprocal_rank_sum = 0.0f32;
        for (query, expected_path) in cases {
            let hits = keyword_hits(&dir, query, 5);
            if let Some(pos) = hits.iter().position(|h| h.0 == *expected_path) {
                if pos < 3 {
                    hits_at_3 += 1;
                }
                reciprocal_rank_sum += 1.0 / ((pos + 1) as f32);
            }
        }
        let recall_at_3 = hits_at_3 as f32 / cases.len() as f32;
        let mrr = reciprocal_rank_sum / cases.len() as f32;
        let _ = fs::remove_dir_all(&dir);

        assert!(
            recall_at_3 >= 0.9,
            "expected recall@3 >= 0.9, got {recall_at_3:.2}"
        );
        assert!(mrr >= 0.8, "expected MRR >= 0.8, got {mrr:.2}");
    }

    #[test]
    fn detect_index_staleness_catches_same_size_content_edit() {
        let dir =
            std::env::temp_dir().join(format!("champ-stale-hash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let rel = "flag.rs";
        let orig = "pub const ENABLED: bool = true; \n";
        let edited = "pub const ENABLED: bool = false;\n";
        assert_eq!(orig.len(), edited.len());
        fs::write(dir.join(rel), orig).unwrap();

        let mut files = HashMap::new();
        files.insert(
            rel.to_string(),
            crate::index_cmd::IndexFileState {
                sha256: crate::index_cmd::sha256_hex(orig.as_bytes()),
                size: orig.len() as u64,
                mtime_ns: None,
                chunks: 1,
            },
        );
        let manifest = IndexManifest {
            version: crate::index_cmd::INDEX_MANIFEST_VERSION,
            embedding_model_id: "m".into(),
            embedding_identity: Some("http://localhost|m".into()),
            embedding_dimension: Some(4),
            ignore_fingerprint: "fp".into(),
            chunk_count: 1,
            files,
            created_at: "2026-01-01T00:00:00Z".into(),
        };

        assert!(detect_index_staleness(&dir, &manifest).is_none());
        fs::write(dir.join(rel), edited).unwrap();
        let note = detect_index_staleness(&dir, &manifest).expect("should detect same-size edit");
        assert!(note.contains("1 modified"), "unexpected note: {note}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn simhash64_groups_similar_vectors_closer_than_opposite() {
        let a: Vec<f32> = (0..128).map(|i| if i % 2 == 0 { 1.0 } else { -1.0 }).collect();
        let mut similar = a.clone();
        similar[0] = -1.0;
        let opposite: Vec<f32> = a.iter().map(|v| -v).collect();
        let sa = compute_simhash64(&a);
        let ss = compute_simhash64(&similar);
        let so = compute_simhash64(&opposite);
        assert!((sa ^ ss).count_ones() < (sa ^ so).count_ones());
    }

    #[test]
    fn keyword_hits_boosts_declarations_over_comments_and_tests() {
        let dir = std::env::temp_dir().join(format!("champ-kw-lang-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("tests")).unwrap();
        fs::write(dir.join("src/comment.rs"), "// calculate_tax helper\n").unwrap();
        fs::write(dir.join("tests/tax.test.rs"), "pub fn calculate_tax() {}\n").unwrap();
        fs::write(dir.join("src/real.rs"), "pub fn calculate_tax() {}\n").unwrap();

        let hits = keyword_hits(&dir, "calculate_tax", 3);
        assert_eq!(hits[0].0, "src/real.rs");
        assert!(hits[0].3 > hits[1].3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_index_staleness_skips_hashing_when_size_and_mtime_match() {
        let dir = std::env::temp_dir().join(format!("champ-stale-mtime-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let rel = "fast.rs";
        let content = "pub fn fast() {}\n";
        let path = dir.join(rel);
        fs::write(&path, content).unwrap();
        let mtime_ns = fs::metadata(&path)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();

        // Intentionally store a bogus sha256: matching size + mtime must short-circuit without hashing.
        let mut files = HashMap::new();
        files.insert(
            rel.to_string(),
            crate::index_cmd::IndexFileState {
                sha256: "0000".into(),
                size: content.len() as u64,
                mtime_ns: Some(mtime_ns),
                chunks: 1,
            },
        );
        let manifest = IndexManifest {
            version: crate::index_cmd::INDEX_MANIFEST_VERSION,
            embedding_model_id: "m".into(),
            embedding_identity: Some("http://localhost|m".into()),
            embedding_dimension: Some(4),
            ignore_fingerprint: "fp".into(),
            chunk_count: 1,
            files,
            created_at: "2026-01-01T00:00:00Z".into(),
        };
        assert!(detect_index_staleness(&dir, &manifest).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn loaded_vector_index_precomputes_simhashes_matching_direct_ranking() {
        let dir = std::env::temp_dir().join(format!("champ-simhash-cache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let idx_path = dir.join("test.idx");

        let embeddings: Vec<Vec<f32>> = vec![
            (0..64).map(|i| if i % 2 == 0 { 1.0 } else { -1.0 }).collect(),
            (0..64).map(|i| if i < 32 { 1.0 } else { -1.0 }).collect(),
            (0..64).map(|i| if i % 3 == 0 { -0.5 } else { 0.8 }).collect(),
        ];
        let chunks_meta: Vec<serde_json::Value> = (0..embeddings.len())
            .map(|i| {
                serde_json::json!({
                    "k": format!("src/f{i}.rs::1-5::sym_{i}"),
                    "filePath": format!("src/f{i}.rs"),
                    "chunkText": format!("fn sym_{i}() {{}}"),
                    "startLine": 1,
                    "endLine": 5,
                    "symbolName": format!("sym_{i}"),
                    "chunkType": "function"
                })
            })
            .collect();
        let header = serde_json::json!({
            "version": 1,
            "count": embeddings.len(),
            "dim": 64,
            "embeddingModelId": "test-model",
            "chunks": chunks_meta
        });
        let mut buf = serde_json::to_vec(&header).unwrap();
        buf.push(b'\n');
        for emb in &embeddings {
            for &v in emb {
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
        fs::write(&idx_path, buf).unwrap();

        let loaded = load_vector_index_with_meta(&idx_path).expect("load vector index");
        assert_eq!(loaded.simhashes.len(), loaded.chunks.len());
        let query: Vec<f32> = (0..64).map(|i| if i % 2 == 0 { 0.9 } else { -0.7 }).collect();
        let q_sig = compute_simhash64(&query);

        let mut cached_ranking: Vec<(u32, usize)> = loaded
            .simhashes
            .iter()
            .enumerate()
            .map(|(i, &sig)| ((q_sig ^ sig).count_ones(), i))
            .collect();
        let mut direct_ranking: Vec<(u32, usize)> = loaded
            .chunks
            .iter()
            .enumerate()
            .map(|(i, c)| ((q_sig ^ compute_simhash64(&c.embedding)).count_ones(), i))
            .collect();
        cached_ranking.sort();
        direct_ranking.sort();
        assert_eq!(cached_ranking, direct_ranking);
        assert_eq!(cached_ranking[0].1, 0);

        let _ = fs::remove_dir_all(&dir);
    }
}
