//! `champ routing explain` — surface last routing decision.

use crate::routing_state;

pub fn run_routing_explain() -> (i32, String, String) {
    (0, routing_state::explain_text(), String::new())
}
