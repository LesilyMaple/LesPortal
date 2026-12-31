//! Format 1 uses authenticated, independently keyed records. A new 256-bit
//! salt derives a single-use record key; retries reuse the sealed bytes.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::{
    aead, hkdf, pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::num::NonZeroU32;

const FORMAT: &str = "lesportal-sync-1/pbkdf2-sha256-600000/hkdf-sha256/aes256gcm";
const DAMAGED: &str = "[pause]空间或备份完整性校验失败，已停止处理。";
const LIMIT: usize = 96 * 1024 * 1024;
const PREFIX: &str = "LP1-";

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Key([u8; 32]);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Header {
    format: String,
    pub vault: String,
    salt: [u8; 16],
    wrapped: String,
    recovery: String,
    check: String,
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "无法创建安全随机数。")?;
    Ok(bytes)
}

fn password_key(password: &str, salt: &[u8]) -> Result<Key, String> {
    if password.trim().chars().count() < 12 || password.len() > 1024 || password.starts_with(PREFIX)
    {
        return Err("同步或备份口令至少 12 个字符，最多 1024 字节，不能以 LP1- 开头。".into());
    }
    let mut key = Key([0; 32]);
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(600_000).unwrap(),
        salt,
        password.as_bytes(),
        &mut key.0,
    );
    Ok(key)
}

impl Key {
    fn record_key(&self, salt: &[u8], context: &str) -> Result<aead::LessSafeKey, String> {
        let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(&self.0);
        let info = [FORMAT.as_bytes(), context.as_bytes()];
        let okm = prk.expand(&info, &aead::AES_256_GCM).map_err(|_| DAMAGED)?;
        Ok(aead::LessSafeKey::new(aead::UnboundKey::from(okm)))
    }
    pub fn seal(&self, context: &str, value: &impl Serialize) -> Result<Vec<u8>, String> {
        let mut data = serde_json::to_vec(value).map_err(|_| "无法编码同步数据。")?;
        if data.len() > LIMIT {
            return Err("内容超过加密包大小限制。".into());
        }
        let salt = random::<32>()?;
        let nonce = random::<12>()?;
        self.record_key(&salt, context)?
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(context.as_bytes()),
                &mut data,
            )
            .map_err(|_| "无法加密同步内容。")?;
        let mut result = Vec::with_capacity(44 + data.len());
        result.extend_from_slice(&salt);
        result.extend_from_slice(&nonce);
        result.extend_from_slice(&data);
        Ok(result)
    }

    pub fn open<T: DeserializeOwned>(&self, context: &str, mut data: Vec<u8>) -> Result<T, String> {
        if !(60..=LIMIT + 60).contains(&data.len()) {
            return Err(DAMAGED.into());
        }
        let (layout, payload) = data.split_at_mut(44);
        let nonce = aead::Nonce::try_assume_unique_for_key(&layout[32..]).map_err(|_| DAMAGED)?;
        let plain = self
            .record_key(&layout[..32], context)?
            .open_in_place(nonce, aead::Aad::from(context.as_bytes()), payload)
            .map_err(|_| DAMAGED)?;
        serde_json::from_slice(plain).map_err(|_| "[pause]无法读取此版本的同步内容。".into())
    }
}

impl Header {
    pub fn create(password: &str, kind: &str) -> Result<(Self, Key, String), String> {
        let vault = uuid::Uuid::new_v4().simple().to_string();
        let salt = random()?;
        let key = Key(random()?);
        let recovery = Key(random()?);
        let mut header = Self {
            format: FORMAT.into(),
            salt,
            wrapped: B64.encode(
                password_key(password, &salt)?.seal(&format!("{kind}/{vault}/password"), &key)?,
            ),
            recovery: B64.encode(recovery.seal(&format!("{kind}/{vault}/recovery"), &key)?),
            check: String::new(),
            vault,
        };
        header.check = B64.encode(key.seal(&format!("{kind}/header"), &header.fingerprint())?);
        Ok((header, key, format!("{PREFIX}{}", B64.encode(recovery.0))))
    }
    fn fingerprint(&self) -> String {
        super::digest(&(
            &self.format,
            &self.vault,
            &self.salt,
            &self.wrapped,
            &self.recovery,
        ))
    }
    pub fn verify(&self, key: &Key, kind: &str) -> Result<(), String> {
        let hash: String = key.open(
            &format!("{kind}/header"),
            B64.decode(&self.check).map_err(|_| DAMAGED)?,
        )?;
        if self.format != FORMAT || hash != self.fingerprint() {
            return Err(DAMAGED.into());
        }
        Ok(())
    }
    pub fn unlock(&self, password: &str, kind: &str) -> Result<Key, String> {
        if self.format != FORMAT || !super::valid_id(&self.vault) {
            return Err("[pause]不支持的空间或备份格式。".into());
        }
        let bad = "口令或恢复密钥不匹配，或密钥封装已损坏。";
        let (wrapper, slot, encrypted) = if let Some(encoded) = password.strip_prefix(PREFIX) {
            (
                Key(B64
                    .decode(encoded)
                    .map_err(|_| bad)?
                    .try_into()
                    .map_err(|_| bad)?),
                "recovery",
                &self.recovery,
            )
        } else {
            (
                password_key(password, &self.salt)?,
                "password",
                &self.wrapped,
            )
        };
        let key: Key = wrapper
            .open(
                &format!("{kind}/{}/{slot}", self.vault),
                B64.decode(encrypted).map_err(|_| bad)?,
            )
            .map_err(|_| bad)?;
        self.verify(&key, kind)?;
        Ok(key)
    }
}
