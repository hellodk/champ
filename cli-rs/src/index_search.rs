//! Lexical + vector read path over persisted `.idx` caches (TS VectorStore format v1).

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::index_cmd::{index_cache_path, read_index_manifest};

#[derive(Debug, Clone)]
struct VectorChunk {
    file_path: String,
    chunk_text: String,
    start_line: u32,
    end_line: u32,
    symbol_name: Option<String>,
    chunk_type: String,
    embedding: Vec<f32>,
}

#[derive(Debug, Deserialize)]
struct VectorHeader {
    version: u32,
    count: u32,
    dim: u32,
    #[serde(default)]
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

fn load_vector_index(path: &Path) -> Result<Vec<VectorChunk>, String> {
    let raw = fs::read(path).map_err(|e| format!("read index: {e}"))?;
    let nl = raw.iter().position(|&b| b == b'\n').ok_or("invalid index: no header")?;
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
    Ok(out)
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

fn keyword_hits(workspace: &Path, query: &str, top_k: usize) -> Vec<(String, u32, String, f32)> {
    let q = query.to_lowercase();
    let terms: Vec<&str> = q.split_whitespace().filter(|t| t.len() > 2).collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(String, u32, String, f32)> = Vec::new();
    let manifest = read_index_manifest(&index_cache_path(workspace));
    let files: Vec<String> = manifest
        .map(|m| m.files.keys().cloned().collect())
        .unwrap_or_default();
    let scan_paths: Vec<PathBuf> = if files.is_empty() {
        walkdir::WalkDir::new(workspace)
            .max_depth(8)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .map(|e| e.path().to_path_buf())
            .collect()
    } else {
        files.iter().map(|rel| workspace.join(rel)).collect()
    };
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
            let matched = terms.iter().filter(|t| lower.contains(**t)).count();
            if matched == 0 {
                continue;
            }
            let score = matched as f32 / terms.len() as f32;
            hits.push((rel.clone(), (i + 1) as u32, line.to_string(), score));
            if hits.len() >= top_k * 4 {
                break;
            }
        }
        if hits.len() >= top_k * 4 {
            break;
        }
    }
    hits.sort_by(|a, b| b.3.partial_cmp(&a.3).unwrap_or(std::cmp::Ordering::Equal));
    hits.truncate(top_k);
    hits
}

pub async fn codebase_search(workspace: &Path, query: &str, top_k: usize) -> Result<String, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("query is required".into());
    }
    let top_k = top_k.clamp(1, 20);
    let index_path = index_cache_path(workspace);
    let mut semantic_used = false;
    let mut semantic_hits: Vec<(f32, String, u32, u32, String)> = Vec::new();

    if index_path.is_file() {
        if let Ok(chunks) = load_vector_index(&index_path) {
            if let Ok(query_emb) = embed_query(query).await {
                if query_emb.len() == chunks.first().map(|c| c.embedding.len()).unwrap_or(0) {
                    semantic_used = true;
                    for c in chunks {
                        let sim = cosine_similarity(&query_emb, &c.embedding);
                        semantic_hits.push((
                            sim,
                            c.file_path,
                            c.start_line,
                            c.end_line,
                            c.chunk_text,
                        ));
                    }
                    semantic_hits
                        .sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
                    semantic_hits.truncate(top_k);
                }
            }
        }
    }

    let kw = keyword_hits(workspace, query, top_k);
    let keyword_used = !kw.is_empty();

    let mut lines = vec![format!(
        "Semantic search results for: \"{query}\" (hybrid: {}{})\n",
        if semantic_used { "vector + " } else { "" },
        if keyword_used { "keyword" } else if semantic_used { "" } else { "keyword only" }
    )];

    if !semantic_used && !keyword_used {
        lines.push("No matches found. Build an index with `champ-ts index --rebuild` or try a different query.\n".into());
        return Ok(lines.join("\n"));
    }

    let mut n = 0usize;
    for (sim, path, start, end, text) in semantic_hits {
        n += 1;
        lines.push(format!(
            "### [{n}] {path}:{start}-{end} — sources: semantic; score: {sim:.2}"
        ));
        lines.push("```".into());
        let snip: String = text.chars().take(400).collect();
        lines.push(snip);
        if text.chars().count() > 400 {
            lines.push("… (truncated)".into());
        }
        lines.push("```\n".into());
    }
    for (path, line, text, score) in kw {
        n += 1;
        lines.push(format!(
            "### [{n}] {path}:{line} — sources: keyword; score: {score:.2}"
        ));
        lines.push("```".into());
        lines.push(text);
        lines.push("```\n".into());
    }
    Ok(lines.join("\n"))
}

async fn embed_query(text: &str) -> Result<Vec<f32>, String> {
    let ep = resolve_embedding_endpoint()?;
    let url = embeddings_url(&ep.base_url);
    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "model": ep.model,
        "input": text,
    });
    let mut req = client.post(&url).json(&body);
    if let Some(key) = ep.api_key.as_ref() {
        req = req.bearer_auth(key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("embedding request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("embedding HTTP {}", resp.status()));
    }
    let val: Value = resp.json().await.map_err(|e| e.to_string())?;
    let emb = val
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .and_then(|o| o.get("embedding"))
        .and_then(|e| e.as_array())
        .ok_or_else(|| "embedding response missing data".to_string())?;
    Ok(emb
        .iter()
        .filter_map(|v| v.as_f64().map(|f| f as f32))
        .collect())
}

fn embeddings_url(base: &str) -> String {
    let b = base.trim_end_matches('/');
    if b.ends_with("/v1") {
        format!("{b}/embeddings")
    } else {
        format!("{b}/v1/embeddings")
    }
}

struct EmbeddingEndpoint {
    base_url: String,
    model: String,
    api_key: Option<String>,
}

fn resolve_embedding_endpoint() -> Result<EmbeddingEndpoint, String> {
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
        .ok_or_else(|| "no embedding model configured".to_string())?;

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
    fn keyword_hits_finds_terms() {
        let dir = std::env::temp_dir().join(format!("champ-kw-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("alpha.rs"), "fn authenticate_user() {}\n").unwrap();
        let hits = keyword_hits(&dir, "authenticate", 5);
        assert!(!hits.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}