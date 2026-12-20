use super::api::{Api, Result, malformed};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Method;
use ring::{
    digest::{SHA256, digest},
    rand::{SecureRandom, SystemRandom},
};
use serde::Deserialize;
use suyori_contracts::{
    buffa::MessageField,
    buffa_types::google::protobuf::Timestamp,
    connectrpc::ConnectError,
    suyori::plugin::v1::{StartTrackerOAuthResponse, TrackerAuthContext},
};
use time::OffsetDateTime;
use url::Url;

#[derive(Deserialize)]
struct Grant {
    access_token: String,
    refresh_token: String,
    token_type: String,
    expires_in: i64,
}

#[derive(Deserialize)]
struct User {
    name: String,
}

fn callback(redirect: &str) -> Result<()> {
    if Url::parse(redirect).is_ok_and(|url| {
        url.scheme() == "https"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
    }) && !redirect.chars().any(char::is_whitespace)
        && !redirect.contains('\\')
    {
        return Ok(());
    }
    Err(ConnectError::invalid_argument(
        "A registered HTTPS callback is required",
    ))
}

fn invalid_flow() -> ConnectError {
    ConnectError::invalid_argument(
        "MyAnimeList requires an authorization code and matching flow context",
    )
}

impl Api<'_> {
    pub(crate) fn start(&self, redirect: &str, state: &str) -> Result<StartTrackerOAuthResponse> {
        callback(redirect)?;
        if state.trim().is_empty() {
            return Err(ConnectError::invalid_argument("OAuth state is required"));
        }
        let mut bytes = [0u8; 32];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| ConnectError::internal("Cannot generate PKCE verifier"))?;
        let verifier = URL_SAFE_NO_PAD.encode(bytes);
        let mut url = Url::parse(&self.config.oauth_authorize_url()).map_err(|_| {
            ConnectError::failed_precondition("Invalid MyAnimeList authorization URL")
        })?;
        // MAL currently accepts only plain PKCE. The challenge is sensitive.
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", self.client_id()?)
            .append_pair("redirect_uri", redirect)
            .append_pair("state", state)
            .append_pair("code_challenge_method", "plain")
            .append_pair("code_challenge", &verifier);
        // The Core-owned one-time context carries a callback binding and
        // the verifier seed. No global state survives or races another login.
        let mut context = digest(&SHA256, redirect.as_bytes()).as_ref().to_vec();
        context.extend_from_slice(&bytes);
        Ok(StartTrackerOAuthResponse {
            authorization_url: url.into(),
            flow_context: context,
            ..Default::default()
        })
    }

    pub(crate) async fn exchange(
        &self,
        code: &str,
        redirect: &str,
        context: &[u8],
    ) -> Result<TrackerAuthContext> {
        callback(redirect)?;
        if code.trim().is_empty()
            || context.len() != 64
            || &context[..32] != digest(&SHA256, redirect.as_bytes()).as_ref()
        {
            return Err(invalid_flow());
        }
        let verifier = URL_SAFE_NO_PAD.encode(&context[32..]);
        let mut auth = self
            .grant(vec![
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", redirect),
                ("code_verifier", &verifier),
            ])
            .await?;
        let profile = self
            .account(&auth.access_token)?
            .request(Method::GET, "/users/@me")?;
        let user: User = self.json(profile).await?;
        if user.name.trim().is_empty() {
            return Err(malformed());
        }
        auth.account_handle = user.name;
        Ok(auth)
    }

    pub(crate) async fn refresh(&self, refresh: &str) -> Result<TrackerAuthContext> {
        if refresh.trim().is_empty() {
            return Err(ConnectError::invalid_argument("Refresh token is required"));
        }
        // The provider's refresh grant rotates the pair without redirect_uri.
        // Return it before making any other potentially fallible requests.
        self.grant(vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
        ])
        .await
    }

    async fn grant<'a>(&'a self, mut form: Vec<(&'a str, &'a str)>) -> Result<TrackerAuthContext> {
        form.push(("client_id", self.client_id()?));
        if let Some(secret) = &self.config.client_secret {
            form.push(("client_secret", secret.expose()));
        }
        let request = self.client.post(self.config.oauth_token_url()).form(&form);
        let token: Grant = self
            .send(request, true)
            .await?
            .json()
            .await
            .map_err(|_| malformed())?;
        if !token.token_type.eq_ignore_ascii_case("bearer")
            || token.access_token.trim().is_empty()
            || token.refresh_token.trim().is_empty()
            || token.expires_in <= 0
        {
            return Err(malformed());
        }
        let seconds = OffsetDateTime::now_utc()
            .unix_timestamp()
            .checked_add(token.expires_in)
            .filter(|s| *s <= 253402300799)
            .ok_or_else(malformed)?;
        Ok(TrackerAuthContext {
            access_token: token.access_token,
            refresh_token: token.refresh_token,
            expires_at: MessageField::some(Timestamp {
                seconds,
                ..Default::default()
            }),
            ..Default::default()
        })
    }
}
