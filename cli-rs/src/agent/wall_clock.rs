//! Wall-clock limits for agent turns and background shell jobs.

use std::time::Duration;

pub const DEFAULT_MAX_ACTIVE_JOBS: usize = 4;
const DEFAULT_TURN_WALL_CLOCK_BUDGET_SECS: u64 = 7_200;
const DEFAULT_LOOP_GUARD_HARD_STOP: u32 = 3;
const DEFAULT_JOB_STUCK_WARN_SECS: u64 = 600;

pub fn max_active_jobs() -> usize {
    std::env::var("CHAMP_MAX_ACTIVE_JOBS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_MAX_ACTIVE_JOBS)
}

pub fn job_wall_clock_timeout() -> Option<Duration> {
    std::env::var("CHAMP_JOB_WALL_CLOCK_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .map(Duration::from_secs)
}

pub fn turn_wall_clock_budget() -> Duration {
    let secs = std::env::var("CHAMP_TURN_WALL_CLOCK_BUDGET_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_TURN_WALL_CLOCK_BUDGET_SECS);
    Duration::from_secs(secs)
}

pub fn job_stuck_warn_after() -> Duration {
    std::env::var("CHAMP_JOB_STUCK_WARN_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or_else(|| Duration::from_secs(DEFAULT_JOB_STUCK_WARN_SECS))
}

pub fn loop_guard_hard_stop_after() -> u32 {
    std::env::var("CHAMP_LOOP_GUARD_HARD_STOP")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_LOOP_GUARD_HARD_STOP)
}

pub fn synthesize_budget_exhausted_answer(detail: &str) -> String {
    format!(
        "Turn stopped before the model could finish.\n\n{detail}\n\nStatus: budget exhausted"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn max_active_jobs_defaults_and_env() {
        std::env::remove_var("CHAMP_MAX_ACTIVE_JOBS");
        assert_eq!(max_active_jobs(), DEFAULT_MAX_ACTIVE_JOBS);
        std::env::set_var("CHAMP_MAX_ACTIVE_JOBS", "2");
        assert_eq!(max_active_jobs(), 2);
        std::env::remove_var("CHAMP_MAX_ACTIVE_JOBS");
    }
}
