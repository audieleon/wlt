# Changelog

All notable changes to `wlt` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Initial public release preparation: LICENSE (MIT), SECURITY.md,
  CONTRIBUTING.md, comprehensive README, GitHub Actions CI workflow.
- `#![forbid(unsafe_code)]` at the crate root.
- File permission tightening: wallets.db, rpc.toml, config.toml, and
  device.json are now written with 0600 permissions on Unix.
- SQLite schema versioning via `_schema_version` table; migration
  scaffolding for future schema changes.
- Bitwarden notes format-version marker (`wlt-format=1`) to make
  parser-spoofing harder.
- `validate_owner` helper that restricts wallet owner names to
  `[A-Za-z0-9_-]{1,64}` to prevent path-traversal-shaped folder names
  in Bitwarden.
- `NO_COLOR` and `isatty()` respect: ANSI color output is disabled when
  stdout is piped.

### Changed
- Removed unused `alloy-signer` and `alloy-signer-local` dependencies,
  cutting hundreds of transitive crates.
- All command modules now use `crate::util::db()` instead of inline
  `let conn = local::init_db().map_err(...)?` (24-file refactor).
- Enum-to-string and string-to-enum conversions for `Tier`, `Status`,
  `KeyStorage`, etc. now use `Display` and `FromStr` impls; ~280 lines
  of duplicate helper code deleted.
- Cargo.toml now has full publication metadata (license, authors,
  repository, keywords, categories).

### Fixed
- Cargo.lock is committed for reproducible builds.
- 42 clippy warnings cleaned up; CI now runs `clippy -- -D warnings`.
- Magic numbers in audit (`STALE_AUDIT_DAYS`) and scan
  (`SCAN_CONFIRM_THRESHOLD`) are now named constants.

### Security
- See SECURITY.md for the full threat model and reporting policy.

## [0.1.0] - Pre-release

Initial development. See git history for the feature progression. The
first public release will be tagged once the items in `[Unreleased]`
above settle.
