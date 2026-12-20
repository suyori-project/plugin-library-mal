use super::{
    DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE,
    api::{Account, Result, malformed},
    cursor::Position,
    status::Status,
};
use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::Method;
use serde::{Deserialize, de::DeserializeOwned};
use std::collections::HashSet;
use suyori_contracts::{connectrpc::ConnectError, suyori::plugin::v1::RemoteLibraryEntry};
use url::Url;

const FIELDS: &str = "list_status{start_date,finish_date,num_times_rewatched,comments,status,score,num_episodes_watched,is_rewatching,updated_at}";
const DETAILS: &str =
    "my_list_status{start_date,finish_date,num_times_rewatched,comments,updated_at}";

#[derive(Deserialize)]
struct List<T> {
    data: Vec<Item<T>>,
    paging: Paging,
}

#[derive(Deserialize)]
struct Item<T> {
    node: Node,
    list_status: T,
}

#[derive(Deserialize)]
struct Node {
    id: u64,
}

#[derive(Deserialize)]
struct Paging {
    next: Option<String>,
}

#[derive(Deserialize)]
struct Updated {
    updated_at: String,
}

#[derive(Deserialize)]
struct Detail {
    id: u64,
    my_list_status: Extras,
}

#[derive(Deserialize)]
struct Extras {
    comments: Option<String>,
    num_times_rewatched: Option<u32>,
    start_date: Option<String>,
    finish_date: Option<String>,
    updated_at: String,
}

pub(crate) struct Page {
    pub(crate) entries: Vec<RemoteLibraryEntry>,
    pub(crate) next_page: String,
    pub(crate) total: Option<u64>,
    pub(crate) cursor: String,
}

fn changed() -> ConnectError {
    ConnectError::aborted("MyAnimeList changed while reading. Restart the snapshot")
}

impl<T> List<T> {
    fn has_next(&self, offset: u32, limit: u32) -> Result<bool> {
        let count = u32::try_from(self.data.len()).map_err(|_| malformed())?;
        if count > limit || (count == 0 && offset > 0) {
            return Err(changed());
        }
        let Some(link) = self.paging.next.as_deref() else {
            return Ok(false);
        };
        // Never forward a bearer to the URL supplied in paging.next.
        // Verify the offset and rebuild the request at the configured API.
        let next = Url::parse(link).map_err(|_| malformed())?;
        let mut offsets = next.query_pairs().filter(|(k, _)| k == "offset");
        let advertised = offsets
            .next()
            .and_then(|(_, v)| v.parse::<u32>().ok())
            .ok_or_else(malformed)?;
        if count == 0 || offsets.next().is_some() || offset.checked_add(count) != Some(advertised) {
            return Err(malformed());
        }
        Ok(true)
    }
}

impl Account<'_> {
    async fn list<T: DeserializeOwned>(
        &self,
        offset: u32,
        limit: u32,
        fields: &str,
    ) -> Result<List<T>> {
        let request = self
            .request(Method::GET, "/users/@me/animelist")?
            .query(&[
                ("fields", fields),
                ("sort", "list_updated_at"),
                ("nsfw", "true"),
            ])
            .query(&[("offset", offset), ("limit", limit)]);
        self.api.json(request).await
    }

    pub(super) async fn hydrate(&self, id: u64, mut status: Status) -> Result<RemoteLibraryEntry> {
        if id == 0 {
            return Err(malformed());
        }
        // The provider documents comments as a detail-only field. Never
        // interpret an omitted value as permission to clear a user's notes.
        if status.comments.is_none() || status.num_times_rewatched.is_none() {
            let _slot = self.api.details.enter().await?;
            let request = self
                .request(Method::GET, &format!("/anime/{id}"))?
                .query(&[("fields", DETAILS)]);
            let detail: Detail = self.api.json(request).await?;
            let extra = detail.my_list_status;
            if detail.id != id || extra.updated_at != status.updated_at {
                return Err(changed());
            }
            status.comments = status.comments.or(extra.comments);
            status.num_times_rewatched = status.num_times_rewatched.or(extra.num_times_rewatched);
            status.start_date = status.start_date.or(extra.start_date);
            status.finish_date = status.finish_date.or(extra.finish_date);
        }
        status.into_entry(id)
    }

    pub(crate) async fn page(&self, token: &str, requested: u32) -> Result<Page> {
        let mut position = Position::parse(token, self.bearer)?;
        let limit = if requested == 0 {
            DEFAULT_PAGE_SIZE
        } else {
            requested.min(DEFAULT_PAGE_SIZE)
        };
        let page = self.list::<Status>(position.offset, limit, FIELDS).await?;
        let more = page.has_next(position.offset, limit)?;
        let mut known = HashSet::new();
        for item in &page.data {
            if !known.insert(item.node.id) {
                return Err(changed());
            }
            position.push(item.node.id, &item.list_status.updated_at)?;
        }
        // Bound per-item detail lookups while retaining provider order.
        let mut indexed = stream::iter(page.data)
            .enumerate()
            .map(|(index, item)| async move {
                self.hydrate(item.node.id, item.list_status)
                    .await
                    .map(|entry| (index, entry))
            })
            .buffer_unordered(3)
            .try_collect::<Vec<_>>()
            .await?;
        indexed.sort_unstable_by_key(|(i, _)| *i);
        let entries = indexed.into_iter().map(|(_, entry)| entry).collect();
        if more {
            return Ok(Page {
                entries,
                next_page: position.token(self.bearer),
                total: None,
                cursor: String::new(),
            });
        }
        if !token.is_empty() {
            self.recheck(&position).await?;
        }
        Ok(Page {
            entries,
            next_page: String::new(),
            total: Some(u64::from(position.offset)),
            cursor: position.cursor(),
        })
    }

    // MAL offers offsets without a stable cursor. Detect shifted or missing
    // pages before the final page can cause Core to infer any deletions.
    async fn recheck(&self, expected: &Position) -> Result<()> {
        let mut actual = Position::default();
        let mut ids = HashSet::new();
        loop {
            let index = self
                .list::<Updated>(actual.offset, MAX_PAGE_SIZE, "list_status{updated_at}")
                .await?;
            let more = index.has_next(actual.offset, MAX_PAGE_SIZE)?;
            for item in index.data {
                if !ids.insert(item.node.id) {
                    return Err(changed());
                }
                actual.push(item.node.id, &item.list_status.updated_at)?;
            }
            if !more {
                break;
            }
            if actual.offset >= expected.offset {
                return Err(changed());
            }
        }
        if &actual == expected {
            Ok(())
        } else {
            Err(changed())
        }
    }
}
