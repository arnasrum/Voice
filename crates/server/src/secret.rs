use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest as _, Sha256};

pub(crate) type Digest = [u8; 32];

pub(crate) struct Secret {
    pub(crate) value: String,
    pub(crate) digest: Digest,
}

impl Secret {
    pub(crate) fn generate() -> Result<Self, getrandom::Error> {
        let mut random = [0; 32];
        getrandom::fill(&mut random)?;
        let value = URL_SAFE_NO_PAD.encode(random);
        let digest = digest(&value);
        Ok(Self { value, digest })
    }
}

pub(crate) fn provided_digest(value: &str) -> Option<Digest> {
    // A 256-bit secret has 43 characters in unpadded base64url.
    (value.len() == 43
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')))
    .then(|| digest(value))
}

fn digest(value: &str) -> Digest {
    Sha256::digest(value.as_bytes()).into()
}
