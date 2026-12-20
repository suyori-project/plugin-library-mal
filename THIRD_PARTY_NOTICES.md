# Third-Party Notices

`suyori-project/plugin-library-mal` is licensed under `AGPL-3.0-or-later`.

Key direct dependencies (audited via `deny.toml` and `cargo-deny` in CI):
- `suyori-contracts`, `suyori-plugin-sdk` (`MIT OR Apache-2.0`) — Generated Suyori v1 ConnectRPC contracts and plugin runtime SDK
- `ring` (`Apache-2.0 AND ISC`) — System randomness, digest and authentication of page continuations
- `base64`, `httpdate`, `futures-util` (`MIT OR Apache-2.0`) — Encoding, retry dates and bounded detail requests
- `reqwest`, `url` (`MIT OR Apache-2.0`) — Async HTTP/TLS client (using `rustls`), URL handling, and `x-www-form-urlencoded` encoding
- `tokio`, `tracing`, `tracing-subscriber` (`MIT`) — Async runtime and structured logging
- `serde`, `serde_json`, `time`, `thiserror` (`MIT OR Apache-2.0`) — Serialization, date/timestamp conversions, and error types
- `axum`, `http` (`MIT` and `MIT OR Apache-2.0`, dev-dependencies) — Loopback mock MyAnimeList API v2 server used in integration tests

See [fixture provenance](tests/fixtures/README.md) for the provider examples used in tests.
