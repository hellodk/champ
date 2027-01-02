//! Workspace isolation, golden-patch application, and deterministic grading
//! (structural checks + real compiler/interpreter execution where available).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use super::types::{EvalTask, GradeResult, RuntimeGrader, StructuralCheck, WorkspaceFile};

static WORKSPACE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII handle for an isolated temporary evaluation workspace.
pub struct IsolatedWorkspace {
    root: PathBuf,
}

impl IsolatedWorkspace {
    pub fn create(prefix: &str) -> Result<Self, String> {
        let seq = WORKSPACE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "champ-coding-eval-{prefix}-{}-{seq}",
            std::process::id()
        ));
        if root.exists() {
            let _ = fs::remove_dir_all(&root);
        }
        fs::create_dir_all(&root)
            .map_err(|e| format!("create temp workspace {}: {e}", root.display()))?;
        Ok(Self { root })
    }

    pub fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for IsolatedWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Seed a workspace with all initial task files.
pub fn seed_workspace(ws: &Path, files: &[WorkspaceFile]) -> Result<(), String> {
    for f in files {
        let full = ws.join(f.path);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create parent dir {}: {e}", parent.display()))?;
        }
        fs::write(&full, f.content)
            .map_err(|e| format!("write fixture file {}: {e}", full.display()))?;
    }
    Ok(())
}

/// Apply a task's golden patch files onto a seeded workspace.
pub fn apply_golden_patch(ws: &Path, task: &EvalTask) -> Result<(), String> {
    seed_workspace(ws, task.golden_patch)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeTsSupport {
    Native,
    ExperimentalStripTypes,
    Unsupported,
}

fn detect_node_ts_support() -> NodeTsSupport {
    static SUPPORT: OnceLock<NodeTsSupport> = OnceLock::new();
    *SUPPORT.get_or_init(|| {
        let Ok(out) = Command::new("node").arg("--version").output() else {
            return NodeTsSupport::Unsupported;
        };
        if !out.status.success() {
            return NodeTsSupport::Unsupported;
        }
        let ver = String::from_utf8_lossy(&out.stdout);
        let trimmed = ver.trim().trim_start_matches('v');
        let mut parts = trimmed.split('.');
        let major: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let minor: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        if major > 22 || (major == 22 && minor >= 18) {
            NodeTsSupport::Native
        } else if major == 22 && minor >= 6 {
            NodeTsSupport::ExperimentalStripTypes
        } else {
            NodeTsSupport::Unsupported
        }
    })
}

fn detect_python_binary() -> Option<&'static str> {
    static PY_BIN: OnceLock<Option<&'static str>> = OnceLock::new();
    *PY_BIN.get_or_init(|| {
        for candidate in ["python3", "python"] {
            if let Ok(out) = Command::new(candidate).arg("--version").output() {
                if out.status.success() {
                    let text = format!(
                        "{}{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                    if text.contains("Python 3.") {
                        return Some(candidate);
                    }
                }
            }
        }
        None
    })
}

