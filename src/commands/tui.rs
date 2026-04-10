//! `wlt tui` — interactive text user interface.
//!
//! Two-pane layout:
//!   - Left: wallet list with status icon, name, tier, type, chain
//!   - Right: detail panel for the selected wallet
//!   - Bottom: status bar with active filter and key hints
//!
//! Read-only for v1. All mutations go through the existing CLI commands.
//! Press `?` for help, `q` or `esc` to quit.

use std::io;
use std::time::Duration;

use chrono::NaiveDate;
use crossterm::{
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyModifiers,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::{Backend, CrosstermBackend},
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
    Frame, Terminal,
};
use rusqlite::Connection;

// ── Public entry point ─────────────────────────────────────────────

/// Drop guard that restores the terminal regardless of how we exit.
/// Triggered on normal return, error, AND panic, so the user's terminal
/// is never left in raw mode with the alternate screen active.
struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        disable_raw_mode().ok();
        execute!(io::stdout(), LeaveAlternateScreen, DisableMouseCapture).ok();
    }
}

pub fn run() -> Result<(), String> {
    // Load wallets up front
    let conn = crate::util::db()?;
    let wallets = load_wallets(&conn)?;

    if wallets.is_empty() {
        eprintln!("No wallets to display. Run `wlt create` or `wlt register` first.");
        return Ok(());
    }

    // Set up terminal — install the guard BEFORE entering raw mode so
    // the guard's Drop runs even if any subsequent setup step panics.
    enable_raw_mode().map_err(|e| format!("Failed to enable raw mode: {}", e))?;
    let _guard = TerminalGuard;

    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)
        .map_err(|e| format!("Failed to enter alternate screen: {}", e))?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal =
        Terminal::new(backend).map_err(|e| format!("Failed to init terminal: {}", e))?;

    let mut app = App::new(wallets);
    let result = run_app(&mut terminal, &mut app, &conn);

    terminal.show_cursor().ok();
    // _guard drops here, restoring the terminal
    result
}

// ── App state ──────────────────────────────────────────────────────

#[derive(PartialEq, Clone, Copy)]
enum InputMode {
    Normal,
    Filter,
    Note,
    Tag,
    /// Awaiting y/n confirmation for a status change
    Confirm,
}

struct App {
    /// All wallets loaded from the DB.
    wallets: Vec<WalletRow>,
    /// Filtered indices into `wallets` based on the current filter.
    visible: Vec<usize>,
    /// Selected position within `visible`.
    list_state: ListState,
    /// Current filter text. Empty means show everything.
    filter: String,
    /// Current input mode (drives key handling and which modal is shown).
    input_mode: InputMode,
    /// Buffer for note/tag input.
    input_buffer: String,
    /// True when the help overlay is shown.
    show_help: bool,
    /// Detail data for the currently selected wallet (signers, journal, activity).
    detail: Option<WalletDetail>,
    /// Transient status message displayed in the footer.
    status: Option<(String, StatusKind)>,
    /// Pending status mutation awaiting confirmation. (wallet_name, new_status, prompt)
    pending_confirm: Option<(String, String, String)>,
}

#[derive(Clone, Copy)]
enum StatusKind {
    Ok,
    Err,
}

impl App {
    fn new(wallets: Vec<WalletRow>) -> Self {
        let visible: Vec<usize> = (0..wallets.len()).collect();
        let mut list_state = ListState::default();
        if !visible.is_empty() {
            list_state.select(Some(0));
        }
        Self {
            wallets,
            visible,
            list_state,
            filter: String::new(),
            input_mode: InputMode::Normal,
            input_buffer: String::new(),
            show_help: false,
            detail: None,
            status: None,
            pending_confirm: None,
        }
    }

