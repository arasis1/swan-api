//! ScheduledEvents uses registration order across both clocks.

use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{SystemTime, UNIX_EPOCH};
use event::ScheduledEvent;
use mod_api::ServerHost;

fn current_millis() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_millis() as i64,
        Err(before) => -(before.duration().as_nanos().div_ceil(1_000_000) as i64),
    }
}

pub struct StageClock<T> {
    last_time: Option<i64>,
    next_id: i32,
    pending: Vec<(ScheduledEvent, T)>,
}

impl<T> Default for StageClock<T> {
    fn default() -> Self {
        Self {
            last_time: None,
            next_id: 0,
            pending: Vec::new(),
        }
    }
}

impl<T> StageClock<T> {
    /// Numeric scheduleInTicks. Only tick deadlines wait for the first tickAll.
    pub fn schedule(&mut self, delay: i64, target: T) {
        self.register(delay, true, false, target, 0);
    }

    /// Numeric server.schedule samples wall time separately for every registration.
    pub fn schedule_millis(&mut self, delay: f64, target: T) {
        self.schedule_millis_at(current_millis(), delay, target);
    }

    fn schedule_millis_at(&mut self, now: i64, delay: f64, target: T) {
        // JS Double.longValue() truncates and saturates like Rust's float cast.
        self.register(delay as i64, false, false, target, now);
    }

    fn register(&mut self, timer: i64, ticks: bool, repeating: bool, target: T, now: i64) -> i32 {
        self.next_id = self.next_id.wrapping_add(1);
        let mut event = ScheduledEvent::new(self.next_id, ticks, repeating, timer);
        if !ticks || self.last_time.is_some() {
            event.reschedule(self.last_time.unwrap_or_default(), now);
        }
        self.pending.push((event, target));
        self.next_id
    }

    /// Call once at server tick end. Dispatch the returned batch serially outside
    /// the queue borrow, reporting each callback error and continuing the batch.
    pub fn advance(&mut self, game_time: i64) -> Vec<T> {
        self.advance_at(game_time, current_millis())
    }

    fn begin_tick(&mut self, game_time: i64) -> usize {
        if self.last_time.replace(game_time).is_none() {
            for (event, _) in &mut self.pending {
                if event.of_ticks() {
                    event.reschedule(game_time, 0);
                }
            }
        }
        self.pending.len()
    }

    fn advance_at(&mut self, game_time: i64, millis: i64) -> Vec<T> {
        self.begin_tick(game_time);
        self.pending
            .extract_if(.., |(event, _)| event.is_due(game_time, millis))
            .map(|(_, target)| target)
            .collect()
    }

    /// ServerStopped clears both queues and resets the tick origin.
    pub fn clear(&mut self) {
        self.pending.clear();
        self.last_time = None;
    }
}

/// Native equivalent of TickDuration and java.time.Duration.toMillis().
#[derive(Clone, Copy, Debug)]
pub enum Delay {
    Ticks(i64),
    Millis(i64),
}

type Callback = Box<dyn FnMut(&mut dyn ServerHost, Event) -> Result<(), String>>;
type Callbacks<T> = RefCell<StageClock<Option<T>>>;

thread_local! {
    // The server's ScheduledServerEvent.EVENTS. Both time bases use this clock.
    static SERVER: Callbacks<Callback> = RefCell::default();
}

/// Server-thread handle. A callback can also cancel a later event in the same tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event(i32);

impl Event {
    pub fn id(self) -> i32 { self.0 }

    fn update(self, f: impl FnOnce(&mut ScheduledEvent, i64)) {
        SERVER.with_borrow_mut(|clock| {
            let tick = clock.last_time.unwrap_or_default();
            if let Some((event, _)) = clock.pending.iter_mut().find(|(e, _)| e.id() == self.0) {
                f(event, tick);
            }
        });
    }

    pub fn clear(self) { clear(self.0); }

    pub fn set_repeating(self, repeating: bool) {
        self.update(|event, _| event.set_repeating(repeating));
    }

