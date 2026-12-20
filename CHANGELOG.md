# Changelog

All notable changes to the steamwire crates. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/): before 1.0, a minor version
(0.x) may break the API and a patch version (0.x.y) doesn't.

## [Unreleased]

## [0.3.1] - 2026-12-20

### Changed

- The SteamLanguage enums follow SteamKit2 at `3fd5b41` (2026-12-18). New
  members (`EOSType::Windows11`, `EMobileConfirmationType::MarketListingPrice`
  and `ApproveAppShare`, `EWorkshopFileType::Invalid`, …), and
  `EGamingDeviceType::VR` and `SteamFrame` are 5000 and 5001 (were 768 and
  769). The 39 members SteamKit2 renamed are kept under their old names as
  deprecated aliases (`EOSType::Win11` is `Windows11`, `Linux6x` is
  `Linux6Unknown`, `EResult::SMSCodeFailed` is `SmsCodeFailed`,
  `ESteamRealm::SteamGlobal` is `Global`, the `EEconTradeResponse` names…),
  so code using them still builds, with a warning.
- `ruzstd` 0.9 (VZstd decompression): 0.8 had RUSTSEC-2026-0344, a
  decompression bomb. `serde_json` and the other dependencies updated
  (RUSTSEC-2026-0649, -0650, -0659; a yanked `serde`).

### Fixed

- `steamwire-tools update-protocol`: files that differ only in line endings
  (a Windows checkout) are unchanged, upstream paths are shown relative to
  the checkout, and `--apply` keeps the enum members SteamKit2 dropped or
  renamed as `obsolete` instead of removing them from the API.

### Added

