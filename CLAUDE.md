# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

steamwire: an async (tokio) Rust port of SteamKit2 (.NET) and its tools. Behaviour,
constants and flows follow the C# SteamKit2 source; when porting or fixing
something, compare against the C# implementation rather than guessing.

## Commands

```sh
cargo build
cargo test --workspace --features steamwire/community,steamwire/cs2   # all tests (no network needed)
cargo test -p steamwire --features tf2,dota2,deadlock --lib games   # the TF2/Dota 2/Deadlock clients
cargo test -p steamwire --lib auth               # tests whose path matches "auth"
cargo test -p steamwire --test cdn vzip_delta    # one test in an integration test file
cargo clippy --workspace --all-targets --features steamwire/community,steamwire/cs2   # expected to be warning-free
cargo fmt -p steamwire -p steamwire-tools   # not --all: steamwire-nethook is vendored
cargo run -p steamwire --example anonymous [-- tcp|udp]   # live logon + PICS
cargo run -p steamwire --example cdn_download    # live CDN download with SHA-1 checks
cargo run -p steamwire --example webapi          # live Web API (JSON, KeyValues, protobuf)
cargo test -p steamwire --test robustness       # parsers never panic (STEAMWIRE_ROUNDS=N for more)
cargo bench -p steamwire --bench codecs         # criterion benchmarks
cargo build -p steamwire --no-default-features --features rustls   # the rustls TLS backend
cargo run -p steamwire --example live_checks     # live anonymous/game-server checks, prints ok/steam/anon/FAIL
cargo run -p steamwire --example account_checks  # needs the user's account (QR); read-only unless --write
cargo run -p steamwire --features community --example community_checks  # user's account (QR); read-only web checks
cargo run -p steamwire --features cs2 --example cs2_checks  # user's account (QR); read-only CS2 GC checks; shows the account in CS2
cargo run -p steamwire --features tf2,dota2,deadlock --example games_checks  # user's account (QR); read-only; plays each game
cargo run -p steamwire --example cloud_backup -- <app> [dir] [--list]  # user's account (QR); downloads its Cloud files
cargo run -p steamwire --example account_changes # two of the user's accounts; changes them (see its docs; --refriend re-adds the friend)
cargo run -p steamwire-tools -- nethook <dump-dir> [--seq N] [--emsg NAME] [--job ID] [--json]
cargo run -p steamwire-tools -- nethook-redact <dump-dir> <out-dir> [--steam-ids] [--keep-unknown]
cargo run -p steamwire-tools -- cs2 inspect|match|inventory|diff ...   # JSON; all but inspect of a hex link log on and play CS2
cargo run -p steamwire-tools -- update-protocol <SteamKit2 checkout> [--apply]
cargo run -p steamwire-tools -- dump-protos <binary>... -o <dir>
cargo run -p steamwire-tools -- depot <app> <depot> [dir] [--filter PATTERN] [--dry-run]   # live, anonymous
```

`RUST_LOG=steamwire=trace` logs every message; `NETHOOK=1` on the `anonymous`
and `cs2_checks` examples dumps every message to `target/debug/examples/nethook/<time>/`. Those dumps
contain the user's public IP: never commit them or use them as fixtures.
`protoc` is vendored, so no system install is needed. Rust 1.89+.

## Workspace

- `steamwire`: the library, the one published crate. Its modules beyond
  SteamKit2 are behind features (off by default):
- `protos` (`src/protos.rs`): prost types compiled from `proto/` by
  `build/protos.rs`. Steam protos have no `package`, so everything lands in
  one module each (`protos::steam`, `protos::gc`; the games' sets behind the
  `csgo`, `dota2`, `tf2`, `deadlock`, `webui` features). Also exports the
  descriptor sets (`STEAM_DESCRIPTOR_SET`, `GC_DESCRIPTOR_SET`) used for
  reflection.
- `community` (feature `community`): the web side, not in SteamKit2: `WebSession`
  (cookies from a CM access token, renewed through the client), trade
  offers, inventories, mobile confirmations, adding/removing the
  authenticator (`TwoFactor.*` over the CM, `.maFile`) and wallet
  purchases. Ported in part from SteamHelper-rs (MIT); the checkout follows
  Steam's `checkout.js`. Tested offline against a local HTTP server
  (`tests/common`, `tests/community_*.rs`) and a fake `ServiceTransport`. Never run the
  authenticator, trade or purchase calls on the user's accounts without
  their explicit OK for that run: they move items or money, or can lock the
  account. Don't print tokens, cookies or maFile secrets.
