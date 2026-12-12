//! Referral codes: an automatic code for every account, and optional names.
//!
//! - Automatic code: 6 characters from a 32-letter alphabet without I, L, O, U, taken from
//!   sha256("auto" | address | attempt). After every 8 attempts (collisions) it grows by one
//!   character, up to 16. It can never be obscene and always works.
//! - A code with a name: NAME-SUFFIX, both chosen by the owner — a name of 3–12 and a suffix of 3 or
//!   4 characters, A–Z and 0–9, at most 16 in all. The first to take a code has it; old codes keep
//!   pointing to their owner forever (code accounts can never be closed). No name is reserved.
//!   The app suggests a suffix from sha256("name" | NAME | address | attempt) (`name_code`), which
//!   the owner may keep or replace.
//! - A code without an ending: the name alone (3–12, A–Z and 0–9), unique in all Athanor, paid once with
//!   20 USDC (`set_plain_name`). It may look like an automatic code: every code is unique, and an account
//!   that enters picks a free automatic code by itself.
//! - The house enters at initialization with its automatic code; it takes a code with a name like
//!   anyone, with no special treatment.
//!
//! The derivations are checked against `model/intprotocol.py` (`tests/vectori/conturi.txt`).

pub const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
pub const MAX_CODE_LEN: usize = 16;
pub const MIN_SUFFIX: usize = 3;
pub const MAX_SUFFIX: usize = 4;

fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    solana_sha256_hasher::hashv(parts).to_bytes()
}

fn letters(hash: &[u8; 32], n: usize) -> String {
    hash[..n].iter().map(|b| ALPHABET[(b % 32) as usize] as char).collect()
}

/// The automatic code of `owner` at `attempt`.
pub fn auto_code(owner: &[u8; 32], attempt: u8) -> String {
    let h = sha256(&[b"auto", owner, &[attempt]]);
    let n = (6 + usize::from(attempt) / 8).min(MAX_CODE_LEN);
    letters(&h, n)
}

/// The suffix the app suggests for NAME (the owner may write another): 3 characters, 4 after 8
/// attempts, as long as the whole code fits in 16.
pub fn name_code(name: &str, owner: &[u8; 32], attempt: u8) -> String {
    let h = sha256(&[b"name", name.as_bytes(), owner, &[attempt]]);
    let n = (MIN_SUFFIX + usize::from(attempt) / 8).min(MAX_SUFFIX).min(MAX_CODE_LEN - 1 - name.len().min(12));
    format!("{name}-{}", letters(&h, n))
}

fn code_chars(s: &str) -> bool {
    s.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// A code with a name: NAME-SUFFIX, a name of 3–12 and a suffix of 3 or 4 (A–Z, 0–9), at most 16 in all.
pub fn valid_code(code: &str) -> bool {
    match code.split_once('-') {
        Some((name, suffix)) => {
            code.len() <= MAX_CODE_LEN
                && valid_name(name)
                && (MIN_SUFFIX..=MAX_SUFFIX).contains(&suffix.len())
                && code_chars(suffix)
        }
        None => false,
    }
}

/// A code without an ending: the name alone, 3–12 characters, A–Z and 0–9.
pub fn valid_plain(code: &str) -> bool {
    valid_name(code)
}

/// 3–12 characters, A–Z and 0–9 only. No name is reserved.
pub fn valid_name(name: &str) -> bool {
    let ok_chars = name.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    let ok_len = (3..=12).contains(&name.len());
    ok_chars && ok_len
}
