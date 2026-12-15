use aes_gcm::{
    aead::{AeadCore, AeadInPlace, KeyInit, OsRng},
    Aes256Gcm, Key, Nonce,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};

use crate::error::{AppError, AppResult};

/// Encrypt `plaintext` with AES-256-GCM using `hex_key`.
///
/// `hex_key` must be exactly 64 hex characters (32 bytes).
///
/// Returns a base64-encoded string of the form `nonce(12) || ciphertext || tag(16)`.
pub fn encrypt(hex_key: &str, plaintext: &str) -> AppResult<String> {
    let key_bytes = hex::decode(hex_key)
        .map_err(|e| AppError::Config(format!("invalid secret_key hex: {e}")))?;

    if key_bytes.len() != 32 {
        return Err(AppError::Config(
            "secret_key must be exactly 32 bytes (64 hex chars)".to_string(),
        ));
    }

    let key = Key::<Aes256Gcm>::from_slice(&key_bytes);
    let cipher = Aes256Gcm::new(key);
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);

    let mut buffer: Vec<u8> = plaintext.as_bytes().to_vec();
    cipher
        .encrypt_in_place(&nonce, b"", &mut buffer)
        .map_err(|e| AppError::Internal(format!("encryption failed: {e}")))?;

    // Prepend nonce to ciphertext+tag
    let mut output = nonce.to_vec();
    output.extend_from_slice(&buffer);

    Ok(BASE64.encode(&output))
}

/// Decrypt a base64-encoded ciphertext produced by [`encrypt`].
pub fn decrypt(hex_key: &str, ciphertext_b64: &str) -> AppResult<String> {
    let key_bytes = hex::decode(hex_key)
        .map_err(|e| AppError::Config(format!("invalid secret_key hex: {e}")))?;

    if key_bytes.len() != 32 {
        return Err(AppError::Config(
            "secret_key must be exactly 32 bytes (64 hex chars)".to_string(),
        ));
    }

    let raw = BASE64
        .decode(ciphertext_b64)
        .map_err(|e| AppError::Internal(format!("base64 decode failed: {e}")))?;

    if raw.len() < 12 {
        return Err(AppError::Internal(
            "ciphertext too short to contain nonce".to_string(),
        ));
    }

    let (nonce_bytes, ciphertext_tag) = raw.split_at(12);
    let nonce = Nonce::from_slice(nonce_bytes);

    let key = Key::<Aes256Gcm>::from_slice(&key_bytes);
    let cipher = Aes256Gcm::new(key);

    let mut buffer = ciphertext_tag.to_vec();
    cipher
        .decrypt_in_place(nonce, b"", &mut buffer)
        .map_err(|_| AppError::Internal("decryption failed — wrong key or corrupted data".to_string()))?;

    String::from_utf8(buffer)
        .map_err(|e| AppError::Internal(format!("decrypted value is not valid UTF-8: {e}")))
}

/// Encrypt only if the key is non-trivial (not all zeros).
/// Falls back to storing the plaintext for development where secret_key is not configured.
pub fn encrypt_or_passthrough(hex_key: &str, plaintext: &str) -> String {
    if is_dev_key(hex_key) {
        return plaintext.to_string();
    }
    encrypt(hex_key, plaintext).unwrap_or_else(|_| plaintext.to_string())
}

/// Decrypt only if the key is non-trivial. Falls back to returning the stored value as-is.
pub fn decrypt_or_passthrough(hex_key: &str, stored: &str) -> String {
    if is_dev_key(hex_key) {
        return stored.to_string();
    }
    // If the stored value is valid base64 and long enough it was encrypted; otherwise it's plaintext.
    decrypt(hex_key, stored).unwrap_or_else(|_| stored.to_string())
}

fn is_dev_key(hex_key: &str) -> bool {
    hex_key.chars().all(|c| c == '0') || hex_key.is_empty()
}

// ─── Passphrase-protected migration bundle crypto ────────────────────────────

/// Magic header identifying a Shipyard encrypted migration archive.
pub const MIGRATION_MAGIC: &[u8; 8] = b"SHPMIG01";
/// Minimum passphrase length for migration bundle encryption.
pub const MIN_PASSPHRASE_LEN: usize = 12;

const MIGRATION_SALT_LEN: usize = 16;
const MIGRATION_NONCE_LEN: usize = 12;
const MIGRATION_TAG_LEN: usize = 16;

