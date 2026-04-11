# Safe deployment predictor cross-checker

This is a small Node.js workspace that runs the official
`@safe-global/protocol-kit` reference implementation of
`predictSafeAddress`. Its purpose is to cross-check wlt's
hand-rolled CREATE2 prediction in `src/chain/safe.rs` against
the canonical Safe SDK output.

You should run it whenever you:

- **Add support for a new Safe contract version** to wlt
- **Modify the constants** in `src/chain/safe.rs`
- **Investigate a `wlt safe verify` mismatch**
- **Validate against a real or hypothetical recipe** before
  deploying a Safe with real funds

The Safe SDK is the source of truth. If wlt and the SDK
disagree on a predicted address for the same recipe, **wlt is
wrong**.

## Setup

```bash
cd tests/safe-validator
npm install
```

This installs `@safe-global/protocol-kit` and its transitive
dependencies into a local `node_modules/`. The directory is
gitignored — only `package.json`, `predict.mjs`, `dump.mjs`,
and this README are checked in.

## Predict a Safe address

Compute the predicted address for a recipe using the SDK:

```bash
node predict.mjs \
  --signers 0x1111111111111111111111111111111111111111,0x2222222222222222222222222222222222222222 \
  --threshold 1 \
  --chain base \
  --salt-nonce 0x1 \
  --safe-version 1.4.1
```

Then run wlt with the same recipe:

```bash
wlt safe predict \
  --signers warm-1,phone-1 \
  --threshold 1 \
  --chain base \
  --salt-nonce 0x1
```

(Substitute `warm-1,phone-1` for whatever local wallet names map
to those signer addresses in your own wallets table.)

The two addresses **must match**. If they don't, the
constants in `src/chain/safe.rs` have drifted from canonical.

## Dump the SDK's internal addresses

When adding a new Safe version, you need the four canonical
addresses: SafeProxyFactory, Safe singleton (L1), SafeL2
singleton (L2), and CompatibilityFallbackHandler. `dump.mjs`
queries the SDK and prints them all:

```bash
node dump.mjs --safe-version 1.4.1
```

Output:

```
=== Safe 1.4.1 canonical addresses ===

SafeProxyFactory:
  ethereum: 0x4e1DCf7AD4e460CfD30791CCC4F9c8a4f820ec67
  base:     0x4e1DCf7AD4e460CfD30791CCC4F9c8a4f820ec67

Safe singleton (Safe.sol, L1 mode):
  ethereum: 0x41675C099F32341bf84BFc5382aF534df5C7461a

SafeL2 singleton (SafeL2.sol, L2 mode):
  ethereum: 0x29fcB43b46531BcA003ddC8FCB67FFE91900C762
  base:     0x29fcB43b46531BcA003ddC8FCB67FFE91900C762

CompatibilityFallbackHandler:
  ethereum: 0xfd0732Dc9E303f09fCEf3a7388Ad10A83459Ec99
  base:     0xfd0732Dc9E303f09fCEf3a7388Ad10A83459Ec99
```

Hardcode these into `src/chain/safe.rs` and update the
dispatch functions (`factory_for_version`,
`singleton_for_chain`, `fallback_handler_for_version`) to
handle the new version string.

## ⚠ Per-chain address gotcha

Safe **1.4.1** is **chain-deterministic** — every supported
EVM chain gets the same factory, L1 singleton, L2 singleton,
and fallback handler addresses because the deployment uses
the canonical Singleton Factory. This makes hardcoded
constants in wlt easy: one set of four addresses works
everywhere.

Safe **1.3.0 is NOT chain-deterministic.** Run
`node dump.mjs --safe-version 1.3.0` to see for yourself —
the factory, L2 singleton, and fallback handler all differ
between Ethereum and Base. This is because v1.3.0 was
deployed before the Singleton Factory pattern was standard,
and the Safe team deployed it manually on each chain with
nonces that varied.

If wlt ever needs to support v1.3.0 (or any pre-deterministic
version), the constants must be **per-chain**, not just
per-version. That's a non-trivial dispatch change in
`chain/safe.rs`. Document this clearly when you add it.

The current SDK supports only `1.3.0` and `1.4.1` — there is
no `1.4.0` (it was an internal release that never shipped
publicly).

## Adding a new test vector to wlt

Once you've validated wlt's prediction against the SDK for
a specific recipe, bake it into wlt's regression test suite
so any future change to the constants or encoding fails fast:

1. Compute the predicted address with `predict.mjs`
2. Compute the encoded `setup()` calldata using the dump or
   by reading the SDK's `encodeSetupCallData` output
3. Add a new test in `src/chain/safe.rs::tests` matching the
   pattern in `known_vectors_match_safe_sdk_reference_implementation`
4. Run `cargo test chain::safe` and confirm it passes

The test should be **immutable** — if it ever fails, the fix
goes in `chain/safe.rs`, not in the test.

## Why a separate Node workspace and not pure Rust?

The Safe SDK is the canonical source of truth. Reimplementing
it in Rust just to test wlt's Rust implementation would
defeat the purpose — both could share the same bug. By
shelling out to the actual TypeScript SDK that powers the
Safe Wallet UI, we get a true cross-check against an
independent implementation maintained by the Safe team.

The Node workspace is small (one direct dependency) and
self-contained (`tests/safe-validator/node_modules/` is
gitignored). It only needs to be installed when you're
actively validating, not on every wlt build.
