# Suyori MyAnimeList Library Sync Plugin

> **Status:** Pre-alpha plugin — paused pending Milestone 1. Verified against loopback mocks only; MAL v2 `list_status{...}` subfield selection and per-flow CSPRNG PKCE state are tracked for post-Milestone 1. See [issue #1](https://github.com/suyori-project/plugin-library-mal/issues/1) and the [Suyori Roadmap](https://github.com/orgs/suyori-project/projects/1).

Official MyAnimeList (MAL) v2 library synchronization plugin for [Suyori](https://github.com/suyori-project), licensed under `AGPL-3.0-or-later`.

`suyori-plugin-library-mal` bridges MyAnimeList's REST API v2 and OAuth 2.0 PKCE flow to Suyori's `LibraryPluginService` ConnectRPC contract for the `Anime` domain.

## Capabilities

- **Full Native Status Mapping**: Maps all six canonical watch statuses (`Watching`, `Rewatching` ↔ `is_rewatching=true`, `Paused` ↔ `on_hold`, `Completed`, `Plan to Watch` ↔ `plan_to_watch`, `Dropped`).
- **Pull, Push, and Delete**: Fetches `/users/@me/animelist?fields=list_status` (including 10-point scores, rewatch counts, comments/notes, and start/finish dates), updates entries via `PUT /anime/{id}/my_list_status`, and removes entries via `DELETE /anime/{id}/my_list_status`.
- **OAuth 2.0 Linking & Refresh**: Generates PKCE authorization URLs, exchanges authorization codes, and refreshes tokens using a `file://`-mounted client secret.

## Configuration

| Environment Variable | Required | Description |
| --- | --- | --- |
| `SUYORI_LISTEN_ADDR` | No | Listen address (default `0.0.0.0:8081`) |
| `MAL_API_BASE` | No | MyAnimeList API v2 base URL (default `https://api.myanimelist.net/v2`) |
| `MAL_OAUTH_BASE` | No | MyAnimeList OAuth 2.0 base URL (default `https://myanimelist.net/v1/oauth2`) |
| `MAL_CLIENT_ID` | No | MyAnimeList OAuth client ID |
| `MAL_CLIENT_SECRET_FILE` | No | `file://` path to MyAnimeList OAuth client secret |
| `MAL_TIMEOUT_MS` | No | Outbound HTTP request timeout in milliseconds (default `10000`) |

## Documentation & Contracts

- Operator setup and deployment guides: [`suyori-project/docs`](https://github.com/suyori-project/docs)
- Wire contracts (`suyori.plugin.v1.LibraryPluginService`): [`suyori-project/contracts`](https://github.com/suyori-project/contracts)

## Building and Testing

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```
