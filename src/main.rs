mod chain;
mod commands;
mod format;
mod model;
mod prompt;
mod store;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "wlt",
    about = "Personal wallet management — create, track, and audit crypto wallets",
    long_about = None,
    version,
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    // ── Daily use ───────────────────────────────────────────────
    /// List all wallets (filterable)
    Ls {
        #[arg(long)]
        tier: Option<String>,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long)]
        chain: Option<String>,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        software: Option<String>,
    },
    /// Full detail on one wallet
    Show { name: String },
    /// Append a journal entry to a wallet
    Note {
        name: String,
        text: String,
        /// Attach a transaction hash
        #[arg(long)]
        tx: Option<String>,
        /// Chain for the transaction (default: eth)
        #[arg(long, default_value = "eth")]
        tx_chain: String,
    },
    /// Show journal for a wallet
    Notes {
        name: Option<String>,
        /// Search across all journals
        #[arg(long)]
        search: Option<String>,
        /// Show only transaction entries
        #[arg(long)]
        txs: bool,
        /// Include archived entries
        #[arg(long)]
        all: bool,
        /// Archive old entries to free Bitwarden space
        #[arg(long)]
        trim: bool,
    },
    /// Open a wallet in the browser
    Open {
        name: String,
        /// Open Safe/Squads UI instead of explorer
        #[arg(long)]
        ui: bool,
        /// Open Debank portfolio view
        #[arg(long)]
        portfolio: bool,
        /// Open revoke.cash approval manager
        #[arg(long)]
        approvals: bool,
        /// Specific chain explorer
        #[arg(long)]
        chain: Option<String>,
    },
    /// Lookup an address across wallets and contacts
    Whois { address: String },
    /// Show signer map for a multisig
    Signers { name: String },
    /// Sanctions screening (Chainalysis)
    Screen {
        /// Wallet name, contact name, or raw address
        target: String,
    },

    // ── Wallet setup ────────────────────────────────────────────
    /// Generate a new wallet
    Create {
        /// Chain family: evm or sol
        chain: Option<String>,
        /// Wallet name
        name: Option<String>,
        #[arg(long)]
        tier: Option<String>,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long)]
        software: Option<String>,
        #[arg(long)]
        device: Option<String>,
    },
    /// Track an existing address or multisig
    Register {
        /// Type: evm, sol, safe, or squads
        what: Option<String>,
        /// Wallet name
        name: Option<String>,
        #[arg(long)]
        address: Option<String>,
        #[arg(long)]
        tier: Option<String>,
        #[arg(long)]
        owner: Option<String>,
    },
    /// Change metadata on a wallet
    Update {
        name: String,
        #[arg(long)]
        tier: Option<String>,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        software: Option<String>,
        #[arg(long)]
        seed_ref: Option<String>,
        #[arg(long)]
        env_var: Option<String>,
        #[arg(long)]
        accept_risk: Option<String>,
    },
    /// Retire a burner and create a fresh replacement
    Replace { name: String },
    /// Remove a wallet from tracking
    Rm { name: String },

    // ── Keys ────────────────────────────────────────────────────
    /// Key management
    Key {
        #[command(subcommand)]
        action: KeyAction,
    },

    // ── Signers ─────────────────────────────────────────────────
    /// Signer management for multisigs
    Signer {
        #[command(subcommand)]
        action: SignerAction,
    },

    // ── Identity & contacts ─────────────────────────────────────
    /// Manage on-chain identities (ENS, Farcaster, etc.)
    Identity {
        #[command(subcommand)]
        action: IdentityAction,
    },
    /// Manage known external addresses
    Contact {
        #[command(subcommand)]
        action: ContactAction,
    },
    /// Add a tag to a wallet
    Tag { name: String, tag: String },
    /// Remove a tag from a wallet
    Untag { name: String, tag: String },

    // ── Safety ──────────────────────────────────────────────────
    /// Mark a wallet as compromised
    Compromise { name: String },
    /// Mark a wallet as retired
    Retire { name: String },
    /// Return a wallet to active status
    Activate { name: String },
    /// Full health check
    Audit {
        /// Show everything including info-level
        #[arg(long)]
        verbose: bool,
        /// One-liner summary only
        #[arg(long)]
        brief: bool,
    },
    /// Device-specific emergency runbook
    Emergency,

    // ── System ──────────────────────────────────────────────────
    /// Sync with Bitwarden
    Sync {
        /// Pull from Bitwarden (rebuild local)
        #[arg(long)]
        pull: bool,
        /// Push local changes to Bitwarden
        #[arg(long)]
        push: bool,
    },
    /// Export wallet data
    Export {
        /// Format: csv
        format: String,
        /// Include signer details
        #[arg(long)]
        full: bool,
    },
    /// First-time setup
    Init {
        /// Pull existing data from Bitwarden (new machine)
        #[arg(long)]
        new_machine: bool,
    },
    /// RPC endpoint configuration
    Rpc {
        #[command(subcommand)]
        action: Option<RpcAction>,
    },
    /// General application config
    Config {
        #[command(subcommand)]
        action: Option<ConfigAction>,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// List all config values (secrets masked)
    Ls {
        #[arg(long)]
        show_secrets: bool,
    },
    /// Get one value
    Get {
        key: String,
        #[arg(long)]
        show_secrets: bool,
    },
    /// Set a value
    Set { key: String, value: String },
    /// Remove a value
    Unset { key: String },
}

