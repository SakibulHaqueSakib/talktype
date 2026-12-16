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
//!   tick count against ours). A lag over [`LAG_MAX`], or one that cannot be
//!   measured, is not trusted: a late press is an ordering fault (the buffer is
//!   discarded; if audio already released could be affected, capture stops).
//! - A drain certifies only up to `min(now, last heartbeat) - SETTLE`. The
//!   heartbeat is a timer message the hook thread handles after every hook call
//!   already sent to it, so a stalled hook thread holds the cut back. A valid
//!   edge delivered later then always carries a later stamp.
//! - Physical key state (`GetAsyncKeyState`) must match the queue's. Until it
//!   does, nothing new is certified; if it still differs after
//!   [`RECONCILE_GRACE`], the hook missed an edge: an ordering fault. That API
//!   returns 0 when it fails, so "up" is believed only after it has said "down"
//!   during the same hold; otherwise only the hook's release ends the doubt.
//! - Nothing here allocates: the queue has a fixed capacity and a full queue is
//!   an ordering fault, so the hook callbacks never wait on the allocator.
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
/// The longest the hook thread's heartbeat is expected to be stale.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const BEAT_MAX: Duration = Duration::from_millis(30);
/// How long physical state may disagree with the queue before the hook is
/// believed to have missed an edge.
pub(crate) const RECONCILE_GRACE: Duration = Duration::from_millis(80);
/// How far ahead of our tick count an edge's may be (clock read granularity).
const FUTURE_SKEW: Duration = TICK;
/// The longest the two clock reads may take for them to describe one moment.
const PAIR_MAX: Duration = Duration::from_millis(5);
/// Queue capacity. Edges stop at `CAP - CANCELS`; the rest is for cancels.
pub(crate) const CAP: usize = 64;
const CANCELS: usize = 4;

/// How far the hook's tick count `event` is behind `now` (both `GetTickCount`
/// style, wrapping milliseconds). `Duration::MAX` when that cannot be believed:
/// an event more than [`FUTURE_SKEW`] ahead of `now`.
pub(crate) fn tick_lag(now: u32, event: u32) -> Duration {
    let behind = now.wrapping_sub(event);
    if behind <= u32::MAX / 2 {
        return Duration::from_millis(u64::from(behind));
    }
    if Duration::from_millis(u64::from(event.wrapping_sub(now))) <= FUTURE_SKEW {
        Duration::ZERO
    } else {
        Duration::MAX
    }
}

