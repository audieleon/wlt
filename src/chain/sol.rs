//! Solana key generation — Solana mainnet, devnet, and testnet share the
//! same address format (base58 ed25519 pubkey).
//!
//! Two generation modes mirror chain/evm.rs:
//!   - `generate_with_seed()` — BIP-39 mnemonic → Solana derivation path
//!     m/44'/501'/0'/0' → ed25519 keypair. Used for hot/warm/vault wallets.
//!   - `generate_raw()` — random keypair, no mnemonic. Burners.
//!
//! The "private key" stored in our system is the base58-encoded 64-byte
//! secret (the standard format Phantom and other wallets use for export).

use bip39::Mnemonic;
use solana_sdk::{
    derivation_path::DerivationPath,
    signature::{Keypair, Signer},
    signer::SeedDerivable,
};
use zeroize::{Zeroize, Zeroizing};

/// A generated Solana wallet with mnemonic seed phrase.
pub struct SolWalletWithSeed {
    pub address: String,
    pub private_key: String,
    pub mnemonic: String,
    pub derivation_path: String,
}

impl Drop for SolWalletWithSeed {
    fn drop(&mut self) {
        self.private_key.zeroize();
        self.mnemonic.zeroize();
    }
}

/// A generated Solana keypair without mnemonic (burners).
pub struct SolKeypair {
    pub address: String,
    pub private_key: String,
}

impl Drop for SolKeypair {
    fn drop(&mut self) {
        self.private_key.zeroize();
    }
}

/// Generate a new Solana wallet with a BIP-39 mnemonic.
///
/// Uses 24-word mnemonic (256 bits of entropy). The Phantom-compatible
/// derivation path is m/44'/501'/0'/0'.
///
/// Secret-handling invariant: the BIP-39 seed and the raw 64-byte
/// keypair bytes are wrapped in `Zeroizing<...>` so memory is wiped
/// on drop. The Solana SDK Keypair itself zeroizes on Drop.
pub fn generate_with_mnemonic() -> Result<SolWalletWithSeed, String> {
    let mnemonic =
        Mnemonic::generate(24).map_err(|e| format!("mnemonic generation failed: {}", e))?;
    let mnemonic_phrase = mnemonic.to_string();
    let seed: Zeroizing<[u8; 64]> = Zeroizing::new(mnemonic.to_seed(""));

    // Solana SDK derives directly from a seed via BIP-32 ed25519.
    // The standard Phantom path is m/44'/501'/0'/0' (account=0, change=0).
    let path = DerivationPath::new_bip44(Some(0), Some(0));
    let keypair = Keypair::from_seed_and_derivation_path(&*seed, Some(path))
        .map_err(|e| format!("derivation failed: {}", e))?;

    let address = keypair.pubkey().to_string();
    // Wrap the raw 64-byte keypair bytes in Zeroizing so the
    // intermediate buffer doesn't linger after we hand off the
    // base58-encoded string.
    let kp_bytes: Zeroizing<[u8; 64]> = Zeroizing::new(keypair.to_bytes());
    let private_key = bs58::encode(&*kp_bytes).into_string();

    Ok(SolWalletWithSeed {
        address,
        private_key,
        mnemonic: mnemonic_phrase,
        derivation_path: "m/44'/501'/0'/0'".to_string(),
    })
}

/// Import a Solana wallet from an existing BIP-39 mnemonic phrase.
/// Uses the Phantom-compatible m/44'/501'/0'/0' derivation path.
pub fn from_mnemonic(phrase: &str) -> Result<SolWalletWithSeed, String> {
    let mnemonic =
        Mnemonic::parse(phrase.trim()).map_err(|e| format!("Invalid mnemonic: {}", e))?;
    let mnemonic_phrase = mnemonic.to_string();
    let seed: Zeroizing<[u8; 64]> = Zeroizing::new(mnemonic.to_seed(""));

    let path = DerivationPath::new_bip44(Some(0), Some(0));
    let keypair = Keypair::from_seed_and_derivation_path(&*seed, Some(path))
        .map_err(|e| format!("derivation failed: {}", e))?;

    let address = keypair.pubkey().to_string();
    let kp_bytes: Zeroizing<[u8; 64]> = Zeroizing::new(keypair.to_bytes());
    let private_key = bs58::encode(&*kp_bytes).into_string();

    Ok(SolWalletWithSeed {
        address,
        private_key,
        mnemonic: mnemonic_phrase,
        derivation_path: "m/44'/501'/0'/0'".to_string(),
    })
}

/// Import a Solana keypair from an existing base58-encoded private key.
/// Solana private keys are 64 bytes (secret + public) base58-encoded,
/// which is the standard export format from Phantom, Solflare, etc.
pub fn from_private_key(key_str: &str) -> Result<SolKeypair, String> {
    let trimmed = key_str.trim();
    let key_bytes: Zeroizing<Vec<u8>> = Zeroizing::new(
        bs58::decode(trimmed)
            .into_vec()
            .map_err(|e| format!("Invalid base58 key: {}", e))?,
    );

    if key_bytes.len() != 64 {
        return Err(format!(
            "Solana key must be 64 bytes (base58 encoded), got {} bytes. \
             This is the standard format exported by Phantom, Solflare, etc.",
            key_bytes.len()
        ));
    }

    let keypair = Keypair::try_from(key_bytes.as_slice())
        .map_err(|e| format!("Invalid Solana keypair: {}", e))?;

    let address = keypair.pubkey().to_string();
    let kp_bytes: Zeroizing<[u8; 64]> = Zeroizing::new(keypair.to_bytes());
    let private_key = bs58::encode(&*kp_bytes).into_string();

    Ok(SolKeypair {
        address,
        private_key,
    })
}

/// Generate a raw Solana keypair without mnemonic (burners).
pub fn generate_raw() -> SolKeypair {
    let keypair = Keypair::new();
    let address = keypair.pubkey().to_string();
    // Same Zeroizing wrap as the mnemonic path so the intermediate
    // 64-byte keypair buffer doesn't linger.
    let kp_bytes: Zeroizing<[u8; 64]> = Zeroizing::new(keypair.to_bytes());
    let private_key = bs58::encode(&*kp_bytes).into_string();
    SolKeypair {
        address,
        private_key,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_generates_valid_pubkey() {
        let kp = generate_raw();
        // Solana pubkeys are 32-44 chars in base58
        assert!(kp.address.len() >= 32);
        assert!(kp.address.len() <= 44);
    }

    #[test]
    fn raw_generates_unique_keys() {
        let kp1 = generate_raw();
        let kp2 = generate_raw();
        assert_ne!(kp1.address, kp2.address);
    }

    #[test]
    fn raw_private_key_is_base58() {
        let kp = generate_raw();
        // Should decode without error and be 64 bytes
        let decoded = bs58::decode(&kp.private_key).into_vec().unwrap();
        assert_eq!(decoded.len(), 64);
    }

    #[test]
    fn mnemonic_generates_24_words() {
        let w = generate_with_mnemonic().unwrap();
        assert_eq!(w.mnemonic.split_whitespace().count(), 24);
    }

    #[test]
    fn mnemonic_generates_valid_pubkey() {
        let w = generate_with_mnemonic().unwrap();
        assert!(w.address.len() >= 32);
        assert!(w.address.len() <= 44);
    }

    #[test]
    fn mnemonic_uses_phantom_path() {
        let w = generate_with_mnemonic().unwrap();
        assert_eq!(w.derivation_path, "m/44'/501'/0'/0'");
    }
}
