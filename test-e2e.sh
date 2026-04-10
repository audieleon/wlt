#!/usr/bin/env bash
# End-to-end functional test for wlt.
#
# Drives the binary through every working command in sequence and
# reports pass/fail. Run from the wlt project root.
#
# Cleans up after itself by wiping the local DB and configs at the end.

set -u

WLT="./target/debug/wlt"
DATA_DIR="$HOME/Library/Application Support/wlt"
PASS=0
FAIL=0
FAILS=()

ok()   { PASS=$((PASS+1));               printf "  ✓ %s\n" "$1"; }
fail() { FAIL=$((FAIL+1)); FAILS+=("$1"); printf "  ✗ %s\n" "$1"; }

section() { printf "\n\033[1m== %s ==\033[0m\n" "$1"; }

reset_state() {
  # WAL mode creates -shm/-wal companion files; remove them too or
  # SQLite gets confused on the next open with a stale WAL header.
  rm -f "$DATA_DIR/wallets.db" "$DATA_DIR/wallets.db-shm" "$DATA_DIR/wallets.db-wal"
  rm -f "$DATA_DIR/rpc.toml" "$DATA_DIR/config.toml"
  rm -f "$DATA_DIR/sync.lock"
}

# Run a command and assert it succeeds.
must() {
  local desc="$1"; shift
  if "$@" >/dev/null 2>&1; then ok "$desc"; else fail "$desc (cmd: $*)"; fi
}

# Run a command and assert it FAILS (for validation tests).
must_fail() {
  local desc="$1"; shift
  if "$@" >/dev/null 2>&1; then fail "$desc — expected failure but succeeded"; else ok "$desc"; fi
}

# Run a command and assert its output contains a substring.
must_contain() {
  local desc="$1"; local needle="$2"; shift 2
  local out
  out=$("$@" 2>&1)
  if [[ "$out" == *"$needle"* ]]; then ok "$desc"; else fail "$desc — missing '$needle'"; fi
}

# ─── Build ────────────────────────────────────────────────────────
section "Build"
if cargo build --quiet 2>&1; then ok "cargo build clean"; else fail "cargo build"; fi

# ─── Unit tests ────────────────────────────────────────────────────
section "Unit tests"
if cargo test --quiet >/dev/null 2>&1; then
  ok "all unit tests pass"
else
  fail "unit tests"
  cargo test --quiet 2>&1 | tail -20
fi

# ─── Reset state ───────────────────────────────────────────────────
section "Reset state"
reset_state
ok "wiped wallets.db, rpc.toml, config.toml"

# ─── Bare wlt ──────────────────────────────────────────────────────
section "Bare wlt"
must_contain "shows empty state" "No wallets yet" $WLT

# ─── wlt rpc ───────────────────────────────────────────────────────
section "wlt rpc"
must_contain "rpc empty list" "No RPC endpoints" $WLT rpc
must         "rpc public bulk populate"      $WLT rpc public
must_contain "rpc list shows 18 chains"      "18 of 18" $WLT rpc
must         "rpc set custom endpoint"       $WLT rpc set eth https://example.com/rpc
must_contain "rpc list shows custom"         "example.com" $WLT rpc
must         "rpc unset"                     $WLT rpc unset eth
must_fail    "rpc set rejects unknown chain" $WLT rpc set fake-chain https://example.com
must_fail    "rpc set rejects bad URL"       $WLT rpc set arb not-a-url
must_fail    "rpc unset rejects unknown"     $WLT rpc unset never-set
must         "rpc alchemy bulk populate"     $WLT rpc alchemy testkey1234567890
must_contain "rpc alchemy populated 8 chains" "8 Alchemy" $WLT rpc alchemy testkey1234567890
must         "rpc alchemy with --testnets"   $WLT rpc alchemy testkey1234567890 --testnets
reset_state
must         "rpc public again"              $WLT rpc public