- `cs2` (feature `cs2`, which turns on `csgo`): CS2's game coordinator client, not in SteamKit2,
  ported from SteamHelper-rs `steam-client` `gc/cs2` (MIT): inspect links
  and item details, profiles, matches, the CS2 inventory. Built on
  `SteamClient::subscribe_gc`; a disconnect is `Error::Closed` until
  `Cs2::reconnect` moves the session to a new client. Tested offline against a fake GC (`Link::Fake` in
  `cs2/client.rs`), and `Cs2::connect` on the loopback client
  (`client::testing::Loopback`). Connecting plays CS2 on the account: never run it live on
  the user's account without their OK for that run.
- `games` (features `tf2`, `dota2`, `deadlock`): `GameCoordinator<G>` for
  TF2, Dota 2 and Deadlock (`tf2::Tf2`…), not in SteamKit2: the hello loop
  until the welcome, the shared object cache's items (`games/so.rs`, one
  set of hand-written prost types for every game) and `request`. The
  handshakes follow node-tf2, ValvePython/dota2 and go-deadlock (MIT).
  Tested offline in `games/tests.rs` against a fake GC; CI's `games` job
  covers the features. Like `cs2`, connecting plays the game: never run it
  live on the user's account without their OK for that run.
- `steamwire-tools`: the NetHook analyzer (dynamic decoding via
  prost-reflect over the descriptor sets; `--json`, `--job`) and
  `nethook-redact` (blanks IPs, tokens and the like by field name in a copy
  of a dump), the ProtobufDumper (library + CLI), the depot downloader's
  CLI over `steamwire::cdn::depot`, the `cs2` JSON commands (`cs2json.rs`,
  `login.rs`) and `update-protocol` (`protocol.rs`: compares `proto/` and
  `steamd/` with a SteamKit2 checkout).
- `steamwire-nethook`: Windows-only NetHook2 DLL adapted from
  CottonIndustries/steamkit-rs (LGPL); empty on other targets. Treat it as
  vendored: don't restyle it, and never inject it into the user's running
  Steam.

## Architecture of `steamwire`

- **Code generation**: `build/steamd.rs` (run by `build/main.rs`) compiles SteamKit2's
  `.steamd` files in `steamd/` into enums and `Msg*` structs
  (`messages::generated`). Enums are newtypes with associated constants
  (`EMsg(pub u32)`, `EMsg::ClientLogon`), not Rust enums, because of aliases
  and unknown values. It also generates `describe_body(emsg, data)` used by
  the tools.
- **Client** (`client/`): one cloneable `SteamClient` (an `Arc<Inner>`).
  `SteamClient::connect(Config)` returns the client plus an `Events` stream.
  A reader task calls `dispatch_raw` → `dispatch`: it unpacks `Multi`, feeds
  the `NetworkListener`, updates the handler caches (`handlers::HandlerState`),
  completes jobs (request/response matched by job ID, via `call`), and sends
  everything else out as events. Requests are `async fn`s that resolve to
  their response, instead of SteamKit2's callback manager. One client is one
  connection; `client/reconnect.rs` (`ReconnectingClient`, not in SteamKit2)
  connects and logs on again after a drop, a new `SteamClient` each time
  (`Cs2::reconnect` moves a CS2 session over). Its tests inject the connector
  and run on loopbacks under paused time. Events, GC subscriptions and the
  reconnecting client share `client/queue.rs`: unbounded unless
  `Config::event_capacity`, then the newest are dropped and reported as
  `Lagged`, except what must be kept (disconnection, `ClientLoggedOff`).
  Metrics are `tracing` events under the target `steamwire::metrics`; their
  fields are listed in `client/mod.rs`'s docs, so keep them stable.
