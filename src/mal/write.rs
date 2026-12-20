use super::{
    api::{Account, Result},
    normalized_score_to_mal_score,
    status::Status,
    watch_status_to_mal,
};
use reqwest::Method;
use serde::Serialize;
use std::collections::HashSet;
use suyori_contracts::{
    buffa::EnumValue,
    connectrpc::{ConnectError, ErrorCode},
    suyori::{
        common::v1::{ExternalId, MediaDomain},
        plugin::v1::RemoteLibraryEntry,
    },
};

fn anime_id(ext: &ExternalId) -> Result<u64> {
    if ext.domain != MediaDomain::MEDIA_DOMAIN_ANIME
        || !matches!(
            ext.provider.trim().to_ascii_lowercase().as_str(),
            "mal" | "mal_id" | "myanimelist"
        )
    {
        return Err(ConnectError::invalid_argument(
            "Expected a MyAnimeList anime ID",
        ));
    }
    ext.value
        .parse::<u64>()
        .ok()
        .filter(|v| *v > 0)
        .ok_or_else(|| ConnectError::invalid_argument("Invalid anime ID"))
}

// PATCH updates exactly the supplied fields. A standalone rating or note
// cannot reset the watch counters. Dates are read-only in the v2 schema.
#[derive(Serialize, Default)]
struct Patch<'a> {
    status: Option<&'static str>,
    is_rewatching: Option<bool>,
    score: Option<u32>,
    num_watched_episodes: Option<u32>,
    num_times_rewatched: Option<u32>,
    comments: Option<&'a str>,
}

impl<'a> Patch<'a> {
    fn from_entry(entry: &'a RemoteLibraryEntry) -> Result<Self> {
        if entry.clear_custom_lists
            || !entry.custom_lists.is_empty()
            || entry.is_private
            || !entry.watched_episodes.is_empty()
            || (entry.clear_notes && !entry.notes.is_empty())
            || entry
                .score_normalized
                .is_some_and(|v| v > 100 || (v > 0 && entry.clear_score))
        {
            return Err(ConnectError::invalid_argument(
                "Unsupported or conflicting MyAnimeList fields",
            ));
        }
        let EnumValue::Known(status) = entry.status else {
            return Err(ConnectError::invalid_argument("Unknown watch status"));
        };
        let mapped = watch_status_to_mal(status);
        let score = if entry.clear_score {
            Some(0)
        } else {
            entry.score_normalized.map(normalized_score_to_mal_score)
        };
        let comments =
            (entry.clear_notes || !entry.notes.is_empty()).then_some(entry.notes.as_str());
        let num_watched_episodes =
            (mapped.is_some() || entry.progress_count > 0).then_some(entry.progress_count);
        let num_times_rewatched =
            (mapped.is_some() || entry.rewatch_count > 0).then_some(entry.rewatch_count);
        if score.is_none()
            && comments.is_none()
            && num_watched_episodes.is_none()
            && num_times_rewatched.is_none()
        {
            return Err(ConnectError::invalid_argument(
                "No MyAnimeList fields to update",
            ));
        }
        Ok(Self {
            status: mapped.map(|v| v.0),
            is_rewatching: mapped.map(|v| v.1),
            score,
            comments,
            num_watched_episodes,
            num_times_rewatched,
        })
    }

    fn matches(&self, actual: &RemoteLibraryEntry) -> bool {
        let status = self
            .status
            .map(|s| super::mal_status_to_watch_status(Some(s), self.is_rewatching == Some(true)));
        status.is_none_or(|s| actual.status == s)
            && self
                .score
                .is_none_or(|s| s * 10 == actual.score_normalized.unwrap_or_default())
            && self.comments.is_none_or(|s| {
                if s.is_empty() {
                    actual.clear_notes
                } else {
                    s == actual.notes
                }
            })
            && self
                .num_times_rewatched
                .is_none_or(|n| n == actual.rewatch_count)
            && self
                .num_watched_episodes
                .is_none_or(|n| n == actual.progress_count)
    }
}

impl Account<'_> {
    async fn update(&self, id: u64, body: &Patch<'_>) -> Result<RemoteLibraryEntry> {
        let request = self
            .request(Method::PATCH, &format!("/anime/{id}/my_list_status"))?
            .form(body);
        let status: Status = self.api.json(request).await?;
        self.hydrate(id, status).await
    }

    pub(crate) async fn upsert(
        &self,
        entries: &[RemoteLibraryEntry],
    ) -> Result<(Vec<RemoteLibraryEntry>, Vec<String>)> {
        let mut saved = Vec::new();
        let mut failed = Vec::new();
        let mut seen = HashSet::new();
        let mut pending = Vec::new();
        for entry in entries {
            let external = entry
                .external_id
                .as_option()
                .ok_or_else(|| ConnectError::invalid_argument("Missing external ID"))?;
            let (Ok(id), Ok(body)) = (anime_id(external), Patch::from_entry(entry)) else {
                failed.push(external.value.clone());
                continue;
            };
            if !seen.insert(id) {
                return Err(ConnectError::invalid_argument("Duplicate MyAnimeList ID"));
            }
            pending.push((id, external.value.clone(), body));
        }
        for (id, original, patch) in pending {
            match self.update(id, &patch).await {
                Ok(updated) if patch.matches(&updated) => saved.push(updated),
                Ok(_) => failed.push(original),
                Err(err)
                    if matches!(err.code, ErrorCode::InvalidArgument | ErrorCode::NotFound) =>
                {
                    failed.push(original)
                }
                Err(err) => return Err(err),
            }
        }
        Ok((saved, failed))
    }

    pub(crate) async fn delete(&self, external: &[ExternalId]) -> Result<Vec<String>> {
        let ids = external.iter().map(anime_id).collect::<Result<Vec<_>>>()?;
        let mut deleted = Vec::new();
        for (id, item) in ids.into_iter().zip(external) {
            let request = self.request(Method::DELETE, &format!("/anime/{id}/my_list_status"))?;
            match self.api.send(request, false).await {
                Ok(_) => deleted.push(item.value.clone()),
                Err(err) if err.code == ErrorCode::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        Ok(deleted)
    }
}