    /// Changing the deadline alone does not retain a completed one-shot.
    pub fn reschedule(self) -> Self {
        self.update(|event, tick| event.reschedule(tick, current_millis()));
        self
    }

    pub fn reschedule_after(self, timer: i64) -> Self {
        self.update(|event, tick| event.reschedule_after(timer, tick, current_millis()));
        self
    }
}

pub fn clear(id: i32) {
    Event(id).update(|event, _| event.clear());
}

pub fn schedule_in_ticks(ticks: i64, callback: impl FnMut(&mut dyn ServerHost, Event)
    -> Result<(), String> + 'static) -> Event {
    schedule(Delay::Ticks(ticks), callback)
}

pub fn schedule(delay: Delay, callback: impl FnMut(&mut dyn ServerHost, Event)
    -> Result<(), String> + 'static) -> Event {
    register_callback(delay, false, Box::new(callback))
}

pub fn set_interval(delay: Delay, callback: impl FnMut(&mut dyn ServerHost, Event)
    -> Result<(), String> + 'static) -> Event {
    register_callback(delay, true, Box::new(callback))
}

fn register_callback(delay: Delay, repeating: bool, callback: Callback) -> Event {
    let (timer, ticks, now) = match delay {
        Delay::Ticks(ticks) => (ticks, true, 0),
        Delay::Millis(ms) => (ms, false, current_millis()),
    };
    SERVER.with_borrow_mut(|clock| Event(clock.register(timer, ticks, repeating, Some(callback), now)))
}

// Freeze only the length. Leaving each event in place keeps cancellation and
// deadline changes visible until its turn. No queue borrow crosses a callback.
fn dispatch<T>(clock: &Callbacks<T>, tick: i64, mut now: impl FnMut() -> i64,
    mut run: impl FnMut(&mut T, Event) -> Result<(), String>) {
    let millis = now();
    let count = clock.borrow_mut().begin_tick(tick);
    for index in 0..count {
        let (mut callback, id) = {
            let mut queue = clock.borrow_mut();
            let (event, slot) = &mut queue.pending[index];
            if !event.is_due(tick, millis) { continue; }
            let Some(callback) = slot.take() else { continue };
            (callback, Event(event.id()))
        };
        match catch_unwind(AssertUnwindSafe(|| run(&mut callback, id))) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => eprintln!("[KubeJS] Error occurred while handling scheduled event callback: {error}"),
            Err(_) => eprintln!("[KubeJS] scheduled event {} panicked", id.id()),
        }
        let mut queue = clock.borrow_mut();
        let (event, slot) = &mut queue.pending[index];
        let end = if event.repeating() && !event.of_ticks() { now() } else { millis };
        if event.finish(tick, end) {
            *slot = Some(callback);
        }
    }
    clock.borrow_mut().pending.retain(|(event, slot)| !event.is_cleared() && slot.is_some());
}

pub(crate) fn post_tick(host: &mut dyn ServerHost) {
    let Some(tick) = host.level("minecraft:overworld").and_then(|level| level.game_time(host))
        else { return };
    SERVER.with(|clock| dispatch(clock, tick, current_millis, |callback, event| callback(host, event)));
}

