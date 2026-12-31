//! What the player waits for is downloaded before what is only fetched ahead.

use std::future::Future;
use tokio::sync::watch;

/// The blocks somebody waits for right now.
pub(super) struct Wanted(watch::Sender<Vec<u64>>);

impl Wanted {
    pub(super) fn new() -> Self {
        Self(watch::channel(Vec::new()).0)
    }

    /// Runs `fetch` for `blk` while everything run by [`Self::behind`] pauses.
    pub(super) async fn first<T>(&self, blk: u64, fetch: impl Future<Output = T>) -> T {
        struct Waiting<'a>(&'a Wanted, u64);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0 .0.send_modify(|w| {
                    if let Some(at) = w.iter().position(|b| *b == self.1) {
                        w.swap_remove(at);
                    }
                });
            }
        }
        self.0.send_modify(|w| w.push(blk));
        let _waiting = Waiting(self, blk);
        fetch.await
    }

    /// Runs `fetch` for `blk` whenever nobody waits for another block. What has arrived by then is
    /// kept: a connection nobody reads from stops sending.
    pub(super) async fn behind<T>(
        &self,
        blk: u64,
        fetch: impl Future<Output = T>,
        shutdown_rx: &mut watch::Receiver<bool>,
    ) -> T {
        let mut wanted = self.0.subscribe();
        let mut shutdown = false;
        tokio::pin!(fetch);
        loop {
            let pause = {
                let w = wanted.borrow_and_update();
                !shutdown && !w.is_empty() && !w.contains(&blk)
            };
            tokio::select! {
                biased;
                _ = shutdown_rx.wait_for(|&v| v), if pause => shutdown = true,
                done = &mut fetch, if !pause => return done,
                _ = wanted.changed() => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn fetching_ahead_pauses_only_for_other_blocks() {
        let wanted = Wanted::new();
        let (_running, shutdown_rx) = watch::channel(false);
        let steps = AtomicU32::new(0);
        let ahead = |blk: u64| {
            let (wanted, steps, mut shutdown_rx) = (&wanted, &steps, shutdown_rx.clone());
            async move {
                let fetch = async {
                    for _ in 0..5 {
                        steps.fetch_add(1, Ordering::Relaxed);
                        tokio::task::yield_now().await;
                    }
                };
                wanted.behind(blk, fetch, &mut shutdown_rx).await;
            }
        };
        let (arrived, waits) = oneshot::channel::<()>();
        let player = wanted.first(9, waits);
        let after_a_while = async {
            for _ in 0..50 {
                tokio::task::yield_now().await;
            }
            // Block 9 was fetched to its end, block 2 not at all.
            assert_eq!(steps.load(Ordering::Relaxed), 5);
            arrived.send(()).unwrap();
        };
        let (got, (), (), ()) = tokio::join!(player, ahead(2), ahead(9), after_a_while);
        assert!(got.is_ok());
        assert_eq!(steps.load(Ordering::Relaxed), 10);
    }

    #[tokio::test]
    async fn a_paused_download_ends_with_the_song() {
        let wanted = Wanted::new();
        let (stop, mut shutdown_rx) = watch::channel(false);
        let player = wanted.first(9, std::future::pending::<()>());
        let ahead = async {
            wanted.behind(2, async {}, &mut shutdown_rx).await;
        };
        tokio::select! {
            biased;
            () = player => unreachable!(),
            ((), ()) = async { tokio::join!(ahead, async { stop.send(true).unwrap() }) } => {}
        }
    }
}
