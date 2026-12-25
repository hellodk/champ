//! Loads `test/fixtures/rpc/rpc-contract-v1.json` and asserts Rust RPC constants stay aligned (MR-1).

use std::path::PathBuf;

use champ_cli_rs::rpc::{
    RPC_EXTENSION_METHODS, RPC_EXTENSION_NOTIFICATIONS, RPC_PROTOCOL_VERSION, RPC_SDK_METHODS,
    RPC_SDK_NOTIFICATIONS, RPC_SERVER_ERROR_CODES,
};
use serde::Deserialize;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../test/fixtures/rpc/rpc-contract-v1.json")
}

#[derive(Debug, Deserialize)]
struct RpcContractFixture {
    protocol_version: u32,
    sdk_methods: Vec<String>,
    extension_methods: Vec<String>,
    sdk_notifications: Vec<String>,
    extension_notifications: Vec<String>,
    server_error_codes: Vec<String>,
}

#[test]
fn rpc_contract_fixture_matches_rust_constants() {
    let raw = std::fs::read_to_string(fixture_path()).expect("rpc-contract-v1.json");
    let fixture: RpcContractFixture = serde_json::from_str(&raw).expect("parse fixture");

    assert_eq!(fixture.protocol_version, RPC_PROTOCOL_VERSION);
    assert_strings_eq(&fixture.sdk_methods, RPC_SDK_METHODS);
    assert_strings_eq(&fixture.extension_methods, RPC_EXTENSION_METHODS);
    assert_strings_eq(&fixture.sdk_notifications, RPC_SDK_NOTIFICATIONS);
    assert_strings_eq(
        &fixture.extension_notifications,
        RPC_EXTENSION_NOTIFICATIONS,
    );
    assert_strings_eq(&fixture.server_error_codes, RPC_SERVER_ERROR_CODES);
}

fn assert_strings_eq(actual: &[String], expected: &[&str]) {
    let a: Vec<&str> = actual.iter().map(String::as_str).collect();
    assert_eq!(
        a, expected,
        "fixture drift — update rpc.rs and rpc-contract-v1.json together"
    );
}
