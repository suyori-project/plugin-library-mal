//! Configuration loading for `suyori-plugin-library-mal`.

use std::env;
use std::time::Duration;

use suyori_plugin_sdk::{SecretString, read_secret_file};
use thiserror::Error;
use url::Url;

/// Default MyAnimeList REST API v2 base URL.
pub const DEFAULT_API_BASE: &str = "https://api.myanimelist.net/v2";
/// Default MyAnimeList OAuth 2.0 base URL.
pub const DEFAULT_OAUTH_BASE: &str = "https://myanimelist.net/v1/oauth2";
/// Default outbound HTTP timeout in milliseconds.
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;

/// Environment variable overriding the MyAnimeList API v2 base URL.
pub const ENV_MAL_API_BASE: &str = "MAL_API_BASE";
/// Environment variable overriding the MyAnimeList OAuth 2.0 base URL.
pub const ENV_MAL_OAUTH_BASE: &str = "MAL_OAUTH_BASE";
/// Environment variable configuring the MyAnimeList OAuth client ID.
pub const ENV_MAL_CLIENT_ID: &str = "MAL_CLIENT_ID";
/// Environment variable specifying the `file://` path to the MyAnimeList OAuth client secret.
pub const ENV_MAL_CLIENT_SECRET_FILE: &str = "MAL_CLIENT_SECRET_FILE";
/// Environment variable configuring outbound HTTP timeout in milliseconds.
pub const ENV_MAL_TIMEOUT_MS: &str = "MAL_TIMEOUT_MS";

/// Errors raised while loading or validating [`MalConfig`].
#[derive(Debug, Error)]
pub enum MalConfigError {
    /// Configured URL is invalid or uses an unsupported scheme.
    #[error("invalid URL for `{field}`: {reason}")]
    InvalidUrl {
        /// Configuration field name.
        field: &'static str,
        /// Safe diagnostic description.
        reason: String,
    },

    /// Failed to read a secret file via `suyori_plugin_sdk::read_secret_file`.
    #[error("secret load failure for `{field}`: {source}")]
    SecretRead {
        /// Configuration field name.
        field: &'static str,
        /// Underlying SDK error (redacted).
        #[source]
        source: suyori_plugin_sdk::SdkError,
    },

    /// Integer environment variable could not be parsed.
    #[error("invalid integer for `{field}`: {reason}")]
    InvalidInteger {
        /// Configuration field name.
        field: &'static str,
        /// Parse failure reason.
        reason: String,
    },
}

/// Runtime configuration for `suyori-plugin-library-mal`.
#[derive(Debug, Clone)]
pub struct MalConfig {
    /// MyAnimeList API v2 base URL (without trailing slash).
    pub api_base: String,
    /// MyAnimeList OAuth 2.0 base URL (without trailing slash; hosts `/authorize` and `/token`).
    pub oauth_base: String,
    /// Optional MyAnimeList OAuth client ID.
    pub client_id: Option<String>,
    /// Optional MyAnimeList OAuth client secret loaded from a secret file.
    pub client_secret: Option<SecretString>,
    /// Outbound HTTP timeout.
    pub request_timeout: Duration,
}

impl Default for MalConfig {
    fn default() -> Self {
        Self {
            api_base: DEFAULT_API_BASE.to_owned(),
            oauth_base: DEFAULT_OAUTH_BASE.to_owned(),
            client_id: None,
            client_secret: None,
            request_timeout: Duration::from_millis(DEFAULT_TIMEOUT_MS),
        }
    }
}

impl MalConfig {
    /// Construct a configuration pointing at a custom MyAnimeList API v2 base URL.
    pub fn with_api_base(mut self, url: impl Into<String>) -> Self {
        self.api_base = url.into().trim_end_matches('/').to_owned();
        self
    }

    /// Override the MyAnimeList OAuth 2.0 base URL (`{oauth_base}/authorize`, `{oauth_base}/token`).
    pub fn with_oauth_base(mut self, url: impl Into<String>) -> Self {
        self.oauth_base = url.into().trim_end_matches('/').to_owned();
        self
    }

    /// Set the MyAnimeList OAuth client ID.
    pub fn with_client_id(mut self, client_id: impl Into<String>) -> Self {
        self.client_id = Some(client_id.into());
        self
    }

