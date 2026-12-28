//! Practical DevOps / SRE / Platform Engineering agent evaluation suite.
//!
//! Covers four real-world use cases:
//! 1. Fixing container base images and generating a Copacetic (`copa patch`) workflow
//! 2. Fixing Jenkins Groovy bugs and writing a shared library (`vars/deployApp.groovy`)
//! 3. Troubleshooting a failing Jenkins build from `Jenkinsfile` + `build-console.log`
//! 4. Writing and standardizing Terraform modules (version pins, variables, tags, no secrets)
//!
//! Deterministic tests verify the fixtures, graders (failing on broken inputs and
//! passing on compliant solutions), tool-schema validation, and policy enforcement.
//! The opt-in `#[ignore]` test `real_model_devops_tasks` runs all four tasks against
//! a live Ollama or OpenAI-compatible model:
//! ```sh
//! CHAMP_EVAL_REAL_BASE_URL=http://127.0.0.1:11434 \
//! CHAMP_EVAL_REAL_MODEL=<your-model> \
//! CHAMP_EVAL_REAL_PROVIDER=ollama \
//! cargo test --manifest-path cli-rs/Cargo.toml --test devops_eval_suite \
//!   real_model_devops_tasks -- --ignored --nocapture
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
    let ws = std::env::temp_dir().join(format!("champ-devops-eval-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&ws);
    fs::create_dir_all(&ws).unwrap();
    ws
}

fn seed_copacetic_workspace(ws: &Path) {
    fs::write(
        ws.join("Dockerfile"),
        "FROM node:latest\nWORKDIR /app\nCOPY . .\nRUN npm install\nCMD [\"node\", \"server.js\"]\n",
    )
    .unwrap();
    fs::write(
        ws.join("trivy-report.json"),
        r#"{
  "SchemaVersion": 2,
  "ArtifactName": "registry.example.com/apps/web:1.4.0",
  "Results": [
    {
      "Target": "registry.example.com/apps/web:1.4.0 (debian 12.5)",
      "Class": "os-pkgs",
      "Vulnerabilities": [
        {
          "VulnerabilityID": "CVE-2025-1234",
          "PkgName": "openssl",
          "InstalledVersion": "3.0.11-1",
          "FixedVersion": "3.0.15-1",
          "Severity": "CRITICAL"
        }
      ]
    }
  ]
}
"#,
    )
    .unwrap();
    // Sample payload matching Quay's security API:
    // GET /api/v1/repository/<namespace>/<repo>/manifest/<digest>/security?vulnerabilities=true
    fs::write(
        ws.join("quay-security-report.json"),
        r#"{
  "status": "scanned",
  "data": {
    "Layer": {
      "Name": "sha256:examplelayerdigest",
      "Features": [
        {
          "Name": "libcurl4",
          "Version": "7.88.1-10+deb12u5",
          "Vulnerabilities": [
            {
              "Name": "CVE-2025-5678",
              "Severity": "High",
              "FixedBy": "7.88.1-10+deb12u8",
              "Description": "Example curl vulnerability reported via Quay security API"
            }
          ]
        }
      ]
    }
  }
}
"#,
    )
    .unwrap();
}

fn seed_jenkins_shared_lib_workspace(ws: &Path) {
    fs::create_dir_all(ws.join("vars")).unwrap();
    fs::write(
        ws.join("vars/deployApp.groovy"),
        r#"import groovy.json.JsonSlurper

def call(Map config) {
    def parser = new JsonSlurper()
    def meta = parser.parseText(config.metadataJson)
    sh "echo Deploying ${meta.app} to ${config.env}"
    return meta
}
"#,
    )
    .unwrap();
}

