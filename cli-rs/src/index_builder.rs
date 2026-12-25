//! Standalone native Rust vector index builder.
//!
//! Chunks workspace source files and writes binary `.idx` caches in the exact
//! v1 format consumed by `index_search.rs` (and the VS Code extension `VectorStore`),
//! eliminating the Node/TypeScript runtime dependency for `champ index --rebuild`.

use std::fs;
use std::path::Path;

use serde::Serialize;

use crate::error::{ChampError, ChampResult};
use crate::index_cmd::{index_cache_path, DEFAULT_IGNORE_PATTERNS};

const MAX_CHUNK_LINES: usize = 60;
const CHUNK_OVERLAP_LINES: usize = 10;
const MAX_FILE_BYTES: u64 = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceChunk {
    pub key: String,
    pub file_path: String,
    pub chunk_text: String,
    pub start_line: u32,
    pub end_line: u32,
    pub symbol_name: Option<String>,
    pub chunk_type: String,
}

/// Pluggable embedding backend (HTTP OpenAI-compatible or deterministic fake in tests).
pub trait EmbeddingBackend {
    fn model_id(&self) -> &str;
    fn embed_batch(&self, texts: &[String]) -> ChampResult<Vec<Vec<f32>>>;
}

/// Native HTTP embedding backend talking directly to any OpenAI/Ollama `/v1/embeddings` endpoint.
pub struct HttpEmbeddingBackend {
    pub endpoint: crate::index_search::EmbeddingEndpoint,
}

impl HttpEmbeddingBackend {
    pub fn from_config() -> ChampResult<Self> {
        let endpoint = crate::index_search::resolve_embedding_endpoint()
            .map_err(|e| ChampError::Config { message: e })?;
        Ok(Self { endpoint })
    }
}

impl EmbeddingBackend for HttpEmbeddingBackend {
    fn model_id(&self) -> &str {
        &self.endpoint.model
    }

    fn embed_batch(&self, texts: &[String]) -> ChampResult<Vec<Vec<f32>>> {
        let url = crate::index_search::embeddings_url(&self.endpoint.base_url);
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .build()
            .map_err(|e| ChampError::provider("embeddings", e.to_string(), false, None))?;

        let mut all = Vec::with_capacity(texts.len());
        for batch in texts.chunks(32) {
            let mut req = client.post(&url).json(&serde_json::json!({
                "model": self.endpoint.model,
                "input": batch,
            }));
            if let Some(key) = &self.endpoint.api_key {
                req = req.bearer_auth(key);
            }
            let resp = req
                .send()
                .map_err(|e| ChampError::provider("embeddings", e.to_string(), true, None))?;
            let status = resp.status();
            if !status.is_success() {
                let body = resp.text().unwrap_or_default();
                return Err(ChampError::provider(
                    "embeddings",
                    format!("HTTP {status}: {body}"),
                    status.as_u16() == 429 || status.is_server_error(),
                    Some(status.as_u16()),
                ));
            }
            let parsed: serde_json::Value = resp
                .json()
                .map_err(|e| ChampError::provider("embeddings", e.to_string(), false, None))?;
            let data = parsed
                .get("data")
                .and_then(|d| d.as_array())
                .ok_or_else(|| {
                    ChampError::provider("embeddings", "response missing data array", false, None)
                })?;
            for item in data {
                let vec: Vec<f32> = item
                    .get("embedding")
                    .and_then(|e| e.as_array())
                    .ok_or_else(|| {
                        ChampError::provider(
                            "embeddings",
                            "item missing embedding vector",
                            false,
                            None,
                        )
                    })?
                    .iter()
                    .filter_map(|n| n.as_f64().map(|f| f as f32))
                    .collect();
                all.push(vec);
            }
        }
        Ok(all)
    }
}

/// Split source text into overlapping line windows with basic symbol detection.
pub fn chunk_source_file(rel_path: &str, content: &str) -> Vec<SourceChunk> {
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return Vec::new();
    }

    let mut chunks = Vec::new();
    let step = MAX_CHUNK_LINES.saturating_sub(CHUNK_OVERLAP_LINES).max(1);
    let mut start = 0usize;

    while start < lines.len() {
        let end = (start + MAX_CHUNK_LINES).min(lines.len());
        let slice = &lines[start..end];
        let text = slice.join("\n");
        if !text.trim().is_empty() {
            let symbol_name = detect_leading_symbol(slice);
            chunks.push(SourceChunk {
                key: format!("{rel_path}:{}-{}", start + 1, end),
                file_path: rel_path.to_string(),
                chunk_text: text,
                start_line: (start + 1) as u32,
                end_line: end as u32,
                symbol_name,
                chunk_type: "code".into(),
            });
        }
        if end == lines.len() {
            break;
        }
        start += step;
    }

    chunks
}

fn detect_leading_symbol(lines: &[&str]) -> Option<String> {
    for line in lines.iter().take(6) {
        let trimmed = line.trim();
        for prefix in [
            "pub async fn ",
            "pub fn ",
            "async fn ",
            "fn ",
            "pub struct ",
            "struct ",
            "pub enum ",
            "enum ",
            "export function ",
            "function ",
            "class ",
            "def ",
        ] {
            if let Some(rest) = trimmed.strip_prefix(prefix) {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
    }
    None
}

#[derive(Serialize)]
struct HeaderChunk<'a> {
    #[serde(rename = "k")]
    key: &'a str,
    #[serde(rename = "filePath")]
    file_path: &'a str,
    #[serde(rename = "chunkText")]
    chunk_text: &'a str,
    #[serde(rename = "startLine")]
    start_line: u32,
    #[serde(rename = "endLine")]
    end_line: u32,
    #[serde(rename = "symbolName")]
    symbol_name: Option<&'a str>,
    #[serde(rename = "chunkType")]
    chunk_type: &'a str,
}

#[derive(Serialize)]
struct VectorHeaderOut<'a> {
    version: u32,
    dim: u32,
    count: u32,
    #[serde(rename = "embeddingModelId")]
    embedding_model_id: &'a str,
    chunks: Vec<HeaderChunk<'a>>,
}

