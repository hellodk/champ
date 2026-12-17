//! Minimal ratatui shell over the Rust agent loop (Phase 4 preview).
//! Full Ink parity remains on `champ-ts`; disable with `CHAMP_DISABLE_RUST_TUI=1`.

use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::ExecutableCommand;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::Frame;

use crate::agent::{self, TurnHooks};
use crate::args::{Flags, Mode};

const EXIT_OK: i32 = 0;
const EXIT_FAIL: i32 = 1;

pub fn rust_tui_enabled() -> bool {
  if std::env::var("CHAMP_DISABLE_RUST_TUI")
    .ok()
    .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
  {
    return false;
  }
  true
}

struct App {
  transcript: Vec<String>,
  input: String,
  scroll: u16,
  status: String,
  busy: bool,
}

impl App {
  fn push_line(&mut self, line: impl Into<String>) {
    self.transcript.push(line.into());
    self.scroll = self.scroll.saturating_add(1);
  }

  fn push_chunk(&mut self, chunk: &str) {
    if chunk.is_empty() {
      return;
    }
    for part in chunk.split('\n') {
      self.push_line(part.to_string());
    }
  }
}

pub async fn run_interactive(workspace: &Path, flags: &Flags) -> i32 {
  let mode = flags.mode.clone().unwrap_or(Mode::Tui);
  if matches!(mode, Mode::Repl) {
    return run_repl(workspace, flags).await;
  }
  if !rust_tui_enabled() {
    return EXIT_FAIL;
  }
  run_ratatui(workspace, flags).await
}

async fn run_repl(workspace: &Path, flags: &Flags) -> i32 {
  eprintln!("champ (Rust REPL) — /quit to exit, /help for commands");
  let mut out = io::stdout();
  loop {
    out.write_all(b"champ> ").ok();
    out.flush().ok();
    let mut line = String::new();
    if io::stdin().read_line(&mut line).is_err() {
      break;
    }
    let task = line.trim();
    if task.is_empty() {
      continue;
    }
    if task == "/quit" || task == "/exit" {
      break;
    }
    if task == "/help" {
      eprintln!("Enter a task, or /quit. Ink TUI: champ-ts");
      continue;
    }
    let code = agent::run_from_flags(workspace, flags, task).await;
    if code != EXIT_OK {
      return code;
    }
  }
  EXIT_OK
}

async fn run_ratatui(workspace: &Path, flags: &Flags) -> i32 {
  let mut terminal = match setup_terminal() {
    Ok(t) => t,
    Err(e) => {
      eprintln!("champ: TUI init failed: {e}");
      return EXIT_FAIL;
    }
  };

  let mut app = App {
    transcript: vec![
      "Champ Rust TUI (preview)".into(),
      "Type a task and press Enter. Ctrl+C or q to quit.".into(),
      "Full Ink UI: champ-ts".into(),
    ],
    input: String::new(),
    scroll: 0,
    status: "ready".into(),
    busy: false,
  };

  let mut result = EXIT_OK;

  loop {
    terminal
      .draw(|f| ui(f, &app))
      .map_err(|e| e.to_string())
      .ok();

    if event::poll(std::time::Duration::from_millis(100)).unwrap_or(false) {
      if let Ok(ev) = event::read() {
        match ev {
          Event::Key(key) => {
            if key.modifiers.contains(KeyModifiers::CONTROL)
              && key.code == KeyCode::Char('c')
            {
              break;
            }
            match key.code {
              KeyCode::Char('q') if !app.busy && app.input.is_empty() => break,
              KeyCode::Enter if !app.busy => {
                let task = app.input.trim().to_string();
                app.input.clear();
                if task.is_empty() {
                  continue;
                }
                app.push_line(format!("› {task}"));
                app.busy = true;
                app.status = "running…".into();
                terminal.draw(|f| ui(f, &app)).ok();

                let ws = workspace.to_path_buf();
                let run_flags = flags.clone();
                let task_owned = task.clone();
                let join = std::thread::spawn(move || {
                  let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
                  rt.block_on(run_turn_with_ui(&ws, &run_flags, &task_owned))
                });

                match join.join() {
                  Ok(Ok(text)) => {
                    app.push_line("assistant:");
                    app.push_chunk(&text);
                    app.status = "ready".into();
                  }
                  Ok(Err(e)) => {
                    app.push_line(format!("error: {e}"));
                    app.status = "error".into();
                    result = EXIT_FAIL;
                  }
                  Err(_) => {
                    app.push_line("error: agent thread panicked");
                    app.status = "error".into();
                    result = EXIT_FAIL;
                  }
                }
                app.busy = false;
              }
              KeyCode::Char(c) if !app.busy => app.input.push(c),
              KeyCode::Backspace if !app.busy => {
                app.input.pop();
              }
              KeyCode::PageUp => app.scroll = app.scroll.saturating_sub(1),
              KeyCode::PageDown => app.scroll = app.scroll.saturating_add(1),
              _ => {}
            }
          }
          Event::Resize(_, _) => {}
          _ => {}
        }
      }
    }
  }

  restore_terminal(&mut terminal).ok();
  result
}