pub(crate) fn reset() {
    SERVER.with_borrow_mut(StageClock::clear);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_jobs_share_order_and_rebase_only_ticks() {
        let mut clock = StageClock::default();
        clock.schedule(2, "first");
        clock.schedule_millis_at(500, 2.9, "second");
        clock.schedule(2, "third");
        assert!(clock.advance_at(100, 501).is_empty());
        assert_eq!(clock.advance_at(102, 502), ["first", "second", "third"]);
        clock.schedule(0, "nested");
        assert_eq!(clock.advance_at(102, 502), ["nested"]);
        clock.schedule(1, "discard");
        clock.clear();
        clock.schedule(1, "new");
        assert!(clock.advance_at(900, 999).is_empty());
        assert_eq!(clock.advance_at(901, 999), ["new"]);
    }

    #[test]
    fn handle_changes_and_nested_registration_are_visible_without_reborrowing() {
        reset();
        let first = schedule_in_ticks(0, |_, _| Ok(()));
        let later = schedule_in_ticks(0, |_, _| Ok(()));
        let interval = set_interval(Delay::Ticks(0), |_, _| Ok(()));
        let mut nested = None;
        let mut seen = vec![];
        SERVER.with(|clock| {
            dispatch(clock, 10, || 50, |_, event| {
                seen.push(event);
                if event == first {
                    later.clear();
                    event.reschedule_after(0);
                    nested = Some(schedule_in_ticks(0, |_, _| Ok(())));
                    return Err("one-shot failed".into());
                }
                event.reschedule_after(2);
                Err("interval failed".into())
            });
            assert_eq!(seen, [first, interval]);
            dispatch(clock, 11, || 51, |_, event| { seen.push(event); Ok(()) });
            assert_eq!(seen, [first, interval, nested.unwrap()]);
            dispatch(clock, 12, || 52, |_, event| {
                seen.push(event);
                event.clear();
                Ok(())
            });
            assert_eq!(seen.last(), Some(&interval));
            assert!(clock.borrow().pending.is_empty());
        });
        reset();
        let next = schedule_in_ticks(1, |_, _| Ok(()));
        assert_eq!(next.id(), nested.unwrap().id().wrapping_add(1));
        reset();
    }

    #[test]
    fn interval_uses_completion_time_and_keeps_position_after_unwind() {
        let clock = Callbacks::default();
        clock.borrow_mut().register(5, false, true, Some(1), 100);
        clock.borrow_mut().register(5, false, false, Some(2), 100);
        clock.borrow_mut().register(15, false, false, Some(3), 100);
        let mut samples = [105, 110].into_iter();
        let mut seen = vec![];
        dispatch(&clock, 1, || samples.next().unwrap(), |job, _| {
            seen.push(*job);
            if *job == 1 { panic!("callback failure"); }
            Ok(())
        });
        assert_eq!(seen, [1, 2]);
        dispatch(&clock, 2, || 114, |job, _| { seen.push(*job); Ok(()) });
        assert_eq!(seen, [1, 2]);
        dispatch(&clock, 3, || 115, |job, _| { seen.push(*job); Ok(()) });
        assert_eq!(seen, [1, 2, 1, 3]);
    }
}

