use champ_cli_rs::args::{parse_args, ParseResult};
use champ_cli_rs::doctor_cmd::{check_openssh_meets_min, parse_openssh_version};
use champ_cli_rs::remote_ssh::{
    execute_remote_tool, format_dependency_error_message, format_missing_tool_remediation,
    format_spawn_error, parse_ssh_workspace_spec, shell_cd_remote_path, shell_quote_remote_path,
    validate_remote_rel_path,
};
#[cfg(feature = "tui")]
use champ_cli_rs::tui::cockpit_render::format_terminal_title;

#[test]
fn parse_ssh_workspace_spec_matrix() {
    let t = parse_ssh_workspace_spec("ssh://ops@prod-01:2222/etc/nginx").unwrap();
    assert_eq!(t.user, "ops");
    assert_eq!(t.host, "prod-01");
    assert_eq!(t.port, Some(2222));
    assert_eq!(t.remote_path, "/etc/nginx");
    assert_eq!(t.display_uri, "ssh://ops@prod-01:2222/etc/nginx");

    let t2 = parse_ssh_workspace_spec("ssh://dev@host/app").unwrap();
    assert_eq!(t2.remote_path, "/app");
    assert_eq!(t2.port, None);

    let t3 = parse_ssh_workspace_spec("ssh://dev@host").unwrap();
    assert_eq!(t3.remote_path, "~");
    assert_eq!(shell_cd_remote_path(&t3.remote_path), "cd ~");

    let t4 = parse_ssh_workspace_spec("ssh://dev@host/~/work").unwrap();
    assert_eq!(t4.remote_path, "~/work");
    assert_eq!(shell_cd_remote_path(&t4.remote_path), "cd ~/'work'");

    // Reject injection, malformed schemes, invalid ports, whitespace/control chars
    assert!(parse_ssh_workspace_spec("ssh://-oProxyCommand=id@host").is_err());
    assert!(parse_ssh_workspace_spec("ssh://user@-oProxyCommand=id").is_err());
    assert!(parse_ssh_workspace_spec("ssh://user@host name/app").is_err());
    assert!(parse_ssh_workspace_spec("ssh://user@host:0/app").is_err());
    assert!(parse_ssh_workspace_spec("ssh://user@host:70000/app").is_err());
    assert!(parse_ssh_workspace_spec("ftp://x").is_err());
}

#[test]
fn remote_rel_path_prevents_traversal_and_option_injection() {
    assert_eq!(
        validate_remote_rel_path("src/lib.rs").unwrap(),
        "src/lib.rs"
    );
    assert_eq!(validate_remote_rel_path(".").unwrap(), ".");
    assert!(validate_remote_rel_path("../secret").is_err());
    assert!(validate_remote_rel_path("a/../../etc/passwd").is_err());
    assert!(validate_remote_rel_path("/etc/passwd").is_err());
    assert!(validate_remote_rel_path("-rf").is_err());
}

#[test]
fn openssh_version_parsing_and_min() {
    assert_eq!(parse_openssh_version("OpenSSH_8.4p1"), Some((8, 4)));
    assert_eq!(parse_openssh_version("OpenSSH_9.6p1"), Some((9, 6)));
    assert_eq!(
        parse_openssh_version("OpenSSH_for_Windows_8.6p1"),
        Some((8, 6))
    );
    assert!(check_openssh_meets_min("OpenSSH_8.4p1").is_ok());
    assert!(check_openssh_meets_min("OpenSSH_9.6p1").is_ok());
    assert!(check_openssh_meets_min("OpenSSH_for_Windows_8.6p1").is_ok());
    assert!(check_openssh_meets_min("OpenSSH_7.9p1").is_err());
}

#[test]
fn structured_dependency_remediation_covers_all_tools_without_raw_os_error() {
    for tool in [
        "git",
        "ssh",
        "rg",
        "rust-analyzer",
        "typescript-language-server",
        "pyright-langserver",
        "gopls",
        "bwrap",
        "keyring",
    ] {
        let dep = format_missing_tool_remediation(tool);
        let msg = format_dependency_error_message(&dep);
        assert!(msg.contains(tool), "missing tool name for {tool}: {msg}");
        assert!(
            msg.contains("Fix:"),
            "missing remediation for {tool}: {msg}"
        );
        assert!(!msg.contains("os error 2"), "raw os error leaked: {msg}");

        let spawn_err = std::io::Error::from(std::io::ErrorKind::NotFound);
        let formatted = format_spawn_error(tool, &spawn_err);
        assert!(formatted.contains("Fix:"));
        assert!(!formatted.contains("os error 2"));
    }
}

#[test]
fn cli_args_parse_ssh_workspace_targets() {
    let to_vec = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();

    match parse_args(
        &to_vec(&["ssh://ops@prod-01:2222/etc/nginx"]),
        true,
        "/local",
    ) {
        ParseResult::Run(f) => {
            assert_eq!(
                f.ssh_workspace.as_deref(),
                Some("ssh://ops@prod-01:2222/etc/nginx")
            );
            assert_eq!(f.cwd, "/local");
            assert!(f.task.is_none());
        }
        other => panic!("expected Run, got {other:?}"),
    }

    match parse_args(
        &to_vec(&["--workspace", "ssh://dev@host/app", "check status"]),
        true,
        "/local",
    ) {
        ParseResult::Run(f) => {
            assert_eq!(f.ssh_workspace.as_deref(), Some("ssh://dev@host/app"));
            assert_eq!(f.task.as_deref(), Some("check status"));
        }
        other => panic!("expected Run, got {other:?}"),
    }

    match parse_args(&to_vec(&["--cwd", "ssh://dev@host/app"]), true, "/local") {
        ParseResult::Run(f) => {
            assert_eq!(f.ssh_workspace.as_deref(), Some("ssh://dev@host/app"));
            assert_eq!(f.cwd, "/local");
        }
        other => panic!("expected Run, got {other:?}"),
    }

    assert!(matches!(
        parse_args(&to_vec(&["ssh://-bad@host/app"]), true, "/local"),
        ParseResult::Error(_)
    ));
}

#[test]
fn remote_tool_fails_closed_for_unsupported_host_only_tools() {
    let target = parse_ssh_workspace_spec("ssh://ops@prod-01/etc/nginx").unwrap();
    let err = execute_remote_tool(&target, "codebase_search", &serde_json::json!({})).unwrap_err();
    assert!(err.contains("not supported over SSH remote workspaces"));
}

#[cfg(feature = "tui")]
#[test]
fn terminal_title_uses_package_version() {
    let title = format_terminal_title();
    let ver = champ_cli_rs::version_string();
    assert!(title.contains(&ver));
    assert!(!title.contains("0.1.0") || ver.contains("0.1.0"));
}

#[test]
fn shell_quote_remote_path_escapes_quotes() {
    assert_eq!(shell_quote_remote_path("a'b"), "'a'\"'\"'b'");
}