    fn set_status_ok(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), StatusKind::Ok));
    }

    fn set_status_err(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), StatusKind::Err));
    }

    fn reload(&mut self, conn: &Connection) {
        if let Ok(rows) = load_wallets(conn) {
            self.wallets = rows;
            // Try to keep the same wallet selected by name
            let prior_name = self
                .list_state
                .selected()
                .and_then(|i| self.visible.get(i))
                .and_then(|wi| self.wallets.get(*wi).map(|w| w.name.clone()));
            self.apply_filter();
            if let Some(name) = prior_name {
                if let Some(idx) = self
                    .visible
                    .iter()
                    .position(|&i| self.wallets[i].name == name)
                {
                    self.list_state.select(Some(idx));
                }
            }
        }
        self.detail = None;
    }

    fn selected_wallet(&self) -> Option<&WalletRow> {
        let idx = self.list_state.selected()?;
        let wallet_idx = *self.visible.get(idx)?;
        self.wallets.get(wallet_idx)
    }

    fn next(&mut self) {
        if self.visible.is_empty() {
            return;
        }
        let i = match self.list_state.selected() {
            Some(i) => (i + 1).min(self.visible.len() - 1),
            None => 0,
        };
        self.list_state.select(Some(i));
        self.detail = None;
    }

    fn previous(&mut self) {
        if self.visible.is_empty() {
            return;
        }
        let i = match self.list_state.selected() {
            Some(i) => i.saturating_sub(1),
            None => 0,
        };
        self.list_state.select(Some(i));
        self.detail = None;
    }

    fn first(&mut self) {
        if !self.visible.is_empty() {
            self.list_state.select(Some(0));
            self.detail = None;
        }
    }

    fn last(&mut self) {
        if !self.visible.is_empty() {
            self.list_state.select(Some(self.visible.len() - 1));
            self.detail = None;
        }
    }

    fn apply_filter(&mut self) {
        let needle = self.filter.to_lowercase();
        self.visible = if needle.is_empty() {
            (0..self.wallets.len()).collect()
        } else {
            self.wallets
                .iter()
                .enumerate()
                .filter(|(_, w)| {
                    w.name.to_lowercase().contains(&needle)
                        || w.address.to_lowercase().contains(&needle)
                        || w.owner.to_lowercase().contains(&needle)
                        || w.tags.to_lowercase().contains(&needle)
                })
                .map(|(i, _)| i)
                .collect()
        };
        // Reset selection to top of filtered list
        if self.visible.is_empty() {
            self.list_state.select(None);
        } else {
            self.list_state.select(Some(0));
        }
        self.detail = None;
    }
}

// ── Event loop ─────────────────────────────────────────────────────

fn run_app<B: Backend>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    conn: &Connection,
) -> Result<(), String> {
    loop {
        // Lazily fetch detail for the selected wallet
        if app.detail.is_none() {
            if let Some(w) = app.selected_wallet() {
                app.detail = load_detail(conn, &w.name).ok();
            }
        }

        terminal
            .draw(|f| ui(f, app))
            .map_err(|e| format!("Render error: {}", e))?;

        // Poll for events with a short timeout so the loop stays responsive
        if event::poll(Duration::from_millis(200))
            .map_err(|e| format!("Event poll error: {}", e))?
        {
            if let Event::Key(key) =
                event::read().map_err(|e| format!("Event read error: {}", e))?
            {
                if key.kind != event::KeyEventKind::Press {
                    continue;
                }
                if app.show_help {
                    app.show_help = false;
                    continue;
                }
                let quit = match app.input_mode {
                    InputMode::Filter => handle_filter_key(app, key),
                    InputMode::Note => handle_note_key(app, key, conn),
                    InputMode::Tag => handle_tag_key(app, key, conn),
                    InputMode::Confirm => handle_confirm_key(app, key, conn),
                    InputMode::Normal => handle_normal_key(app, key, conn),
                };
                if quit {
                    return Ok(());
                }
            }
        }
    }
}