- CI: `cargo audit` on dependency changes and weekly (its own workflow, so a
  new advisory doesn't hold up a release), Dependabot for Cargo and GitHub
  Actions, and the `cs2` fuzz target.

## [0.3.0] - 2026-12-05

### Added

- `community`: errors that tell what to do next.
  - `Error::RateLimited { retry_after }` (HTTP 429, or `RateLimitExceeded`
    from Steam; `result()` still gives `RateLimitExceeded`).
  - `Error::OfferUnconfirmed` when a sent or accepted offer may have gone
    through without an answer; `TradeOffers::find_sent` finds the offer a
    send made (same partner and items, made since a time), and
    `OfferFilter::updated_since` lists offers that changed since then.
  - `Error::ConfirmationMissing` from the new
    `Confirmations::confirm_trade_offer`.
  - `Store::purchase_status` tells how a purchase stands after
    `Error::PurchaseUnconfirmed`.
- Robustness tests and a cargo-fuzz target (`fuzz/fuzz_targets/cs2.rs`) for
  inspect links, item details, inventory items and share codes.
- `games::GameCoordinator` (features `tf2`, `dota2`, `deadlock`; aliases
  `tf2::Tf2`, `dota2::Dota2`, `deadlock::Deadlock`): plays the game, greets
  the game coordinator until it welcomes the account and again after a lost
  session, keeps the account's items from the shared object cache
  (`items()`, item events from `next_event`), and sends any message with
  `request`. Dota 2 and Deadlock have `profile_card`, Deadlock
  `match_history`. Tested against a fake game coordinator; the
  `games_checks` example runs the read-only parts live.
- `cloud_backup` example: lists an app's Steam Cloud files and downloads
  them, checking each one's SHA-1.
- `steamwire-tools`:
  - `cs2 inspect|match|inventory|diff`: JSON for an inspect link, a match by
    share code, the inventory, and the difference between two inventory
    snapshots (`--token-file` keeps the refresh token).
  - `nethook --json` and `--job ID`.
  - `nethook-redact`: a copy of a dump with IPs, tokens, passwords, the
    machine ID and (with `--steam-ids`) SteamIDs blanked, to share.
  - `update-protocol`: compares `proto/` and `steamd/` with a SteamKit2
    checkout, lists the changed messages, fields, enum values and
    services, and with `--apply` copies the changed files.
- `RECIPES.md`: a bot, web sessions, depots, CS2 and the other games, Cloud
  backups and NetHook dumps, with the features, credentials and what was
  run against Steam.
- CI builds, lints and tests the `tf2`, `dota2` and `deadlock` features.

### Changed

- `community`: HTTP 429 and `RateLimitExceeded` are `Error::RateLimited`
  (were `HttpStatus(429)` and `Steam { result: RateLimitExceeded, .. }`).
  `TradeOffers::send` and `accept` return `Error::OfferUnconfirmed`
  instead of `Http`, `HttpStatus(5xx)` or `InvalidResponse` errors that
  came after the request may have reached Steam.

## [0.2.0] - 2026-12-03

### Added

- `client::ReconnectingClient`: connects and logs on again whenever the
  connection drops, waiting longer after each failure
  (`ReconnectPolicy`: 5 s doubling to 5 min, reset after a stable
  session, optional attempt limit). It relogs after a logoff for Steam's
  trouble (`ServiceUnavailable`, `TryAnotherCM`, …) but stops on
  `LoggedInElsewhere`, `LogonSessionReplaced` and rejected tokens, as
  node-steam-user does. Each logon is a new `SteamClient`
  (`ReconnectEvent::LoggedOn`). The `bot` example uses it.
- `Cs2::reconnect`: goes on with a CS2 session on a new client after a
  disconnect, greeting the game coordinator again and keeping the
  inventory, so what changed meanwhile comes as item events.
- `cdn::depot`: whole-depot downloads as a library. `DepotPlan` compares the
  old and new manifests for the files a filter keeps (added, changed and
  removed files, chunks to reuse or download: the dry run);
  `DepotDownloader` carries it out with a progress callback, copies chunks
  already on disk, resumes a file cut off, checks every file's SHA-1 and
  deletes files gone from the depot; `manifest_on_disk` is the manifest to
  keep after a filtered run. `ChunkSource` lets chunks come from
  elsewhere than the CDN.
- `steamwire-tools depot`: the depot downloader's CLI, with `--filter`,
  `--dry-run`, `--branch` and `--manifest`. The `depot_download` example
  is now a thin layer over `cdn::depot`.

- Bounded event queues, opt-in: with `Config::event_capacity`, events
  past it in `Events`, GC subscriptions and `ReconnectingClient` are
  dropped and reported (`Event::Lagged`, `ReconnectEvent::Lagged`,
  `GcSubscription::lagged`); the disconnection and `ClientLoggedOff` are
  always kept, so a full queue can't make a `ReconnectingClient` log on
  over a session elsewhere. `Cs2` treats dropped GC messages as a lost
  inventory: `Lagged`, `InventoryUnavailable`, and it asks for the
  inventory again. `len()` on each queue.
- Metrics as `tracing` events under the target `steamwire::metrics`, with
  stable fields: connections, disconnections (session length), requests
  and service calls (time and outcome), reconnect attempts, CS2 requests
  and dropped events (see the `client` module docs).
- `live_checks` runs a `ReconnectingClient` through a UDP relay that drops
  the connection; `cs2_checks -- --reconnect`.

### Changed

- `Event` and `ReconnectEvent` have a `Lagged` variant; `Config` has
  `event_capacity` (both are `non_exhaustive` or built with
  `..Config::default()`).
- A server that drops the connection (not after a logoff or
  `disconnect`) is marked bad in the server list, so the next connect tries
  another one first, as SteamKit2's `CMClient` does.
- Dev builds: line tables only and no incremental cache for `steamwire`,
  which made each build write several GB.

## [0.1.1] - 2026-11-22

### Fixed

- The published package has the test fixtures (`tests/data`) and the
  benchmarks, so its tests pass when run from the `.crate`; CI tests it so.

## [0.1.0] - 2026-11-20

### Added

- SteamKit2 3.x's features (the README lists the differences): the CM
  client over WebSocket, TCP and UDP, every handler, the authentication flows with Steam Guard, the generated
  unified service clients, CDN manifests and chunks, the Web API,
  KeyValues, the LZMA decoder and encoder (VZip output byte-identical to
  SteamKit2's) and the machine ID.
- Tools: the NetHook dump analyzer, the protobuf dumper and the NetHook2
  DLL (`steamwire-tools`, `steamwire-nethook`; not published).
- `native-tls` (default) and `rustls` features for WebSocket and HTTPS.
- Examples: `bot` (reconnecting chat bot with an optional token file),
  `depot_download` (whole depots with parallel chunks and in-place
  updates), `machine_info`, and live checks for anonymous, account and
  two-account use.
- `community` feature: web sessions from a CM access token (renewed
  through the client), trade offers, trade links and holds, inventories,
  mobile confirmations, adding and removing the mobile authenticator
  (`.maFile`), and the account cart with wallet-only purchases. Example
  `community_checks` (read-only live checks).
- `types::ShareCode`: CS2 match share codes, from SteamHelper-rs.
- Features `csgo`, `dota2`, `tf2`, `deadlock` and
  `webui`: the games' GC messages and the web UI services, as SteamKit2
  generates them.
- `SteamClient::subscribe_gc`: one app's GC messages to a subscription
  instead of the events.
- `cs2` feature: CS2's game coordinator client, from SteamHelper-rs:
  inspect links and item details, player profiles and matchmaking stats,
  match info by share code, recent and live matches, and the account's CS2
  inventory with change events. Example `cs2_checks` (read-only live
  checks).
- The default logon `machine_name` and auth `device_friendly_name` are
  "{machine name} (steamwire)", as SteamKit2 appends " (SteamKit2)"; Linux
  lists network adapters in directory order, as SteamKit2 does.
- Offline handler tests on a loopback client, parser robustness tests,
  cargo-fuzz targets (`fuzz/`) and criterion benchmarks.

### Fixed

- `community`: GETs follow redirects within Steam's websites
  with the session's cookies, so the trade link of an account with a
  custom profile URL is found (found live); other redirects are
  `Error::Redirected` with their target, and `is_logged_in` is true only
  when the account page itself answers.
- `cs2`: `request_matchmaking_stats` asks for the account's own
  profile, since CS2's game coordinator no longer answers
  `MatchmakingClient2GCHello` (found live).

- `CredentialsAuthSession::submit_code` treats `DuplicateRequest` as
  success, as SteamKit2 does (found live).
- A `ClientPersonaState` about the logged-on user updates our own persona
  name and state instead of adding us to the friends cache, as SteamKit2's
  `LocalUser` does.
