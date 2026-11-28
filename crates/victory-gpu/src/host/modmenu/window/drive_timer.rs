use std::cell::RefCell;
use std::time::{Duration, Instant};

use super::{Action, HWND, refresh, status};

#[derive(Default)]
struct DriveTimer {
    started_at: Option<Instant>,
    recorded: Duration,
    lap_start: Duration,
    laps: usize,
    last_lap: Option<Duration>,
    best_lap: Option<Duration>,
}

impl DriveTimer {
    fn elapsed(&self, now: Instant) -> Duration {
        self.recorded + self.started_at.map_or(Duration::ZERO, |t| now - t)
    }

    fn toggle(&mut self, now: Instant) {
        if let Some(start) = self.started_at.take() {
            self.recorded += now - start;
        } else {
            self.started_at = Some(now);
        }
    }

    fn lap(&mut self, now: Instant) -> Option<Duration> {
        self.started_at?;
        let elapsed = self.elapsed(now);
        let split = elapsed - self.lap_start;
        self.lap_start = elapsed;
        self.laps += 1;
        self.last_lap = Some(split);
        self.best_lap = Some(self.best_lap.map_or(split, |best| best.min(split)));
        Some(split)
    }
}

thread_local! {
    static TIMER: RefCell<DriveTimer> = RefCell::default();
}

fn clock(time: Duration) -> String {
    let secs = time.as_secs();
    format!("{:02}:{:02}.{}", secs / 60, secs % 60, time.subsec_millis() / 100)
}

pub(super) fn rows() -> Vec<(Action, String)> {
    TIMER.with_borrow(|timer| {
        let elapsed = timer.elapsed(Instant::now());
        let command = if timer.started_at.is_some() {
            "Pause"
        } else if elapsed.is_zero() {
            "Start"
        } else {
            "Resume"
        };
        let mut rows = vec![
            (Action::DriveClock, format!("{}  ·  {command}", clock(elapsed))),
            (Action::DriveLap, format!("Lap {}  ·  Mark lap", timer.laps + 1)),
        ];
        if let (Some(last), Some(best)) = (timer.last_lap, timer.best_lap) {
            rows.push((Action::DriveSummary, format!("Last {}  ·  Best {}", clock(last), clock(best))));
        }
        rows.push((Action::DriveReset, "Reset timer and laps".into()));
        rows
    })
}

pub(super) fn activate(hwnd: HWND, action: Action) {
    let note = TIMER.with_borrow_mut(|timer| {
        let now = Instant::now();
        match action {
            Action::DriveClock => {
                timer.toggle(now);
                if timer.started_at.is_some() { "Timer running." } else { "Timer paused." }.into()
            }
            Action::DriveLap => match timer.lap(now) {
                Some(split) => format!("Lap {} recorded in {}.", timer.laps, clock(split)),
                None => "Start or resume the timer to mark a lap.".into(),
            },
            Action::DriveReset => {
                *timer = DriveTimer::default();
                "Timer and laps cleared.".into()
            }
            _ => unreachable!(),
        }
    });
    status(hwnd, &note);
    refresh(hwnd, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lap_times_exclude_pauses_and_track_the_fastest_split() {
        let mut timer = DriveTimer::default();
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        assert_eq!(timer.lap(at(0)), None);
        timer.toggle(at(0));
        assert_eq!(timer.lap(at(4)), Some(Duration::from_secs(4)));
        timer.toggle(at(5));
        assert_eq!(timer.elapsed(at(15)), Duration::from_secs(5));
        assert_eq!(timer.lap(at(15)), None);
        timer.toggle(at(20));
        assert_eq!(timer.lap(at(21)), Some(Duration::from_secs(2)));
        assert_eq!(timer.elapsed(at(21)), Duration::from_secs(6));
        assert_eq!(timer.best_lap, timer.last_lap);
        assert_eq!(timer.laps, 2);
        assert_eq!(clock(Duration::from_millis(62_345)), "01:02.3");
    }
}
