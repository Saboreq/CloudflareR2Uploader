//! Transfer speed and limits on how often progress is reported.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

/// Smoothed speed. The caller passes the time, so tests do not have to wait.
#[derive(Debug)]
pub struct SpeedEstimator {
    last_bytes: u64,
    last_time: Instant,
    speed: Option<f64>,
}

impl SpeedEstimator {
    const SMOOTHING: f64 = 0.25;
    const MIN_INTERVAL: Duration = Duration::from_millis(400);

    /// `already_done` is not counted as transferred now, for example when an upload resumes.
    pub fn new(already_done: u64, now: Instant) -> Self {
        Self {
            last_bytes: already_done,
            last_time: now,
            speed: None,
        }
    }

    pub fn report(&mut self, total: u64, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last_time);
        if elapsed < Self::MIN_INTERVAL {
            return;
        }
        let current = total.saturating_sub(self.last_bytes) as f64 / elapsed.as_secs_f64();
        self.speed = Some(match self.speed {
            Some(speed) => speed * (1.0 - Self::SMOOTHING) + current * Self::SMOOTHING,
            None => current,
        });
        self.last_bytes = total;
        self.last_time = now;
    }

    /// Forgets the speed during a pause, so the first value afterwards is not an average with zero.
    pub fn mark_idle(&mut self, now: Instant) {
        self.speed = None;
        self.last_time = now;
    }

    pub fn bytes_per_second(&self) -> f64 {
        self.speed.unwrap_or(0.0)
    }
}

/// Lets a report through at most once per interval.
#[derive(Debug)]
pub struct Throttle {
    interval: Duration,
    last: Mutex<Option<Instant>>,
}

impl Throttle {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            last: Mutex::new(None),
        }
    }

    /// `force` is for final reports, which must never be dropped.
    pub fn allow(&self, now: Instant, force: bool) -> bool {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let due = last.is_none_or(|last| now.saturating_duration_since(last) >= self.interval);
        if due || force {
            *last = Some(now);
        }
        due || force
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_is_smoothed_and_ignores_resumed_bytes() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut speed = SpeedEstimator::new(1000, start);
        speed.report(1100, at(100));
        assert_eq!(speed.bytes_per_second(), 0.0, "too early to tell");
        speed.report(2000, at(1000));
        assert_eq!(speed.bytes_per_second(), 1000.0);
        speed.report(4000, at(2000));
        assert_eq!(speed.bytes_per_second(), 1250.0);
        speed.mark_idle(at(9000));
        speed.report(5000, at(10_000));
        assert_eq!(speed.bytes_per_second(), 1000.0);
    }

    #[test]
    fn throttle_drops_bursts_but_not_final_reports() {
        let start = Instant::now();
        let throttle = Throttle::new(Duration::from_millis(100));
        assert!(throttle.allow(start, false));
        assert!(!throttle.allow(start + Duration::from_millis(50), false));
        assert!(throttle.allow(start + Duration::from_millis(60), true));
        assert!(!throttle.allow(start + Duration::from_millis(120), false));
        assert!(throttle.allow(start + Duration::from_millis(160), false));
    }
}
