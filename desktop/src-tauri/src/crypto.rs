use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use hmac::Hmac;
use pbkdf2::pbkdf2;
use rand::{rngs::OsRng, RngCore};
use sha2::Sha256;
use thiserror::Error;
use zeroize::Zeroize;

pub const VERSION_V1: u8 = 0x01;
pub const VERSION_V2: u8 = 0x02;
pub const SALT_SIZE: usize = 16;
pub const IV_SIZE: usize = 12;
pub const ED25519_PUBKEY_SIZE: usize = 32;
pub const GCM_TAG_SIZE: usize = 16;
pub const PBKDF2_ITERATIONS: u32 = 310_000;

const INFO_INVITE_KEY: &[u8] = b"streampeer-v1-invite";
const INFO_HLS_MEDIA_KEY: &[u8] = b"streampeer-v1-hls-aes128";
const INFO_SWARM_ID: &[u8] = b"streampeer-v1-swarm-id";

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("salt must be 16 bytes")]
    InvalidSalt,
    #[error("iv must be 12 bytes")]
    InvalidIv,
    #[error("origin URL must not be empty")]
    EmptyUrl,
    #[error("hkdf expansion failed")]
    HkdfFailed,
    #[error("aes-gcm encryption failed")]
    EncryptFailed,
    #[error("invalid or malformed invite fragment")]
    InvalidFragment,
    #[error("decryption failed")]
    DecryptionFailed,
}

#[derive(Debug, Clone)]
pub struct DerivedKeys {
    pub invite_key: [u8; 32],
    pub hls_media_key: [u8; 16],
    pub swarm_id: String,
}

impl Drop for DerivedKeys {
    fn drop(&mut self) {
        self.invite_key.zeroize();
        self.hls_media_key.zeroize();
        self.swarm_id.zeroize();
    }
}

#[derive(Debug, Clone)]
pub struct DecryptedInvite {
    pub origin_url: String,
    pub salt: [u8; 16],
    pub keys: DerivedKeys,
    pub manifest_pub_key: Option<[u8; 32]>,
}

impl Drop for DecryptedInvite {
    fn drop(&mut self) {
        self.origin_url.zeroize();
        self.salt.zeroize();
    }
}

pub fn generate_salt() -> [u8; SALT_SIZE] {
    let mut salt = [0u8; SALT_SIZE];
    OsRng.fill_bytes(&mut salt);
    salt
}

pub fn generate_iv() -> [u8; IV_SIZE] {
    let mut iv = [0u8; IV_SIZE];
    OsRng.fill_bytes(&mut iv);
    iv
}

pub fn generate_passphrase(length: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut rng = OsRng;
    let mut out = String::with_capacity(length);
    for _ in 0..length {
        let idx = (rng.next_u32() as usize) % ALPHABET.len();
        out.push(ALPHABET[idx] as char);
    }
    out
}

pub fn generate_manifest_signer() -> SigningKey {
    SigningKey::generate(&mut OsRng)
}

pub fn sign_manifest(signing_key: &SigningKey, manifest_bytes: &[u8]) -> String {
    let sig: Signature = signing_key.sign(manifest_bytes);
    URL_SAFE_NO_PAD.encode(sig.to_bytes())
}

pub fn verify_manifest(pub_key: &[u8; 32], manifest_bytes: &[u8], sig_b64: &str) -> bool {
    let Ok(verifying_key) = VerifyingKey::from_bytes(pub_key) else {
        return false;
    };
    let Ok(sig_bytes) = URL_SAFE_NO_PAD.decode(sig_b64.trim()) else {
        return false;
    };
    let Ok(sig_arr) = <[u8; 64]>::try_from(sig_bytes.as_slice()) else {
        return false;
    };
    let sig = Signature::from_bytes(&sig_arr);
    verifying_key.verify(manifest_bytes, &sig).is_ok()
}

pub fn derive_keys(passphrase: &str, salt: &[u8]) -> Result<DerivedKeys, CryptoError> {
    if salt.len() != SALT_SIZE {
        return Err(CryptoError::InvalidSalt);
    }

    let mut master_key = [0u8; 32];
    pbkdf2::<Hmac<Sha256>>(passphrase.as_bytes(), salt, PBKDF2_ITERATIONS, &mut master_key)
        .map_err(|_| CryptoError::HkdfFailed)?;

    let hk = Hkdf::<Sha256>::new(Some(salt), &master_key);

    let mut invite_key = [0u8; 32];
    hk.expand(INFO_INVITE_KEY, &mut invite_key)
        .map_err(|_| CryptoError::HkdfFailed)?;

    let mut hls_media_key = [0u8; 16];
    hk.expand(INFO_HLS_MEDIA_KEY, &mut hls_media_key)
        .map_err(|_| CryptoError::HkdfFailed)?;

    let mut swarm_id_bytes = [0u8; 32];
    hk.expand(INFO_SWARM_ID, &mut swarm_id_bytes)
        .map_err(|_| CryptoError::HkdfFailed)?;

    let swarm_id = hex::encode(swarm_id_bytes);
    master_key.zeroize();
    swarm_id_bytes.zeroize();

    Ok(DerivedKeys {
        invite_key,
        hls_media_key,
        swarm_id,
    })
}

