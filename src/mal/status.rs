use super::{
    MAL_PROVIDER,
    api::{Result, malformed},
    mal_score_to_normalized, mal_status_to_watch_status,
};
use crate::service::PLUGIN_ID;
use serde::Deserialize;
use suyori_contracts::{
    buffa::MessageField,
    buffa_types::google::protobuf::Timestamp,
    suyori::{
        common::v1::{ExternalId, MediaDomain, WatchStatus},
        plugin::v1::RemoteLibraryEntry,
    },
};
use time::{Date, Month, OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Deserialize)]
pub(super) struct Status {
    pub(super) status: String,
    pub(super) score: u32,
    #[serde(alias = "num_watched_episodes")]
    pub(super) num_episodes_watched: u32,
    pub(super) is_rewatching: bool,
    pub(super) updated_at: String,
    pub(super) start_date: Option<String>,
    pub(super) finish_date: Option<String>,
    pub(super) num_times_rewatched: Option<u32>,
    pub(super) comments: Option<String>,
}

impl Status {
    pub(super) fn into_entry(self, id: u64) -> Result<RemoteLibraryEntry> {
        let status = mal_status_to_watch_status(Some(&self.status), self.is_rewatching);
        if id == 0 || self.score > 10 || status == WatchStatus::WATCH_STATUS_UNSPECIFIED {
            return Err(malformed());
        }
        let updated = OffsetDateTime::parse(&self.updated_at, &Rfc3339).map_err(|_| malformed())?;
        Ok(RemoteLibraryEntry {
            external_id: MessageField::some(ExternalId {
                provider: MAL_PROVIDER.into(),
                domain: MediaDomain::MEDIA_DOMAIN_ANIME.into(),
                value: id.to_string(),
                confidence: 1.,
                source_plugin_id: PLUGIN_ID.into(),
                ..Default::default()
            }),
            status: status.into(),
            progress_count: self.num_episodes_watched,
            rewatch_count: self.num_times_rewatched.ok_or_else(malformed)?,
            score_normalized: mal_score_to_normalized(Some(self.score)),
            started_at: date(self.start_date.as_deref())?
                .map(MessageField::some)
                .unwrap_or_default(),
            completed_at: date(self.finish_date.as_deref())?
                .map(MessageField::some)
                .unwrap_or_default(),
            updated_at: MessageField::some(Timestamp {
                seconds: updated.unix_timestamp(),
                nanos: updated.nanosecond() as i32,
                ..Default::default()
            }),
            clear_notes: self.comments.as_deref() == Some(""),
            clear_score: self.score == 0,
            notes: self.comments.unwrap_or_default(),
            remote_entry_id: id.to_string(),
            ..Default::default()
        })
    }
}

fn date(raw: Option<&str>) -> Result<Option<Timestamp>> {
    // Partial calendar dates have no precise instant in the wire contract.
    let Some(raw) = raw.filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let parts = raw
        .split('-')
        .map(str::parse::<u16>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| malformed())?;
    let [year, month, day] = parts.as_slice() else {
        return if parts.len() < 3 {
            Ok(None)
        } else {
            Err(malformed())
        };
    };
    if *year == 0 || *month == 0 || *day == 0 {
        return Ok(None);
    }
    let month =
        Month::try_from(u8::try_from(*month).map_err(|_| malformed())?).map_err(|_| malformed())?;
    let day = u8::try_from(*day).map_err(|_| malformed())?;
    let date = Date::from_calendar_date(i32::from(*year), month, day).map_err(|_| malformed())?;
    Ok(Some(Timestamp {
        seconds: date.midnight().assume_utc().unix_timestamp(),
        ..Default::default()
    }))
}
