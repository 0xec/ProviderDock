use crate::paths::app_dir;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{engine::general_purpose::STANDARD, Engine};
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::sync::Mutex;

static MASTER_KEY_CACHE: Mutex<Option<[u8; 32]>> = Mutex::new(None);

fn create_master_key_exclusive(key_path: &std::path::Path, hex: &str) -> std::io::Result<()> {
    let tmp_path = key_path.with_file_name(format!(".master.key.{}.tmp", std::process::id()));
    #[cfg(unix)]
    let mut f = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp_path)?
    };
    #[cfg(not(unix))]
    let mut f = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp_path)?;
    if let Err(e) = f.write_all(hex.as_bytes()).and_then(|()| f.sync_all()) {
        drop(f);
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    drop(f);
    // Hard-link publishes the complete, synced file atomically without overwriting
    // an existing `.master.key` (and prevents another process from observing 0 bytes).
    let link_res = fs::hard_link(&tmp_path, key_path);
    let _ = fs::remove_file(&tmp_path);
    link_res
}

fn read_existing_master_key(key_path: &std::path::Path) -> Result<[u8; 32], String> {
    let raw = fs::read_to_string(key_path)
        .map_err(|e| format!("读取 .master.key 失败（拒绝覆盖原文件）: {}", e))?;
    let trimmed = raw.trim();
    let bytes = decode_hex(trimmed)
        .filter(|b| b.len() == 32)
        .ok_or_else(|| "检测到 .master.key 文件内容损坏，拒绝覆盖原文件以保护已存密钥".to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(key_path, fs::Permissions::from_mode(0o600));
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Ok(out)
}

/// Load or atomically initialize the local master key.
/// Never falls back to an ephemeral key on I/O or corruption errors.
pub fn master_key() -> Result<[u8; 32], String> {
    let mut guard = MASTER_KEY_CACHE
        .lock()
        .map_err(|_| "主密钥锁异常".to_string())?;
    if let Some(cached) = *guard {
        return Ok(cached);
    }

    let dir = app_dir();
    crate::util::ensure_private_dir(&dir)
        .map_err(|e| format!("创建主密钥目录失败: {}", e))?;
    let key_path = dir.join(".master.key");

    let key = if key_path.exists() {
        read_existing_master_key(&key_path)?
    } else {
        let mut generated = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut generated);
        match create_master_key_exclusive(&key_path, &to_hex(&generated)) {
            Ok(()) => generated,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // Another process created `.master.key` concurrently; load theirs.
                read_existing_master_key(&key_path)?
            }
            Err(e) => return Err(format!("写入 .master.key 失败: {}", e)),
        }
    };

    *guard = Some(key);
    Ok(key)
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16)?;
        let lo = (bytes[i + 1] as char).to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
        i += 2;
    }
    Some(out)
}

fn keystream_xor_v1(key: &[u8; 32], nonce: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut counter: u64 = 0;
    while out.len() < data.len() {
        let mut h = Sha256::new();
        h.update(key);
        h.update(nonce);
        h.update(counter.to_string().as_bytes());
        let block = h.finalize();
        out.extend_from_slice(&block);
        counter += 1;
    }
    out.truncate(data.len());
    data.iter().zip(out.iter()).map(|(a, b)| a ^ b).collect()
}

/// Authenticated encryption using AES-256-GCM (`enc:v2:<nonce_hex>:<b64>`).
pub fn encrypt_checked(plaintext: &str) -> Result<String, String> {
    if plaintext.is_empty() {
        return Ok(String::new());
    }
    let key = master_key()?;
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|e| format!("初始化本地加密器失败: {}", e))?;
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext.as_bytes())
        .map_err(|e| format!("本地加密失败: {}", e))?;
    Ok(format!("enc:v2:{}:{}", to_hex(&nonce_bytes), STANDARD.encode(ct)))
}

/// Decrypt `enc:v2:` (AES-256-GCM) or legacy `enc:v1:` ciphertexts.
pub fn decrypt_checked(ciphertext: &str) -> Result<String, String> {
    if ciphertext.is_empty() {
        return Ok(String::new());
    }
    if let Some(rest) = ciphertext.strip_prefix("enc:v2:") {
        let (nonce_hex, b64) = rest
            .split_once(':')
            .ok_or_else(|| "本地密文格式无效".to_string())?;
        let nonce_bytes = decode_hex(nonce_hex)
            .filter(|b| b.len() == 12)
            .ok_or_else(|| "本地密文 nonce 无效".to_string())?;
        let ct = STANDARD
            .decode(b64)
            .map_err(|_| "本地密文 Base64 解码失败".to_string())?;
        let key = master_key()?;
        let cipher = Aes256Gcm::new_from_slice(&key)
            .map_err(|e| format!("初始化本地解密器失败: {}", e))?;
        let plain = cipher
            .decrypt(Nonce::from_slice(&nonce_bytes), ct.as_slice())
            .map_err(|_| "本地密文校验失败或密钥不匹配".to_string())?;
        return String::from_utf8(plain).map_err(|_| "本地解密结果非有效 UTF-8".to_string());
    }
    if let Some(rest) = ciphertext.strip_prefix("enc:v1:") {
        let (nonce_hex, b64) = rest
            .split_once(':')
            .ok_or_else(|| "旧版密文格式无效".to_string())?;
        let nonce_bytes = decode_hex(nonce_hex)
            .filter(|b| b.len() == 16)
            .ok_or_else(|| "旧版密文 nonce 无效".to_string())?;
        let mut nonce = [0u8; 16];
        nonce.copy_from_slice(&nonce_bytes);
        let cipher = STANDARD
            .decode(b64)
            .map_err(|_| "旧版密文 Base64 解码失败".to_string())?;
        let key = master_key()?;
        let plain = keystream_xor_v1(&key, &nonce, &cipher);
        return String::from_utf8(plain).map_err(|_| "旧版解密结果非有效 UTF-8".to_string());
    }
    // Unknown encrypted schemes (e.g. a future `enc:v3:` or a truncated
    // `enc:v2` prefix) must never be treated as plaintext secrets.
    if ciphertext.starts_with("enc:") {
        return Err("不支持的本地密文格式版本".to_string());
    }
    Ok(ciphertext.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v2_roundtrip_and_tamper_detection() {
        let secret = "sk-test-aead-secret-12345";
        let enc = encrypt_checked(secret).unwrap();
        assert!(enc.starts_with("enc:v2:"));
        assert_eq!(decrypt_checked(&enc).unwrap(), secret);

        // Tamper with ciphertext byte
        let mut parts: Vec<String> = enc.split(':').map(String::from).collect();
        let mut raw = STANDARD.decode(&parts[3]).unwrap();
        raw[0] ^= 0xFF;
        parts[3] = STANDARD.encode(raw);
        let tampered = parts.join(":");
        assert!(decrypt_checked(&tampered).is_err());
    }

    #[test]
    fn decrypts_legacy_v1_ciphertext() {
        let key = master_key().unwrap();
        let nonce = [7u8; 16];
        let pt = "legacy-secret-value";
        let ct = keystream_xor_v1(&key, &nonce, pt.as_bytes());
        let legacy = format!("enc:v1:{}:{}", to_hex(&nonce), STANDARD.encode(ct));
        assert_eq!(decrypt_checked(&legacy).unwrap(), pt);
    }
}
