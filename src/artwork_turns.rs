//! Decides which cover loads next. Pages ask again on every frame for the covers they show, so the
//! request asked for last is the one on screen, and one that was scrolled away falls behind.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::oneshot;

/// Covers read from disk at once, so that scrolling never fills the blocking thread pool.
pub static DISK: Turns = Turns::new(8);
pub static NETWORK: Turns = Turns::new(6);
pub static DECODE: Turns = Turns::new(8);

/// One cover that is on its way.
pub struct Ticket {
    rank: AtomicU64,
    epoch: AtomicU64,
}

impl Ticket {
    pub fn new(rank: u64, epoch: u64) -> Arc<Self> {
        Arc::new(Self { rank: AtomicU64::new(rank), epoch: AtomicU64::new(epoch) })
    }

    /// Goes before every cover of a page.
    pub fn urgent() -> Arc<Self> {
        Self::new(u64::MAX, 0)
    }

    /// Asked for again: now as important as `rank`, and wanted by the page of `epoch`.
    pub fn renew(&self, rank: u64, epoch: u64) {
        self.rank.fetch_max(rank, Ordering::Relaxed);
        self.epoch.store(epoch, Ordering::Release);
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    fn rank(&self) -> u64 {
        self.rank.load(Ordering::Relaxed)
    }
}

/// Hands out ranks: a later frame beats an earlier one, then what is on screen beats what is
/// loaded ahead, then the first one asked for.
#[derive(Default)]
pub struct Ranks {
    frame: u64,
    asked: u64,
}

const ORDER_BITS: u32 = 20;
const ORDER_MAX: u64 = (1 << ORDER_BITS) - 1;

impl Ranks {
    pub fn next_frame(&mut self) {
        self.frame += 1;
        self.asked = 0;
    }

    pub fn next(&mut self, on_screen: bool) -> u64 {
        self.asked = (self.asked + 1).min(ORDER_MAX);
        self.this_frame() | (on_screen as u64) << ORDER_BITS | (ORDER_MAX - self.asked)
    }

    /// Lower than every rank given out in this frame.
    pub fn this_frame(&self) -> u64 {
        self.frame << (ORDER_BITS + 1)
    }
}

/// A limited number of places. A free one goes to the highest rank at that moment.
pub struct Turns {
    state: Mutex<State>,
}

struct State {
    free: usize,
    waiting: Vec<(Arc<Ticket>, oneshot::Sender<Turn>)>,
}

pub struct Turn(&'static Turns);

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.pass_on();
    }
}

