// Predict a Safe address using the official @safe-global/protocol-kit
// reference implementation. Used to cross-check wlt's hand-rolled
// CREATE2 prediction in src/chain/safe.rs against the canonical
// Safe SDK output.
//
// Usage:
//   npm install
//   node predict.mjs \
//     --signers 0xAa..,0x84.. \
//     --threshold 1 \
//     --chain base \
//     --salt-nonce 0x77336c742d76616c69646174696f6e \
//     --safe-version 1.4.1
//
// Compare the address it prints to the output of:
//   wlt safe predict --signers ... --threshold ... --chain ... --salt-nonce ...
//
// They MUST match. If they don't, the constants in chain/safe.rs
// have drifted from the canonical reference and need to be fixed.

import { predictSafeAddress, SafeProvider } from '@safe-global/protocol-kit'

function arg(name, def) {
  const idx = process.argv.indexOf('--' + name)
  if (idx === -1 || idx === process.argv.length - 1) {
    if (def !== undefined) return def
    console.error('Missing required arg: --' + name)
    process.exit(1)
  }
  return process.argv[idx + 1]
}

const signersArg = arg('signers')
const threshold = parseInt(arg('threshold'), 10)
const chain = arg('chain')
const saltNonceHex = arg('salt-nonce', '0x0')
const safeVersion = arg('safe-version', '1.4.1')

const owners = signersArg.split(',').map(s => s.trim()).filter(Boolean)

// L1 vs L2 dispatch matches what the Safe Wallet UI does:
// - Ethereum mainnet → Safe (L1 singleton)
// - Everything else → SafeL2 (L2 singleton, emits indexer events)
const isL1 = ['eth', 'ethereum', 'mainnet'].includes(chain.toLowerCase())

const saltNonceDecimal = BigInt(saltNonceHex).toString(10)

const safeAccountConfig = { owners, threshold }
const safeDeploymentConfig = { saltNonce: saltNonceDecimal, safeVersion }

// Common chain ids — extend as needed.
const chainIds = {
  eth: 1n,
  ethereum: 1n,
  mainnet: 1n,
  base: 8453n,
  arb: 42161n,
  arbitrum: 42161n,
  opt: 10n,
  optimism: 10n,
  polygon: 137n,
  avax: 43114n,
}

const chainId = chainIds[chain.toLowerCase()]
if (!chainId) {
  console.error('Unknown chain:', chain)
  console.error('Known chains:', Object.keys(chainIds).join(', '))
  process.exit(1)
}

// Map chain → public RPC. The SDK uses this only to read the
// SafeProxyFactory's proxyCreationCode() — same thing wlt does.
const rpcUrls = {
  eth: 'https://eth.llamarpc.com',
  ethereum: 'https://eth.llamarpc.com',
  mainnet: 'https://eth.llamarpc.com',
  base: 'https://mainnet.base.org',
  arb: 'https://arb1.arbitrum.io/rpc',
  arbitrum: 'https://arb1.arbitrum.io/rpc',
  opt: 'https://mainnet.optimism.io',
  optimism: 'https://mainnet.optimism.io',
  polygon: 'https://polygon-rpc.com',
  avax: 'https://api.avax.network/ext/bc/C/rpc',
}
const rpcUrl = rpcUrls[chain.toLowerCase()]
if (!rpcUrl) {
  console.error('No RPC URL configured for chain:', chain)
  process.exit(1)
}

const safeProvider = new SafeProvider({ provider: rpcUrl })

try {
  const predicted = await predictSafeAddress({
    safeProvider,
    chainId,
    safeAccountConfig,
    safeDeploymentConfig,
    isL1SafeSingleton: isL1,
  })
  console.log(predicted)
} catch (e) {
  console.error('predictSafeAddress failed:', e.message)
  console.error(e.stack)
  process.exit(1)
}
