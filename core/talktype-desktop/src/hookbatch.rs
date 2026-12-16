//! Right Ctrl and hotkey events from a Windows low-level keyboard hook, queued
//! so the capture thread can tell how far the queue is complete (plan "Place
//! both edges before routing").
//!
//! `WH_KEYBOARD_LL` has no delivery watermark: an edge can reach the callback
//! after the user pressed it. The rules here make up for that:
//!
//! - Every edge is stamped and queued, and the queue is drained, under one lock
//!   held by the caller, so a drain never misses an edge with an earlier stamp.
//! - An edge's stamp is its delivery time minus its measured lag (the hook's own
//!   tick count against ours). A lag over [`LAG_MAX`] is not trusted: the hold
//!   is cancelled and Right Ctrl is treated as unknown until it is seen up.
//! - A drain certifies only up to `now - LAG_MAX - TICK`. A valid edge delivered
//!   later then always carries a later stamp, so nothing certified changes.
//! - Physical key state (`GetAsyncKeyState`) must match the queue's. Until it
//!   does, nothing new is certified; if it still differs after
//!   [`RECONCILE_GRACE`], the hook missed an edge (an elevated window) and the
//!   hold is cancelled or Right Ctrl is marked unknown.
//!
//! The Win32 calls stay in `windows.rs`; this holds the logic only.

use std::time::{Duration, Instant};

use crate::{Hotkey, KeyBatch, KeyEvent};

/// The longest delivery lag believed. Held below the audio lookback (100 ms).
pub(crate) const LAG_MAX: Duration = Duration::from_millis(40);
/// Resolution of the hook's tick count, which is also how well an edge is placed.
pub(crate) const TICK: Duration = Duration::from_millis(20);
/// How far behind the present a drain certifies, so how long after a time its
/// edges can be.
pub(crate) const SETTLE: Duration = LAG_MAX.saturating_add(TICK);
/// How long physical state may disagree with the queue before the hook is
/// believed to have missed an edge.
pub(crate) const RECONCILE_GRACE: Duration = Duration::from_millis(80);

/// How far the hook's tick count `event` is behind `now` (both `GetTickCount`
/// style, wrapping milliseconds). An event slightly ahead of `now` counts as 0.
pub(crate) fn tick_lag(now: u32, event: u32) -> Duration {
    let behind = now.wrapping_sub(event);
    if behind > u32::MAX / 2 {
        Duration::ZERO
    } else {
        Duration::from_millis(u64::from(behind))
    }
}

/// Right Ctrl hold state, mirroring X11's `CommandKey`.
#[derive(Debug, Default)]
pub(crate) struct CommandKey {
    down: bool,
    used: bool,
}

impl CommandKey {
    pub(crate) fn pressed(&mut self, command: bool, at: Instant, editor: u64) -> Option<KeyEvent> {
        if !command {
            self.used |= self.down;
            return None;
        }
        if self.down {
            // Key repeat while Right Ctrl is already held.
            return None;
        }
        *self = Self {
            down: true,
            used: false,
        };
        Some(KeyEvent::CmdDown(at, editor))
    }

    pub(crate) fn clicked(&mut self) {
        self.used |= self.down;
    }

    pub(crate) fn released(&mut self, at: Instant, editor: u64) -> Option<KeyEvent> {
        let used = self.used;
        std::mem::take(&mut self.down).then_some(KeyEvent::CmdUp { used, at, editor })
    }
}

pub(crate) struct KeyQueue {
    key: CommandKey,
    /// Right Ctrl is down but the hook's report of it was missed or late, so
    /// no command can come from it. Keys are not up while this holds.
    unknown: bool,
    /// Queued events with their stamps. Command edges are in stamp order.
    pending: Vec<(Instant, KeyEvent)>,
    /// The newest edge stamp.
    newest: Instant,
    /// The last cut handed out.
    certified: Instant,
    /// When physical state first disagreed with the queue.
    disagree_since: Option<Instant>,
}

