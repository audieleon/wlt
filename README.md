# wlt

A personal command-line wallet manager. Track, audit, and recover the
cryptocurrency wallets scattered across your life — EVM, Solana, and
Bitcoin — with [Bitwarden](https://bitwarden.com/) as the durable
encrypted store and a local SQLite cache for fast queries.

`wlt` is a **tracking and recovery tool**, not a transaction signer. It
holds metadata, journal entries, signer maps, and (optionally) keys for
disposable burner wallets. For everyday signing use your hardware wallet
or wallet software of choice — `wlt` keeps a faithful map of which
wallet does what, where its key lives, and what's happened to it.

## Why

I lost access to a long-standing hot wallet and most of my Web3 identity
in early 2026. Months of digging, rebuilding, and thinking about wallet
hygiene produced this CLI. The design goal: a tool that makes it
genuinely hard to lose track of, or accidentally drain, the wallets you
actually care about — and easy to recover from a dead laptop.

## Features

- **Wallet creation and import** — generate fresh EVM and Solana wallets,
  or import existing ones via seed phrase or private key (read from
  stdin only — never the command line, so secrets stay out of shell
  history)
- **Recovery verified** — `wlt key import` derives the address from a
  seed phrase using the same `m/44'/60'/0'/0/0` path as MetaMask, Trust
  Wallet, and Ledger Live. The derivation is asserted against the
  canonical 12-word "abandon" BIP-39 test vector
- **Tier-based hygiene** — `vault`, `warm`, `hot`, `burner` tiers drive
  audit warnings, key storage requirements, and visual emphasis
- **Multisig support** — Gnosis Safe (EVM) and Squads (Solana) with
  signer maps tracking which device, browser profile, and software
  holds each key
- **Bitwarden round-trip** — `wlt sync --push` writes wallets to
  `Wallets/{Owner}` folders in your vault, `wlt sync --pull` rebuilds
  the local cache from Bitwarden on a new machine
- **On-chain activity scanning** — `wlt scan` polls every supported
  chain via your configured RPC endpoints and detects new transactions
  via cheap nonce probes plus optional rich detail via Alchemy
- **Address lookup** — `wlt screen <address>` does local lookup, ENS
  reverse resolution (with forward verification), Chainalysis sanctions
  screening, and prints clickable explorer URLs in modern terminals
- **Interactive TUI** — `wlt tui` opens a navigable two-pane view with
  filter, status mutations, journal entry, and tag editing
- **Health audits** — `wlt audit` flags compromised wallets, missing
  seed backups, vault multisigs without signers, stale audits, and more
- **Status transitions** — `wlt compromise/retire/activate <name>`
  with automatic journal entries and visual styling
- **Emergency runbook** — `wlt emergency` displays a step-by-step
  response checklist for key compromise, with per-wallet revoke.cash
  links pre-filled

## Requirements

- **Rust toolchain** — stable, 1.75 or later (for `IsTerminal`)
- **Bitwarden CLI (`bw`)** — `wlt` cannot run without it. Install via
  `brew install bitwarden-cli` (macOS) or [the official package](https://bitwarden.com/help/cli/)
- **A Bitwarden account** — free tier is fine
- **Optional: Alchemy API key** — for rich activity scanning. The free
  tier covers personal use comfortably. Public RPC fallbacks work
  without a key but are rate-limited

`wlt` runs on macOS and Linux. Windows is untested.

## Installation

### From source (recommended)

```bash
git clone https://github.com/audieleon/wlt.git
cd wlt
cargo install --path .
```

This builds a release binary and installs it to `~/.cargo/bin/wlt`.

### First-time setup

```bash
# 1. Make sure Bitwarden CLI is installed and authenticated
brew install bitwarden-cli           # or your package manager
bw login                              # one-time
export BW_SESSION=$(bw unlock --raw)  # per-session

# 2. Initialize wlt
wlt init

# 3. Configure RPC endpoints (optional but recommended)
wlt rpc alchemy YOUR_ALCHEMY_KEY      # bulk-populate 8 mainnets
wlt rpc public                        # fill gaps with free public endpoints
wlt rpc test all                      # verify connectivity
```

## Quick start

```bash
# Generate a new EVM wallet (interactive)
wlt create evm

# Track an existing address
wlt register evm fortress-main \
  --address 0x9abc... \
  --tier vault \
  --owner personal

# Import a wallet you already have (reads seed/key from stdin)
wlt key import

# List wallets
wlt ls
wlt ls --tier vault
wlt ls --owner w3

# See full detail
wlt show fortress-main

# Look up any address — wallet, contact, or raw input
wlt screen 0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045 --ens

# Add a journal entry
wlt note fortress-main "Funded with 5 ETH from coinbase"
wlt note fortress-main "Sent 1 ETH" --tx 0xabc... --tx-chain eth

# Sync to Bitwarden
wlt sync --push

# Pull on a new machine
wlt sync --pull

# Run a health audit
wlt audit

# Open the interactive TUI
wlt tui

# Get the address for clipboard pipelines
wlt addr fortress-main | pbcopy
wlt addr fortress-main --copy   # one-step
```

For the full command list:

```bash
wlt --help
```

## Architecture

```
┌─────────────────────────────────────────────────────────────┐
│                      Bitwarden Vault                        │
│  (source of truth, encrypted, recoverable on any machine)   │
│                                                             │
│   Wallets/Personal/   fortress-main, street-dev, ...        │
│   Wallets/W3/         testnet-burner, deploy-key, ...       │
│   Wallets/Test/       sync-test, ...                        │
└──────────────────┬──────────────────────────┬───────────────┘
                   │                          │
              wlt sync                     wlt sync
              --push                       --pull
                   │                          │
                   ▼                          ▼
┌─────────────────────────────────────────────────────────────┐
│             Local SQLite cache (rebuildable)                │
│       ~/Library/Application Support/wlt/wallets.db          │
│                                                             │
│  wallets │ signers │ identities │ journal │ wallet_activity │
└─────────────────────────────────────────────────────────────┘
                   │
                   │  reads
                   ▼
       wlt ls / show / scan / audit / screen / tui / ...
```

**Bitwarden is the durable store.** All wallet metadata, journal entries,
signer maps, and tags live there as plain-text notes inside login items.
The local SQLite database is a rebuildable cache for fast queries — wipe
it and `wlt sync --pull` reconstructs everything from your vault.

**Private keys are mostly NOT in wlt.** For vault and warm wallets, keys
live in your hardware device or wallet software. For burners, keys
optionally live in Bitwarden's password field. For everything else,
`wlt` records the address, the seed_ref (where you wrote down the seed),
and the device that holds the key — never the key itself.

**Local files are 0600.** `wallets.db`, `rpc.toml`, `config.toml`, and
`device.json` are written with user-only read/write permissions to
defend against other local users on multi-user systems.

## Data location

| Platform | Path |
|---|---|
| macOS | `~/Library/Application Support/wlt/` |
| Linux | `~/.local/share/wlt/` |

Files in this directory:
- `wallets.db` — SQLite cache (gitignored, rebuildable)
- `rpc.toml` — RPC endpoint configuration including API keys
- `config.toml` — general settings including any Chainalysis API key
- `device.json` — per-device identity for the dashboard
- `sync.lock` — exclusive lock for `wlt sync` operations
- `backup-*.csv` — created by `wlt sync --backup --pull`

## Security

`wlt` manages cryptocurrency wallet metadata and, in some configurations,
private keys. See [SECURITY.md](SECURITY.md) for the threat model,
defenses, and vulnerability reporting policy.

The codebase is `#![forbid(unsafe_code)]` and CI runs `cargo clippy
-- -D warnings` on every PR. There are no `unsafe` blocks anywhere in
the crate.

## Development

```bash
# Build and run all tests
cargo test

# Lint check (matches CI)
cargo clippy --all-targets -- -D warnings

# Format check
cargo fmt --all -- --check

# End-to-end functional tests (drives the binary)
./test-e2e.sh
```

`test-e2e.sh` wipes and rebuilds local state, so back up any real data
before running it.

## Contributing

Issues and PRs welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md)
first. For security issues, follow the disclosure process in
[SECURITY.md](SECURITY.md).

## License

MIT — see [LICENSE](LICENSE).

## Acknowledgments

- [`ratatui`](https://github.com/ratatui-org/ratatui) for the TUI
- [`rusqlite`](https://github.com/rusqlite/rusqlite) for the cache
- [`solana-sdk`](https://github.com/anza-xyz/agave) and
  [`k256`](https://github.com/RustCrypto/elliptic-curves) for crypto
- [Bitwarden](https://bitwarden.com/) for the encrypted store
- [Chainalysis Free Sanctions API](https://www.chainalysis.com/free-cryptocurrency-sanctions-screening-tools/)
  for sanctions screening