fn detect_rustc_available() -> bool {
    static HAS_RUSTC: OnceLock<bool> = OnceLock::new();
    *HAS_RUSTC.get_or_init(|| {
        Command::new("rustc")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

/// Run structural assertions against the workspace.
pub fn run_structural_checks(ws: &Path, checks: &[StructuralCheck]) -> Vec<String> {
    let mut failures = Vec::new();
    for check in checks {
        match check {
            StructuralCheck::Exists(rel) => {
                if !ws.join(rel).is_file() {
                    failures.push(format!("missing required file: {rel}"));
                }
            }
            StructuralCheck::Contains { path, needle } => {
                match fs::read_to_string(ws.join(path)) {
                    Ok(content) => {
                        if !content.contains(needle) {
                            failures.push(format!(
                                "structural check failed: {path} missing expected pattern `{needle}`"
                            ));
                        }
                    }
                    Err(err) => {
                        failures.push(format!("cannot read {path}: {err}"));
                    }
                }
            }
            StructuralCheck::NotContains { path, needle } => {
                if let Ok(content) = fs::read_to_string(ws.join(path)) {
                    if content.contains(needle) {
                        failures.push(format!(
                            "structural check failed: {path} still contains forbidden pattern `{needle}`"
                        ));
                    }
                }
            }
        }
    }
    failures
}

fn run_rust_lib_grader(
    ws: &Path,
    entry_file: &str,
    crate_name: &str,
    test_harness: &str,
) -> (bool, String, Vec<String>) {
    if !detect_rustc_available() {
        return (false, "structural-fallback".into(), Vec::new());
    }
    let build_dir = ws.join(".eval_build");
    if let Err(e) = fs::create_dir_all(&build_dir) {
        return (
            true,
            "rustc".into(),
            vec![format!("failed to create rust build dir: {e}")],
        );
    }

    let rlib_path = build_dir.join(format!("lib{crate_name}.rlib"));
    let lib_out = Command::new("rustc")
        .arg("--edition")
        .arg("2021")
        .arg("--crate-type")
        .arg("lib")
        .arg("--crate-name")
        .arg(crate_name)
        .arg("-A")
        .arg("warnings")
        .arg(ws.join(entry_file))
        .arg("-o")
        .arg(&rlib_path)
        .output();

    match lib_out {
        Err(e) => {
            return (
                true,
                "rustc".into(),
                vec![format!("failed to invoke rustc: {e}")],
            );
        }
        Ok(out) if !out.status.success() => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return (
                true,
                "rustc".into(),
                vec![format!("rust library compile failed:\n{}", truncate_diag(&stderr))],
            );
        }
        Ok(_) => {}
    }

    let harness_src = build_dir.join("_eval_verify.rs");
    let harness_bin = build_dir.join(if cfg!(windows) {
        "_eval_verify.exe"
    } else {
        "_eval_verify"
    });
    if let Err(e) = fs::write(&harness_src, test_harness) {
        return (
            true,
            "rustc".into(),
            vec![format!("write rust test harness failed: {e}")],
        );
    }

    let extern_arg = format!("{crate_name}={}", rlib_path.display());
    let test_compile = Command::new("rustc")
        .arg("--edition")
        .arg("2021")
        .arg("--test")
        .arg("-A")
        .arg("warnings")
        .arg(&harness_src)
        .arg("--extern")
        .arg(&extern_arg)
        .arg("-o")
        .arg(&harness_bin)
        .output();

    match test_compile {
        Err(e) => {
            return (
                true,
                "rustc".into(),
                vec![format!("failed to compile rust grader harness: {e}")],
            );
        }
        Ok(out) if !out.status.success() => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return (
                true,
                "rustc".into(),
                vec![format!("rust harness compile failed:\n{}", truncate_diag(&stderr))],
            );
        }
        Ok(_) => {}
    }

    let run = Command::new(&harness_bin).current_dir(ws).output();
    let _ = fs::remove_dir_all(&build_dir);
    match run {
        Err(e) => (
            true,
            "rustc".into(),
            vec![format!("failed to run rust grader binary: {e}")],
        ),
        Ok(out) if !out.status.success() => {
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            (
                true,
                "rustc".into(),
                vec![format!("rust tests failed:\n{}", truncate_diag(&combined))],
            )
        }
        Ok(_) => (true, "rustc".into(), Vec::new()),
    }
}

fn run_ts_node_grader(
    ws: &Path,
    test_file: &str,
    test_script: &str,
) -> (bool, String, Vec<String>) {
    let support = detect_node_ts_support();
    if support == NodeTsSupport::Unsupported {
        return (false, "structural-fallback".into(), Vec::new());
    }
    let test_path = ws.join(test_file);
    if let Some(parent) = test_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Err(e) = fs::write(&test_path, test_script) {
        return (
            true,
            "node-ts".into(),
            vec![format!("write ts test file failed: {e}")],
        );
    }

    let mut cmd = Command::new("node");
    if support == NodeTsSupport::ExperimentalStripTypes {
        cmd.arg("--experimental-strip-types");
    }
    let output = cmd.arg(&test_path).current_dir(ws).output();
    let _ = fs::remove_file(&test_path);

    match output {
        Err(e) => (
            true,
            "node-ts".into(),
            vec![format!("failed to invoke node: {e}")],
        ),
        Ok(out) if !out.status.success() => {
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            (
                true,
                "node-ts".into(),
                vec![format!(
                    "typescript runtime tests failed:\n{}",
                    truncate_diag(&combined)
                )],
            )
        }
        Ok(_) => (true, "node-ts".into(), Vec::new()),
    }
}

fn run_python_grader(
    ws: &Path,
    test_file: &str,
    test_script: &str,
) -> (bool, String, Vec<String>) {
    let Some(py_bin) = detect_python_binary() else {
        return (false, "structural-fallback".into(), Vec::new());
    };
    let test_path = ws.join(test_file);
    if let Some(parent) = test_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Err(e) = fs::write(&test_path, test_script) {
        return (
            true,
            "python3".into(),
            vec![format!("write python test file failed: {e}")],
        );
    }

    let output = Command::new(py_bin)
        .arg("-B")
        .arg(&test_path)
        .current_dir(ws)
        .env("PYTHONPATH", ws)
        .output();
    let _ = fs::remove_file(&test_path);

    match output {
        Err(e) => (
            true,
            "python3".into(),
            vec![format!("failed to invoke {py_bin}: {e}")],
        ),
        Ok(out) if !out.status.success() => {
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            (
                true,
                "python3".into(),
                vec![format!(
                    "python runtime tests failed:\n{}",
                    truncate_diag(&combined)
                )],
            )
        }
        Ok(_) => (true, "python3".into(), Vec::new()),
    }
}

fn truncate_diag(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() <= 1_200 {
        trimmed.to_string()
    } else {
        let mut cut = 1_200;
        while cut > 0 && !trimmed.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}...(truncated)", &trimmed[..cut])
    }
}

/// Grade a workspace against an [`EvalTask`].
///
/// Runs real compiler/runtime verification whenever the toolchain is available,
/// and falls back to structural checks only when the runtime is absent (while
/// still requiring essential structural invariants such as required files).
pub fn grade_workspace(ws: &Path, task: &EvalTask) -> GradeResult {
    let (runtime_executed, runtime_backend, mut failures) = match task.runtime_grader {
        RuntimeGrader::RustLib {
            entry_file,
            crate_name,
            test_harness,
        } => run_rust_lib_grader(ws, entry_file, crate_name, test_harness),
        RuntimeGrader::TypeScriptNode {
            test_file,
            test_script,
        } => run_ts_node_grader(ws, test_file, test_script),
        RuntimeGrader::PythonUnittest {
            test_file,
            test_script,
        } => run_python_grader(ws, test_file, test_script),
    };

    if runtime_executed {
        // Always enforce FileExists checks even when runtime passes, so multi-file
        // refactors cannot silently delete required modules.
        for check in task.structural_checks {
            if let StructuralCheck::Exists(rel) = check {
                if !ws.join(rel).is_file() {
                    failures.push(format!("missing required file: {rel}"));
                }
            }
        }
    } else {
        failures.extend(run_structural_checks(ws, task.structural_checks));
    }

    GradeResult {
        passed: failures.is_empty(),
        runtime_executed,
        runtime_backend,
        failures,
    }
}
