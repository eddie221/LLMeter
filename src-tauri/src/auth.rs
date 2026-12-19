use rand::{Rng, RngCore};
use sha2::{Digest, Sha256};

pub fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub fn generate_secret(prefix: &str) -> String {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    format!("{}{}", prefix, to_hex(&bytes))
}

pub fn hash_secret(secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    to_hex(&hasher.finalize())
}

/// Hash a password for storage as an Argon2id PHC string (`$argon2id$v=19$...`). The salt
/// is random and kept inside the string, so the `password_salt` column is left empty.
pub fn hash_password(password: &str) -> Result<String, String> {
    use argon2::password_hash::PasswordHasher;
    argon2::Argon2::default()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|err| format!("Unable to hash password: {err}"))
}

/// Outcome of checking a password against a stored hash.
#[derive(Debug, PartialEq, Eq)]
pub enum PasswordCheck {
    Mismatch,
    Match,
    /// Correct, but stored in the old salted SHA-256 format; re-hash it with `hash_password`.
    MatchNeedsRehash,
}

/// Check a password against a stored Argon2 PHC string, or against the salted SHA-256 hex
/// digest that versions before Argon2 stored.
pub fn verify_password(password: &str, salt: &str, stored_hash: &str) -> PasswordCheck {
    use argon2::password_hash::{phc::PasswordHash, PasswordVerifier};
    if stored_hash.starts_with("$argon2") {
        return match PasswordHash::new(stored_hash) {
            Ok(parsed) if argon2::Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok() => PasswordCheck::Match,
            _ => PasswordCheck::Mismatch,
        };
    }
    if !stored_hash.is_empty() && constant_time_eq(legacy_sha256_password(password, salt).as_bytes(), stored_hash.as_bytes()) {
        PasswordCheck::MatchNeedsRehash
    } else {
        PasswordCheck::Mismatch
    }
}

fn legacy_sha256_password(password: &str, salt: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(salt.as_bytes());
    hasher.update(b":");
    hasher.update(password.as_bytes());
    to_hex(&hasher.finalize())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Letters and digits that are hard to misread when copied by hand (no 0/O, 1/l/I).
const READABLE_LOWER: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
const READABLE_MIXED: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghjkmnpqrstuvwxyz23456789";

fn random_chars(alphabet: &[u8], count: usize) -> String {
    let mut rng = rand::rng();
    (0..count)
        .map(|_| alphabet[rng.random_range(0..alphabet.len())] as char)
        .collect()
}

/// A one-time temporary password such as `Kp7d-Qm3x-Tz9a-Hb2w` (about 92 bits). It always
/// has an uppercase letter, a lowercase letter, a digit and a symbol, so it passes the
/// password rules.
pub fn generate_temporary_password() -> String {
    loop {
        let groups: Vec<String> = (0..4).map(|_| random_chars(READABLE_MIXED, 4)).collect();
        let candidate = groups.join("-");
        if candidate.chars().any(|c| c.is_ascii_uppercase())
            && candidate.chars().any(|c| c.is_ascii_lowercase())
            && candidate.chars().any(|c| c.is_ascii_digit())
        {
            return candidate;
        }
    }
}

/// Number of recovery codes made at a time.
pub const RECOVERY_CODE_COUNT: usize = 8;

/// A recovery code such as `k7m2p-x9qta` (10 characters, about 50 bits).
pub fn generate_recovery_code() -> String {
    format!("{}-{}", random_chars(READABLE_LOWER, 5), random_chars(READABLE_LOWER, 5))
}

/// The form a recovery code is hashed in: lowercase, without spaces or dashes, so
/// `K7M2P X9QTA` and `k7m2p-x9qta` are the same code.
pub fn normalize_recovery_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

pub fn token_estimate(text: &str) -> i64 {
    let chars = text.chars().count() as i64;
    ((chars + 3) / 4).max(1)
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_passwords_use_argon2id() {
        let hash = hash_password("Correct-horse-1").unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert_eq!(verify_password("Correct-horse-1", "", &hash), PasswordCheck::Match);
        assert_eq!(verify_password("wrong", "", &hash), PasswordCheck::Mismatch);
    }

    #[test]
    fn temporary_passwords_pass_the_rules() {
        for _ in 0..50 {
            let password = generate_temporary_password();
            assert_eq!(password.len(), 19);
            assert!(password.chars().any(|c| c.is_ascii_uppercase()));
            assert!(password.chars().any(|c| c.is_ascii_lowercase()));
            assert!(password.chars().any(|c| c.is_ascii_digit()));
            assert!(password.contains('-'));
        }
    }

    #[test]
    fn recovery_codes_normalize_case_spaces_and_dashes() {
        let code = generate_recovery_code();
        assert_eq!(code.len(), 11);
        assert_eq!(normalize_recovery_code(&code.to_uppercase().replace('-', " ")), code.replace('-', ""));
    }

    #[test]
    fn legacy_sha256_hashes_still_verify_and_ask_for_rehash() {
        let legacy = legacy_sha256_password("Old-password-1", "abcd");
        assert_eq!(verify_password("Old-password-1", "abcd", &legacy), PasswordCheck::MatchNeedsRehash);
        assert_eq!(verify_password("Old-password-2", "abcd", &legacy), PasswordCheck::Mismatch);
        // The disabled anonymous user has an empty hash; nothing may match it.
        assert_eq!(verify_password("", "", ""), PasswordCheck::Mismatch);
    }
}
