//! A client that connects and logs on again when the connection drops: the
//! loop a long-running bot needs, which SteamKit2 leaves to the application.
//!
//! The rules follow node-steam-user's `autoRelogin`: a logoff by Steam is
//! retried only for the results that mean Steam itself had trouble
//! (`Fail`, `NoConnection`, `ServiceUnavailable`, `TryAnotherCM`), so an
//! account logged on elsewhere (`LoggedInElsewhere`, `LogonSessionReplaced`)
//! isn't kicked back and forth. A failed logon is retried only for errors
//! that may pass ([`is_transient`]); a rejected token or password stops it.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

use super::queue::{self, Item, QueueReceiver, QueueSender};
use super::{Config, Event, Events, SteamClient};
use crate::enums::{EMsg, EResult};
use crate::error::{Error, Result};
use crate::messages::Packet;
use crate::protos::steam::CMsgClientLoggedOff;

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
type Connect = Arc<dyn Fn() -> BoxFuture<Result<(SteamClient, Events)>> + Send + Sync>;
type LogOn = Arc<dyn Fn(SteamClient) -> BoxFuture<Result<()>> + Send + Sync>;

/// How [`ReconnectingClient`] waits between attempts, and when it gives up.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ReconnectPolicy {
    /// The wait before the first retry; it doubles after each failed attempt.
    pub first_delay: Duration,
    /// The longest wait between attempts.
    pub max_delay: Duration,
    /// A session that stayed logged on this long starts the waits from
    /// `first_delay` again; a shorter one keeps doubling them, so a flapping
    /// connection doesn't retry every few seconds.
    pub stable_after: Duration,
    /// Gives up after this many attempts in a row that didn't log on
    /// ([`StopReason::GaveUp`]). `None` retries forever.
    pub max_attempts: Option<u32>,
    /// Whether a failed logon is worth retrying. [`is_transient`] by default.
    pub retry_log_on: fn(&Error) -> bool,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            first_delay: Duration::from_secs(5),
            max_delay: Duration::from_secs(300),
            stable_after: Duration::from_secs(60),
            max_attempts: None,
            retry_log_on: is_transient,
        }
    }
}

impl ReconnectPolicy {
    /// Waits `first_delay` before the first retry, doubling up to `max_delay`.
    pub fn with_delays(mut self, first_delay: Duration, max_delay: Duration) -> Self {
        self.first_delay = first_delay;
        self.max_delay = max_delay.max(first_delay);
        self
    }

    /// Gives up after `attempts` attempts in a row that didn't log on.
    pub fn with_max_attempts(mut self, attempts: u32) -> Self {
        self.max_attempts = Some(attempts);
        self
    }
}

/// Whether a failed connect or logon may succeed later: errors from the
/// network or a timeout, and the logon results with which Steam asks to try
/// again (`ServiceUnavailable`, `TryAnotherCM`, `Timeout`, `Busy`,
/// `NoConnection`, `Fail`). Any other result from Steam, such as a rejected
/// token (`AccessDenied`, `Expired`, `Revoked`) or password, isn't.
pub fn is_transient(error: &Error) -> bool {
    match error.result() {
        Some(result) => matches!(
            result,
            EResult::ServiceUnavailable
                | EResult::TryAnotherCM
                | EResult::Timeout
                | EResult::Busy
                | EResult::NoConnection
                | EResult::Fail
        ),
        None => !matches!(error, Error::Other(_)),
    }
}

/// The logoff results that node-steam-user relogs after: Steam's trouble, not
/// the account's.
fn relog_after(result: EResult) -> bool {
    matches!(
        result,
        EResult::Invalid | EResult::Fail | EResult::NoConnection | EResult::ServiceUnavailable | EResult::TryAnotherCM
    )
}

/// What happens to a [`ReconnectingClient`].
#[derive(Debug)]
#[non_exhaustive]
pub enum ReconnectEvent {
    /// Connected and logged on, the first time or again. This is a new
    /// [`SteamClient`]: what was bound to the old one, such as a `Cs2`
    /// session (see `Cs2::reconnect`), a GC subscription or a `WebSession`,
    /// must be bound again, and
    /// the persona state and games played set again.
    LoggedOn(SteamClient),
    /// A message from the current client (as [`Event::Message`]).
    Message(Packet),
    /// The connection dropped, or Steam logged the account off with a
    /// result that is retried. Requests in flight on the old client failed
    /// with [`Error::NotConnected`]; nothing is sent again.
    Disconnected,
    /// The next attempt starts after `delay`.
    Retrying {
        /// The attempts in a row that failed so far: 0 after a session that
        /// dropped.
        attempt: u32,
        /// The wait before it.
        delay: Duration,
        /// Why the last attempt failed; `None` after a session that dropped.
        error: Option<Error>,
    },
    /// No more attempts: the last event.
    Stopped(StopReason),
    /// This many events were dropped here because they weren't read in
    /// time ([`Config::event_capacity`]). Only messages are dropped.
    Lagged(u64),
}

