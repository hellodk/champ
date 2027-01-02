//! Windows workspace containment for file tools using handle-based verification
//! (`FILE_FLAG_OPEN_REPARSE_POINT` + `FILE_ATTRIBUTE_REPARSE_POINT` +
//! `GetFinalPathNameByHandleW`) so reads, atomic temp-file writes, and unlinks
//! cannot escape the canonical workspace root or overwrite protected paths (#795).

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf};

use super::win_path_utils::{is_contained_win_path, normalize_win_final_path};

const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
const VOLUME_NAME_DOS: u32 = 0x0;

#[link(name = "kernel32")]
extern "system" {
    fn GetFinalPathNameByHandleW(
        h_file: *mut core::ffi::c_void,
        lpsz_file_path: *mut u16,
        cch_file_path: u32,
        dw_flags: u32,
    ) -> u32;
}

/// Resolve the kernel-verified final path of an open Windows handle via
/// `GetFinalPathNameByHandleW` and verify it is not a reparse point.
fn verify_open_handle(
    file: &File,
    workspace_canon: &Path,
    for_write: bool,
) -> Result<PathBuf, String> {
    let meta = file
        .metadata()
        .map_err(|e| format!("failed to inspect file handle metadata: {e}"))?;
    if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err("refusing symlink/reparse point handle".into());
    }
    let handle = file.as_raw_handle();
    let needed = unsafe {
        GetFinalPathNameByHandleW(handle, std::ptr::null_mut(), 0, VOLUME_NAME_DOS)
    };
    if needed == 0 {
        return Err(format!(
            "GetFinalPathNameByHandleW sizing failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let mut buf = vec![0u16; needed as usize + 1];
    let written = unsafe {
        GetFinalPathNameByHandleW(
            handle,
            buf.as_mut_ptr(),
            buf.len() as u32,
            VOLUME_NAME_DOS,
        )
    };
    if written == 0 || (written as usize) >= buf.len() {
        return Err(format!(
            "GetFinalPathNameByHandleW failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let raw = String::from_utf16_lossy(&buf[..written as usize]);
    let ws_str = workspace_canon.to_string_lossy();
    if !is_contained_win_path(&ws_str, &raw) {
        return Err(format!("handle path escapes workspace: {raw}"));
    }
    let norm_path = PathBuf::from(normalize_win_final_path(&raw));
    if for_write {
        let norm_ws = PathBuf::from(normalize_win_final_path(&ws_str));
        crate::agent::tools::check_protected_write_path(&norm_ws, &norm_path)?;
    }
    Ok(norm_path)
}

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
                if meta.file_type().is_symlink()
                    || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
                {
                    return Err(format!(
                        "refusing symlink/reparse-point in path: {}",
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
        if !is_contained_win_path(
            &workspace_canon.to_string_lossy(),
            &resolved.to_string_lossy(),
        ) {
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
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&self.target)
            .map_err(|e| e.to_string())?;
        verify_open_handle(&file, &self.workspace_canon, false)?;
        Ok(file)
    }

    pub fn read_existing_to_string(&self) -> Result<String, String> {
        let mut f = self.open_read_file()?;
        let mut out = String::new();
        f.read_to_string(&mut out).map_err(|e| e.to_string())?;
        Ok(out)
    }

    pub fn read_to_string(&self) -> Result<String, String> {
        self.read_existing_to_string()
    }

    pub fn read_to_string_lossy_capped(&self, max_bytes: usize) -> Result<String, String> {
        let mut f = self.open_read_file()?;
        let mut buf = Vec::new();
        f.take(max_bytes.min(1024 * 1024) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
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
        let parent = self
            .target
            .parent()
            .ok_or_else(|| "target has no parent directory".to_string())?;
        // Verify parent directory handle is inside workspace and not a reparse point.
        let parent_handle = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(parent)
            .map_err(|e| format!("failed to open parent dir: {e}"))?;
        verify_open_handle(&parent_handle, &self.workspace_canon, false)?;

        // Reject if existing target is a symlink/reparse point before replacing.
        if let Ok(meta) = fs::symlink_metadata(&self.target) {
            if meta.file_type().is_symlink()
                || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            {
                return Err(format!(
                    "refusing to overwrite symlink/reparse-point: {}",
                    self.target.display()
                ));
            }
        }

        // Create sibling temp file with create_new(true), verify its handle before writing,
        // flush to disk, and replace target.
        let suffix = crate::security::try_random_hex(6)?;
        let tmp = parent.join(format!(".champ-tmp-{}-{suffix}", std::process::id()));
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&tmp)
            .map_err(|e| format!("failed to create temp file: {e}"))?;
        if let Err(e) = verify_open_handle(&f, &self.workspace_canon, true) {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        if let Err(e) = f.write_all(bytes).and_then(|_| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(e.to_string());
        }
        drop(f);

        if let Err(rename_err) = fs::rename(&tmp, &self.target) {
            // On Windows, `rename` may fail when target already exists; verify target
            // is still non-reparse-point, remove, and rename.
            if self.target.exists() {
                if let Ok(meta) = fs::symlink_metadata(&self.target) {
                    if meta.file_type().is_symlink()
                        || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
                    {
                        let _ = fs::remove_file(&tmp);
                        return Err("refusing to overwrite symlink/reparse-point target".into());
                    }
                }
                if let Err(rm_err) = fs::remove_file(&self.target) {
                    let _ = fs::remove_file(&tmp);
                    return Err(format!("replace target failed ({rename_err}; {rm_err})"));
                }
                if let Err(e2) = fs::rename(&tmp, &self.target) {
                    let _ = fs::remove_file(&tmp);
                    return Err(e2.to_string());
                }
            } else {
                let _ = fs::remove_file(&tmp);
                return Err(rename_err.to_string());
            }
        }
        Ok(())
    }

    pub fn unlink_file(&self) -> Result<(), String> {
        if let Ok(meta) = fs::symlink_metadata(&self.target) {
            if meta.file_type().is_symlink()
                || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            {
                return Err("refusing to unlink symlink/reparse-point".into());
            }
            if meta.is_file() {
                let file = OpenOptions::new()
                    .read(true)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(&self.target)
                    .map_err(|e| e.to_string())?;
                verify_open_handle(&file, &self.workspace_canon, true)?;
                drop(file);
                fs::remove_file(&self.target).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
}