impl KeyQueue {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            key: CommandKey::default(),
            unknown: false,
            pending: Vec::new(),
            newest: now,
            certified: now,
            disagree_since: None,
        }
    }

    /// Stamp for an edge delivered at `now` with `lag`, never before the last
    /// one. None: the lag is not believable.
    fn stamp(&mut self, now: Instant, lag: Duration) -> Option<Instant> {
        if lag > LAG_MAX {
            return None;
        }
        let at = now.checked_sub(lag).unwrap_or(now).max(self.newest);
        self.newest = at;
        Some(at)
    }

    /// Queue a cancel in order with the edges around it.
    fn cancel(&mut self, now: Instant) {
        let at = now.max(self.newest);
        self.newest = at;
        self.pending.push((at, KeyEvent::CmdCancel));
    }

    /// Right Ctrl went down (`down`) or up, delivered at `now` (taken under the
    /// caller's lock) after `lag`, with `editor` focused. Whether it queued an
    /// event: not for key repeat, or when the hook's report is not believed.
    pub(crate) fn command_edge(
        &mut self,
        now: Instant,
        lag: Duration,
        down: bool,
        editor: u64,
    ) -> bool {
        let Some(at) = self.stamp(now, lag) else {
            if self.key.down {
                self.cancel(now);
            }
            self.key = CommandKey::default();
            self.unknown = down;
            return false;
        };
        if self.unknown {
            // Down again is key repeat; up ends the unknown hold.
            self.unknown = down;
            return false;
        }
        let event = if down {
            self.key.pressed(true, at, editor)
        } else {
            self.key.released(at, editor)
        };
        let queued = event.is_some();
        if let Some(event) = event {
            self.pending.push((at, event));
        }
        queued
    }

    /// Another key went down: any hold is a shortcut.
    pub(crate) fn other_key(&mut self) {
        self.key.pressed(false, self.newest, 0);
    }

    /// A mouse button or wheel: any hold is a shortcut.
    pub(crate) fn click(&mut self) {
        self.key.clicked();
    }

    /// A registered hotkey, at `now` under the caller's lock.
    pub(crate) fn hotkey(&mut self, hotkey: Hotkey, now: Instant) {
        self.pending.push((now, KeyEvent::Hotkey(hotkey, now)));
    }

    /// Take what can be certified. `now` is read under the lock and `physical`
    /// is whether `GetAsyncKeyState` has Right Ctrl down, read just before.
    pub(crate) fn drain(&mut self, now: Instant, physical: bool) -> KeyBatch {
        let mut certify = true;
        if (self.key.down || self.unknown) == physical {
            self.disagree_since = None;
        } else {
            let since = *self.disagree_since.get_or_insert(now);
            if now.saturating_duration_since(since) < RECONCILE_GRACE {
                // An edge may be on its way.
                certify = false;
            } else {
                // The hook missed one: a release never came, or a press never did.
                self.disagree_since = None;
                if self.key.down {
                    self.cancel(now);
                    self.key = CommandKey::default();
                }
                self.unknown = physical;
            }
        }
        let cut = if certify {
            let cut = now
                .checked_sub(SETTLE)
                .unwrap_or(self.certified)
                .max(self.certified);
            self.certified = cut;
            cut
        } else {
            self.certified
        };
        let (take, keep) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition::<Vec<_>, _>(|(at, event)| {
                matches!(event, KeyEvent::Hotkey(..)) || (certify && *at <= cut)
            });
        self.pending = keep;
        let edges_waiting = self
            .pending
            .iter()
            .any(|(_, event)| !matches!(event, KeyEvent::Hotkey(..)));
        KeyBatch {
            events: take.into_iter().map(|(_, event)| event).collect(),
            through: cut,
            uncertainty: TICK,
            keys_up: Some(!self.key.down && !self.unknown && !edges_waiting && certify),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn down(batch: &KeyBatch) -> usize {
        batch
            .events
            .iter()
            .filter(|event| matches!(event, KeyEvent::CmdDown(..)))
            .count()
    }

    #[test]
    fn tick_lag_wraps_and_ignores_the_future() {
        assert_eq!(tick_lag(1_000, 970), 30 * MS);
        assert_eq!(tick_lag(10, u32::MAX - 4), 15 * MS);
        assert_eq!(tick_lag(1_000, 1_008), Duration::ZERO);
    }

    #[test]
    fn command_key_tracks_shortcuts_and_clicks() {
        let at = Instant::now();
        let mut key = CommandKey::default();
        assert_eq!(key.pressed(false, at, 0), None);
        key.clicked();
        assert_eq!(key.released(at, 0), None);

        assert_eq!(key.pressed(true, at, 99), Some(KeyEvent::CmdDown(at, 99)));
        assert_eq!(key.pressed(true, at, 99), None); // key repeat
        let up = |used, editor| Some(KeyEvent::CmdUp { used, at, editor });
        assert_eq!(key.released(at, 99), up(false, 99));

        key.pressed(true, at, 5);
        key.pressed(false, at, 0);
        assert_eq!(key.released(at, 5), up(true, 5));
        key.pressed(true, at, 5);
        key.clicked();
        assert_eq!(key.released(at, 5), up(true, 5));
    }

    #[test]
    fn an_edge_is_certified_only_after_the_lag_margin() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        queue.command_edge(t0 + 100 * MS, 10 * MS, true, 7);
        // Delivered at 100 ms, pressed at 90 ms: not settled until 160 ms.
        let early = queue.drain(t0 + 120 * MS, true);
        assert_eq!(down(&early), 0);
        assert_eq!(early.keys_up, Some(false));
        let late = queue.drain(t0 + 151 * MS, true);
        assert_eq!(late.events, [KeyEvent::CmdDown(t0 + 90 * MS, 7)]);
        assert_eq!(late.keys_up, Some(false)); // still held
        assert!(late.through < t0 + 100 * MS);
    }

    #[test]
    fn a_valid_late_edge_never_lands_before_a_certified_cut() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        let first = queue.drain(t0 + 200 * MS, false);
        // Delivered right after the drain with the worst believable lag.
        queue.command_edge(t0 + 200 * MS, LAG_MAX, true, 1);
        let second = queue.drain(t0 + 400 * MS, true);
        let KeyEvent::CmdDown(at, _) = second.events[0] else {
            panic!("expected a down edge");
        };
        assert!(at > first.through);
    }

    #[test]
    fn stamps_never_run_backwards() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        queue.command_edge(t0 + 100 * MS, 5 * MS, true, 1);
        queue.command_edge(t0 + 101 * MS, 40 * MS, false, 1);
        let batch = queue.drain(t0 + 300 * MS, false);
        let [KeyEvent::CmdDown(down, _), KeyEvent::CmdUp { at: up, .. }] = batch.events[..] else {
            panic!("expected down then up, got {:?}", batch.events);
        };
        assert!(up >= down);
        assert_eq!(batch.keys_up, Some(true));
    }

    #[test]
    fn a_late_release_cancels_the_hold_and_keys_stay_unknown() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        queue.command_edge(t0 + 100 * MS, Duration::ZERO, true, 1);
        // The release comes 500 ms late.
        queue.command_edge(t0 + 700 * MS, 500 * MS, false, 1);
        let batch = queue.drain(t0 + 800 * MS, false);
        assert!(batch.events.contains(&KeyEvent::CmdCancel));
        assert!(
            !batch
                .events
                .iter()
                .any(|e| matches!(e, KeyEvent::CmdUp { .. }))
        );
        assert_eq!(batch.keys_up, Some(true)); // physical up and the queue agree
    }

    #[test]
    fn a_late_press_is_not_a_command_and_blocks_keys_up_until_released() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        queue.command_edge(t0 + 700 * MS, 500 * MS, true, 1);
        let held = queue.drain(t0 + 800 * MS, true);
        assert_eq!(down(&held), 0);
        assert_eq!(held.keys_up, Some(false));
        queue.command_edge(t0 + 900 * MS, 5 * MS, false, 1);
        let released = queue.drain(t0 + 1_000 * MS, false);
        assert!(released.events.is_empty());
        assert_eq!(released.keys_up, Some(true));
    }

    #[test]
    fn disagreement_withholds_then_a_lost_release_cancels() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        queue.command_edge(t0 + 10 * MS, Duration::ZERO, true, 1);
        assert_eq!(down(&queue.drain(t0 + 200 * MS, true)), 1);
        // Physically up, no hook release: wait out the grace period.
        let waiting = queue.drain(t0 + 300 * MS, false);
        assert!(waiting.events.is_empty());
        assert_eq!(waiting.keys_up, Some(false));
        assert_eq!(waiting.through, queue.certified);
        let lost = queue.drain(t0 + 300 * MS + RECONCILE_GRACE, false);
        assert!(lost.events.is_empty());
        assert_eq!(lost.keys_up, Some(false)); // the cancel is not yet certified
        let settled = queue.drain(t0 + 500 * MS, false);
        assert_eq!(settled.events, [KeyEvent::CmdCancel]);
        assert_eq!(settled.keys_up, Some(true));
        assert!(queue.drain(t0 + 600 * MS, false).events.is_empty());
    }

    #[test]
    fn a_release_in_flight_is_waited_for_not_cancelled() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        queue.command_edge(t0 + 10 * MS, Duration::ZERO, true, 1);
        queue.drain(t0 + 200 * MS, true);
        assert!(queue.drain(t0 + 300 * MS, false).events.is_empty());
        queue.command_edge(t0 + 305 * MS, 8 * MS, false, 1);
        let done = queue.drain(t0 + 400 * MS, false);
        assert!(matches!(
            done.events[..],
            [KeyEvent::CmdUp { used: false, .. }]
        ));
        assert_eq!(done.keys_up, Some(true));
    }

    #[test]
    fn a_press_the_hook_never_saw_leaves_keys_not_up() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        assert_eq!(queue.drain(t0 + 100 * MS, true).keys_up, Some(false));
        let held = queue.drain(t0 + 100 * MS + RECONCILE_GRACE, true);
        assert!(held.events.is_empty());
        assert_eq!(held.keys_up, Some(false));
        assert_eq!(queue.drain(t0 + 400 * MS, true).keys_up, Some(false));
        // Up, and the hook never said so: the same wait.
        assert_eq!(queue.drain(t0 + 500 * MS, false).keys_up, Some(false));
        let end = t0 + 500 * MS + RECONCILE_GRACE;
        assert_eq!(queue.drain(end, false).keys_up, Some(true));
    }

    #[test]
    fn shortcut_keys_and_clicks_mark_the_hold_used() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        queue.command_edge(t0 + 10 * MS, Duration::ZERO, true, 1);
        queue.other_key();
        queue.command_edge(t0 + 50 * MS, Duration::ZERO, false, 1);
        queue.command_edge(t0 + 60 * MS, Duration::ZERO, true, 1);
        queue.click();
        queue.command_edge(t0 + 90 * MS, Duration::ZERO, false, 1);
        let used: Vec<_> = queue
            .drain(t0 + 400 * MS, false)
            .events
            .iter()
            .filter_map(|e| match e {
                KeyEvent::CmdUp { used, .. } => Some(*used),
                _ => None,
            })
            .collect();
        assert_eq!(used, [true, true]);
    }

    #[test]
    fn hotkeys_are_handed_over_at_once_in_order_with_edges_still_waiting() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        queue.command_edge(t0 + 100 * MS, Duration::ZERO, true, 1);
        queue.hotkey(Hotkey::Toggle, t0 + 105 * MS);
        let batch = queue.drain(t0 + 110 * MS, true);
        assert_eq!(
            batch.events,
            [KeyEvent::Hotkey(Hotkey::Toggle, t0 + 105 * MS)]
        );
        // The edge before the stop is not yet certified, so keys are not up.
        assert_eq!(batch.keys_up, Some(false));
        assert!(batch.through < t0 + 100 * MS);
    }
}
