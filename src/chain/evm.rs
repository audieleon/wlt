//! EVM key generation — Ethereum and EVM-compatible chains.
//!
//! Two generation modes:
//! - `generate_from_mnemonic()` — BIP-39 mnemonic → BIP-44 derivation → keypair.
//!   Used for hot/warm/vault wallets where the seed phrase is the backup.
//! - `generate_raw()` — random private key, no mnemonic. Used for burners
//!   where the key goes to Bitwarden and there's no seed to back up.

use bip32::DerivationPath;
use bip39::Mnemonic;
use k256::ecdsa::SigningKey;
use rand::rngs::OsRng;
use tiny_keccak::{Hasher, Keccak};
use zeroize::{Zeroize, Zeroizing};

/// A generated EVM wallet with mnemonic seed phrase.
pub struct EvmWalletWithSeed {
    pub address: String,
    pub private_key: String,
    pub mnemonic: String,
    pub derivation_path: String,
}

impl Drop for EvmWalletWithSeed {
    fn drop(&mut self) {
        self.private_key.zeroize();
        self.mnemonic.zeroize();
    }
}

/// A generated EVM keypair without mnemonic (for burners).
pub struct EvmKeypair {
    pub address: String,
    pub private_key: String,
}

impl Drop for EvmKeypair {
    fn drop(&mut self) {
        self.private_key.zeroize();
    }
}

/// Generate a new EVM wallet with a BIP-39 mnemonic.
///
/// Uses 24-word mnemonic (256 bits of entropy) and derives
/// the first account via BIP-44 path m/44'/60'/0'/0/0.
///
/// Secret-handling invariant: every intermediate buffer that holds
/// raw seed or key material is wrapped in `Zeroizing<...>` so the
/// memory is wiped on drop. A core dump or memory disclosure attack
/// against this process should not be able to recover the seed.
pub fn generate_with_mnemonic() -> EvmWalletWithSeed {
    let mnemonic = Mnemonic::generate(24).expect("mnemonic generation should not fail");
    let mnemonic_phrase = mnemonic.to_string();

    // BIP-39 seed (no passphrase) → BIP-44 derivation m/44'/60'/0'/0/0
    let seed: Zeroizing<[u8; 64]> = Zeroizing::new(mnemonic.to_seed(""));
    let path: DerivationPath = "m/44'/60'/0'/0/0".parse().expect("valid derivation path");
    let child_xprv =
        bip32::XPrv::derive_from_path(*seed, &path).expect("derivation should not fail");

    // Capture the raw 32-byte private key in a zeroizing wrapper so
    // the intermediate scalar bytes don't linger after the function
    // returns. The k256 SigningKey itself uses zeroizing storage, so
    // the danger is only the explicit `to_bytes()` call.
    let key_bytes: Zeroizing<[u8; 32]> = Zeroizing::new(child_xprv.private_key().to_bytes().into());
    let signing_key =
        SigningKey::from_bytes((&*key_bytes).into()).expect("derived key should be valid");

    let address = address_from_signing_key(&signing_key);
    let private_hex = format!("0x{}", hex::encode(*key_bytes));

    EvmWalletWithSeed {
        address,
        private_key: private_hex,
        mnemonic: mnemonic_phrase,
        derivation_path: "m/44'/60'/0'/0/0".to_string(),
    }
}

/// Generate a raw EVM keypair without mnemonic (for burners).
pub fn generate_raw() -> EvmKeypair {
    let signing_key = SigningKey::random(&mut OsRng);
    let address = address_from_signing_key(&signing_key);
    let private_hex = format!("0x{}", hex::encode(signing_key.to_bytes()));

    EvmKeypair {
        address,
        private_key: private_hex,
    }
}

/// Derive an EVM wallet from an existing BIP-39 mnemonic phrase.
/// Uses the standard m/44'/60'/0'/0/0 derivation path.
///
/// Same secret-handling invariant as `generate_with_mnemonic`: every
/// intermediate buffer that holds raw seed or key material is wrapped
/// in `Zeroizing<...>`.
pub fn from_mnemonic(phrase: &str) -> Result<EvmWalletWithSeed, String> {
    let mnemonic =
        Mnemonic::parse(phrase.trim()).map_err(|e| format!("Invalid mnemonic: {}", e))?;
    let mnemonic_phrase = mnemonic.to_string();

    let seed: Zeroizing<[u8; 64]> = Zeroizing::new(mnemonic.to_seed(""));
    let path: DerivationPath = "m/44'/60'/0'/0/0"
        .parse()
        .map_err(|e| format!("Invalid derivation path: {}", e))?;
    let child_xprv = bip32::XPrv::derive_from_path(*seed, &path)
        .map_err(|e| format!("Derivation failed: {}", e))?;

    let key_bytes: Zeroizing<[u8; 32]> = Zeroizing::new(child_xprv.private_key().to_bytes().into());
    let signing_key = SigningKey::from_bytes((&*key_bytes).into())
        .map_err(|e| format!("Invalid derived key: {}", e))?;

    let address = address_from_signing_key(&signing_key);
    let private_hex = format!("0x{}", hex::encode(*key_bytes));

    Ok(EvmWalletWithSeed {
        address,
        private_key: private_hex,
        mnemonic: mnemonic_phrase,
        derivation_path: "m/44'/60'/0'/0/0".to_string(),
    })
}

