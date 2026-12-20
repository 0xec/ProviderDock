//! 云同步数据信封编码与端到端加解密（明文 JSON / PBKDF2-HMAC-SHA256 + AES-256-GCM）。

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use pbkdf2::pbkdf2_hmac;
use rand::RngCore;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::io::{Read, Write};

pub const FORMAT_V1: &str = "providerdock-sync-v1";
pub const FORMAT_V2: &str = "providerdock-sync-v2";
pub const PBKDF2_ITERATIONS: u32 = 600_000;
const MIN_DECODE_ITERATIONS: u32 = 100_000;
const MAX_DECODE_ITERATIONS: u32 = 2_000_000;
const MIN_SALT_BYTES: usize = 16;
const MAX_SALT_BYTES: usize = 64;
const MAX_DECOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ENVELOPE_BYTES: usize = 128 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum SyncEnvelope<T> {
    Encrypted(EncryptedEnvelope),
    Plain(PlainEnvelope<T>),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlainEnvelope<T> {
    format: String,
    encrypted: bool,
    payload: T,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EncryptedEnvelope {
    format: String,
    encrypted: bool,
    kdf: String,
    iterations: u32,
    cipher: String,
    salt: String,
    nonce: String,
    ciphertext: String,
}

fn envelope_aad(enc: &EncryptedEnvelope) -> Vec<u8> {
    format!(
        "{}|{}|{}|{}|{}|{}",
        enc.format, enc.kdf, enc.iterations, enc.cipher, enc.salt, enc.nonce
    )
    .into_bytes()
}

/// 将同步载荷编码为云端存储字节（支持明文 JSON 或带 AAD 认证的 AES-256-GCM v2 加密信封）。
pub fn encode_envelope<T: Serialize>(payload: &T, passphrase: Option<&str>) -> Result<Vec<u8>, String> {
    let key_str = passphrase.map(str::trim).filter(|s| !s.is_empty());
    match key_str {
        None => {
            let env = PlainEnvelope {
                format: FORMAT_V1.to_string(),
                encrypted: false,
                payload,
            };
            serde_json::to_vec_pretty(&env).map_err(|e| format!("序列化同步数据失败: {}", e))
        }
        Some(secret) => {
            let json_bytes =
                serde_json::to_vec(payload).map_err(|e| format!("序列化同步数据失败: {}", e))?;
            let mut gz = GzEncoder::new(Vec::new(), Compression::default());
            gz.write_all(&json_bytes)
                .map_err(|e| format!("压缩同步数据失败: {}", e))?;
            let compressed = gz
                .finish()
                .map_err(|e| format!("完成压缩同步数据失败: {}", e))?;

            let mut salt = [0u8; 16];
            let mut nonce_bytes = [0u8; 12];
            let mut rng = rand::thread_rng();
            rng.fill_bytes(&mut salt);
            rng.fill_bytes(&mut nonce_bytes);

            let mut derived_key = [0u8; 32];
            pbkdf2_hmac::<Sha256>(
                secret.as_bytes(),
                &salt,
                PBKDF2_ITERATIONS,
                &mut derived_key,
            );

            let mut env = EncryptedEnvelope {
                format: FORMAT_V2.to_string(),
                encrypted: true,
                kdf: "pbkdf2-hmac-sha256".to_string(),
                iterations: PBKDF2_ITERATIONS,
                cipher: "aes-256-gcm".to_string(),
                salt: STANDARD.encode(salt),
                nonce: STANDARD.encode(nonce_bytes),
                ciphertext: String::new(),
            };
            let aad = envelope_aad(&env);

            let cipher = Aes256Gcm::new_from_slice(&derived_key)
                .map_err(|e| format!("初始化加密器失败: {}", e))?;
            let nonce = Nonce::from_slice(&nonce_bytes);
            let ciphertext = cipher
                .encrypt(
                    nonce,
                    Payload {
                        msg: compressed.as_slice(),
                        aad: &aad,
                    },
                )
                .map_err(|e| format!("加密同步数据失败: {}", e))?;
            env.ciphertext = STANDARD.encode(ciphertext);
            serde_json::to_vec_pretty(&env).map_err(|e| format!("序列化加密信封失败: {}", e))
        }
    }
}

/// 解码云端同步信封，校验格式、派生密钥并解压还原载荷。
pub fn decode_envelope<T: DeserializeOwned>(raw: &[u8], passphrase: Option<&str>) -> Result<T, String> {
    if raw.len() > MAX_ENVELOPE_BYTES {
        return Err("云端备份文件超出安全大小限制".into());
    }
    let env: SyncEnvelope<T> = serde_json::from_slice(raw)
        .map_err(|e| format!("解析云端备份格式失败（文件可能损坏或非本程序备份）: {}", e))?;

    let configured_passphrase = passphrase.map(str::trim).filter(|s| !s.is_empty());

    match env {
        SyncEnvelope::Plain(plain) => {
            if configured_passphrase.is_some() {
                return Err(
                    "检测到明文云端备份，但本地已配置「云数据加密密钥」，已拒绝降级加载以防止篡改"
                        .into(),
                );
            }
            if plain.format != FORMAT_V1 {
                return Err(format!("不支持的云端备份格式版本: {}", plain.format));
            }
            if plain.encrypted {
                return Err("云端备份信封字段矛盾，无法按明文解析".into());
            }
            Ok(plain.payload)
        }
        SyncEnvelope::Encrypted(enc) => {
            let is_v2 = enc.format == FORMAT_V2;
            if enc.format != FORMAT_V1 && !is_v2 {
                return Err(format!("不支持的云端备份格式版本: {}", enc.format));
            }
            if !enc.encrypted {
                return Err("云端备份信封字段矛盾，无法按加密解析".into());
            }
            if enc.kdf != "pbkdf2-hmac-sha256" || enc.cipher != "aes-256-gcm" {
                return Err(format!("不支持的加密算法: {} / {}", enc.kdf, enc.cipher));
            }
            if enc.iterations < MIN_DECODE_ITERATIONS || enc.iterations > MAX_DECODE_ITERATIONS {
                return Err(format!("非法的密钥派生迭代次数: {}", enc.iterations));
            }
            let secret = configured_passphrase.ok_or_else(|| {
                "云端备份已加密，请先填写「云数据加密密钥」后再下载".to_string()
            })?;

            let salt = STANDARD
                .decode(enc.salt.trim())
                .map_err(|_| "云端备份 salt 字段损坏".to_string())?;
            if salt.len() < MIN_SALT_BYTES {
                return Err("云端备份 salt 长度不足".into());
            }
            if salt.len() > MAX_SALT_BYTES {
                return Err("云端备份 salt 长度超出安全限制".into());
            }
            let nonce_bytes = STANDARD
                .decode(enc.nonce.trim())
                .map_err(|_| "云端备份 nonce 字段损坏".to_string())?;
            if nonce_bytes.len() != 12 {
                return Err("云端备份 nonce 长度无效".into());
            }
            let ciphertext = STANDARD
                .decode(enc.ciphertext.trim())
                .map_err(|_| "云端备份密文 Base64 解码失败".to_string())?;

            let mut derived_key = [0u8; 32];
            pbkdf2_hmac::<Sha256>(secret.as_bytes(), &salt, enc.iterations, &mut derived_key);

            let cipher = Aes256Gcm::new_from_slice(&derived_key)
                .map_err(|e| format!("初始化解密器失败: {}", e))?;
            let nonce = Nonce::from_slice(&nonce_bytes);
            let compressed = if is_v2 {
                let aad = envelope_aad(&enc);
                cipher.decrypt(
                    nonce,
                    Payload {
                        msg: ciphertext.as_slice(),
                        aad: &aad,
                    },
                )
            } else {
                cipher.decrypt(nonce, ciphertext.as_slice())
            }
            .map_err(|_| "云数据加密密钥不正确或云端数据已损坏".to_string())?;

            let mut gz = GzDecoder::new(compressed.as_slice()).take(MAX_DECOMPRESSED_BYTES + 1);
            let mut json_bytes = Vec::new();
            gz.read_to_end(&mut json_bytes)
                .map_err(|e| format!("解压云端同步数据失败: {}", e))?;
            if json_bytes.len() as u64 > MAX_DECOMPRESSED_BYTES {
                return Err("云端同步数据解压后超出安全大小限制".into());
            }

            serde_json::from_slice(&json_bytes)
                .map_err(|e| format!("反序列化云端同步内容失败: {}", e))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Sample {
        name: String,
        items: Vec<i32>,
    }

    #[test]
    fn plain_roundtrip() {
        let data = Sample {
            name: "测试".into(),
            items: vec![1, 2, 3],
        };
        let encoded = encode_envelope(&data, None).unwrap();
        let val: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(val["encrypted"], false);
        let decoded: Sample = decode_envelope(&encoded, None).unwrap();
        assert_eq!(decoded, data);

        // Plaintext downgrade must be rejected when a passphrase is configured.
        let downgrade_err = decode_envelope::<Sample>(&encoded, Some("my-secret-pass")).unwrap_err();
        assert!(downgrade_err.contains("降级") || downgrade_err.contains("明文"));
    }

    #[test]
    fn encrypted_roundtrip_and_auth_checks() {
        let data = Sample {
            name: "秘密配置".into(),
            items: vec![42, 99],
        };
        let encoded = encode_envelope(&data, Some("my-secret-pass")).unwrap();
        let val: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(val["format"], FORMAT_V2);
        assert_eq!(val["encrypted"], true);
        assert_eq!(val["cipher"], "aes-256-gcm");
        assert_eq!(val["iterations"], PBKDF2_ITERATIONS);

        let decoded: Sample = decode_envelope(&encoded, Some("my-secret-pass")).unwrap();
        assert_eq!(decoded, data);

        // Missing passphrase should be rejected clearly.
        let missing_err = decode_envelope::<Sample>(&encoded, None).unwrap_err();
        assert!(missing_err.contains("云数据加密密钥"));

        // Wrong passphrase should fail authentication.
        let wrong_err = decode_envelope::<Sample>(&encoded, Some("wrong-pass")).unwrap_err();
        assert!(wrong_err.contains("不正确"));

        // Tampered ciphertext should fail authentication.
        let mut tampered = val.clone();
        let orig = tampered["ciphertext"].as_str().unwrap().to_string();
        let mut bytes = STANDARD.decode(orig).unwrap();
        bytes[0] ^= 0xff;
        tampered["ciphertext"] = serde_json::json!(STANDARD.encode(bytes));
        let tampered_raw = serde_json::to_vec(&tampered).unwrap();
        assert!(decode_envelope::<Sample>(&tampered_raw, Some("my-secret-pass")).is_err());

        // Tampered AAD header field (`format` downgraded to v1) must fail authentication.
        let mut tampered_header = val;
        tampered_header["format"] = serde_json::json!(FORMAT_V1);
        let tampered_header_raw = serde_json::to_vec(&tampered_header).unwrap();
        assert!(decode_envelope::<Sample>(&tampered_header_raw, Some("my-secret-pass")).is_err());
    }

    #[test]
    fn rejects_weak_iterations_and_short_salt() {
        let low_iter = serde_json::json!({
            "format": FORMAT_V2,
            "encrypted": true,
            "kdf": "pbkdf2-hmac-sha256",
            "iterations": 1000,
            "cipher": "aes-256-gcm",
            "salt": STANDARD.encode([1u8; 16]),
            "nonce": STANDARD.encode([2u8; 12]),
            "ciphertext": STANDARD.encode([3u8; 24]),
        });
        assert!(decode_envelope::<Sample>(
            &serde_json::to_vec(&low_iter).unwrap(),
            Some("pass")
        )
        .is_err());

        let short_salt = serde_json::json!({
            "format": FORMAT_V2,
            "encrypted": true,
            "kdf": "pbkdf2-hmac-sha256",
            "iterations": PBKDF2_ITERATIONS,
            "cipher": "aes-256-gcm",
            "salt": STANDARD.encode([1u8; 4]),
            "nonce": STANDARD.encode([2u8; 12]),
            "ciphertext": STANDARD.encode([3u8; 24]),
        });
        assert!(decode_envelope::<Sample>(
            &serde_json::to_vec(&short_salt).unwrap(),
            Some("pass")
        )
        .is_err());
    }
}
