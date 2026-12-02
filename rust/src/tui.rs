//! Ratatui + Crossterm Noir Terminal UI for Ibex.

use crate::agent::{Agent, AgentEvent};
use crate::code::{find_symbols, incremental_index, read_index, workspace_hash};
use crate::config::{resolve_repos, save_config, split_model, IbexConfig};
use crate::constants::VERSION;
use crate::llm::{ChatClient, MessageContent};
use crate::pricing::{cost_usd, fmt_usd};
use crate::providers::{Credential, ProviderRegistry};
use crate::session::{list_sessions, search_sessions, summarize, Session};
use crate::tools::{unified_diff, Todo, ToolKit};
use crate::window::context_pct;
use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, List, ListItem, Paragraph, Wrap},
    Terminal,
};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

const ACCENT: Color = Color::Rgb(168, 85, 247); // #a855f7
const DIM: Color = Color::Rgb(124, 131, 144);
const GREEN: Color = Color::Rgb(74, 222, 128);
const RED: Color = Color::Rgb(248, 113, 113);
const YELL: Color = Color::Rgb(250, 204, 21);
const BG_DEEP: Color = Color::Rgb(9, 12, 16);
const BG_PANEL: Color = Color::Rgb(28, 30, 38);
const BORDER_COL: Color = Color::Rgb(55, 58, 72);

const SPINNER: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

const SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/help", "Show all commands and keybindings"),
    ("/model", "Switch active model (e.g. /model sonnet)"),
    ("/models", "List models (/models --live to fetch remote)"),
    ("/providers", "List 183+ providers and auth status"),
    ("/auth", "Store API key: /auth <provider> <key>"),
    ("/new", "Start a fresh session"),
    ("/clear", "Clear the transcript viewport"),
    ("/compact", "Summarize older turns to free context"),
    ("/sessions", "List recent saved sessions"),
    ("/resume", "Resume a session by id"),
    ("/fork", "Branch current conversation into a fork"),
    ("/undo", "Revert last turn's file edits"),
    ("/diff", "Show session file diffs"),
    ("/index", "Build multi-repo code intelligence index"),
    ("/find", "Search ranked symbols across workspace"),
    ("/cost", "Show token usage and USD cost"),
    ("/status", "Show workspace, model, and session status"),
    ("/search", "Search saved session transcripts"),
    ("/tasks", "Show background bash tasks"),
    ("/doctor", "Run 8-point system health check"),
    ("/quit", "Exit Ibex"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Default,
    AcceptEdits,
    Plan,
    Bypass,
}

impl Mode {
    fn next(self) -> Self {
        match self {
            Mode::Default => Mode::AcceptEdits,
            Mode::AcceptEdits => Mode::Plan,
            Mode::Plan => Mode::Bypass,
            Mode::Bypass => Mode::Default,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Mode::Default => "ask before edits",
            Mode::AcceptEdits => ">> accept edits",
            Mode::Plan => "|| plan mode",
            Mode::Bypass => "GOAT MODE (unchained)",
        }
    }
    fn color(self) -> Color {
        match self {
            Mode::Default => DIM,
            Mode::AcceptEdits | Mode::Plan => ACCENT,
            Mode::Bypass => YELL,
        }
    }
}

struct PermPrompt {
    tool: String,
    detail: String,
    sel: usize,
    reply: oneshot::Sender<bool>,
}

struct AppState {
    cfg: IbexConfig,
    registry: ProviderRegistry,
    session: Session,
    tools: Arc<ToolKit>,
    mode: Mode,
    input: String,
    history: Vec<String>,
    hist_idx: Option<usize>,
    transcript: Vec<Line<'static>>,
    stream_buf: String,
    think_buf: String,
    busy: bool,
    think_start: Option<Instant>,
    scroll_offset: u16,
    auto_scroll: bool,
    last_prompt_tokens: u64,
    todos: Vec<Todo>,
    palette_open: bool,
    palette_query: String,
    palette_sel: usize,
    comp_open: bool,
    comp_sel: usize,
    perm: Option<PermPrompt>,
    last_ctrl_c: Option<Instant>,
    git_branch: Option<String>,
    should_quit: bool,
}

