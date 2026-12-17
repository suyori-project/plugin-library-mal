//! ConnectRPC `PluginLifecycle` and `LibraryPluginService` implementation for MyAnimeList v2.

use std::sync::Arc;

use suyori_contracts::CONTRACT_VERSION;
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::buffa_types::google::protobuf::Struct;
use suyori_contracts::connectrpc::{
    ConnectError, Encodable, RequestContext, Response, ServiceRequest, ServiceResult,
};
use suyori_contracts::suyori::common::v1::{MediaDomain, PageRequest, PageResponse, WatchStatus};
use suyori_contracts::suyori::plugin::v1::{
    DeleteRemoteEntriesRequest, DeleteRemoteEntriesResponse, ExchangeTrackerOAuthRequest,
    ExchangeTrackerOAuthResponse, GetActivityWatermarkRequest, GetActivityWatermarkResponse,
    GetLibraryCapabilitiesRequest, GetLibraryCapabilitiesResponse, LibraryCapabilities,
    LibraryPluginService, ListRemoteDeltaRequest, ListRemoteDeltaResponse,
    ListRemoteEntriesRequest, ListRemoteEntriesResponse, PluginCategory, PluginManifest,
    RateLimitBucket, RefreshTrackerOAuthRequest, RefreshTrackerOAuthResponse,
    StartTrackerOAuthRequest, StartTrackerOAuthResponse, TrackerAuthContext,
    UpsertRemoteEntriesRequest, UpsertRemoteEntriesResponse,
};
use suyori_plugin_sdk::{ConfigValidation, HealthReport, ManifestBuilder, PluginLifecycle};
use tokio::sync::RwLock;

use crate::config::MalConfig;
use crate::mal::{self, DEFAULT_PAGE_SIZE, MalError, RateLimitSnapshot};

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
    rate_limit: RwLock<Option<RateLimitSnapshot>>,
    pkce_verifier: RwLock<Option<String>>,
}

impl MalLibraryPlugin {
    /// Construct a new [`MalLibraryPlugin`] from declarative configuration.
    pub fn new(config: MalConfig) -> Self {
        let manifest = build_manifest(&config);
        let http = reqwest::Client::builder()
            .timeout(config.request_timeout)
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
                pkce_verifier: RwLock::new(None),
            }),
        }
    }

    fn http_client(&self) -> Result<&reqwest::Client, ConnectError> {
        self.inner
            .http
            .as_ref()
            .map_err(|msg| ConnectError::internal(msg.clone()))
    }
}

