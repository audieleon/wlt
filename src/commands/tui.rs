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
    event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::{Backend, CrosstermBackend},
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
    Frame, Terminal,
};
use rusqlite::Connection;

use crate::store::local;

// ── Public entry point ─────────────────────────────────────────────

pub fn run() -> Result<(), String> {
    // Load wallets up front
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;
    let wallets = load_wallets(&conn)?;

    if wallets.is_empty() {
        eprintln!("No wallets to display. Run `wlt create` or `wlt register` first.");
        return Ok(());
    }

    // Set up terminal
    enable_raw_mode().map_err(|e| format!("Failed to enable raw mode: {}", e))?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)
        .map_err(|e| format!("Failed to enter alternate screen: {}", e))?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal =
        Terminal::new(backend).map_err(|e| format!("Failed to init terminal: {}", e))?;

    // Run the app and always tear down the terminal afterward
    let mut app = App::new(wallets);
    let result = run_app(&mut terminal, &mut app, &conn);

    // Restore terminal regardless of app outcome
    disable_raw_mode().ok();
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )
    .ok();
    terminal.show_cursor().ok();

    result
}

// ── App state ──────────────────────────────────────────────────────

struct App {
    /// All wallets loaded from the DB.
    wallets: Vec<WalletRow>,
    /// Filtered indices into `wallets` based on the current filter.
    visible: Vec<usize>,
    /// Selected position within `visible`.
    list_state: ListState,
    /// Current filter text. Empty means show everything.
    filter: String,
    /// True when the filter input box is active and capturing keys.
    filter_active: bool,
    /// True when the help overlay is shown.
    show_help: bool,
    /// Detail data for the currently selected wallet (signers, journal, activity).
    detail: Option<WalletDetail>,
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
            filter_active: false,
            show_help: false,
            detail: None,
        }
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
            if let Event::Key(key) = event::read().map_err(|e| format!("Event read error: {}", e))?
            {
                if key.kind != event::KeyEventKind::Press {
                    continue;
                }
                if app.show_help {
                    app.show_help = false;
                    continue;
                }
                if app.filter_active {
                    if handle_filter_key(app, key) {
                        return Ok(());
                    }
                } else if handle_normal_key(app, key) {
                    return Ok(());
                }
            }
        }
    }
}

/// Returns true if the app should quit.
fn handle_normal_key(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Char('q') | KeyCode::Esc => return true,
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return true,
        KeyCode::Char('j') | KeyCode::Down => app.next(),
        KeyCode::Char('k') | KeyCode::Up => app.previous(),
        KeyCode::Char('g') | KeyCode::Home => app.first(),
        KeyCode::Char('G') | KeyCode::End => app.last(),
        KeyCode::Char('/') => {
            app.filter_active = true;
        }
        KeyCode::Char('?') => {
            app.show_help = true;
        }
        _ => {}
    }
    false
}

/// Returns true if the app should quit.
fn handle_filter_key(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Esc => {
            app.filter_active = false;
            app.filter.clear();
            app.apply_filter();
        }
        KeyCode::Enter => {
            app.filter_active = false;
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

// ── Rendering ──────────────────────────────────────────────────────

fn ui(f: &mut Frame, app: &App) {
    // Outer layout: header, body, footer
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),  // header
            Constraint::Min(0),     // body
            Constraint::Length(1),  // footer
        ])
        .split(f.size());

    render_header(f, chunks[0], app);
    render_body(f, chunks[1], app);
    render_footer(f, chunks[2], app);

    if app.show_help {
        render_help_overlay(f);
    }
}

fn render_header(f: &mut Frame, area: Rect, app: &App) {
    let total = app.wallets.len();
    let visible = app.visible.len();
    let count_text = if visible == total {
        format!(" wlt — {} wallets ", total)
    } else {
        format!(" wlt — {} of {} wallets ", visible, total)
    };

    let header = Paragraph::new(Line::from(vec![
        Span::styled(
            count_text,
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD),
        ),
    ]));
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
                Span::styled(format!("{:<18} ", truncate(&w.name, 18)), Style::default().fg(Color::White)),
                Span::styled(
                    format!("{:<6} ", w.tier),
                    Style::default().fg(tier_color),
                ),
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
        let empty = Paragraph::new("No wallet selected.").style(Style::default().fg(Color::DarkGray));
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
        "retired" => Span::styled(
            " ○ retired ",
            Style::default().fg(Color::DarkGray),
        ),
        "winding-down" => Span::styled(
            " ◌ winding down ",
            Style::default().fg(Color::Yellow),
        ),
        _ => Span::styled(" ● active ", Style::default().fg(Color::Green)),
    };

    lines.push(Line::from(vec![
        Span::styled(w.name.clone(), Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
        Span::raw("  "),
        status_span,
    ]));
    lines.push(Line::from(Span::styled(
        w.address.clone(),
        Style::default().fg(Color::Cyan),
    )));
    lines.push(Line::from(""));

    // Field rows
    push_field(&mut lines, "Tier",        &w.tier);
    push_field(&mut lines, "Type",        &w.wallet_type.to_uppercase());
    push_field(&mut lines, "Chain",       &w.chain_family);
    push_field(&mut lines, "Owner",       &w.owner);
    push_field(&mut lines, "Origin",      &w.origin);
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
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            )));
            for s in &detail.signers {
                lines.push(Line::from(format!("  {} ({}, {})", s.name, s.device, s.software)));
            }
        }

        if !detail.identities.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Identities:",
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            )));
            for id in &detail.identities {
                lines.push(Line::from(format!("  {}: {}", id.identity_type, id.value)));
            }
        }

        if !detail.activity.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Activity:",
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            )));
            for a in &detail.activity {
                let nonce = a.nonce.map(|n| format!("nonce {}", n)).unwrap_or_else(|| "—".to_string());
                lines.push(Line::from(format!("  {:<14} {}", a.chain, nonce)));
            }
        }

        if !detail.journal.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("Journal (latest {}):", detail.journal.len()),
                Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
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

    let line = if app.filter_active {
        Line::from(vec![
            Span::styled(" filter: ", Style::default().fg(Color::Yellow)),
            Span::styled(&app.filter, Style::default().fg(Color::White)),
            Span::styled("_", Style::default().fg(Color::White).add_modifier(Modifier::SLOW_BLINK)),
            Span::raw("  "),
            Span::styled("[enter]", key_style),
            Span::styled(" apply  ", hint_style),
            Span::styled("[esc]", key_style),
            Span::styled(" cancel", hint_style),
        ])
    } else {
        Line::from(vec![
            Span::styled(" j/k", key_style),
            Span::styled(" navigate  ", hint_style),
            Span::styled("/", key_style),
            Span::styled(" filter  ", hint_style),
            Span::styled("g/G", key_style),
            Span::styled(" first/last  ", hint_style),
            Span::styled("?", key_style),
            Span::styled(" help  ", hint_style),
            Span::styled("q", key_style),
            Span::styled(" quit", hint_style),
        ])
    };

    let footer = Paragraph::new(line);
    f.render_widget(footer, area);
}

fn render_help_overlay(f: &mut Frame) {
    let area = centered_rect(60, 60, f.size());
    f.render_widget(Clear, area);

    let help_text = vec![
        Line::from(""),
        Line::from(Span::styled(
            "  wlt tui — Help",
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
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
        Line::from("    backspace    delete one char"),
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
        Span::styled(format!("{:<13}", format!("{}:", label)), Style::default().fg(Color::DarkGray)),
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
