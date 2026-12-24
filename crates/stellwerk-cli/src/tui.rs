//! TUI-02: screen state, clean render seam and subcommand `tui`.
//!
//! `render` — the only place where `State` becomes lines. The function is not
//! knows nothing about the terminal, nothing about the event loop, nothing about crossterm: input — `&State`,
//! output — `Vec<Line>`. Therefore, the screen is checked in memory, without TTY
//! (`tests/tui_render.rs`, `TestBackend`). All terminal-related things live in `run_tui`.
//!
//! `START` here is only shown: execution launch — TUI-03, and it reuses
//! the existing path, not the second engine.

use std::io::{self, Stdout};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Terminal;

/// The reason why the current Pi is shown as disabled is literally from TUI-02:
/// Enabling requires what is not yet present in the slice. The text must match exactly
/// character by character; editing the line is editing the requirement, not cosmetics.
pub const REAL_PI_REASON: &str =
    "requires model transport (N2-00) and pre-execution authorization of model-initiated tools";

/// Gate label. The actual launch verification is present, but human solutions are absent —
/// this `waits for a person`, not `Done` and not `PASS` (Solution 5).
pub const GATE_AWAITING_HUMAN: &str = "awaiting human validation";

/// User action in the event loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Press ENTER to start the run.
    Start,
    /// Press `q`/`Esc` — to exit.
    Quit,
}

/// What was the outcome of the run, if any?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// To `START`: screen shows the action, no execution is performed.
    Ready,
    /// After `START`: screen shows the result of the run.
    Started,
}

/// Screen state. Result fields — `Option`: their absence differs from
/// empty value, otherwise 'never ran' would be indistinguishable from 'ran and
/// got empty» (law 6).
#[derive(Debug, Clone)]
pub struct State {
    /// Path to the task file.
    pub task_file: PathBuf,
    /// Path to the agent (fixture) next to the task file.
    pub agent: PathBuf,
    /// Screen phase.
    pub phase: Phase,
    /// Verdict of the run.
    pub verdict: Option<String>,
    /// id receipt, read from the store.
    pub receipt: Option<String>,
    /// Risk class from registry.
    pub risk: Option<String>,
    /// Gate marker.
    pub gate: Option<String>,
}

/// Clean render: `State` → lines. No terminal, no event loop, no crossterm
/// — only data. This is indeed the flaw causing the screen to test without TTY.
pub fn render(state: &State) -> Vec<Line<'_>> {
    let mut lines = vec![
        Line::from(Span::styled(
            "Stellwerk — one task file",
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(format!("task:  {}", state.task_file.display())),
        Line::from(format!("agent: {}", state.agent.display())),
        Line::from(""),
        Line::from(Span::styled(
            "[ START ]",
            Style::default().add_modifier(Modifier::BOLD),
        )),
    ];

    if state.phase == Phase::Started {
        lines.push(Line::from(""));
        lines.push(Line::from(format!("verdict: {}", shown(&state.verdict))));
        lines.push(Line::from(format!("receipt: {}", shown(&state.receipt))));
        lines.push(Line::from(format!("risk:    {}", shown(&state.risk))));
        lines.push(Line::from(format!(
            "gate:    {}",
            state.gate.as_deref().unwrap_or(GATE_AWAITING_HUMAN)
        )));
    }

    // The current Pi is presumably an disabled option: the reason is visible, but it cannot be chosen.
    // `dim` + `crossed out` Distinguishes a line from an available action.
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        format!("[ Real Pi: unavailable ] {REAL_PI_REASON}"),
        Style::default()
            .add_modifier(Modifier::DIM)
            .add_modifier(Modifier::CROSSED_OUT),
    )));

    lines
}

/// Value of the field or explicit dash: `None` Printed as «—», not as empty
/// Line to «no data» cannot be read as an empty value.
fn shown(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or("—")
}

