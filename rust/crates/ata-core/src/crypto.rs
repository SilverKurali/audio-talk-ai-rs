use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rand::RngCore;
use rand::rngs::OsRng;
use thiserror::Error;

pub const ENC_PREFIX: &str = "enc:";
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("encryption failed")]
    Encrypt,
    #[error("decryption failed (wrong key or corrupted ciphertext)")]
    Decrypt,
    #[error("invalid base64 in encrypted secret: {0}")]
    Base64(#[from] base64::DecodeError),
    #[error("decrypted secret is not valid UTF-8: {0}")]
    Utf8(#[from] std::string::FromUtf8Error),
    #[error("stored secret too short")]
    TooShort,
    #[error("encryption key file missing at {0}")]
    MissingKey(PathBuf),
    #[error("invalid key length in {path}: expected >= 32 bytes, got {len}")]
    InvalidKeyLength { path: PathBuf, len: usize },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

fn config_dir_from(xdg: Option<&str>, home: Option<&str>) -> PathBuf {
    if let Some(xdg) = xdg.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(xdg).join("koe");
    }
    if let Some(home) = home.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(home).join(".config").join("koe");
    }
    PathBuf::from(".config/koe")
}

pub fn config_dir() -> PathBuf {
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    config_dir_from(xdg.as_deref(), home.as_deref())
}

pub fn key_file_path() -> PathBuf {
    config_dir().join("key")
}

pub fn load_existing_key_at(path: &Path) -> Result<[u8; 32], CryptoError> {
    let data = match fs::read(path) {
        Ok(d) => d,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(CryptoError::MissingKey(path.to_path_buf()));
        }
        Err(err) => return Err(CryptoError::Io(err)),
    };
    if data.len() < 32 {
        return Err(CryptoError::InvalidKeyLength {
            path: path.to_path_buf(),
            len: data.len(),
        });
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&data[..32]);
    Ok(key)
}

pub fn load_or_create_key_at(path: &Path) -> Result<[u8; 32], CryptoError> {
    match load_existing_key_at(path) {
        Ok(key) => return Ok(key),
        Err(CryptoError::MissingKey(_)) => {}
        Err(err) => return Err(err),
    }

    let mut key = [0u8; 32];
    OsRng.fill_bytes(&mut key);

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent)?;
    }

    // Write the 32-byte key to a unique 0600 temp file first, then atomically publish via
    // `hard_link` (which fails with AlreadyExists without overwriting if another caller won).
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("key");
    let (tmp_path, mut file) = loop {
        let mut rnd = [0u8; 8];
        OsRng.fill_bytes(&mut rnd);
        let suffix = u64::from_le_bytes(rnd);
        let candidate = parent.join(format!(
            ".{file_name}.tmp.{}.{suffix:016x}",
            std::process::id()
        ));
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&candidate)
        {
            Ok(f) => break (candidate, f),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(CryptoError::Io(err)),
        }
    };

    let write_res = (|| -> Result<(), std::io::Error> {
        file.write_all(&key)?;
        file.flush()?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        drop(file);
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(CryptoError::Io(err));
    }

    let link_res = fs::hard_link(&tmp_path, path);
    let _ = fs::remove_file(&tmp_path);
    match link_res {
        Ok(()) => Ok(key),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => load_existing_key_at(path),
        Err(err) => Err(CryptoError::Io(err)),
    }
}

pub fn encrypt_string(plain: &str, key: &[u8; 32]) -> Result<String, CryptoError> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| CryptoError::Encrypt)?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plain.as_bytes())
        .map_err(|_| CryptoError::Encrypt)?;

    let mut combined = Vec::with_capacity(NONCE_LEN + ciphertext.len());
    combined.extend_from_slice(&nonce_bytes);
    combined.extend_from_slice(&ciphertext);
    Ok(format!("{ENC_PREFIX}{}", STANDARD.encode(combined)))
}