/// Returns true if the app should quit.
fn handle_normal_key(app: &mut App, key: KeyEvent, _conn: &Connection) -> bool {
    // Clear status message on any keypress so it doesn't linger
    app.status = None;

    match key.code {
        KeyCode::Char('q') | KeyCode::Esc => return true,
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return true,
        KeyCode::Char('j') | KeyCode::Down => app.next(),
        KeyCode::Char('k') | KeyCode::Up => app.previous(),
        KeyCode::Char('g') | KeyCode::Home => app.first(),
        KeyCode::Char('G') | KeyCode::End => app.last(),
        KeyCode::Char('/') => {
            app.input_mode = InputMode::Filter;
        }
        KeyCode::Char('?') => {
            app.show_help = true;
        }
        // Mutation keys — only valid with a wallet selected
        KeyCode::Char('n') => {
            if app.selected_wallet().is_some() {
                app.input_mode = InputMode::Note;
                app.input_buffer.clear();
            }
        }
        KeyCode::Char('t') => {
            if app.selected_wallet().is_some() {
                app.input_mode = InputMode::Tag;
                app.input_buffer.clear();
            }
        }
        KeyCode::Char('c') => {
            stage_status_change(app, "compromised", "Mark wallet COMPROMISED?");
        }
        KeyCode::Char('r') => {
            stage_status_change(app, "retired", "Retire wallet?");
        }
        KeyCode::Char('a') => {
            stage_status_change(app, "active", "Mark wallet ACTIVE?");
        }
        _ => {}
    }
    false
}

fn stage_status_change(app: &mut App, new_status: &str, prompt: &str) {
    let Some(wallet) = app.selected_wallet() else {
        return;
    };
    if wallet.status == new_status {
        app.set_status_err(format!("{} is already {}", wallet.name, new_status));
        return;
    }
    app.pending_confirm = Some((
        wallet.name.clone(),
        new_status.to_string(),
        prompt.to_string(),
    ));
    app.input_mode = InputMode::Confirm;
}

fn handle_confirm_key(app: &mut App, key: KeyEvent, conn: &Connection) -> bool {
    match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
            if let Some((wallet, new_status, _)) = app.pending_confirm.take() {
                match update_wallet_status(conn, &wallet, &new_status) {
                    Ok(()) => {
                        app.set_status_ok(format!("{} → {}", wallet, new_status));
                        app.reload(conn);
                    }
                    Err(e) => app.set_status_err(format!("status change failed: {}", e)),
                }
            }
            app.input_mode = InputMode::Normal;
        }
        _ => {
            // Anything else cancels (n, esc, q, even another mutation key)
            app.pending_confirm = None;
            app.input_mode = InputMode::Normal;
            app.set_status_ok("cancelled");
        }
    }
    false
}

/// Returns true if the app should quit.
fn handle_filter_key(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Esc => {
            app.input_mode = InputMode::Normal;
            app.filter.clear();
            app.apply_filter();
        }
        KeyCode::Enter => {
            app.input_mode = InputMode::Normal;
        }
        KeyCode::Backspace => {
            app.filter.pop();
            app.apply_filter();
        }
        KeyCode::Char(c) => {
            app.filter.push(c);
            app.apply_filter();
        }
        _ => {}
    }
    false
}

fn handle_note_key(app: &mut App, key: KeyEvent, conn: &Connection) -> bool {
    match key.code {
        KeyCode::Esc => {
            app.input_mode = InputMode::Normal;
            app.input_buffer.clear();
        }
        KeyCode::Enter => {
            let text = app.input_buffer.trim().to_string();
            app.input_mode = InputMode::Normal;
            app.input_buffer.clear();
            if text.is_empty() {
                return false;
            }
            let Some(wallet_name) = app.selected_wallet().map(|w| w.name.clone()) else {
                return false;
            };
            match insert_journal_entry(conn, &wallet_name, &text) {
                Ok(()) => {
                    app.set_status_ok(format!("note added to {}", wallet_name));
                    app.detail = None;
                }
                Err(e) => app.set_status_err(format!("note failed: {}", e)),
            }
        }
        KeyCode::Backspace => {
            app.input_buffer.pop();
        }
        KeyCode::Char(c) => {
            app.input_buffer.push(c);
        }
        _ => {}
    }
    false
}