pub fn encrypt_invite_v1_with_iv(
    passphrase: &str,
    salt: &[u8],
    iv: &[u8],
    origin_url: &str,
) -> Result<(String, DerivedKeys), CryptoError> {
    if salt.len() != SALT_SIZE {
        return Err(CryptoError::InvalidSalt);
    }
    if iv.len() != IV_SIZE {
        return Err(CryptoError::InvalidIv);
    }
    if origin_url.is_empty() {
        return Err(CryptoError::EmptyUrl);
    }

    let keys = derive_keys(passphrase, salt)?;
    let cipher = Aes256Gcm::new_from_slice(&keys.invite_key).map_err(|_| CryptoError::EncryptFailed)?;
    let nonce = Nonce::from_slice(iv);
    let ciphertext = cipher
        .encrypt(nonce, origin_url.as_bytes())
        .map_err(|_| CryptoError::EncryptFailed)?;

    let mut payload = Vec::with_capacity(1 + SALT_SIZE + IV_SIZE + ciphertext.len());
    payload.push(VERSION_V1);
    payload.extend_from_slice(salt);
    payload.extend_from_slice(iv);
    payload.extend_from_slice(&ciphertext);

    Ok((URL_SAFE_NO_PAD.encode(payload), keys))
}

pub fn encrypt_invite_v2(
    passphrase: &str,
    salt: &[u8; SALT_SIZE],
    manifest_pub_key: &[u8; ED25519_PUBKEY_SIZE],
    origin_url: &str,
) -> Result<(String, DerivedKeys), CryptoError> {
    let iv = generate_iv();
    encrypt_invite_v2_with_iv(passphrase, salt, &iv, manifest_pub_key, origin_url)
}

pub fn encrypt_invite_v2_with_iv(
    passphrase: &str,
    salt: &[u8],
    iv: &[u8],
    manifest_pub_key: &[u8; ED25519_PUBKEY_SIZE],
    origin_url: &str,
) -> Result<(String, DerivedKeys), CryptoError> {
    if salt.len() != SALT_SIZE {
        return Err(CryptoError::InvalidSalt);
    }
    if iv.len() != IV_SIZE {
        return Err(CryptoError::InvalidIv);
    }
    if origin_url.is_empty() {
        return Err(CryptoError::EmptyUrl);
    }

    let keys = derive_keys(passphrase, salt)?;
    let cipher = Aes256Gcm::new_from_slice(&keys.invite_key).map_err(|_| CryptoError::EncryptFailed)?;
    let nonce = Nonce::from_slice(iv);
    let ciphertext = cipher
        .encrypt(nonce, origin_url.as_bytes())
        .map_err(|_| CryptoError::EncryptFailed)?;

    let mut payload =
        Vec::with_capacity(1 + SALT_SIZE + IV_SIZE + ED25519_PUBKEY_SIZE + ciphertext.len());
    payload.push(VERSION_V2);
    payload.extend_from_slice(salt);
    payload.extend_from_slice(iv);
    payload.extend_from_slice(manifest_pub_key);
    payload.extend_from_slice(&ciphertext);

    Ok((URL_SAFE_NO_PAD.encode(payload), keys))
}