    /// Load the MyAnimeList OAuth client secret from a `file://` URI.
    pub fn with_client_secret_file(mut self, uri_or_path: &str) -> Result<Self, MalConfigError> {
        if !uri_or_path.starts_with("file:///") {
            return Err(MalConfigError::InvalidUrl {
                field: ENV_MAL_CLIENT_SECRET_FILE,
                reason: "expected an absolute file URI".into(),
            });
        }
        let secret =
            read_secret_file(uri_or_path).map_err(|source| MalConfigError::SecretRead {
                field: ENV_MAL_CLIENT_SECRET_FILE,
                source,
            })?;
        self.client_secret = Some(secret);
        Ok(self)
    }

    /// Set the outbound HTTP request timeout.
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Resolve the OAuth 2.0 authorization URL (`{oauth_base}/authorize`).
    pub fn oauth_authorize_url(&self) -> String {
        format!("{}/authorize", self.oauth_base.trim_end_matches('/'))
    }

    /// Resolve the OAuth 2.0 token URL (`{oauth_base}/token`).
    pub fn oauth_token_url(&self) -> String {
        format!("{}/token", self.oauth_base.trim_end_matches('/'))
    }

    /// Load configuration from environment variables and `file://` secret paths.
    pub fn from_env() -> Result<Self, MalConfigError> {
        let mut cfg = Self::default();

        if let Some(url) = non_empty_env(ENV_MAL_API_BASE) {
            cfg.api_base = url.trim_end_matches('/').to_owned();
        }
        if let Some(url) = non_empty_env(ENV_MAL_OAUTH_BASE) {
            cfg.oauth_base = url.trim_end_matches('/').to_owned();
        }
        if let Some(client_id) = non_empty_env(ENV_MAL_CLIENT_ID) {
            cfg.client_id = Some(client_id);
        }
        if let Some(secret_path) = non_empty_env(ENV_MAL_CLIENT_SECRET_FILE) {
            cfg = cfg.with_client_secret_file(&secret_path)?;
        }
        if let Some(raw_timeout) = non_empty_env(ENV_MAL_TIMEOUT_MS) {
            let ms: u64 = raw_timeout
                .parse()
                .map_err(|err| MalConfigError::InvalidInteger {
                    field: ENV_MAL_TIMEOUT_MS,
                    reason: format!("{err}"),
                })?;
            if ms == 0 {
                return Err(MalConfigError::InvalidInteger {
                    field: ENV_MAL_TIMEOUT_MS,
                    reason: "must be greater than zero".into(),
                });
            }
            cfg.request_timeout = Duration::from_millis(ms);
        }

        cfg.validate_urls()?;
        Ok(cfg)
    }

    /// Validate all configured endpoint URLs.
    pub fn validate_urls(&self) -> Result<(), MalConfigError> {
        validate_http_url(ENV_MAL_API_BASE, &self.api_base)?;
        validate_http_url(ENV_MAL_OAUTH_BASE, &self.oauth_base)?;
        Ok(())
    }

    /// Extract unique egress host hints for the plugin manifest.
    pub fn egress_hosts(&self) -> Vec<String> {
        let mut hosts = Vec::new();
        for raw in [self.api_base.as_str(), self.oauth_base.as_str()] {
            if let Ok(parsed) = Url::parse(raw)
                && let Some(host) = parsed.host_str()
                && !hosts.iter().any(|existing| existing == host)
            {
                hosts.push(host.to_owned());
            }
        }
        hosts
    }
}

fn validate_http_url(field: &'static str, raw: &str) -> Result<Url, MalConfigError> {
    let parsed = Url::parse(raw).map_err(|err| MalConfigError::InvalidUrl {
        field,
        reason: err.to_string(),
    })?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(MalConfigError::InvalidUrl {
                field,
                reason: format!("unsupported scheme `{other}`"),
            });
        }
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
        || parsed.query().is_some()
    {
        return Err(MalConfigError::InvalidUrl {
            field,
            reason: "endpoint must not include user credentials, query or fragment".into(),
        });
    }
    if parsed.host_str().is_none() {
        return Err(MalConfigError::InvalidUrl {
            field,
            reason: "URL must include a host".into(),
        });
    }
    Ok(parsed)
}

fn non_empty_env(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}
