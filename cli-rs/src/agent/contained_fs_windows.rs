//! Windows workspace containment for file tools (canonical path + reparse-point checks).

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

#[derive(Debug)]
pub struct ContainedPath {
    workspace_canon: PathBuf,
    target: PathBuf,
}

impl ContainedPath {
    pub fn display_path(&self) -> &Path {
        &self.target
    }

    pub fn workspace_canon(&self) -> &Path {
        &self.workspace_canon
    }

    fn resolve(workspace: &Path, rel: &str, for_write: bool) -> Result<Self, String> {
        let rel = rel.trim();
        if rel.is_empty() {
            return Err("empty path".into());
        }
        if !crate::agent::tools::is_safe_rel(rel) {
            return Err("path escapes workspace".into());
        }
        let workspace_canon = workspace
            .canonicalize()
            .map_err(|e| format!("workspace error: {e}"))?;
        let mut walk = workspace_canon.clone();
        for comp in Path::new(rel).components() {
            let Component::Normal(name) = comp else {
                continue;
            };
            walk.push(name);
            if let Ok(meta) = fs::symlink_metadata(&walk) {
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "refusing symlink/junction in path: {}",
                        walk.display()
                    ));
                }
            }
        }
        let target = workspace_canon.join(rel);
        if for_write {
            crate::agent::tools::check_protected_write_path(&workspace_canon, &target)?;
        }
        let resolved = if target.exists() {
            target
                .canonicalize()
                .map_err(|e| format!("path resolution failed: {e}"))?
        } else {
            target.clone()
        };
        if !resolved.starts_with(&workspace_canon) {
            return Err("path escapes workspace".into());
        }
        Ok(Self {
            workspace_canon,
            target: resolved,
        })
    }

    pub fn open_read(workspace: &Path, rel: &str) -> Result<Self, String> {
        let slf = Self::resolve(workspace, rel, false)?;
        if !slf.target.is_file() {
            return Err(format!("file not found: {}", rel));
        }
        Ok(slf)
    }

    pub fn open_write(workspace: &Path, rel: &str) -> Result<Self, String> {
        Self::resolve(workspace, rel, true)
    }

    pub fn open_unlink(workspace: &Path, rel: &str) -> Result<Self, String> {
        Self::resolve(workspace, rel, true)
    }

    pub fn open_read_file(&self) -> Result<File, String> {
        OpenOptions::new()
            .read(true)
            .open(&self.target)
            .map_err(|e| e.to_string())
    }

    pub fn read_existing_to_string(&self) -> Result<String, String> {
        fs::read_to_string(&self.target).map_err(|e| e.to_string())
    }

    pub fn read_to_string(&self) -> Result<String, String> {
        self.read_existing_to_string()
    }

    pub fn read_to_string_lossy_capped(&self, max_bytes: usize) -> Result<String, String> {
        let mut f = self.open_read_file()?;
        let mut buf = vec![0u8; max_bytes.min(1024 * 1024)];
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        buf.truncate(n);
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    pub fn read_bytes_capped(&self, max_bytes: usize) -> Result<Vec<u8>, String> {
        let mut f = self.open_read_file()?;
        let mut buf = Vec::new();
        f.take(max_bytes as u64)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        Ok(buf)
    }

    pub fn ensure_parent_dirs(&self) -> Result<(), String> {
        if let Some(parent) = self.target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn write_bytes(&self, bytes: &[u8]) -> Result<(), String> {
        self.ensure_parent_dirs()?;
        fs::write(&self.target, bytes).map_err(|e| e.to_string())
    }

    pub fn unlink_file(&self) -> Result<(), String> {
        if self.target.is_file() {
            fs::remove_file(&self.target).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}