pub fn decrypt_string(value: &str, key: &[u8; 32]) -> Result<String, CryptoError> {
    if value.is_empty() {
        return Ok(String::new());
    }
    let encoded = value.strip_prefix(ENC_PREFIX).unwrap_or(value);
    let raw = STANDARD.decode(encoded)?;
    if raw.len() < NONCE_LEN + TAG_LEN {
        return Err(CryptoError::TooShort);
    }
    let (nonce_bytes, ct) = raw.split_at(NONCE_LEN);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| CryptoError::Decrypt)?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(nonce_bytes), ct)
        .map_err(|_| CryptoError::Decrypt)?;
    Ok(String::from_utf8(plaintext)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn encrypt_decrypt_roundtrip_and_empty_passthrough() {
        let mut key = [0u8; 32];
        for (i, b) in key.iter_mut().enumerate() {
            *b = i as u8;
        }
        let mut wrong_key = key;
        wrong_key[0] ^= 0xFF;

        assert_eq!(encrypt_string("", &key).unwrap(), "");
        assert_eq!(decrypt_string("", &key).unwrap(), "");

        for sample in [
            "my-secret-appkey-12345",
            "with/slash:and=plus+special chars 中文",
        ] {
            let enc = encrypt_string(sample, &key).unwrap();
            assert!(enc.starts_with(ENC_PREFIX));
            let raw = STANDARD
                .decode(enc.trim_start_matches(ENC_PREFIX))
                .unwrap();
            assert_eq!(raw.len(), 12 + sample.len() + 16);
            assert_eq!(decrypt_string(&enc, &key).unwrap(), sample);
            assert!(decrypt_string(&enc, &wrong_key).is_err());
        }
    }

    #[test]
    fn go_gcm_wire_vector_compatibility() {
        // Generated with standard AES-256-GCM (key = 0x00..0x1f, nonce = 0x00..0x0b, AAD = empty),
        // identical to Go crypto/cipher.NewGCM Seal(nonce, nonce, pt, nil).
        let mut key = [0u8; 32];
        for (i, b) in key.iter_mut().enumerate() {
            *b = i as u8;
        }
        let go_vector =
            "enc:AAECAwQFBgcICQoLKnv7aKCGsH75bPb72MQTCPr7Y4xdncn7Z9dc6o/tleMIZOShEm6DAA==";
        let decrypted = decrypt_string(go_vector, &key).unwrap();
        assert_eq!(decrypted, "my-secret-api-key-中文");
    }

    #[test]
    fn key_creation_sets_0600_and_reloads_stably() {
        let dir = tempdir().unwrap();
        let kp = dir.path().join("nested").join("key");
        let k1 = load_or_create_key_at(&kp).unwrap();
        assert_eq!(
            fs::metadata(&kp).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let k2 = load_or_create_key_at(&kp).unwrap();
        assert_eq!(k1, k2);
    }

    #[test]
    fn config_dir_uses_koe_paths() {
        assert_eq!(
            config_dir_from(Some("/tmp/xdg-cfg"), Some("/home/alice")),
            PathBuf::from("/tmp/xdg-cfg/koe")
        );
        assert_eq!(
            config_dir_from(Some("  "), Some("/home/alice")),
            PathBuf::from("/home/alice/.config/koe")
        );
        assert_eq!(
            config_dir_from(None, Some("/home/alice")),
            PathBuf::from("/home/alice/.config/koe")
        );
        assert_eq!(config_dir_from(None, None), PathBuf::from(".config/koe"));
        assert_eq!(
            config_dir().file_name().and_then(|s| s.to_str()),
            Some("koe")
        );
        assert_eq!(
            key_file_path().file_name().and_then(|s| s.to_str()),
            Some("key")
        );
        assert_eq!(
            key_file_path()
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str()),
            Some("koe")
        );
    }

    #[test]
    fn concurrent_load_or_create_key_at_returns_identical_32_byte_key() {
        let dir = tempdir().unwrap();
        let kp = dir.path().join("key");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(16));
        let mut handles = Vec::new();
        for _ in 0..16 {
            let p = kp.clone();
            let b = barrier.clone();
            handles.push(std::thread::spawn(move || {
                b.wait();
                load_or_create_key_at(&p).unwrap()
            }));
        }
        let keys: Vec<[u8; 32]> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        for k in &keys[1..] {
            assert_eq!(k, &keys[0], "all concurrent callers must observe the same key");
        }
        assert_eq!(
            fs::metadata(&kp).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
    }
}
