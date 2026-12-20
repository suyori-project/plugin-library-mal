use super::{RateLimitSnapshot, rate::record_rate_limit};
use crate::config::MalConfig;
use reqwest::{
    Method, RequestBuilder, Response,
    header::{HeaderMap, RETRY_AFTER},
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use suyori_contracts::connectrpc::ConnectError;
use tokio::sync::RwLock;

pub(super) type Result<T> = std::result::Result<T, ConnectError>;

pub(crate) use super::rate::DetailBudget;

pub(crate) struct Api<'a> {
    pub(crate) client: &'a reqwest::Client,
    pub(crate) config: &'a MalConfig,
    pub(crate) details: &'a DetailBudget,
    pub(crate) rate: &'a RwLock<Option<RateLimitSnapshot>>,
}

pub(crate) struct Account<'a> {
    pub(super) api: &'a Api<'a>,
    pub(super) bearer: &'a str,
}

pub(super) fn malformed() -> ConnectError {
    ConnectError::unavailable("MyAnimeList returned an incomplete or unexpected response")
}

impl Api<'_> {
    pub(crate) fn client_id(&self) -> Result<&str> {
        self.config
            .client_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| ConnectError::failed_precondition("MAL_CLIENT_ID is required"))
    }

    pub(crate) fn account<'a>(&'a self, bearer: &'a str) -> Result<Account<'a>> {
        if bearer.is_empty() || bearer.chars().any(char::is_whitespace) {
            return Err(ConnectError::unauthenticated(
                "MyAnimeList access token is required",
            ));
        }
        self.client_id()?;
        Ok(Account { api: self, bearer })
    }

    fn request(&self, method: Method, path: &str) -> Result<RequestBuilder> {
        Ok(self
            .client
            .request(
                method,
                format!("{}{path}", self.config.api_base.trim_end_matches('/')),
            )
            .header("X-MAL-CLIENT-ID", self.client_id()?)
            .header("accept", "application/json"))
    }

    pub(crate) async fn health(&self) -> Result<()> {
        let request = self
            .request(Method::GET, "/anime/ranking")?
            .query(&[("ranking_type", "all"), ("limit", "1")]);
        let ranking: Value = self.json(request).await?;
        if ranking["data"][0]["node"]["id"]
            .as_u64()
            .is_some_and(|n| n > 0)
        {
            Ok(())
        } else {
            Err(malformed())
        }
    }

    pub(super) async fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T> {
        self.send(request, false)
            .await?
            .json()
            .await
            .map_err(|_| malformed())
    }

    pub(super) async fn send(&self, request: RequestBuilder, grant: bool) -> Result<Response> {
        let res = request
            .send()
            .await
            .map_err(|_| ConnectError::unavailable("Could not reach MyAnimeList"))?;
        record_rate_limit(&res, self.rate).await;
        let status = res.status().as_u16();
        if matches!(status, 200 | 204) {
            return Ok(res);
        }
        let error = match status {
            400 if grant => ConnectError::unauthenticated("MyAnimeList rejected the OAuth grant"),
            400 | 422 => ConnectError::invalid_argument("MyAnimeList rejected the request"),
            401 => ConnectError::unauthenticated("MyAnimeList rejected the credentials"),
            403 => ConnectError::permission_denied("MyAnimeList denied access"),
            404 => ConnectError::not_found("MyAnimeList could not find the requested resource"),
            429 => ConnectError::resource_exhausted("MyAnimeList rate limit reached"),
            _ => ConnectError::unavailable(format!("MyAnimeList responded with HTTP {status}")),
        };
        if matches!(status, 429 | 503)
            && let Some(header) = res.headers().get(RETRY_AFTER)
            && let Ok(value) = header.to_str()
            && (value.parse::<u32>().is_ok() || httpdate::parse_http_date(value).is_ok())
        {
            let mut headers = HeaderMap::new();
            headers.insert(RETRY_AFTER, header.clone());
            return Err(error.with_headers(headers));
        }
        Err(error)
    }
}

impl Account<'_> {
    pub(super) fn request(&self, method: Method, path: &str) -> Result<RequestBuilder> {
        Ok(self.api.request(method, path)?.bearer_auth(self.bearer))
    }
}
