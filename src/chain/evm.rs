//! EVM key generation — Ethereum and EVM-compatible chains.
//!
//! Generates a random private key, derives the public key and
//! checksummed address. The private key is returned as a hex
//! string and must be zeroized by the caller after use.

use k256::ecdsa::SigningKey;
use rand::rngs::OsRng;
use tiny_keccak::{Hasher, Keccak};
use zeroize::Zeroize;

/// A generated EVM keypair. The private key is hex-encoded
/// (with 0x prefix). Call `zeroize()` when done.
pub struct EvmKeypair {
    pub address: String,
    pub private_key: String,
}

impl Drop for EvmKeypair {
    fn drop(&mut self) {
        self.private_key.zeroize();
    }
}

/// Generate a new random EVM keypair.
pub fn generate() -> EvmKeypair {
    let signing_key = SigningKey::random(&mut OsRng);
    let private_bytes = signing_key.to_bytes();

    // Derive public key (uncompressed, 65 bytes — drop the 0x04 prefix)
    let verifying_key = signing_key.verifying_key();
    let public_bytes = verifying_key.to_encoded_point(false);
    let public_uncompressed = &public_bytes.as_bytes()[1..]; // skip 0x04 prefix

    // Keccak-256 of public key → last 20 bytes = address
    let mut hasher = Keccak::v256();
    let mut hash = [0u8; 32];
    hasher.update(public_uncompressed);
    hasher.finalize(&mut hash);

    let address_bytes = &hash[12..];
    let address = checksum_address(address_bytes);
    let private_hex = format!("0x{}", hex::encode(private_bytes));

    EvmKeypair {
        address,
        private_key: private_hex,
    }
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
    fn generates_valid_address() {
        let kp = generate();
        assert!(kp.address.starts_with("0x"));
        assert_eq!(kp.address.len(), 42);
    }

    #[test]
    fn generates_valid_private_key() {
        let kp = generate();
        assert!(kp.private_key.starts_with("0x"));
        assert_eq!(kp.private_key.len(), 66); // 0x + 64 hex chars
    }

    #[test]
    fn generates_unique_keys() {
        let kp1 = generate();
        let kp2 = generate();
        assert_ne!(kp1.address, kp2.address);
        assert_ne!(kp1.private_key, kp2.private_key);
    }

    #[test]
    fn checksum_address_is_eip55() {
        // Known test vector: all-lowercase should produce mixed case
        let addr = hex::decode("5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"
            .to_lowercase())
            .unwrap();
        let checksummed = checksum_address(&addr);
        assert_eq!(checksummed, "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed");
    }
}