/// [`tick_lag`] for a tick count read between the monotonic readings `before`
/// and `after`. If the thread paused between them the two clocks were not read
/// at one moment, and nothing about the lag is known.
pub(crate) fn paired_lag(before: Instant, after: Instant, now: u32, event: u32) -> Duration {
    if after.saturating_duration_since(before) > PAIR_MAX {
        Duration::MAX
    } else {
        tick_lag(now, event)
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
    /// Right Ctrl may be down but the hook's report of it was missed, late or
    /// lost, so no command can come from it. Keys are not up while this holds.
    unknown: bool,
    /// `GetAsyncKeyState` has said "down" since the doubt began (or the hold
    /// did), so it works and its "up" can be believed.
    phys_ok: bool,
    /// Queued events with their stamps. Command edges are in stamp order.
    /// Never grows past [`CAP`], so pushing never allocates.
    pending: Vec<(Instant, KeyEvent)>,
    /// An event did not fit, or a callback could not publish.
    overflow: bool,
    /// An ordering fault that may reach audio already released.
    affected: bool,
    /// The newest edge stamp.
    newest: Instant,
    /// The last cut handed out.
    certified: Instant,
    /// The hook thread's last heartbeat.
    heartbeat: Instant,
    /// When physical state first disagreed with the queue.
    disagree_since: Option<Instant>,
}

impl KeyQueue {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            key: CommandKey::default(),
            unknown: false,
            phys_ok: false,
            pending: Vec::with_capacity(CAP),
            overflow: false,
            affected: false,
            newest: now,
            certified: now,
            heartbeat: now,
            disagree_since: None,
        }
    }

    /// The hook thread was running, with every hook call sent to it handled,
    /// at `now`.
    pub(crate) fn beat(&mut self, now: Instant) {
        self.heartbeat = self.heartbeat.max(now);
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

    /// Queue `event` if it fits (edges leave room for cancels).
    fn push(&mut self, at: Instant, event: KeyEvent, cancel: bool) {
        let room = if cancel { CAP } else { CAP - CANCELS };
        if self.pending.len() < room {
            self.pending.push((at, event));
        } else {
            self.overflow = true;
        }
    }

    /// Queue a cancel in order with the edges around it.
    fn cancel(&mut self, now: Instant) {
        let at = now.max(self.newest);
        self.newest = at;
        self.push(at, KeyEvent::CmdCancel, true);
    }

    /// An ordering fault: what Right Ctrl did is not known. Cancels any hold
    /// (so the buffer is discarded), and leaves Right Ctrl `unknown` (keys not
    /// up) if `unknown`. `affected`: audio already released could be wrong.
    fn fault(&mut self, now: Instant, affected: bool, unknown: bool) {
        self.cancel(now);
        self.key = CommandKey::default();
        self.unknown = unknown;
        self.phys_ok = false;
        self.affected |= affected;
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
            if down {
                // Pressed some time ago and only now reported: audio since may
                // have been released as dictation.
                let affected = now
                    .checked_sub(lag)
                    .is_none_or(|time| time <= self.certified);
                self.fault(now, affected, true);
            } else {
                // A late release: audio since went to the hold, never typed.
                if self.key.down {
                    self.cancel(now);
                }
                self.key = CommandKey::default();
                self.unknown = false;
            }
            return false;
        };
        if self.unknown {
            // Down again is key repeat; up ends the unknown hold.
            self.unknown &= down;
            return false;
        }
        let event = if down {
            self.key.pressed(true, at, editor)
        } else {
            self.key.released(at, editor)
        };
        if down && event.is_some() {
            self.phys_ok = false;
        }
        let queued = event.is_some();
        if let Some(event) = event {
            self.push(at, event, false);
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
        self.push(now, KeyEvent::Hotkey(hotkey, now), false);
    }

    /// Take what can be certified into `events` (which has room for [`CAP`]).
    /// `now` is read under the lock and `physical` is whether `GetAsyncKeyState`
    /// has Right Ctrl down, read just before. `missed`: a callback could not
    /// publish its edge.
    pub(crate) fn drain(
        &mut self,
        now: Instant,
        physical: bool,
        missed: bool,
        mut events: Vec<KeyEvent>,
    ) -> KeyBatch {
        if missed || std::mem::take(&mut self.overflow) {
            // Whatever was lost came after the last cut handed out. If Right Ctrl
            // is up and was not held, the loss is over.
            let doubt = physical || self.key.down || self.unknown;
            self.fault(now, false, doubt);
        }
        if physical && (self.key.down || self.unknown) {
            self.phys_ok = true;
        }
        let mut certify = true;
        let blind = self.unknown && !self.key.down && !self.phys_ok && !physical;
        if (self.key.down || self.unknown) == physical || blind {
            self.disagree_since = None;
        } else {
            let since = *self.disagree_since.get_or_insert(now);
            if now.saturating_duration_since(since) < RECONCILE_GRACE {
                // An edge may be on its way.
                certify = false;
            } else {
                self.disagree_since = None;
                if physical {
                    // Down, and the hook never said so.
                    self.fault(now, false, true);
                    self.phys_ok = true;
                } else if self.key.down {
                    // The release never came. Believe "up" only from a working API.
                    let works = self.phys_ok;
                    self.fault(now, false, !works);
                } else {
                    // Doubted, the API works, and it says up.
                    self.unknown = false;
                }
            }
        }
        let cut = if certify {
            let cut = now
                .min(self.heartbeat)
                .checked_sub(SETTLE)
                .unwrap_or(self.certified)
                .max(self.certified);
            self.certified = cut;
            cut
        } else {
            self.certified
        };
        let mut i = 0;
        while i < self.pending.len() {
            let (at, event) = self.pending[i];
            if matches!(event, KeyEvent::Hotkey(..)) || (certify && at <= cut) {
                events.push(event);
                self.pending.remove(i);
            } else {
                i += 1;
            }
        }
        let edges_waiting = self
            .pending
            .iter()
            .any(|(_, event)| !matches!(event, KeyEvent::Hotkey(..)));
        KeyBatch {
            events,
            through: cut,
            uncertainty: TICK,
            keys_up: Some(!self.key.down && !self.unknown && !edges_waiting && certify),
            down: self.key.down,
            fault: std::mem::take(&mut self.affected),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    /// Drain with the hook thread's heartbeat current.
    fn drain(queue: &mut KeyQueue, now: Instant, physical: bool) -> KeyBatch {
        queue.beat(now);
        queue.drain(now, physical, false, Vec::with_capacity(CAP))
    }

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
    fn implausible_future_stamps_and_a_paused_clock_read_are_not_believed() {
        // Just ahead (clock granularity), also across the rollover.
        assert_eq!(tick_lag(u32::MAX - 3, 5), Duration::ZERO);
        // Far ahead, or about half the counter behind: nothing is known.
        assert_eq!(tick_lag(1_000, 1_500), Duration::MAX);
        // A 100 ms stale stamp is a believable number, but too late to use.
        assert!(tick_lag(1_100, 1_000) > LAG_MAX);
        // The two clocks were read together, or the thread paused between.
        let t = Instant::now();
        assert_eq!(paired_lag(t, t + 2 * MS, 1_000, 990), 10 * MS);
        assert_eq!(paired_lag(t, t + 50 * MS, 1_000, 990), Duration::MAX);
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
        let early = drain(&mut queue, t0 + 120 * MS, true);
        assert_eq!(down(&early), 0);
        assert_eq!(early.keys_up, Some(false));
        let late = drain(&mut queue, t0 + 151 * MS, true);
        assert_eq!(late.events, [KeyEvent::CmdDown(t0 + 90 * MS, 7)]);
        assert_eq!(late.keys_up, Some(false)); // still held
        assert!(late.through < t0 + 100 * MS);
    }

    #[test]
    fn a_valid_late_edge_never_lands_before_a_certified_cut() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        let first = drain(&mut queue, t0 + 200 * MS, false);
        // Delivered right after the drain with the worst believable lag.
        queue.command_edge(t0 + 200 * MS, LAG_MAX, true, 1);
        let second = drain(&mut queue, t0 + 400 * MS, true);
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
        let batch = drain(&mut queue, t0 + 300 * MS, false);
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
        let batch = drain(&mut queue, t0 + 800 * MS, false);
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
        let held = drain(&mut queue, t0 + 800 * MS, true);
        assert_eq!(down(&held), 0);
        assert_eq!(held.keys_up, Some(false));
        queue.command_edge(t0 + 900 * MS, 5 * MS, false, 1);
        let released = drain(&mut queue, t0 + 1_000 * MS, false);
        assert!(released.events.is_empty());
        assert_eq!(released.keys_up, Some(true));
    }

    #[test]
    fn disagreement_withholds_then_a_lost_release_cancels() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        queue.command_edge(t0 + 10 * MS, Duration::ZERO, true, 1);
        assert_eq!(down(&drain(&mut queue, t0 + 200 * MS, true)), 1);
        // Physically up, no hook release: wait out the grace period.
        let waiting = drain(&mut queue, t0 + 300 * MS, false);
        assert!(waiting.events.is_empty());
        assert_eq!(waiting.keys_up, Some(false));
        assert_eq!(waiting.through, queue.certified);
        let lost = drain(&mut queue, t0 + 300 * MS + RECONCILE_GRACE, false);
        assert!(lost.events.is_empty());
        assert_eq!(lost.keys_up, Some(false)); // the cancel is not yet certified
        let settled = drain(&mut queue, t0 + 500 * MS, false);
        assert_eq!(settled.events, [KeyEvent::CmdCancel]);
        assert_eq!(settled.keys_up, Some(true));
        assert!(drain(&mut queue, t0 + 600 * MS, false).events.is_empty());
    }

    #[test]
    fn a_release_in_flight_is_waited_for_not_cancelled() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        queue.command_edge(t0 + 10 * MS, Duration::ZERO, true, 1);
        drain(&mut queue, t0 + 200 * MS, true);
        assert!(drain(&mut queue, t0 + 300 * MS, false).events.is_empty());
        queue.command_edge(t0 + 305 * MS, 8 * MS, false, 1);
        let done = drain(&mut queue, t0 + 400 * MS, false);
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
        assert_eq!(drain(&mut queue, t0 + 100 * MS, true).keys_up, Some(false));
        let held = drain(&mut queue, t0 + 100 * MS + RECONCILE_GRACE, true);
        assert!(held.events.is_empty());
        assert_eq!(held.keys_up, Some(false));
        assert_eq!(drain(&mut queue, t0 + 400 * MS, true).keys_up, Some(false));
        // Up, and the hook never said so: the same wait.
        assert_eq!(drain(&mut queue, t0 + 500 * MS, false).keys_up, Some(false));
        let end = t0 + 500 * MS + RECONCILE_GRACE;
        assert_eq!(drain(&mut queue, end, false).keys_up, Some(true));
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
        let used: Vec<_> = drain(&mut queue, t0 + 400 * MS, false)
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
        let batch = drain(&mut queue, t0 + 110 * MS, true);
        assert_eq!(
            batch.events,
            [KeyEvent::Hotkey(Hotkey::Toggle, t0 + 105 * MS)]
        );
        // The edge before the stop is not yet certified, so keys are not up.
        assert_eq!(batch.keys_up, Some(false));
        assert!(batch.through < t0 + 100 * MS);
    }

    #[test]
    fn a_late_press_that_reaches_released_audio_is_a_fault_to_stop_capture() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        drain(&mut queue, t0 + 500 * MS, false); // cut handed out: 440 ms
        // Pressed at 200 ms, reported at 700 ms: audio since was released.
        queue.command_edge(t0 + 700 * MS, 500 * MS, true, 1);
        let batch = drain(&mut queue, t0 + 720 * MS, true);
        assert!(batch.fault);
        assert_eq!(batch.keys_up, Some(false));
        // A lag that cannot be measured is as bad.
        let mut queue = KeyQueue::new(t0);
        queue.command_edge(t0 + 100 * MS, Duration::MAX, true, 1);
        assert!(drain(&mut queue, t0 + 120 * MS, true).fault);
    }

    #[test]
    fn a_late_press_before_the_cut_only_discards() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        queue.command_edge(t0 + 700 * MS, 500 * MS, true, 1);
        let held = drain(&mut queue, t0 + 800 * MS, true);
        // The cut never passed the real press, so nothing released is wrong.
        assert!(!held.fault);
        assert_eq!(held.events, [KeyEvent::CmdCancel]);
        assert_eq!(held.keys_up, Some(false));
    }

    #[test]
    fn a_hold_the_hook_never_saw_end_is_a_discard_then_keys_up_after_the_api_says_up() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        assert!(!drain(&mut queue, t0 + 100 * MS, true).fault);
        let late = drain(&mut queue, t0 + 100 * MS + RECONCILE_GRACE, true);
        assert_eq!(late.keys_up, Some(false));
        let discard = drain(&mut queue, t0 + 400 * MS, true);
        assert_eq!(discard.events, [KeyEvent::CmdCancel]);
    }

    #[test]
    fn a_failing_key_state_api_never_ends_a_hold_the_hook_saw_begin() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        queue.command_edge(t0 + 10 * MS, Duration::ZERO, true, 1);
        // GetAsyncKeyState returns 0 throughout: it never said "down".
        for step in 0..30 {
            let batch = drain(&mut queue, t0 + (100 + 20 * step) * MS, false);
            assert_eq!(batch.keys_up, Some(false), "step {step}");
        }
        // Only the hook's release ends it.
        queue.command_edge(t0 + 800 * MS, Duration::ZERO, false, 1);
        assert_eq!(drain(&mut queue, t0 + 900 * MS, false).keys_up, Some(true));
    }

    #[test]
    fn a_stalled_hook_thread_holds_the_cut_back() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        queue.beat(t0 + 1_000 * MS);
        let batch = queue.drain(t0 + 2_000 * MS, false, false, Vec::with_capacity(CAP));
        // No heartbeat for a second: a press could be waiting inside the hook.
        assert!(batch.through <= t0 + 1_000 * MS - SETTLE);
        queue.beat(t0 + 2_000 * MS);
        let batch = queue.drain(t0 + 2_000 * MS, false, false, Vec::with_capacity(CAP));
        assert_eq!(batch.through, t0 + 2_000 * MS - SETTLE);
    }

    #[test]
    fn a_missed_callback_or_a_full_queue_is_a_fault_not_a_wait() {
        let t0 = Instant::now();
        let mut queue = KeyQueue::new(t0);
        let missed = queue.drain(t0 + 100 * MS, true, true, Vec::with_capacity(CAP));
        assert_eq!(missed.keys_up, Some(false)); // Right Ctrl is down, hook silent
        // Nothing held: the loss is over once the cancel is certified.
        let mut queue = KeyQueue::new(t0);
        queue.beat(t0 + 100 * MS);
        queue.drain(t0 + 100 * MS, false, true, Vec::with_capacity(CAP));
        let after = drain(&mut queue, t0 + 300 * MS, false);
        assert_eq!(after.events, [KeyEvent::CmdCancel]);
        assert_eq!(after.keys_up, Some(true));

        // A full queue drops the event, never grows, and cancels.
        let mut queue = KeyQueue::new(t0);
        let capacity = queue.pending.capacity();
        for _ in 0..CAP + 10 {
            queue.hotkey(Hotkey::NextLanguage, t0 + 5 * MS);
        }
        assert_eq!(queue.pending.capacity(), capacity);
        queue.beat(t0 + 300 * MS);
        let events = Vec::with_capacity(CAP);
        let room = events.capacity();
        let full = queue.drain(t0 + 300 * MS, false, false, events);
        assert_eq!(full.events.capacity(), room);
        assert!(full.events.len() < CAP);
        let after = drain(&mut queue, t0 + 500 * MS, false);
        assert!(after.events.contains(&KeyEvent::CmdCancel));
    }
}