fn detect_git_branch(cwd: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(cwd)
        .output()
        .ok()?;
    if out.status.success() {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

fn push_welcome(lines: &mut Vec<Line<'static>>, cfg: &IbexConfig, cwd: &Path, branch: Option<&str>) {
    let mark = [
        "  ███            ███",
        "  ███▄          ▄███",
        "  ▀███▄ ▄▄▄▄▄▄ ▄███▀",
        "    ▀████▀▀▀▀████▀  ",
        "   ▄▄████▄  ▄████▄▄ ",
        "     ██▀▀▀  ▀▀▀██   ",
        "     ▀██▄ ▀▀ ▄██▀   ",
        "       ▀██████▀     ",
        "          ▄▀▄       ",
    ];
    let info = [
        Line::from(vec![
            Span::styled("ibex", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(format!("  v{VERSION} (Rust)  ·  minimal, autonomous, unchained"), Style::default().fg(DIM)),
        ]),
        Line::from(vec![
            Span::styled("model  ", Style::default().fg(DIM)),
            Span::styled(cfg.model.clone(), Style::default().fg(GREEN)),
        ]),
        Line::from(vec![
            Span::styled("path   ", Style::default().fg(DIM)),
            Span::raw(cwd.display().to_string()),
            Span::styled(
                branch.map(|b| format!("  ({b})")).unwrap_or_default(),
                Style::default().fg(ACCENT),
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "183+ providers · native Claude/OpenAI/Gemini · multi-repo · IDE",
            Style::default().fg(DIM),
        )),
        Line::from(Span::styled(
            "/help  /models --live  /index  /find  /fork  /undo  /doctor",
            Style::default().fg(DIM),
        )),
        Line::from(vec![
            Span::styled("ctrl+p", Style::default().fg(ACCENT)),
            Span::styled(" palette  ", Style::default().fg(DIM)),
            Span::styled("shift+tab", Style::default().fg(ACCENT)),
            Span::styled(" mode  ", Style::default().fg(DIM)),
            Span::styled("pgup/pgdn", Style::default().fg(ACCENT)),
            Span::styled(" scroll  ", Style::default().fg(DIM)),
            Span::styled("esc", Style::default().fg(ACCENT)),
            Span::styled(" interrupt", Style::default().fg(DIM)),
        ]),
    ];

    lines.push(Line::from(""));
    for i in 0..mark.len() {
        let mut spans = vec![Span::styled(mark[i], Style::default().fg(ACCENT))];
        if let Some(inf) = info.get(i) {
            spans.push(Span::raw("    "));
            spans.extend(inf.spans.clone());
        }
        lines.push(Line::from(spans));
    }
    lines.push(Line::from(""));
}

fn render_markdown_lines(text: &str) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut in_code = false;
    let kw_re = regex::Regex::new(
        r#"\b(fn|pub|struct|enum|impl|trait|use|mod|let|mut|const|async|await|return|if|else|for|while|match|import|export|from|function|def|class|true|false|None|Some|Ok|Err)\b"#,
    )
    .unwrap();

    for raw in text.lines() {
        if let Some(lang) = raw.strip_prefix("```") {
            if !in_code {
                in_code = true;
                let tag = if lang.trim().is_empty() { "code" } else { lang.trim() };
                out.push(Line::from(Span::styled(
                    format!("  ┌─ {tag} ──────────"),
                    Style::default().fg(ACCENT),
                )));
            } else {
                in_code = false;
                out.push(Line::from(Span::styled(
                    "  └────────────────",
                    Style::default().fg(DIM),
                )));
            }
            continue;
        }
        if in_code {
            let trimmed = raw.trim_start();
            if trimmed.starts_with("//") || trimmed.starts_with('#') {
                out.push(Line::from(vec![
                    Span::styled("  │ ", Style::default().fg(DIM)),
                    Span::styled(raw.to_string(), Style::default().fg(DIM)),
                ]));
            } else {
                let mut spans = vec![Span::styled("  │ ", Style::default().fg(DIM))];
                let mut last = 0;
                for m in kw_re.find_iter(raw) {
                    if m.start() > last {
                        spans.push(Span::raw(raw[last..m.start()].to_string()));
                    }
                    spans.push(Span::styled(
                        m.as_str().to_string(),
                        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                    ));
                    last = m.end();
                }
                if last < raw.len() {
                    spans.push(Span::raw(raw[last..].to_string()));
                }
                out.push(Line::from(spans));
            }
            continue;
        }
        if raw.starts_with("# ") || raw.starts_with("## ") || raw.starts_with("### ") {
            let clean = raw.trim_start_matches('#').trim();
            out.push(Line::from(Span::styled(
                clean.to_string(),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            )));
            continue;
        }
        if let Some(q) = raw.strip_prefix("> ") {
            out.push(Line::from(vec![
                Span::styled("▎ ", Style::default().fg(ACCENT)),
                Span::styled(q.to_string(), Style::default().fg(DIM)),
            ]));
            continue;
        }
        if let Some(b) = raw.strip_prefix("- ").or_else(|| raw.strip_prefix("* ")) {
            out.push(Line::from(vec![
                Span::styled("• ", Style::default().fg(ACCENT)),
                Span::raw(b.to_string()),
            ]));
            continue;
        }
        out.push(Line::from(raw.to_string()));
    }
    out
}

pub async fn run_tui(cfg: IbexConfig, resume: Option<String>) -> anyhow::Result<()> {
    let cwd = std::env::current_dir()?;
    let registry = ProviderRegistry::new(&cfg.endpoints);
    let session = match resume {
        Some(id) => Session::load_by_id(&id).unwrap_or_else(|_| Session::new(&cwd, &cfg.model)),
        None => Session::new(&cwd, &cfg.model),
    };
    let mut tk = ToolKit::new(cwd.clone(), resolve_repos(&cfg.repos, &cwd));
    tk.auto_approve = cfg.auto_approve;
    tk.goat = cfg.auto_approve;
    tk.rules = Some(cfg.permissions.clone());
    tk.hooks = Some(cfg.hooks.clone());
    tk.session_id = session.id.clone();

    let (perm_req_tx, mut perm_req_rx) = mpsc::channel::<PermPrompt>(16);
    tk.permission = Some(Arc::new(move |tool, args| {
        let tx = perm_req_tx.clone();
        Box::pin(async move {
            let detail = args
                .get("command")
                .or_else(|| args.get("path"))
                .or_else(|| args.get("url"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| args.to_string());
            let (rtx, rrx) = oneshot::channel();
            if tx
                .send(PermPrompt {
                    tool,
                    detail: detail.chars().take(180).collect(),
                    sel: 0,
                    reply: rtx,
                })
                .await
                .is_err()
            {
                return false;
            }
            rrx.await.unwrap_or(false)
        })
    }));

    let branch = detect_git_branch(&cwd);
    let mut transcript = Vec::new();
    push_welcome(&mut transcript, &cfg, &cwd, branch.as_deref());
    if registry.resolve_credential(&cfg.provider, &cfg.endpoints).is_none() {
        transcript.push(Line::from(Span::styled(
            format!(
                "  ! No credential for '{}' — run `/auth {} <KEY>` or `/model flash`",
                cfg.provider, cfg.provider
            ),
            Style::default().fg(YELL),
        )));
        transcript.push(Line::from(""));
    }

    let mut state = AppState {
        mode: if cfg.auto_approve { Mode::Bypass } else { Mode::Default },
        cfg,
        registry,
        session,
        tools: Arc::new(tk),
        input: String::new(),
        history: Vec::new(),
        hist_idx: None,
        transcript,
        stream_buf: String::new(),
        think_buf: String::new(),
        busy: false,
        think_start: None,
        scroll_offset: 0,
        auto_scroll: true,
        last_prompt_tokens: 0,
        todos: Vec::new(),
        palette_open: false,
        palette_query: String::new(),
        palette_sel: 0,
        comp_open: false,
        comp_sel: 0,
        perm: None,
        last_ctrl_c: None,
        git_branch: branch,
        should_quit: false,
    };

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let (ev_tx, mut ev_rx) = mpsc::channel::<AgentEvent>(128);
    let (sess_tx, mut sess_rx) = mpsc::channel::<Session>(4);
    let mut active_task: Option<tokio::task::JoinHandle<()>> = None;
    let session_rules = Arc::new(Mutex::new(Vec::<String>::new()));

    let res = loop {
        while let Ok(p) = perm_req_rx.try_recv() {
            state.perm = Some(p);
        }
        while let Ok(updated_sess) = sess_rx.try_recv() {
            state.session = updated_sess;
            state.busy = false;
            state.think_start = None;
        }
        while let Ok(ev) = ev_rx.try_recv() {
            match ev {
                AgentEvent::Text(t) => state.stream_buf.push_str(&t),
                AgentEvent::Thinking(t) => {
                    state.think_buf.push_str(&t);
                }
                AgentEvent::ToolStart { tool, args, .. } => {
                    if !state.stream_buf.trim().is_empty() {
                        let flushed = std::mem::take(&mut state.stream_buf);
                        state.transcript.extend(render_markdown_lines(&flushed));
                    }
                    let brief = args
                        .get("path")
                        .or_else(|| args.get("command"))
                        .or_else(|| args.get("query"))
                        .or_else(|| args.get("pattern"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .chars()
                        .take(100)
                        .collect::<String>();
                    state.transcript.push(Line::from(vec![
                        Span::styled("● ", Style::default().fg(ACCENT)),
                        Span::styled(tool, Style::default().add_modifier(Modifier::BOLD)),
                        Span::styled(format!(" {brief}"), Style::default().fg(DIM)),
                    ]));
                }
                AgentEvent::ToolEnd {
                    tool,
                    result,
                    ok,
                    duration_ms,
                    ..
                } => {
                    let first = result.lines().next().unwrap_or("").chars().take(120).collect::<String>();
                    let dur = if duration_ms >= 100 {
                        format!(" · {:.1}s", (duration_ms as f64) / 1000.0)
                    } else {
                        String::new()
                    };
                    state.transcript.push(Line::from(vec![
                        Span::styled(
                            if ok { "  ⎿ completed" } else { "  ⎿ failed" },
                            Style::default().fg(if ok { GREEN } else { RED }),
                        ),
                        Span::styled(format!("  {first}{dur}"), Style::default().fg(DIM)),
                    ]));
                    if ok && matches!(tool.as_str(), "edit" | "write" | "multiedit") {
                        if let Some(snap) = state.tools.last_snap() {
                            for dl in unified_diff(&snap.before, &snap.after).into_iter().take(10) {
                                let col = if dl.starts_with('+') {
                                    GREEN
                                } else if dl.starts_with('-') {
                                    RED
                                } else {
                                    DIM
                                };
                                state.transcript.push(Line::from(Span::styled(
                                    format!("    {dl}"),
                                    Style::default().fg(col),
                                )));
                            }
                        }
                    }
                }
                AgentEvent::TodoUpdate => {
                    state.todos = state.tools.plan();
                }
                AgentEvent::Usage {
                    prompt,
                    cache_read,
                    cache_write,
                    ..
                } => {
                    state.last_prompt_tokens = prompt + cache_read + cache_write;
                }
                AgentEvent::Retry { attempt, wait_ms, reason } => {
                    state.transcript.push(Line::from(Span::styled(
                        format!("  ↻ retry #{attempt} in {:.1}s — {reason}", wait_ms as f64 / 1000.0),
                        Style::default().fg(YELL),
                    )));
                }
                AgentEvent::Fallback { from, to, reason } => {
                    state.transcript.push(Line::from(Span::styled(
                        format!("  ⇢ failover {from} -> {to} ({reason})"),
                        Style::default().fg(YELL),
                    )));
                    state.cfg.model = to;
                    split_model(&mut state.cfg);
                    let _ = save_config(&state.cfg);
                }
                AgentEvent::Error(e) => {
                    if !state.stream_buf.trim().is_empty() {
                        let flushed = std::mem::take(&mut state.stream_buf);
                        state.transcript.extend(render_markdown_lines(&flushed));
                    }
                    state.transcript.push(Line::from(Span::styled(
                        format!("✗ {e}"),
                        Style::default().fg(RED),
                    )));
                    state.busy = false;
                    state.think_start = None;
                }
                AgentEvent::Done => {
                    if !state.stream_buf.trim().is_empty() {
                        let flushed = std::mem::take(&mut state.stream_buf);
                        state.transcript.extend(render_markdown_lines(&flushed));
                    }
                    state.transcript.push(Line::from(""));
                    state.busy = false;
                    state.think_start = None;
                }
            }
        }

        if let Err(e) = terminal.draw(|f| draw_ui(f, &mut state)) {
            break Err(anyhow::Error::from(e));
        }
        if state.should_quit {
            break Ok(());
        }

        if event::poll(Duration::from_millis(40))? {
            if let Event::Key(key) = event::read()? {
                handle_key(
                    key,
                    &mut state,
                    &ev_tx,
                    &sess_tx,
                    &mut active_task,
                    &session_rules,
                )
                .await;
            }
        }
    };

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    let _ = state.session.save();
    res
}

fn draw_ui(f: &mut ratatui::Frame, state: &mut AppState) {
    let area = f.area();
    f.render_widget(Block::default().style(Style::default().bg(BG_DEEP)), area);

    let comp_matches = active_completions(&state.input);
    let comp_height = if state.comp_open && !comp_matches.is_empty() {
        (comp_matches.len().min(6) + 2) as u16
    } else {
        0
    };
    let todo_height = if state.todos.is_empty() {
        0
    } else {
        (state.todos.len().min(4) + 1) as u16
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(5),
            Constraint::Length(todo_height),
            Constraint::Length(comp_height),
            Constraint::Length(3),
            Constraint::Length(2),
        ])
        .split(area);

    // 1. Transcript + live stream
    let mut display_lines = state.transcript.clone();
    if state.busy {
        let elapsed_ms = state.think_start.map(|t| t.elapsed().as_millis()).unwrap_or(0);
        let frame = SPINNER[((elapsed_ms / 100) as usize) % SPINNER.len()];
        display_lines.push(Line::from(vec![
            Span::styled(format!("{frame} Thinking… "), Style::default().fg(ACCENT)),
            Span::styled(format!("{:.1}s", elapsed_ms as f64 / 1000.0), Style::default().fg(DIM)),
        ]));
        if !state.stream_buf.is_empty() {
            display_lines.extend(render_markdown_lines(&state.stream_buf));
        }
    }

    let total_rows = display_lines.len() as u16;
    let view_h = chunks[0].height;
    let max_scroll = total_rows.saturating_sub(view_h);
    if state.auto_scroll {
        state.scroll_offset = max_scroll;
    } else {
        state.scroll_offset = state.scroll_offset.min(max_scroll);
    }

    let para = Paragraph::new(display_lines)
        .wrap(Wrap { trim: false })
        .scroll((state.scroll_offset, 0));
    f.render_widget(para, chunks[0]);

    // 2. Plan checklist
    if !state.todos.is_empty() {
        let todo_lines: Vec<Line> = state
            .todos
            .iter()
            .take(4)
            .map(|t| {
                let (sym, col) = match t.status.as_str() {
                    "completed" => ("✔", GREEN),
                    "in_progress" => ("▸", ACCENT),
                    _ => ("○", DIM),
                };
                let label = if t.status == "in_progress" {
                    &t.active_form
                } else {
                    &t.content
                };
                Line::from(vec![
                    Span::styled(format!("  {sym} "), Style::default().fg(col)),
                    Span::styled(label.clone(), Style::default().fg(if t.status == "completed" { DIM } else { Color::White })),
                ])
            })
            .collect();
        f.render_widget(Paragraph::new(todo_lines), chunks[1]);
    }

    // 3. Completion popup
    if comp_height > 0 {
        let items: Vec<ListItem> = comp_matches
            .iter()
            .take(6)
            .enumerate()
            .map(|(i, (label, desc))| {
                let sel = i == state.comp_sel;
                let style = if sel {
                    Style::default().bg(BG_PANEL).fg(ACCENT).add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                ListItem::new(Line::from(vec![
                    Span::styled(format!(" {label:<16}"), style),
                    Span::styled(format!(" {desc}"), Style::default().fg(DIM)),
                ]))
            })
            .collect();
        let list = List::new(items).block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_COL))
                .style(Style::default().bg(BG_DEEP)),
        );
        f.render_widget(list, chunks[2]);
    }

    // 4. Input box
    let border_col = if state.busy { ACCENT } else { Color::Rgb(109, 40, 217) };
    let input_line = if state.input.is_empty() {
        Line::from(vec![
            Span::styled("❯ ", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled("help me build… (/ for commands, @ for files)", Style::default().fg(DIM)),
        ])
    } else {
        Line::from(vec![
            Span::styled("❯ ", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::raw(state.input.clone()),
        ])
    };
    let input_box = Paragraph::new(input_line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border_col))
            .style(Style::default().bg(Color::Rgb(0, 15, 8))),
    );
    f.render_widget(input_box, chunks[3]);

    // 5. Status footer with visual context meter bar
    let mut ctx_span = Span::raw("");
    if let Some(pct) = context_pct(&state.cfg.model_id, state.last_prompt_tokens, state.cfg.context_window) {
        let clamped = pct.clamp(0.0, 1.0);
        let filled = (clamped * 8.0).round() as usize;
        let bar = format!("[{}{}] {}%", "█".repeat(filled), "░".repeat(8 - filled), (clamped * 100.0).round() as u64);
        let col = if clamped > 0.9 { RED } else if clamped > 0.7 { YELL } else { GREEN };
        ctx_span = Span::styled(format!("  ·  {bar}"), Style::default().fg(col));
    }
    let cost_span = cost_usd(&state.cfg.model, &state.session.usage)
        .filter(|&u| u > 0.0)
        .map(|u| Span::styled(format!("  ·  {}", fmt_usd(u)), Style::default().fg(GREEN)))
        .unwrap_or_else(|| Span::raw(""));

    let footer = vec![
        Line::from(vec![
            Span::styled(format!(" {}", state.mode.label()), Style::default().fg(state.mode.color())),
            Span::styled("  ·  ", Style::default().fg(DIM)),
            Span::styled(state.cfg.model.clone(), Style::default().fg(ACCENT)),
            ctx_span,
            cost_span,
        ]),
        Line::from(vec![
            Span::styled(" /help", Style::default().fg(ACCENT)),
            Span::styled(" · ctrl+p palette · shift+tab mode · /undo · /quit", Style::default().fg(DIM)),
        ]),
    ];
    f.render_widget(Paragraph::new(footer), chunks[4]);

    // Overlays: Command Palette or Permission Dialog
    if state.palette_open {
        draw_palette(f, area, state);
    } else if let Some(perm) = &state.perm {
        draw_perm(f, area, perm);
    }
}

fn draw_palette(f: &mut ratatui::Frame, area: Rect, state: &AppState) {
    let w = area.width.min(64);
    let h = area.height.min(14);
    let rect = Rect::new(
        (area.width.saturating_sub(w)) / 2,
        (area.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    f.render_widget(Clear, rect);
    let q = state.palette_query.to_lowercase();
    let matches: Vec<_> = SLASH_COMMANDS
        .iter()
        .filter(|(c, d)| q.is_empty() || c.contains(&q) || d.to_lowercase().contains(&q))
        .collect();
    let items: Vec<ListItem> = matches
        .iter()
        .enumerate()
        .map(|(i, (c, d))| {
            let sel = i == state.palette_sel;
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{:<15}", c),
                    if sel {
                        Style::default().fg(ACCENT).bg(BG_PANEL).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::White)
                    },
                ),
                Span::styled(format!(" {d}"), Style::default().fg(DIM)),
            ]))
        })
        .collect();
    let title = format!(" Command Palette [{}] ", state.palette_query);
    let list = List::new(items).block(
        Block::default()
            .title(title)
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(ACCENT))
            .style(Style::default().bg(BG_PANEL)),
    );
    f.render_widget(list, rect);
}