/// Write chunks + embeddings atomically into a `.idx` v1 file readable by `index_search.rs`.
pub fn write_vector_index(
    out_path: &Path,
    model_id: &str,
    chunks: &[SourceChunk],
    embeddings: &[Vec<f32>],
) -> ChampResult<()> {
    if chunks.len() != embeddings.len() {
        return Err(ChampError::validation(
            "embeddings",
            format!(
                "chunk count ({}) does not match embedding count ({})",
                chunks.len(),
                embeddings.len()
            ),
        ));
    }
    let dim = embeddings.first().map(|v| v.len()).unwrap_or(0);
    if dim == 0 || embeddings.iter().any(|v| v.len() != dim) {
        return Err(ChampError::validation(
            "embeddings",
            "embeddings must be non-empty and uniform dimension",
        ));
    }

    let header = VectorHeaderOut {
        version: 1,
        dim: dim as u32,
        count: chunks.len() as u32,
        embedding_model_id: model_id,
        chunks: chunks
            .iter()
            .map(|c| HeaderChunk {
                key: &c.key,
                file_path: &c.file_path,
                chunk_text: &c.chunk_text,
                start_line: c.start_line,
                end_line: c.end_line,
                symbol_name: c.symbol_name.as_deref(),
                chunk_type: &c.chunk_type,
            })
            .collect(),
    };

    let mut payload = serde_json::to_vec(&header)
        .map_err(|e| ChampError::internal(format!("serialize vector header: {e}")))?;
    payload.push(b'\n');
    payload.reserve(chunks.len() * dim * 4);
    for emb in embeddings {
        for &val in emb {
            payload.extend_from_slice(&val.to_le_bytes());
        }
    }

    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| ChampError::io(format!("create index dir {}", parent.display()), e))?;
    }
    let tmp_path = out_path.with_extension(format!("idx.tmp.{}", std::process::id()));
    fs::write(&tmp_path, &payload)
        .map_err(|e| ChampError::io(format!("write temp index {}", tmp_path.display()), e))?;
    fs::rename(&tmp_path, out_path)
        .map_err(|e| ChampError::io(format!("commit index {}", out_path.display()), e))?;
    Ok(())
}

/// Scan workspace source files, embed chunks in batches, and commit `.idx` cache.
pub fn build_workspace_index(
    workspace: &Path,
    backend: &dyn EmbeddingBackend,
) -> ChampResult<usize> {
    let mut chunks = Vec::new();
    for entry in walkdir::WalkDir::new(workspace)
        .into_iter()
        .filter_entry(|e| !is_ignored_dir(e.file_name().to_string_lossy().as_ref()))
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.len() == 0 || meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(workspace) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if DEFAULT_IGNORE_PATTERNS
            .iter()
            .any(|p| rel_str.starts_with(p.trim_end_matches("/**")))
        {
            continue;
        }
        let Ok(content) = fs::read_to_string(entry.path()) else {
            continue;
        };
        chunks.extend(chunk_source_file(&rel_str, &content));
    }

    if chunks.is_empty() {
        return Ok(0);
    }

    let texts: Vec<String> = chunks.iter().map(|c| c.chunk_text.clone()).collect();
    let embeddings = backend.embed_batch(&texts)?;
    let out_path = index_cache_path(workspace);
    write_vector_index(&out_path, backend.model_id(), &chunks, &embeddings)?;
    Ok(chunks.len())
}

fn is_ignored_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | "node_modules" | "target" | "dist" | ".champ" | ".worktrees"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DeterministicFakeEmbedder;

    impl EmbeddingBackend for DeterministicFakeEmbedder {
        fn model_id(&self) -> &str {
            "fake-embed-v1"
        }

        fn embed_batch(&self, texts: &[String]) -> ChampResult<Vec<Vec<f32>>> {
            Ok(texts
                .iter()
                .map(|t| vec![t.len() as f32, 1.0, 0.5, 0.25])
                .collect())
        }
    }

    #[test]
    fn builds_idx_file_readable_by_index_search() {
        let ws = std::env::temp_dir().join(format!("champ-idx-build-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(
            ws.join("src/auth.rs"),
            "pub fn verify_token(tok: &str) -> bool {\n    !tok.is_empty()\n}\n",
        )
        .unwrap();

        let chunks = chunk_source_file(
            "src/auth.rs",
            &fs::read_to_string(ws.join("src/auth.rs")).unwrap(),
        );
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].symbol_name.as_deref(), Some("verify_token"));

        let out_idx = ws.join("test.idx");
        let emb = DeterministicFakeEmbedder
            .embed_batch(&[chunks[0].chunk_text.clone()])
            .unwrap();
        write_vector_index(&out_idx, "fake-embed-v1", &chunks, &emb).unwrap();

        // Round-trip through index_search's real binary reader!
        let loaded = crate::index_search::load_vector_index_with_meta(&out_idx).unwrap();
        assert_eq!(loaded.embedding_model_id.as_deref(), Some("fake-embed-v1"));
        assert_eq!(loaded.chunks.len(), 1);
        assert_eq!(loaded.chunks[0].file_path, "src/auth.rs");
        assert_eq!(loaded.chunks[0].embedding.len(), 4);

        let _ = fs::remove_dir_all(&ws);
    }
}