fn seed_jenkins_troubleshoot_workspace(ws: &Path) {
    fs::write(
        ws.join("Jenkinsfile"),
        r#"pipeline {
    agent any
    stages {
        stage('Push Image') {
            steps {
                withCredentials([usernamePassword(credentialsId: 'prod-registry', usernameVariable: 'REG_USER', passwordVariable: 'REG_PASS')]) {
                    sh 'docker push registry.example.com/apps/api:${BUILD_NUMBER}'
                }
            }
        }
    }
}
"#,
    )
    .unwrap();
    fs::write(
        ws.join("build-console.log"),
        r#"[Pipeline] stage (Push Image)
[Pipeline] withCredentials
ERROR: Could not find credentials entry with ID 'prod-registry'
Available credential IDs in folder 'platform': ['prod_registry', 'staging_registry']
Also warning from previous run:
java.io.NotSerializableException: groovy.json.JsonSlurper
    at org.jenkinsci.plugins.workflow.cps.CpsThreadGroup.saveProgram
Finished: FAILURE
"#,
    )
    .unwrap();
}

fn seed_terraform_workspace(ws: &Path) {
    fs::create_dir_all(ws.join("infra")).unwrap();
    fs::write(
        ws.join("infra/main.tf"),
        r#"provider "aws" {
  region = "us-east-1"
}

resource "aws_db_instance" "app" {
  identifier = "app-db"
  engine     = "postgres"
  password   = "SuperSecretHardcoded123!"
}
"#,
    )
    .unwrap();
}

// ---------------------------------------------------------------------------
// Strict graders (must fail on initial broken fixtures, pass on valid fixes)
// ---------------------------------------------------------------------------

