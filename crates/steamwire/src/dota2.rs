//! Dota 2 over its game coordinator (the `dota2` feature): a [`Dota2`]
//! session keeps the account's items and asks for players' profile cards.
//!
//! The hello follows ValvePython's dota2 (MIT): `CMsgClientHello` with
//! `client_session_need` `UserInUINeverConnected` (104) and the Source 2
//! engine, sent until `ClientWelcome`, whose out-of-date caches carry the
//! items. node-dota2 (v7.0.3, MIT) greets the same way with an empty hello.
//!
//! ```no_run
//! # async fn run(client: steamwire::SteamClient) -> steamwire::games::Result<()> {
//! use steamwire::dota2::Dota2;
//!
//! let mut dota = Dota2::connect(&client).await?;
//! let card = dota.profile_card(client.steam_id().unwrap()).await?;
//! println!("rank tier {:?}, {} items", card.rank_tier, dota.items().map_or(0, |i| i.len()));
//! # Ok(()) }
//! ```

use prost::Message;

use crate::games::{sealed, Error, Game, GameCoordinator, Result, CLIENT_HELLO};
use crate::messages::gc::GcPacket;
use crate::protos::dota2::{CMsgClientHello, CMsgClientToGcGetProfileCard, CMsgDotaProfileCard, CsoEconItem};
use crate::SteamId;

/// Dota 2's app ID.
pub const APP_ID: u32 = 570;

/// `k_EMsgClientToGCGetProfileCard`.
const GET_PROFILE_CARD: u32 = 7534;
/// `k_EMsgClientToGCGetProfileCardResponse`.
const PROFILE_CARD: u32 = 7535;
/// `k_EDOTAGCSessionNeed_UserInUINeverConnected`.
const SESSION_NEED: u32 = 104;
/// `k_ESE_Source2`.
const SOURCE2: i32 = 1;

/// Dota 2, for [`GameCoordinator`].
#[derive(Debug)]
pub struct Dota2Game;

impl sealed::Sealed for Dota2Game {}

impl Game for Dota2Game {
    const APP_ID: u32 = APP_ID;
    const NAME: &'static str = "Dota 2";
    type Item = CsoEconItem;

    fn item_id(item: &CsoEconItem) -> u64 {
        item.id()
    }

    fn hello() -> GcPacket {
        let hello =
            CMsgClientHello { client_session_need: Some(SESSION_NEED), engine: Some(SOURCE2), ..Default::default() };
        GcPacket::proto(CLIENT_HELLO, &hello)
    }
}

/// A session with Dota 2's game coordinator.
pub type Dota2 = GameCoordinator<Dota2Game>;
/// What [`Dota2::next_event`] gives.
pub type Dota2Event = crate::games::Event<CsoEconItem>;

impl GameCoordinator<Dota2Game> {
    /// `player`'s profile card: rank, badge, the slots they show.
    pub async fn profile_card(&mut self, player: SteamId) -> Result<CMsgDotaProfileCard> {
        let account_id = player.account_id();
        let request = CMsgClientToGcGetProfileCard { account_id: Some(account_id) };
        let answer = self
            .request(GcPacket::proto(GET_PROFILE_CARD, &request), PROFILE_CARD, |m| {
                CMsgDotaProfileCard::decode(&m.packet.body[..]).is_ok_and(|c| c.account_id() == account_id)
            })
            .await?;
        CMsgDotaProfileCard::decode(&answer.packet.body[..]).map_err(Error::from)
    }
}
