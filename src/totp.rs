//! TOTP (RFC 6238) with hand-rolled HMAC-SHA1 (RFC 2104), base32 (RFC 4648),
//! otpauth URIs and QR matrices.

use sha1::{Digest, Sha1};

const B32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const HMAC_BLOCK: usize = 64;

/// 20 random bytes for a new secret (use two uuid::Uuid::new_v4() as the random source).
pub fn new_secret() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(20);
    for _ in 0..2 {
        bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    bytes.truncate(20);
    bytes
}

/// RFC 4648 base32, uppercase, NO '=' padding.
pub fn base32_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() * 8 + 4) / 5);
    let mut bits: u32 = 0;
    let mut nbits: u32 = 0;
    for &byte in data {
        bits = (bits << 8) | u32::from(byte);
        nbits += 8;
        while nbits >= 5 {
            nbits -= 5;
            out.push(B32_ALPHABET[((bits >> nbits) & 0x1f) as usize] as char);
        }
    }
    if nbits > 0 {
        out.push(B32_ALPHABET[((bits << (5 - nbits)) & 0x1f) as usize] as char);
    }
    out
}

/// Accepts lower/upper case, ignores spaces, dashes and trailing '='. None on invalid chars.
pub fn base32_decode(text: &str) -> Option<Vec<u8>> {
    let mut values: Vec<u8> = Vec::with_capacity(text.len());
    let mut seen_padding = false;
    for b in text.bytes() {
        match b {
            b' ' | b'\t' | b'\r' | b'\n' | b'-' => continue,
            b'=' => seen_padding = true,
            b'A'..=b'Z' => {
                if seen_padding {
                    return None;
                }
                values.push(b - b'A');
            }
            b'a'..=b'z' => {
                if seen_padding {
                    return None;
                }
                values.push(b - b'a');
            }
            b'2'..=b'7' => {
                if seen_padding {
                    return None;
                }
                values.push(b - b'2' + 26);
            }
            _ => return None,
        }
    }

    // 1, 3 and 6 final characters cannot encode a whole number of bytes.
    match values.len() % 8 {
        1 | 3 | 6 => return None,
        _ => {}
    }

    let mut out = Vec::with_capacity(values.len() * 5 / 8);
    let mut bits: u32 = 0;
    let mut nbits: u32 = 0;
    for v in values {
        bits = (bits << 5) | u32::from(v);
        nbits += 5;
        if nbits >= 8 {
            nbits -= 8;
            out.push((bits >> nbits) as u8);
        }
    }
    Some(out)
}

