//! Sessions with the game coordinators of Team Fortress 2, Dota 2 and
//! Deadlock (the `tf2`, `dota2` and `deadlock` features): the shared part of
//! [`crate::tf2::Tf2`], [`crate::dota2::Dota2`] and
//! [`crate::deadlock::Deadlock`]. Not in SteamKit2, which leaves the game
//! coordinators to the generic [`SteamClient::call_gc`] and
//! [`SteamClient::subscribe_gc`] that these are built on.
//!
//! A [`GameCoordinator`] plays the game, says hello until the game
//! coordinator welcomes the account, and greets it again whenever it says the
//! session is gone. It keeps the account's items from the game coordinator's
//! shared object cache (`CSOEconItem`, type 1) while the copy is known to be
//! current: [`items`](GameCoordinator::items) is `None` from
//! [`Event::ItemsUnavailable`] until [`Event::ItemsLoaded`]. Everything else
//! the game coordinator sends comes out as [`Event::Message`], to decode with
//! the game's [`protos`](crate::protos).
//!
//! Nothing runs in the background: messages are read by requests and by
//! [`next_event`](GameCoordinator::next_event). Connecting plays the game on
//! the account until the games played change or it logs off.
//!
//! The handshake of each game follows a client that does it in practice (the
//! game's module says which), and the shared object cache messages follow
//! node-tf2 and node-globaloffensive. Tested offline against a fake game
//! coordinator; not yet run against Steam.

mod so;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::marker::PhantomData;
use std::time::Duration;

use prost::Message;
use tokio::time::{sleep_until, Instant};

use crate::client::queue::Item;
use crate::enums::EMsg;
use crate::handlers::game_coordinator::{GcMessage, GcSubscription};
use crate::messages::gc::GcPacket;
use crate::protos::steam::{c_msg_client_games_played::GamePlayed, CMsgClientGamesPlayed};
use crate::{ProtoMsg, SteamClient, SteamId};

use so::{CacheSubscribed, Owned};

/// How long [`GameCoordinator::connect`] (and a request while the session is
/// gone) waits for the welcome.
pub const GREET_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a request waits for its answer by default.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// The time between two hellos, as node-tf2 (5 s).
pub const HELLO_INTERVAL: Duration = Duration::from_secs(5);
/// The first hello waits this long after playing the game: Steam has just
/// been told (node-dota2 waits 1 s).
const FIRST_HELLO: Duration = Duration::from_secs(1);
/// Events kept for [`GameCoordinator::next_event`]; past this, newer ones
/// are dropped and counted in an [`Event::Lagged`].
pub const EVENT_CAPACITY: usize = 256;

const CLIENT_WELCOME: u32 = 4004;
/// `k_EMsgGCClientHello`, for the games' hellos.
pub(crate) const CLIENT_HELLO: u32 = 4006;
const CONNECTION_STATUS: u32 = 4009;
/// `GCConnectionStatus_HAVE_SESSION`.
const HAVE_SESSION: i32 = 0;
/// The shared object type of econ items (`CSOEconItem`).
const ITEM_TYPE: i32 = 1;

pub(crate) mod sealed {
    pub trait Sealed {}
}

/// A game with a [`GameCoordinator`] client: [`crate::tf2::Tf2Game`],
/// [`crate::dota2::Dota2Game`], [`crate::deadlock::DeadlockGame`].
pub trait Game: sealed::Sealed + fmt::Debug + Send + Sync + 'static {
    /// The game's app ID.
    const APP_ID: u32;
    /// The game's name, for messages.
    const NAME: &'static str;
    /// The game's `CSOEconItem`.
    type Item: Message + Default + Clone + PartialEq + Send + Sync + 'static;
    /// An item's ID.
    fn item_id(item: &Self::Item) -> u64;
    /// The hello (`k_EMsgGCClientHello` with the game's `CMsgClientHello`).
    fn hello() -> GcPacket;
}