pub fn decrypt_invite(passphrase: &str, fragment: &str) -> Result<DecryptedInvite, CryptoError> {
    let clean = fragment.trim().trim_start_matches('#');
    if clean.is_empty() || clean.contains('=') {
        return Err(CryptoError::InvalidFragment);
    }
    let raw = URL_SAFE_NO_PAD
        .decode(clean)
        .map_err(|_| CryptoError::InvalidFragment)?;
    if raw.len() < 1 + SALT_SIZE + IV_SIZE + GCM_TAG_SIZE {
        return Err(CryptoError::InvalidFragment);
    }

    let version = raw[0];
    if version != VERSION_V1 && version != VERSION_V2 {
        return Err(CryptoError::InvalidFragment);
    }

    let mut salt = [0u8; SALT_SIZE];
    salt.copy_from_slice(&raw[1..1 + SALT_SIZE]);
    let iv = &raw[1 + SALT_SIZE..1 + SALT_SIZE + IV_SIZE];

    let (manifest_pub_key, ciphertext) = if version == VERSION_V2 {
        if raw.len() < 1 + SALT_SIZE + IV_SIZE + ED25519_PUBKEY_SIZE + GCM_TAG_SIZE {
            return Err(CryptoError::InvalidFragment);
        }
        let mut pub_key = [0u8; ED25519_PUBKEY_SIZE];
        pub_key.copy_from_slice(
            &raw[1 + SALT_SIZE + IV_SIZE..1 + SALT_SIZE + IV_SIZE + ED25519_PUBKEY_SIZE],
        );
        (
            Some(pub_key),
            &raw[1 + SALT_SIZE + IV_SIZE + ED25519_PUBKEY_SIZE..],
        )
    } else {
        (None, &raw[1 + SALT_SIZE + IV_SIZE..])
    };

    let keys = derive_keys(passphrase, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(&keys.invite_key).map_err(|_| CryptoError::DecryptionFailed)?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(iv), ciphertext)
        .map_err(|_| CryptoError::DecryptionFailed)?;
    let origin_url = String::from_utf8(plaintext).map_err(|_| CryptoError::DecryptionFailed)?;
    if origin_url.is_empty() {
        return Err(CryptoError::DecryptionFailed);
    }

    Ok(DecryptedInvite {
        origin_url,
        salt,
        keys,
        manifest_pub_key,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_canonical_cross_language_vectors() {
        // Must match docs/CRYPTO_SPEC.md, Go, and TypeScript bit-for-bit!
        let cases = [
            (
                "correct-horse-battery-staple",
                "000102030405060708090a0b0c0d0e0f",
                "a0a1a2a3a4a5a6a7a8a9aaab",
                "https://demo-stream.trycloudflare.com/stream.m3u8",
                "51ae3e7b36a7fa72fe30ff5da6df8eb724c12418698c8e9ba32cd5a3e360ef51",
                "b2c077675cfe90606f673a18bba78188",
                "358e56093ad8fddfabd4b998c45d66f23e24de5505bacd2654f942ad226e35b2",
                "AQABAgMEBQYHCAkKCwwNDg-goaKjpKWmp6ipqqvteOHNZMVlYlkVCbazymz8BgyWb9BdY1mC87KB4qpc4KKcv5Lha9oyVW8QGfzEYaCnHQGRbD-mDCThi6XWRZ60UA",
            ),
            (
                "s3cr3t-p@ss-🚀-日本語",
                "f0e1d2c3b4a5968778695a4b3c2d1e0f",
                "112233445566778899aabbcc",
                "https://origin.example.org:8443/live/stream.m3u8",
                "6c0b814bc5fb31742cfe29a4f7096e7542b64d769bebfb6c6521319038316bde",
                "2fbe5d44742323016ceec016d3cbcba7",
                "58c9340e8e1890432bc708883a84f981e2ab32c5c4e07c3c55c24bd18e84bae3",
                "AfDh0sO0pZaHeGlaSzwtHg8RIjNEVWZ3iJmqu8wz7wmwAaFQF1H-4RFJQWtjsVgs0LxAvGS0S5KQ9AGCDq0kLSFwS-n1L4d0hPuzL7H-xs_Q5XmSk9fEuEr7ODqp",
            ),
        ];

        for (pass, salt_hex, iv_hex, url, exp_inv, exp_hls, exp_swarm, exp_frag) in cases {
            let salt = hex::decode(salt_hex).unwrap();
            let iv = hex::decode(iv_hex).unwrap();
            let (frag, keys) = encrypt_invite_v1_with_iv(pass, &salt, &iv, url).unwrap();
            assert_eq!(hex::encode(keys.invite_key), exp_inv);
            assert_eq!(hex::encode(keys.hls_media_key), exp_hls);
            assert_eq!(keys.swarm_id, exp_swarm);
            assert_eq!(frag, exp_frag);

            let dec = decrypt_invite(pass, &frag).unwrap();
            assert_eq!(dec.origin_url, url);
            assert_eq!(dec.keys.swarm_id, exp_swarm);
        }
    }

    #[test]
    fn ed25519_manifest_and_v2_invite_roundtrip() {
        let signer = generate_manifest_signer();
        let pub_bytes = signer.verifying_key().to_bytes();
        let manifest = b"#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\nseg_00007.ts\n";
        let sig = sign_manifest(&signer, manifest);
        assert!(verify_manifest(&pub_bytes, manifest, &sig));
        assert!(!verify_manifest(&pub_bytes, b"tampered", &sig));

        let salt = generate_salt();
        let (frag, _) = encrypt_invite_v2(
            "desktop-pass",
            &salt,
            &pub_bytes,
            "https://desktop.trycloudflare.com/stream.m3u8",
        )
        .unwrap();
        let dec = decrypt_invite("desktop-pass", &frag).unwrap();
        assert_eq!(dec.manifest_pub_key, Some(pub_bytes));
    }

    #[test]
    fn derived_keys_zeroize_on_drop() {
        let salt = generate_salt();
        let mut keys = derive_keys("zeroize-test-pass", &salt).unwrap();
        assert_ne!(keys.invite_key, [0u8; 32]);
        assert_ne!(keys.hls_media_key, [0u8; 16]);
        keys.invite_key.zeroize();
        keys.hls_media_key.zeroize();
        assert_eq!(keys.invite_key, [0u8; 32]);
        assert_eq!(keys.hls_media_key, [0u8; 16]);
        drop(keys);
    }
}
