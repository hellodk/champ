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
        ParseResult::Sessions { cwd } => {
            let report = sessions_report(&PathBuf::from(cwd));
            print!("{report}");
            std::process::exit(EXIT_OK);
        }
        ParseResult::ListSkills { .. } => {
            eprintln!("not yet implemented in rust CLI: --list-skills");
            std::process::exit(EXIT_FAILURE);
        }
        ParseResult::Error(msg) => {
            eprintln!("error: {msg}");
            eprintln!();
            eprint!("{USAGE}");
            std::process::exit(EXIT_USAGE);
        }
        ParseResult::Run(flags) => {
            // Modes / features not yet ported: fail clearly (no panic).
            if flags.rpc {
                eprintln!("not yet implemented in rust CLI: --rpc");
                std::process::exit(EXIT_FAILURE);
            }
            if flags.repl {
                eprintln!("not yet implemented in rust CLI: --repl");
                std::process::exit(EXIT_FAILURE);
            }
            if flags.tui || (flags.task.is_none() && !flags.list_sessions && !flags.list_skills) {
                // TTY no-task would start TUI in TS CLI.
                if flags.tui || flags.task.is_none() {
                    eprintln!("not yet implemented in rust CLI: interactive TUI/REPL mode");
                    std::process::exit(EXIT_FAILURE);
                }
            }
            if flags.task.as_deref() == Some("-") {
                // Read stdin to acknowledge the mode, but agent execution isn't ported.
                let mut _buf = String::new();
                let _ = io::stdin().read_to_string(&mut _buf);
                eprintln!("not yet implemented in rust CLI: task execution (stdin mode)");
                std::process::exit(EXIT_FAILURE);
            }
            if flags.task.is_some() {
                eprintln!("not yet implemented in rust CLI: task execution");
                std::process::exit(EXIT_FAILURE);
            }
            eprintln!("not yet implemented in rust CLI");
            std::process::exit(EXIT_FAILURE);
        }
    }
}

fn atty_is_tty() -> bool {
    // Avoid adding deps: use std::io::IsTerminal (Rust >=1.70).
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}