/// Derive the address at a specific BIP-44 derivation path from a
/// seed. Used by `wlt key scan` to check whether a target address
/// appears anywhere on a seed's derivation tree.
///
/// The path string must be a valid BIP-32 path like `m/44'/60'/0'/0/0`.
/// Only the address is returned — the private key is derived internally
/// but never exposed, and the intermediate bytes are zeroized.
pub fn address_at_path(seed: &[u8; 64], path_str: &str) -> Result<String, String> {
    let path: DerivationPath = path_str
        .parse()
        .map_err(|e| format!("Invalid derivation path '{}': {}", path_str, e))?;
    let child_xprv = bip32::XPrv::derive_from_path(seed, &path)
        .map_err(|e| format!("Derivation failed: {}", e))?;
    let key_bytes: Zeroizing<[u8; 32]> = Zeroizing::new(child_xprv.private_key().to_bytes().into());
    let signing_key = SigningKey::from_bytes((&*key_bytes).into())
        .map_err(|e| format!("Invalid derived key: {}", e))?;
    Ok(address_from_signing_key(&signing_key))
}

/// Derive an EVM keypair from an existing private key (hex string).
/// Accepts with or without 0x prefix.
///
/// The decoded raw bytes are kept in a `Zeroizing<Vec<u8>>` so the
/// memory is wiped on drop instead of lingering as a dangling secret.
pub fn from_private_key(hex_str: &str) -> Result<EvmKeypair, String> {
    let cleaned = hex_str.trim().strip_prefix("0x").unwrap_or(hex_str.trim());
    if cleaned.len() != 64 {
        return Err(format!(
            "Invalid private key length: expected 64 hex chars (got {})",
            cleaned.len()
        ));
    }
    let bytes: Zeroizing<Vec<u8>> =
        Zeroizing::new(hex::decode(cleaned).map_err(|e| format!("Invalid hex: {}", e))?);
    let signing_key = SigningKey::from_bytes(bytes.as_slice().into())
        .map_err(|e| format!("Invalid private key: {}", e))?;

    let address = address_from_signing_key(&signing_key);
    // signing_key.to_bytes() returns a FieldBytes that itself derefs
    // through GenericArray; wrap the round-trip in Zeroizing so the
    // hex encoder doesn't operate on a non-zeroizing intermediate.
    let key_bytes: Zeroizing<[u8; 32]> = Zeroizing::new(signing_key.to_bytes().into());
    let private_hex = format!("0x{}", hex::encode(*key_bytes));

    Ok(EvmKeypair {
        address,
        private_key: private_hex,
    })
}

/// Derive checksummed address from a signing key.
fn address_from_signing_key(signing_key: &SigningKey) -> String {
    let verifying_key = signing_key.verifying_key();
    let public_bytes = verifying_key.to_encoded_point(false);
    let public_uncompressed = &public_bytes.as_bytes()[1..];

    let mut hasher = Keccak::v256();
    let mut hash = [0u8; 32];
    hasher.update(public_uncompressed);
    hasher.finalize(&mut hash);

    checksum_address(&hash[12..])
}

