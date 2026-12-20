# MyAnimeList API v2 fixtures

- `list.json` is the GET `/users/{user_name}/animelist` example from the [official API v2 OpenAPI document](https://myanimelist.net/apiconfig/references/api/v2) with unrelated title and image fields removed. The example uses both `num_watched_episodes` and `num_episodes_watched` across its four items.
- `status.json` uses the PATCH `/anime/{anime_id}/my_list_status` example in the same document. The test substitutes a short fixture note and an empty tag list.
- `forbidden.json` is the HTTP 403 JSON body returned by an anonymous GET `https://api.myanimelist.net/v2/users/@me/animelist?fields=list_status&limit=1` on 2026-12-20. No account or application credentials were supplied.
- `application.txt` is a synthetic value mounted into the local service for the confidential-client branch of the [OAuth flow](https://myanimelist.net/apiconfig/references/authorization).

All other responses are synthetic, including the detail-only comments, OAuth grants, failures and changed pages. The harness binds to loopback and starts the compiled service. Set `SUYORI_TEST_IMAGE` to run the same tests against a locally built image with rootless Podman and a read-only filesystem.
