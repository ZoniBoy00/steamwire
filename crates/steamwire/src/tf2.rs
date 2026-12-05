//! Team Fortress 2 over its game coordinator (the `tf2` feature): a
//! [`Tf2`] session keeps the account's backpack and passes on the rest.
//!
//! The handshake follows node-tf2 (v4.0.0, MIT, Copyright (c) Alex Corn): an
//! empty `CMsgClientHello` every 5 s until `ClientWelcome`; the backpack is
//! the account's shared object cache of `CSOEconItem`s, which the game
//! coordinator sends after the welcome and keeps current with
//! create, update and destroy messages.
//!
//! ```no_run
//! # async fn run(client: steamwire::SteamClient) -> steamwire::games::Result<()> {
//! use steamwire::games::Event;
//! use steamwire::tf2::Tf2;
//!
//! let mut tf2 = Tf2::connect(&client).await?;
//! loop {
//!     match tf2.next_event().await? {
//!         Event::ItemsLoaded => println!("{} items", tf2.items().map_or(0, |i| i.len())),
//!         Event::ItemAcquired(item) => println!("got item {} (def {})", item.id(), item.def_index()),
//!         _ => {}
//!     }
//! }
//! # }
//! ```
//!
//! Not covered: anything that changes the backpack (crafting, trading,
//! deleting) and the item schema (the Web API's `IEconItems_440` has it).

use crate::games::{sealed, Game, GameCoordinator, CLIENT_HELLO};
use crate::messages::gc::GcPacket;
use crate::protos::tf2::{CMsgClientHello, CsoEconItem};

/// Team Fortress 2's app ID.
pub const APP_ID: u32 = 440;

/// Team Fortress 2, for [`GameCoordinator`].
#[derive(Debug)]
pub struct Tf2Game;

impl sealed::Sealed for Tf2Game {}

impl Game for Tf2Game {
    const APP_ID: u32 = APP_ID;
    const NAME: &'static str = "TF2";
    type Item = CsoEconItem;

    fn item_id(item: &CsoEconItem) -> u64 {
        item.id()
    }

    fn hello() -> GcPacket {
        GcPacket::proto(CLIENT_HELLO, &CMsgClientHello::default())
    }
}

/// A session with Team Fortress 2's game coordinator; its
/// [`items`](GameCoordinator::items) are the backpack.
pub type Tf2 = GameCoordinator<Tf2Game>;
/// What [`Tf2::next_event`] gives.
pub type Tf2Event = crate::games::Event<CsoEconItem>;
