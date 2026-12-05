//! Deadlock over its game coordinator (the `deadlock` feature): a
//! [`Deadlock`] session asks for players' profile cards and match histories.
//!
//! The hello follows paralin/go-deadlock (MIT): `CMsgClientHello` with
//! `client_session_need` 104, the Source 2 engine and no launcher, sent until
//! `ClientWelcome`. go-deadlock can also send the game's version; without it
//! the game coordinator may still refuse an old client
//! (`ClientVersionUpdated`, which comes as an [`Event::Message`](crate::games::Event::Message)).
//!
//! ```no_run
//! # async fn run(client: steamwire::SteamClient) -> steamwire::games::Result<()> {
//! use steamwire::deadlock::Deadlock;
//!
//! let mut deadlock = Deadlock::connect(&client).await?;
//! let me = client.steam_id().unwrap();
//! let history = deadlock.match_history(me, None).await?;
//! for game in &history.matches {
//!     println!("match {} on hero {}", game.match_id(), game.hero_id());
//! }
//! # Ok(()) }
//! ```

use prost::Message;

use crate::games::{sealed, Error, Game, GameCoordinator, Result, CLIENT_HELLO};
use crate::messages::gc::GcPacket;
use crate::protos::deadlock::{
    c_msg_client_to_gc_get_match_history_response, CMsgCitadelProfileCard, CMsgClientHello,
    CMsgClientToGcGetMatchHistory, CMsgClientToGcGetMatchHistoryResponse, CMsgClientToGcGetProfileCard, CsoEconItem,
};
use crate::SteamId;

/// Deadlock's app ID.
pub const APP_ID: u32 = 1422450;

/// `k_EMsgClientToGCGetProfileCard`.
const GET_PROFILE_CARD: u32 = 9024;
/// `k_EMsgClientToGCGetProfileCardResponse`.
const PROFILE_CARD: u32 = 9025;
/// `k_EMsgClientToGCGetMatchHistory`.
const GET_MATCH_HISTORY: u32 = 9112;
/// `k_EMsgClientToGCGetMatchHistoryResponse`.
const MATCH_HISTORY: u32 = 9113;
/// What go-deadlock asks for.
const SESSION_NEED: u32 = 104;
/// `k_ESE_Source2`.
const SOURCE2: i32 = 1;
/// `PARTNER_NONE`.
const NO_LAUNCHER: i32 = 0;

/// Deadlock, for [`GameCoordinator`].
#[derive(Debug)]
pub struct DeadlockGame;

impl sealed::Sealed for DeadlockGame {}

impl Game for DeadlockGame {
    const APP_ID: u32 = APP_ID;
    const NAME: &'static str = "Deadlock";
    type Item = CsoEconItem;

    fn item_id(item: &CsoEconItem) -> u64 {
        item.id()
    }

    fn hello() -> GcPacket {
        let hello = CMsgClientHello {
            client_session_need: Some(SESSION_NEED),
            client_launcher: Some(NO_LAUNCHER),
            engine: Some(SOURCE2),
            ..Default::default()
        };
        GcPacket::proto(CLIENT_HELLO, &hello)
    }
}

/// A session with Deadlock's game coordinator.
pub type Deadlock = GameCoordinator<DeadlockGame>;
/// What [`Deadlock::next_event`] gives.
pub type DeadlockEvent = crate::games::Event<CsoEconItem>;

impl GameCoordinator<DeadlockGame> {
    /// `player`'s profile card.
    pub async fn profile_card(&mut self, player: SteamId) -> Result<CMsgCitadelProfileCard> {
        let account_id = player.account_id();
        let request = CMsgClientToGcGetProfileCard { account_id: Some(account_id), ..Default::default() };
        let answer = self
            .request(GcPacket::proto(GET_PROFILE_CARD, &request), PROFILE_CARD, |m| {
                CMsgCitadelProfileCard::decode(&m.packet.body[..]).is_ok_and(|c| c.account_id() == account_id)
            })
            .await?;
        CMsgCitadelProfileCard::decode(&answer.packet.body[..]).map_err(Error::from)
    }

    /// `player`'s recent matches, newest first; `continue_cursor` from the
    /// previous page's answer for older ones. Fails with [`Error::Refused`]
    /// and the game coordinator's result (`InvalidPermission`, `RateLimited`,
    /// …) if it didn't give them.
    pub async fn match_history(
        &mut self,
        player: SteamId,
        continue_cursor: Option<u64>,
    ) -> Result<CMsgClientToGcGetMatchHistoryResponse> {
        let request = CMsgClientToGcGetMatchHistory {
            account_id: Some(player.account_id()),
            continue_cursor,
            ..Default::default()
        };
        let answer = self.request(GcPacket::proto(GET_MATCH_HISTORY, &request), MATCH_HISTORY, |_| true).await?;
        let history = CMsgClientToGcGetMatchHistoryResponse::decode(&answer.packet.body[..])?;
        if history.result != Some(c_msg_client_to_gc_get_match_history_response::EResult::KEResultSuccess as i32) {
            return Err(Error::Refused(history.result.unwrap_or_default()));
        }
        Ok(history)
    }
}
