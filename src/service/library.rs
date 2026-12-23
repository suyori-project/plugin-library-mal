use super::*;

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
            supports_oauth_linking: self.api().is_ok_and(|api| api.client_id().is_ok()),
            score_max: 10,
            score_step: 1.0,
            native_id_provider: "mal".to_owned(),
            supported_id_providers: vec![
                "mal".to_owned(),
                "mal_id".to_owned(),
                "myanimelist".to_owned(),
            ],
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
        let auth = req
            .auth
            .into_option()
            .ok_or_else(|| ConnectError::unauthenticated("TrackerAuthContext is required"))?;
        let api = self.api()?;
        let account = api.account(&auth.access_token)?;
        ensure_anime_domain(req.domain)?;
        let snapshot = account
            .page(&req.page.page_token, req.page.page_size)
            .await?;
        Ok(Response::new(ListRemoteEntriesResponse {
            entries: snapshot.entries,
            page: MessageField::some(PageResponse {
                next_page_token: snapshot.next_page,
                total_size: snapshot.total,
                ..Default::default()
            }),
            ..Default::default()
        }))
    }
    async fn list_remote_delta<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, ListRemoteDeltaRequest>,
    ) -> ServiceResult<impl Encodable<ListRemoteDeltaResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let auth = req
            .auth
            .into_option()
            .ok_or_else(|| ConnectError::unauthenticated("TrackerAuthContext is required"))?;
        let api = self.api()?;
        let account = api.account(&auth.access_token)?;
        ensure_anime_domain(req.domain)?;
        let snapshot = account.page(&req.page_token, 0).await?;
        Ok(Response::new(ListRemoteDeltaResponse {
            upserted: snapshot.entries,
            is_full_snapshot: true,
            next_cursor: snapshot.cursor,
            next_page_token: snapshot.next_page,
            ..Default::default()
        }))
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
        let api = self.api()?;
        let account = api.account(&auth.access_token)?;
        let (saved, failed_external_ids) = account.upsert(&req.entries).await?;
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
        let api = self.api()?;
        let account = api.account(&auth.access_token)?;
        let deleted_external_ids = account.delete(&req.external_ids).await?;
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
        Ok(Response::new(
            self.api()?.start(&req.redirect_uri, &req.state)?,
        ))
    }
    async fn exchange_tracker_o_auth<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, ExchangeTrackerOAuthRequest>,
    ) -> ServiceResult<impl Encodable<ExchangeTrackerOAuthResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let auth = self
            .api()?
            .exchange(&req.code, &req.redirect_uri, &req.flow_context)
            .await?;
        Ok(Response::new(ExchangeTrackerOAuthResponse {
            auth: MessageField::some(auth),
            ..Default::default()
        }))
    }
    async fn refresh_tracker_o_auth<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, RefreshTrackerOAuthRequest>,
    ) -> ServiceResult<impl Encodable<RefreshTrackerOAuthResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let auth = self.api()?.refresh(&req.refresh_token).await?;
        Ok(Response::new(RefreshTrackerOAuthResponse {
            auth: MessageField::some(auth),
            ..Default::default()
        }))
    }
}