#[derive(Subcommand)]
enum RpcAction {
    /// List configured endpoints (keys masked)
    Ls {
        /// Show all keys, even secret ones
        #[arg(long)]
        show_secrets: bool,
    },
    /// Set an endpoint for one chain
    Set { chain: String, url: String },
    /// Remove an endpoint for one chain
    Unset { chain: String },
    /// Bulk-populate Alchemy endpoints from a single API key
    Alchemy {
        key: String,
        /// Also include matching testnets
        #[arg(long)]
        testnets: bool,
    },
    /// Fill in public free endpoints for chains without configured providers
    Public,
    /// Test connectivity to one or all endpoints
    Test {
        /// Chain id, or "all"
        chain: Option<String>,
    },
}

#[derive(Subcommand)]
enum KeyAction {
    /// Add a private key to Bitwarden for a tracked wallet
    Store { name: String },
    /// Import a private key, derive address, create entry
    Import,
    /// Show key storage status
    Check { name: Option<String> },
}

#[derive(Subcommand)]
enum SignerAction {
    /// Add a signer to a multisig
    Add { multisig: String },
    /// Remove a signer
    Rm { multisig: String, name: String },
    /// Update signer device/software
    Update {
        multisig: String,
        name: String,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        software: Option<String>,
    },
}

#[derive(Subcommand)]
enum IdentityAction {
    /// Attach an identity to a wallet
    Add {
        wallet: String,
        /// Type: ens, farcaster, lens, etc.
        identity_type: String,
        value: String,
        #[arg(long)]
        expires: Option<String>,
    },
    /// Remove an identity
    Rm {
        wallet: String,
        identity_type: String,
    },
    /// List all identities
    Ls,
}

#[derive(Subcommand)]
enum ContactAction {
    /// Add a known external address
    Add {
        name: String,
        address: String,
        #[arg(long)]
        label: Option<String>,
    },
    /// Remove a contact
    Rm { name: String },
    /// List all contacts
    Ls,
}

