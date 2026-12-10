//! Keeps the daemon connection alive (S8): connect, forward its events, and
//! when it drops (or never comes up) try again with exponential backoff.
//! Discovery is re-run on every attempt, so a restarted daemon on a new
//! port or with a rewritten token is found again.

use std::sync::Arc;
use std::time::Duration;

use orchestrator_protocol::ClientMessage;
use tokio::sync::{Notify, mpsc};

use crate::client::{self, AuthInfo, ServerEvent};
use crate::config::Endpoint;

/// Delays between attempts: doubling from `initial`, capped at `max`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backoff {
    initial: Duration,
    max: Duration,
    next: Duration,
}

/// A connection must stay up this long before the backoff starts over, so a
/// daemon that accepts and drops right away is not hammered every 0.5 s.
pub const STABLE_AFTER: Duration = Duration::from_secs(10);

impl Default for Backoff {
    /// 0.5 s, 1 s, 2 s, 4 s, 8 s, then every 15 s.
    fn default() -> Self {
        Self::new(Duration::from_millis(500), Duration::from_secs(15))
    }
}

impl Backoff {
    pub fn new(initial: Duration, max: Duration) -> Self {
        Self {
            initial,
            max,
            next: initial,
        }
    }

    /// The delay before the next attempt; each call doubles the following one.
    pub fn next_delay(&mut self) -> Duration {
        let delay = self.next.min(self.max);
        self.next = (delay * 2).min(self.max);
        delay
    }

    /// Back to `initial` after a successful connection.
    pub fn reset(&mut self) {
        self.next = self.initial;
    }
}

/// What the connection supervisor reports to the UI loop.
#[derive(Debug)]
pub enum LinkEvent {
    /// Authenticated; the bootstrap snapshots are already requested.
    Connected {
        url: String,
        auth: AuthInfo,
        outgoing: mpsc::UnboundedSender<ClientMessage>,
    },
    /// A daemon message, or the connection closing.
    Server(ServerEvent),
    /// The last attempt failed (or the connection dropped); the next one
    /// starts after `delay`, or right away when woken.
    Retrying {
        attempt: u32,
        delay: Duration,
        reason: String,
    },
}

/// Connects with `resolve()`'s endpoint and keeps reconnecting until `events`
/// is closed. `wake` skips the current wait (Ctrl-R while disconnected).
pub async fn maintain<F>(
    resolve: F,
    events: mpsc::UnboundedSender<LinkEvent>,
    wake: Arc<Notify>,
    mut backoff: Backoff,
) where
    F: Fn() -> Result<Endpoint, String>,
{
    let mut attempt: u32 = 0;
    loop {
        let reason = match resolve() {
            Err(reason) => reason,
            Ok(endpoint) => match client::connect(&endpoint).await {
                Err(err) => err.to_string(),
                Ok(connection) => {
                    let connected_at = std::time::Instant::now();
                    let client::Connection {
                        auth,
                        outgoing,
                        mut incoming,
                    } = connection;
                    let connected = LinkEvent::Connected {
                        url: endpoint.url.clone(),
                        auth,
                        outgoing,
                    };
                    if events.send(connected).is_err() {
                        return;
                    }
                    loop {
                        let event = incoming
                            .recv()
                            .await
                            .unwrap_or_else(|| ServerEvent::Closed("connection lost".into()));
                        let closed = match &event {
                            ServerEvent::Closed(reason) => Some(reason.clone()),
                            _ => None,
                        };
                        if events.send(LinkEvent::Server(event)).is_err() {
                            return;
                        }
                        if let Some(reason) = closed {
                            if connected_at.elapsed() >= STABLE_AFTER {
                                backoff.reset();
                                attempt = 0;
                            }
                            break reason;
                        }
                    }
                }
            },
        };
        attempt = attempt.saturating_add(1);
        let delay = backoff.next_delay();
        // Listen for a wake before announcing the wait, so a Ctrl-R sent
        // right after the announcement (`notify_waiters`) is not missed.
        let woken = wake.notified();
        tokio::pin!(woken);
        woken.as_mut().enable();
        let retrying = LinkEvent::Retrying {
            attempt,
            delay,
            reason,
        };
        if events.send(retrying).is_err() {
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = woken => {}
            _ = events.closed() => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_up_to_the_cap_and_resets() {
        let mut backoff = Backoff::default();
        let secs: Vec<f32> = (0..7).map(|_| backoff.next_delay().as_secs_f32()).collect();
        assert_eq!(secs, [0.5, 1.0, 2.0, 4.0, 8.0, 15.0, 15.0]);
        backoff.reset();
        assert_eq!(backoff.next_delay(), Duration::from_millis(500));
    }
}
