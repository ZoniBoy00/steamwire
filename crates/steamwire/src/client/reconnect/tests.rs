use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};

use tokio::sync::mpsc;

use super::*;
use crate::client::testing::Loopback;
use crate::messages::ProtoMsg;
use crate::net::{CmServer, ProtocolType};
use crate::protos::steam::{CMsgClientAccountInfo, CMsgClientLogonResponse};
use crate::types::SteamId;

const STEAM_ID: u64 = 76561197960265729;

/// Connects to loopbacks, handed to the test as "servers"; the first
/// `failures` attempts fail.
fn connector(failures: u32) -> (Connect, mpsc::UnboundedReceiver<Loopback>, Arc<AtomicU32>) {
    let (servers_tx, servers) = mpsc::unbounded_channel();
    let attempts = Arc::new(AtomicU32::new(0));
    let count = attempts.clone();
    let connect: Connect = Arc::new(move || {
        let servers_tx = servers_tx.clone();
        let attempt = count.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if attempt < failures {
                return Err(Error::Io(std::io::Error::other("connection refused")));
            }
            let mut server = Loopback::new();
            let events = server.take_events();
            let client = server.client.clone();
            let _ = servers_tx.send(server);
            Ok((client, events))
        })
    });
    (connect, servers, attempts)
}

/// A logon that returns the scripted results in order, then succeeds.
fn scripted(results: Vec<Result<()>>) -> impl Fn(SteamClient) -> BoxFuture<Result<()>> + Send + Sync + 'static {
    let results = Arc::new(Mutex::new(VecDeque::from(results)));
    move |_client| {
        let result = results.lock().unwrap().pop_front().unwrap_or(Ok(()));
        Box::pin(async move { result })
    }
}

fn policy() -> ReconnectPolicy {
    ReconnectPolicy::default().with_delays(Duration::from_secs(5), Duration::from_secs(20))
}

async fn next(bot: &mut ReconnectingClient) -> ReconnectEvent {
    tokio::time::timeout(Duration::from_secs(3600), bot.recv()).await.expect("an event in time").expect("not ended")
}

fn logged_off(result: EResult) -> ProtoMsg<CMsgClientLoggedOff> {
    ProtoMsg::new(EMsg::ClientLoggedOff, CMsgClientLoggedOff { eresult: Some(result.0) })
}

#[tokio::test(start_paused = true)]
async fn logs_on_and_passes_messages_on() {
    let (connect, mut servers, _) = connector(0);
    let mut bot = ReconnectingClient::start_with(connect, None, policy(), scripted(vec![]));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::LoggedOn(_)));
    assert!(bot.client().is_some());

    let server = servers.recv().await.unwrap();
    server.receive_proto(ProtoMsg::new(EMsg::ClientAccountInfo, CMsgClientAccountInfo::default()));
    match next(&mut bot).await {
        ReconnectEvent::Message(packet) => assert_eq!(packet.emsg, EMsg::ClientAccountInfo),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn logs_on_with_the_real_handler() {
    let (connect, mut servers, _) = connector(0);
    let mut bot = ReconnectingClient::start_with(connect, None, policy(), |client: SteamClient| async move {
        client.log_on_anonymous().await
    });
    let mut server = servers.recv().await.unwrap();
    server.sent_of(EMsg::ClientLogon).await;
    let mut response = ProtoMsg::new(
        EMsg::ClientLogOnResponse,
        CMsgClientLogonResponse { eresult: Some(EResult::OK.0), ..Default::default() },
    );
    response.header.steamid = Some(STEAM_ID);
    server.receive_proto(response);
    match next(&mut bot).await {
        ReconnectEvent::LoggedOn(client) => assert_eq!(client.steam_id(), Some(SteamId::from(STEAM_ID))),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn reconnects_after_the_connection_drops() {
    let (connect, mut servers, attempts) = connector(0);
    let mut bot = ReconnectingClient::start_with(connect, None, policy(), scripted(vec![]));
    let ReconnectEvent::LoggedOn(first) = next(&mut bot).await else { panic!() };
    let mut server = servers.recv().await.unwrap();

    let since = Instant::now();
    server.close();
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Disconnected));
    assert!(bot.client().is_none());
    match next(&mut bot).await {
        ReconnectEvent::Retrying { attempt: 0, delay, error: None } => assert_eq!(delay, Duration::from_secs(5)),
        other => panic!("{other:?}"),
    }
    let ReconnectEvent::LoggedOn(second) = next(&mut bot).await else { panic!() };
    assert!(since.elapsed() >= Duration::from_secs(5));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(!Arc::ptr_eq(&first.inner, &second.inner));
    assert!(Arc::ptr_eq(&bot.client().unwrap().inner, &second.inner));
}

#[tokio::test(start_paused = true)]
async fn a_dropped_server_is_tried_last() {
    let (connect, mut servers, _) = connector(0);
    let mut bot = ReconnectingClient::start_with(connect, None, policy(), scripted(vec![]));
    let ReconnectEvent::LoggedOn(client) = next(&mut bot).await else { panic!() };
    let other = CmServer::tcp("127.0.0.2:27017");
    let list = client.server_list().clone();
    list.replace(vec![client.server().clone(), other.clone()], false, None);
    assert_eq!(list.next_server(ProtocolType::Tcp).as_ref(), Some(client.server()));

    servers.recv().await.unwrap().close();
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Disconnected));
    assert_eq!(list.next_server(ProtocolType::Tcp), Some(other));
}