/// EIP-55 checksummed address from raw 20-byte address.
fn checksum_address(addr: &[u8]) -> String {
    let addr_hex = hex::encode(addr);

    let mut hasher = Keccak::v256();
    let mut hash = [0u8; 32];
    hasher.update(addr_hex.as_bytes());
    hasher.finalize(&mut hash);
    let hash_hex = hex::encode(hash);

    let mut checksummed = String::with_capacity(42);
    checksummed.push_str("0x");

    for (i, c) in addr_hex.chars().enumerate() {
        let hash_nibble = u8::from_str_radix(&hash_hex[i..i + 1], 16).unwrap_or(0);
        if hash_nibble >= 8 {
            checksummed.push(c.to_ascii_uppercase());
        } else {
            checksummed.push(c);
        }
    }

    checksummed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_generates_valid_address() {
        let kp = generate_raw();
        assert!(kp.address.starts_with("0x"));
        assert_eq!(kp.address.len(), 42);
    }

    #[test]
    fn raw_generates_valid_private_key() {
        let kp = generate_raw();
        assert!(kp.private_key.starts_with("0x"));
        assert_eq!(kp.private_key.len(), 66);
    }

    #[test]
    fn raw_generates_unique_keys() {
        let kp1 = generate_raw();
        let kp2 = generate_raw();
        assert_ne!(kp1.address, kp2.address);
    }

    #[test]
    fn mnemonic_generates_24_words() {
        let w = generate_with_mnemonic();
        let word_count = w.mnemonic.split_whitespace().count();
        assert_eq!(word_count, 24);
    }

    #[test]
    fn mnemonic_generates_valid_address() {
        let w = generate_with_mnemonic();
        assert!(w.address.starts_with("0x"));
        assert_eq!(w.address.len(), 42);
    }

    #[test]
    fn mnemonic_generates_valid_private_key() {
        let w = generate_with_mnemonic();
        assert!(w.private_key.starts_with("0x"));
        assert_eq!(w.private_key.len(), 66);
    }

    #[test]
    fn mnemonic_derivation_path_is_standard() {
        let w = generate_with_mnemonic();
        assert_eq!(w.derivation_path, "m/44'/60'/0'/0/0");
    }

    #[test]
    fn mnemonic_is_deterministic() {
        // Same mnemonic must always produce the same address.
        // PUBLIC TEST VECTOR — do not use this phrase for any wallet
        // holding funds. The 24-word "abandon...art" mnemonic is the
        // canonical BIP-39 test vector and is publicly known.
        let mnemonic_str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art";

        let derive = |s: &str| -> String {
            let m = Mnemonic::parse(s).unwrap();
            let seed = m.to_seed("");
            let path: DerivationPath = "m/44'/60'/0'/0/0".parse().unwrap();
            let child = bip32::XPrv::derive_from_path(seed, &path).unwrap();
            let sk = SigningKey::from_bytes(&child.private_key().to_bytes()).unwrap();
            address_from_signing_key(&sk)
        };

        let addr1 = derive(mnemonic_str);
        let addr2 = derive(mnemonic_str);
        assert_eq!(addr1, addr2, "Same mnemonic must produce same address");
        assert!(addr1.starts_with("0x"));
        assert_eq!(addr1.len(), 42);
    }

    #[test]
    fn mnemonic_generates_unique_wallets() {
        let w1 = generate_with_mnemonic();
        let w2 = generate_with_mnemonic();
        assert_ne!(w1.address, w2.address);
        assert_ne!(w1.mnemonic, w2.mnemonic);
    }

    #[test]
    fn checksum_address_is_eip55() {
        let addr = hex::decode("5aaeb6053f3e94c9b9a09f33669435e7ef1beaed").unwrap();
        let checksummed = checksum_address(&addr);
        assert_eq!(checksummed, "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed");
    }

    #[test]
    fn from_mnemonic_round_trips() {
        // Generate, then re-derive from the phrase, must produce same address.
        let original = generate_with_mnemonic();
        let rederived = from_mnemonic(&original.mnemonic).unwrap();
        assert_eq!(original.address, rederived.address);
        assert_eq!(original.private_key, rederived.private_key);
    }

    #[test]
    fn from_mnemonic_matches_metamask_test_vector() {
        // Canonical 12-word "abandon" BIP-39 test vector.
        // MetaMask, Trust Wallet, and Ledger Live all derive this same
        // address for path m/44'/60'/0'/0/0. If our derivation diverges,
        // users importing their seed phrase would see the wrong address.
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        let wallet = from_mnemonic(phrase).unwrap();
        assert_eq!(
            wallet.address.to_lowercase(),
            "0x9858effd232b4033e47d90003d41ec34ecaeda94"
        );
    }

    #[test]
    fn from_mnemonic_rejects_invalid() {
        assert!(from_mnemonic("not a real mnemonic phrase here").is_err());
        assert!(from_mnemonic("abandon abandon").is_err());
        assert!(from_mnemonic("").is_err());
    }

    #[test]
    fn from_private_key_round_trips() {
        let original = generate_raw();
        let rederived = from_private_key(&original.private_key).unwrap();
        assert_eq!(original.address, rederived.address);
    }

    #[test]
    fn from_private_key_accepts_with_or_without_prefix() {
        let original = generate_raw();
        let stripped = original.private_key.strip_prefix("0x").unwrap();
        let rederived = from_private_key(stripped).unwrap();
        assert_eq!(original.address, rederived.address);
    }

    #[test]
    fn from_private_key_rejects_invalid() {
        assert!(from_private_key("0xZZ").is_err());
        assert!(from_private_key("0x123").is_err());
        assert!(from_private_key("").is_err());
        assert!(from_private_key(
            "0xnothex0123456789nothex0123456789nothex0123456789nothex0123456789"
        )
        .is_err());
    }
}

#[cfg(test)]
mod scan_test {
    use super::*;

    #[test]
    fn address_at_path_matches_from_mnemonic() {
        let mnemonic_str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art";
        let mnemonic = bip39::Mnemonic::parse(mnemonic_str).unwrap();
        let seed = mnemonic.to_seed("");

        // from_mnemonic produces this address (verified in the MetaMask test)
        let wallet = from_mnemonic(mnemonic_str).unwrap();

        // address_at_path at the SAME default path should match
        let scanned = address_at_path(&seed, "m/44'/60'/0'/0/0").unwrap();

        assert_eq!(
            wallet.address.to_lowercase(),
            scanned.to_lowercase(),
            "address_at_path and from_mnemonic must agree on the same seed + path"
        );
    }
}