impl Turns {
    const fn new(places: usize) -> Self {
        Self { state: Mutex::new(State { free: places, waiting: Vec::new() }) }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `None`: given up for more important covers, see `drop_one_below`.
    pub async fn wait(&'static self, ticket: &Arc<Ticket>) -> Option<Turn> {
        let turn = {
            let mut s = self.lock();
            if s.free > 0 {
                s.free -= 1;
                return Some(Turn(self));
            }
            let (tx, rx) = oneshot::channel();
            s.waiting.push((Arc::clone(ticket), tx));
            rx
        };
        turn.await.ok()
    }

    fn pass_on(&'static self) {
        loop {
            let next = {
                let mut s = self.lock();
                let best = (0..s.waiting.len()).max_by_key(|&i| s.waiting[i].0.rank());
                match best {
                    Some(i) => s.waiting.swap_remove(i).1,
                    None => {
                        s.free += 1;
                        return;
                    }
                }
            };
            match next.send(Turn(self)) {
                Ok(()) => return,
                // Nobody waits there any more.
                Err(turn) => std::mem::forget(turn),
            }
        }
    }

    /// Whether a place is wanted by what is on screen while `ticket` was not asked for lately.
    /// The current frame may just not have come to it yet, so one frame does not count.
    pub fn is_needed_more_than(&self, ticket: &Ticket) -> bool {
        let frame = |t: &Ticket| t.rank() >> (ORDER_BITS + 1);
        let own = frame(ticket);
        self.lock().waiting.iter().any(|(t, _)| frame(t) > own.saturating_add(1))
    }

    /// Takes the least wanted cover out of the queue if it ranks below `rank`.
    pub fn drop_one_below(&self, rank: u64) -> bool {
        let mut s = self.lock();
        let worst = (0..s.waiting.len()).min_by_key(|&i| s.waiting[i].0.rank());
        match worst.filter(|&i| s.waiting[i].0.rank() < rank) {
            Some(i) => {
                s.waiting.swap_remove(i);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaked(places: usize) -> &'static Turns {
        Box::leak(Box::new(Turns::new(places)))
    }

    fn run(f: impl std::future::Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread().build().expect("runtime").block_on(f);
    }

    /// Starts waiting for a turn; the name ends up in `order` when it comes.
    fn queue(
        turns: &'static Turns,
        name: &'static str,
        ticket: &Arc<Ticket>,
        order: &Arc<Mutex<Vec<&'static str>>>,
    ) -> tokio::task::JoinHandle<()> {
        let (ticket, order) = (Arc::clone(ticket), Arc::clone(order));
        tokio::spawn(async move {
            let turn = turns.wait(&ticket).await;
            order.lock().unwrap().push(if turn.is_some() { name } else { "dropped" });
        })
    }

    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    #[test]
    fn covers_on_screen_overtake_what_was_scrolled_away() {
        run(async {
            let turns = leaked(1);
            let order = Arc::default();
            let mut ranks = Ranks::default();
            let busy = turns.wait(&Ticket::urgent()).await;
            let gone = Ticket::new(ranks.next(true), 0);
            let ahead = Ticket::new(ranks.next(false), 0);
            let still_there = Ticket::new(ranks.next(true), 0);
            queue(turns, "gone", &gone, &order);
            queue(turns, "ahead", &ahead, &order);
            queue(turns, "still there", &still_there, &order);
            ranks.next_frame();
            ahead.renew(ranks.next(false), 0);
            still_there.renew(ranks.next(true), 0);
            let new = Ticket::new(ranks.next(true), 0);
            queue(turns, "new", &new, &order);
            settle().await;
            drop(busy);
            settle().await;
            assert_eq!(*order.lock().unwrap(), ["still there", "new", "ahead", "gone"]);
        });
    }

    #[test]
    fn only_older_requests_make_room() {
        run(async {
            let turns = leaked(1);
            let order = Arc::default();
            let mut ranks = Ranks::default();
            let busy = turns.wait(&Ticket::urgent()).await;
            queue(turns, "old", &Ticket::new(ranks.next(true), 0), &order);
            ranks.next_frame();
            queue(turns, "now", &Ticket::new(ranks.next(false), 0), &order);
            settle().await;
            assert!(turns.drop_one_below(ranks.this_frame()));
            assert!(!turns.drop_one_below(ranks.this_frame()));
            drop(busy);
            settle().await;
            assert_eq!(*order.lock().unwrap(), ["dropped", "now"]);
        });
    }

    #[test]
    fn a_running_download_only_yields_to_what_is_on_screen_now() {
        run(async {
            let turns = leaked(1);
            let order = Arc::default();
            let mut ranks = Ranks::default();
            let running = Ticket::new(ranks.next(true), 0);
            let _busy = turns.wait(&running).await;
            let waiting = Ticket::new(ranks.next(true), 0);
            queue(turns, "waiting", &waiting, &order);
            settle().await;
            assert!(!turns.is_needed_more_than(&running), "both are on screen");
            ranks.next_frame();
            waiting.renew(ranks.next(true), 0);
            assert!(!turns.is_needed_more_than(&running), "this frame may still ask for it");
            ranks.next_frame();
            waiting.renew(ranks.next(true), 0);
            assert!(turns.is_needed_more_than(&running), "scrolled away");
            assert!(!turns.is_needed_more_than(&Ticket::urgent()));
            running.renew(ranks.next(true), 0);
            assert!(!turns.is_needed_more_than(&running), "back on screen");
        });
    }

    #[test]
    fn a_turn_nobody_took_is_not_lost() {
        run(async {
            let turns = leaked(1);
            let order = Arc::default();
            let busy = turns.wait(&Ticket::urgent()).await;
            let stopped = queue(turns, "stopped", &Ticket::new(9, 0), &order);
            queue(turns, "next", &Ticket::new(1, 0), &order);
            settle().await;
            stopped.abort();
            settle().await;
            drop(busy);
            settle().await;
            assert_eq!(*order.lock().unwrap(), ["next"]);
            assert_eq!(turns.lock().free, 1);
        });
    }
}
