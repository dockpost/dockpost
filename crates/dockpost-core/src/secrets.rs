//! Credentials live only in the OS keychain, one entry per account.

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use dockpost_model::AccountId;
use keyring_core::Entry;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::Error;

const SERVICE: &str = "Dockpost";

/// A password or token. Its `Debug` output is redacted so it cannot reach a log by accident.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Credentials {
    Basic {
        username: String,
        password: Secret,
        /// Where they may go besides HTTP: a service such as `imap`, and its server's URL.
        /// Kept with them, so nothing else can send them to another server.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        servers: Vec<(String, Url)>,
        /// The mail address the account is for, where the server cannot tell.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        address: String,
    },
    #[serde(rename = "oauth")]
    OAuth {
        client_id: String,
        token_endpoint: String,
        revocation_endpoint: Option<String>,
        access_token: Secret,
        refresh_token: Option<Secret>,
        /// Seconds since the Unix epoch.
        expires_at: Option<u64>,
        /// What the access token is for, where the refresh token brings others too.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        /// The servers the user agreed to besides the account's own.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        connections: Vec<Reach>,
        /// The account's mail address, once its provider has told.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        address: String,
    },
}

/// A server that takes a token for `scope`. Kept with the credentials, so nothing else can send
/// that token to another server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reach {
    pub service: String,
    pub server: Url,
    pub scope: String,
}

impl Credentials {
    pub(crate) fn authorization(&self) -> String {
        use base64::Engine as _;
        match self {
            Self::Basic {
                username, password, ..
            } => {
                let pair = format!("{username}:{}", password.expose());
                let encoded = base64::engine::general_purpose::STANDARD.encode(pair);
                format!("Basic {encoded}")
            }
            Self::OAuth { access_token, .. } => format!("Bearer {}", access_token.expose()),
        }
    }

    /// The services they are for besides the account's own server, and their URLs.
    pub(crate) fn servers(&self) -> &[(String, Url)] {
        match self {
            Self::Basic { servers, .. } => servers,
            Self::OAuth { .. } => &[],
        }
    }

    /// True for OAuth credentials that expire within a minute and can be refreshed.
    pub(crate) fn expiring(&self, now: u64) -> bool {
        matches!(
            self,
            Self::OAuth { refresh_token: Some(_), expires_at: Some(at), .. } if *at <= now + 60
        )
    }
}

pub(crate) fn store(account: &AccountId, credentials: &Credentials) -> Result<(), Error> {
    let json = serde_json::to_string(credentials).expect("credentials always serialize");
    Entry::new(SERVICE, &account.0)?.set_password(&json)?;
    Ok(())
}

pub(crate) fn load(account: &AccountId) -> Result<Credentials, Error> {
    let json = match Entry::new(SERVICE, &account.0)?.get_password() {
        Err(keyring_core::Error::NoEntry) => return Err(Error::MissingCredentials),
        other => other?,
    };
    serde_json::from_str(&json).map_err(|_| Error::MissingCredentials)
}

pub(crate) fn delete(account: &AccountId) -> Result<(), Error> {
    match Entry::new(SERVICE, &account.0)?.delete_credential() {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// The keychain entry of the cache's key; account IDs always contain a colon, so no
/// account's entry has this name.
const CACHE_KEY: &str = "cache-key";

/// The key the local cache is encrypted with, created on first use.
pub fn cache_key() -> Result<[u8; 32], Error> {
    let entry = Entry::new(SERVICE, CACHE_KEY)?;
    let stored = match entry.get_password() {
        Err(keyring_core::Error::NoEntry) => None,
        other => Some(other?),
    };
    if let Some(key) = stored
        .and_then(|s| URL_SAFE_NO_PAD.decode(s).ok())
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
    {
        return Ok(key);
    }
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|e| Error::Keychain(format!("no randomness: {e}")))?;
    entry.set_password(&URL_SAFE_NO_PAD.encode(key))?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_secrets_in_debug_output() {
        let credentials = Credentials::Basic {
            username: "jane@example.com".to_owned(),
            password: Secret::new("hunter2"),
            servers: Vec::new(),
            address: String::new(),
        };

        let debug = format!("{credentials:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(debug.contains("jane@example.com"));
    }

    #[test]
    fn reads_a_browser_sign_in_from_before_connections() {
        let stored = r#"{"oauth":{"client_id":"c","token_endpoint":"https://id.example.com/t",
            "revocation_endpoint":null,"access_token":"at","refresh_token":"rt","expires_at":1}}"#;

        let read = serde_json::from_str(stored).unwrap();

        assert!(
            matches!(read, Credentials::OAuth { scope: None, connections, .. } if connections.is_empty())
        );
    }

    #[test]
    fn builds_a_basic_authorization_header() {
        let credentials = Credentials::Basic {
            username: "jane".to_owned(),
            password: Secret::new("pw"),
            servers: Vec::new(),
            address: String::new(),
        };

        assert_eq!(credentials.authorization(), "Basic amFuZTpwdw==");
    }
}