/// Entrance point of the subcommand `stellwerk tui <task.toml>`. Holds the terminal and loop
/// events — therefore `render` separated from them.
pub fn run_tui(task_file: &Path) -> Result<(), String> {
    let state = State {
        task_file: task_file.to_path_buf(),
        agent: agent_path()?,
        phase: Phase::Ready,
        verdict: None,
        receipt: None,
        risk: None,
        gate: None,
    };

    let mut terminal = enter()?;
    let result = loop_until_quit(&mut terminal, &state);
    let restored = leave(&mut terminal);
    result.and(restored)
}

/// The same Pi that launches `run`: `PI_BIN`, then `$HOME/.pi/agent/bin/pi`.
/// Here the path is only shown; the run is by `START`Absence of Pi is named
/// `MissingEngine` , not a fixture.
fn agent_path() -> Result<PathBuf, String> {
    crate::pi_program()
}

/// Entering alternate screen and raw mode. A break on the half-way point rolls back already
/// done: otherwise the terminal would remain in raw mode without a screen.
pub(crate) fn enter() -> Result<Terminal<CrosstermBackend<Stdout>>, String> {
    enable_raw_mode().map_err(|e| format!("enable raw mode: {e}"))?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen).map_err(|e| {
        let _ = disable_raw_mode();
        format!("enter alternate screen: {e}")
    })?;
    Terminal::new(CrosstermBackend::new(stdout)).map_err(|e| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        format!("terminal: {e}")
    })
}

/// Exiting raw mode and alternate screen. The return of the terminal is a separate result:
/// The failure must be visible, not lost along with the success of the cycle.
pub(crate) fn leave(terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> Result<(), String> {
    disable_raw_mode().map_err(|e| format!("disable raw mode: {e}"))?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)
        .map_err(|e| format!("leave alternate screen: {e}"))
}

/// Event cycle: draw the state and wait for actions (`Enter` / `q`/`Esc`).
/// Enter starts a run of the existing path through `run_task`.
fn loop_until_quit(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    state: &State,
) -> Result<(), String> {
    let state = std::sync::Arc::new(std::sync::Mutex::new(state.clone()));
    let task_file = state.lock().unwrap().task_file.clone();
    loop {
        let guard = state.lock().unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                frame.render_widget(Paragraph::new(render(&guard)), area);
            })
            .map_err(|e| format!("draw: {e}"))?;
        drop(guard);

        // Timeout, not blocking read: the screen survives the absence of presses and
        // does not die in waiting for input.
        if !event::poll(Duration::from_millis(250)).map_err(|e| format!("poll: {e}"))? {
            continue;
        }
        if let Event::Key(key) = event::read().map_err(|e| format!("read: {e}"))? {
            if key.kind == KeyEventKind::Press {
                if key.code == KeyCode::Enter {
                    let arc = state.clone();
                    return loop_handle_enter(task_file.clone(), arc);
                }
                if is_quit(&key) {
                    return Ok(());
                }
            }
        }
    }
}

/// Handling of Enter: starts `run_task` (the same path as `Commands::Run`),
/// reads `RunResult` and updates state.
fn loop_handle_enter(
    task_file: PathBuf,
    state: std::sync::Arc<std::sync::Mutex<State>>,
) -> Result<(), String> {
    let result = crate::run_task(&task_file)?;
    let mut guard = state.lock().unwrap();
    guard.phase = Phase::Started;
    guard.verdict = Some(result.verdict);
    guard.receipt = Some(result.receipt_id);
    guard.risk = Some(result.risk);
    guard.gate = Some(result.gate);
    Ok(())
}

/// `q` or `Esc` complete the display. Releases and repeats are not counted on pressing:
/// reaction on `Release` would look like a double trigger.
fn is_quit(key: &KeyEvent) -> bool {
    key.kind == KeyEventKind::Press && matches!(key.code, KeyCode::Char('q') | KeyCode::Esc)
}