fn handle_tag_key(app: &mut App, key: KeyEvent, conn: &Connection) -> bool {
    match key.code {
        KeyCode::Esc => {
            app.input_mode = InputMode::Normal;
            app.input_buffer.clear();
        }
        KeyCode::Enter => {
            let tag = app.input_buffer.trim().to_string();
            app.input_mode = InputMode::Normal;
            app.input_buffer.clear();
            if tag.is_empty() {
                return false;
            }
            if tag.contains(',') {
                app.set_status_err("tags cannot contain commas");
                return false;
            }
            let Some(wallet_name) = app.selected_wallet().map(|w| w.name.clone()) else {
                return false;
            };
            match add_tag_to_wallet(conn, &wallet_name, &tag) {
                Ok(added) => {
                    if added {
                        app.set_status_ok(format!("{} tagged {}", wallet_name, tag));
                    } else {
                        app.set_status_ok(format!("{} already tagged {}", wallet_name, tag));
                    }
                    app.reload(conn);
                }
                Err(e) => app.set_status_err(format!("tag failed: {}", e)),
            }
        }
        KeyCode::Backspace => {
            app.input_buffer.pop();
        }
        KeyCode::Char(c) => {
            app.input_buffer.push(c);
        }
        _ => {}
    }
    false
}

// ── DB mutation helpers ─────────────────────────────────────────────

fn insert_journal_entry(conn: &Connection, wallet: &str, text: &str) -> Result<(), String> {
    let today = chrono::Local::now().date_naive().to_string();
    let now = chrono::Local::now().to_rfc3339();
    // Wrap in a transaction so the journal insert and the wallet
    // updated_at bump happen atomically. Without bumping updated_at,
    // dirty detection misses TUI-added notes and the user could lose
    // them on a future `wlt sync --pull`.
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    tx.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![wallet, today, text],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "UPDATE wallets SET updated_at = ?1 WHERE name = ?2",
        rusqlite::params![now, wallet],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

/// Returns true if the tag was newly added, false if it was already present.
fn add_tag_to_wallet(conn: &Connection, wallet: &str, tag: &str) -> Result<bool, String> {
    const MAX_TAGS_LEN: usize = 4096;

    let current: String = conn
        .query_row(
            "SELECT tags FROM wallets WHERE name = ?1",
            [wallet],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if current.len() > MAX_TAGS_LEN {
        return Err(format!(
            "tags column for {} exceeds {} bytes — manual cleanup required",
            wallet, MAX_TAGS_LEN
        ));
    }
    let mut tags: Vec<String> = current
        .split(',')
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    if tags.iter().any(|t| t == tag) {
        return Ok(false);
    }
    tags.push(tag.to_string());
    let new_tags = tags.join(",");
    let now = chrono::Local::now().to_rfc3339();
    conn.execute(
        "UPDATE wallets SET tags = ?1, updated_at = ?2 WHERE name = ?3",
        rusqlite::params![new_tags, now, wallet],
    )
    .map_err(|e| e.to_string())?;
    Ok(true)
}

fn update_wallet_status(conn: &Connection, wallet: &str, new_status: &str) -> Result<(), String> {
    let now = chrono::Local::now().to_rfc3339();
    let today = chrono::Local::now().date_naive().to_string();
    let journal_text = format!("Marked {} via TUI", new_status);

    // Wrap UPDATE + INSERT in a transaction so a crash between them
    // can't leave the wallet in a "status changed but no journal entry"
    // state. Also ensures FK violations bubble up rather than getting
    // silently swallowed.
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    tx.execute(
        "UPDATE wallets SET status = ?1, updated_at = ?2 WHERE name = ?3",
        rusqlite::params![new_status, now, wallet],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![wallet, today, journal_text],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(())
}

// ── Rendering ──────────────────────────────────────────────────────

fn ui(f: &mut Frame, app: &App) {
    // Outer layout: header, body, footer
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // header
            Constraint::Min(0),    // body
            Constraint::Length(1), // footer
        ])
        .split(f.size());

    render_header(f, chunks[0], app);
    render_body(f, chunks[1], app);
    render_footer(f, chunks[2], app);

    if matches!(app.input_mode, InputMode::Note | InputMode::Tag) {
        render_input_modal(f, app);
    }

    if app.input_mode == InputMode::Confirm {
        render_confirm_modal(f, app);
    }

    if app.show_help {
        render_help_overlay(f);
    }
}

fn render_confirm_modal(f: &mut Frame, app: &App) {
    let Some((wallet, new_status, prompt)) = &app.pending_confirm else {
        return;
    };

    let area = centered_rect(50, 18, f.size());
    f.render_widget(Clear, area);

    let border_color = if new_status == "compromised" {
        Color::Red
    } else {
        Color::Yellow
    };

    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("  "),
            Span::styled(
                prompt.clone(),
                Style::default()
                    .fg(border_color)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Wallet: ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                wallet.clone(),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "  [y/enter] confirm   ·   [any other key] cancel",
            Style::default().fg(Color::DarkGray),
        )),
    ];

    let block = Block::default()
        .title(" Confirm ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color));

    f.render_widget(Paragraph::new(lines).block(block), area);
}

