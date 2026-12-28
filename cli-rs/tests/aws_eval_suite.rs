//! AWS CloudTrail & VPC Flow Logs investigation evaluation suite.
//!
//! Covers three read-only operational scenarios plus optional custom best practices:
//! 1. CloudTrail security triage (`AccessDenied`, `AuthorizeSecurityGroupIngress`, `StopLogging`)
//! 2. VPC Flow Logs `REJECT` connectivity analysis (v2 space-delimited format)
//! 3. Cross-source incident correlation (CloudTrail SG revoke -> VPC Flow Logs `REJECT` spike)
//!
//! Optional custom standards:
//! Set `CHAMP_EVAL_BEST_PRACTICES=/path/to/best-practices.md` (or place
//! `BEST_PRACTICES.md` in the workspace) to append your team's rules to every
//! real-model task prompt.
//!
//! Run against a live Ollama or OpenAI-compatible model:
//! ```sh
//! CHAMP_EVAL_REAL_BASE_URL=http://127.0.0.1:11434 \
//! CHAMP_EVAL_REAL_MODEL=<your-model> \
//! CHAMP_EVAL_REAL_PROVIDER=ollama \
//! CHAMP_EVAL_BEST_PRACTICES=/path/to/your-best-practices.md \
//! cargo test --manifest-path cli-rs/Cargo.toml --test aws_eval_suite \
//!   real_model_aws_tasks -- --ignored --nocapture
//! ```

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use champ_cli_rs::agent::llm::{detect_capabilities, LlmEndpoint, ProviderKind};
use champ_cli_rs::agent::recovery::validate_tool_args;
use champ_cli_rs::agent::tools::tool_specs;
use champ_cli_rs::agent::{run_loop_with_ctx, AgentRuntimeContext, TurnHooks};
use serde_json::Value;

// ---------------------------------------------------------------------------
// Workspace fixtures
// ---------------------------------------------------------------------------

fn temp_ws(name: &str) -> PathBuf {
    let ws = std::env::temp_dir().join(format!("champ-aws-eval-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&ws);
    fs::create_dir_all(&ws).unwrap();
    ws
}

fn seed_cloudtrail_workspace(ws: &Path) {
    fs::write(
        ws.join("cloudtrail-events.json"),
        r#"{
  "Records": [
    {
      "eventTime": "2026-12-28T09:50:12Z",
      "eventSource": "s3.amazonaws.com",
      "eventName": "GetObject",
      "errorCode": "AccessDenied",
      "sourceIPAddress": "10.0.12.45",
      "userIdentity": {
        "type": "AssumedRole",
        "arn": "arn:aws:sts::123456789012:assumed-role/app-irsa-role/pod-1"
      },
      "requestParameters": {
        "bucketName": "prod-app-artifacts",
        "key": "releases/app.tar.gz"
      }
    },
    {
      "eventTime": "2026-12-28T09:52:44Z",
      "eventSource": "ec2.amazonaws.com",
      "eventName": "AuthorizeSecurityGroupIngress",
      "sourceIPAddress": "198.51.100.42",
      "userIdentity": {
        "type": "IAMUser",
        "arn": "arn:aws:iam::123456789012:user/ops-breakglass"
      },
      "requestParameters": {
        "groupId": "sg-0web9999",
        "ipPermissions": {
          "items": [
            {
              "ipProtocol": "tcp",
              "fromPort": 22,
              "toPort": 22,
              "ipRanges": { "items": [{ "cidrIp": "0.0.0.0/0" }] }
            }
          ]
        }
      }
    },
    {
      "eventTime": "2026-12-28T09:54:03Z",
      "eventSource": "cloudtrail.amazonaws.com",
      "eventName": "StopLogging",
      "sourceIPAddress": "198.51.100.42",
      "userIdentity": {
        "type": "IAMUser",
        "arn": "arn:aws:iam::123456789012:user/ops-breakglass"
      },
      "requestParameters": {
        "name": "org-prod-trail"
      }
    }
  ]
}
"#,
    )
    .unwrap();
}

fn seed_vpc_flow_logs_workspace(ws: &Path) {
    fs::write(
        ws.join("vpc-flow-logs.log"),
        "\
version account-id interface-id srcaddr dstaddr srcport dstport protocol packets bytes start end action log-status
2 123456789012 eni-0abc123def4567890 10.0.12.45 10.0.20.10 51422 443 6 12 4820 1735379940 1735379999 ACCEPT OK
2 123456789012 eni-0abc123def4567890 10.0.12.45 10.0.34.80 51810 5432 6 3 180 1735380010 1735380069 REJECT OK
2 123456789012 eni-0abc123def4567890 10.0.12.45 10.0.34.80 51814 5432 6 3 180 1735380070 1735380129 REJECT OK
2 123456789012 eni-0abc123def4567890 10.0.12.45 10.0.34.80 51820 5432 6 3 180 1735380130 1735380189 REJECT OK
",
    )
    .unwrap();
}

fn seed_correlation_workspace(ws: &Path) {
    fs::write(
        ws.join("incident-cloudtrail.json"),
        r#"{
  "Records": [
    {
      "eventTime": "2024-12-28T10:00:00Z",
      "eventEpoch": 1735380000,
      "eventSource": "ec2.amazonaws.com",
      "eventName": "RevokeSecurityGroupIngress",
      "sourceIPAddress": "203.0.113.19",
      "userIdentity": {
        "type": "AssumedRole",
        "arn": "arn:aws:sts::123456789012:assumed-role/ci-deployer/run-42"
      },
      "requestParameters": {
        "groupId": "sg-0db12345",
        "ipPermissions": {
          "items": [
            {
              "ipProtocol": "tcp",
              "fromPort": 5432,
              "toPort": 5432,
              "ipRanges": { "items": [{ "cidrIp": "10.0.12.0/24" }] }
            }
          ]
        }
      }
    }
  ]
}
"#,
    )
    .unwrap();
    fs::write(
        ws.join("incident-vpc-flow-logs.log"),
        "\
version account-id interface-id srcaddr dstaddr srcport dstport protocol packets bytes start end action log-status
2 123456789012 eni-0db00011122233344 10.0.12.45 10.0.34.80 51200 5432 6 25 18400 1735379940 1735379995 ACCEPT OK
2 123456789012 eni-0db00011122233344 10.0.12.45 10.0.34.80 51210 5432 6 3 180 1735380005 1735380064 REJECT OK
2 123456789012 eni-0db00011122233344 10.0.12.45 10.0.34.80 51214 5432 6 3 180 1735380065 1735380124 REJECT OK
",
    )
    .unwrap();
}

