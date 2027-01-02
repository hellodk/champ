use std::ffi::{CString, OsString};
use std::fs;
use std::os::fd::FromRawFd;
use std::path::{Component, Path, PathBuf};

/// Result of resolving a workspace-relative path against a pinned workspace directory handle.
/// Holds fd-relative state so the final operation does not reopen a pathname.
#[derive(Debug)]
pub struct ContainedPath {
    /// Canonical workspace path (for strip_prefix / policy checks).
    workspace_canon: PathBuf,
    /// Relative path components (no `.`, no `..`, no prefix/root).
    /// Pre-opened read fd for existing regular files (read operations).
    read_file: Option<OwnedFd>,
    /// Pre-opened parent directory fd for write/delete operations.
    parent_dir: Option<OwnedFd>,
    /// Leaf name for write/delete operations.
    leaf: Option<OsString>,
    /// Resolved absolute path for policy checks / display (not used for IO).
    display_path: PathBuf,
}

#[derive(Debug)]
struct OwnedFd(i32);

impl OwnedFd {
    fn raw(&self) -> i32 {
        self.0
    }
}

impl Drop for OwnedFd {
    fn drop(&mut self) {
        if self.0 >= 0 {
            unsafe {
                libc::close(self.0);
            }
            self.0 = -1;
        }
    }
}

impl ContainedPath {
    pub fn display_path(&self) -> &Path {
        &self.display_path
    }

    pub fn workspace_canon(&self) -> &Path {
        &self.workspace_canon
    }

    pub fn open_read_file(&self) -> Result<fs::File, String> {
        let fd = self
            .read_file
            .as_ref()
            .ok_or_else(|| "contained path not opened for read".to_string())?;
        Ok(unsafe { fs::File::from_raw_fd(dup_fd(fd.raw())?) })
    }

