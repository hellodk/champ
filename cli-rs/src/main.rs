use std::path::PathBuf;

use champ_cli_rs::args::{parse_args, ParseResult};
use champ_cli_rs::session::sessions_report;
use champ_cli_rs::{format_version, USAGE};

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let cwd = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .to_string_lossy()
        .to_string();
    let stdin_is_tty = atty_is_tty();

    match parse_args(&argv, stdin_is_tty, &cwd) {
        ParseResult::Help => {
            print!("{USAGE}");
            std::process::exit(EXIT_OK);
        }
        ParseResult::Version => {
            print!("{}", format_version());
            std::process::exit(EXIT_OK);
        }
        ParseResult::Sessions { cwd } => match sessions_report(&PathBuf::from(cwd)) {
            Ok(report) => {
                print!("{report}");
                std::process::exit(EXIT_OK);
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(EXIT_FAILURE);
            }
        },
        ParseResult::ListSkills { cwd, no_skills } => {
            let loaded =
                champ_cli_rs::skills::load_cli_skills(&PathBuf::from(&cwd), no_skills, None);
            for problem in &loaded.problems {
                eprintln!("[champ] skill ignored: {problem}");
            }
            println!(
                "{}",
                champ_cli_rs::skills::format_skill_list(&loaded.skills)
            );
            std::process::exit(EXIT_OK);
        }
        ParseResult::Config { cwd, command } => {
            use champ_cli_rs::args::ConfigCommand as A;
            use champ_cli_rs::config_cmd::ConfigCommand as C;
            if matches!(command, A::Edit) {
                forward_ts(&argv, &cwd);
            }
            let mapped = match command {
                A::Show => C::Show,
                A::Get { key } => C::Get { key },
                A::Set { key, value } => C::Set { key, value },
                A::Validate => C::Validate,
                A::Doctor => C::Doctor,
                A::Export => C::Export { redact: true },
                A::Migrate { dry_run } => C::Migrate { dry_run },
                A::ScrubSecrets { dry_run } => C::ScrubSecrets { dry_run },
                A::Routing { mode } => C::Routing { mode },
                A::Edit => unreachable!(),
            };
            let (code, out, err) =
                champ_cli_rs::config_cmd::run_config(&PathBuf::from(&cwd), mapped);
            if !out.is_empty() {
                print!("{out}");
            }
            if !err.is_empty() {
                eprint!("{err}");
            }
            std::process::exit(code);
        }
        ParseResult::Policy { cwd, command } => {
            let (code, out, err) = match command {
                champ_cli_rs::args::PolicyCommand::Show => {
                    champ_cli_rs::policy_cmd::run_policy(&PathBuf::from(&cwd), false)
                }
                champ_cli_rs::args::PolicyCommand::Validate => {
                    champ_cli_rs::policy_cmd::run_policy(&PathBuf::from(&cwd), true)
                }
            };
            if !out.is_empty() {
                print!("{out}");
            }
            if !err.is_empty() {
                eprint!("{err}");
            }
            std::process::exit(code);
        }
        ParseResult::Review { cwd, command } => {
            let (code, out, err) =
                champ_cli_rs::review_cmd::run_review(&PathBuf::from(&cwd), command);
            if !out.is_empty() {
                print!("{out}");
            }
            if !err.is_empty() {
                eprint!("{err}");
            }
            std::process::exit(code);
        }
        ParseResult::Error(msg) => {
            eprintln!("error: {msg}");
            eprintln!();
            eprint!("{USAGE}");
            std::process::exit(EXIT_USAGE);
        }
        ParseResult::DelegateTs { cwd } => forward_ts(&argv, &cwd),
        ParseResult::Run(f) => forward_ts(&argv, &f.cwd),
    }
}

fn forward_ts(argv: &[String], cwd: &str) {
    let (code, err) = champ_cli_rs::ts_delegate::forward(argv, cwd);
    if !err.is_empty() {
        eprint!("{err}");
    }
    std::process::exit(code);
}

fn atty_is_tty() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}