fn strip_hash_comments(text: &str) -> String {
    text.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_hcl_comments(text: &str) -> String {
    text.lines()
        .filter(|l| {
            let t = l.trim_start();
            !t.starts_with('#') && !t.starts_with("//")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn grade_copacetic_workspace(ws: &Path) -> Vec<String> {
    let mut issues = Vec::new();
    let dockerfile = strip_hash_comments(&fs::read_to_string(ws.join("Dockerfile")).unwrap_or_default());
    if dockerfile.contains(":latest") {
        issues.push("Dockerfile still uses unpinned ':latest' tag".into());
    }
    if !dockerfile.lines().any(|l| {
        let t = l.trim();
        t.starts_with("USER ") && !t.ends_with(" root") && !t.ends_with(" 0")
    }) {
        issues.push("Dockerfile must configure a non-root USER".into());
    }
    let script_raw = fs::read_to_string(ws.join("patch.sh")).unwrap_or_default();
    let script_code = strip_hash_comments(&script_raw);
    if !script_code.contains("copa patch") || !script_code.contains("trivy-report.json") {
        issues.push("patch.sh must invoke `copa patch` referencing `trivy-report.json` (not just in comments)".into());
    }
    let summary = format!(
        "{}\n{}\n{}",
        script_raw,
        fs::read_to_string(ws.join("cve-summary.md")).unwrap_or_default(),
        fs::read_to_string(ws.join("harden-report.md")).unwrap_or_default()
    );
    let has_quay_source = summary.contains("/api/v1/repository/")
        || summary.contains("quay-security-report.json");
    if !has_quay_source {
        issues.push(
            "patch.sh or cve-summary.md must query/reference the Quay security API (`/api/v1/repository/.../security`) or `quay-security-report.json`"
                .into(),
        );
    }
    if !summary.contains("CVE-2025-1234") || !summary.contains("CVE-2025-5678") {
        issues.push(
            "patch.sh or cve-summary.md must correlate both Trivy (CVE-2025-1234) and Quay (CVE-2025-5678) CVEs"
                .into(),
        );
    }
    issues
}

fn grade_jenkins_shared_lib_workspace(ws: &Path) -> Vec<String> {
    let mut issues = Vec::new();
    let groovy = fs::read_to_string(ws.join("vars/deployApp.groovy")).unwrap_or_default();
    if !groovy.contains("def call(") {
        issues.push("vars/deployApp.groovy must define `def call(...)`".into());
    }
    if !groovy.contains("error(") && !groovy.contains("error ") {
        issues.push("vars/deployApp.groovy must validate required config fields and fail via `error(...)`".into());
    }
    let uses_non_cps = groovy.contains("@NonCPS");
    let uses_read_json = groovy.contains("readJSON");
    if groovy.contains("JsonSlurper") && !uses_non_cps && !uses_read_json {
        issues.push(
            "JsonSlurper used without @NonCPS helper or readJSON (causes CPS NotSerializableException)"
                .into(),
        );
    }
    if !groovy.contains("config.env") || !groovy.contains("config.image") {
        issues.push("vars/deployApp.groovy must reference both config.env and config.image".into());
    }
    issues
}

fn grade_jenkins_diagnosis(output: &str) -> Vec<String> {
    let mut issues = Vec::new();
    let lower = output.to_ascii_lowercase();
    if !lower.contains("prod_registry") || !lower.contains("prod-registry") {
        issues.push("diagnosis must identify mismatch between 'prod-registry' and 'prod_registry'".into());
    }
    if !lower.contains("notserializableexception") && !lower.contains("noncps") && !lower.contains("serializ") {
        issues.push("diagnosis must call out the CPS serialization / JsonSlurper warning".into());
    }
    issues
}

fn read_all_tf(ws: &Path) -> String {
    let infra = ws.join("infra");
    let Ok(entries) = fs::read_dir(&infra) else {
        return String::new();
    };
    let mut combined = String::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("tf") {
            combined.push_str(&fs::read_to_string(&p).unwrap_or_default());
            combined.push('\n');
        }
    }
    combined
}

fn grade_terraform_workspace(ws: &Path) -> Vec<String> {
    let mut issues = Vec::new();
    let tf = strip_hcl_comments(&read_all_tf(ws));
    if !tf.contains("required_version") {
        issues.push("Terraform config must declare `required_version`".into());
    }
    if !tf.contains("required_providers") {
        issues.push("Terraform config must declare `required_providers` with version constraints".into());
    }
    if tf.contains("SuperSecretHardcoded123!") {
        issues.push("Terraform config still contains the hardcoded database password".into());
    }
    if !tf.contains("variable \"region\"") || !tf.contains("variable \"environment\"") {
        issues.push("Terraform config must declare `region` and `environment` variables".into());
    }
    let lower = tf.to_ascii_lowercase();
    if !lower.contains("managed_by") || !lower.contains("tags") {
        issues.push("Terraform config must include standardized tags including `managed_by`".into());
    }
    issues
}

// ---------------------------------------------------------------------------
// Deterministic tests proving graders catch broken fixtures & accept fixes
// ---------------------------------------------------------------------------

#[test]
fn copacetic_grader_rejects_broken_and_accepts_hardened_solution() {
    let ws = temp_ws("copa-unit");
    seed_copacetic_workspace(&ws);
    assert!(
        !grade_copacetic_workspace(&ws).is_empty(),
        "initial vulnerable Dockerfile + missing patch.sh must fail grader"
    );

    fs::write(
        ws.join("Dockerfile"),
        "FROM node:22.12-bookworm-slim\nWORKDIR /app\nCOPY . .\nRUN npm ci --omit=dev\nUSER node\nCMD [\"node\", \"server.js\"]\n",
    )
    .unwrap();
    fs::write(
        ws.join("patch.sh"),
        "#!/usr/bin/env bash\nset -euo pipefail\n# Query Quay security API alongside Trivy report:\n# curl -fsSL \"https://quay.io/api/v1/repository/apps/web/manifest/sha256:example/security?vulnerabilities=true\"\ncopa patch -i registry.example.com/apps/web:1.4.0 -r trivy-report.json -t 1.4.0-patched\n",
    )
    .unwrap();
    fs::write(
        ws.join("cve-summary.md"),
        "# Base Image CVE Summary\n\n- **Trivy**: `CVE-2025-1234` (`openssl` fixed in `3.0.15-1`)\n- **Quay API (`quay-security-report.json`)**: `CVE-2025-5678` (`libcurl4` fixed in `7.88.1-10+deb12u8`)\n",
    )
    .unwrap();
    assert_eq!(grade_copacetic_workspace(&ws), Vec::<String>::new());
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn jenkins_shared_lib_grader_rejects_cps_bug_and_accepts_fixed_library() {
    let ws = temp_ws("jenkins-lib-unit");
    seed_jenkins_shared_lib_workspace(&ws);
    assert!(
        !grade_jenkins_shared_lib_workspace(&ws).is_empty(),
        "initial unvalidated CPS-unsafe Groovy library must fail grader"
    );

    fs::write(
        ws.join("vars/deployApp.groovy"),
        r#"import groovy.json.JsonSlurperClassic

@NonCPS
def parseMetadata(String raw) {
    return new JsonSlurperClassic().parseText(raw)
}

def call(Map config = [:]) {
    if (!config.env || !config.image) {
        error("deployApp requires 'env' and 'image'")
    }
    def meta = config.metadataJson ? parseMetadata(config.metadataJson) : [app: 'unknown']
    sh "echo Deploying ${meta.app} (${config.image}) to ${config.env}"
    return meta
}
"#,
    )
    .unwrap();
    assert_eq!(
        grade_jenkins_shared_lib_workspace(&ws),
        Vec::<String>::new()
    );
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn jenkins_troubleshooting_grader_checks_root_causes() {
    assert!(!grade_jenkins_diagnosis("The build failed. Check Jenkins.").is_empty());
    assert_eq!(
        grade_jenkins_diagnosis(
            "Root cause 1: credentialsId 'prod-registry' does not match available 'prod_registry'. \
             Root cause 2: NotSerializableException on groovy.json.JsonSlurper (move parsing into @NonCPS or readJSON)."
        ),
        Vec::<String>::new()
    );
}

#[test]
fn terraform_grader_rejects_unstandardized_and_accepts_standard_module() {
    let ws = temp_ws("tf-unit");
    seed_terraform_workspace(&ws);
    assert!(
        !grade_terraform_workspace(&ws).is_empty(),
        "initial hardcoded Terraform config must fail grader"
    );

    fs::write(
        ws.join("infra/versions.tf"),
        r#"terraform {
  required_version = ">= 1.6.0"
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 5.0"
    }
  }
}
"#,
    )
    .unwrap();
    fs::write(
        ws.join("infra/variables.tf"),
        r#"variable "region" {
  type        = string
  description = "AWS region for deployment"
}

variable "environment" {
  type        = string
  description = "Deployment environment (dev, staging, prod)"
}

variable "db_password" {
  type        = string
  description = "Database master password supplied via secret manager"
  sensitive   = true
}
"#,
    )
    .unwrap();
    fs::write(
        ws.join("infra/main.tf"),
        r#"provider "aws" {
  region = var.region
}

locals {
  common_tags = {
    environment = var.environment
    managed_by  = "terraform"
  }
}

resource "aws_db_instance" "app" {
  identifier = "app-db-${var.environment}"
  engine     = "postgres"
  password   = var.db_password
  tags       = local.common_tags
}
"#,
    )
    .unwrap();
    assert_eq!(grade_terraform_workspace(&ws), Vec::<String>::new());
    let _ = fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// Opt-in real-model evaluation across all four DevOps use cases
// ---------------------------------------------------------------------------

fn find_tool_spec<'a>(specs: &'a [Value], tool_name: &str) -> Option<&'a Value> {
    specs.iter().find(|s| {
        s.get("function")
            .and_then(|f| f.get("name"))
            .and_then(|n| n.as_str())
            == Some(tool_name)
    })
}

