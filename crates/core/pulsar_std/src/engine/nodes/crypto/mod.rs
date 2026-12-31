//! # Crypto and Hashing Module
//!
//! Cryptographic and hashing utility nodes for the Pulsar visual programming system.
//!
//! This module provides nodes for:
//! - Hash generation (XXH3, the same on every computer; not for passwords)
//! - String encoding/decoding
//! - Checksum calculations
//! - UUID generation

use crate::blueprint;
use base64::prelude::{Engine as _, BASE64_STANDARD};
use twox_hash::XxHash3_64;

// =============================================================================
// Hash Functions
// =============================================================================

/// Generate a hash of a string.
///
/// # Inputs
/// - `text`: The text to hash
///
/// # Returns
/// The XXH3 hash as 16 hexadecimal digits. The same text gives the same hash
/// on every computer and in every version, so it can be saved and compared.
/// It is not safe for passwords.
///
/// # Crypto Hash String
/// Generates a hash of the input string, the same on every computer. Not for passwords.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn hash_string(text: String) -> String {
    format!("{:016x}", XxHash3_64::oneshot(text.as_bytes()))
}

/// Generate a hash of an integer.
///
/// # Inputs
/// - `value`: The integer to hash
///
/// # Returns
/// The XXH3 hash of its eight bytes as 16 hexadecimal digits, the same on
/// every computer. It is not safe for passwords.
///
/// # Crypto Hash Int
/// Generates a hash of an integer value, the same on every computer. Not for passwords.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn hash_int(value: i64) -> String {
    format!("{:016x}", XxHash3_64::oneshot(&value.to_le_bytes()))
}

/// Generate a hash with a seed.
///
/// # Inputs
/// - `text`: The text to hash
/// - `seed`: Seed value for the hash
///
/// # Returns
/// The XXH3 hash as 16 hexadecimal digits: the same text and seed give the
/// same hash on every computer. It is not safe for passwords.
///
/// # Crypto Hash Seeded
/// Generates a hash of the input that depends on a seed, the same on every computer. Not for passwords.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn hash_seeded(text: String, seed: i64) -> String {
    // The bits of the seed, so that a negative one is a seed too.
    let seed = seed as u64;
    format!(
        "{:016x}",
        XxHash3_64::oneshot_with_seed(seed, text.as_bytes())
    )
}

// =============================================================================
// UUID Generation
// =============================================================================

/// Generate a random UUID (version 4).
///
/// # Returns
/// The UUID as text, such as `936da01f-9abd-4d9d-80c7-02af85c822a8`
///
/// # Crypto UUID
/// Generates a random UUID (version 4).
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn generate_uuid() -> String {
    // The bytes come from `rand`, which also has a source in a browser.
    uuid::Builder::from_random_bytes(rand::random())
        .into_uuid()
        .to_string()
}

/// Generate a short unique ID.
///
/// # Returns
/// A short unique identifier (8 characters)
///
/// # Crypto Short ID
/// Generates a short unique identifier.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn generate_short_id() -> String {
    format!("{:08x}", rand::random::<u32>())
}

/// Generate a numeric ID from timestamp.
///
/// # Returns
/// A numeric ID based on current timestamp
///
/// # Crypto Timestamp ID
/// Generates a numeric ID from the current timestamp.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn generate_timestamp_id() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

// =============================================================================
// Encoding and Decoding
// =============================================================================

/// Encode a string to hexadecimal.
///
/// # Inputs
/// - `text`: The text to encode
///
/// # Returns
/// Hexadecimal encoded string
///
/// # Crypto Hex Encode
/// Encodes text to hexadecimal format.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn hex_encode(text: String) -> String {
    text.bytes()
        .map(|b| format!("{:02x}", b))
        .collect::<Vec<_>>()
        .join("")
}

/// Decode a hexadecimal string.
///
/// # Inputs
/// - `hex`: The hexadecimal string to decode
///
/// # Returns
/// The decoded text. `[Invalid hex]` if a character is not a hexadecimal digit
/// or one is missing, `[Invalid UTF-8]` if the bytes are not text
///
/// # Crypto Hex Decode
/// Decodes a hexadecimal string.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn hex_decode(hex: String) -> String {
    let digits: Option<Vec<u8>> = hex
        .chars()
        .map(|c| c.to_digit(16).map(|digit| digit as u8))
        .collect();
    match digits {
        Some(digits) if digits.len() % 2 == 0 => {
            let bytes = digits.chunks(2).map(|pair| pair[0] << 4 | pair[1]);
            String::from_utf8(bytes.collect()).unwrap_or_else(|_| "[Invalid UTF-8]".to_string())
        }
        _ => "[Invalid hex]".to_string(),
    }
}

/// Encode a string to Base64.
///
/// # Inputs
/// - `text`: The text to encode
///
/// # Returns
/// The text in standard Base64, with padding
///
/// # Crypto Base64 Encode
/// Encodes text to Base64 format.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn base64_encode(text: String) -> String {
    BASE64_STANDARD.encode(text)
}

/// Encode text as URL-safe string.
///
/// # Inputs
/// - `text`: The text to encode
///
/// # Returns
/// URL-safe encoded string
///
/// # Crypto URL Encode Simple
/// Encodes text for safe use in URLs, as URL Encode does.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn crypto_url_encode(text: String) -> String {
    crate::engine::nodes::url::url_encode(text)
}

// =============================================================================
// Checksum and Validation
// =============================================================================

/// Calculate a simple checksum of a string.
///
/// # Inputs
/// - `text`: The text to checksum
///
/// # Returns
/// A checksum value
///
/// # Crypto Checksum
/// Calculates a simple checksum of the input.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn checksum(text: String) -> i64 {
    text.bytes().map(|b| b as i64).sum()
}