/// What went wrong in a [`GameCoordinator`] session.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Sending to Steam failed.
    #[error(transparent)]
    Client(#[from] crate::Error),
    /// [`GameCoordinator::connect`] needs a logged-on client.
    #[error("the client isn't logged on")]
    NotLoggedOn,
    /// The client disconnected: the session is over.
    #[error("the client disconnected")]
    Closed,
    /// The game coordinator didn't welcome the account in time: the types of
    /// the messages it sent meanwhile, if any (none at all usually means
    /// Steam didn't pass the hello on, as for an account without the game).
    #[error("the game coordinator didn't welcome the account in time (it sent {})", describe_types(.received))]
    NotWelcomed {
        /// The message types received while greeting, in order.
        received: Vec<u32>,
    },
    /// The game coordinator didn't answer in time: the message type waited
    /// for.
    #[error("the game coordinator didn't answer (message {0}) in time")]
    Timeout(u32),
    /// The game coordinator answered that the request failed: its result.
    #[error("the game coordinator refused the request (result {0})")]
    Refused(i32),
    /// A message of the game coordinator couldn't be decoded.
    #[error("undecodable message from the game coordinator: {0}")]
    Decode(#[from] prost::DecodeError),
}

/// A `Result` with [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// What happened in a session, from [`GameCoordinator::next_event`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Event<I> {
    /// The game coordinator welcomed the account again, after the session
    /// was lost (the first welcome is [`GameCoordinator::connect`]'s).
    Welcomed,
    /// The game coordinator said it has no session for the account; it is
    /// greeted again.
    SessionLost,
    /// The items are current: [`GameCoordinator::items`] has them.
    ItemsLoaded,
    /// The items may no longer be current, until the next
    /// [`ItemsLoaded`](Self::ItemsLoaded).
    ItemsUnavailable,
    /// An item came into the inventory.
    ItemAcquired(I),
    /// An item changed: how it is now.
    ItemChanged(I),
    /// An item left the inventory.
    ItemRemoved(I),
    /// A message nothing else took.
    Message(GcMessage),
    /// This many messages or events were dropped, unread. The items are
    /// asked for again.
    Lagged(u64),
}

/// Where the GC messages go and come from: the client, or a test's channels.
#[derive(Debug)]
enum Link {
    Client {
        client: SteamClient,
        gc: GcSubscription,
    },
    #[cfg(test)]
    Fake {
        gc: GcSubscription,
        sent: tokio::sync::mpsc::UnboundedSender<GcPacket>,
    },
}

impl Link {
    fn gc(&mut self) -> &mut GcSubscription {
        match self {
            Link::Client { gc, .. } => gc,
            #[cfg(test)]
            Link::Fake { gc, .. } => gc,
        }
    }

    fn send(&self, app_id: u32, packet: GcPacket) -> Result<()> {
        match self {
            Link::Client { client, .. } => Ok(client.send_gc(app_id, &packet)?),
            #[cfg(test)]
            Link::Fake { sent, .. } => sent.send(packet).map_err(|_| Error::Closed),
        }
    }
}

/// A session with a game's coordinator over a logged-on [`SteamClient`]:
/// greets it, keeps the account's items, sends requests and passes on what
/// else it says as [events](Self::next_event). See the [module](self).
pub struct GameCoordinator<G: Game> {
    link: Link,
    account: SteamId,
    have_session: bool,
    welcomed_before: bool,
    next_hello: Instant,
    timeout: Duration,
    items: Option<BTreeMap<u64, G::Item>>,
    events: VecDeque<Event<G::Item>>,
    dropped: u64,
    /// What came while there was no session, for [`Error::NotWelcomed`].
    received_unwelcomed: Vec<u32>,
    game: PhantomData<G>,
}

impl<G: Game> fmt::Debug for GameCoordinator<G> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GameCoordinator")
            .field("game", &G::NAME)
            .field("account", &self.account)
            .field("have_session", &self.have_session)
            .field("items", &self.items.as_ref().map(BTreeMap::len))
            .field("events", &self.events.len())
            .finish()
    }
}

impl<G: Game> GameCoordinator<G> {
    /// Plays the game on `client`'s account and greets the game coordinator
    /// until it welcomes the account, for up to [`GREET_TIMEOUT`].
    pub async fn connect(client: &SteamClient) -> Result<Self> {
        let account = client.steam_id().ok_or(Error::NotLoggedOn)?;
        let gc = client.subscribe_gc(G::APP_ID);
        client.send(ProtoMsg::new(
            EMsg::ClientGamesPlayed,
            CMsgClientGamesPlayed {
                games_played: vec![GamePlayed { game_id: Some(u64::from(G::APP_ID)), ..Default::default() }],
                ..Default::default()
            },
        ))?;
        let mut session = Self::new(Link::Client { client: client.clone(), gc }, account);
        session.greet().await?;
        Ok(session)
    }

    fn new(link: Link, account: SteamId) -> Self {
        Self {
            link,
            account,
            have_session: false,
            welcomed_before: false,
            next_hello: Instant::now() + FIRST_HELLO,
            timeout: REQUEST_TIMEOUT,
            items: None,
            events: VecDeque::new(),
            dropped: 0,
            received_unwelcomed: Vec::new(),
            game: PhantomData,
        }
    }

    /// Requests wait `timeout` for their answer instead of
    /// [`REQUEST_TIMEOUT`].
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The account.
    pub fn account(&self) -> SteamId {
        self.account
    }

    /// Whether the game coordinator has a session for the account now.
    pub fn has_session(&self) -> bool {
        self.have_session
    }

    /// The account's items, by ID, while the copy is current; `None` until
    /// the game coordinator sent them, and after anything said they may have
    /// changed unseen.
    pub fn items(&self) -> Option<&BTreeMap<u64, G::Item>> {
        self.items.as_ref()
    }

