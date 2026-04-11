// Dump the Safe SDK's internal addresses for a given Safe version.
// Use this when adding support for a new Safe version to wlt's
// chain/safe.rs — it tells you the canonical factory, L1 singleton,
// L2 singleton, and fallback handler addresses straight from the
// reference implementation.
//
// Usage:
//   npm install
//   node dump.mjs --safe-version 1.4.1
//   node dump.mjs --safe-version 1.3.0
//
// The output is the four addresses you'd hardcode into chain/safe.rs:
//   SAFE_PROXY_FACTORY_<version>
//   SAFE_SINGLETON_L1_<version>
//   SAFE_SINGLETON_L2_<version>
//   SAFE_FALLBACK_HANDLER_<version>
//
// Cross-check by querying both an L1 chain (eth) and an L2 chain
// (base) — the factory and singletons should match across chains
// because they're deployed via the deterministic Singleton Factory.

import {
  SafeProvider,
  getSafeProxyFactoryContract,
  getSafeContract,
  getCompatibilityFallbackHandlerContract,
} from '@safe-global/protocol-kit'

function arg(name, def) {
  const idx = process.argv.indexOf('--' + name)
  if (idx === -1 || idx === process.argv.length - 1) {
    if (def !== undefined) return def
    console.error('Missing required arg: --' + name)
    process.exit(1)
  }
  return process.argv[idx + 1]
}

const safeVersion = arg('safe-version', '1.4.1')

const ethProvider = new SafeProvider({ provider: 'https://eth.llamarpc.com' })
const baseProvider = new SafeProvider({ provider: 'https://mainnet.base.org' })

console.log(`=== Safe ${safeVersion} canonical addresses ===`)
console.log()

try {
  const factoryEth = await getSafeProxyFactoryContract({
    safeProvider: ethProvider,
    safeVersion,
    chainId: '1',
  })
  const factoryBase = await getSafeProxyFactoryContract({
    safeProvider: baseProvider,
    safeVersion,
    chainId: '8453',
  })
  console.log('SafeProxyFactory:')
  console.log('  ethereum:', factoryEth.getAddress())
  console.log('  base:    ', factoryBase.getAddress())
  if (factoryEth.getAddress() !== factoryBase.getAddress()) {
    console.log('  ⚠ FACTORY DIFFERS BETWEEN CHAINS')
  }
  console.log()

  const singletonL1 = await getSafeContract({
    safeProvider: ethProvider,
    safeVersion,
    isL1SafeSingleton: true,
    chainId: '1',
  })
  const singletonL2OnEth = await getSafeContract({
    safeProvider: ethProvider,
    safeVersion,
    isL1SafeSingleton: false,
    chainId: '1',
  })
  const singletonL2OnBase = await getSafeContract({
    safeProvider: baseProvider,
    safeVersion,
    isL1SafeSingleton: false,
    chainId: '8453',
  })
  console.log('Safe singleton (Safe.sol, L1 mode):')
  console.log('  ethereum:', singletonL1.getAddress())
  console.log()
  console.log('SafeL2 singleton (SafeL2.sol, L2 mode):')
  console.log('  ethereum:', singletonL2OnEth.getAddress())
  console.log('  base:    ', singletonL2OnBase.getAddress())
  if (singletonL2OnEth.getAddress() !== singletonL2OnBase.getAddress()) {
    console.log('  ⚠ L2 SINGLETON DIFFERS BETWEEN CHAINS')
  }
  console.log()

  const fallbackEth = await getCompatibilityFallbackHandlerContract({
    safeProvider: ethProvider,
    safeVersion,
    chainId: '1',
  })
  const fallbackBase = await getCompatibilityFallbackHandlerContract({
    safeProvider: baseProvider,
    safeVersion,
    chainId: '8453',
  })
  console.log('CompatibilityFallbackHandler:')
  console.log('  ethereum:', fallbackEth.getAddress())
  console.log('  base:    ', fallbackBase.getAddress())
  if (fallbackEth.getAddress() !== fallbackBase.getAddress()) {
    console.log('  ⚠ FALLBACK HANDLER DIFFERS BETWEEN CHAINS')
  }
} catch (e) {
  console.error('SDK call failed:', e.message)
  console.error(e.stack)
  process.exit(1)
}
