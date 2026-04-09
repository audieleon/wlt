# wlt

Personal wallet management CLI. Create, track, and audit crypto wallets across EVM, Solana, and Bitcoin.

## Install

```bash
cargo install --path .
```

## Quick start

```bash
wlt init                        # first-time setup, connects to Bitwarden
wlt create evm                  # generate a new EVM wallet (interactive)
wlt register safe               # track a Gnosis Safe multisig
wlt ls                          # list all wallets
wlt show fortress-main          # full detail
wlt audit                       # health check
```

## Architecture

Bitwarden is the source of truth. Local SQLite is a rebuildable cache. Private keys for burner wallets are stored in Bitwarden. All other keys live in wallet software or physical backups — never on disk.

See `wlt help` for the full command list.