fn render_header(f: &mut Frame, area: Rect, app: &App) {
    let total = app.wallets.len();
    let visible = app.visible.len();
    let count_text = if visible == total {
        format!(" wlt — {} wallets ", total)
    } else {
        format!(" wlt — {} of {} wallets ", visible, total)
    };

    let header = Paragraph::new(Line::from(vec![Span::styled(
        count_text,
        Style::default()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )]));
    f.render_widget(header, area);
}

fn render_body(f: &mut Frame, area: Rect, app: &App) {
    let chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(40), Constraint::Percentage(60)])
        .split(area);

    render_wallet_list(f, chunks[0], app);
    render_detail(f, chunks[1], app);
}

fn render_wallet_list(f: &mut Frame, area: Rect, app: &App) {
    let items: Vec<ListItem> = app
        .visible
        .iter()
        .map(|&i| {
            let w = &app.wallets[i];
            let icon = status_icon(&w.status);
            let icon_color = status_color(&w.status);
            let tier_color = tier_color(&w.tier);

            let line = Line::from(vec![
                Span::styled(
                    format!("{} ", icon),
                    Style::default().fg(icon_color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{:<18} ", truncate(&w.name, 18)),
                    Style::default().fg(Color::White),
                ),
                Span::styled(format!("{:<6} ", w.tier), Style::default().fg(tier_color)),
                Span::styled(
                    format!("{:<5} ", w.wallet_type.to_uppercase()),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(w.chain_family.clone(), Style::default().fg(Color::DarkGray)),
            ]);
            ListItem::new(line)
        })
        .collect();

    let title = if app.filter.is_empty() {
        " Wallets ".to_string()
    } else {
        format!(" Wallets [filter: {}] ", app.filter)
    };

    let list = List::new(items)
        .block(
            Block::default()
                .title(title)
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▶ ");

    f.render_stateful_widget(list, area, &mut app.list_state.clone());
}

fn render_detail(f: &mut Frame, area: Rect, app: &App) {
    let block = Block::default()
        .title(" Detail ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray));

    let inner = block.inner(area);
    f.render_widget(block, area);

    let Some(w) = app.selected_wallet() else {
        let empty =
            Paragraph::new("No wallet selected.").style(Style::default().fg(Color::DarkGray));
        f.render_widget(empty, inner);
        return;
    };

    let mut lines: Vec<Line> = Vec::new();

    // Header: name + status banner
    let status_span = match w.status.as_str() {
        "compromised" => Span::styled(
            " ✗ COMPROMISED ",
            Style::default()
                .fg(Color::White)
                .bg(Color::Red)
                .add_modifier(Modifier::BOLD),
        ),
        "retired" => Span::styled(" ○ retired ", Style::default().fg(Color::DarkGray)),
        "winding-down" => Span::styled(" ◌ winding down ", Style::default().fg(Color::Yellow)),
        _ => Span::styled(" ● active ", Style::default().fg(Color::Green)),
    };

    lines.push(Line::from(vec![
        Span::styled(
            w.name.clone(),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        status_span,
    ]));
    lines.push(Line::from(Span::styled(
        w.address.clone(),
        Style::default().fg(Color::Cyan),
    )));
    lines.push(Line::from(""));

    // Field rows
    push_field(&mut lines, "Tier", &w.tier);
    push_field(&mut lines, "Type", &w.wallet_type.to_uppercase());
    push_field(&mut lines, "Chain", &w.chain_family);
    push_field(&mut lines, "Owner", &w.owner);
    push_field(&mut lines, "Origin", &w.origin);
    push_field(&mut lines, "Key storage", &w.key_storage);
    if !w.tags.is_empty() {
        push_field(&mut lines, "Tags", &w.tags);
    }
    if let Some(ref t) = w.threshold {
        push_field(&mut lines, "Threshold", t);
    }

    // Detail sections (signers, identities, activity, journal)
    if let Some(detail) = &app.detail {
        if !detail.signers.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Signers:",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )));
            for s in &detail.signers {
                lines.push(Line::from(format!(
                    "  {} ({}, {})",
                    s.name, s.device, s.software
                )));
            }
        }

        if !detail.identities.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Identities:",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )));
            for id in &detail.identities {
                lines.push(Line::from(format!("  {}: {}", id.identity_type, id.value)));
            }
        }

        if !detail.activity.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Activity:",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )));
            for a in &detail.activity {
                let nonce = a
                    .nonce
                    .map(|n| format!("nonce {}", n))
                    .unwrap_or_else(|| "—".to_string());
                lines.push(Line::from(format!("  {:<14} {}", a.chain, nonce)));
            }
        }

        if !detail.journal.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("Journal (latest {}):", detail.journal.len()),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )));
            for j in &detail.journal {
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("  {} ", j.date),
                        Style::default().fg(Color::DarkGray),
                    ),
                    Span::raw(j.text.clone()),
                ]));
            }
        }
    }

    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    f.render_widget(paragraph, inner);
}

