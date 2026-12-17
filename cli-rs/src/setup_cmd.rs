use crate::local_profile::{ensure_local_defaults, local_profile_readme_hint};

pub fn run_setup() -> (i32, String, String) {
    match ensure_local_defaults() {
        Ok(()) => (0, local_profile_readme_hint().to_string(), String::new()),
        Err(e) => (1, String::new(), format!("champ: {e}\n")),
    }
}