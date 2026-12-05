//! The sessions against a fake game coordinator, under paused time.

// each game's tests use some of the helpers
#![cfg_attr(not(all(feature = "tf2", feature = "dota2")), allow(dead_code, unused_imports))]

use prost::Message;
use tokio::sync::mpsc;

use super::so::{self, CacheSubscribed, ObjectOfMany, SoIdOwner, SubscribedType};
use super::*;
use crate::client::queue::QueueSender;

const ME: SteamId = SteamId::from_u64(76561198000000001);
const OTHER: SteamId = SteamId::from_u64(76561198000000002);

struct Fake<G: Game> {
    session: GameCoordinator<G>,
    gc: QueueSender<GcMessage>,
    sent: mpsc::UnboundedReceiver<GcPacket>,
}

impl<G: Game> Fake<G> {
    fn new(capacity: Option<usize>) -> Self {
        let (gc, subscription) = GcSubscription::fake(G::APP_ID, capacity);
        let (sent_tx, sent) = mpsc::unbounded_channel();
        let session = GameCoordinator::new(Link::Fake { gc: subscription, sent: sent_tx }, ME);
        Self { session, gc, sent }
    }

    fn give(&self, msg_type: u32, body: &impl Message) {
        assert!(self.gc.send(GcMessage::new(G::APP_ID, GcPacket::proto(msg_type, body)), false));
    }

    fn sent_types(&mut self) -> Vec<u32> {
        std::iter::from_fn(|| self.sent.try_recv().ok()).map(|p| p.msg_type).collect()
    }

    /// Greets until welcomed by `welcome`; returns the hellos sent.
    async fn welcome(&mut self, welcome: &so::Welcome) -> Vec<GcPacket> {
        let Self { session, gc, sent } = self;
        let feed = async {
            let mut hellos = vec![sent.recv().await.unwrap(), sent.recv().await.unwrap()];
            assert!(gc.send(GcMessage::new(G::APP_ID, GcPacket::proto(CLIENT_WELCOME, welcome)), false));
            hellos.extend(std::iter::from_fn(|| sent.try_recv().ok()));
            hellos
        };
        let (greeted, hellos) = tokio::join!(session.greet(), feed);
        greeted.unwrap();
        hellos
    }
}