fn render_footer(f: &mut Frame, area: Rect, app: &App) {
    let hint_style = Style::default().fg(Color::DarkGray);
    let key_style = Style::default().fg(Color::Cyan);

    // Status message takes priority over hints
    if let Some((msg, kind)) = &app.status {
        let color = match kind {
            StatusKind::Ok => Color::Green,
            StatusKind::Err => Color::Red,
        };
        let icon = match kind {
            StatusKind::Ok => "✓",
            StatusKind::Err => "✗",
        };
        let line = Line::from(vec![
            Span::styled(
                format!(" {} ", icon),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(msg.clone(), Style::default().fg(color)),
        ]);
        f.render_widget(Paragraph::new(line), area);
        return;
    }

    let line = match app.input_mode {
        InputMode::Filter => Line::from(vec![
            Span::styled(" filter: ", Style::default().fg(Color::Yellow)),
            Span::styled(&app.filter, Style::default().fg(Color::White)),
            Span::styled(
                "_",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::SLOW_BLINK),
            ),
            Span::raw("  "),
            Span::styled("[enter]", key_style),
            Span::styled(" apply  ", hint_style),
            Span::styled("[esc]", key_style),
            Span::styled(" cancel", hint_style),
        ]),
        InputMode::Note | InputMode::Tag => {
            // The text input box renders as a modal — footer shows submit/cancel hint
            Line::from(vec![
                Span::styled("[enter]", key_style),
                Span::styled(" submit  ", hint_style),
                Span::styled("[esc]", key_style),
                Span::styled(" cancel", hint_style),
            ])
        }
        InputMode::Confirm => Line::from(vec![
            Span::styled("[y/enter]", key_style),
            Span::styled(" confirm  ", hint_style),
            Span::styled("[any other]", key_style),
            Span::styled(" cancel", hint_style),
        ]),
        InputMode::Normal => Line::from(vec![
            Span::styled(" j/k", key_style),
            Span::styled(" nav  ", hint_style),
            Span::styled("/", key_style),
            Span::styled(" filter  ", hint_style),
            Span::styled("n", key_style),
            Span::styled(" note  ", hint_style),
            Span::styled("t", key_style),
            Span::styled(" tag  ", hint_style),
            Span::styled("c/r/a", key_style),
            Span::styled(" status  ", hint_style),
            Span::styled("?", key_style),
            Span::styled(" help  ", hint_style),
            Span::styled("q", key_style),
            Span::styled(" quit", hint_style),
        ]),
    };

    f.render_widget(Paragraph::new(line), area);
}

