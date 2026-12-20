//! ConnectRPC `PluginLifecycle` and `LibraryPluginService` implementation for MyAnimeList v2.

use std::sync::Arc;

use suyori_contracts::CONTRACT_VERSION;
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::buffa_types::google::protobuf::Struct;
use suyori_contracts::connectrpc::{
    ConnectError, Encodable, RequestContext, Response, ServiceRequest, ServiceResult,
};
use suyori_contracts::suyori::common::v1::{MediaDomain, PageResponse, WatchStatus};
use suyori_contracts::suyori::plugin::v1::{
    DeleteRemoteEntriesRequest, DeleteRemoteEntriesResponse, ExchangeTrackerOAuthRequest,
    ExchangeTrackerOAuthResponse, GetActivityWatermarkRequest, GetActivityWatermarkResponse,
    GetLibraryCapabilitiesRequest, GetLibraryCapabilitiesResponse, LibraryCapabilities,
    LibraryPluginService, ListRemoteDeltaRequest, ListRemoteDeltaResponse,
    ListRemoteEntriesRequest, ListRemoteEntriesResponse, PluginCategory, PluginManifest,
    RateLimitBucket, RefreshTrackerOAuthRequest, RefreshTrackerOAuthResponse,
    StartTrackerOAuthRequest, StartTrackerOAuthResponse, UpsertRemoteEntriesRequest,
    UpsertRemoteEntriesResponse,
};
use suyori_plugin_sdk::{ConfigValidation, HealthReport, ManifestBuilder, PluginLifecycle};
use tokio::sync::RwLock;

use crate::config::MalConfig;
use crate::mal::{RateLimitSnapshot, api::Api};
mod library;

/// Plugin manifest identifier registered with Suyori Core.
pub const PLUGIN_ID: &str = "library_mal";
/// Human-readable display name.
pub const PLUGIN_NAME: &str = "MyAnimeList Library Sync";
/// SPDX license identifier matching the repository `LICENSE`.
pub const PLUGIN_LICENSE_SPDX: &str = "AGPL-3.0-or-later";

/// Suyori Library plugin synchronizing Anime watch lists with MyAnimeList API v2.
#[derive(Clone)]
pub struct MalLibraryPlugin {
    inner: Arc<MalLibraryInner>,
}

struct MalLibraryInner {
    manifest: PluginManifest,
    config: MalConfig,
    http: Result<reqwest::Client, String>,
    details: crate::mal::api::DetailBudget,
    rate_limit: RwLock<Option<RateLimitSnapshot>>,
}

impl MalLibraryPlugin {
    /// Construct a new [`MalLibraryPlugin`] from declarative configuration.
    pub fn new(config: MalConfig) -> Self {
        let manifest = build_manifest(&config);
        let http = reqwest::Client::builder()
            .timeout(config.request_timeout)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(format!(
                "suyori-plugin-library-mal/{}",
                env!("CARGO_PKG_VERSION")
            ))
            .build()
            .map_err(|err| format!("failed to construct HTTP client: {err}"));

        Self {
            inner: Arc::new(MalLibraryInner {
                manifest,
                config,
                http,
                rate_limit: RwLock::new(None),
                details: Default::default(),
            }),
        }
    }

    fn api(&self) -> Result<Api<'_>, ConnectError> {
        self.inner
            .config
            .validate_urls()
            .map_err(|_| ConnectError::failed_precondition("Invalid MAL endpoints"))?;
        Ok(Api {
            client: self
                .inner
                .http
                .as_ref()
                .map_err(|_| ConnectError::internal("HTTP client failed to initialize"))?,
            config: &self.inner.config,
            details: &self.inner.details,
            rate: &self.inner.rate_limit,
        })
    }
}

impl PluginLifecycle for MalLibraryPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.inner.manifest
    }
    async fn health_check(&self) -> HealthReport {
        let Ok(api) = self.api() else {
            return HealthReport::unhealthy("Invalid MyAnimeList configuration");
        };
        match api.health().await {
            Ok(()) => HealthReport::healthy("MyAnimeList API v2 reachable"),
            Err(err) if err.code == suyori_contracts::connectrpc::ErrorCode::ResourceExhausted => {
                HealthReport::degraded("MyAnimeList rate limit reached")
            }
            Err(_) => {
                HealthReport::unhealthy("MyAnimeList API v2 unavailable or credentials missing")
            }
        }
    }
    async fn validate_config(&self, _config: Option<&Struct>) -> ConfigValidation {
        let mut validation = ConfigValidation::ok();
        if let Err(err) = self.inner.config.validate_urls() {
            validation = validation.with_error(err.to_string());
        }
        if self
            .inner
            .config
            .client_id
            .as_deref()
            .is_none_or(|id| id.trim().is_empty())
        {
            validation = validation.with_error("MAL_CLIENT_ID is required");
        }
        validation
    }
    async fn rate_limits(&self) -> Vec<RateLimitBucket> {
        let guard = self.inner.rate_limit.read().await;
        match guard.as_ref() {
            Some(snapshot) => vec![snapshot.to_proto()],
            None => Vec::new(),
        }
    }
}

fn build_manifest(config: &MalConfig) -> PluginManifest {
    let mut builder = ManifestBuilder::new(
        PLUGIN_ID,
        PLUGIN_NAME,
        env!("CARGO_PKG_VERSION"),
        PLUGIN_LICENSE_SPDX,
    )
    .category(PluginCategory::PLUGIN_CATEGORY_LIBRARY)
    .domain(MediaDomain::MEDIA_DOMAIN_ANIME)
    .supports_batching(true);

    for host in config.egress_hosts() {
        builder = builder.egress_host(host);
    }

    builder.build().unwrap_or_else(|_| PluginManifest {
        id: PLUGIN_ID.to_owned(),
        name: PLUGIN_NAME.to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        contract_version: CONTRACT_VERSION.to_owned(),
        license_spdx: PLUGIN_LICENSE_SPDX.to_owned(),
        categories: vec![EnumValue::from(PluginCategory::PLUGIN_CATEGORY_LIBRARY)],
        supported_domains: vec![EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME)],
        supports_batching: true,
        ..Default::default()
    })
}

fn ensure_anime_domain(domain: EnumValue<MediaDomain>) -> Result<(), ConnectError> {
    match domain {
        EnumValue::Known(MediaDomain::MEDIA_DOMAIN_ANIME) => Ok(()),
        _ => Err(ConnectError::invalid_argument(
            "library_mal only supports MEDIA_DOMAIN_ANIME",
        )),
    }
}
