//! Provider failure-path tests (executed in isolated HOME sub-processes).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::thread;

use serde_json::json;

fn spawn_http_once(status_line: &str, body: &str) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let status = status_line.to_string();
    let payload = body.to_string();
    let handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut req = [0u8; 4096];
            let _ = stream.read(&mut req);
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    (format!("http://{addr}"), handle)
}

fn make_temp_home(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "champ_provider_fail_{name}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(dir.join(".champ")).unwrap();
    dir
}

fn write_providers_json(home: &std::path::Path, ep_id: &str, base_url: &str) {
    let reg = json!({
        "version": 1,
        "endpoints": [
            {
                "id": ep_id,
                "name": "Test Endpoint",
                "provider": "openai-compatible",
                "baseUrl": base_url,
                "enabled": true,
                "models": []
            }
        ],
        "assignments": {},
        "pool": { "members": [], "allowCloud": true, "preference": "quality", "pinned": null }
    });
    std::fs::write(
        home.join(".champ/providers.json"),
        serde_json::to_string_pretty(&reg).unwrap(),
    )
    .unwrap();
}

fn unused_port_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind port");
    let addr = listener.local_addr().expect("addr");
    drop(listener);
    format!("http://{addr}")
}

fn run_champ(home: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_champ"))
        .args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("CHAMP_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .output()
        .expect("run champ binary")
}

#[test]
fn provider_test_reports_http_failure_codes() {
    let cases = [
        ("401 Unauthorized", r#"{"error":"invalid api key"}"#),
        ("403 Forbidden", r#"{"error":"forbidden"}"#),
        ("429 Too Many Requests", r#"{"error":"rate limited"}"#),
        (
            "500 Internal Server Error",
            r#"{"error":"server exploded"}"#,
        ),
        ("200 OK", r#"{not-valid-json"#),
    ];

    for (idx, (status, body)) in cases.iter().enumerate() {
        let (url, handle) = spawn_http_once(status, body);
        let home = make_temp_home(&format!("http_{idx}"));
        let ep_id = format!("fail-{idx}");
        write_providers_json(&home, &ep_id, &url);

        let out = run_champ(&home, &["provider", "test", &ep_id]);
        let _ = handle.join();
        let _ = std::fs::remove_dir_all(&home);

        assert!(
            !out.status.success(),
            "expected non-zero exit for {status}, stdout={}, stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn provider_test_handles_unreachable_endpoint() {
    let url = unused_port_url();
    let home = make_temp_home("unreachable");
    write_providers_json(&home, "dead-ep", &url);

    let out = run_champ(&home, &["provider", "test", "dead-ep"]);
    let _ = std::fs::remove_dir_all(&home);

    assert!(
        !out.status.success(),
        "expected non-zero exit for unreachable endpoint, stdout={}, stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
