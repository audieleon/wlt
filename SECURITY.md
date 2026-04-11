# Security Policy

`wlt` manages cryptocurrency wallet metadata and, in some configurations,
private keys. Treat security issues here as you would for any wallet
software.

## Threat model

`wlt` is a personal CLI run on a single user's local machine. The intended
trust boundary is:

- **Trusted:** the user, their unlocked Bitwarden vault, the local SQLite
  cache at `~/Library/Application Support/wlt/` (macOS) or
  `~/.local/share/wlt/` (Linux), the user's RPC providers (Alchemy, Infura,
  public endpoints), and the Chainalysis sanctions API.
- **Untrusted:** anything else, including other local users on a shared
  machine and any process running outside the user's UID.

`wlt` is **not** designed for:

- Multi-user shared installations
- Server / daemon deployments
- Use as a hot wallet for active dapp interaction (it is a tracking and
  recovery tool, not a signer)
- Custody of large balances without an additional hardware signer

## What `wlt` defends against

- **Local file disclosure on multi-user systems** — data files are written
  with `0600` permissions so other local users cannot read your wallet
  metadata, RPC API keys, or device config.
- **Concurrent invocation races** — `wlt sync` takes an exclusive file
  lock at `data_dir/sync.lock` so two simultaneous syncs cannot create
  duplicate Bitwarden items.
- **Database corruption** — SQLite is opened in WAL mode so concurrent
  reads + a single writer don't block; pull operations are wrapped in
  destructive deletes that are recoverable from Bitwarden.
- **Plain-text shell history leakage** — secret-bearing commands
  (`wlt key import`, `wlt key store`) read from stdin only, never the
  command line, so private keys and seed phrases never enter `~/.bash_history`.
- **In-memory secret retention** — private keys and mnemonics are
  zeroized after use via the `zeroize` crate.
- **Address mistyping** — `wlt key import` verifies that a derived address
  matches the wallet record before staging the key.

## What `wlt` does NOT defend against

- **An attacker with code execution as your user** — wlt has no privilege
  separation. If your shell is compromised, your wallet data and any
  unlocked Bitwarden session are accessible.
- **A compromised Bitwarden vault** — wlt trusts every wlt-tagged item it
  pulls from `Wallets/*` folders. A vault attacker can plant decoy items.
- **Side channels** — wlt does not implement constant-time operations
  beyond what `k256` and `solana-sdk` provide. Don't run it on a shared
  CPU under hostile load.
- **A malicious dependency** — the supply chain is `cargo install --git`
  + the lockfile. There is no signature verification of the Rust toolchain
  or crates.

## Reporting a vulnerability

**Do not file public issues for security bugs.**

Use [GitHub Security Advisories](https://github.com/audieleon/wlt/security/advisories/new)
to report privately. Include:

1. A description of the vulnerability and its impact
2. Steps to reproduce, ideally with a minimal example
3. The affected version (`wlt --version`) and platform
4. Whether a CVE has already been requested

You should expect an acknowledgement within 72 hours. Coordinated
disclosure timelines are negotiable; the default is 90 days from report
to public disclosure, shorter for actively exploited issues.

## Out of scope

- Issues that require physical access to an unlocked machine
- Theoretical attacks against `bw`, `bitwarden`, or the SQLite engine
  themselves (please report those upstream)
- Attacks that require the user to paste their seed phrase into a public
  terminal output

## Security contact

Use [GitHub Security Advisories](https://github.com/audieleon/wlt/security/advisories/new)
for private disclosure. Public security questions (no exploit details)
are welcome on the issue tracker.