/// The secret in groups of 4 characters separated by spaces (for typing it by hand).
pub fn grouped(b32: &str) -> String {
    let chars: Vec<char> = b32
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    chars
        .chunks(4)
        .map(|chunk| chunk.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

/// RFC 2104 HMAC-SHA1, block size 64, built on top of sha1.
fn hmac_sha1(key: &[u8], message: &[u8]) -> [u8; 20] {
    let mut key_block = [0u8; HMAC_BLOCK];
    if key.len() > HMAC_BLOCK {
        key_block[..20].copy_from_slice(&Sha1::digest(key));
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0u8; HMAC_BLOCK];
    let mut opad = [0u8; HMAC_BLOCK];
    for i in 0..HMAC_BLOCK {
        ipad[i] = key_block[i] ^ 0x36;
        opad[i] = key_block[i] ^ 0x5c;
    }

    let mut inner = Sha1::new();
    inner.update(ipad);
    inner.update(message);
    let inner_hash = inner.finalize();

    let mut outer = Sha1::new();
    outer.update(opad);
    outer.update(inner_hash);
    let digest = outer.finalize();

    let mut result = [0u8; 20];
    result.copy_from_slice(&digest);
    result
}

/// RFC 4226 HOTP with HMAC-SHA1, `digits` digits, zero-padded.
pub fn hotp(secret: &[u8], counter: u64, digits: u32) -> String {
    let mac = hmac_sha1(secret, &counter.to_be_bytes());
    let offset = usize::from(mac[19] & 0x0f);
    let binary = (u32::from(mac[offset] & 0x7f) << 24)
        | (u32::from(mac[offset + 1]) << 16)
        | (u32::from(mac[offset + 2]) << 8)
        | u32::from(mac[offset + 3]);
    let modulus = 10u64.pow(digits);
    let value = (u64::from(binary) & 0x7fff_ffff) % modulus;
    format!("{value:0width$}", width = digits as usize)
}

/// RFC 6238 TOTP: 30-second steps, 6 digits.
pub fn totp_at(secret: &[u8], unix_secs: u64) -> String {
    hotp(secret, unix_secs / 30, 6)
}

/// Compare two 6-digit codes without an early exit (constant-time over the digits).
fn codes_equal(a: &[u8], b: &[u8]) -> bool {
    let mut diff = 0u8;
    for i in 0..6 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Check a typed code (spaces allowed, must be exactly 6 digits after removing spaces).
/// Accepts the steps t-1, t, t+1 (t = unix_secs/30). A step <= `last_used` is refused (no replay).
/// Returns the matched step. Compare codes in constant time.
pub fn verify(secret: &[u8], code: &str, unix_secs: u64, last_used: Option<u64>) -> Option<u64> {
    let digits: Vec<u8> = code.bytes().filter(|b| *b != b' ').collect();
    if digits.len() != 6 || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }

    let t = unix_secs / 30;
    let mut found = None;
    for step in [t.saturating_sub(1), t, t.saturating_add(1)] {
        if last_used.is_some_and(|last| step <= last) {
            continue;
        }
        let expected = hotp(secret, step, 6);
        if codes_equal(expected.as_bytes(), &digits) && found.is_none() {
            found = Some(step);
        }
    }
    found
}

fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

/// otpauth://totp/<issuer>:<account>?secret=<B32>&issuer=<issuer>&algorithm=SHA1&digits=6&period=30
/// issuer and account percent-encoded (RFC 3986 unreserved chars kept, space -> %20).
pub fn otpauth_uri(secret: &[u8], account: &str, issuer: &str) -> String {
    let encoded_issuer = percent_encode(issuer);
    let encoded_account = percent_encode(account);
    format!(
        "otpauth://totp/{encoded_issuer}:{encoded_account}?secret={}&issuer={encoded_issuer}&algorithm=SHA1&digits=6&period=30",
        base32_encode(secret)
    )
}

/// QR code (error correction Medium) of `text`: (modules per side, row-major, true = dark). No quiet zone.
pub fn qr_matrix(text: &str) -> Option<(usize, Vec<bool>)> {
    use qrcode::{Color, EcLevel, QrCode};
    let qr = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M).ok()?;
    let width = qr.width();
    let modules = qr
        .to_colors()
        .into_iter()
        .map(|color| color == Color::Dark)
        .collect();
    Some((width, modules))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"12345678901234567890";
    const NOW: u64 = 1_700_000_000;

    #[test]
    fn hotp_rfc4226_vectors() {
        let expected = [
            "755224", "287082", "359152", "969429", "338314", "254676", "287922", "162583",
            "399871", "520489",
        ];
        for (counter, want) in expected.iter().enumerate() {
            assert_eq!(hotp(SECRET, counter as u64, 6), *want, "counter {counter}");
        }
    }

    #[test]
    fn hotp_rfc6238_sha1_vectors() {
        let cases: [(u64, &str); 4] = [
            (59, "94287082"),
            (1_111_111_109, "07081804"),
            (1_234_567_890, "89005924"),
            (2_000_000_000, "69279037"),
        ];
        for (t, want) in cases {
            assert_eq!(hotp(SECRET, t / 30, 8), want, "t = {t}");
        }
    }

    #[test]
    fn totp_at_matches_rfc_vector() {
        assert_eq!(totp_at(SECRET, 59), "287082");
    }

    #[test]
    fn base32_encode_known_vector() {
        assert_eq!(
            base32_encode(SECRET),
            "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"
        );
    }

    #[test]
    fn base32_decode_roundtrips_random_data() {
        let mut pool = Vec::with_capacity(64);
        for _ in 0..4 {
            pool.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
        }
        for len in 0..=40 {
            let data = pool[..len].to_vec();
            let encoded = base32_encode(&data);
            assert_eq!(base32_decode(&encoded), Some(data), "len {len}, b32 {encoded}");
        }
    }

    #[test]
    fn base32_decode_case_separators_and_invalid() {
        let expected = Some(b"12345".to_vec());
        assert_eq!(base32_decode("GEZDGNBV"), expected);
        assert_eq!(base32_decode("gezd gnbv-"), expected);
        assert_eq!(base32_decode("GEZDGNBV======"), expected);
        assert_eq!(base32_decode("1!"), None);
        assert_eq!(base32_decode("GEZ=DGNBV"), None);
    }

    #[test]
    fn grouped_splits_into_fours() {
        assert_eq!(grouped("GEZDGNBVGY3TQOJQ"), "GEZD GNBV GY3T QOJQ");
    }

    #[test]
    fn verify_accepts_window() {
        let t = NOW / 30;
        let current = totp_at(SECRET, NOW);
        let previous = totp_at(SECRET, NOW - 30);
        let next = totp_at(SECRET, NOW + 30);
        assert_ne!(current, previous);
        assert_ne!(current, next);
        assert_eq!(verify(SECRET, &current, NOW, None), Some(t));
        assert_eq!(verify(SECRET, &previous, NOW, None), Some(t - 1));
        assert_eq!(verify(SECRET, &next, NOW, None), Some(t + 1));
    }

    #[test]
    fn verify_rejects_outside_window_and_bad_codes() {
        assert_eq!(verify(SECRET, &totp_at(SECRET, NOW - 60), NOW, None), None);
        assert_eq!(verify(SECRET, &totp_at(SECRET, NOW + 60), NOW, None), None);
        assert_eq!(verify(SECRET, "000000", NOW, None), None);
        assert_eq!(verify(SECRET, "12345", NOW, None), None);
        assert_eq!(verify(SECRET, "1234567", NOW, None), None);
        assert_eq!(verify(SECRET, "12x456", NOW, None), None);
    }

    #[test]
    fn verify_spacing_and_replay() {
        let t = NOW / 30;
        let current = totp_at(SECRET, NOW);
        let previous = totp_at(SECRET, NOW - 30);
        let spaced = format!("{} {}", &current[..3], &current[3..]);
        assert_eq!(verify(SECRET, &spaced, NOW, None), Some(t));
        assert_eq!(verify(SECRET, &current, NOW, Some(t)), None);
        assert_eq!(verify(SECRET, &previous, NOW, Some(t)), None);
        assert_eq!(verify(SECRET, &current, NOW, Some(t - 1)), Some(t));
    }

    #[test]
    fn otpauth_uri_exact() {
        assert_eq!(
            otpauth_uri(SECRET, "OPS DESK", "LAN Command Chat"),
            "otpauth://totp/LAN%20Command%20Chat:OPS%20DESK?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=LAN%20Command%20Chat&algorithm=SHA1&digits=6&period=30"
        );
    }

    #[test]
    fn qr_matrix_shape() {
        let uri = otpauth_uri(SECRET, "OPS DESK", "LAN Command Chat");
        let (side, modules) = qr_matrix(&uri).expect("QR code should be generated");
        assert!(side >= 21, "side = {side}");
        assert_eq!(modules.len(), side * side);
        assert!(modules.iter().any(|dark| *dark));
        assert!(modules.iter().any(|dark| !dark));
    }

    #[test]
    fn new_secret_length_and_randomness() {
        let a = new_secret();
        let b = new_secret();
        assert_eq!(a.len(), 20);
        assert_eq!(b.len(), 20);
        assert_ne!(a, b);
    }
}
