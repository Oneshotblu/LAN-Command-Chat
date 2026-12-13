//! Device identity and end-to-end encryption parameters.
//!
//! Every installation owns a long-term X25519 key pair. Connections use the Noise
//! `XX` pattern (mutual authentication, forward secrecy, ChaCha20-Poly1305), so
//! messages are encrypted end to end between the two PCs and nothing else is needed:
//! no certificates, no servers. On first contact the other PC's key is pinned
//! ("trust on first use") and both people can compare a short *safety code* to verify
//! the connection; a later key change is refused until the person accepts it.

use sha2::{Digest, Sha256};

/// Noise protocol used for every connection.
pub const NOISE_PARAMS: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
/// Bound into every handshake so other protocols can't be confused with ours.
pub const PROLOGUE: &[u8] = b"LAN-Command-Chat/1";

/// This PC's long-term identity.
#[derive(Clone)]
pub struct Identity {
    /// Random, stable id of this installation (hex).
    pub device_id: String,
    /// X25519 private key (32 bytes). Never leaves this PC.
    pub private: Vec<u8>,
    /// X25519 public key (32 bytes), announced on the LAN.
    pub public: Vec<u8>,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("device_id", &self.device_id)
            .field("public", &to_hex(&self.public))
            .finish_non_exhaustive()
    }
}

impl Identity {
    /// Create a brand-new identity with a fresh key pair.
    pub fn generate() -> Self {
        let params = NOISE_PARAMS.parse().expect("valid noise params");
        let kp = snow::Builder::new(params)
            .generate_keypair()
            .expect("key generation");
        let device_id = uuid::Uuid::new_v4().simple().to_string();
        Identity {
            device_id,
            private: kp.private,
            public: kp.public,
        }
    }

    /// Short fingerprint of this PC's key, shown in Settings.
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.public)
    }
}

/// Short, human-readable fingerprint of a public key: `AB12-CD34-EF56`.
pub fn fingerprint(public: &[u8]) -> String {
    let h = Sha256::digest(public);
    let hex = to_hex(&h[..6]).to_uppercase();
    format!("{}-{}-{}", &hex[0..4], &hex[4..8], &hex[8..12])
}

/// The safety code two PCs both display for their connection. It is the same on
/// both sides (keys are sorted), so people can read it to each other to verify.
pub fn safety_code(a: &[u8], b: &[u8]) -> String {
    let (first, second) = if a <= b { (a, b) } else { (b, a) };
    let mut hasher = Sha256::new();
    hasher.update(b"lancc-safety-code");
    hasher.update(first);
    hasher.update(second);
    let h = hasher.finalize();
    let mut n = 0u64;
    for byte in &h[..8] {
        n = (n << 8) | u64::from(*byte);
    }
    let digits = format!("{:015}", n % 1_000_000_000_000_000);
    format!("{} {} {}", &digits[0..5], &digits[5..10], &digits[10..15])
}

/// Lower-case hex encoding.
pub fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Decode lower/upper-case hex. Returns `None` on malformed input.
pub fn from_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safety_code_is_symmetric_and_stable() {
        let a = Identity::generate();
        let b = Identity::generate();
        let ab = safety_code(&a.public, &b.public);
        let ba = safety_code(&b.public, &a.public);
        assert_eq!(ab, ba);
        assert_eq!(ab.len(), 17);
        assert_ne!(ab, safety_code(&a.public, &a.public));
    }

    #[test]
    fn hex_round_trip() {
        let id = Identity::generate();
        assert_eq!(from_hex(&to_hex(&id.public)).unwrap(), id.public);
        assert_eq!(id.public.len(), 32);
        assert_eq!(id.private.len(), 32);
        assert_eq!(fingerprint(&id.public).len(), 14);
    }
}
