//! Automated multi-file coding benchmark evaluation harness for cloud and local
//! models (#799).
//!
//! Contains 30 self-contained multi-file tasks across Rust (10), TypeScript (10),
//! and Python (10) covering bug fixes, multi-file refactors, and feature additions,
//! along with deterministic grading, structured metric aggregation, cost estimation,
//! and JSON baseline report generation.

pub mod grader;
pub mod runner;
pub mod tasks_python;
pub mod tasks_rust;
pub mod tasks_typescript;
pub mod types;

use types::EvalTask;

/// Return the complete catalog of 30 multi-file coding benchmark tasks
/// (10 Rust, 10 TypeScript, 10 Python).
pub fn all_tasks() -> Vec<EvalTask> {
    let mut tasks = Vec::with_capacity(30);
    tasks.extend_from_slice(tasks_rust::RUST_TASKS);
    tasks.extend_from_slice(tasks_typescript::TYPESCRIPT_TASKS);
    tasks.extend_from_slice(tasks_python::PYTHON_TASKS);
    tasks
}
