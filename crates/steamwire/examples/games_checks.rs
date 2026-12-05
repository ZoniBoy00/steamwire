//! Read-only live checks of the TF2, Dota 2 and Deadlock game coordinators on
//! your own account: logs on by QR code, then for each game named (all three
//! by default) plays it, waits for the welcome and reads what the session
//! keeps or asks for. Steam shows the account in-game meanwhile; close the
//! games first. Nothing is changed. Prints counts and numbers only: no tokens.
//!
//! ```sh
//! cargo run -p steamwire --features tf2,dota2,deadlock --example games_checks [-- tf2 dota2 deadlock]
//! ```

use qrcode::render::unicode;
use qrcode::QrCode;
use steamwire::games::{Event, Game, GameCoordinator};
use steamwire::handlers::auth::AuthSessionDetails;
use steamwire::handlers::user::LogOnDetails;
use steamwire::{Config, SteamClient};

fn print_qr(url: &str) {
    match QrCode::new(url) {
        Ok(code) => println!("{}", code.render::<unicode::Dense1x2>().quiet_zone(true).build()),
        Err(_) => println!("{url}"),
    }
}

fn report<T>(name: &str, result: steamwire::games::Result<T>, describe: impl FnOnce(&T) -> String) -> bool {
    match &result {
        Ok(value) => println!("ok    {name}: {}", describe(value)),
        Err(e) => println!("FAIL  {name}: {e}"),
    }
    result.is_ok()
}

/// Connects, then waits up to 15 s for the items.
async fn connect<G: Game>(client: &SteamClient, name: &str) -> Option<GameCoordinator<G>> {
    let mut session = match GameCoordinator::<G>::connect(client).await {
        Ok(session) => session,
        Err(e) => {
            println!("FAIL  {name} welcome: {e}");
            return None;
        }
    };
    println!("ok    {name} welcome: welcomed");
    let wait = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        while session.items().is_none() {
            if let Ok(Event::ItemsLoaded) | Err(_) = session.next_event().await {
                break;
            }
        }
    });
    let _ = wait.await;
    match session.items() {
        Some(items) => println!("ok    {name} items: {}", items.len()),
        None => println!("--    {name} items: not sent within 15 s"),
    }
    Some(session)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut games: Vec<String> = std::env::args().skip(1).collect();
    if games.is_empty() {
        games = ["tf2", "dota2", "deadlock"].map(String::from).to_vec();
    }
    let (client, _events) = SteamClient::connect(Config::default()).await?;
    let mut qr = client.begin_auth_session_via_qr(&AuthSessionDetails::default()).await?;
    print_qr(qr.challenge_url());
    println!("Scan it with the Steam mobile app.");
    let tokens = qr.wait(print_qr).await?;
    client
        .log_on(LogOnDetails {
            username: tokens.account_name.clone(),
            access_token: Some(tokens.refresh_token.clone()),
            ..LogOnDetails::default()
        })
        .await?;
    let me = client.steam_id().ok_or("no Steam ID after logging on")?;

    for game in &games {
        match game.as_str() {
            "tf2" => {
                connect::<steamwire::tf2::Tf2Game>(&client, "TF2").await;
            }
            "dota2" => {
                if let Some(mut dota) = connect::<steamwire::dota2::Dota2Game>(&client, "Dota 2").await {
                    report("Dota 2 profile card", dota.profile_card(me).await, |card| {
                        format!("rank tier {:?}, {} slots", card.rank_tier, card.slots.len())
                    });
                }
            }
            "deadlock" => {
                if let Some(mut deadlock) = connect::<steamwire::deadlock::DeadlockGame>(&client, "Deadlock").await {
                    report("Deadlock profile card", deadlock.profile_card(me).await, |card| {
                        format!("{} slots", card.slots.len())
                    });
                    report("Deadlock match history", deadlock.match_history(me, None).await, |history| {
                        format!("{} matches", history.matches.len())
                    });
                }
            }
            other => println!("unknown game {other}: tf2, dota2 or deadlock"),
        }
    }
    client.log_off()?;
    Ok(())
}
