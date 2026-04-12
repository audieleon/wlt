// wlt is pure-safe Rust. Forbid `unsafe` blocks anywhere in the
// crate to maintain that property as a hard invariant — any future
// PR adding `unsafe` will fail to compile until it's reviewed and
// the forbid is explicitly relaxed.
#![forbid(unsafe_code)]

mod chain;
mod commands;
mod format;
mod model;
mod prompt;
mod store;
mod term;
mod util;

use std::io::IsTerminal;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "wlt",
    about = "Personal wallet management — create, track, and audit crypto wallets",
    long_about = "Personal wallet management CLI — create, track, and audit crypto \
                  wallets across EVM, Solana, and Bitcoin. Bitwarden is the durable \
                  encrypted store; the local SQLite cache is rebuildable.\n\n\
                  COMMON WORKFLOWS\n\
                  ────────────────\n\
                  First-time setup:    wlt init\n\
                  Track an address:    wlt register evm <name> --address 0x...\n\
                  Import a wallet:     wlt key import     (interactive, reads from stdin)\n\
                  Browse:              wlt ls / wlt show / wlt tui\n\
                  Look up an address:  wlt screen <addr> --ens --sanctions\n\
                  Sync to Bitwarden:   wlt sync --push\n\
                  Health check:        wlt audit\n\
                  Emergency runbook:   wlt emergency\n\n\
                  See `wlt <command> --help` for any specific command.",
    version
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
        /// Substring match against the wallet's purpose field
        /// (case-insensitive). Useful for "find all my staking
        /// wallets" type queries: `wlt ls --purpose staking`.
        #[arg(long)]
        purpose: Option<String>,
    },
    /// Full detail on one tracked wallet by name (offline only)
    Show { name: String },
    /// Print a wallet's raw address (pipeable for clipboard)
    Addr {
        name: String,
        /// Copy to clipboard via pbcopy/xclip/xsel
        #[arg(long, short)]
        copy: bool,
    },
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
        /// Open one of the user-defined links from `wlt link add` by label
        #[arg(long)]
        link: Option<String>,
    },
    /// Lookup an address across wallets and contacts (alias for screen)
    Whois {
        target: String,
        #[arg(long)]
        ens: bool,
        #[arg(long)]
        open: bool,
        #[arg(long)]
        sanctions: bool,
    },
    /// Show signer map for a multisig
    Signers { name: String },
    /// Identify any wallet name, contact name, OR raw address — leads with
    /// local match if found, else explorer URLs. Optional --ens, --sanctions,
    /// --open. Use this when you have an address you want to look up; use
    /// `wlt show` when you have a wallet name and want full detail
    Screen {
        /// Wallet name, contact name, or raw address
        target: String,
        /// Reverse-resolve ENS for EVM addresses
        #[arg(long)]
        ens: bool,
        /// Open primary explorer in browser
        #[arg(long)]
        open: bool,
        /// Run Chainalysis sanctions check
        #[arg(long)]
        sanctions: bool,
    },
    /// Scan wallets for on-chain activity
    Scan {
        /// Specific wallet name (default: all)
        name: Option<String>,
        /// Limit scan to one chain
        #[arg(long)]
        chain: Option<String>,
        /// Force tier-2 lookup even when nonce unchanged
        #[arg(long)]
        deep: bool,
        /// Skip the "this scans N combinations" confirmation
        #[arg(long, short)]
        yes: bool,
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
        /// Comma-separated list of chains this wallet operates on
        /// (e.g. "eth,base,bnb"). Each must match a chain in the registry.
        #[arg(long, value_delimiter = ',')]
        chains: Vec<String>,
        /// Safe contract version (only meaningful for `safe`/`squads`).
        /// Defaults to 1.4.1.
        #[arg(long)]
        safe_version: Option<String>,
        /// CREATE2 salt nonce used at Safe deployment, as a 0x-prefixed
        /// hex string. Recording it makes the deployment reproducible
        /// (re-deploy with same recipe → same address on every chain)
        /// and lets `wlt safe verify` confirm the deployed address
        /// matches the recipe.
        #[arg(long)]
        salt_nonce: Option<String>,
    },
    /// Change metadata on a wallet.
    ///
    /// Note: per-signer fields like device and software are managed
    /// via `wlt signer update <multisig> <signer> --device/--software`,
    /// not here. The wallet row only stores wallet-level metadata.
    Update {
        name: String,
        #[arg(long)]
        tier: Option<String>,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long)]
        seed_ref: Option<String>,
        #[arg(long)]
        env_var: Option<String>,
        #[arg(long)]
        accept_risk: Option<String>,
        /// One-line description of what this wallet is for. Examples:
        /// "Degen DeFi", "ETH staking via Rocket Pool", "Cold storage
        /// backup, do not move funds". Capped at 200 characters. Pass
        /// an empty string to clear: --purpose ""
        #[arg(long)]
        purpose: Option<String>,
        /// Replace the chains_deployed list (comma-separated, e.g.
        /// "eth,base,bnb"). Each chain must exist in the chain registry.
        /// Pass an empty string to clear: --chains ""
        #[arg(long, value_delimiter = ',')]
        chains: Option<Vec<String>>,
        /// Skip confirmation prompts (e.g. for tier or owner changes)
        #[arg(long, short)]
        yes: bool,
    },
    /// Rename a wallet locally and in Bitwarden.
    /// Propagates to journal, signers, identities, and wallet_activity
    /// via cascading FK updates inside a single transaction. Holds
    /// the process write lock around the BW edit so a concurrent
    /// `wlt sync --push` can't observe a half-renamed state.
    Rename { old: String, new: String },
    /// Retire a burner and create a fresh replacement
    Replace { name: String },
    /// Remove a wallet from tracking
    Rm {
        name: String,
        /// Skip the confirmation prompt
        #[arg(long, short)]
        yes: bool,
        /// Keep the Bitwarden item intact (local-only removal).
        /// By default `wlt rm` deletes both the local row AND the
        /// Bitwarden item so the next `wlt sync --pull` doesn't
        /// resurrect the wallet. Use this flag only if you want the
        /// local cache pruned without touching Bitwarden.
        #[arg(long)]
        keep_remote: bool,
    },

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
    /// Manage labeled URLs attached to a wallet (dashboards, pool
    /// sites, Safe UIs, etc.). Each wallet can have any number of
    /// links, identified by a unique label.
    Link {
        #[command(subcommand)]
        action: LinkAction,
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
        /// After push, move orphaned wlt items in Bitwarden to trash
        /// (items present in BW but no longer in local DB). Prompts
        /// for confirmation by typing the count.
        #[arg(long)]
        delete: bool,
        /// Show what would be pushed/pulled/deleted without making
        /// any changes. Safe to run anytime.
        #[arg(long)]
        dry_run: bool,
        /// Force-remove a stale sync.lock file from a previously
        /// crashed `wlt sync` invocation, then continue.
        #[arg(long)]
        unlock: bool,
        /// Before --pull, dump a CSV backup of the local DB to
        /// ~/Library/Application Support/wlt/backup-<timestamp>.csv
        /// so a botched pull is recoverable.
        #[arg(long)]
        backup: bool,
        /// With --pull, discard unpushed local changes instead of
        /// refusing. Without this flag, pull aborts if any wallet
        /// has been modified locally and not yet synced.
        #[arg(long)]
        force: bool,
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
    /// Gnosis Safe deployment recipe management. `predict` computes
    /// the deterministic Safe address from a recipe (signers,
    /// threshold, salt nonce, chain) so you can know the deployment
    /// address before clicking through the Safe Wallet UI. `verify`
    /// recomputes the address for an already-tracked Safe wallet and
    /// asserts it matches the deployed address.
    Safe {
        #[command(subcommand)]
        action: SafeAction,
    },
    /// Verify the local cache can be reproduced from Bitwarden.
    /// Read-only — diffs the live local DB against a fresh fetch and
    /// reports any drift, missing items, or wallets whose keys are
    /// supposed to be in BW but actually aren't.
    VerifyRecovery,
    /// Interactive text UI
    Tui,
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
    /// Mark a tracked wallet for Bitwarden key storage and optionally
    /// verify a pasted private key against the wallet's address
    Store { name: String },
    /// Import a wallet from a seed phrase or private key (interactive,
    /// reads secret from stdin so it stays out of shell history)
    Import,
    /// Audit key storage status across one or all wallets, flagging
    /// vault wallets with no seed_ref backup and hot wallets with no
    /// key storage configured
    Check {
        /// Specific wallet name (default: all)
        name: Option<String>,
    },
    /// Scan a seed phrase's derivation paths to check if a target
    /// address is derivable from it. Critical safety check: if a
    /// compromised seed can derive your active wallets, those wallets
    /// are also compromised. Reads the seed from stdin.
    Scan {
        /// The address to search for (0x-prefixed, 42 chars)
        #[arg(long)]
        target: String,
    },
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
enum SafeAction {
    /// Compute the deterministic Safe address from a recipe.
    Predict {
        /// Comma-separated signer list. Each entry is either a local
        /// wallet name (resolved via the wallets table) or a raw
        /// 0x-prefixed EVM address.
        #[arg(long)]
        signers: String,
        /// Number of signatures required (e.g. 2 for a 2-of-3).
        #[arg(long)]
        threshold: u64,
        /// CREATE2 salt nonce as a 0x-prefixed hex string.
        /// Defaults to 0x0 (the same default the Safe Wallet UI uses).
        /// Use a unique nonce to deploy multiple Safes with the same
        /// signer set without address collision.
        #[arg(long)]
        salt_nonce: Option<String>,
        /// Chain id (e.g. base, eth, arb). Determines L1 vs L2
        /// singleton selection.
        #[arg(long)]
        chain: String,
        /// Safe contract version. Defaults to 1.4.1.
        #[arg(long)]
        safe_version: Option<String>,
    },
    /// Verify a tracked Safe wallet's deployed address against its
    /// recorded recipe. Errors loudly if they don't match.
    Verify {
        /// Wallet name to verify (must be a tracked Safe).
        name: String,
    },
}

#[derive(Subcommand)]
enum LinkAction {
    /// Add a link (or update the URL if the label already exists)
    Add {
        wallet: String,
        label: String,
        url: String,
    },
    /// Remove a link
    Rm { wallet: String, label: String },
    /// List links for a wallet
    Ls { wallet: String },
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
    // Disable ANSI color output when stdout is not a terminal (piped or
    // redirected) so `wlt ls | grep vault` doesn't get escape codes in
    // grep's input. The `colored` crate also auto-disables when NO_COLOR
    // is set in the environment, so respecting both means we behave
    // like every other modern CLI (cargo, ripgrep, fd).
    if !std::io::stdout().is_terminal() {
        colored::control::set_override(false);
    }

    let cli = Cli::parse();

    match cli.command {
        None => {
            if let Err(e) = commands::dashboard::run() {
                eprintln!("Error: {}", e);
                std::process::exit(1);
            }
        }
        Some(cmd) => match cmd {
            Commands::Init { new_machine } => {
                if let Err(e) = commands::init::run(new_machine) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Sync {
                pull,
                push,
                delete,
                dry_run,
                unlock,
                backup,
                force,
            } => {
                if let Err(e) =
                    commands::sync::run(pull, push, delete, dry_run, unlock, backup, force)
                {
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
                purpose,
            } => {
                if let Err(e) =
                    commands::ls::run(tier, owner, chain, device, tag, status, software, purpose)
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
            Commands::Addr { name, copy } => {
                if let Err(e) = commands::addr::run(&name, copy) {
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
                if let Err(e) = commands::create::run(chain, name, tier, owner, software, device) {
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
                chains,
                safe_version,
                salt_nonce,
            } => {
                if let Err(e) = commands::register::run(
                    what,
                    name,
                    address,
                    tier,
                    owner,
                    chains,
                    safe_version,
                    salt_nonce,
                ) {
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
            Commands::Scan {
                name,
                chain,
                deep,
                yes,
            } => {
                if let Err(e) = commands::scan::run(name, chain, deep, yes) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Safe { action } => {
                let result = match action {
                    SafeAction::Predict {
                        signers,
                        threshold,
                        salt_nonce,
                        chain,
                        safe_version,
                    } => {
                        commands::safe::predict(signers, threshold, salt_nonce, chain, safe_version)
                    }
                    SafeAction::Verify { name } => commands::safe::verify(&name),
                };
                if let Err(e) = result {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::VerifyRecovery => {
                if let Err(e) = commands::verify::run() {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Tui => {
                if let Err(e) = commands::tui::run() {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Update {
                name,
                tier,
                owner,
                seed_ref,
                env_var,
                accept_risk,
                purpose,
                chains,
                yes,
            } => {
                if let Err(e) = commands::update::run(
                    &name,
                    tier,
                    owner,
                    seed_ref,
                    env_var,
                    accept_risk,
                    purpose,
                    chains,
                    yes,
                ) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Rm {
                name,
                yes,
                keep_remote,
            } => {
                if let Err(e) = commands::rm::run(&name, yes, keep_remote) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Link { action } => {
                let result = match action {
                    LinkAction::Add { wallet, label, url } => {
                        commands::link::add(&wallet, &label, &url)
                    }
                    LinkAction::Rm { wallet, label } => commands::link::remove(&wallet, &label),
                    LinkAction::Ls { wallet } => commands::link::list(&wallet),
                };
                if let Err(e) = result {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Tag { name, tag } => {
                if let Err(e) = commands::tag::add(&name, &tag) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Untag { name, tag } => {
                if let Err(e) = commands::tag::remove(&name, &tag) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Key { action } => {
                let result = match action {
                    KeyAction::Import => commands::key::import(),
                    KeyAction::Store { name } => commands::key::store(&name),
                    KeyAction::Check { name } => commands::key::check(name),
                    KeyAction::Scan { target } => commands::key::scan(&target),
                };
                if let Err(e) = result {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Screen {
                target,
                ens,
                open,
                sanctions,
            } => {
                if let Err(e) = commands::screen::run(&target, ens, open, sanctions) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Whois {
                target,
                ens,
                open,
                sanctions,
            } => {
                if let Err(e) = commands::screen::run(&target, ens, open, sanctions) {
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
            Commands::Audit { verbose, brief } => {
                if let Err(e) = commands::audit::run(verbose, brief) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Emergency => {
                if let Err(e) = commands::emergency::run() {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Rename { old, new } => {
                if let Err(e) = commands::rename::run(&old, &new) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Replace { name } => {
                if let Err(e) = commands::replace::run(&name) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Export { format, full } => {
                if let Err(e) = commands::export::run(&format, full) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Open {
                name,
                ui,
                portfolio,
                approvals,
                chain,
                link,
            } => {
                if let Err(e) = commands::open::run(&name, ui, portfolio, approvals, chain, link) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Signer { action } => {
                let result = match action {
                    SignerAction::Add { multisig } => commands::signer::add(&multisig),
                    SignerAction::Rm { multisig, name } => {
                        commands::signer::remove(&multisig, &name)
                    }
                    SignerAction::Update {
                        multisig,
                        name,
                        device,
                        software,
                    } => commands::signer::update(&multisig, &name, device, software),
                };
                if let Err(e) = result {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Signers { name } => {
                if let Err(e) = commands::signer::show(&name) {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Identity { action } => {
                let result = match action {
                    IdentityAction::Add {
                        wallet,
                        identity_type,
                        value,
                        expires,
                    } => commands::identity::add(&wallet, &identity_type, &value, expires),
                    IdentityAction::Rm {
                        wallet,
                        identity_type,
                    } => commands::identity::remove(&wallet, &identity_type),
                    IdentityAction::Ls => commands::identity::list(),
                };
                if let Err(e) = result {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            Commands::Contact { action } => {
                let result = match action {
                    ContactAction::Add {
                        name,
                        address,
                        label,
                    } => commands::contact::add(&name, &address, label),
                    ContactAction::Rm { name } => commands::contact::remove(&name),
                    ContactAction::Ls => commands::contact::list(),
                };
                if let Err(e) = result {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
        },
    }
}
