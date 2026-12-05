# Roadmap

What's left to do, roughly in order. The [README](README.md) has what's
done, and [CHANGELOG.md](CHANGELOG.md) has what changed. Nothing here is a
promise of an API; items move as they're done or dropped.

## Open from the last round

Done on main (see the CHANGELOG): clearer `community` errors, the `cs2`
tool, the Cloud backup example, recipes, `update-protocol`, NetHook JSON
and redaction, and clients for TF2, Dota 2 and Deadlock. Left:

- **Live runs** (they need the account, and the game ones play the game on
  it while they run, so each one needs a decision for that run):
  the `steamwire-tools cs2` commands, `cloud_backup`. `games_checks` ran
  on 2026-12-05: TF2 (welcome, items) and Dota 2 (welcome, items, profile
  card) pass; Deadlock's game coordinator sent nothing at all in a minute,
  twice: the account doesn't have Deadlock (confirmed), so Steam doesn't
  pass the hello on. Run it on an account that has Deadlock.
- **CS2 storage units**: whether their contents can be asked for reliably
  (today the client shows what the game coordinator sent).
- **Deadlock's hello**: whether the game coordinator wants a client version
  in it (go-deadlock makes it optional): open until a run with an account
  that has Deadlock.
- **Cloud files stored compressed**: that they are zip archives, told apart
  by `file_size` differing from `raw_file_size`.
- **Long sessions**: memory use over a day-long `bot` run, with and without
  `Config::event_capacity`.

Build time, measured on 2026-12-05 (Windows, 16 threads, debug, an empty
target directory): `steamwire` with default features builds in 32 s; adding
every feature (`csgo`, `dota2`, `tf2`, `deadlock`, `webui`, `community`,
`cs2`) to that build takes another 73 s. A long session's memory use hasn't been measured (above).

## Next: what to test

On 2026-12-03 `cs2_checks -- --reconnect` passes (welcomed again on the
new connection, the inventory and stats current again), `live_checks` passes with the reconnect check, and
`steamwire-tools depot 480 481` passes a first download, `--filter`, a
dry run, a repeat run (all up to date) and the repair of a damaged file;
Spacewar's files are one chunk each, so copying chunks within a file
(and resuming one) is covered offline only.

State on 2026-11-20: `account_checks` passes with QR, credentials and the
Steam Guard app confirmation or code; `community_checks` passes; and
`cs2_checks` passes (matchmaking stats included) except `live matches`,
which CS2's game coordinator didn't answer (not counted). Still not run
live, all read-only and optional:

- The `bot` example over a dropped connection (pull the network for a
  minute): it waits, logs on again and answers again. `live_checks`
  already runs `ReconnectingClient` anonymously through a UDP relay that
  drops the connection (passes, 2026-12-03).
- `community_checks -- --mafile <path>`: the pending confirmations.
- `cs2_checks -- --inspect <link> --profile <friend's steam64> --match
  <CSGO-…>`: inspecting, a friend's profile and a match by share code.
- macOS in practice: the tests and an anonymous logon, and the machine ID
  of Linux and macOS compared with SteamKit2's on the same machine.

Not to run without an explicit decision for that run: trading, accepting
confirmations, purchases, and adding or removing the authenticator.

## Verified only in part

- TCP: from the network used on 2026-12-03 the CMs accept TCP
  connections but never send `ChannelEncryptRequest` (a raw socket gets
  nothing either), so TCP logons time out there; WebSocket (the default)
  and UDP work. Check from another network whether Steam has changed TCP.

- The machine ID on Linux runs in CI but hasn't been compared with
  SteamKit2's output on the same machine; macOS is only compile-checked.
- Changes that can't be undone, or that move items or money, haven't been
  run live: trading, accepting confirmations, wallet purchases, and adding
  or removing the mobile authenticator. They're tested against a local
  server, with Steam's request shapes.
- `share_file`, the legacy chat rooms and `SharedSecretAuthenticator` are
  tested offline only (see Known differences in the README).

## Candidates

Not scheduled; done if there's a use for them.

- **Uploading screenshots to UFS**, so that `add_screenshot` succeeds.
  SteamKit2 doesn't do it either.

## Not planned

- The password web login of SteamHelper-rs: the CM auth sessions replace
  it.
- SteamKit2's `CallbackManager`: requests are `async fn`s, and the rest
  arrives as events.
