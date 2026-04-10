# Contributing to wlt

Thanks for taking an interest. `wlt` is a personal tool that's been
released publicly because the design might be useful to others. The
contribution model is small and direct.

## Before you start

For anything substantial, please open an issue first to discuss the
approach. `wlt` has strong opinions about its threat model and scope —
not every reasonable feature belongs here.

For small fixes (typos, clippy warnings, broken docs, obvious bugs),
just send a PR.

## Setup

```bash
git clone https://github.com/audieleon/wlt.git
cd wlt
cargo build
cargo test
```

You'll need:
- Rust stable, 1.75 or later
- For e2e tests: Bitwarden CLI installed (no auth required for the
  tests, they don't actually call `bw`)

## Making a change

1. **Create a branch:** `git checkout -b your-feature-name`
2. **Write the code.** Follow the existing patterns — `wlt` is small
   enough that grep is your guide.
3. **Add tests.** Unit tests live next to the code in `#[cfg(test)]`
   modules. End-to-end CLI tests live in `test-e2e.sh`.
4. **Run the gates locally:**
   ```bash
   cargo fmt --all
   cargo clippy --all-targets -- -D warnings
   cargo test
   ./test-e2e.sh
   ```
5. **Open a PR** with a clear description of what changed and why.

CI runs the same gates on every push and PR. PRs with failing CI won't
be merged.

## Code style

- **Run `cargo fmt`.** No exceptions.
- **`cargo clippy -- -D warnings` must pass.** Add `#[allow(clippy::...)]`
  with a comment explaining why if a warning is genuinely a false
  positive in context.
- **No `unsafe` code.** The crate has `#![forbid(unsafe_code)]` at the
  root. Don't relax this without a very good reason and reviewer
  agreement.
- **Tests for new behavior.** Especially for anything that touches
  the model, parser, or recovery paths. Crypto code changes need
  known-vector tests.

## Commit messages

- **Title under 50 characters**, body wrapped at 72.
- **No conventional commit prefixes** (no `feat:`, `fix:`, etc.).
- **Explain the why**, not just the what — the diff shows what.
- **No emoji or branding** in commit messages.

Example:

```
Add wlt key check audit

Adds a read-only command that surfaces wallets with no key storage
configured, vault wallets missing seed_ref backups, and any wallet
where the storage doesn't match its tier.
```

## Adding a new chain

Adding a new EVM or Solana chain is one entry in
`src/chain/registry.rs::CHAINS`. Pick the canonical name (matching the
chain's marketing identity), find a public RPC, and add the explorer
URL pattern. The chain will automatically be available to:

- `wlt rpc set <new-chain> <url>`
- `wlt rpc public` for default endpoints
- `wlt rpc test` for connectivity checks
- `wlt scan` if it matches a wallet's chain_family
- `wlt show` and `wlt screen` explorer links

If the chain's `chain_family` differs from EVM or Solana, you may also
need to add a variant to `src/model.rs::ChainFamily` and update the
matching `Display` and `FromStr` impls.

## Adding a new command

1. Create `src/commands/your_command.rs` with a `pub fn run(...) -> Result<(), String>`
2. Add `pub mod your_command;` to `src/commands/mod.rs`
3. Add a `Commands::YourCommand { ... }` variant to `src/main.rs::Commands`
4. Add the dispatch arm in the main `match cli.command` block
5. Update `test-e2e.sh` with at least one happy-path test
6. Update the README quickstart if it's a user-facing feature

## What's out of scope

`wlt` deliberately does NOT do:

- **Transaction signing or broadcasting.** Use your hardware wallet.
- **Custody of large balances.** It's a tracking tool, not a custodian.
- **Multi-user installations.** Single-user by design.
- **Server / daemon mode.** No background processes, no agents.
- **Other password managers.** Bitwarden is the supported store.
  Adding 1Password or KeePassXC support would mean rewriting the
  storage layer; if you want to do that, please open an issue first
  with the design.
- **Per-key encryption beyond what Bitwarden provides.** wlt trusts
  Bitwarden for at-rest encryption.

## Reporting bugs

Please include:
1. Output of `wlt --version`
2. Operating system and version
3. The command you ran
4. The expected behavior and the actual behavior
5. Any error messages, with secrets redacted

For security bugs, follow [SECURITY.md](SECURITY.md) instead.

## Thanks

Even pointing out a typo in the README is a real contribution.