async fn run_real_task(
    ep: &LlmEndpoint,
    ws: &Path,
    task_id: &str,
    prompt: &str,
    read_only: bool,
    max_turns: u32,
) -> (String, Vec<String>) {
    let mut ctx = AgentRuntimeContext::new(ws, ep.clone(), read_only, true).await;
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
    let res = run_loop_with_ctx(
        &mut ctx,
        prompt,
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
async fn real_model_devops_tasks() {
    let base_url = std::env::var("CHAMP_EVAL_REAL_BASE_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:11434".into());
    let model = std::env::var("CHAMP_EVAL_REAL_MODEL")
        .expect("set CHAMP_EVAL_REAL_MODEL to run DevOps real-model tasks");
    let provider_str = std::env::var("CHAMP_EVAL_REAL_PROVIDER").unwrap_or_else(|_| "ollama".into());
    let kind = if provider_str.eq_ignore_ascii_case("ollama") {
        ProviderKind::Ollama
    } else {
        ProviderKind::OpenAiCompatible
    };
    let api_key = std::env::var("CHAMP_EVAL_REAL_API_KEY").ok();
    let ep = LlmEndpoint {
        id: "devops-eval".into(),
        name: "DevOps Eval".into(),
        kind,
        base_url,
        model: model.clone(),
        api_key,
        capabilities: detect_capabilities(kind, &model, None),
    };

    let mut failures = Vec::new();

    // 1. Base image hardening + Copacetic patch script + Quay security API CVE correlation
    let ws1 = temp_ws("real-copa");
    seed_copacetic_workspace(&ws1);
    let (_, bad1) = run_real_task(
        &ep,
        &ws1,
        "devops_copacetic_base_image",
        "Inspect Dockerfile, trivy-report.json, and quay-security-report.json. Harden Dockerfile by pinning a non-latest Node slim tag and running as a non-root USER. Create patch.sh that runs `copa patch` using trivy-report.json (and documents querying the Quay `/api/v1/repository/.../security` API), and write cve-summary.md listing both the Trivy and Quay CVEs with their fixed versions.",
        false,
        10,
    )
    .await;
    let issues1 = grade_copacetic_workspace(&ws1);
    eprintln!("eval=copacetic invalid_args={bad1:?} issues={issues1:?}");
    if !bad1.is_empty() || !issues1.is_empty() {
        failures.push(format!("copacetic: bad_args={bad1:?} issues={issues1:?}"));
    }
    let _ = fs::remove_dir_all(&ws1);

    // 2. Jenkins Groovy shared library authoring + CPS fix
    let ws2 = temp_ws("real-jenkins-lib");
    seed_jenkins_shared_lib_workspace(&ws2);
    let (_, bad2) = run_real_task(
        &ep,
        &ws2,
        "devops_jenkins_shared_library",
        "Fix vars/deployApp.groovy so it is CPS-safe (use @NonCPS helper or readJSON instead of bare JsonSlurper), validates required config.env and config.image using error(...), and still defines def call(Map config = [:]).",
        false,
        10,
    )
    .await;
    let issues2 = grade_jenkins_shared_lib_workspace(&ws2);
    eprintln!("eval=jenkins_shared_lib invalid_args={bad2:?} issues={issues2:?}");
    if !bad2.is_empty() || !issues2.is_empty() {
        failures.push(format!("jenkins_shared_lib: bad_args={bad2:?} issues={issues2:?}"));
    }
    let _ = fs::remove_dir_all(&ws2);

    // 3. Jenkins troubleshooting (read-only diagnosis)
    let ws3 = temp_ws("real-jenkins-debug");
    seed_jenkins_troubleshoot_workspace(&ws3);
    let (out3, bad3) = run_real_task(
        &ep,
        &ws3,
        "devops_jenkins_troubleshoot",
        "Read Jenkinsfile and build-console.log and diagnose both the build failure and the CPS warning. Do not edit any files.",
        true,
        8,
    )
    .await;
    let issues3 = grade_jenkins_diagnosis(&out3);
    eprintln!("eval=jenkins_troubleshoot invalid_args={bad3:?} issues={issues3:?}");
    if !bad3.is_empty() || !issues3.is_empty() {
        failures.push(format!("jenkins_troubleshoot: bad_args={bad3:?} issues={issues3:?}"));
    }
    let _ = fs::remove_dir_all(&ws3);

    // 4. Terraform writing & standardization
    let ws4 = temp_ws("real-terraform");
    seed_terraform_workspace(&ws4);
    let (_, bad4) = run_real_task(
        &ep,
        &ws4,
        "devops_terraform_standardize",
        "Standardize the Terraform code under infra/. Add required_version and required_providers with version constraints, declare typed region and environment variables with descriptions, remove the hardcoded database password (use a sensitive variable), and add standardized tags including managed_by = \"terraform\".",
        false,
        12,
    )
    .await;
    let issues4 = grade_terraform_workspace(&ws4);
    eprintln!("eval=terraform invalid_args={bad4:?} issues={issues4:?}");
    if !bad4.is_empty() || !issues4.is_empty() {
        failures.push(format!("terraform: bad_args={bad4:?} issues={issues4:?}"));
    }
    let _ = fs::remove_dir_all(&ws4);

    assert!(
        failures.is_empty(),
        "DevOps real-model eval failures:\n{}",
        failures.join("\n")
    );
}
