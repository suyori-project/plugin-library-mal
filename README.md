# Suyori MyAnimeList library plugin

This pre-alpha plugin connects a Suyori profile to its MyAnimeList anime list. It runs as a standalone ConnectRPC service or through the Rust router in a plugin host. Core integration is tracked in [issue #1](https://github.com/suyori-project/plugin-library-mal/issues/1).

## Linking an account

Set `MAL_CLIENT_ID` and register the HTTPS callback used by Suyori. Mount the application secret if MyAnimeList assigned one to the client. The provider currently requires [plain PKCE](https://myanimelist.net/apiconfig/references/authorization), so treat the authorization URL as sensitive.

Core must bind each one-time flow context to the profile, state and callback. The plugin can exchange the code after a restart. Refresh returns a new pair of credentials. Store both together and retain the account handle.

| Environment variable | Purpose |
| --- | --- |
| `MAL_CLIENT_ID` | Required MyAnimeList application ID |
| `MAL_CLIENT_SECRET_FILE` | Absolute `file://` URI of the mounted secret for confidential clients |
| `SUYORI_LISTEN_ADDR` | Listen address, default `0.0.0.0:8081` |
| `MAL_API_BASE` | API endpoint, default `https://api.myanimelist.net/v2` |
| `MAL_OAUTH_BASE` | OAuth endpoint, default `https://myanimelist.net/v1/oauth2` |
| `MAL_TIMEOUT_MS` | HTTP request timeout, default `10000` milliseconds |

## What syncs

The plugin maps watching, rewatching, paused, completed, plan to watch and dropped to [MyAnimeList API v2](https://myanimelist.net/apiconfig/references/api/v2). It handles episode counts, rewatch counts, ratings and notes. Exact start and finish dates are read from the provider. Updates use the documented PATCH fields.

A missing comment triggers a detail lookup. If it is still absent, the note stays unknown. An explicitly empty comment clears the note. Standalone note and score edits preserve watch progress. Deleting an entry removes it from the linked anime list.

Both listing RPCs return full snapshots in pages of up to 25 entries. Collect all pages before comparing for deletions. A changed index invalidates the snapshot. Respect `Retry-After` and retry the same page after a temporary failure.

## Verification

The [SDK conformance checks](https://github.com/suyori-project/sdk-rust) and the standalone service tests use a local HTTP provider with [documented fixtures](tests/fixtures/README.md). Live account linking and writes have not been verified.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
cargo-deny check
podman build -t localhost/suyori-mal:check .
SUYORI_TEST_IMAGE=localhost/suyori-mal:check cargo test --locked --test mal_wire -- --test-threads=2
```

See the [wire contracts](https://github.com/suyori-project/contracts) and [Suyori documentation](https://github.com/suyori-project/docs). Licensed under `AGPL-3.0-or-later`.