    /// Sends `packet` to the game coordinator, as it is.
    pub fn send(&self, packet: GcPacket) -> Result<()> {
        self.link.send(G::APP_ID, packet)
    }

    /// The next event, reading the game coordinator's messages (and greeting
    /// it while there is no session) until there is one.
    pub async fn next_event(&mut self) -> Result<Event<G::Item>> {
        loop {
            if let Some(event) = self.pop_event() {
                return Ok(event);
            }
            self.step(None).await?;
        }
    }

    /// The next event if one waits, reading the messages that already came;
    /// `None` otherwise.
    pub fn try_next_event(&mut self) -> Result<Option<Event<G::Item>>> {
        loop {
            if let Some(event) = self.pop_event() {
                return Ok(Some(event));
            }
            match self.link.gc().try_recv_item() {
                None => return Ok(None),
                Some(None) => return Err(Error::Closed),
                Some(Some(item)) => self.take(item)?,
            }
        }
    }

    fn pop_event(&mut self) -> Option<Event<G::Item>> {
        if self.dropped > 0 {
            return Some(Event::Lagged(std::mem::take(&mut self.dropped)));
        }
        self.events.pop_front()
    }

    fn push(&mut self, event: Event<G::Item>) {
        if self.events.len() >= EVENT_CAPACITY {
            self.dropped += 1;
        } else {
            self.events.push_back(event);
        }
    }

    /// Reads one message, or sends a hello when it's time, waiting until
    /// `deadline` at most.
    async fn step(&mut self, deadline: Option<Instant>) -> Result<()> {
        let wake = match (self.have_session, deadline) {
            (false, Some(deadline)) => Some(self.next_hello.min(deadline)),
            (false, None) => Some(self.next_hello),
            (true, deadline) => deadline,
        };
        let item = match wake {
            Some(wake) => {
                tokio::select! {
                    item = self.link.gc().recv_item() => Some(item),
                    () = sleep_until(wake) => None,
                }
            }
            None => Some(self.link.gc().recv_item().await),
        };
        match item {
            Some(Some(item)) => self.take(item),
            Some(None) => Err(Error::Closed),
            None => {
                if !self.have_session && Instant::now() >= self.next_hello {
                    tracing::debug!("{}: hello", G::NAME);
                    self.send(G::hello())?;
                    self.next_hello = Instant::now() + HELLO_INTERVAL;
                }
                Ok(())
            }
        }
    }

    /// Greets the game coordinator until it welcomes the account.
    async fn greet(&mut self) -> Result<()> {
        let deadline = Instant::now() + GREET_TIMEOUT;
        self.received_unwelcomed.clear();
        while !self.have_session {
            if Instant::now() >= deadline {
                return Err(Error::NotWelcomed { received: std::mem::take(&mut self.received_unwelcomed) });
            }
            self.step(Some(deadline)).await?;
        }
        Ok(())
    }

    /// Sends `packet` (greeting the game coordinator first if there is no
    /// session) and waits for its message of type `answer` that `is_answer`
    /// accepts, for up to [`REQUEST_TIMEOUT`]; what comes meanwhile becomes
    /// events. For the requests the game's module has no method for.
    pub async fn request(
        &mut self,
        packet: GcPacket,
        answer: u32,
        is_answer: impl Fn(&GcMessage) -> bool,
    ) -> Result<GcMessage> {
        if !self.have_session {
            self.greet().await?;
        }
        self.send(packet)?;
        let deadline = Instant::now() + self.timeout;
        loop {
            // the answer is looked for among the events the message made
            let before = self.events.len();
            if Instant::now() >= deadline {
                return Err(Error::Timeout(answer));
            }
            self.step(Some(deadline)).await?;
            let found = self.events.iter().skip(before).position(|e| match e {
                Event::Message(m) => m.msg_type() == answer && is_answer(m),
                _ => false,
            });
            if let Some(i) = found {
                match self.events.remove(before + i) {
                    Some(Event::Message(message)) => return Ok(message),
                    _ => unreachable!("found a message"),
                }
            }
        }
    }

    fn take(&mut self, item: Item<GcMessage>) -> Result<()> {
        match item {
            Item::Value(message) => self.handle(message),
            Item::Lagged(n) => {
                self.push(Event::Lagged(n));
                self.items_unavailable();
                if self.have_session {
                    self.refresh()?;
                }
                Ok(())
            }
        }
    }

    fn items_unavailable(&mut self) {
        if self.items.take().is_some() {
            self.push(Event::ItemsUnavailable);
        }
    }

    /// Asks for the account's cache again (`CacheSubscriptionRefresh`).
    fn refresh(&self) -> Result<()> {
        self.send(GcPacket::proto(so::CACHE_SUBSCRIPTION_REFRESH, &so::refresh(self.account)))
    }