impl PluginLifecycle for MalLibraryPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.inner.manifest
    }

    async fn health_check(&self) -> HealthReport {
        let Ok(client) = self.http_client() else {
            return HealthReport::unhealthy("HTTP client initialization failed");
        };

        match mal::probe_health(client, &self.inner.config, &self.inner.rate_limit).await {
            Ok(()) => HealthReport::healthy("MyAnimeList API v2 reachable")
                .with_detail("api_base", self.inner.config.api_base.clone())
                .with_detail(
                    "oauth_configured",
                    (self.inner.config.client_id.is_some()
                        && self.inner.config.client_secret.is_some())
                    .to_string(),
                ),
            Err(MalError::RateLimited(msg)) => HealthReport::degraded(msg),
            Err(err) => HealthReport::unhealthy(format!("MyAnimeList API v2 unreachable: {err}")),
        }
    }

    async fn validate_config(&self, _config: Option<&Struct>) -> ConfigValidation {
        let mut validation = ConfigValidation::ok();
        if let Err(err) = self.inner.config.validate_urls() {
            validation = validation.with_error(err.to_string());
        }
        if self.inner.config.client_id.is_none() || self.inner.config.client_secret.is_none() {
            validation = validation.with_warning(
                "MAL_CLIENT_ID and/or MAL_CLIENT_SECRET_FILE not set; OAuth linking RPCs will return failed_precondition",
            );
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

impl LibraryPluginService for MalLibraryPlugin {
    async fn get_library_capabilities<'a>(
        &'a self,
        _ctx: RequestContext,
        _request: ServiceRequest<'_, GetLibraryCapabilitiesRequest>,
    ) -> ServiceResult<impl Encodable<GetLibraryCapabilitiesResponse> + Send + use<'a>> {
        let capabilities = LibraryCapabilities {
            supported_domains: vec![EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME)],
            supported_statuses: vec![
                EnumValue::from(WatchStatus::WATCH_STATUS_WATCHING),
                EnumValue::from(WatchStatus::WATCH_STATUS_REWATCHING),
                EnumValue::from(WatchStatus::WATCH_STATUS_PAUSED),
                EnumValue::from(WatchStatus::WATCH_STATUS_COMPLETED),
                EnumValue::from(WatchStatus::WATCH_STATUS_PLAN_TO_WATCH),
                EnumValue::from(WatchStatus::WATCH_STATUS_DROPPED),
            ],
            supports_pull: true,
            supports_push: true,
            supports_delete: true,
            supports_delta_cursor: false,
            supports_activity_watermark: false,
            supports_episode_granularity: false,
            supports_rewatch_count: true,
            supports_notes: true,
            supports_custom_lists: false,
            supports_private_flag: false,
            supports_oauth_linking: true,
            score_max: 10,
            score_step: 1.0,
            ..Default::default()
        };

        Ok(Response::new(GetLibraryCapabilitiesResponse {
            capabilities: MessageField::some(capabilities),
            ..Default::default()
        }))
    }

    async fn get_activity_watermark<'a>(
        &'a self,
        _ctx: RequestContext,
        _request: ServiceRequest<'_, GetActivityWatermarkRequest>,
    ) -> ServiceResult<impl Encodable<GetActivityWatermarkResponse> + Send + use<'a>> {
        Err::<Response<GetActivityWatermarkResponse>, _>(ConnectError::unimplemented(
            "MyAnimeList API v2 does not provide a dedicated activity watermark endpoint",
        ))
    }

    async fn list_remote_entries<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, ListRemoteEntriesRequest>,
    ) -> ServiceResult<impl Encodable<ListRemoteEntriesResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        ensure_anime_domain(req.domain)?;

        let auth = req
            .auth
            .into_option()
            .ok_or_else(|| ConnectError::unauthenticated("TrackerAuthContext is required"))?;

        let (offset, limit) = parse_page_request(req.page.as_option())?;
        let client = self.http_client()?;
        let (entries, next_page_token, watermark) = mal::fetch_anime_list(
            client,
            &self.inner.config,
            &auth.access_token,
            offset,
            limit,
            &self.inner.rate_limit,
        )
        .await
        .map_err(map_mal_error)?;

        let total_size = if next_page_token.is_empty() {
            Some(u64::try_from(offset.saturating_add(entries.len())).unwrap_or(u64::MAX))
        } else {
            None
        };

        Ok(Response::new(ListRemoteEntriesResponse {
            entries,
            page: MessageField::some(PageResponse {
                next_page_token,
                total_size,
                ..Default::default()
            }),
            watermark,
            ..Default::default()
        }))
    }

    async fn list_remote_delta<'a>(
        &'a self,
        _ctx: RequestContext,
        _request: ServiceRequest<'_, ListRemoteDeltaRequest>,
    ) -> ServiceResult<impl Encodable<ListRemoteDeltaResponse> + Send + use<'a>> {
        Err::<Response<ListRemoteDeltaResponse>, _>(ConnectError::unimplemented(
            "MyAnimeList API v2 does not support delta cursors; use ListRemoteEntries",
        ))
    }

    async fn upsert_remote_entries<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, UpsertRemoteEntriesRequest>,
    ) -> ServiceResult<impl Encodable<UpsertRemoteEntriesResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let auth = req
            .auth
            .into_option()
            .ok_or_else(|| ConnectError::unauthenticated("TrackerAuthContext is required"))?;
        if auth.access_token.trim().is_empty() {
            return Err(ConnectError::unauthenticated(
                "access_token is required to push entries to MyAnimeList",
            ));
        }

        let client = self.http_client()?;
        let mut saved = Vec::new();
        let mut failed_external_ids = Vec::new();

        for entry in &req.entries {
            match mal::update_anime_list_status(
                client,
                &self.inner.config,
                &auth.access_token,
                entry,
                &self.inner.rate_limit,
            )
            .await
            {
                Ok(saved_entry) => saved.push(saved_entry),
                Err(MalError::Unauthenticated(msg)) => {
                    return Err(ConnectError::unauthenticated(msg));
                }
                Err(MalError::RateLimited(msg)) => {
                    return Err(ConnectError::resource_exhausted(msg));
                }
                Err(err) => {
                    tracing::warn!(error = %err, "failed to update MyAnimeList anime list entry");
                    let ext_val = entry
                        .external_id
                        .as_option()
                        .map(|e| e.value.clone())
                        .unwrap_or_default();
                    failed_external_ids.push(ext_val);
                }
            }
        }

        Ok(Response::new(UpsertRemoteEntriesResponse {
            saved,
            failed_external_ids,
            ..Default::default()
        }))
    }

    async fn delete_remote_entries<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, DeleteRemoteEntriesRequest>,
    ) -> ServiceResult<impl Encodable<DeleteRemoteEntriesResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let auth = req
            .auth
            .into_option()
            .ok_or_else(|| ConnectError::unauthenticated("TrackerAuthContext is required"))?;
        if auth.access_token.trim().is_empty() {
            return Err(ConnectError::unauthenticated(
                "access_token is required to delete entries from MyAnimeList",
            ));
        }

        let client = self.http_client()?;
        let mut deleted_external_ids = Vec::new();

        for external_id in &req.external_ids {
            let deleted = mal::delete_anime_list_status(
                client,
                &self.inner.config,
                &auth.access_token,
                external_id,
                &self.inner.rate_limit,
            )
            .await
            .map_err(map_mal_error)?;

            if deleted {
                deleted_external_ids.push(external_id.value.clone());
            }
        }

        Ok(Response::new(DeleteRemoteEntriesResponse {
            deleted_external_ids,
            ..Default::default()
        }))
    }

    async fn start_tracker_o_auth<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, StartTrackerOAuthRequest>,
    ) -> ServiceResult<impl Encodable<StartTrackerOAuthResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let verifier = mal::generate_pkce_verifier();
        let authorization_url = mal::build_oauth_authorize_url(
            &self.inner.config,
            &req.redirect_uri,
            &req.state,
            &verifier,
        )
        .map_err(map_mal_error)?;

        *self.inner.pkce_verifier.write().await = Some(verifier);

        Ok(Response::new(StartTrackerOAuthResponse {
            authorization_url,
            ..Default::default()
        }))
    }

    async fn exchange_tracker_o_auth<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, ExchangeTrackerOAuthRequest>,
    ) -> ServiceResult<impl Encodable<ExchangeTrackerOAuthResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let client = self.http_client()?;
        let verifier = self.inner.pkce_verifier.read().await.clone();

        let token = mal::exchange_oauth_code(
            client,
            &self.inner.config,
            &req.code,
            &req.redirect_uri,
            verifier.as_deref(),
        )
        .await
        .map_err(map_mal_error)?;

        let account_handle = mal::fetch_user_handle(
            client,
            &self.inner.config,
            &token.access_token,
            &self.inner.rate_limit,
        )
        .await
        .unwrap_or_default();

        let expires_at = mal::expires_at_from_delta(token.expires_in)
            .map(MessageField::some)
            .unwrap_or_else(MessageField::none);

        Ok(Response::new(ExchangeTrackerOAuthResponse {
            auth: MessageField::some(TrackerAuthContext {
                account_handle,
                access_token: token.access_token,
                refresh_token: token.refresh_token.unwrap_or_default(),
                expires_at,
                ..Default::default()
            }),
            ..Default::default()
        }))
    }

    async fn refresh_tracker_o_auth<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, RefreshTrackerOAuthRequest>,
    ) -> ServiceResult<impl Encodable<RefreshTrackerOAuthResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let client = self.http_client()?;
        let token = mal::refresh_oauth_token(client, &self.inner.config, &req.refresh_token)
            .await
            .map_err(map_mal_error)?;

        let account_handle = mal::fetch_user_handle(
            client,
            &self.inner.config,
            &token.access_token,
            &self.inner.rate_limit,
        )
        .await
        .unwrap_or_default();

        let expires_at = mal::expires_at_from_delta(token.expires_in)
            .map(MessageField::some)
            .unwrap_or_else(MessageField::none);

        Ok(Response::new(RefreshTrackerOAuthResponse {
            auth: MessageField::some(TrackerAuthContext {
                account_handle,
                access_token: token.access_token,
                refresh_token: token.refresh_token.unwrap_or_default(),
                expires_at,
                ..Default::default()
            }),
            ..Default::default()
        }))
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
        EnumValue::Known(
            MediaDomain::MEDIA_DOMAIN_ANIME | MediaDomain::MEDIA_DOMAIN_UNSPECIFIED,
        ) => Ok(()),
        _ => Err(ConnectError::invalid_argument(
            "library_mal only supports MEDIA_DOMAIN_ANIME",
        )),
    }
}

fn parse_page_request(page: Option<&PageRequest>) -> Result<(usize, u32), ConnectError> {
    let Some(req) = page else {
        return Ok((0, DEFAULT_PAGE_SIZE));
    };
    let offset = if req.page_token.trim().is_empty() {
        0
    } else {
        req.page_token.trim().parse::<usize>().map_err(|_| {
            ConnectError::invalid_argument(format!("invalid page_token `{}`", req.page_token))
        })?
    };
    let limit = if req.page_size == 0 {
        DEFAULT_PAGE_SIZE
    } else {
        req.page_size
    };
    Ok((offset, limit))
}

fn map_mal_error(err: MalError) -> ConnectError {
    match err {
        MalError::InvalidArgument(msg) => ConnectError::invalid_argument(msg),
        MalError::Unauthenticated(msg) => ConnectError::unauthenticated(msg),
        MalError::FailedPrecondition(msg) => ConnectError::failed_precondition(msg),
        MalError::RateLimited(msg) => ConnectError::resource_exhausted(msg),
        MalError::Upstream(msg) => ConnectError::unavailable(msg),
    }
}