- **Handlers** (`handlers/<name>/`): one module per SteamKit2 handler, each
  adding methods to `SteamClient` through `impl SteamClient` blocks. Unified
  messages go through `call_service("Service.Method#1", request)`; the typed
  clients in `steamwire::services` (`Player::new(&client)`) are generated
  from the protos' `service` blocks by `build/protos.rs` and call
  it through the `ServiceTransport` trait. Errors
  from Steam are `Error::Steam` or `Error::SteamMessage`; use
  `Error::result()` to match on the `EResult`.
- **Transports** (`net/`): WebSocket, TCP and UDP. TCP and UDP share the
  channel-encryption handshake in `net/envelope.rs`. UDP is SteamKit2's
  reliable protocol (`udp.rs`, with loopback tests).
- **Messages** (`messages/`): `Packet` (parsed header + body bytes),
  `ProtoMsg<T>` / `ClientMsg<T>` for sending, GC packets in `gc.rs`.
- **Other modules**:
  - `cdn/`: manifests (protobuf and binary v4) and chunks; `depot.rs`
    downloads whole depots (`DepotPlan` from two manifests, then
    `DepotDownloader`; tested against an in-memory `ChunkSource`).
  - `util/`:
    - LZMA decoder and encoder (`lzma_encoder.rs`, the LZMA SDK's C#
      encoder) ported from SteamKit2, VZip/VZstd/delta; `vzip_compress`
      must stay byte-identical to SteamKit2's (`tests/vzip.rs`).
    - crypto, `os.rs` (OS type and version), `net.rs` (IP helpers).
    - `hardware.rs`: the machine ID from real hardware; `Config::machine_info_provider` can replace it.
  - `webapi/`: JSON, KeyValues and protobuf Web API calls, plus the CM directory.
  - `types/`: `SteamId`, KeyValues text and binary.
- `#![deny(unsafe_code)]`: the only allowed unsafe is the Windows platform
  module in `util/hardware.rs`.

## Tests

Handler behaviour is tested offline in `src/handlers/tests.rs` on a
`client::testing::Loopback`: a real `SteamClient` whose connection is a pair
of channels, so tests dispatch server messages and read back what the client
sends. Add a test there for any handler fix. `fuzz/` holds cargo-fuzz targets
(nightly; excluded from the workspace) mirroring `tests/robustness.rs`.

The integration tests use fixtures in `crates/steamwire/tests/data/`:
- `cdn/`: manifests, chunks and a VZip delta made with cotton's encoder.
- `pics/`: PICS captures.
- `vzip/`: output of SteamKit2's `VZipUtil.Compress` (run under .NET 8) for
  the inputs that `tests/vzip.rs` rebuilds. Its ignored 16 MiB test runs
  with `cargo test --release --test vzip -- --ignored`.

`steamwire-tools/tests/tools.rs` round-trips NetHook dumps and the protobuf
dumper against the compiled descriptor sets. Anything that needs a real
Steam account cannot be tested live, so note it when reporting:
credentials login, Steam Guard and cloud.

## Publishing

One crate is published: `steamwire` (the project was called steamkit, but that name is taken
on crates.io), with web side and CS2 as features; `steamwire-tools` and `steamwire-nethook` are
`publish = false`. `cargo package -p steamwire` checks it (default features only: the
feature builds are covered by CI's clippy, tests and docs).

`.github/workflows/release.yml` publishes it: after a green CI run on main, a version that isn't
on crates.io yet is published (with the `CARGO_REGISTRY_TOKEN` secret), then `vX.Y.Z` is tagged
with a GitHub release. So bumping the version and pushing to main releases: bump
`[workspace.package] version` and steamwire-tools' `version = "..."` of steamwire together (the
workflow fails otherwise), and only on the user's say-so, since publishing is permanent. Never
handle the crates.io token. 0.3.0 was published on 2026-12-05; the Release workflow is enabled,
so any version bump that reaches main is published.

## Recipes

`RECIPES.md` puts the parts together for common jobs, each with its
features, credentials and what was run against Steam: keep it in step when
those change.

## Roadmap

`ROADMAP.md` lists what's open: live checks not yet run, what's verified
only in part, candidates. Move items out of it (into the README or CHANGELOG)
as they're done.

## Licensing

LGPL-2.1-only. Code ported from other projects keeps its attribution in the
README's References section. For example, `handlers/auth/guard.rs` is ported
from SteamHelper-rs `steam-totp` (MIT).
