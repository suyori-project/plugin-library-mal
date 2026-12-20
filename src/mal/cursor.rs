//! An account-bound continuation and a reproducible digest of the MAL list index.
use super::api::{Result, malformed};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    digest::{Context, SHA256},
    hmac,
};
use suyori_contracts::connectrpc::ConnectError;

#[derive(Default, PartialEq, Eq)]
pub(super) struct Position {
    pub(super) offset: u32,
    chain: [u8; 32],
}

fn invalid() -> ConnectError {
    ConnectError::invalid_argument("Invalid MyAnimeList page token")
}

fn key(bearer: &str) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, bearer.as_bytes())
}

impl Position {
    pub(super) fn parse(token: &str, bearer: &str) -> Result<Self> {
        if token.is_empty() {
            return Ok(Self::default());
        }
        if token.len() > 100 {
            return Err(invalid());
        }
        let bytes = URL_SAFE_NO_PAD.decode(token).map_err(|_| invalid())?;
        if bytes.len() != 68 {
            return Err(invalid());
        }
        let (data, signature) = bytes.split_at(36);
        hmac::verify(&key(bearer), data, signature).map_err(|_| invalid())?;
        let offset = u32::from_be_bytes(data[..4].try_into().map_err(|_| invalid())?);
        let chain = data[4..].try_into().map_err(|_| invalid())?;
        Ok(Self { offset, chain })
    }

    pub(super) fn token(&self, bearer: &str) -> String {
        let mut data = Vec::from(self.offset.to_be_bytes());
        data.extend_from_slice(&self.chain);
        let signature = hmac::sign(&key(bearer), &data);
        data.extend_from_slice(signature.as_ref());
        URL_SAFE_NO_PAD.encode(data)
    }

    pub(super) fn push(&mut self, id: u64, updated: &str) -> Result<()> {
        if id == 0 || updated.is_empty() {
            return Err(malformed());
        }
        self.offset = self.offset.checked_add(1).ok_or_else(malformed)?;
        let mut hash = Context::new(&SHA256);
        hash.update(&self.chain);
        hash.update(&id.to_be_bytes());
        hash.update(updated.as_bytes());
        self.chain.copy_from_slice(hash.finish().as_ref());
        Ok(())
    }

    pub(super) fn cursor(&self) -> String {
        format!("mal-v2.{}", URL_SAFE_NO_PAD.encode(self.chain))
    }
}
