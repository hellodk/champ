//! Lexical + vector read path over persisted `.idx` caches (TS VectorStore format v1).

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::index_cmd::{index_cache_path, read_index_manifest};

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
    for (i, c) in meta.chunks.into_iter().enumerate() {
        let offset = emb_start + i * dim * 4;
        let bytes = &raw[offset..offset + dim * 4];
        let mut embedding = Vec::with_capacity(dim);
        for j in 0..dim {
            let start = j * 4;
            embedding.push(f32::from_le_bytes([
                bytes[start],
                bytes[start + 1],
                bytes[start + 2],
                bytes[start + 3],
            ]));
        }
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
    })
}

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

fn keyword_hits(workspace: &Path, query: &str, top_k: usize) -> Vec<(String, u32, String, f32)> {
    let q = query.to_lowercase();
    let mut terms: Vec<(&str, f32)> = Vec::new();
    for raw in q.split_whitespace() {
        if raw.len() <= 2 || is_keyword_stop_word(raw) {
            continue;
        }
        if !terms.iter().any(|(t, _)| *t == raw) {
            terms.push((raw, keyword_term_weight(raw)));
        }
    }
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
        for (i, line) in text.lines().enumerate() {
            let lower = line.to_lowercase();
            let matched_weight: f32 = terms
                .iter()
                .filter(|(t, _)| lower.contains(*t))
                .map(|(_, w)| *w)
                .sum();
            if matched_weight == 0.0 {
                continue;
            }
            let score = matched_weight / total_weight;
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
    let mut header = format!("Keyword fallback search for: \"{query}\" (no vector index used)\n");
    if let Some(best) = best_keyword_score {
        if best < LOW_CONFIDENCE_KEYWORD_THRESHOLD {
            header.push_str(&format!(
                "Note: Low-confidence lexical matches only (best score {best:.2}); verify relevance before relying on these files.\n"
            ));
        }
    }
    header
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
    let query = query.trim();
    if query.is_empty() {
        return Err("query is required".into());
    }
    let top_k = top_k.clamp(1, 20);
    let q_terms: Vec<String> = query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|t| t.len() >= 2)
        .map(str::to_string)
        .collect();
    let index_path = index_cache_path(workspace);
    let mut semantic_used = false;
    struct RankedSem {
        total: f32,
        sim: f32,
        sym_boost: f32,
        path_boost: f32,
        path: String,
        start: u32,
        end: u32,
        symbol: Option<String>,
        text: String,
    }
    let mut semantic_hits: Vec<RankedSem> = Vec::new();

    if index_path.is_file() {
        if let Ok(loaded) = load_vector_index_with_meta(&index_path) {
            if let Ok(ep) = resolve_embedding_endpoint() {
                let model_ok = loaded
                    .embedding_model_id
                    .as_deref()
                    .is_none_or(|m| m == ep.model);
                if model_ok {
                    if let Ok(query_emb) = embed_query(query).await {
                        let expected_dim = loaded
                            .chunks
                            .first()
                            .map(|c| c.embedding.len())
                            .unwrap_or(0);
                        if expected_dim > 0 && query_emb.len() == expected_dim {
                            semantic_used = true;
                            for c in loaded.chunks {
                                let sim = cosine_similarity(&query_emb, &c.embedding);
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
                                semantic_hits.push(RankedSem {
                                    total: sim + sym_boost + path_boost,
                                    sim,
                                    sym_boost,
                                    path_boost,
                                    path: c.file_path,
                                    start: c.start_line,
                                    end: c.end_line,
                                    symbol: c.symbol_name,
                                    text: c.chunk_text,
                                });
                            }
                            semantic_hits.sort_by(|a, b| {
                                b.total
                                    .partial_cmp(&a.total)
                                    .unwrap_or(std::cmp::Ordering::Equal)
                            });
                            semantic_hits.truncate(top_k);
                        }
                    }
                }
            }
        }
    }

    let kw = keyword_hits(workspace, query, top_k);
    let keyword_used = !kw.is_empty();
    let best_kw = kw.first().map(|h| h.3);

    let mut lines = vec![format_search_header(
        query,
        semantic_used,
        keyword_used,
        best_kw,
    )];

    if !semantic_used && !keyword_used {
        lines.push(
            "No matches found. Build an index with `champ index --rebuild` or try a different query.\n"
                .into(),
        );
        return Ok(lines.join("\n"));
    }

    let mut n = 0usize;
    for h in semantic_hits {
        n += 1;
        let sym_note = h
            .symbol
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| format!(" ({s})"))
            .unwrap_or_default();
        if explain {
            lines.push(format!(
                "### [{n}] {}:{}-{}{} — sources: semantic; score: {:.2} (sim={:.2} sym={:+.2} path={:+.2})",
                h.path, h.start, h.end, sym_note, h.total, h.sim, h.sym_boost, h.path_boost
            ));
        } else {
            lines.push(format!(
                "### [{n}] {}:{}-{}{} — sources: semantic; score: {:.2}",
                h.path, h.start, h.end, sym_note, h.total
            ));
        }
        lines.push("```".into());
        let snip: String = h.text.chars().take(400).collect();
        lines.push(snip);
        if h.text.chars().count() > 400 {
            lines.push("… (truncated)".into());
        }
        lines.push("```\n".into());
    }
    for (path, line, text, score) in kw {
        n += 1;
        if explain {
            lines.push(format!(
                "### [{n}] {path}:{line} — sources: keyword; score: {score:.2} (term_overlap={score:.2})"
            ));
        } else {
            lines.push(format!(
                "### [{n}] {path}:{line} — sources: keyword; score: {score:.2}"
            ));
        }
        lines.push("```".into());
        lines.push(text);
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
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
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
}