fn soid(owner: SteamId) -> Option<SoIdOwner> {
    Some(SoIdOwner { r#type: Some(1), id: Some(owner.as_u64()) })
}

fn cache(owner: SteamId, items: &[Vec<u8>], tf2_style: bool) -> CacheSubscribed {
    CacheSubscribed {
        owner: tf2_style.then_some(owner.as_u64()),
        owner_soid: (!tf2_style).then(|| soid(owner)).flatten(),
        objects: vec![
            SubscribedType { type_id: Some(ITEM_TYPE), object_data: items.to_vec() },
            SubscribedType { type_id: Some(7), object_data: vec![vec![8, 1]] },
        ],
        version: Some(1),
    }
}

fn single(owner: SteamId, item: Vec<u8>) -> so::SingleObject {
    so::SingleObject {
        owner: Some(owner.as_u64()),
        type_id: Some(ITEM_TYPE),
        object_data: Some(item),
        version: None,
        owner_soid: None,
    }
}

#[cfg(feature = "tf2")]
mod tf2 {
    use super::*;
    use crate::protos::tf2::CsoEconItem;
    use crate::tf2::{Tf2Event, Tf2Game};

    fn item(id: u64, def_index: u32) -> Vec<u8> {
        CsoEconItem { id: Some(id), def_index: Some(def_index), ..Default::default() }.encode_to_vec()
    }

    #[tokio::test(start_paused = true)]
    async fn greets_then_keeps_the_backpack() {
        let mut fake = Fake::<Tf2Game>::new(None);
        let hellos = fake.welcome(&so::Welcome { version: Some(9), ..Default::default() }).await;
        assert!(hellos.len() >= 2);
        assert!(hellos.iter().all(|h| h.msg_type == CLIENT_HELLO && h.is_proto() && h.body.is_empty()));
        assert!(fake.session.has_session());
        assert!(fake.session.items().is_none());

        // someone else's cache changes nothing
        fake.give(so::CACHE_SUBSCRIBED, &cache(OTHER, &[item(9, 1)], true));
        fake.give(so::CACHE_SUBSCRIBED, &cache(ME, &[item(1, 5), item(2, 6)], true));
        assert!(matches!(fake.session.next_event().await.unwrap(), Tf2Event::ItemsLoaded));
        assert_eq!(fake.session.items().unwrap().keys().copied().collect::<Vec<_>>(), [1, 2]);

        fake.give(so::CREATE, &single(ME, item(3, 7)));
        fake.give(so::UPDATE, &single(ME, item(1, 50)));
        fake.give(so::DESTROY, &single(ME, item(2, 0)));
        fake.give(so::CREATE, &single(OTHER, item(4, 7)));
        let multiple = so::MultipleObjects {
            owner: Some(ME.as_u64()),
            modified: vec![ObjectOfMany { type_id: Some(ITEM_TYPE), object_data: Some(item(3, 70)) }],
            ..Default::default()
        };
        fake.give(so::UPDATE_MULTIPLE, &multiple);
        fake.give(5000, &CsoEconItem::default());
        let mut events = Vec::new();
        while let Some(event) = fake.session.try_next_event().unwrap() {
            events.push(match event {
                Tf2Event::ItemAcquired(i) => format!("acquired {} {}", i.id(), i.def_index()),
                Tf2Event::ItemChanged(i) => format!("changed {} {}", i.id(), i.def_index()),
                Tf2Event::ItemRemoved(i) => format!("removed {} {}", i.id(), i.def_index()),
                Tf2Event::Message(m) => format!("message {}", m.msg_type()),
                other => format!("{other:?}"),
            });
        }
        assert_eq!(events, ["acquired 3 7", "changed 1 50", "removed 2 6", "changed 3 70", "message 5000"]);
        let items = fake.session.items().unwrap();
        assert_eq!(items.keys().copied().collect::<Vec<_>>(), [1, 3]);
        assert!(fake.sent_types().is_empty());

        // the game coordinator checks the cache: it is asked for again
        let check = so::SubscriptionCheck { owner: Some(ME.as_u64()), version: Some(2), owner_soid: None };
        fake.give(so::CACHE_SUBSCRIPTION_CHECK, &check);
        assert!(fake.session.try_next_event().unwrap().is_none());
        let refresh = fake.sent.try_recv().unwrap();
        assert_eq!(refresh.msg_type, so::CACHE_SUBSCRIPTION_REFRESH);
        assert_eq!(refresh.decode::<so::OwnerOnly>().unwrap(), so::refresh(ME));

        fake.give(so::CACHE_UNSUBSCRIBED, &so::OwnerOnly { owner: Some(ME.as_u64()), owner_soid: None });
        assert!(matches!(fake.session.next_event().await.unwrap(), Tf2Event::ItemsUnavailable));
        assert!(fake.session.items().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_session_is_greeted_again() {
        let mut fake = Fake::<Tf2Game>::new(None);
        fake.welcome(&so::Welcome::default()).await;
        fake.give(so::CACHE_SUBSCRIBED, &cache(ME, &[item(1, 5)], true));
        assert!(matches!(fake.session.next_event().await.unwrap(), Tf2Event::ItemsLoaded));

        fake.give(CONNECTION_STATUS, &so::ConnectionStatus { status: Some(2) });
        assert!(matches!(fake.session.next_event().await.unwrap(), Tf2Event::ItemsUnavailable));
        assert!(matches!(fake.session.next_event().await.unwrap(), Tf2Event::SessionLost));
        assert!(!fake.session.has_session());

        // waiting for events says hello until welcomed again
        let Fake { session, gc, sent } = &mut fake;
        let feed = async {
            let hello = sent.recv().await.unwrap();
            assert_eq!(hello.msg_type, CLIENT_HELLO);
            gc.send(GcMessage::new(440, GcPacket::proto(CLIENT_WELCOME, &so::Welcome::default())), false);
        };
        let (event, ()) = tokio::join!(session.next_event(), feed);
        assert!(matches!(event.unwrap(), Tf2Event::Welcomed));
        assert!(fake.session.has_session());
    }

    #[tokio::test(start_paused = true)]
    async fn dropped_messages_ask_for_the_items_again() {
        let mut fake = Fake::<Tf2Game>::new(Some(1));
        fake.welcome(&so::Welcome::default()).await;
        fake.give(so::CACHE_SUBSCRIBED, &cache(ME, &[item(1, 5)], true));
        assert!(matches!(fake.session.next_event().await.unwrap(), Tf2Event::ItemsLoaded));
        fake.give(so::CREATE, &single(ME, item(2, 5)));
        fake.give(so::CREATE, &single(ME, item(3, 5)));
        fake.give(so::CREATE, &single(ME, item(4, 5)));
        assert!(matches!(fake.session.next_event().await.unwrap(), Tf2Event::ItemAcquired(_)));
        assert!(matches!(fake.session.next_event().await.unwrap(), Tf2Event::Lagged(2)));
        assert!(matches!(fake.session.next_event().await.unwrap(), Tf2Event::ItemsUnavailable));
        assert_eq!(fake.sent_types(), [so::CACHE_SUBSCRIPTION_REFRESH]);
    }

    #[tokio::test(start_paused = true)]
    async fn gives_up_without_a_welcome() {
        let mut fake = Fake::<Tf2Game>::new(None);
        match fake.session.greet().await {
            Err(e @ Error::NotWelcomed { .. }) => {
                assert!(matches!(&e, Error::NotWelcomed { received } if received.is_empty()));
                assert!(e.to_string().ends_with("(it sent nothing)"));
            }
            other => panic!("{other:?}"),
        }
        // a hello about every 5 s for a minute
        assert!((11..=13).contains(&fake.sent_types().len()));
        drop(fake.gc);
        assert!(matches!(fake.session.next_event().await, Err(Error::Closed)));
    }
}

#[cfg(feature = "dota2")]
mod dota2 {
    use super::*;
    use crate::dota2::{Dota2Event, Dota2Game};
    use crate::protos::dota2::{CMsgClientHello, CMsgClientToGcGetProfileCard, CMsgDotaProfileCard, CsoEconItem};

    #[tokio::test(start_paused = true)]
    async fn welcome_caches_and_profile_cards() {
        let mut fake = Fake::<Dota2Game>::new(None);
        let item = CsoEconItem { id: Some(11), def_index: Some(4000), ..Default::default() }.encode_to_vec();
        let welcome = so::Welcome {
            version: Some(6000),
            outofdate_subscribed_caches: vec![cache(ME, &[item], false)],
            uptodate_subscribed_caches: vec![so::SubscriptionCheck { owner_soid: soid(OTHER), ..Default::default() }],
            ..Default::default()
        };
        let hellos = fake.welcome(&welcome).await;
        let hello: CMsgClientHello = hellos[0].decode().unwrap();
        assert_eq!((hello.client_session_need, hello.engine), (Some(104), Some(1)));
        assert!(matches!(fake.session.next_event().await.unwrap(), Dota2Event::ItemsLoaded));
        assert_eq!(fake.session.items().unwrap()[&11].def_index(), 4000);
        // only someone else's cache was up to date
        assert!(fake.sent_types().is_empty());

        let Fake { session, gc, sent } = &mut fake;
        let feed = async {
            let request = sent.recv().await.unwrap();
            assert_eq!(request.msg_type, 7534);
            assert_eq!(request.decode::<CMsgClientToGcGetProfileCard>().unwrap().account_id, Some(ME.account_id()));
            for account in [OTHER, ME] {
                let card = CMsgDotaProfileCard {
                    account_id: Some(account.account_id()),
                    rank_tier: Some(42),
                    ..Default::default()
                };
                gc.send(GcMessage::new(570, GcPacket::proto(7535, &card)), false);
            }
        };
        let (card, ()) = tokio::join!(session.profile_card(ME), feed);
        assert_eq!(card.unwrap().account_id(), ME.account_id());
        // the other answer is an event
        assert!(matches!(fake.session.try_next_event().unwrap(), Some(Dota2Event::Message(m)) if m.msg_type() == 7535));
    }

    #[tokio::test(start_paused = true)]
    async fn an_up_to_date_cache_is_asked_for() {
        let mut fake = Fake::<Dota2Game>::new(None);
        let welcome = so::Welcome {
            uptodate_subscribed_caches: vec![so::SubscriptionCheck { owner_soid: soid(ME), ..Default::default() }],
            ..Default::default()
        };
        fake.welcome(&welcome).await;
        assert_eq!(fake.sent_types(), [so::CACHE_SUBSCRIPTION_REFRESH]);
        // requests time out
        let fake_session = &mut fake.session;
        assert!(matches!(fake_session.profile_card(OTHER).await, Err(Error::Timeout(7535))));
    }
}

#[cfg(feature = "deadlock")]
mod deadlock {
    use super::*;
    use crate::deadlock::DeadlockGame;
    use crate::protos::deadlock::{
        c_msg_client_to_gc_get_match_history_response::{EResult, Match},
        CMsgClientHello, CMsgClientToGcGetMatchHistory, CMsgClientToGcGetMatchHistoryResponse,
    };

    #[tokio::test(start_paused = true)]
    async fn match_history() {
        let mut fake = Fake::<DeadlockGame>::new(None);
        let hellos = fake.welcome(&so::Welcome::default()).await;
        let hello: CMsgClientHello = hellos[0].decode().unwrap();
        assert_eq!((hello.client_session_need, hello.client_launcher, hello.engine), (Some(104), Some(0), Some(1)));

        for (result, ok) in [(EResult::KEResultSuccess, true), (EResult::KEResultRateLimited, false)] {
            let Fake { session, gc, sent } = &mut fake;
            let feed = async {
                let request = sent.recv().await.unwrap();
                assert_eq!(request.msg_type, 9112);
                let request: CMsgClientToGcGetMatchHistory = request.decode().unwrap();
                assert_eq!((request.account_id, request.continue_cursor), (Some(ME.account_id()), Some(7)));
                let answer = CMsgClientToGcGetMatchHistoryResponse {
                    result: Some(result as i32),
                    continue_cursor: Some(6),
                    matches: vec![Match { match_id: Some(123), hero_id: Some(15), ..Default::default() }],
                };
                gc.send(GcMessage::new(1422450, GcPacket::proto(9113, &answer)), false);
            };
            let (history, ()) = tokio::join!(session.match_history(ME, Some(7)), feed);
            match history {
                Ok(history) => {
                    assert!(ok);
                    assert_eq!(history.matches[0].match_id(), 123);
                }
                Err(Error::Refused(code)) => assert!(!ok && code == EResult::KEResultRateLimited as i32),
                Err(e) => panic!("{e}"),
            }
        }
    }
}

#[cfg(feature = "tf2")]
mod connect {
    use bytes::Bytes;

    use super::*;
    use crate::client::testing::Loopback;
    use crate::tf2::Tf2;
    use crate::Packet;

    #[tokio::test(start_paused = true)]
    async fn plays_the_game_then_greets_until_welcomed() {
        let steam = Loopback::new();
        assert!(matches!(Tf2::connect(&steam.client).await, Err(Error::NotLoggedOn)));

        let mut steam = Loopback::logged_on(ME);
        let client = steam.client.clone();
        let steam_side = async {
            let mut played = Vec::new();
            let to_gc = loop {
                let packet: Packet = steam.sent().await;
                if packet.emsg == EMsg::ClientGamesPlayed {
                    let body: CMsgClientGamesPlayed = packet.decode().unwrap();
                    played.extend(body.games_played.iter().map(|g| g.game_id()));
                } else if packet.emsg == EMsg::ClientToGC {
                    break packet.decode::<crate::protos::steam::CMsgGcClient>().unwrap();
                }
            };
            assert_eq!(played, [440]);
            let hello = GcPacket::parse(to_gc.msgtype(), Bytes::from(to_gc.payload.unwrap_or_default())).unwrap();
            assert_eq!((to_gc.appid, hello.msg_type), (Some(440), CLIENT_HELLO));
            steam.receive_gc(440, &GcPacket::proto(CLIENT_WELCOME, &so::Welcome::default()));
            steam.receive_gc(440, &GcPacket::proto(so::CACHE_SUBSCRIBED, &cache(ME, &[], true)));
        };
        let (tf2, ()) = tokio::join!(Tf2::connect(&client), steam_side);
        let mut tf2 = tf2.unwrap();
        assert!(tf2.has_session());
        assert!(matches!(tf2.next_event().await.unwrap(), Event::ItemsLoaded));
        assert!(tf2.items().unwrap().is_empty());
    }
}