fn draw_perm(f: &mut ratatui::Frame, area: Rect, perm: &PermPrompt) {
    let w = area.width.min(68);
    let h = 9u16.min(area.height);
    let rect = Rect::new(
        (area.width.saturating_sub(w)) / 2,
        (area.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    f.render_widget(Clear, rect);
    let opts = [
        "1. Yes",
        "2. Yes, and always allow this session",
        "3. No",
    ];
    let mut lines = vec![
        Line::from(vec![
            Span::styled("● ", Style::default().fg(ACCENT)),
            Span::styled(format!("{} — allow?", perm.tool), Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(Span::styled(format!("  {}", perm.detail), Style::default().fg(DIM))),
        Line::from(""),
    ];
    for (i, o) in opts.iter().enumerate() {
        let sel = i == perm.sel;
        lines.push(Line::from(vec![
            Span::styled(if sel { "❯ " } else { "  " }, Style::default().fg(ACCENT)),
            Span::styled(*o, if sel { Style::default().add_modifier(Modifier::BOLD) } else { Style::default() }),
        ]));
    }
    lines.push(Line::from(Span::styled(
        "  [y/a/n or 1-3] · enter confirm · esc cancel",
        Style::default().fg(DIM),
    )));
    let box_w = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(ACCENT))
            .style(Style::default().bg(BG_PANEL)),
    );
    f.render_widget(box_w, rect);
}

fn active_completions(input: &str) -> Vec<(&'static str, &'static str)> {
    if input.starts_with('/') && !input.contains(' ') {
        SLASH_COMMANDS
            .iter()
            .copied()
            .filter(|(c, _)| c.starts_with(input))
            .collect()
    } else {
        Vec::new()
    }
}

async fn handle_key(
    key: KeyEvent,
    state: &mut AppState,
    ev_tx: &mpsc::Sender<AgentEvent>,
    sess_tx: &mpsc::Sender<Session>,
    active_task: &mut Option<tokio::task::JoinHandle<()>>,
    session_rules: &Arc<Mutex<Vec<String>>>,
) {
    if let Some(mut perm) = state.perm.take() {
        let choice = match key.code {
            KeyCode::Up => {
                perm.sel = (perm.sel + 2) % 3;
                state.perm = Some(perm);
                return;
            }
            KeyCode::Down => {
                perm.sel = (perm.sel + 1) % 3;
                state.perm = Some(perm);
                return;
            }
            KeyCode::Enter => perm.sel,
            KeyCode::Char('1') | KeyCode::Char('y') | KeyCode::Char('Y') => 0,
            KeyCode::Char('2') | KeyCode::Char('a') | KeyCode::Char('A') => 1,
            KeyCode::Esc | KeyCode::Char('3') | KeyCode::Char('n') | KeyCode::Char('N') => 2,
            _ => {
                state.perm = Some(perm);
                return;
            }
        };
        if choice == 1 {
            session_rules.lock().unwrap().push(perm.tool.clone());
        }
        let _ = perm.reply.send(choice < 2);
        return;
    }

    if state.palette_open {
        match key.code {
            KeyCode::Esc => state.palette_open = false,
            KeyCode::Up => state.palette_sel = state.palette_sel.saturating_sub(1),
            KeyCode::Down => state.palette_sel += 1,
            KeyCode::Backspace => {
                state.palette_query.pop();
                state.palette_sel = 0;
            }
            KeyCode::Enter => {
                let q = state.palette_query.to_lowercase();
                let matches: Vec<_> = SLASH_COMMANDS
                    .iter()
                    .filter(|(c, d)| q.is_empty() || c.contains(&q) || d.to_lowercase().contains(&q))
                    .collect();
                if let Some((cmd, _)) = matches.get(state.palette_sel) {
                    let cmd_str = (*cmd).to_string();
                    state.palette_open = false;
                    run_slash_or_prompt(cmd_str, state, ev_tx, sess_tx, active_task).await;
                } else {
                    state.palette_open = false;
                }
            }
            KeyCode::Char(c) => {
                state.palette_query.push(c);
                state.palette_sel = 0;
            }
            _ => {}
        }
        return;
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        if state.busy {
            if let Some(h) = active_task.take() {
                h.abort();
            }
            state.busy = false;
            state.think_start = None;
            state.transcript.push(Line::from(Span::styled("⚠ interrupted", Style::default().fg(RED))));
            return;
        }
        if state.last_ctrl_c.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            state.should_quit = true;
            return;
        }
        state.last_ctrl_c = Some(Instant::now());
        state.transcript.push(Line::from(Span::styled(
            "  press ctrl+c again to exit · or /quit",
            Style::default().fg(DIM),
        )));
        return;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('p') {
        state.palette_open = true;
        state.palette_query.clear();
        state.palette_sel = 0;
        return;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('o')
        || key.code == KeyCode::BackTab
    {
        state.mode = state.mode.next();
        state.transcript.push(Line::from(Span::styled(
            format!("  mode -> {}", state.mode.label()),
            Style::default().fg(state.mode.color()),
        )));
        return;
    }
    if key.code == KeyCode::Esc && state.busy {
        if let Some(h) = active_task.take() {
            h.abort();
        }
        state.busy = false;
        state.think_start = None;
        state.transcript.push(Line::from(Span::styled("⚠ interrupted", Style::default().fg(RED))));
        return;
    }
    if key.code == KeyCode::PageUp {
        state.auto_scroll = false;
        state.scroll_offset = state.scroll_offset.saturating_sub(8);
        return;
    }
    if key.code == KeyCode::PageDown {
        state.scroll_offset = state.scroll_offset.saturating_add(8);
        return;
    }

    match key.code {
        KeyCode::Up => {
            if state.comp_open {
                state.comp_sel = state.comp_sel.saturating_sub(1);
            } else if !state.history.is_empty() {
                let idx = match state.hist_idx {
                    None => state.history.len() - 1,
                    Some(i) => i.saturating_sub(1),
                };
                state.hist_idx = Some(idx);
                state.input = state.history[idx].clone();
            }
        }
        KeyCode::Down => {
            if state.comp_open {
                state.comp_sel += 1;
            } else if let Some(i) = state.hist_idx {
                if i + 1 >= state.history.len() {
                    state.hist_idx = None;
                    state.input.clear();
                } else {
                    state.hist_idx = Some(i + 1);
                    state.input = state.history[i + 1].clone();
                }
            }
        }
        KeyCode::Tab => {
            let comps = active_completions(&state.input);
            if let Some((cmd, _)) = comps.get(state.comp_sel) {
                state.input = format!("{cmd} ");
                state.comp_open = false;
            }
        }
        KeyCode::Backspace => {
            state.input.pop();
            state.comp_open = state.input.starts_with('/') && !state.input.contains(' ');
            state.comp_sel = 0;
        }
        KeyCode::Enter => {
            let comps = active_completions(&state.input);
            if state.comp_open && !comps.is_empty() {
                if let Some((cmd, _)) = comps.get(state.comp_sel) {
                    if state.input.trim() != *cmd {
                        state.input = format!("{cmd} ");
                        state.comp_open = false;
                        return;
                    }
                }
            }
            let raw = std::mem::take(&mut state.input);
            state.comp_open = false;
            state.hist_idx = None;
            let trimmed = raw.trim().to_string();
            if trimmed.is_empty() {
                return;
            }
            state.history.push(trimmed.clone());
            state.auto_scroll = true;
            run_slash_or_prompt(trimmed, state, ev_tx, sess_tx, active_task).await;
        }
        KeyCode::Char(c) => {
            state.input.push(c);
            state.comp_open = state.input.starts_with('/') && !state.input.contains(' ');
            state.comp_sel = 0;
        }
        _ => {}
    }
}

async fn run_slash_or_prompt(
    text: String,
    state: &mut AppState,
    ev_tx: &mpsc::Sender<AgentEvent>,
    sess_tx: &mpsc::Sender<Session>,
    active_task: &mut Option<tokio::task::JoinHandle<()>>,
) {
    state.transcript.push(Line::from(vec![
        Span::styled("❯ ", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::raw(text.clone()),
    ]));

    if let Some(cmd) = text.strip_prefix('!') {
        let res = state
            .tools
            .dispatch("bash", &serde_json::json!({"command": cmd.trim()}))
            .await;
        for l in res.output.lines().take(30) {
            state.transcript.push(Line::from(Span::styled(
                format!("  {l}"),
                Style::default().fg(if res.ok { GREEN } else { RED }),
            )));
        }
        return;
    }

    if text.starts_with('/') {
        let mut parts = text.split_whitespace();
        let cmd = parts.next().unwrap_or("");
        let rest: Vec<&str> = parts.collect();
        match cmd {
            "/quit" | "/exit" => state.should_quit = true,
            "/clear" => {
                state.transcript.clear();
                push_welcome(&mut state.transcript, &state.cfg, &state.tools.root, state.git_branch.as_deref());
            }
            "/help" => {
                for (c, d) in SLASH_COMMANDS {
                    state.transcript.push(Line::from(vec![
                        Span::styled(format!("  {c:<14}"), Style::default().fg(ACCENT)),
                        Span::styled((*d).to_string(), Style::default().fg(DIM)),
                    ]));
                }
            }
            "/model" => {
                if let Some(m) = rest.first() {
                    state.cfg.model = (*m).to_string();
                    split_model(&mut state.cfg);
                    let _ = save_config(&state.cfg);
                    state.session.model = state.cfg.model.clone();
                    state.transcript.push(Line::from(Span::styled(
                        format!("✓ model -> {}", state.cfg.model),
                        Style::default().fg(GREEN),
                    )));
                } else {
                    state.transcript.push(Line::from(format!("current model: {}", state.cfg.model)));
                }
            }
            "/models" => {
                let live = rest.contains(&"--live") || rest.contains(&"fetch");
                let list = if live {
                    state
                        .registry
                        .fetch_live_models(&state.cfg.provider, &state.cfg.endpoints)
                        .await
                        .unwrap_or_else(|_| {
                            state
                                .registry
                                .get(&state.cfg.provider)
                                .map(|p| p.models.clone())
                                .unwrap_or_default()
                        })
                } else {
                    state
                        .registry
                        .get(&state.cfg.provider)
                        .map(|p| p.models.clone())
                        .unwrap_or_default()
                };
                for m in list.iter().take(25) {
                    let full = format!("{}/{}", state.cfg.provider, m);
                    let cur = full == state.cfg.model;
                    state.transcript.push(Line::from(Span::styled(
                        format!("  {} {full}", if cur { "●" } else { " " }),
                        Style::default().fg(if cur { GREEN } else { Color::White }),
                    )));
                }
            }
            "/providers" => {
                for p in state.registry.list_all().into_iter().take(30) {
                    let has = state.registry.resolve_credential(&p.id, &state.cfg.endpoints).is_some();
                    state.transcript.push(Line::from(vec![
                        Span::styled(if has { "✓ " } else { "  " }, Style::default().fg(GREEN)),
                        Span::raw(format!("{:<24} ", p.id)),
                        Span::styled(p.base_url.clone(), Style::default().fg(DIM)),
                    ]));
                }
            }
            "/auth" => {
                if rest.len() >= 2 {
                    let pid = rest[0];
                    let key = rest[1];
                    let _ = state.registry.store.put(
                        pid,
                        Credential {
                            kind: "api_key".into(),
                            api_key: Some(key.to_string()),
                            access_token: None,
                            refresh_token: None,
                            expires_at: 0,
                        },
                    );
                    state.transcript.push(Line::from(Span::styled(
                        format!("✓ saved API key for {pid}"),
                        Style::default().fg(GREEN),
                    )));
                } else {
                    state.transcript.push(Line::from(Span::styled(
                        "usage: /auth <provider> <api_key>",
                        Style::default().fg(DIM),
                    )));
                }
            }
            "/new" => {
                state.session = Session::new(&state.tools.root, &state.cfg.model);
                state.transcript.push(Line::from(Span::styled("✓ started new session", Style::default().fg(GREEN))));
            }
            "/fork" => {
                let name = rest.first().copied();
                state.session = state.session.fork(name);
                let _ = state.session.save();
                state.transcript.push(Line::from(Span::styled(
                    format!("✓ forked session -> {}", state.session.id),
                    Style::default().fg(GREEN),
                )));
            }
            "/undo" => {
                let n = state.tools.undo_checkpoint();
                state.transcript.push(Line::from(Span::styled(
                    format!("✓ reverted {n} file edit(s)"),
                    Style::default().fg(GREEN),
                )));
            }
            "/diff" => {
                let snaps = state.tools.all_snaps();
                if snaps.is_empty() {
                    state.transcript.push(Line::from(Span::styled("no edits in this session", Style::default().fg(DIM))));
                } else {
                    for s in snaps {
                        state.transcript.push(Line::from(Span::styled(
                            format!("  {}", state.tools.display_path(&s.path)),
                            Style::default().fg(ACCENT),
                        )));
                        for dl in unified_diff(&s.before, &s.after).into_iter().take(12) {
                            state.transcript.push(Line::from(format!("    {dl}")));
                        }
                    }
                }
            }
            "/index" => {
                let mut map = state.tools.roots.clone();
                if map.is_empty() {
                    map.insert("root".into(), state.tools.root.clone());
                }
                let sum = incremental_index(&map, rest.contains(&"--force"));
                state.transcript.push(Line::from(Span::styled(
                    format!(
                        "✓ indexed {} file(s), {} symbol(s), {} edge(s) in {}ms",
                        sum.files, sum.symbols, sum.edges, sum.ms
                    ),
                    Style::default().fg(GREEN),
                )));
            }
            "/find" => {
                let q = rest.join(" ");
                let mut map = state.tools.roots.clone();
                if map.is_empty() {
                    map.insert("root".into(), state.tools.root.clone());
                }
                if let Some(idx) = read_index(&workspace_hash(&map)) {
                    for hit in find_symbols(&idx, &q, 12) {
                        state.transcript.push(Line::from(format!(
                            "  {} ({}) — {}:{}",
                            hit.name, hit.kind, hit.file, hit.line
                        )));
                    }
                } else {
                    state.transcript.push(Line::from(Span::styled(
                        "run /index first",
                        Style::default().fg(YELL),
                    )));
                }
            }
            "/compact" => {
                if state.session.messages.len() > 6 {
                    let cut = state.session.messages.len() - 4;
                    state.session.digest = summarize(&state.session.messages[..cut]);
                    state.session.compacted_from = cut;
                    let _ = state.session.save();
                    state.transcript.push(Line::from(Span::styled(
                        format!("✓ compacted {cut} older messages"),
                        Style::default().fg(GREEN),
                    )));
                } else {
                    state.transcript.push(Line::from(Span::styled("nothing older to compact", Style::default().fg(DIM))));
                }
            }
            "/sessions" => {
                for row in list_sessions().into_iter().take(10) {
                    state.transcript.push(Line::from(format!(
                        "  {}  {}  ({})",
                        row.id, row.title, row.model
                    )));
                }
            }
            "/resume" => {
                if let Some(id) = rest.first() {
                    match Session::load_by_id(id) {
                        Ok(s) => {
                            state.session = s;
                            state.transcript.push(Line::from(Span::styled(
                                format!("✓ resumed {id}"),
                                Style::default().fg(GREEN),
                            )));
                        }
                        Err(e) => state.transcript.push(Line::from(Span::styled(
                            format!("✗ {e}"),
                            Style::default().fg(RED),
                        ))),
                    }
                }
            }
            "/search" => {
                let q = rest.join(" ");
                for (row, snip) in search_sessions(&q).into_iter().take(8) {
                    state.transcript.push(Line::from(format!("  {} — {snip}", row.id)));
                }
            }
            "/cost" | "/usage" => {
                let u = &state.session.usage;
                let usd = cost_usd(&state.cfg.model, u).map(fmt_usd).unwrap_or_else(|| "n/a".into());
                state.transcript.push(Line::from(format!(
                    "  tokens: {} in + {} out (cache r/w {}/{}) · cost: {usd}",
                    u.input, u.output, u.cache_read, u.cache_write
                )));
            }
            "/status" => {
                state.transcript.push(Line::from(format!(
                    "  session={} · model={} · mode={}",
                    state.session.id,
                    state.cfg.model,
                    state.mode.label()
                )));
            }
            "/tasks" => {
                for t in state.tools.background_tasks() {
                    state.transcript.push(Line::from(format!("  {} [{}] {}", t.id, t.status, t.cmd)));
                }
            }
            _ => {
                state.transcript.push(Line::from(Span::styled(
                    format!("unknown command: {cmd} (try /help)"),
                    Style::default().fg(RED),
                )));
            }
        }
        return;
    }

    if state.busy {
        state.transcript.push(Line::from(Span::styled(
            "agent is busy — press esc to interrupt",
            Style::default().fg(YELL),
        )));
        return;
    }

    let Some(p) = state.registry.get(&state.cfg.provider) else {
        state.transcript.push(Line::from(Span::styled(
            format!("✗ unknown provider '{}'", state.cfg.provider),
            Style::default().fg(RED),
        )));
        return;
    };
    let Some(cred) = state
        .registry
        .resolve_credential(&state.cfg.provider, &state.cfg.endpoints)
    else {
        state.transcript.push(Line::from(Span::styled(
            format!("✗ no credential for '{}' — run `/auth {} <KEY>`", state.cfg.provider, state.cfg.provider),
            Style::default().fg(RED),
        )));
        return;
    };

    let client: Arc<dyn ChatClient> = Arc::new(crate::llm::HttpChatClient::new(
        p.id.clone(),
        p.format,
        p.base_url.clone(),
        cred.api_key,
        cred.access_token,
    ));

    let mut sess_clone = state.session.clone();
    sess_clone.model = state.cfg.model.clone();
    let mut agent = Agent::new(client, sess_clone, Arc::clone(&state.tools));
    agent.max_tokens = state.cfg.max_tokens;
    agent.temperature = state.cfg.temperature;
    agent.max_steps = state.cfg.max_steps;
    agent.cache = state.cfg.cache_prompts;
    agent.budget_usd = state.cfg.budget_usd;

    state.busy = true;
    state.think_start = Some(Instant::now());
    state.stream_buf.clear();

    let tx = ev_tx.clone();
    let stx = sess_tx.clone();
    *active_task = Some(tokio::spawn(async move {
        agent.run_turn(MessageContent::Text(text), tx).await;
        let _ = stx.send(agent.session).await;
    }));
}