async fn run_turn_with_ui(
  workspace: &Path,
  flags: &Flags,
  task: &str,
) -> Result<String, String> {
  let abort = Arc::new(AtomicBool::new(false));
  let mut hooks = TurnHooks {
    abort: Some(abort),
    ..TurnHooks::default()
  };
  let mut jsonl = None;
  let hub = crate::mcp_client::McpHub::connect_workspace(workspace);
  let (reply, _) = agent::run_turn(
    workspace,
    flags,
    task,
    true,
    &mut hooks,
    &mut jsonl,
    None,
    Some(&hub),
  )
  .await?;
  let _ = crate::session_log::append_agent_turn(
    workspace,
    flags.session.as_deref(),
    &agent::llm::resolve_endpoint()
      .map(|e| e.model)
      .unwrap_or_else(|_| "unknown".into()),
    task,
    &reply,
  );
  Ok(reply)
}

fn ui(f: &mut Frame, app: &App) {
  let chunks = Layout::default()
    .direction(Direction::Vertical)
    .constraints([
      Constraint::Min(3),
      Constraint::Length(3),
      Constraint::Length(1),
    ])
    .split(f.area());

  let body: Vec<Line> = app
    .transcript
    .iter()
    .map(|l| Line::from(Span::raw(l.as_str())))
    .collect();
  let paragraph = Paragraph::new(body)
    .block(Block::default().borders(Borders::ALL).title(" transcript "))
    .wrap(Wrap { trim: false })
    .scroll((app.scroll, 0));
  f.render_widget(paragraph, chunks[0]);

  let input = Paragraph::new(app.input.as_str())
    .style(Style::default().add_modifier(Modifier::BOLD))
    .block(
      Block::default()
        .borders(Borders::ALL)
        .title(if app.busy { " input (busy) " } else { " input " }),
    );
  f.render_widget(input, chunks[1]);

  let status = Paragraph::new(app.status.as_str()).block(Block::default().title(" status "));
  f.render_widget(status, chunks[2]);
}

type Terminal = ratatui::Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>;

fn setup_terminal() -> io::Result<Terminal> {
  enable_raw_mode()?;
  io::stdout().execute(EnterAlternateScreen)?;
  let backend = ratatui::backend::CrosstermBackend::new(io::stdout());
  let mut terminal = Terminal::new(backend)?;
  terminal.clear()?;
  Ok(terminal)
}

fn restore_terminal(terminal: &mut Terminal) -> io::Result<()> {
  disable_raw_mode()?;
  terminal.backend_mut().execute(LeaveAlternateScreen)?;
  terminal.show_cursor()?;
  Ok(())
}