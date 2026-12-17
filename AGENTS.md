# Repository Instructions (`plugin-library-mal`)

## Scope
Official Suyori library synchronization plugin (`AGPL-3.0-or-later`) implementing `suyori.plugin.v1.PluginService` and `suyori.plugin.v1.LibraryPluginService` over ConnectRPC for MyAnimeList API v2 (`ANIME`) and OAuth 2.0 linking/refresh.

## Architectural Rules
- Keep this plugin a thin protocol mediator translating MyAnimeList REST API v2 and OAuth 2.0 PKCE flows into Suyori v1 contracts; 3-way conflict resolution and sync scheduling remain in `suyori-core`.
- Preserve all six canonical watch statuses, mapping `PAUSED` ↔ `on_hold` and `REWATCHING` ↔ `is_rewatching=true`.
- Enforce `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`, and zero `.unwrap()` / `.expect()` in production library and binary code.
- Load OAuth client secrets strictly via `file://` secret files (`suyori_plugin_sdk::read_secret_file`) wrapped in `SecretString`; never log tokens or secrets.
- Use `rustls` and `time`; avoid OpenSSL and banned crates (`serde_yml`, `chrono`).
- Expose both `pub fn build_router(config: MalConfig) -> Router` in `src/lib.rs` and a standalone binary in `src/main.rs`.

## Validation
Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --locked`, and `cargo-deny check`, and sign commits (`git commit -S`).