    /// Read the current leaf through the captured parent fd, rejecting symlink replacements.
    pub fn read_existing_to_string(&self) -> Result<String, String> {
        let parent = self
            .parent_dir
            .as_ref()
            .ok_or_else(|| "contained path has no parent directory handle".to_string())?;
        let leaf = self
            .leaf
            .as_ref()
            .ok_or_else(|| "contained path missing leaf".to_string())?;
        let c = cstring_os(leaf)?;
        let fd = unsafe {
            libc::openat(
                parent.raw(),
                c.as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            return Err(format!(
                "openat read failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let owned = OwnedFd(fd);
        let meta = fstat_fd(&owned)?;
        if (meta.st_mode & libc::S_IFMT) != libc::S_IFREG {
            return Err("contained path is not a regular file".into());
        }
        let mut file = unsafe { fs::File::from_raw_fd(dup_fd(owned.raw())?) };
        let mut bytes = Vec::new();
        use std::io::Read as _;
        file.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        String::from_utf8(bytes).map_err(|e| format!("file is not utf-8: {e}"))
    }

    /// Resolve for reading an existing file. Opens the final file with O_NOFOLLOW and keeps the fd.
    pub fn open_read(workspace: &Path, rel: &str) -> Result<Self, String> {
        ensure_unix()?;
        let (workspace_canon, components, display_path) = validate_rel(workspace, rel, false)?;
        let ws_fd = open_dir_fd(&workspace_canon)?;
        let file_fd = walk_open_file(&ws_fd, &workspace_canon, &components)?;
        // file_fd is the pre-opened handle; path swap after this cannot redirect reads.
        Ok(Self {
            workspace_canon,
            read_file: Some(file_fd),
            parent_dir: None,
            leaf: None,
            display_path,
        })
    }

    /// Resolve for write/edit/create. Validates path components and captures parent dir fd + leaf.
    /// The parent dir is opened with O_NOFOLLOW walk; final file is not truncated here.
    pub fn open_write(workspace: &Path, rel: &str) -> Result<Self, String> {
        ensure_unix()?;
        let (workspace_canon, components, display_path) = validate_rel(workspace, rel, true)?;
        if components.is_empty() {
            return Err("empty path".into());
        }
        let ws_fd = open_dir_fd(&workspace_canon)?;
        let (parent_fd, leaf) = walk_to_parent(&ws_fd, &workspace_canon, &components, true)?;
        // If target exists, ensure it is not a symlink (reject through fd-relative check).
        reject_symlink_leaf(&parent_fd, &leaf)?;
        // Also if it exists, ensure it resolves within workspace (defense in depth / preserve semantics).
        let target = display_path.clone();
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if meta.file_type().is_symlink() {
                return Err("refusing to write through symlink".into());
            }
            let canon = target.canonicalize().map_err(|e| e.to_string())?;
            if !canon.starts_with(&workspace_canon) {
                return Err("path escapes workspace".into());
            }
        } else {
            // Non-existing target: make sure parent path stays in workspace.
            // We already walked no-follow from workspace fd, but verify display parent is inside.
            let parent_display = target.parent().ok_or_else(|| "invalid path".to_string())?;
            // parent_display may not exist fully in pathological cases; walk_to_parent created/check as needed.
            if let Ok(canon_parent) = parent_display.canonicalize() {
                if !canon_parent.starts_with(&workspace_canon) {
                    return Err("path escapes workspace".into());
                }
            }
        }
        Ok(Self {
            workspace_canon,
            read_file: None,
            parent_dir: Some(parent_fd),
            leaf: Some(leaf),
            display_path,
        })
    }

    /// Resolve for delete. Captures parent dir fd + leaf; rejects if leaf is symlink.
    pub fn open_unlink(workspace: &Path, rel: &str) -> Result<Self, String> {
        ensure_unix()?;
        let (workspace_canon, components, display_path) = validate_rel(workspace, rel, true)?;
        if components.is_empty() {
            return Err("empty path".into());
        }
        let ws_fd = open_dir_fd(&workspace_canon)?;
        let (parent_fd, leaf) = walk_to_parent(&ws_fd, &workspace_canon, &components, false)?;
        // Reject symlink target for delete (no-follow semantics).
        let meta = fstatat_lstat(&parent_fd, &leaf)?;
        if (meta.st_mode & libc::S_IFMT) == libc::S_IFLNK {
            return Err("refusing to delete symlink".into());
        }
        if (meta.st_mode & libc::S_IFMT) == libc::S_IFDIR {
            return Err("delete_file only removes files, not directories".into());
        }
        // Preserve existing workspace escape check.
        let canon = display_path.canonicalize().map_err(|e| e.to_string())?;
        if !canon.starts_with(&workspace_canon) {
            return Err("path escapes workspace".into());
        }
        Ok(Self {
            workspace_canon,
            read_file: None,
            parent_dir: Some(parent_fd),
            leaf: Some(leaf),
            display_path,
        })
    }

    pub fn read_to_string(&self) -> Result<String, String> {
        let fd = self
            .read_file
            .as_ref()
            .ok_or_else(|| "contained path not opened for read".to_string())?;
        let mut file = unsafe { fs::File::from_raw_fd(dup_fd(fd.raw())?) };
        // We dup so OwnedFd still owns original.
        let mut buf = Vec::new();
        use std::io::Read as _;
        file.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        String::from_utf8(buf).map_err(|e| format!("file is not utf-8: {e}"))
    }

    pub fn read_to_string_lossy_capped(&self, max: usize) -> Result<String, String> {
        let fd = self
            .read_file
            .as_ref()
            .ok_or_else(|| "contained path not opened for read".to_string())?;
        let file = unsafe { fs::File::from_raw_fd(dup_fd(fd.raw())?) };
        let mut buf = Vec::with_capacity(max.min(8192));
        use std::io::Read as _;
        file.take((max + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        if buf.iter().take(512).any(|&b| b == 0) {
            return Err("binary file cannot be read as UTF-8 text".into());
        }
        if buf.len() > max {
            let mut end = max;
            while end > 0 && (buf[end] & 0b1100_0000) == 0b1000_0000 {
                end -= 1;
            }
            if end == 0 {
                end = max;
            }
            return Ok(format!(
                "(truncated {} bytes)\n{}",
                max,
                String::from_utf8_lossy(&buf[..end])
            ));
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    pub fn read_bytes_capped(&self, max: usize) -> Result<Vec<u8>, String> {
        let fd = self
            .read_file
            .as_ref()
            .ok_or_else(|| "contained path not opened for read".to_string())?;
        let file = unsafe { fs::File::from_raw_fd(dup_fd(fd.raw())?) };
        let mut buf = Vec::with_capacity(max.min(8192));
        use std::io::Read as _;
        file.take((max + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        Ok(buf)
    }

    pub fn ensure_parent_dirs(&self) -> Result<(), String> {
        // Parent was already created/opened during open_write when create_parents=true.
        // This is kept for explicit call sites; it's a no-op when parent_dir exists.
        if self.parent_dir.is_some() {
            return Ok(());
        }
        Err("contained path has no parent dir handle".into())
    }

    /// Write bytes crash-atomically and symlink-safely inside the pinned parent directory FD:
    /// creates an exclusive sibling temp file (`O_CREAT | O_EXCL | O_NOFOLLOW`), syncs it,
    /// verifies the target leaf is not a symlink, and atomically replaces it via `renameat`.
    pub fn write_bytes(&self, content: &[u8]) -> Result<(), String> {
        let parent = self
            .parent_dir
            .as_ref()
            .ok_or_else(|| "contained path not opened for write".to_string())?;
        let leaf = self
            .leaf
            .as_ref()
            .ok_or_else(|| "contained path missing leaf".to_string())?;
        let c_leaf = cstring_os(leaf)?;

        // Check existing target via fstatat(AT_SYMLINK_NOFOLLOW): refuse symlinks and preserve mode.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let stat_rc = unsafe {
            libc::fstatat(
                parent.raw(),
                c_leaf.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        let mode: libc::mode_t = if stat_rc == 0 {
            let ftype = st.st_mode & libc::S_IFMT;
            if ftype == libc::S_IFLNK {
                return Err("Refusing to write through symbolic link".into());
            }
            if ftype == libc::S_IFDIR {
                return Err("Cannot write file: target path is a directory".into());
            }
            (st.st_mode & 0o777) as libc::mode_t
        } else {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::ENOENT) {
                return Err(format!("fstatat write target failed: {err}"));
            }
            0o666
        };

        // Create unique sibling temp file inside the pinned parent directory FD.
        let mut tmp_name = None;
        let mut tmp_fd: libc::c_int = -1;
        for attempt in 0..16u32 {
            let suffix = crate::security::try_random_hex(6)?;
            let candidate = format!(".champ-tmp-{}-{attempt}-{suffix}", std::process::id());
            let c_tmp = std::ffi::CString::new(candidate.as_bytes())
                .map_err(|_| "invalid temp filename".to_string())?;
            let fd = unsafe {
                libc::openat(
                    parent.raw(),
                    c_tmp.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_CLOEXEC
                        | libc::O_NOFOLLOW,
                    // openat is variadic; mode_t is u16 on macOS, so widen explicitly.
                    libc::c_uint::from(mode),
                )
            };
            if fd >= 0 {
                tmp_fd = fd;
                tmp_name = Some(c_tmp);
                break;
            }
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::EEXIST) {
                return Err(format!("openat temp write failed: {err}"));
            }
        }
        let c_tmp = tmp_name.ok_or_else(|| "failed to create unique temp file".to_string())?;

        let write_res: Result<(), String> = (|| {
            let mut file = unsafe { fs::File::from_raw_fd(tmp_fd) };
            use std::io::Write as _;
            use std::os::unix::io::AsRawFd as _;
            file.write_all(content).map_err(|e| e.to_string())?;
            file.sync_all().ok();
            // Preserve exact existing permissions even under restrictive umask when overwriting.
            if stat_rc == 0 {
                unsafe {
                    libc::fchmod(file.as_raw_fd(), mode);
                }
            }
            Ok(())
        })();

        if let Err(e) = write_res {
            unsafe {
                libc::unlinkat(parent.raw(), c_tmp.as_ptr(), 0);
            }
            return Err(e);
        }

        // Re-verify leaf is not a symlink immediately before renameat.
        let mut st2: libc::stat = unsafe { std::mem::zeroed() };
        let stat2_rc = unsafe {
            libc::fstatat(
                parent.raw(),
                c_leaf.as_ptr(),
                &mut st2,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if stat2_rc == 0 && (st2.st_mode & libc::S_IFMT) == libc::S_IFLNK {
            unsafe {
                libc::unlinkat(parent.raw(), c_tmp.as_ptr(), 0);
            }
            return Err("Refusing to write through symbolic link".into());
        }

        let rename_rc =
            unsafe { libc::renameat(parent.raw(), c_tmp.as_ptr(), parent.raw(), c_leaf.as_ptr()) };
        if rename_rc != 0 {
            let err = std::io::Error::last_os_error();
            unsafe {
                libc::unlinkat(parent.raw(), c_tmp.as_ptr(), 0);
            }
            return Err(format!("renameat atomic write failed: {err}"));
        }
        Ok(())
    }

    /// Delete the target file using fd-relative operations. Rejects symlink leaf.
    pub fn unlink_file(&self) -> Result<(), String> {
        let parent = self
            .parent_dir
            .as_ref()
            .ok_or_else(|| "contained path not opened for delete".to_string())?;
        let leaf = self
            .leaf
            .as_ref()
            .ok_or_else(|| "contained path missing leaf".to_string())?;
        // Re-check symlink/no-follow before unlink.
        let meta = fstatat_lstat(parent, leaf)?;
        let mode = meta.st_mode & libc::S_IFMT;
        if mode == libc::S_IFLNK {
            return Err("refusing to delete symlink".into());
        }
        if mode == libc::S_IFDIR {
            return Err("delete_file only removes files, not directories".into());
        }
        let c = cstring_os(leaf)?;
        let rc = unsafe { libc::unlinkat(parent.raw(), c.as_ptr(), 0) };
        if rc != 0 {
            return Err(format!(
                "unlinkat failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }
}

fn ensure_unix() -> Result<(), String> {
    #[cfg(unix)]
    {
        Ok(())
    }
    #[cfg(not(unix))]
    {
        Err("atomic no-follow workspace containment is unavailable on this platform".into())
    }
}

fn validate_rel(
    workspace: &Path,
    rel: &str,
    _for_write: bool,
) -> Result<(PathBuf, Vec<OsString>, PathBuf), String> {
    if rel.trim().is_empty() {
        return Err("empty path".into());
    }
    let rel_p = Path::new(rel);
    if rel_p
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
    {
        return Err("path escapes workspace".into());
    }
    // Reuse is_safe_rel semantics by inlining the same rule.
    if !rel_p.is_absolute() && !is_safe_rel(rel) {
        return Err("path escapes workspace".into());
    }
    let workspace_canon = workspace
        .canonicalize()
        .map_err(|e| format!("workspace error: {e}"))?;
    let abs = if rel_p.is_absolute() {
        PathBuf::from(rel)
    } else {
        workspace_canon.join(rel_p)
    };
    // For absolute paths, make sure they are inside workspace.
    if rel_p.is_absolute() {
        // normalize lexical check via components; actual containment checked by walk/open and display_path checks
        let canon_or_abs = abs.canonicalize().unwrap_or_else(|_| abs.clone());
        if !canon_or_abs.starts_with(&workspace_canon) && !abs.starts_with(&workspace_canon) {
            // may not exist yet for write; check lexical prefix
            // fall through to component walk which will fail if escaping
        }
    }
    // Build component list relative to workspace.
    let mut components: Vec<OsString> = Vec::new();
    // Determine the path relative to workspace_canon for walking.
    if rel_p.is_absolute() {
        // for absolute, we need to ensure it's under workspace_canon.
        // compute relative components after a lexical prefix match.
        let abs_norm = normalize_abs(&abs);
        let ws_norm = normalize_abs(&workspace_canon);
        if let Ok(suffix) = abs_norm.strip_prefix(&ws_norm) {
            for c in suffix.components() {
                match c {
                    Component::Normal(s) => components.push(s.to_os_string()),
                    Component::CurDir => {}
                    Component::ParentDir | Component::Prefix(_) | Component::RootDir => {
                        return Err("path escapes workspace".into());
                    }
                }
            }
        } else {
            // maybe target exists/canonicalizes in workspace (symlink or .. resolved differently?) reject
            // try canonicalized form
            if let Ok(canon_abs) = abs.canonicalize() {
                if let Ok(suffix) = canon_abs.strip_prefix(&workspace_canon) {
                    components.clear();
                    for c in suffix.components() {
                        if let Component::Normal(s) = c {
                            components.push(s.to_os_string());
                        }
                    }
                } else {
                    return Err("path escapes workspace".into());
                }
            } else {
                return Err("path escapes workspace".into());
            }
        }
    } else {
        for c in rel_p.components() {
            match c {
                Component::Normal(s) => components.push(s.to_os_string()),
                Component::CurDir => {}
                Component::ParentDir | Component::Prefix(_) | Component::RootDir => {
                    return Err("path escapes workspace".into());
                }
            }
        }
    }
    if components.is_empty() {
        return Err("empty path".into());
    }
    let mut display_path = workspace_canon.clone();
    for c in &components {
        display_path.push(c);
    }
    // Lexical containment
    if !display_path.starts_with(&workspace_canon) {
        return Err("path escapes workspace".into());
    }
    Ok((workspace_canon, components, display_path))
}

fn normalize_abs(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Prefix(pre) => out.push(pre.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR.to_string()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

fn is_safe_rel(rel: &str) -> bool {
    let p = Path::new(rel);
    if p.is_absolute() {
        return false;
    }
    for c in p.components() {
        match c {
            Component::Normal(_) | Component::CurDir => {}
            _ => return false,
        }
    }
    true
}

fn cstring_os(s: &OsString) -> Result<CString, String> {
    use std::os::unix::ffi::OsStrExt;
    CString::new(s.as_os_str().as_bytes()).map_err(|_| "invalid path component".to_string())
}

fn open_dir_fd(path: &Path) -> Result<OwnedFd, String> {
    let c = CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| "invalid path".to_string())?;
    let fd = unsafe {
        libc::open(
            c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(format!(
            "open workspace dir failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(OwnedFd(fd))
}

fn open_dir_fd_at(parent: &OwnedFd, name: &OsString) -> Result<OwnedFd, String> {
    let c = cstring_os(name)?;
    let fd = unsafe {
        libc::openat(
            parent.raw(),
            c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(format!(
            "openat dir failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(OwnedFd(fd))
}

fn walk_open_file(
    ws_fd: &OwnedFd,
    workspace_canon: &Path,
    components: &[OsString],
) -> Result<OwnedFd, String> {
    if components.is_empty() {
        return Err("empty path".into());
    }
    let mut cur = dup_fd(ws_fd.raw())?;
    let mut cur_owned = OwnedFd(cur);
    for (i, comp) in components.iter().enumerate() {
        let is_last = i + 1 == components.len();
        let c = cstring_os(comp)?;
        if is_last {
            let fd = unsafe {
                libc::openat(
                    cur_owned.raw(),
                    c.as_ptr(),
                    libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
                )
            };
            if fd < 0 {
                return Err(format!(
                    "openat failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            let owned = OwnedFd(fd);
            // Ensure regular file/dir? read_file should be regular file; but existing code allows reading files.
            let meta = fstat_fd(&owned)?;
            let mode = meta.st_mode & libc::S_IFMT;
            if mode == libc::S_IFDIR {
                return Err("path is a directory".into());
            }
            if mode == libc::S_IFLNK {
                return Err("refusing to read through symlink".into());
            }
            // Also confirm canonical containment for defense in depth (same semantics as old resolver).
            let mut abs = workspace_canon.to_path_buf();
            for c2 in components {
                abs.push(c2);
            }
            let canon = abs.canonicalize().map_err(|e| format!("path error: {e}"))?;
            if !canon.starts_with(workspace_canon) {
                return Err("path escapes workspace".into());
            }
            return Ok(owned);
        } else {
            let next = open_dir_fd_at(&cur_owned, comp)?;
            cur_owned = next;
            let _ = cur; // silence
            cur = cur_owned.raw();
        }
    }
    Err("empty path".into())
}

fn walk_to_parent(
    ws_fd: &OwnedFd,
    workspace_canon: &Path,
    components: &[OsString],
    create_parents: bool,
) -> Result<(OwnedFd, OsString), String> {
    if components.is_empty() {
        return Err("empty path".into());
    }
    let mut cur = OwnedFd(dup_fd(ws_fd.raw())?);
    if components.len() == 1 {
        return Ok((cur, components[0].clone()));
    }
    for comp in &components[..components.len() - 1] {
        match open_dir_fd_at(&cur, comp) {
            Ok(next) => {
                cur = next;
            }
            Err(e) => {
                if create_parents {
                    // mkdirat then open
                    let c = cstring_os(comp)?;
                    let rc = unsafe { libc::mkdirat(cur.raw(), c.as_ptr(), 0o777) };
                    if rc != 0 {
                        let err = std::io::Error::last_os_error();
                        if err.kind() != std::io::ErrorKind::AlreadyExists {
                            return Err(format!("mkdirat failed: {err} ({e})"));
                        }
                    }
                    // After mkdir (or already exists), open with NOFOLLOW to ensure it's a dir and not symlink
                    let next = open_dir_fd_at(&cur, comp)?;
                    // containment defense: ensure this dir resolves inside workspace
                    // (walked from ws_fd with NOFOLLOW so it's safe)
                    cur = next;
                } else {
                    return Err(e);
                }
            }
        }
    }
    // Defense in depth: verify parent resolves inside workspace.
    let mut parent_abs = workspace_canon.to_path_buf();
    for comp in &components[..components.len() - 1] {
        parent_abs.push(comp);
    }
    if let Ok(canon_parent) = parent_abs.canonicalize() {
        if !canon_parent.starts_with(workspace_canon) {
            return Err("path escapes workspace".into());
        }
    }
    let leaf = components
        .last()
        .cloned()
        .ok_or_else(|| "empty path".to_string())?;
    Ok((cur, leaf))
}

fn reject_symlink_leaf(parent: &OwnedFd, leaf: &OsString) -> Result<(), String> {
    match fstatat_lstat(parent, leaf) {
        Ok(meta) => {
            if (meta.st_mode & libc::S_IFMT) == libc::S_IFLNK {
                return Err("refusing to write through symlink".into());
            }
            Ok(())
        }
        Err(e) => {
            // not existing is fine
            if e.contains("No such file or directory") {
                Ok(())
            } else {
                // For other errors, fail closed.
                Err(e)
            }
        }
    }
}

fn fstat_fd(fd: &OwnedFd) -> Result<libc::stat, String> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::fstat(fd.raw(), &mut st) };
    if rc != 0 {
        return Err(format!("fstat failed: {}", std::io::Error::last_os_error()));
    }
    Ok(st)
}

fn fstatat_lstat(parent: &OwnedFd, leaf: &OsString) -> Result<libc::stat, String> {
    let c = cstring_os(leaf)?;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::fstatat(parent.raw(), c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) };
    if rc != 0 {
        return Err(format!(
            "fstatat failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(st)
}

fn dup_fd(fd: i32) -> Result<i32, String> {
    let n = unsafe { libc::dup(fd) };
    if n < 0 {
        return Err(format!("dup failed: {}", std::io::Error::last_os_error()));
    }
    // set CLOEXEC
    unsafe {
        let flags = libc::fcntl(n, libc::F_GETFD);
        if flags >= 0 {
            libc::fcntl(n, libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs as unix_fs;

    fn temp_ws(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "champ-contained-{}-{}-{}",
            name,
            std::process::id(),
            crate::security::random_hex(4)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn read_write_delete_round_trip() {
        let ws = temp_ws("roundtrip");
        let p = ws.join("a.txt");
        fs::write(&p, "hello").unwrap();
        let r = ContainedPath::open_read(&ws, "a.txt").unwrap();
        assert_eq!(r.read_to_string().unwrap(), "hello");

        let w = ContainedPath::open_write(&ws, "b.txt").unwrap();
        w.write_bytes(b"world").unwrap();
        assert_eq!(fs::read_to_string(ws.join("b.txt")).unwrap(), "world");

        let d = ContainedPath::open_unlink(&ws, "b.txt").unwrap();
        d.unlink_file().unwrap();
        assert!(!ws.join("b.txt").exists());
        let _ = fs::remove_dir_all(ws);
    }

    #[test]
    fn rejects_symlink_parent() {
        let ws = temp_ws("symparent");
        let outside = temp_ws("symparent-out");
        fs::write(outside.join("sentinel.txt"), "SECRET").unwrap();
        unix_fs::symlink(&outside, ws.join("linkdir")).unwrap();
        let err = ContainedPath::open_read(&ws, "linkdir/sentinel.txt").unwrap_err();
        assert!(
            err.contains("openat")
                || err.contains("symlink")
                || err.contains("escapes")
                || err.contains("No such")
        );
        let _ = fs::remove_dir_all(ws);
        let _ = fs::remove_dir_all(outside);
    }

    #[test]
    fn pinned_handles_do_not_follow_replaced_file_or_parent_symlinks() {
        let ws = temp_ws("race-target");
        let outside = temp_ws("race-target-outside");
        fs::write(ws.join("victim.txt"), "inside-original").unwrap();
        fs::write(outside.join("sentinel.txt"), "outside-sentinel").unwrap();

        let reader = ContainedPath::open_read(&ws, "victim.txt").unwrap();
        fs::remove_file(ws.join("victim.txt")).unwrap();
        unix_fs::symlink(outside.join("sentinel.txt"), ws.join("victim.txt")).unwrap();
        assert_eq!(reader.read_to_string().unwrap(), "inside-original");

        fs::remove_file(ws.join("victim.txt")).unwrap();
        fs::write(ws.join("victim.txt"), "inside-write-target").unwrap();
        let writer = ContainedPath::open_write(&ws, "victim.txt").unwrap();
        fs::remove_file(ws.join("victim.txt")).unwrap();
        unix_fs::symlink(outside.join("sentinel.txt"), ws.join("victim.txt")).unwrap();
        assert!(writer.write_bytes(b"should-not-write").is_err());
        assert_eq!(
            fs::read_to_string(outside.join("sentinel.txt")).unwrap(),
            "outside-sentinel"
        );

        fs::remove_file(ws.join("victim.txt")).unwrap();
        fs::write(ws.join("victim.txt"), "inside-delete-target").unwrap();
        let deleter = ContainedPath::open_unlink(&ws, "victim.txt").unwrap();
        fs::remove_file(ws.join("victim.txt")).unwrap();
        unix_fs::symlink(outside.join("sentinel.txt"), ws.join("victim.txt")).unwrap();
        assert!(deleter.unlink_file().is_err());
        assert_eq!(
            fs::read_to_string(outside.join("sentinel.txt")).unwrap(),
            "outside-sentinel"
        );

        fs::remove_file(ws.join("victim.txt")).unwrap();
        fs::create_dir(ws.join("parent")).unwrap();
        fs::write(ws.join("parent/item.txt"), "inside-parent").unwrap();
        let parent_writer = ContainedPath::open_write(&ws, "parent/item.txt").unwrap();
        fs::remove_dir_all(ws.join("parent")).unwrap();
        unix_fs::symlink(&outside, ws.join("parent")).unwrap();
        let _ = parent_writer.write_bytes(b"should-not-escape");
        assert_eq!(
            fs::read_to_string(outside.join("sentinel.txt")).unwrap(),
            "outside-sentinel"
        );

        let _ = fs::remove_dir_all(ws);
        let _ = fs::remove_dir_all(outside);
    }
}