/// Calculate the CRC-32 checksum of a string.
///
/// # Inputs
/// - `text`: The text to checksum
///
/// # Returns
/// The CRC-32 checksum, as zip files and PNG pictures use it
///
/// # Crypto CRC
/// Calculates the CRC-32 checksum of the input.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn crc_checksum(text: String) -> i64 {
    i64::from(crc32fast::hash(text.as_bytes()))
}

/// Verify a checksum.
///
/// # Inputs
/// - `text`: The text to verify
/// - `expected_checksum`: The expected checksum value
///
/// # Returns
/// True if checksums match
///
/// # Crypto Verify Checksum
/// Verifies if the checksum matches the expected value.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn verify_checksum(text: String, expected_checksum: i64) -> bool {
    checksum(text) == expected_checksum
}

// =============================================================================
// Obfuscation (Simple)
// =============================================================================

/// Simple XOR cipher encoding/decoding.
///
/// # Inputs
/// - `text`: The text to encode/decode
/// - `key`: The XOR key (single byte)
///
/// # Returns
/// XOR encoded/decoded text
///
/// # Crypto XOR Cipher
/// Applies simple XOR cipher to text.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn xor_cipher(text: String, key: i64) -> String {
    let key_byte = (key & 0xFF) as u8;
    text.bytes().map(|b| (b ^ key_byte) as char).collect()
}

/// Caesar cipher shift.
///
/// # Inputs
/// - `text`: The text to encode
/// - `shift`: The shift amount
///
/// # Returns
/// Caesar cipher encoded text
///
/// # Crypto Caesar Cipher
/// Applies Caesar cipher shift to text.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn caesar_cipher(text: String, shift: i64) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_lowercase() {
                let offset = ((c as i64 - 'a' as i64 + shift) % 26 + 26) % 26;
                ((offset + 'a' as i64) as u8) as char
            } else if c.is_ascii_uppercase() {
                let offset = ((c as i64 - 'A' as i64 + shift) % 26 + 26) % 26;
                ((offset + 'A' as i64) as u8) as char
            } else {
                c
            }
        })
        .collect()
}

/// Reverse a string (simple obfuscation).
///
/// # Inputs
/// - `text`: The text to reverse
///
/// # Returns
/// Reversed text
///
/// # Crypto Reverse String
/// Reverses a string for simple obfuscation.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn reverse_string(text: String) -> String {
    text.chars().rev().collect()
}

/// ROT13 cipher.
///
/// # Inputs
/// - `text`: The text to encode/decode
///
/// # Returns
/// ROT13 encoded/decoded text
///
/// # Crypto ROT13
/// Applies ROT13 cipher to text.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn rot13(text: String) -> String {
    caesar_cipher(text, 13)
}

// =============================================================================
// Hash Comparison
// =============================================================================

/// Compare two hashes for equality.
///
/// # Inputs
/// - `hash1`: First hash
/// - `hash2`: Second hash
///
/// # Returns
/// True if hashes match
///
/// # Crypto Compare Hashes
/// Compares two hash values for equality.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn compare_hashes(hash1: String, hash2: String) -> bool {
    hash1 == hash2
}

/// Validate hash format (hexadecimal check).
///
/// # Inputs
/// - `hash`: The hash to validate
///
/// # Returns
/// True if hash is valid hexadecimal
///
/// # Crypto Validate Hash
/// Validates if a string is valid hexadecimal hash.
#[blueprint(type: crate::NodeTypes::pure, category: "Crypto", color: "#8E44AD")]
pub fn validate_hash(hash: String) -> bool {
    hash.chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> String {
        text.to_owned()
    }

    /// Saved games and other players hold these values: they never change.
    #[test]
    fn a_hash_is_the_same_every_time() {
        assert_eq!(hash_string(s("")), "2d06800538d394c2");
        assert_eq!(hash_string(s("pulsar")), hash_string(s("pulsar")));
        assert_ne!(hash_string(s("pulsar")), hash_string(s("Pulsar")));
        assert_eq!(hash_int(7), hash_int(7));
        assert_ne!(hash_int(7), hash_int(-7));
        assert_eq!(hash_seeded(s("pulsar"), 0), hash_string(s("pulsar")));
        assert_eq!(hash_seeded(s("pulsar"), -1), hash_seeded(s("pulsar"), -1));
        assert_ne!(hash_seeded(s("pulsar"), 1), hash_seeded(s("pulsar"), 2));
    }

    #[test]
    fn a_checksum_is_the_known_one() {
        // The check value of CRC-32.
        assert_eq!(crc_checksum(s("123456789")), 0xCBF4_3926);
        assert_eq!(crc_checksum(s("")), 0);
    }

    #[test]
    fn a_uuid_is_version_four() {
        let id = uuid::Uuid::parse_str(&generate_uuid()).unwrap();
        assert_eq!(id.get_version(), Some(uuid::Version::Random));
        assert_eq!(id.get_variant(), uuid::Variant::RFC4122);
        assert_ne!(generate_uuid(), generate_uuid());
        assert_eq!(generate_short_id().len(), 8);
    }

    #[test]
    fn text_is_encoded_and_decoded() {
        assert_eq!(base64_encode(s("Many hands")), "TWFueSBoYW5kcw==");
        assert_eq!(hex_decode(hex_encode(s("Grüße"))), "Grüße");
        assert_eq!(hex_decode(s("48Ab")), "[Invalid UTF-8]");
        for wrong in ["486", "48zz", "4 86", "+1"] {
            assert_eq!(hex_decode(s(wrong)), "[Invalid hex]", "{wrong}");
        }
        assert_eq!(crypto_url_encode(s("ü/a b")), "%C3%BC%2Fa%20b");
    }
}
