//! `steamwire-tools cs2`: inspect links and matches as JSON, inventory
//! snapshots and their differences.

use std::path::PathBuf;
use std::time::SystemTime;

use serde_json::Value;
use steamwire::cs2::{Cs2, InspectLink, ShareCode};
use steamwire_tools::cs2json;

use crate::login;

pub const USAGE: &str = "\
  steamwire-tools cs2 inspect <link>... [--token-file F]
      Each inspect link's item as JSON. Links that carry their item are
      decoded here; the others need an account that owns CS2 (logs on and
      plays CS2 while asking).
  steamwire-tools cs2 match <share code>... [--token-file F]
      What the game coordinator says about each match (logs on, plays CS2).
  steamwire-tools cs2 inventory [-o <file>] [--token-file F]
      The account's CS2 inventory as a JSON snapshot (logs on, plays CS2).
  steamwire-tools cs2 diff <old snapshot> <new snapshot>
      Items added, removed and changed between two snapshots.";

fn print(value: &Value) {
    println!("{}", serde_json::to_string_pretty(value).expect("JSON"));
}

pub async fn run(args: &[String]) -> Result<(), String> {
    let mut args = args.to_vec();
    let token_file = login::take_token_file(&mut args)?;
    let usage = || format!("{USAGE}\n{}", login::USAGE);
    match args.first().map(String::as_str) {
        Some("inspect") if args.len() > 1 => inspect(&args[1..], token_file).await,
        Some("match") if args.len() > 1 => matches(&args[1..], token_file).await,
        Some("inventory") => inventory(&args[1..], token_file).await,
        Some("diff") if args.len() == 3 => diff(&args[1], &args[2]),
        _ => Err(usage()),
    }
}

/// A CS2 session on the account, with the client's events kept alive.
struct Session {
    client: steamwire::SteamClient,
    _events: steamwire::Events,
    cs2: Cs2,
}

impl Session {
    async fn start(token_file: Option<PathBuf>) -> Result<Self, String> {
        let (client, events) = login::log_on(token_file.as_deref()).await?;
        eprintln!("greeting CS2's game coordinator...");
        let cs2 = Cs2::connect(&client).await.map_err(|e| format!("CS2's game coordinator: {e}"))?;
        Ok(Self { client, _events: events, cs2 })
    }

    fn end(self) {
        drop(self.cs2);
        let _ = self.client.log_off();
    }
}

async fn inspect(links: &[String], token_file: Option<PathBuf>) -> Result<(), String> {
    let links = links
        .iter()
        .map(|l| l.parse::<InspectLink>().map_err(|e| format!("{l}: {e}")))
        .collect::<Result<Vec<_>, _>>()?;
    let needs_session = links.iter().any(|l| !matches!(l, InspectLink::Embedded(_)));
    let mut session = if needs_session { Some(Session::start(token_file).await?) } else { None };
    let mut out = Vec::new();
    for link in &links {
        let details = match (link, session.as_mut()) {
            (InspectLink::Embedded(item), _) => item.details().map_err(|e| e.to_string()),
            (_, Some(session)) => session.cs2.inspect(link).await.map_err(|e| e.to_string()),
            (_, None) => unreachable!("a session when a link needs one"),
        };
        out.push(match details {
            Ok(details) => serde_json::json!({ "link": link.to_string(), "item": cs2json::item_details(&details) }),
            Err(e) => serde_json::json!({ "link": link.to_string(), "error": e }),
        });
    }
    if let Some(session) = session {
        session.end();
    }
    print(&Value::Array(out));
    Ok(())
}

async fn matches(codes: &[String], token_file: Option<PathBuf>) -> Result<(), String> {
    let codes =
        codes.iter().map(|c| c.parse::<ShareCode>().map_err(|e| format!("{c}: {e}"))).collect::<Result<Vec<_>, _>>()?;
    let mut session = Session::start(token_file).await?;
    let mut out = Vec::new();
    for code in &codes {
        out.push(match session.cs2.match_info(code).await {
            Ok(list) => serde_json::json!({ "share_code": code.to_string(), "info": cs2json::match_list(&list) }),
            Err(e) => serde_json::json!({ "share_code": code.to_string(), "error": e.to_string() }),
        });
    }
    session.end();
    print(&Value::Array(out));
    Ok(())
}

async fn inventory(args: &[String], token_file: Option<PathBuf>) -> Result<(), String> {
    let output = match args {
        [] => None,
        [flag, path] if flag == "-o" => Some(PathBuf::from(path)),
        _ => return Err(USAGE.into()),
    };
    let mut session = Session::start(token_file).await?;
    let owner = session.client.steam_id().ok_or("no Steam ID after logging on")?;
    let snapshot = match session.cs2.inventory().map_err(|e| e.to_string())? {
        Some(inventory) => cs2json::inventory(owner, SystemTime::now(), inventory),
        None => {
            session.end();
            return Err("the game coordinator hasn't sent the inventory".into());
        }
    };
    session.end();
    match output {
        Some(path) => {
            let text = serde_json::to_string_pretty(&snapshot).expect("JSON");
            std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
            eprintln!("{} items written to {}", snapshot["items"].as_array().map_or(0, Vec::len), path.display());
        }
        None => print(&snapshot),
    }
    Ok(())
}

fn diff(old: &str, new: &str) -> Result<(), String> {
    let read = |path: &str| -> Result<Value, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))
    };
    print(&cs2json::diff(&read(old)?, &read(new)?)?);
    Ok(())
}