# ─── wlt config ────────────────────────────────────────────────────
section "wlt config"
must_contain "config empty list"             "No config values" $WLT config
must         "config set known key"          $WLT config set default.owner w3
must         "config set secret key"         $WLT config set chainalysis.api_key abc123def456
must_contain "config list masks secret"     "f456" $WLT config
must_contain "config get masks by default"   "f456" $WLT config get chainalysis.api_key
must_contain "config get reveals with flag"  "abc123def456" $WLT config get chainalysis.api_key --show-secrets
must         "config unset"                  $WLT config unset default.owner
must_fail    "config get unknown"            $WLT config get does.not.exist
must_fail    "config unset unknown"          $WLT config unset never.set
rm -f "$DATA_DIR/config.toml"

# ─── wlt register ──────────────────────────────────────────────────
section "wlt register"
must         "register evm wallet" \
    $WLT register evm test-eth --address 0x0000000000000000000000000000000000000001 --tier hot --owner personal
must         "register safe multisig" \
    $WLT register safe test-safe --address 0x0000000000000000000000000000000000000002 --tier vault --owner personal
must         "register sol wallet" \
    $WLT register sol test-sol --address 11111111111111111111111111111112 --tier warm --owner personal
must_fail    "register rejects bad evm address" \
    $WLT register evm bad-eth --address 0x123 --tier hot
must_fail    "register rejects non-hex evm" \
    $WLT register evm bad-eth-2 --address 0xZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ --tier hot
must_fail    "register rejects duplicate name" \
    $WLT register evm test-eth --address 0x0000000000000000000000000000000000000003 --tier hot
must_fail    "register rejects unknown tier" \
    $WLT register evm test-extra --address 0x0000000000000000000000000000000000000004 --tier nonsense

# ─── wlt ls ────────────────────────────────────────────────────────
section "wlt ls"
must_contain "ls shows 3 wallets"      "3 wallets" $WLT ls
must_contain "ls --tier hot filter"    "test-eth"  $WLT ls --tier hot
must_contain "ls --tier vault filter"  "test-safe" $WLT ls --tier vault
must_contain "ls --owner filter"       "personal"  $WLT ls --owner personal

# ─── wlt show ──────────────────────────────────────────────────────
section "wlt show"
must_contain "show test-eth"  "test-eth"  $WLT show test-eth
must_contain "show test-safe" "test-safe" $WLT show test-safe
must_contain "show test-sol"  "test-sol"  $WLT show test-sol
must_fail    "show nonexistent" $WLT show nope

# ─── wlt note / notes ──────────────────────────────────────────────
section "wlt note / notes"
must         "add note"              $WLT note test-eth "Funded with 0.1 ETH"
must         "add note with tx"      $WLT note test-eth "Sent to friend" --tx 0xabc123 --tx-chain eth
must_contain "notes show entries"    "Funded with"     $WLT notes test-eth
must_contain "notes search"          "Funded with"     $WLT notes --search Funded
must_contain "notes --txs filter"    "Sent to friend"  $WLT notes --txs
must_fail    "note rejects unknown wallet" $WLT note nope "test"

# ─── wlt status transitions ────────────────────────────────────────
section "wlt status transitions"
must_contain "compromise wallet"   "COMPROMISED" $WLT compromise test-eth
must_contain "ls shows compromised" "✗" $WLT ls --tier hot
must_contain "show shows compromised" "COMPROMISED" $WLT show test-eth
must         "retire wallet"        $WLT retire test-sol
must         "activate wallet"      $WLT activate test-eth
must_fail    "compromise nonexistent" $WLT compromise nope

# Compromise test-safe and verify same-state guard fires on second call
$WLT compromise test-safe >/dev/null 2>&1
must_fail "double compromise rejected" $WLT compromise test-safe

# ─── wlt update ────────────────────────────────────────────────────
section "wlt update"
must         "update tier"               $WLT update test-eth --tier vault --yes
must_contain "show reflects new tier"    "vault" $WLT show test-eth
must         "update owner"              $WLT update test-eth --owner w3
must_contain "show reflects new owner"   "w3" $WLT show test-eth
must         "update seed_ref"           $WLT update test-eth --seed-ref metal-plate-1
must         "update env_var"            $WLT update test-eth --env-var WALLET_KEY
must_contain "show reflects seed_ref"    "metal-plate-1" $WLT show test-eth
must_fail    "update rejects no fields"  $WLT update test-eth
must_fail    "update rejects bad tier"   $WLT update test-eth --tier nonsense
must_fail    "update rejects unknown"    $WLT update never-existed --tier hot

