//! AES-256 keys for encrypted `.pak` / `.utoc` archives. Unrealizer never
//! ships keys: the user supplies the game's key (`--aes-key`, or the
//! `UNREALIZER_AES_KEY` environment variable) as `0x`-prefixed hex, plain
//! hex, or base64 (the form `Crypto.json` uses).

use crate::error::{ParseError, Result};
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
use base64::Engine;

#[derive(Clone)]
pub struct AesKey(aes::Aes256);

impl std::fmt::Debug for AesKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AesKey(..)")
    }
}

impl AesKey {
    pub fn from_bytes(key: &[u8; 32]) -> Self {
        Self(aes::Aes256::new(GenericArray::from_slice(key)))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let t = text.trim();
        let hex = t
            .strip_prefix("0x")
            .or_else(|| t.strip_prefix("0X"))
            .unwrap_or(t);
        let bytes = if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            (0..32)
                .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
                .collect::<Vec<_>>()
        } else {
            base64::engine::general_purpose::STANDARD
                .decode(t)
                .map_err(|_| bad_key())?
        };
        let arr: [u8; 32] = bytes.try_into().map_err(|_| bad_key())?;
        Ok(Self::from_bytes(&arr))
    }

    /// The key from `UNREALIZER_AES_KEY`, if set.
    pub fn from_env() -> Option<Result<Self>> {
        std::env::var("UNREALIZER_AES_KEY")
            .ok()
            .map(|k| Self::parse(&k))
    }

    /// AES-256-ECB decrypt in place. `data.len()` must be a multiple of 16.
    pub fn decrypt(&self, data: &mut [u8]) {
        for block in data.chunks_exact_mut(16) {
            self.0.decrypt_block(GenericArray::from_mut_slice(block));
        }
    }
}

fn bad_key() -> ParseError {
    ParseError::InvalidData {
        offset: 0,
        message: "AES key must be 32 bytes: 64 hex digits (optionally 0x-prefixed) or base64"
            .into(),
    }
}

/// Error for an encrypted archive opened without a key.
pub(crate) fn key_required(what: &str) -> ParseError {
    ParseError::Unsupported(format!(
        "{what} is encrypted: pass the game's AES key with --aes-key <hex|base64> \
         (or set UNREALIZER_AES_KEY)"
    ))
}

pub(crate) fn align16(n: u64) -> Option<u64> {
    n.checked_add(15).map(|v| v & !15)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_base64_forms_of_the_same_key() {
        let b64 = "lNJbw660IOC+kU7cnVQ1oeqrXyhk4J6UAZrCBbcnp94=";
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        let hex: String = raw.iter().map(|b| format!("{b:02X}")).collect();
        let mut a = [7u8; 16];
        let mut b = [7u8; 16];
        AesKey::parse(b64).unwrap().decrypt(&mut a);
        AesKey::parse(&format!("0x{hex}")).unwrap().decrypt(&mut b);
        assert_eq!(a, b);
    }

    #[test]
    fn rejects_short_keys() {
        assert!(AesKey::parse("0x1234").is_err());
    }
}
