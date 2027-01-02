#[cfg(unix)]
#[path = "contained_fs_unix.rs"]
mod platform;

#[cfg(unix)]
pub use platform::ContainedPath;

#[cfg(any(windows, test))]
pub(crate) mod win_path_utils {
    /// Normalize Windows verbatim (`\\?\`, `\\?\UNC\`) and forward-slash paths to a
    /// canonical backslash form suitable for case-insensitive containment checks.
    pub fn normalize_win_final_path(raw: &str) -> String {
        let trimmed = raw.trim();
        let stripped = if let Some(rest) = trimmed
            .strip_prefix(r"\\?\UNC\")
            .or_else(|| trimmed.strip_prefix(r"\\?\unc\"))
        {
            format!(r"\\{rest}")
        } else if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
            rest.to_string()
        } else {
            trimmed.to_string()
        };
        let replaced = stripped.replace('/', r"\");
        replaced.trim_end_matches('\\').to_string()
    }

    /// Case-insensitive component-boundary prefix check for normalized Windows paths.
    pub fn is_contained_win_path(workspace_root: &str, candidate: &str) -> bool {
        let root = normalize_win_final_path(workspace_root).to_ascii_lowercase();
        let cand = normalize_win_final_path(candidate).to_ascii_lowercase();
        if root.is_empty() || cand.is_empty() {
            return false;
        }
        if cand == root {
            return true;
        }
        cand.starts_with(&root) && cand.as_bytes().get(root.len()) == Some(&b'\\')
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn normalizes_verbatim_and_unc_prefixes_case_insensitively() {
            assert_eq!(
                normalize_win_final_path(r"\\?\C:\Users\Dev\Repo\src/main.rs"),
                r"C:\Users\Dev\Repo\src\main.rs"
            );
            assert_eq!(
                normalize_win_final_path(r"\\?\UNC\server\share\repo\file.txt"),
                r"\\server\share\repo\file.txt"
            );
            assert!(is_contained_win_path(
                r"\\?\C:\Users\Dev\Repo",
                r"c:\users\dev\repo\src\lib.rs"
            ));
            // Must enforce component boundary (`Repo2` is NOT inside `Repo`).
            assert!(!is_contained_win_path(
                r"\\?\C:\Users\Dev\Repo",
                r"C:\Users\Dev\Repo2\secret.txt"
            ));
            assert!(!is_contained_win_path(
                r"C:\Users\Dev\Repo",
                r"\\?\D:\Other\file.txt"
            ));
        }
    }
}

#[cfg(windows)]
#[path = "contained_fs_windows.rs"]
mod win_platform;

#[cfg(windows)]
pub use win_platform::ContainedPath;

#[cfg(not(any(unix, windows)))]
#[derive(Debug)]
pub struct ContainedPath;

#[cfg(not(any(unix, windows)))]
impl ContainedPath {
    fn unavailable() -> String {
        "atomic no-follow workspace containment is unavailable on this platform".into()
    }

    pub fn open_read(_: &std::path::Path, _: &str) -> Result<Self, String> {
        Err(Self::unavailable())
    }

    pub fn open_write(_: &std::path::Path, _: &str) -> Result<Self, String> {
        Err(Self::unavailable())
    }

    pub fn open_unlink(_: &std::path::Path, _: &str) -> Result<Self, String> {
        Err(Self::unavailable())
    }

    pub fn display_path(&self) -> &std::path::Path {
        unreachable!("unavailable platform cannot create a contained path")
    }

    pub fn workspace_canon(&self) -> &std::path::Path {
        unreachable!("unavailable platform cannot create a contained path")
    }

    pub fn open_read_file(&self) -> Result<std::fs::File, String> {
        Err(Self::unavailable())
    }

    pub fn read_existing_to_string(&self) -> Result<String, String> {
        Err(Self::unavailable())
    }

    pub fn read_to_string(&self) -> Result<String, String> {
        Err(Self::unavailable())
    }

    pub fn read_to_string_lossy_capped(&self, _: usize) -> Result<String, String> {
        Err(Self::unavailable())
    }

    pub fn read_bytes_capped(&self, _: usize) -> Result<Vec<u8>, String> {
        Err(Self::unavailable())
    }

    pub fn ensure_parent_dirs(&self) -> Result<(), String> {
        Err(Self::unavailable())
    }

    pub fn write_bytes(&self, _: &[u8]) -> Result<(), String> {
        Err(Self::unavailable())
    }

    pub fn unlink_file(&self) -> Result<(), String> {
        Err(Self::unavailable())
    }
}
