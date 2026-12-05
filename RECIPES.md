# Recipes

Common jobs put together from steamwire's parts. Each says which Cargo
features it needs, what credentials, and what has been run against Steam
(the rest is tested offline only). The examples named here are in
`crates/steamwire/examples/`; read them for the whole code.

Logging on with an account always starts the same way: a QR code scanned
with the Steam mobile app (`begin_auth_session_via_qr`), or a name and
password (`begin_auth_session_via_credentials`) with Steam Guard. Either
gives a refresh token that logs on again without the app until it
expires. The token grants access to the account like a password:
keep it out of logs and repositories.

## A bot that stays online

- Features: none.
- Credentials: an account (QR once, then the saved refresh token).
- Example: `bot` (`cargo run -p steamwire --example bot -- --token-file bot.token`).

`ReconnectingClient::start(config, policy, log_on)` connects and calls
`log_on` with each new `SteamClient`; when the connection drops it waits
(`ReconnectPolicy`: 5 s doubling up to 5 min) and does it again. Read
`ReconnectEvent`s with `recv()`: `LoggedOn` carries the new client, so
anything that holds a client (a `WebSession`, a `Cs2`) is moved over then.
It stops for good on `LoggedInElsewhere`, `LogonSessionReplaced` and a
rejected token, and says why (`StopReason`).

With `Config::event_capacity` the event queues are bounded: the newest
events are dropped and reported as `Lagged` instead of memory growing when
the bot falls behind. Metrics come as `tracing` events under the target
`steamwire::metrics`.

Run against Steam: `live_checks` runs `ReconnectingClient` anonymously
through a relay that drops the connection (passes, 2026-12-03). The `bot`
example over a real network outage hasn't been run.

## Web session that renews itself

- Features: `community`.
- Credentials: an account's refresh token, logged on through a client.
- Example: `community_checks` (read-only).

`WebSession::from_client(&client, refresh_token)` gives the
`steamLoginSecure` and `sessionid` cookies and an access token, and renews
the access token through the client about an hour before it expires. After
a reconnect, build it again from the new client. `TradeOffers`,
`Inventories`, `Confirmations` and `Store` all take a `&WebSession`.

Errors say what to do next: `Error::RateLimited { retry_after }` means wait;
`Error::OfferUnconfirmed` means a sent offer may exist anyway, so look it up
with `TradeOffers::find_sent` before sending it again;
`Error::PurchaseUnconfirmed` is checked with `Store::purchase_status`.

Run against Steam: `community_checks` (session, inventory, offers listing;
2026-11-20). Trading, accepting confirmations, purchases and the
authenticator are tested against a local server only: they move items or
money, so run them on a real account only when you mean to.

## Downloading a depot

- Features: none.
- Credentials: none for free depots (anonymous); an account that owns the
  app otherwise.
- Tool: `steamwire-tools depot <app> <depot> [dir] [--filter PATTERN] [--dry-run]`.

`cdn::depot::DepotPlan::new(old, new, keep)` compares the manifest on disk
with the new one and lists what to write; `DepotDownloader` fetches the
chunks (`with_parallel`), copies chunks a file already has, checks every
file's SHA-1 and deletes files no longer in the depot. Keep
`manifest_on_disk` as the next plan's old manifest, so an update only
downloads what changed; the CLI does that for you.

Run against Steam: `depot 480 481` (Spacewar) passes a first download,
`--filter`, a dry run, a repeat run and the repair of a damaged file
(2026-12-03).

## CS2: inspect links, matches, inventory

- Features: `cs2`.
- Credentials: none for an inspect link that carries its item (the
  `00…` hex form decodes offline); an account for the rest, which **plays
  CS2 on it** while connected.
- Example: `cs2_checks`; tool: `steamwire-tools cs2 inspect|match|inventory|diff`
  (`--token-file` keeps the refresh token between runs).

`Cs2::connect(&client)` greets the game coordinator and keeps the
inventory; `inspect_str(link)` decodes a link locally or asks the game
coordinator; `next_event()` gives item and session events. After a
disconnect, `Cs2::reconnect` moves the session to a new client. The tool
prints JSON (IDs as strings); `cs2 diff` compares two inventory snapshots
and shows added and removed items and changed fields.

Run against Steam: `cs2_checks` including `--reconnect` (2026-12-03). The
`cs2` tool on an account and `cs2_checks --inspect/--profile/--match`
haven't been run. Whether storage unit contents can be asked for is open.

## TF2, Dota 2 and Deadlock

- Features: `tf2`, `dota2`, `deadlock`.
- Credentials: an account, which **plays the game** while connected.
- Example: `games_checks` (read-only).

`GameCoordinator::<G>::connect(&client)` (aliases `tf2::Tf2`,
`dota2::Dota2`, `deadlock::Deadlock`) waits for the game coordinator's
welcome, `items()` is the account's inventory from the shared object cache,
and `next_event()` gives item events, lost sessions and the messages
nothing waited for. `request(packet, answer_type, is_answer)` sends any
message and waits for its answer; Dota 2 and Deadlock have `profile_card`,
Deadlock `match_history`.

Run against Steam (`games_checks`, 2026-12-05): TF2 and Dota 2 are
welcomed and send the items, and Dota 2's profile card comes. Deadlock's
game coordinator didn't answer an account that, by all signs, doesn't have
the game; not yet run with one that does. If a game coordinator never
welcomes the account, `Error::NotWelcomed` lists what it sent meanwhile.

## Steam Cloud backup

- Features: none.
- Credentials: an account (QR).
- Example: `cloud_backup <app id> [dir] [--list]`.

Lists the app's files with `Cloud.EnumerateUserFiles`, asks where each one
is with `Cloud.ClientFileDownload`, downloads it over HTTP, unzips the
ones stored compressed and checks the SHA-1. Read-only.

Run against Steam: not yet. The unzipping of compressed files is unverified.

## Sharing a NetHook dump

- Features: none (the tools).
- Credentials: none.
- Tool: `steamwire-tools nethook` and `nethook-redact`.

NetHook dumps hold your public IP, tokens and other secrets. `nethook-redact
<in> <out> [--steam-ids]` writes a copy with those fields blanked (headers
and bodies, also inside `Multi` messages); bodies it can't decode are
dropped unless `--keep-unknown`. `nethook --json --job ID` prints one job's
messages as JSON. Check the redacted copy before sharing it all the same.

## Moving to a newer SteamKit2 protocol

- Tool: `steamwire-tools update-protocol <SteamKit2 checkout> [--apply]`.

Lists the messages, fields, enum values and services that changed between
steamwire's `proto/` and `steamd/` and the checkout; `--apply` copies the
changed files (new upstream files are only listed). Then build and test
with every feature and note the API changes in the CHANGELOG.
