use crate::paths::app_dir;
use base64::{engine::general_purpose::STANDARD, Engine};
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::fs;
use std::sync::OnceLock;

static MASTER_KEY: OnceLock<[u8; 32]> = OnceLock::new();

fn write_master_key_atomic(key_path: &std::path::Path, hex: &str) -> std::io::Result<()> {
    let tmp_path = key_path.with_file_name(format!(".master.key.{}.tmp", std::process::id()));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp_path)?;
        f.write_all(hex.as_bytes())?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp_path, hex.as_bytes())?;
    }
    match fs::rename(&tmp_path, key_path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            Err(e)
        }
    }
}

fn master_key() -> [u8; 32] {
    *MASTER_KEY.get_or_init(|| {
        let dir = app_dir();
        let _ = fs::create_dir_all(&dir);
        let key_path = dir.join(".master.key");
        if key_path.exists() {
            match fs::read_to_string(&key_path) {
                Ok(raw) => {
                    let raw = raw.trim();
                    if let Some(bytes) = decode_hex(raw) {
                        if bytes.len() == 32 {
                            #[cfg(unix)]
                            {
                                use std::os::unix::fs::PermissionsExt;
                                let _ = fs::set_permissions(
                                    &key_path,
                                    fs::Permissions::from_mode(0o600),
                                );
                            }
                            let mut out = [0u8; 32];
                            out.copy_from_slice(&bytes);
                            return out;
                        }
                    }
                    crate::logger::warn(
                        "providerdock.crypto",
                        "检测到 .master.key 文件内容损坏，拒绝覆盖原文件以保护已存密钥",
                    );
                }
                Err(e) => {
                    crate::logger::warn(
                        "providerdock.crypto",
                        &format!("读取 .master.key 失败（拒绝覆盖原文件）: {}", e),
                    );
                }
            }
            // Never overwrite an existing .master.key on transient I/O or corruption errors.
            let mut ephemeral = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut ephemeral);
            return ephemeral;
        }
        let mut key = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut key);
        if let Err(e) = write_master_key_atomic(&key_path, &to_hex(&key)) {
            crate::logger::warn(
                "providerdock.crypto",
                &format!("写入 .master.key 失败: {}", e),
            );
        }
        key
    })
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

fn keystream_xor(key: &[u8; 32], nonce: &[u8; 16], data: &[u8]) -> Vec<u8> {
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

pub fn encrypt(plaintext: &str) -> String {
    if plaintext.is_empty() {
        return String::new();
    }
    let key = master_key();
    let mut nonce = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut nonce);
    let cipher = keystream_xor(&key, &nonce, plaintext.as_bytes());
    format!("enc:v1:{}:{}", to_hex(&nonce), STANDARD.encode(cipher))
}

pub fn decrypt(ciphertext: &str) -> String {
    if ciphertext.is_empty() {
        return String::new();
    }
    if !ciphertext.starts_with("enc:v1:") {
        return ciphertext.to_string();
    }
    let parts: Vec<&str> = ciphertext.split(':').collect();
    if parts.len() != 4 {
        return String::new();
    }
    let nonce_bytes = match decode_hex(parts[2]) {
        Some(b) => b,
        None => return String::new(),
    };
    if nonce_bytes.len() != 16 {
        return String::new();
    }
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&nonce_bytes);
    let cipher = match STANDARD.decode(parts[3]) {
        Ok(c) => c,
        Err(_) => return String::new(),
    };
    let key = master_key();
    let plain = keystream_xor(&key, &nonce, &cipher);
    String::from_utf8(plain).unwrap_or_default()
}