/// Why a [`ReconnectingClient`] stopped.
#[derive(Debug)]
#[non_exhaustive]
pub enum StopReason {
    /// [`ReconnectingClient::stop`] was called, or the current client was
    /// logged off or disconnected through its own methods.
    Requested,
    /// Steam logged the account off with a result that isn't retried, such
    /// as `LoggedInElsewhere` or `LogonSessionReplaced`.
    LoggedOff(EResult),
    /// The logon failed in a way that isn't retried
    /// ([`ReconnectPolicy::retry_log_on`]), such as a rejected token.
    LogOnFailed(Error),
    /// [`ReconnectPolicy::max_attempts`] attempts in a row didn't log on.
    GaveUp {
        /// Why the last one failed.
        last_error: Option<Error>,
    },
}

/// A [`SteamClient`] that connects and logs on again whenever the connection
/// drops, waiting longer after each failure, until it's stopped, Steam
/// rejects the logon, or the account is logged on elsewhere.
///
/// It runs in a task of its own; read what happens with
/// [`recv`](Self::recv). Each logon is a new client
/// ([`ReconnectEvent::LoggedOn`]); [`client`](Self::client) gives the
/// current one. Dropping it logs off and ends the task.
///
/// ```no_run
/// # async fn run(account_name: String, refresh_token: String) {
/// use steamwire::client::{ReconnectEvent, ReconnectPolicy, ReconnectingClient};
/// use steamwire::handlers::user::LogOnDetails;
/// use steamwire::Config;
///
/// let mut bot = ReconnectingClient::start(Config::default(), ReconnectPolicy::default(), move |client| {
///     let details = LogOnDetails {
///         username: account_name.clone(),
///         access_token: Some(refresh_token.clone()),
///         ..LogOnDetails::default()
///     };
///     async move { client.log_on(details).await.map(drop) }
/// });
/// while let Some(event) = bot.recv().await {
///     match event {
///         ReconnectEvent::LoggedOn(client) => println!("logged on as {:?}", client.steam_id()),
///         ReconnectEvent::Message(packet) => println!("{:?}", packet.emsg),
///         ReconnectEvent::Retrying { delay, error, .. } => println!("retrying in {delay:?}: {error:?}"),
///         ReconnectEvent::Stopped(reason) => println!("stopped: {reason:?}"),
///         _ => {}
///     }
/// }
/// # }
/// ```
#[derive(Debug)]
pub struct ReconnectingClient {
    events: QueueReceiver<ReconnectEvent>,
    current: Arc<Mutex<Option<SteamClient>>>,
    stop: watch::Sender<bool>,
}

impl ReconnectingClient {
    /// Connects with `config` and logs on with `log_on`, again after every
    /// drop. `log_on` is called with each new client; it logs on (with a
    /// refresh token, anonymously…) and returns once logged on.
    pub fn start<F, Fut, T>(config: Config, policy: ReconnectPolicy, log_on: F) -> Self
    where
        F: Fn(SteamClient) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        let capacity = config.event_capacity;
        let connect: Connect = Arc::new(move || Box::pin(SteamClient::connect(config.clone())));
        Self::start_with(connect, capacity, policy, log_on)
    }

    fn start_with<F, Fut, T>(connect: Connect, capacity: Option<usize>, policy: ReconnectPolicy, log_on: F) -> Self
    where
        F: Fn(SteamClient) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        let log_on: LogOn = Arc::new(move |client| {
            let logging_on = log_on(client);
            Box::pin(async move { logging_on.await.map(drop) })
        });
        let (events_tx, events) = queue::queue(capacity);
        let (stop, stop_rx) = watch::channel(false);
        let current = Arc::new(Mutex::new(None));
        let supervisor =
            Supervisor { connect, log_on, policy, events: events_tx, stop: stop_rx, current: current.clone() };
        tokio::spawn(supervisor.run());
        Self { events, current, stop }
    }

    /// The next event; `None` after [`ReconnectEvent::Stopped`].
    pub async fn recv(&mut self) -> Option<ReconnectEvent> {
        self.events.recv().await.map(|item| match item {
            Item::Value(event) => event,
            Item::Lagged(n) => ReconnectEvent::Lagged(n),
        })
    }

    /// How many events wait unread.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Whether no event waits.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The current client, while logged on.
    pub fn client(&self) -> Option<SteamClient> {
        self.current.lock().unwrap().clone()
    }

    /// Logs off and stops reconnecting. [`ReconnectEvent::Stopped`] with
    /// [`StopReason::Requested`] follows.
    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