#[tokio::test(start_paused = true)]
async fn waits_longer_after_each_failure() {
    let (connect, _servers, _) = connector(4);
    let mut bot = ReconnectingClient::start_with(connect, None, policy(), scripted(vec![]));
    for (attempt, seconds) in [(1, 5), (2, 10), (3, 20), (4, 20)] {
        match next(&mut bot).await {
            ReconnectEvent::Retrying { attempt: a, delay, error: Some(Error::Io(_)) } => {
                assert_eq!((a, delay), (attempt, Duration::from_secs(seconds)));
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(matches!(next(&mut bot).await, ReconnectEvent::LoggedOn(_)));
}

#[tokio::test(start_paused = true)]
async fn a_stable_session_starts_the_waits_over() {
    let (connect, mut servers, _) = connector(1);
    let mut bot = ReconnectingClient::start_with(connect, None, policy(), scripted(vec![]));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Retrying { attempt: 1, .. }));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::LoggedOn(_)));

    // A short session keeps the doubled wait
    servers.recv().await.unwrap().close();
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Disconnected));
    match next(&mut bot).await {
        ReconnectEvent::Retrying { attempt: 1, delay, .. } => assert_eq!(delay, Duration::from_secs(10)),
        other => panic!("{other:?}"),
    }
    assert!(matches!(next(&mut bot).await, ReconnectEvent::LoggedOn(_)));

    // A long one starts over
    tokio::time::sleep(Duration::from_secs(61)).await;
    servers.recv().await.unwrap().close();
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Disconnected));
    match next(&mut bot).await {
        ReconnectEvent::Retrying { attempt: 0, delay, .. } => assert_eq!(delay, Duration::from_secs(5)),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_rejected_logon_stops() {
    let (connect, servers, attempts) = connector(0);
    let mut bot = ReconnectingClient::start_with(
        connect,
        None,
        policy(),
        scripted(vec![Err(Error::Steam(EResult::AccessDenied))]),
    );
    match next(&mut bot).await {
        ReconnectEvent::Stopped(StopReason::LogOnFailed(e)) => assert_eq!(e.result(), Some(EResult::AccessDenied)),
        other => panic!("{other:?}"),
    }
    assert!(bot.recv().await.is_none());
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    drop(servers);
}

#[tokio::test(start_paused = true)]
async fn a_busy_logon_is_retried() {
    let (connect, _servers, _) = connector(0);
    let results = vec![Err(Error::Steam(EResult::ServiceUnavailable)), Err(Error::Steam(EResult::TryAnotherCM))];
    let mut bot = ReconnectingClient::start_with(connect, None, policy(), scripted(results));
    for attempt in [1, 2] {
        match next(&mut bot).await {
            ReconnectEvent::Retrying { attempt: a, error: Some(e), .. } => {
                assert_eq!(a, attempt);
                assert!(is_transient(&e));
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(matches!(next(&mut bot).await, ReconnectEvent::LoggedOn(_)));
}

#[tokio::test(start_paused = true)]
async fn logged_on_elsewhere_stops() {
    let (connect, mut servers, attempts) = connector(0);
    let mut bot = ReconnectingClient::start_with(connect, None, policy(), scripted(vec![]));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::LoggedOn(_)));
    let server = servers.recv().await.unwrap();
    server.receive_proto(logged_off(EResult::LoggedInElsewhere));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Message(p) if p.emsg == EMsg::ClientLoggedOff));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Stopped(StopReason::LoggedOff(EResult::LoggedInElsewhere))));
    assert!(bot.recv().await.is_none());
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn a_logoff_for_steams_trouble_relogs() {
    let (connect, mut servers, _) = connector(0);
    let mut bot = ReconnectingClient::start_with(connect, None, policy(), scripted(vec![]));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::LoggedOn(_)));
    servers.recv().await.unwrap().receive_proto(logged_off(EResult::ServiceUnavailable));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Message(_)));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Disconnected));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Retrying { attempt: 0, error: None, .. }));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::LoggedOn(_)));
}

