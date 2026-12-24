//! One publisher per tab. Each observer gets its own cursor so a short
//! 0 → 1 → 0 burst still breaks an idle window even between polls.

use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::error::{BladeError, Result};

#[derive(Clone, Copy, Default)]
pub(crate) struct Activity {
    pub pending: usize,
    pub critical: usize,
    pub completed: u64,
    pub data_completed: u64,
    pub uncertain: bool,
}

pub struct NetworkActivity(pub(crate) watch::Receiver<Activity>);

pub(crate) struct Requests {
    open: HashMap<String, bool>,
    state: Activity,
    tx: watch::Sender<Activity>,
}

impl Requests {
    pub(crate) fn new() -> (Self, NetworkActivity) {
        let state = Activity::default();
        let (tx, rx) = watch::channel(state);
        (
            Self {
                open: HashMap::new(),
                state,
                tx,
            },
            NetworkActivity(rx),
        )
    }

    pub(crate) fn reset(&mut self, uncertain: bool) {
        self.open.clear();
        self.state = Activity {
            uncertain,
            completed: self.state.completed,
            data_completed: self.state.data_completed,
            ..Activity::default()
        };
        // A new document's first request publishes the reset atomically
        // with its start. After dropped events we have no such request.
        if uncertain {
            self.tx.send_replace(self.state);
        }
    }

    pub(crate) fn start(&mut self, id: &str, kind: &str) -> bool {
        // Bound memory without guessing that an old request must have
        // completed. A gap makes idle unverifiable until the next document.
        if self.open.len() >= 16384 && !self.open.contains_key(id) {
            self.state.uncertain = true;
            self.tx.send_replace(self.state);
            return false;
        }
        let critical = matches!(kind, "Document" | "Script" | "Stylesheet" | "Fetch" | "XHR");
        // Redirects reuse the request id and can change resource type.
        let old = self.open.insert(id.to_owned(), critical).unwrap_or(false);
        self.state.critical = self.state.critical - usize::from(old) + usize::from(critical);
        self.state.pending = self.open.len();
        self.tx.send_replace(self.state);
        true
    }

    pub(crate) fn finish(&mut self, id: &str) {
        if let Some(critical) = self.open.remove(id) {
            self.state.critical -= usize::from(critical);
            self.state.pending = self.open.len();
            self.state.completed += 1;
            self.state.data_completed += u64::from(critical);
            self.tx.send_replace(self.state);
        }
    }
}

impl NetworkActivity {
    pub(crate) fn snapshot(&self) -> Activity {
        *self.0.borrow()
    }

    pub(crate) async fn idle(&self, timeout: Duration) -> Result<bool> {
        let mut rx = self.0.clone();
        let end = Instant::now() + timeout;
        loop {
            let state = *rx.borrow_and_update();
            if state.uncertain {
                return Err(BladeError::Other(
                    "network idle unverified: request tracking incomplete".into(),
                ));
            }
            let now = Instant::now();
            if now >= end {
                return Ok(false);
            }
            let quiet = now + Duration::from_millis(300);
            let can_finish = state.pending == 0 && quiet <= end;
            tokio::select! {
                biased;
                changed = rx.changed() => changed.map_err(|_| BladeError::Closed)?,
                _ = tokio::time::sleep_until(if can_finish { quiet } else { end }) => {
                    if !rx.has_changed().map_err(|_| BladeError::Closed)? {
                        return Ok(can_finish);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn redirects_bursts_and_dropped_events_cannot_fake_idle() {
        let (mut req, net) = Requests::new();
        req.start("a", "Image");
        req.start("a", "Fetch");
        assert_eq!((net.snapshot().pending, net.snapshot().critical), (1, 1));
        req.finish("a");
        let (idle, _) = tokio::join!(net.idle(Duration::from_millis(370)), async {
            tokio::time::sleep(Duration::from_millis(140)).await;
            req.start("b", "XHR");
            req.finish("b");
        });
        assert!(!idle.unwrap());
        req.reset(true);
        assert!(net.idle(Duration::from_secs(2)).await.is_err());
    }
}
