#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Oneshot,
    Tui,
    Repl,
    Stdin,
    Rpc,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Flags {
    pub help: bool,
    pub version: bool,
    pub yes: bool,
    pub json: bool,
    pub tui: bool,
    pub repl: bool,
    pub rpc: bool,
    pub list_sessions: bool,
    pub list_skills: bool,
    pub no_skills: bool,
    pub cwd: String,
    pub session: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub max_iterations: Option<u32>,
    pub task: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseResult {
    Help,
    Version,
    Sessions { cwd: String },
    ListSkills { cwd: String },
    Run(Flags),
    Error(String),
}

fn flag_default(cwd: &str) -> Flags {
    Flags {
        cwd: cwd.to_string(),
        ..Flags::default()
    }
}

fn take_value(
    argv: &[String],
    i: &mut usize,
    name: &str,
    inline: Option<String>,
) -> Result<String, String> {
    if let Some(v) = inline {
        return Ok(v);
    }
    let next = argv.get(*i + 1).cloned();
    match next {
        None => Err(format!("Missing value for {name}")),
        Some(v) if v.starts_with("--") || (v.starts_with('-') && v != "-") => {
            Err(format!("Missing value for {name}: \"{v}\" looks like another flag (use {name}=<value> if intended)"))
        }
        Some(v) => {
            *i += 1;
            Ok(v)
        }
    }
}

pub fn parse_args(argv: &[String], _stdin_is_tty: bool, cwd: &str) -> ParseResult {
    let mut flags = flag_default(cwd);
    let mut positionals: Vec<String> = Vec::new();
    let mut explicit_stdin = false;
    let mut i = 0usize;
    while i < argv.len() {
        let arg = argv[i].clone();
        if arg == "-h" || arg == "--help" {
            flags.help = true;
            i += 1;
            continue;
        }
        if arg == "-v" || arg == "--version" {
            flags.version = true;
            i += 1;
            continue;
        }
        if arg == "-y" || arg == "--yes" {
            flags.yes = true;
            i += 1;
            continue;
        }
        if arg == "--json" {
            flags.json = true;
            i += 1;
            continue;
        }
        if arg == "--rpc" {
            flags.rpc = true;
            i += 1;
            continue;
        }
        if arg == "--tui" {
            flags.tui = true;
            i += 1;
            continue;
        }
        if arg == "-r" || arg == "--repl" {
            flags.repl = true;
            i += 1;
            continue;
        }
        if arg == "--sessions" || arg == "--list-sessions" {
            flags.list_sessions = true;
            i += 1;
            continue;
        }
        if arg == "--list-skills" {
            flags.list_skills = true;
            i += 1;
            continue;
        }
        if arg == "--no-skills" {
            flags.no_skills = true;
            i += 1;
            continue;
        }
        if arg == "-" {
            explicit_stdin = true;
            i += 1;
            continue;
        }

        let mut name = arg.clone();
        let mut inline: Option<String> = None;
        if arg.starts_with("--") {
            if let Some(eq) = arg.find('=') {
                name = arg[..eq].to_string();
                inline = Some(arg[eq + 1..].to_string());
            }
        }

        match name.as_str() {
            "--cwd" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                flags.cwd = v;
            }
            "--session" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                flags.session = Some(v);
            }
            "--provider" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                flags.provider = Some(v);
            }
            "--model" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                flags.model = Some(v);
            }
            "--base-url" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                flags.base_url = Some(v);
            }
            "--api-key" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                flags.api_key = Some(v);
            }
            "--max-iter" | "--max-iterations" => {
                let v = match take_value(argv, &mut i, &name, inline) {
                    Ok(v) => v,
                    Err(e) => return ParseResult::Error(e),
                };
                match v.parse::<u32>() {
                    Ok(n) if n > 0 => flags.max_iterations = Some(n),
                    _ => {
                        return ParseResult::Error(format!(
                            "--max-iter must be a positive integer, got \"{v}\""
                        ))
                    }
                }
            }
            _ if name.starts_with('-') && name.len() > 1 => {
                return ParseResult::Error(format!("Unknown option: {name}"));
            }
            _ => {
                positionals.push(arg.clone());
            }
        }
        i += 1;
    }

    if flags.help {
        return ParseResult::Help;
    }
    if flags.version {
        return ParseResult::Version;
    }
    if flags.list_sessions {
        if !positionals.is_empty() || explicit_stdin {
            return ParseResult::Error("cannot combine --sessions with a task".to_string());
        }
        if flags.repl {
            return ParseResult::Error("cannot combine --sessions with --repl".to_string());
        }
        if flags.tui {
            return ParseResult::Error("cannot combine --sessions with --tui".to_string());
        }
        return ParseResult::Sessions { cwd: flags.cwd };
    }
    if flags.list_skills {
        if !positionals.is_empty() || explicit_stdin {
            return ParseResult::Error("cannot combine --list-skills with a task".to_string());
        }
        return ParseResult::ListSkills { cwd: flags.cwd };
    }

    if explicit_stdin {
        flags.task = Some("-".to_string()); // sentinel; main reads stdin
    } else if !positionals.is_empty() {
        flags.task = Some(positionals.join(" "));
    }
    ParseResult::Run(flags)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_help() {
        let r = parse_args(&args(&["--help"]), true, "/ws");
        assert_eq!(r, ParseResult::Help);
    }

    #[test]
    fn parses_version() {
        let r = parse_args(&args(&["--version"]), true, "/ws");
        assert_eq!(r, ParseResult::Version);
    }

    #[test]
    fn parses_list_sessions() {
        let r = parse_args(&args(&["--sessions"]), true, "/ws");
        assert_eq!(
            r,
            ParseResult::Sessions {
                cwd: "/ws".to_string()
            }
        );
    }

    #[test]
    fn parses_list_sessions_with_cwd() {
        let r = parse_args(&args(&["--sessions", "--cwd", "/x"]), true, "/ws");
        assert_eq!(
            r,
            ParseResult::Sessions {
                cwd: "/x".to_string()
            }
        );
    }

    #[test]
    fn rejects_sessions_with_task() {
        let r = parse_args(&args(&["--sessions", "do"]), true, "/ws");
        match r {
            ParseResult::Error(m) => assert!(m.contains("cannot combine --sessions")),
            _ => panic!("expected error"),
        }
    }

    #[test]
    fn parses_core_flags() {
        let r = parse_args(
            &args(&[
                "--cwd",
                "/x",
                "--session",
                "s1",
                "--provider",
                "p",
                "--model",
                "m",
                "--base-url",
                "http://x",
                "--api-key",
                "k",
                "--max-iter",
                "3",
                "--json",
                "--yes",
                "hello",
            ]),
            true,
            "/ws",
        );
        match r {
            ParseResult::Run(f) => {
                assert_eq!(f.cwd, "/x");
                assert_eq!(f.session.as_deref(), Some("s1"));
                assert_eq!(f.provider.as_deref(), Some("p"));
                assert_eq!(f.model.as_deref(), Some("m"));
                assert_eq!(f.base_url.as_deref(), Some("http://x"));
                assert_eq!(f.api_key.as_deref(), Some("k"));
                assert_eq!(f.max_iterations, Some(3));
                assert!(f.json);
                assert!(f.yes);
                assert_eq!(f.task.as_deref(), Some("hello"));
            }
            _ => panic!("expected run"),
        }
    }

    #[test]
    fn parses_repl_and_tui_flags() {
        let r = parse_args(&args(&["--repl"]), true, "/ws");
        match r {
            ParseResult::Run(f) => assert!(f.repl),
            _ => panic!("expected run"),
        }
        let r = parse_args(&args(&["--tui"]), true, "/ws");
        match r {
            ParseResult::Run(f) => assert!(f.tui),
            _ => panic!("expected run"),
        }
    }

    #[test]
    fn rejects_unknown_option() {
        let r = parse_args(&args(&["--nope"]), true, "/ws");
        match r {
            ParseResult::Error(m) => assert!(m.contains("Unknown option: --nope")),
            _ => panic!("expected error"),
        }
    }

    #[test]
    fn rejects_bad_max_iter() {
        let r = parse_args(&args(&["--max-iter", "0"]), true, "/ws");
        match r {
            ParseResult::Error(m) => assert!(m.contains("positive integer")),
            _ => panic!("expected error"),
        }
    }

    #[test]
    fn parses_list_skills() {
        let r = parse_args(&args(&["--list-skills"]), true, "/ws");
        assert_eq!(
            r,
            ParseResult::ListSkills {
                cwd: "/ws".to_string()
            }
        );
    }
}