/// Encrypt raw archive bytes using Argon2id key derivation + AES-256-GCM.
///
/// Format: `SHPMIG01 (8) || salt (16) || nonce (12) || ciphertext || tag (16)`.
pub fn encrypt_bytes_with_passphrase(passphrase: &str, plaintext: &[u8]) -> AppResult<Vec<u8>> {
    use argon2::password_hash::rand_core::{OsRng as ArgonOsRng, RngCore};
    use argon2::Argon2;

    if passphrase.len() < MIN_PASSPHRASE_LEN {
        return Err(AppError::Validation(format!(
            "Migration passphrase must be at least {MIN_PASSPHRASE_LEN} characters"
        )));
    }

    let mut salt = [0u8; MIGRATION_SALT_LEN];
    ArgonOsRng.fill_bytes(&mut salt);

    let mut key_bytes = [0u8; 32];
    Argon2::default()
        .hash_password_into(passphrase.as_bytes(), &salt, &mut key_bytes)
        .map_err(|e| AppError::Internal(format!("key derivation failed: {e}")))?;

    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key_bytes));
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);

    let mut buf = plaintext.to_vec();
    cipher
        .encrypt_in_place(&nonce, MIGRATION_MAGIC, &mut buf)
        .map_err(|e| AppError::Internal(format!("bundle encryption failed: {e}")))?;

    let mut out = Vec::with_capacity(
        MIGRATION_MAGIC.len() + MIGRATION_SALT_LEN + MIGRATION_NONCE_LEN + buf.len(),
    );
    out.extend_from_slice(MIGRATION_MAGIC);
    out.extend_from_slice(&salt);
    out.extend_from_slice(nonce.as_slice());
    out.extend_from_slice(&buf);
    Ok(out)
}

/// Decrypt a migration archive produced by [`encrypt_bytes_with_passphrase`].
pub fn decrypt_bytes_with_passphrase(passphrase: &str, blob: &[u8]) -> AppResult<Vec<u8>> {
    use argon2::Argon2;

    let min_len = MIGRATION_MAGIC.len() + MIGRATION_SALT_LEN + MIGRATION_NONCE_LEN + MIGRATION_TAG_LEN;
    if blob.len() < min_len {
        return Err(AppError::Validation(
            "Migration archive is too small or truncated".to_string(),
        ));
    }
    if &blob[..MIGRATION_MAGIC.len()] != MIGRATION_MAGIC {
        return Err(AppError::Validation(
            "Invalid migration archive header (expected SHPMIG01)".to_string(),
        ));
    }

    let salt_start = MIGRATION_MAGIC.len();
    let nonce_start = salt_start + MIGRATION_SALT_LEN;
    let ct_start = nonce_start + MIGRATION_NONCE_LEN;

    let salt = &blob[salt_start..nonce_start];
    let nonce = Nonce::from_slice(&blob[nonce_start..ct_start]);

    let mut key_bytes = [0u8; 32];
    Argon2::default()
        .hash_password_into(passphrase.as_bytes(), salt, &mut key_bytes)
        .map_err(|e| AppError::Internal(format!("key derivation failed: {e}")))?;

    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key_bytes));
    let mut buf = blob[ct_start..].to_vec();
    cipher
        .decrypt_in_place(nonce, MIGRATION_MAGIC, &mut buf)
        .map_err(|_| {
            AppError::Validation("Decryption failed — wrong passphrase or corrupted migration archive".to_string())
        })?;
    Ok(buf)
}

/// Lowercase hex SHA-256 digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

/// Short non-reversible fingerprint (first 12 hex chars of SHA-256) for verifying
/// whether two Shipyard servers share the same `SHIPYARD__AUTH__SECRET_KEY`.
pub fn secret_fingerprint(secret: &str) -> String {
    let full = sha256_hex(secret.as_bytes());
    full[..12].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passphrase_round_trip() {
        let payload = b"shipyard migration zip payload bytes \x00\x01\xff";
        let encrypted = encrypt_bytes_with_passphrase("correct-horse-battery", payload).unwrap();
        assert_eq!(&encrypted[..8], MIGRATION_MAGIC);
        let decrypted = decrypt_bytes_with_passphrase("correct-horse-battery", &encrypted).unwrap();
        assert_eq!(decrypted, payload);
    }

    #[test]
    fn passphrase_rejects_short_input() {
        let err = encrypt_bytes_with_passphrase("short", b"abc").unwrap_err();
        assert_eq!(err.error_code(), "VALIDATION_ERROR");
    }

    #[test]
    fn passphrase_rejects_wrong_password() {
        let encrypted = encrypt_bytes_with_passphrase("super-secret-pass-1", b"hello world").unwrap();
        let err = decrypt_bytes_with_passphrase("wrong-secret-pass-2", &encrypted).unwrap_err();
        assert_eq!(err.error_code(), "VALIDATION_ERROR");
    }

    #[test]
    fn passphrase_rejects_tampered_bytes_and_bad_magic() {
        let mut encrypted = encrypt_bytes_with_passphrase("super-secret-pass-1", b"hello world").unwrap();
        let last = encrypted.len() - 1;
        encrypted[last] ^= 0xFF;
        assert!(decrypt_bytes_with_passphrase("super-secret-pass-1", &encrypted).is_err());

        let mut bad_magic = encrypt_bytes_with_passphrase("super-secret-pass-1", b"hello world").unwrap();
        bad_magic[0] = b'X';
        assert!(decrypt_bytes_with_passphrase("super-secret-pass-1", &bad_magic).is_err());
    }

    #[test]
    fn secret_fingerprint_is_stable_12_hex_chars() {
        let fp1 = secret_fingerprint("abc123");
        let fp2 = secret_fingerprint("abc123");
        let fp3 = secret_fingerprint("abc124");
        assert_eq!(fp1.len(), 12);
        assert_eq!(fp1, fp2);
        assert_ne!(fp1, fp3);
    }
}