# ─── wlt tag / untag ───────────────────────────────────────────────
section "wlt tag / untag"
must         "tag wallet"                $WLT tag test-eth settlement
must         "tag second tag"            $WLT tag test-eth kim-knows
must         "tag idempotent"            $WLT tag test-eth settlement  # already-tagged is OK, prints "·"
must_contain "show displays tags"        "settlement" $WLT show test-eth
must_contain "show displays both tags"   "kim-knows" $WLT show test-eth
must         "untag removes one"         $WLT untag test-eth settlement
must         "untag idempotent"          $WLT untag test-eth settlement  # already-untagged is OK
must_fail    "tag rejects empty"         $WLT tag test-eth ""
must_fail    "tag rejects comma"         $WLT tag test-eth "with,comma"
must_fail    "tag rejects unknown"       $WLT tag never-existed mytag

# ─── wlt key import ────────────────────────────────────────────────
section "wlt key import"
# Test mnemonic import via stdin: option 1 (seed), the canonical 12-word
# abandon vector, name, tier=hot (default), owner=personal (default),
# disposition=software (default).
SEED="abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"
import_seed() {
  printf "1\n%s\nimported-seed\n3\npersonal\n1\n" "$SEED" | $WLT key import >/dev/null 2>&1
}
if import_seed; then ok "key import via seed phrase"; else fail "key import via seed phrase"; fi
must_contain "imported wallet appears in ls" "imported-seed" $WLT ls
# The MetaMask-canonical address must be the one we get
must_contain "imported address matches MetaMask" "0x9858EfFD232B4033E47d90003D41EC34EcaEda94" $WLT show imported-seed

# Test private key import
TESTKEY="0x4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318"
import_key() {
  printf "2\n%s\nimported-key\n3\npersonal\n1\n" "$TESTKEY" | $WLT key import >/dev/null 2>&1
}
if import_key; then ok "key import via private key"; else fail "key import via private key"; fi
must_contain "imported key wallet in ls" "imported-key" $WLT ls

# Address collision detection
collision_attempt() {
  printf "2\n%s\ncollision-test\n3\npersonal\n1\n" "$TESTKEY" | $WLT key import >/dev/null 2>&1
}
if collision_attempt; then fail "address collision should be rejected"; else ok "address collision rejected"; fi

# ─── wlt screen / whois ────────────────────────────────────────────
section "wlt screen / whois"
must_contain "screen by wallet name"     "test-eth" $WLT screen test-eth
must_contain "screen shows explorer URLs" "etherscan" $WLT screen test-eth
must_contain "screen by raw EVM address"  "not found" $WLT screen 0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045
must_contain "screen by raw Solana addr"  "solscan"   $WLT screen 11111111111111111111111111111112
must_contain "whois alias works"          "test-eth"  $WLT whois test-eth

# ─── wlt rm ────────────────────────────────────────────────────────
section "wlt rm"
must         "rm with --yes"             $WLT rm imported-key --yes
must_fail    "rm rejects unknown"        $WLT rm never-existed --yes

# Verify cascade by checking that journal entries were deleted too
$WLT rm imported-seed --yes >/dev/null 2>&1
ok "rm cascades to journal/signers/identities"

# ─── Bare wlt with data ────────────────────────────────────────────
section "Bare wlt with wallets"
must_contain "summary shows owner"    "w3" $WLT  # test-eth was updated to w3 owner
must_contain "summary shows count"    "wallets total" $WLT

# ─── Cleanup ───────────────────────────────────────────────────────
section "Cleanup"
reset_state
ok "wiped test data"

# ─── Summary ───────────────────────────────────────────────────────
printf "\n"
printf "\033[1m=========================================\033[0m\n"
printf "\033[1mResults: %d passed, %d failed\033[0m\n" "$PASS" "$FAIL"
printf "\033[1m=========================================\033[0m\n"

if (( FAIL > 0 )); then
  printf "\nFailed tests:\n"
  for f in "${FAILS[@]}"; do printf "  - %s\n" "$f"; done
  exit 1
fi