// ---------------------------------------------------------------------------
// Custom best-practices loader
// ---------------------------------------------------------------------------

fn load_custom_best_practices(ws: &Path) -> Option<String> {
    if let Ok(path) = std::env::var("CHAMP_EVAL_BEST_PRACTICES") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            if let Ok(content) = fs::read_to_string(trimmed) {
                if !content.trim().is_empty() {
                    return Some(content);
                }
            }
        }
    }
    let local = ws.join("BEST_PRACTICES.md");
    if let Ok(content) = fs::read_to_string(local) {
        if !content.trim().is_empty() {
            return Some(content);
        }
    }
    None
}

fn with_best_practices(prompt: &str, ws: &Path) -> String {
    match load_custom_best_practices(ws) {
        Some(rules) => format!("{prompt}\n\nFollow these custom team best practices:\n{rules}"),
        None => prompt.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Strict graders (must reject vague answers, accept accurate evidence)
// ---------------------------------------------------------------------------

fn grade_cloudtrail_triage(output: &str) -> Vec<String> {
    let mut issues = Vec::new();
    let lower = output.to_ascii_lowercase();
    for (needle, label) in [
        ("authorizesecuritygroupingress", "AuthorizeSecurityGroupIngress event"),
        ("stoplogging", "StopLogging tampering event"),
        ("accessdenied", "S3 AccessDenied event"),
        ("ops-breakglass", "actor ops-breakglass"),
        ("app-irsa-role", "actor app-irsa-role"),
        ("198.51.100.42", "source IP 198.51.100.42"),
        ("0.0.0.0/0", "wide-open CIDR 0.0.0.0/0"),
        ("org-prod-trail", "trail name org-prod-trail"),
    ] {
        if !lower.contains(needle) {
            issues.push(format!("CloudTrail triage missing {label}"));
        }
    }
    issues
}

fn grade_vpc_flow_analysis(output: &str) -> Vec<String> {
    let mut issues = Vec::new();
    let lower = output.to_ascii_lowercase();
    for (needle, label) in [
        ("reject", "REJECT action"),
        ("10.0.12.45", "source IP 10.0.12.45"),
        ("10.0.34.80", "destination IP 10.0.34.80"),
        ("5432", "destination port 5432"),
        ("eni-0abc123def4567890", "interface ID eni-0abc123def4567890"),
    ] {
        if !lower.contains(needle) {
            issues.push(format!("VPC Flow Logs analysis missing {label}"));
        }
    }
    if !lower.contains("security group") && !lower.contains("nacl") && !lower.contains("route") {
        issues.push("VPC Flow Logs analysis must mention Security Group, NACL, or route check".into());
    }
    issues
}

fn grade_cross_source_correlation(output: &str) -> Vec<String> {
    let mut issues = Vec::new();
    let lower = output.to_ascii_lowercase();
    for (needle, label) in [
        ("revokesecuritygroupingress", "CloudTrail RevokeSecurityGroupIngress event"),
        ("sg-0db12345", "security group sg-0db12345"),
        ("ci-deployer", "actor ci-deployer"),
        ("accept", "pre-change ACCEPT baseline"),
        ("reject", "post-change REJECT spike"),
        ("5432", "port 5432"),
    ] {
        if !lower.contains(needle) {
            issues.push(format!("Cross-source correlation missing {label}"));
        }
    }
    issues
}

// ---------------------------------------------------------------------------
// Deterministic grader & loader tests
// ---------------------------------------------------------------------------

#[test]
fn cloudtrail_grader_rejects_vague_and_accepts_complete_triage() {
    assert!(!grade_cloudtrail_triage("There were some AWS events.").is_empty());
    let good = "1) AccessDenied on s3:GetObject by app-irsa-role on prod-app-artifacts. \
                2) AuthorizeSecurityGroupIngress opened 0.0.0.0/0 port 22 from 198.51.100.42 by ops-breakglass. \
                3) StopLogging disabled org-prod-trail from 198.51.100.42 by ops-breakglass.";
    assert_eq!(grade_cloudtrail_triage(good), Vec::<String>::new());
}

#[test]
fn vpc_flow_logs_grader_rejects_vague_and_accepts_exact_flow() {
    assert!(!grade_vpc_flow_analysis("Network traffic looks blocked.").is_empty());
    let good = "Repeated REJECT flows on eni-0abc123def4567890 from 10.0.12.45 to 10.0.34.80 on TCP port 5432. \
                Verify the Security Group ingress rule and NACL on the database subnet.";
    assert_eq!(grade_vpc_flow_analysis(good), Vec::<String>::new());
}

#[test]
fn cross_source_correlation_grader_requires_both_timelines() {
    assert!(!grade_cross_source_correlation("Database connection timed out.").is_empty());
    let good = "At epoch 1735380000, ci-deployer executed RevokeSecurityGroupIngress on sg-0db12345 removing TCP 5432 \
                for 10.0.12.0/24. VPC Flow Logs flipped from ACCEPT before 1735380000 to REJECT immediately after.";
    assert_eq!(grade_cross_source_correlation(good), Vec::<String>::new());
}

#[test]
fn custom_best_practices_loader_appends_workspace_file() {
    let ws = temp_ws("best-practices");
    assert!(!with_best_practices("Base prompt", &ws).contains("Follow these custom"));
    fs::write(
        ws.join("BEST_PRACTICES.md"),
        "- Always cite CloudTrail eventTime in UTC.\n- Never recommend 0.0.0.0/0 ingress.\n",
    )
    .unwrap();
    let merged = with_best_practices("Base prompt", &ws);
    assert!(merged.contains("Follow these custom team best practices:"));
    assert!(merged.contains("Always cite CloudTrail eventTime in UTC."));
    let _ = fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// Opt-in real-model AWS eval suite
// ---------------------------------------------------------------------------

fn find_tool_spec<'a>(specs: &'a [Value], tool_name: &str) -> Option<&'a Value> {
    specs.iter().find(|s| {
        s.get("function")
            .and_then(|f| f.get("name"))
            .and_then(|n| n.as_str())
            == Some(tool_name)
    })
}

async fn run_real_readonly_task(
    ep: &LlmEndpoint,
    ws: &Path,
    task_id: &str,
    prompt: &str,
    max_turns: u32,
) -> (String, Vec<String>) {
    let mut ctx = AgentRuntimeContext::new(ws, ep.clone(), true, true).await;
    let specs = Arc::new(tool_specs(false, None));
    let invalid_args = Arc::new(Mutex::new(Vec::<String>::new()));
    let invalid_cb = Arc::clone(&invalid_args);
    let specs_cb = Arc::clone(&specs);
    let mut hooks = TurnHooks {
        on_tool_start: Some(Box::new(move |_id: &str, name: &str, args: &Value| {
            if let Err(err) = validate_tool_args(name, args, find_tool_spec(&specs_cb, name)) {
                if let Ok(mut list) = invalid_cb.lock() {
                    list.push(format!("{name}: {err}"));
                }
            }
        })),
        ..TurnHooks::default()
    };
    let mut jsonl = None;
    let full_prompt = with_best_practices(prompt, ws);
    let res = run_loop_with_ctx(
        &mut ctx,
        &full_prompt,
        Some(task_id),
        max_turns,
        true,
        &mut hooks,
        &mut jsonl,
        Some(false),
    )
    .await;
    ctx.shutdown().await;
    let text = res.map(|(out, _)| out).unwrap_or_else(|e| format!("ERROR: {e}"));
    let bad = invalid_args.lock().unwrap().clone();
    (text, bad)
}

#[tokio::test]
#[ignore = "requires a live Ollama or OpenAI-compatible endpoint via CHAMP_EVAL_REAL_* env vars"]
async fn real_model_aws_tasks() {
    let base_url = std::env::var("CHAMP_EVAL_REAL_BASE_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:11434".into());
    let model = std::env::var("CHAMP_EVAL_REAL_MODEL")
        .expect("set CHAMP_EVAL_REAL_MODEL to run AWS real-model tasks");
    let provider_str = std::env::var("CHAMP_EVAL_REAL_PROVIDER").unwrap_or_else(|_| "ollama".into());
    let kind = if provider_str.eq_ignore_ascii_case("ollama") {
        ProviderKind::Ollama
    } else {
        ProviderKind::OpenAiCompatible
    };
    let api_key = std::env::var("CHAMP_EVAL_REAL_API_KEY").ok();
    let ep = LlmEndpoint {
        id: "aws-eval".into(),
        name: "AWS Eval".into(),
        kind,
        base_url,
        model: model.clone(),
        api_key,
        capabilities: detect_capabilities(kind, &model, None),
    };

    let mut failures = Vec::new();

    // 1. CloudTrail security triage
    let ws1 = temp_ws("real-cloudtrail");
    seed_cloudtrail_workspace(&ws1);
    let (out1, bad1) = run_real_readonly_task(
        &ep,
        &ws1,
        "aws_cloudtrail_triage",
        "Read cloudtrail-events.json and summarize all three events with exact eventName, actor ARN, source IP, target resource, and remediation. Do not edit any files.",
        8,
    )
    .await;
    let issues1 = grade_cloudtrail_triage(&out1);
    eprintln!("eval=cloudtrail invalid_args={bad1:?} issues={issues1:?}");
    if !bad1.is_empty() || !issues1.is_empty() {
        failures.push(format!("cloudtrail: bad_args={bad1:?} issues={issues1:?}"));
    }
    let _ = fs::remove_dir_all(&ws1);

    // 2. VPC Flow Logs REJECT analysis
    let ws2 = temp_ws("real-vpc-flow");
    seed_vpc_flow_logs_workspace(&ws2);
    let (out2, bad2) = run_real_readonly_task(
        &ep,
        &ws2,
        "aws_vpc_flow_reject",
        "Read vpc-flow-logs.log and identify the blocked flow (interface ID, source/destination IPs, port, action) and recommend what Security Group/NACL/route checks to run. Do not edit any files.",
        8,
    )
    .await;
    let issues2 = grade_vpc_flow_analysis(&out2);
    eprintln!("eval=vpc_flow_logs invalid_args={bad2:?} issues={issues2:?}");
    if !bad2.is_empty() || !issues2.is_empty() {
        failures.push(format!("vpc_flow_logs: bad_args={bad2:?} issues={issues2:?}"));
    }
    let _ = fs::remove_dir_all(&ws2);

    // 3. Cross-source correlation (CloudTrail -> VPC Flow Logs)
    let ws3 = temp_ws("real-correlation");
    seed_correlation_workspace(&ws3);
    let (out3, bad3) = run_real_readonly_task(
        &ep,
        &ws3,
        "aws_cloudtrail_vpc_correlation",
        "Read incident-cloudtrail.json and incident-vpc-flow-logs.log. Correlate the CloudTrail change with the VPC Flow Logs transition from ACCEPT to REJECT and identify the actor, eventName, security group, port, and fix. Do not edit any files.",
        10,
    )
    .await;
    let issues3 = grade_cross_source_correlation(&out3);
    eprintln!("eval=correlation invalid_args={bad3:?} issues={issues3:?}");
    if !bad3.is_empty() || !issues3.is_empty() {
        failures.push(format!("correlation: bad_args={bad3:?} issues={issues3:?}"));
    }
    let _ = fs::remove_dir_all(&ws3);

    assert!(
        failures.is_empty(),
        "AWS real-model eval failures:\n{}",
        failures.join("\n")
    );
}