impl Drop for ReconnectingClient {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Supervisor {
    connect: Connect,
    log_on: LogOn,
    policy: ReconnectPolicy,
    events: QueueSender<ReconnectEvent>,
    stop: watch::Receiver<bool>,
    current: Arc<Mutex<Option<SteamClient>>>,
}

/// How a session ended.
enum Ended {
    /// The connection dropped: reconnect.
    Lost,
    Stopped(StopReason),
}

impl Supervisor {
    async fn run(mut self) {
        let reason = self.supervise().await;
        *self.current.lock().unwrap() = None;
        self.events.send(ReconnectEvent::Stopped(reason), true);
    }

    async fn supervise(&mut self) -> StopReason {
        let mut attempt = 0;
        let mut delay = self.policy.first_delay;
        loop {
            let error = match self.until_stopped((self.connect)()).await {
                None => return StopReason::Requested,
                Some(Err(e)) => Some(e),
                Some(Ok((client, events))) => match self.until_stopped((self.log_on)(client.clone())).await {
                    None => {
                        let _ = client.log_off();
                        return StopReason::Requested;
                    }
                    Some(Err(e)) => {
                        client.disconnect();
                        if !(self.policy.retry_log_on)(&e) {
                            return StopReason::LogOnFailed(e);
                        }
                        Some(e)
                    }
                    Some(Ok(())) => {
                        let since = Instant::now();
                        *self.current.lock().unwrap() = Some(client.clone());
                        self.events.send(ReconnectEvent::LoggedOn(client.clone()), true);
                        let ended = self.session(&client, events).await;
                        *self.current.lock().unwrap() = None;
                        if let Ended::Stopped(reason) = ended {
                            return reason;
                        }
                        self.events.send(ReconnectEvent::Disconnected, true);
                        if since.elapsed() >= self.policy.stable_after {
                            attempt = 0;
                            delay = self.policy.first_delay;
                        }
                        None
                    }
                },
            };
            if error.is_some() {
                attempt += 1;
                if self.policy.max_attempts.is_some_and(|max| attempt >= max) {
                    return StopReason::GaveUp { last_error: error };
                }
            }
            tracing::info!(
                target: super::METRICS,
                metric = "reconnect",
                attempt,
                delay_ms = delay.as_millis() as u64,
                error = error.as_ref().map(tracing::field::display),
            );
            self.events.send(ReconnectEvent::Retrying { attempt, delay, error }, true);
            if self.until_stopped(tokio::time::sleep(delay)).await.is_none() {
                return StopReason::Requested;
            }
            delay = (delay * 2).min(self.policy.max_delay);
        }
    }

    /// Runs `future` unless stopped first (or the handle was dropped).
    async fn until_stopped<T>(&mut self, future: impl Future<Output = T>) -> Option<T> {
        if *self.stop.borrow() {
            return None;
        }
        tokio::select! {
            output = future => Some(output),
            _ = self.stop.wait_for(|stop| *stop) => None,
        }
    }

    /// Passes on the client's events until the session ends.
    async fn session(&mut self, client: &SteamClient, mut events: Events) -> Ended {
        loop {
            let Some(event) = self.until_stopped(events.recv()).await else {
                let _ = client.log_off();
                return Ended::Stopped(StopReason::Requested);
            };
            match event {
                None | Some(Event::Disconnected { user_initiated: false }) => return Ended::Lost,
                Some(Event::Disconnected { user_initiated: true }) => return Ended::Stopped(StopReason::Requested),
                Some(Event::Lagged(n)) => {
                    self.events.send(ReconnectEvent::Lagged(n), true);
                }
                Some(Event::Message(packet)) => {
                    let logged_off = (packet.emsg == EMsg::ClientLoggedOff).then(|| {
                        packet.decode::<CMsgClientLoggedOff>().map_or(EResult::Invalid, |m| EResult(m.eresult()))
                    });
                    self.events.send(ReconnectEvent::Message(packet), logged_off.is_some());
                    match logged_off {
                        // Steam closes the connection next; don't wait for it
                        Some(result) if relog_after(result) => {
                            client.disconnect();
                            return Ended::Lost;
                        }
                        Some(result) => {
                            client.disconnect();
                            return Ended::Stopped(StopReason::LoggedOff(result));
                        }
                        None => {}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