#[tokio::test(start_paused = true)]
async fn stop_logs_off() {
    let (connect, mut servers, attempts) = connector(0);
    let mut bot = ReconnectingClient::start_with(connect, None, policy(), scripted(vec![]));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::LoggedOn(_)));
    let mut server = servers.recv().await.unwrap();
    bot.stop();
    server.sent_of(EMsg::ClientLogOff).await;
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Stopped(StopReason::Requested)));
    assert!(bot.recv().await.is_none());
    assert!(bot.client().is_none());
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn stop_while_waiting_ends_the_wait() {
    let (connect, _servers, attempts) = connector(u32::MAX);
    let mut bot = ReconnectingClient::start_with(connect, None, policy(), scripted(vec![]));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Retrying { attempt: 1, .. }));
    bot.stop();
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Stopped(StopReason::Requested)));
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn dropping_it_logs_off() {
    let (connect, mut servers, _) = connector(0);
    let mut bot = ReconnectingClient::start_with(connect, None, policy(), scripted(vec![]));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::LoggedOn(_)));
    let mut server = servers.recv().await.unwrap();
    drop(bot);
    server.sent_of(EMsg::ClientLogOff).await;
}

#[tokio::test(start_paused = true)]
async fn logging_off_through_the_client_stops() {
    let (connect, mut servers, _) = connector(0);
    let mut bot = ReconnectingClient::start_with(connect, None, policy(), scripted(vec![]));
    let ReconnectEvent::LoggedOn(client) = next(&mut bot).await else { panic!() };
    client.log_off().unwrap();
    servers.recv().await.unwrap().close();
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Stopped(StopReason::Requested)));
}

#[tokio::test(start_paused = true)]
async fn gives_up_after_max_attempts() {
    let (connect, _servers, attempts) = connector(u32::MAX);
    let mut bot = ReconnectingClient::start_with(connect, None, policy().with_max_attempts(3), scripted(vec![]));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Retrying { attempt: 1, .. }));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::Retrying { attempt: 2, .. }));
    assert!(matches!(
        next(&mut bot).await,
        ReconnectEvent::Stopped(StopReason::GaveUp { last_error: Some(Error::Io(_)) })
    ));
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
}

#[tokio::test(start_paused = true)]
async fn a_full_queue_still_stops_on_a_logon_elsewhere() {
    let (connect, mut servers, attempts) = connector(0);
    let mut bot = ReconnectingClient::start_with(connect, Some(1), policy(), scripted(vec![]));
    assert!(matches!(next(&mut bot).await, ReconnectEvent::LoggedOn(_)));
    let server = servers.recv().await.unwrap();
    // nothing is read meanwhile: the messages overflow both queues
    for _ in 0..5 {
        server.receive_proto(ProtoMsg::new(EMsg::ClientAccountInfo, CMsgClientAccountInfo::default()));
    }
    server.receive_proto(logged_off(EResult::LoggedInElsewhere));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(bot.len() <= 4, "{}", bot.len());

    let mut seen = Vec::new();
    while let Some(event) = bot.recv().await {
        seen.push(match event {
            ReconnectEvent::Message(p) => format!("{:?}", p.emsg),
            ReconnectEvent::Lagged(n) => format!("lagged {n}"),
            ReconnectEvent::Stopped(StopReason::LoggedOff(result)) => format!("stopped {result:?}"),
            other => panic!("{other:?}"),
        });
    }
    assert_eq!(seen.first().map(String::as_str), Some("EMsg::ClientAccountInfo"));
    assert!(seen.iter().any(|s| s.starts_with("lagged")), "{seen:?}");
    assert_eq!(&seen[seen.len() - 2..], ["EMsg::ClientLoggedOff", "stopped EResult::LoggedInElsewhere"]);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}

#[test]
fn transient_errors() {
    assert!(is_transient(&Error::Timeout));
    assert!(is_transient(&Error::NotConnected));
    assert!(is_transient(&Error::Steam(EResult::TryAnotherCM)));
    assert!(!is_transient(&Error::Steam(EResult::InvalidPassword)));
    assert!(!is_transient(&Error::Steam(EResult::AccessDenied)));
    assert!(!is_transient(&Error::Other("bad config".into())));
}