fn main() {
    let cli = Cli::parse();

    match cli.command {
        None => {
            // Bare `wlt` — show summary with nag
            if let Ok(conn) = store::local::init_db() {
                let count: i64 = conn
                    .query_row("SELECT COUNT(*) FROM wallets", [], |row| row.get(0))
                    .unwrap_or(0);

                if count == 0 {
                    println!("wlt v{}", env!("CARGO_PKG_VERSION"));
                    println!();
                    println!("No wallets yet. Run `wlt create evm` to get started.");
                } else {
                    // Show summary by owner
                    let mut stmt = conn
                        .prepare(
                            "SELECT owner, COUNT(*),
                                    SUM(CASE WHEN status = 'compromised' THEN 1 ELSE 0 END)
                             FROM wallets GROUP BY owner ORDER BY owner",
                        )
                        .unwrap();
                    let rows: Vec<(String, i64, i64)> = stmt
                        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                        .unwrap()
                        .filter_map(|r| r.ok())
                        .collect();

                    // TODO: add nag line from audit checks

                    for (owner, total, compromised) in &rows {
                        let comp_note = if *compromised > 0 {
                            format!(" ({} compromised)", compromised)
                        } else {
                            String::new()
                        };
                        println!("{}: {} wallet{}{}", owner, total,
                            if *total == 1 { "" } else { "s" }, comp_note);
                    }
                    println!();
                    println!(
                        "{} wallets total. `wlt ls` for full list.",
                        rows.iter().map(|(_, c, _)| c).sum::<i64>()
                    );
                }
            } else {
                println!("wlt v{}", env!("CARGO_PKG_VERSION"));
                println!();
                println!("Run `wlt init` to get started.");
            }
        }
        Some(cmd) => match cmd {
            Commands::Init { new_machine } => {
                if let Err(e) = commands::init::run(new_machine) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Sync { pull, push } => {
                if let Err(e) = commands::sync::run(pull, push) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Ls {
                tier,
                owner,
                chain,
                device,
                tag,
                status,
                software,
            } => {
                if let Err(e) =
                    commands::ls::run(tier, owner, chain, device, tag, status, software)
                {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Show { name } => {
                if let Err(e) = commands::show::run(&name) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Note {
                name,
                text,
                tx,
                tx_chain,
            } => {
                if let Err(e) = commands::note::run(&name, &text, tx, tx_chain) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Notes {
                name,
                search,
                txs,
                all,
                trim,
            } => {
                if let Err(e) = commands::notes::run(name, search, txs, all, trim) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Create {
                chain,
                name,
                tier,
                owner,
                software,
                device,
            } => {
                if let Err(e) = commands::create::run(chain, name, tier, owner, software, device)
                {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Register {
                what,
                name,
                address,
                tier,
                owner,
            } => {
                if let Err(e) = commands::register::run(what, name, address, tier, owner) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Compromise { name } => {
                if let Err(e) = commands::status::compromise(&name) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Retire { name } => {
                if let Err(e) = commands::status::retire(&name) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Activate { name } => {
                if let Err(e) = commands::status::activate(&name) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Rpc { action } => {
                let result = match action {
                    None => commands::rpc::list(false),
                    Some(RpcAction::Ls { show_secrets }) => commands::rpc::list(show_secrets),
                    Some(RpcAction::Set { chain, url }) => commands::rpc::set(&chain, &url),
                    Some(RpcAction::Unset { chain }) => commands::rpc::unset(&chain),
                    Some(RpcAction::Alchemy { key, testnets }) => {
                        commands::rpc::alchemy(&key, testnets)
                    }
                    Some(RpcAction::Public) => commands::rpc::public(),
                    Some(RpcAction::Test { chain }) => commands::rpc::test(chain),
                };
                if let Err(e) = result {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Config { action } => {
                let result = match action {
                    None => commands::config::list(false),
                    Some(ConfigAction::Ls { show_secrets }) => commands::config::list(show_secrets),
                    Some(ConfigAction::Get { key, show_secrets }) => {
                        commands::config::get(&key, show_secrets)
                    }
                    Some(ConfigAction::Set { key, value }) => commands::config::set(&key, &value),
                    Some(ConfigAction::Unset { key }) => commands::config::unset(&key),
                };
                if let Err(e) = result {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            _ => {
                println!("Command not yet implemented. Coming soon.");
            }
        },
    }
}
