#[cfg(unix)]
#[path = "contained_fs_unix.rs"]
mod platform;

#[cfg(unix)]
pub use platform::ContainedPath;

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
