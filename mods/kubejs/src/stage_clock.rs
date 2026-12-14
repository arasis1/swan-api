//! KubeJS ScheduledEvents one-shots share registration order across both clocks.

use std::time::{SystemTime, UNIX_EPOCH};

enum Deadline {
    Tick(i64),
    Millis(i64),
}

fn current_millis() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_millis() as i64,
        Err(before) => -(before.duration().as_nanos().div_ceil(1_000_000) as i64),
    }
}

pub struct StageClock<T> {
    last_time: Option<i64>,
    pending: Vec<(Deadline, T)>,
}

impl<T> Default for StageClock<T> {
    fn default() -> Self {
        Self {
            last_time: None,
            pending: Vec::new(),
        }
    }
}

impl<T> StageClock<T> {
    /// Numeric scheduleInTicks. Only tick deadlines wait for the first tickAll.
    pub fn schedule(&mut self, delay: i64, target: T) {
        let due = self.last_time.map_or(delay, |time| time.wrapping_add(delay));
        self.pending.push((Deadline::Tick(due), target));
    }

    /// Numeric server.schedule samples wall time separately for every registration.
    pub fn schedule_millis(&mut self, delay: f64, target: T) {
        self.schedule_millis_at(current_millis(), delay, target);
    }

    fn schedule_millis_at(&mut self, now: i64, delay: f64, target: T) {
        // JS Double.longValue() truncates and saturates like Rust's float cast.
        let due = now.wrapping_add(delay as i64);
        self.pending.push((Deadline::Millis(due), target));
    }

    /// Call once at server tick end. Dispatch the returned batch serially outside
    /// the queue borrow, reporting each callback error and continuing the batch.
    pub fn advance(&mut self, game_time: i64) -> Vec<T> {
        self.advance_at(game_time, current_millis())
    }

    fn advance_at(&mut self, game_time: i64, millis: i64) -> Vec<T> {
        if self.last_time.replace(game_time).is_none() {
            for (due, _) in &mut self.pending {
                if let Deadline::Tick(tick) = due {
                    *tick = game_time.wrapping_add(*tick);
                }
            }
        }
        self.pending
            .extract_if(.., |(due, _)| match due {
                Deadline::Tick(tick) => *tick <= game_time,
                Deadline::Millis(end) => *end <= millis,
            })
            .map(|(_, target)| target)
            .collect()
    }

    /// ServerStopped clears both queues and resets the tick origin.
    pub fn clear(&mut self) {
        self.pending.clear();
        self.last_time = None;
    }
}
