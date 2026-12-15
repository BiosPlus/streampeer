use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use hmac::Hmac;
use pbkdf2::pbkdf2;
use rand::{distributions::Uniform, rngs::OsRng, Rng, RngCore};
use sha2::Sha256;
use thiserror::Error;
use zeroize::Zeroize;

pub const VERSION_V1: u8 = 0x01;
/// Legacy signed invite format without AAD header authentication.
/// Deprecated: broadcasters must emit [`VERSION_V3`]. Retained for decryption backwards compatibility.
pub const VERSION_V2: u8 = 0x02;
pub const VERSION_V3: u8 = 0x03;
pub const SALT_SIZE: usize = 16;
pub const IV_SIZE: usize = 12;
pub const ED25519_PUBKEY_SIZE: usize = 32;
pub const GCM_TAG_SIZE: usize = 16;
pub const HEADER_SIZE_V3: usize = 1 + SALT_SIZE + IV_SIZE + ED25519_PUBKEY_SIZE;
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
    let dist = Uniform::from(0..ALPHABET.len());
    let mut out = String::with_capacity(length);
    for _ in 0..length {
        let idx = rng.sample(dist);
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
    pbkdf2::<Hmac<Sha256>>(
        passphrase.as_bytes(),
        salt,
        PBKDF2_ITERATIONS,
        &mut master_key,
    )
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
    let cipher =
        Aes256Gcm::new_from_slice(&keys.invite_key).map_err(|_| CryptoError::EncryptFailed)?;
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

pub fn encrypt_invite_v3(
    passphrase: &str,
    salt: &[u8; SALT_SIZE],
    manifest_pub_key: &[u8; ED25519_PUBKEY_SIZE],
    origin_url: &str,
) -> Result<(String, DerivedKeys), CryptoError> {
    let iv = generate_iv();
    encrypt_invite_v3_with_iv(passphrase, salt, &iv, manifest_pub_key, origin_url)
}

pub fn encrypt_invite_v3_with_iv(
    passphrase: &str,
    salt: &[u8],
    iv: &[u8],
    manifest_pub_key: &[u8; ED25519_PUBKEY_SIZE],
    origin_url: &str,
) -> Result<(String, DerivedKeys), CryptoError> {
    encrypt_signed_invite_with_iv(
        VERSION_V3,
        passphrase,
        salt,
        iv,
        manifest_pub_key,
        origin_url,
        true,
    )
}

/// Legacy v2 invite encryption without AAD header authentication.
/// Deprecated: use [`encrypt_invite_v3`] instead.
pub fn encrypt_invite_v2(
    passphrase: &str,
    salt: &[u8; SALT_SIZE],
    manifest_pub_key: &[u8; ED25519_PUBKEY_SIZE],
    origin_url: &str,
) -> Result<(String, DerivedKeys), CryptoError> {
    let iv = generate_iv();
    encrypt_invite_v2_with_iv(passphrase, salt, &iv, manifest_pub_key, origin_url)
}

/// Legacy v2 invite encryption with explicit IV without AAD header authentication.
/// Deprecated: use [`encrypt_invite_v3_with_iv`] instead.
pub fn encrypt_invite_v2_with_iv(
    passphrase: &str,
    salt: &[u8],
    iv: &[u8],
    manifest_pub_key: &[u8; ED25519_PUBKEY_SIZE],
    origin_url: &str,
) -> Result<(String, DerivedKeys), CryptoError> {
    encrypt_signed_invite_with_iv(
        VERSION_V2,
        passphrase,
        salt,
        iv,
        manifest_pub_key,
        origin_url,
        false,
    )
}

fn encrypt_signed_invite_with_iv(
    version: u8,
    passphrase: &str,
    salt: &[u8],
    iv: &[u8],
    manifest_pub_key: &[u8; ED25519_PUBKEY_SIZE],
    origin_url: &str,
    bind_aad: bool,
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
    let cipher =
        Aes256Gcm::new_from_slice(&keys.invite_key).map_err(|_| CryptoError::EncryptFailed)?;
    let nonce = Nonce::from_slice(iv);

    let mut header = Vec::with_capacity(HEADER_SIZE_V3);
    header.push(version);
    header.extend_from_slice(salt);
    header.extend_from_slice(iv);
    header.extend_from_slice(manifest_pub_key);

    let aad: &[u8] = if bind_aad { &header } else { &[] };
    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: origin_url.as_bytes(),
                aad,
            },
        )
        .map_err(|_| CryptoError::EncryptFailed)?;

    let mut payload = Vec::with_capacity(header.len() + ciphertext.len());
    payload.extend_from_slice(&header);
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
    if version != VERSION_V1 && version != VERSION_V2 && version != VERSION_V3 {
        return Err(CryptoError::InvalidFragment);
    }

    let mut salt = [0u8; SALT_SIZE];
    salt.copy_from_slice(&raw[1..1 + SALT_SIZE]);
    let iv = &raw[1 + SALT_SIZE..1 + SALT_SIZE + IV_SIZE];

    let (manifest_pub_key, aad, ciphertext) = if version == VERSION_V2 || version == VERSION_V3 {
        if raw.len() < HEADER_SIZE_V3 + GCM_TAG_SIZE {
            return Err(CryptoError::InvalidFragment);
        }
        let mut pub_key = [0u8; ED25519_PUBKEY_SIZE];
        pub_key.copy_from_slice(&raw[1 + SALT_SIZE + IV_SIZE..HEADER_SIZE_V3]);
        let aad: &[u8] = if version == VERSION_V3 {
            &raw[..HEADER_SIZE_V3]
        } else {
            &[]
        };
        (Some(pub_key), aad, &raw[HEADER_SIZE_V3..])
    } else {
        (None, &[][..], &raw[1 + SALT_SIZE + IV_SIZE..])
    };

    let keys = derive_keys(passphrase, &salt)?;
    let cipher =
        Aes256Gcm::new_from_slice(&keys.invite_key).map_err(|_| CryptoError::DecryptionFailed)?;
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(iv),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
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
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CryptoVectors {
        key_derivation: Vec<KeyDerivationVector>,
        invite_v1: Vec<InviteV1Vector>,
        invite_v3: Vec<InviteV3Vector>,
        ed25519: Vec<Ed25519Vector>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct KeyDerivationVector {
        passphrase: String,
        salt_hex: String,
        invite_key_hex: String,
        hls_media_key_hex: String,
        swarm_id: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct InviteV1Vector {
        passphrase: String,
        salt_hex: String,
        iv_hex: String,
        origin_url: String,
        invite_key_hex: String,
        hls_media_key_hex: String,
        swarm_id: String,
        raw_hex: String,
        fragment: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct InviteV3Vector {
        passphrase: String,
        salt_hex: String,
        iv_hex: String,
        manifest_pub_key_hex: String,
        origin_url: String,
        invite_key_hex: String,
        hls_media_key_hex: String,
        swarm_id: String,
        aad_hex: String,
        raw_hex: String,
        fragment: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Ed25519Vector {
        seed_hex: String,
        public_key_hex: String,
        manifest_text: String,
        signature_base64_url: String,
        signature_hex: String,
    }

    fn load_vectors() -> CryptoVectors {
        serde_json::from_str(include_str!("../../../docs/crypto-vectors.json"))
            .expect("parse docs/crypto-vectors.json")
    }

    #[test]
    fn matches_canonical_cross_language_vectors() {
        let vecs = load_vectors();
        assert!(!vecs.key_derivation.is_empty());
        assert!(!vecs.invite_v1.is_empty());
        assert!(!vecs.invite_v3.is_empty());
        assert!(!vecs.ed25519.is_empty());

        for kd in &vecs.key_derivation {
            let salt = hex::decode(&kd.salt_hex).unwrap();
            let keys = derive_keys(&kd.passphrase, &salt).unwrap();
            assert_eq!(hex::encode(keys.invite_key), kd.invite_key_hex);
            assert_eq!(hex::encode(keys.hls_media_key), kd.hls_media_key_hex);
            assert_eq!(keys.swarm_id, kd.swarm_id);
        }

        for v1 in &vecs.invite_v1 {
            let salt = hex::decode(&v1.salt_hex).unwrap();
            let iv = hex::decode(&v1.iv_hex).unwrap();
            let (frag, keys) =
                encrypt_invite_v1_with_iv(&v1.passphrase, &salt, &iv, &v1.origin_url).unwrap();
            assert_eq!(hex::encode(keys.invite_key), v1.invite_key_hex);
            assert_eq!(hex::encode(keys.hls_media_key), v1.hls_media_key_hex);
            assert_eq!(keys.swarm_id, v1.swarm_id);
            assert_eq!(frag, v1.fragment);
            assert_eq!(
                hex::encode(URL_SAFE_NO_PAD.decode(&frag).unwrap()),
                v1.raw_hex
            );

            for input in [v1.fragment.as_str(), &format!("#{}", v1.fragment)] {
                let dec = decrypt_invite(&v1.passphrase, input).unwrap();
                assert_eq!(dec.origin_url, v1.origin_url);
                assert_eq!(dec.salt, salt.as_slice());
                assert_eq!(dec.keys.swarm_id, v1.swarm_id);
                assert_eq!(dec.manifest_pub_key, None);
            }
        }

        for v3 in &vecs.invite_v3 {
            let salt = hex::decode(&v3.salt_hex).unwrap();
            let iv = hex::decode(&v3.iv_hex).unwrap();
            let pub_bytes: [u8; 32] = hex::decode(&v3.manifest_pub_key_hex)
                .unwrap()
                .try_into()
                .unwrap();

            let (frag, keys) =
                encrypt_invite_v3_with_iv(&v3.passphrase, &salt, &iv, &pub_bytes, &v3.origin_url)
                    .unwrap();
            assert_eq!(hex::encode(keys.invite_key), v3.invite_key_hex);
            assert_eq!(hex::encode(keys.hls_media_key), v3.hls_media_key_hex);
            assert_eq!(keys.swarm_id, v3.swarm_id);
            assert_eq!(frag, v3.fragment);

            let raw = URL_SAFE_NO_PAD.decode(&frag).unwrap();
            assert_eq!(hex::encode(&raw), v3.raw_hex);
            assert_eq!(hex::encode(&raw[..HEADER_SIZE_V3]), v3.aad_hex);

            for input in [v3.fragment.as_str(), &format!("#{}", v3.fragment)] {
                let dec = decrypt_invite(&v3.passphrase, input).unwrap();
                assert_eq!(dec.origin_url, v3.origin_url);
                assert_eq!(dec.salt, salt.as_slice());
                assert_eq!(dec.keys.swarm_id, v3.swarm_id);
                assert_eq!(dec.manifest_pub_key, Some(pub_bytes));
            }
        }

        for ed in &vecs.ed25519 {
            let seed: [u8; 32] = hex::decode(&ed.seed_hex).unwrap().try_into().unwrap();
            let signing_key = SigningKey::from_bytes(&seed);
            let pub_bytes = signing_key.verifying_key().to_bytes();
            assert_eq!(hex::encode(pub_bytes), ed.public_key_hex);

            let sig_b64 = sign_manifest(&signing_key, ed.manifest_text.as_bytes());
            assert_eq!(sig_b64, ed.signature_base64_url);
            assert_eq!(
                hex::encode(URL_SAFE_NO_PAD.decode(&sig_b64).unwrap()),
                ed.signature_hex
            );
            assert!(verify_manifest(
                &pub_bytes,
                ed.manifest_text.as_bytes(),
                &sig_b64
            ));
            assert!(!verify_manifest(
                &pub_bytes,
                format!("{}tampered", ed.manifest_text).as_bytes(),
                &sig_b64
            ));
        }
    }

    #[test]
    fn invite_v3_aad_rejects_tampered_header_bytes() {
        let vecs = load_vectors();
        let v3 = &vecs.invite_v3[0];
        let orig = URL_SAFE_NO_PAD.decode(&v3.fragment).unwrap();

        // Version downgrade 0x03 -> 0x02 must fail GCM authentication
        let mut downgrade = orig.clone();
        downgrade[0] ^= 0x01;
        assert!(matches!(
            decrypt_invite(&v3.passphrase, &URL_SAFE_NO_PAD.encode(&downgrade)),
            Err(CryptoError::DecryptionFailed)
        ));

        // Unsupported version 0x03 -> 0x07 must fail fragment validation
        let mut bad_ver = orig.clone();
        bad_ver[0] ^= 0x04;
        assert!(matches!(
            decrypt_invite(&v3.passphrase, &URL_SAFE_NO_PAD.encode(&bad_ver)),
            Err(CryptoError::InvalidFragment)
        ));

        // Flipping 1 bit in salt (1, 16), iv (17, 28), manifest_pub_key (29, 45, 60), and tag (last)
        for offset in [1, 16, 17, 28, 29, 45, 60, orig.len() - 1] {
            let mut tampered = orig.clone();
            tampered[offset] ^= 0x01;
            assert!(
                matches!(
                    decrypt_invite(&v3.passphrase, &URL_SAFE_NO_PAD.encode(&tampered)),
                    Err(CryptoError::DecryptionFailed)
                ),
                "expected DecryptionFailed when tampering byte at offset {offset}"
            );
        }
    }

    #[test]
    fn ed25519_manifest_and_v3_v2_invite_roundtrip() {
        let signer = generate_manifest_signer();
        let pub_bytes = signer.verifying_key().to_bytes();
        let manifest = b"#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\nseg_00007.ts\n";
        let sig = sign_manifest(&signer, manifest);
        assert!(verify_manifest(&pub_bytes, manifest, &sig));
        assert!(!verify_manifest(&pub_bytes, b"tampered", &sig));

        let salt = generate_salt();
        let (frag_v3, _) = encrypt_invite_v3(
            "desktop-pass",
            &salt,
            &pub_bytes,
            "https://desktop.trycloudflare.com/stream.m3u8",
        )
        .unwrap();
        let raw_v3 = URL_SAFE_NO_PAD.decode(&frag_v3).unwrap();
        assert_eq!(raw_v3[0], VERSION_V3);
        let dec_v3 = decrypt_invite("desktop-pass", &frag_v3).unwrap();
        assert_eq!(dec_v3.manifest_pub_key, Some(pub_bytes));

        // Legacy v2 backwards compatibility
        let (frag_v2, _) = encrypt_invite_v2(
            "desktop-pass",
            &salt,
            &pub_bytes,
            "https://desktop.trycloudflare.com/stream.m3u8",
        )
        .unwrap();
        let dec_v2 = decrypt_invite("desktop-pass", &frag_v2).unwrap();
        assert_eq!(dec_v2.manifest_pub_key, Some(pub_bytes));
    }

    #[test]
    fn generate_passphrase_uses_expected_alphabet() {
        const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
        let pass = generate_passphrase(64);
        assert_eq!(pass.len(), 64);
        assert!(pass.bytes().all(|b| ALPHABET.contains(&b)));
    }

    #[test]
    fn derived_keys_and_signing_key_zeroize_on_drop() {
        fn assert_zeroize_on_drop<T: zeroize::ZeroizeOnDrop>() {}
        assert_zeroize_on_drop::<SigningKey>();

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