mod event {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) struct ScheduledEvent {
        id: i32,
        of_ticks: bool,
        repeating: bool,
        timer: i64,
        deadline: i64,
        cleared: bool,
    }

    impl ScheduledEvent {
        pub(super) fn new(id: i32, of_ticks: bool, repeating: bool, timer: i64) -> Self {
            Self {
                id,
                of_ticks,
                repeating,
                timer,
                deadline: 0,
                cleared: false,
            }
        }

        pub(super) fn set_repeating(&mut self, repeating: bool) {
            self.repeating = repeating;
        }

        pub(super) fn id(&self) -> i32 {
            self.id
        }

        pub(super) fn of_ticks(&self) -> bool {
            self.of_ticks
        }

        pub(super) fn repeating(&self) -> bool {
            self.repeating
        }

        pub(super) fn timer(&self) -> i64 {
            self.timer
        }

        pub(super) fn deadline(&self) -> i64 {
            self.deadline
        }

        pub(super) fn is_cleared(&self) -> bool {
            self.cleared
        }

        fn sample(&self, tick: i64, millis: i64) -> i64 {
            if self.of_ticks {
                tick
            } else {
                millis
            }
        }

        pub(super) fn reschedule(&mut self, tick: i64, millis: i64) {
            self.deadline = self.sample(tick, millis).wrapping_add(self.timer());
        }

        pub(super) fn reschedule_after(&mut self, timer: i64, tick: i64, millis: i64) {
            self.timer = timer;
            self.reschedule(tick, millis);
        }

        pub(super) fn clear(&mut self) {
            self.cleared = true;
        }

        pub(super) fn is_due(&self, tick: i64, millis: i64) -> bool {
            !self.cleared && self.deadline() <= self.sample(tick, millis)
        }

        pub(super) fn finish(&mut self, tick: i64, millis: i64) -> bool {
            if self.cleared || !self.repeating {
                return false;
            }
            self.reschedule(tick, millis);
            true
        }
    }

    #[cfg(test)]
    mod tests {
        use super::ScheduledEvent;

        #[test]
        fn tick_one_shot_lifecycle() {
            let mut ev = ScheduledEvent::new(1, true, false, 20);
            assert_eq!(ev.id(), 1);
            assert!(ev.of_ticks());
            assert!(!ev.repeating());
            assert_eq!(ev.timer(), 20);
            assert_eq!(ev.deadline(), 0);
            assert!(!ev.is_cleared());

            ev.reschedule(100, 9_999);
            assert_eq!(ev.deadline(), 120);
            assert!(!ev.is_due(119, 9_999));
            assert!(ev.is_due(120, 0));
            assert!(ev.is_due(121, 0));

            assert!(!ev.finish(120, 0));
        }

        #[test]
        fn millis_repeating_lifecycle_and_reschedule_after() {
            let mut ev = ScheduledEvent::new(2, false, true, 500);
            assert!(!ev.of_ticks());
            assert!(ev.repeating());
            assert_eq!(ev.timer(), 500);

            ev.reschedule(999, 1_000);
            assert_eq!(ev.deadline(), 1_500);
            assert!(!ev.is_due(9_999, 1_499));
            assert!(ev.is_due(0, 1_500));

            assert!(ev.finish(0, 1_500));
            assert_eq!(ev.deadline(), 2_000);

            ev.reschedule_after(250, 0, 2_000);
            assert_eq!(ev.timer(), 250);
            assert_eq!(ev.deadline(), 2_250);
            assert!(!ev.is_due(0, 2_249));
            assert!(ev.is_due(0, 2_250));

            assert!(ev.finish(0, 2_250));
            assert_eq!(ev.deadline(), 2_500);
        }

        #[test]
        fn manual_reschedule_does_not_make_one_shot_repeat() {
            let mut ev = ScheduledEvent::new(3, true, false, 10);
            ev.reschedule(50, 0);
            assert_eq!(ev.deadline(), 60);

            ev.reschedule_after(15, 60, 0);
            assert_eq!(ev.timer(), 15);
            assert_eq!(ev.deadline(), 75);
            assert!(!ev.repeating());

            assert!(!ev.finish(60, 0));
        }

        #[test]
        fn clear_permanently_disables_execution_and_retention() {
            let mut ev = ScheduledEvent::new(4, true, true, 10);
            ev.reschedule(100, 0);
            ev.clear();

            assert!(ev.is_cleared());
            assert!(!ev.is_due(110, 0));
            assert!(!ev.is_due(i64::MAX, i64::MAX));
            assert!(!ev.finish(110, 0));

            ev.reschedule_after(1, 110, 0);
            assert!(ev.is_cleared());
            assert!(!ev.is_due(111, 0));
            assert!(!ev.finish(111, 0));
        }

        #[test]
        fn wrapping_java_long_arithmetic() {
            let mut pos = ScheduledEvent::new(5, true, true, 5);
            pos.reschedule(i64::MAX - 2, 0);
            assert_eq!(pos.deadline(), i64::MIN + 2);
            assert!(pos.is_due(i64::MAX - 2, 0));
            assert!(pos.finish(i64::MAX - 2, 0));
            assert_eq!(pos.deadline(), i64::MIN + 2);

            let mut neg = ScheduledEvent::new(6, false, false, -5);
            neg.reschedule(0, i64::MIN + 2);
            assert_eq!(neg.deadline(), i64::MAX - 2);
            assert!(!neg.is_due(0, i64::MIN + 2));
        }
    }
}