    fn handle(&mut self, message: GcMessage) -> Result<()> {
        let owner = self.account;
        if !self.have_session && self.received_unwelcomed.len() < 64 {
            self.received_unwelcomed.push(message.msg_type());
        }
        match message.msg_type() {
            CLIENT_WELCOME => {
                // TF2's welcome has a string where the Source 2 games' have caches: read what can be
                let welcome: so::Welcome = message.packet.decode().unwrap_or_default();
                self.have_session = true;
                if std::mem::replace(&mut self.welcomed_before, true) {
                    self.push(Event::Welcomed);
                }
                tracing::debug!("{}: welcomed (version {:?})", G::NAME, welcome.version);
                for cache in &welcome.outofdate_subscribed_caches {
                    self.subscribed(cache);
                }
                if welcome.uptodate_subscribed_caches.iter().any(|c| c.is_of(owner)) {
                    // the game coordinator thinks the client has it; it has nothing
                    self.refresh()?;
                }
            }
            CONNECTION_STATUS => {
                let status: so::ConnectionStatus = message.packet.decode()?;
                if status.status.unwrap_or(HAVE_SESSION) != HAVE_SESSION && self.have_session {
                    tracing::debug!("{}: session lost ({:?})", G::NAME, status.status);
                    self.have_session = false;
                    self.next_hello = Instant::now();
                    self.items_unavailable();
                    self.push(Event::SessionLost);
                }
            }
            so::CACHE_SUBSCRIBED => {
                let cache: CacheSubscribed = message.packet.decode()?;
                self.subscribed(&cache);
            }
            so::CACHE_UNSUBSCRIBED => {
                let cache: so::OwnerOnly = message.packet.decode()?;
                if cache.is_of(owner) {
                    self.items_unavailable();
                }
            }
            so::CACHE_SUBSCRIPTION_CHECK => {
                let check: so::SubscriptionCheck = message.packet.decode()?;
                if check.is_of(owner) {
                    self.refresh()?;
                }
            }
            kind @ (so::CREATE | so::UPDATE | so::DESTROY) => {
                let object: so::SingleObject = message.packet.decode()?;
                if object.is_of(owner) && object.type_id == Some(ITEM_TYPE) {
                    self.object(kind, object.object_data.as_deref().unwrap_or_default());
                }
            }
            so::UPDATE_MULTIPLE => {
                let objects: so::MultipleObjects = message.packet.decode()?;
                if objects.is_of(owner) {
                    let lists = [
                        (so::UPDATE, &objects.modified),
                        (so::CREATE, &objects.added),
                        (so::DESTROY, &objects.removed),
                    ];
                    for (kind, list) in lists {
                        for object in list.iter().filter(|o| o.type_id == Some(ITEM_TYPE)) {
                            self.object(kind, object.object_data.as_deref().unwrap_or_default());
                        }
                    }
                }
            }
            _ => self.push(Event::Message(message)),
        }
        Ok(())
    }

    /// The account's whole cache: its items replace the copy.
    fn subscribed(&mut self, cache: &CacheSubscribed) {
        if !cache.is_of(self.account) {
            return;
        }
        let objects = cache.objects.iter().filter(|t| t.type_id == Some(ITEM_TYPE)).flat_map(|t| &t.object_data);
        let mut items = BTreeMap::new();
        for data in objects {
            match G::Item::decode(&data[..]) {
                Ok(item) => {
                    items.insert(G::item_id(&item), item);
                }
                Err(e) => {
                    tracing::warn!("{}: an item of the cache couldn't be read: {e}", G::NAME);
                    self.items_unavailable();
                    return;
                }
            }
        }
        self.items = Some(items);
        self.push(Event::ItemsLoaded);
    }

    /// An item created, updated or destroyed, applied to a current copy.
    fn object(&mut self, kind: u32, data: &[u8]) {
        let Some(items) = self.items.as_mut() else { return };
        let item = match G::Item::decode(data) {
            Ok(item) => item,
            Err(e) => {
                tracing::warn!("{}: an item couldn't be read: {e}", G::NAME);
                self.items_unavailable();
                return;
            }
        };
        let id = G::item_id(&item);
        let event = match kind {
            so::DESTROY => match items.remove(&id) {
                Some(old) => Event::ItemRemoved(old),
                None => return,
            },
            _ => match items.insert(id, item.clone()) {
                Some(_) if kind == so::UPDATE => Event::ItemChanged(item),
                Some(_) => return,
                None => Event::ItemAcquired(item),
            },
        };
        self.push(event);
    }
}

/// `[4009, 4007]`, or `nothing`.
fn describe_types(types: &[u32]) -> String {
    if types.is_empty() {
        "nothing".into()
    } else {
        format!("messages {types:?}")
    }
}
