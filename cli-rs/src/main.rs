use std::io::{self, Read};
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
        ParseResult::NotImplemented { feature } => {
            eprintln!("not yet implemented in rust CLI: {feature}");
            std::process::exit(EXIT_FAILURE);
        }
        ParseResult::Error(msg) => {
            eprintln!("error: {msg}");
            eprintln!();
            eprint!("{USAGE}");
            std::process::exit(EXIT_USAGE);
        }
        ParseResult::Run(flags) => {
            use champ_cli_rs::args::Mode;
            match flags.mode.as_ref() {
                Some(Mode::Rpc) => {
                    eprintln!("not yet implemented in rust CLI: --rpc");
                    std::process::exit(EXIT_FAILURE);
                }
                Some(Mode::Repl) => {
                    eprintln!("not yet implemented in rust CLI: --repl");
                    std::process::exit(EXIT_FAILURE);
                }
                Some(Mode::Tui) => {
                    eprintln!("not yet implemented in rust CLI: interactive TUI mode");
                    std::process::exit(EXIT_FAILURE);
                }
                Some(Mode::Stdin) => {
                    let mut _buf = String::new();
                    let _ = io::stdin().read_to_string(&mut _buf);
                    eprintln!("not yet implemented in rust CLI: task execution (stdin mode)");
                    std::process::exit(EXIT_FAILURE);
                }
                Some(Mode::Oneshot) => {
                    eprintln!("not yet implemented in rust CLI: task execution");
                    std::process::exit(EXIT_FAILURE);
                }
                None => {
                    eprintln!("not yet implemented in rust CLI");
                    std::process::exit(EXIT_FAILURE);
                }
            }
        }
    }
}

fn atty_is_tty() -> bool {
    // Avoid adding deps: use std::io::IsTerminal (Rust >=1.70).
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}