/// Render a centered text-input modal for note/tag input.
fn render_input_modal(f: &mut Frame, app: &App) {
    let title = match app.input_mode {
        InputMode::Note => " Add Journal Note ",
        InputMode::Tag => " Add Tag ",
        _ => return,
    };

    let area = centered_rect(60, 20, f.size());
    f.render_widget(Clear, area);

    let wallet_name = app
        .selected_wallet()
        .map(|w| w.name.clone())
        .unwrap_or_default();

    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled("  Wallet: ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                wallet_name,
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::raw("  > "),
            Span::styled(&app.input_buffer, Style::default().fg(Color::White)),
            Span::styled(
                "_",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::SLOW_BLINK),
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "  enter to submit  ·  esc to cancel",
            Style::default().fg(Color::DarkGray),
        )),
    ];

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow));

    f.render_widget(Paragraph::new(lines).block(block), area);
}

fn render_help_overlay(f: &mut Frame) {
    let area = centered_rect(60, 60, f.size());
    f.render_widget(Clear, area);

    let help_text = vec![
        Line::from(""),
        Line::from(Span::styled(
            "  wlt tui — Help",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from("  Navigation"),
        Line::from("    j / ↓        next wallet"),
        Line::from("    k / ↑        previous wallet"),
        Line::from("    g / Home     first wallet"),
        Line::from("    G / End      last wallet"),
        Line::from(""),
        Line::from("  Filter"),
        Line::from("    /            start filter input"),
        Line::from("    enter        apply filter"),
        Line::from("    esc          cancel filter"),
        Line::from(""),
        Line::from("  Mutations (selected wallet)"),
        Line::from("    n            add journal note"),
        Line::from("    t            add tag"),
        Line::from("    c            mark compromised"),
        Line::from("    r            mark retired"),
        Line::from("    a            mark active"),
        Line::from(""),
        Line::from("  Other"),
        Line::from("    ?            this help"),
        Line::from("    q / esc      quit"),
        Line::from("    ctrl-c       quit"),
        Line::from(""),
        Line::from(Span::styled(
            "  Press any key to dismiss",
            Style::default().fg(Color::DarkGray),
        )),
    ];

    let block = Block::default()
        .title(" Help ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan));

    let paragraph = Paragraph::new(help_text).block(block);
    f.render_widget(paragraph, area);
}

// ── Helpers ────────────────────────────────────────────────────────

fn push_field(lines: &mut Vec<Line>, label: &str, value: &str) {
    lines.push(Line::from(vec![
        Span::styled(
            format!("{:<13}", format!("{}:", label)),
            Style::default().fg(Color::DarkGray),
        ),
        Span::raw(value.to_string()),
    ]));
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let truncated: String = s.chars().take(max - 1).collect();
        format!("{}…", truncated)
    }
}

fn status_icon(status: &str) -> &'static str {
    match status {
        "compromised" => "✗",
        "retired" => "○",
        "winding-down" => "◌",
        _ => "●",
    }
}

fn status_color(status: &str) -> Color {
    match status {
        "compromised" => Color::Red,
        "retired" => Color::DarkGray,
        "winding-down" => Color::Yellow,
        _ => Color::Green,
    }
}

fn tier_color(tier: &str) -> Color {
    match tier {
        "vault" => Color::Cyan,
        "warm" => Color::Yellow,
        "burner" => Color::Magenta,
        _ => Color::White,
    }
}

/// Center a rect with given percentage of the parent.
fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(popup_layout[1])[1]
}

// ── Data loaders ───────────────────────────────────────────────────

#[derive(Clone)]
struct WalletRow {
    name: String,
    address: String,
    tier: String,
    wallet_type: String,
    chain_family: String,
    status: String,
    owner: String,
    origin: String,
    key_storage: String,
    threshold: Option<String>,
    tags: String,
}

struct WalletDetail {
    signers: Vec<DetailSigner>,
    identities: Vec<DetailIdentity>,
    activity: Vec<DetailActivity>,
    journal: Vec<DetailJournal>,
}

struct DetailSigner {
    name: String,
    device: String,
    software: String,
}

struct DetailIdentity {
    identity_type: String,
    value: String,
}

struct DetailActivity {
    chain: String,
    nonce: Option<i64>,
}

struct DetailJournal {
    date: NaiveDate,
    text: String,
}

fn load_wallets(conn: &Connection) -> Result<Vec<WalletRow>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT name, address, tier, wallet_type, chain_family, status, owner,
                    origin, key_storage, threshold, tags
             FROM wallets
             ORDER BY owner, tier, name",
        )
        .map_err(|e| format!("Query error: {}", e))?;

    let rows = stmt
        .query_map([], |row| {
            Ok(WalletRow {
                name: row.get(0)?,
                address: row.get(1)?,
                tier: row.get(2)?,
                wallet_type: row.get(3)?,
                chain_family: row.get(4)?,
                status: row.get(5)?,
                owner: row.get(6)?,
                origin: row.get(7)?,
                key_storage: row.get(8)?,
                threshold: row.get(9)?,
                tags: row.get(10)?,
            })
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    Ok(rows)
}

fn load_detail(conn: &Connection, name: &str) -> Result<WalletDetail, String> {
    // Signers
    let mut signer_stmt = conn
        .prepare("SELECT name, device, software FROM signers WHERE wallet_name = ?1 ORDER BY name")
        .map_err(|e| format!("Query error: {}", e))?;
    let signers: Vec<DetailSigner> = signer_stmt
        .query_map([name], |row| {
            Ok(DetailSigner {
                name: row.get(0)?,
                device: row.get(1)?,
                software: row.get(2)?,
            })
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    // Identities
    let mut id_stmt = conn
        .prepare("SELECT identity_type, value FROM identities WHERE wallet_name = ?1")
        .map_err(|e| format!("Query error: {}", e))?;
    let identities: Vec<DetailIdentity> = id_stmt
        .query_map([name], |row| {
            Ok(DetailIdentity {
                identity_type: row.get(0)?,
                value: row.get(1)?,
            })
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    // Activity (most recent 8 chains)
    let mut act_stmt = conn
        .prepare(
            "SELECT chain, last_nonce FROM wallet_activity
             WHERE wallet_name = ?1
             ORDER BY last_scanned DESC
             LIMIT 8",
        )
        .map_err(|e| format!("Query error: {}", e))?;
    let activity: Vec<DetailActivity> = act_stmt
        .query_map([name], |row| {
            Ok(DetailActivity {
                chain: row.get(0)?,
                nonce: row.get(1)?,
            })
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    // Journal (most recent 8)
    let mut journal_stmt = conn
        .prepare(
            "SELECT date, text FROM journal
             WHERE wallet_name = ?1
             ORDER BY date DESC, id DESC
             LIMIT 8",
        )
        .map_err(|e| format!("Query error: {}", e))?;
    let journal: Vec<DetailJournal> = journal_stmt
        .query_map([name], |row| {
            let date_str: String = row.get(0)?;
            Ok(DetailJournal {
                date: NaiveDate::parse_from_str(&date_str, "%Y-%m-%d")
                    .unwrap_or_else(|_| chrono::Local::now().date_naive()),
                text: row.get(1)?,
            })
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    Ok(WalletDetail {
        signers,
        identities,
        activity,
        journal,
    })
}
