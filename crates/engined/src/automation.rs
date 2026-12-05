//! Macro automation: sequences that wait between actions, who holds a hold
//! button down, and level triggers (a button that presses itself while a
//! level is over a threshold).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use tidepool_proto::ipc::{ChannelMeter, MeterFrame};
use tidepool_proto::macros::{LevelTrigger, MacroAction, MacroId};
use tidepool_proto::model::Target;

use crate::server::ClientId;

/// How often levels are read for triggers (when nothing else reads them
/// sooner).
pub const TRIGGER_EVERY: Duration = Duration::from_millis(20);

/// Who holds a hold button down. It's let go when the last one lets go.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Holder {
    /// An app or Tidepool's window (let go when it disconnects, too).
    Client(ClientId),
    Hotkey,
    Trigger,
    /// A MIDI mapping's control.
    Midi(tidepool_proto::midi::MidiMapId),
}

/// A button's actions being run: the rest of them, after a wait.
pub struct Run {
    pub id: MacroId,
    pub name: String,
    rest: VecDeque<MacroAction>,
    /// When the next action is due.
    pub at: Instant,
    /// Errors since they were last reported.
    pub errors: Vec<String>,
}

impl Run {
    pub fn new(id: MacroId, name: String, actions: Vec<MacroAction>) -> Self {
        Self { id, name, rest: actions.into(), at: Instant::now(), errors: Vec::new() }
    }

    /// The next action to run now. None: done, or waiting until `at`. A
    /// wait at the end is skipped: nothing comes after it.
    pub fn next(&mut self, now: Instant) -> Option<MacroAction> {
        if now < self.at {
            return None;
        }
        match self.rest.pop_front()? {
            MacroAction::Wait { ms } => {
                if !self.rest.is_empty() {
                    self.at = now + Duration::from_millis(ms as u64);
                }
                None
            }
            a => Some(a),
        }
    }

    pub fn done(&self) -> bool {
        self.rest.is_empty()
    }
}

/// One button's level trigger: held while the level is over the threshold,
/// let go once it has stayed under for the release time.
#[derive(Default, Debug)]
pub struct TriggerWatch {
    held: bool,
    under: Duration,
}

impl TriggerWatch {
    /// A level reading `dt` after the previous one. Some(true): press it;
    /// Some(false): let it go.
    pub fn step(&mut self, t: &LevelTrigger, level_db: f32, dt: Duration) -> Option<bool> {
        if level_db > t.above_db {
            self.under = Duration::ZERO;
            if !self.held {
                self.held = true;
                return Some(true);
            }
        } else if self.held {
            self.under += dt;
            if self.under >= Duration::from_millis(t.release_ms as u64) {
                self.held = false;
                self.under = Duration::ZERO;
                return Some(false);
            }
        }
        None
    }
}

fn peak_db(m: &ChannelMeter) -> f32 {
    let p = m.peak[0].max(m.peak[1]);
    if p > 1e-10 {
        20.0 * p.log10()
    } else {
        -200.0
    }
}

/// The peak level of an input or output in a meter frame, dBFS (very low
/// when it isn't there).
pub fn level_of(frame: &MeterFrame, target: Target) -> f32 {
    let m = match target {
        Target::Strip(id) => frame.strips.iter().find(|m| m.id == id),
        Target::Bus(id) => frame.buses.iter().find(|m| m.id == id),
    };
    m.map(peak_db).unwrap_or(-200.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidepool_proto::model::Command;

    #[test]
    fn a_sequence_runs_up_to_each_wait() {
        let mute = MacroAction::Command { command: Command::SetMute { strip: 1, on: true } };
        let wait = |ms| MacroAction::Wait { ms };
        let mut r = Run::new(7, "Seq".into(), vec![mute.clone(), wait(100), MacroAction::RestartAudio, wait(50)]);
        let t0 = Instant::now();
        assert_eq!(r.next(t0), Some(mute));
        assert_eq!(r.next(t0), None, "the wait");
        assert!(!r.done());
        assert_eq!(r.at, t0 + Duration::from_millis(100));
        assert_eq!(r.next(t0 + Duration::from_millis(99)), None, "not yet");
        let t1 = t0 + Duration::from_millis(100);
        assert_eq!(r.next(t1), Some(MacroAction::RestartAudio));
        // The wait at the end: nothing after it, so it's done at once.
        assert_eq!(r.next(t1), None);
        assert!(r.done());
        assert_eq!(r.at, t1, "no time spent on the last wait");
    }

    #[test]
    fn a_trigger_holds_while_over_and_lets_go_after_its_release_time() {
        let t = LevelTrigger { target: Target::Strip(1), above_db: -30.0, release_ms: 100 };
        let mut w = TriggerWatch::default();
        let dt = Duration::from_millis(20);
        assert_eq!(w.step(&t, -50.0, dt), None);
        assert_eq!(w.step(&t, -20.0, dt), Some(true), "over: pressed");
        assert_eq!(w.step(&t, -10.0, dt), None, "still held");
        // A gap between words shorter than the release time keeps it held.
        for _ in 0..4 {
            assert_eq!(w.step(&t, -60.0, dt), None);
        }
        assert_eq!(w.step(&t, -25.0, dt), None, "back over: the time under starts again");
        for _ in 0..4 {
            assert_eq!(w.step(&t, -60.0, dt), None);
        }
        assert_eq!(w.step(&t, -60.0, dt), Some(false), "100 ms under: let go");
        assert_eq!(w.step(&t, -60.0, dt), None);
        assert_eq!(w.step(&t, -30.0, dt), None, "at the threshold isn't over it");
        assert_eq!(w.step(&t, -29.0, dt), Some(true));
    }

    #[test]
    fn levels_from_meter_frames() {
        let m = |id, peak: f32| ChannelMeter { id, peak: [peak, peak / 2.0], rms: [0.0; 2], clip: false, gr_db: 0.0, gate_open: false };
        let frame = MeterFrame { strips: vec![m(1, 0.5), m(2, 0.0)], buses: vec![m(9, 1.0)], ..Default::default() };
        assert!((level_of(&frame, Target::Strip(1)) + 6.02).abs() < 0.01);
        assert_eq!(level_of(&frame, Target::Strip(2)), -200.0, "silence");
        assert_eq!(level_of(&frame, Target::Bus(9)), 0.0);
        assert_eq!(level_of(&frame, Target::Strip(5)), -200.0, "removed");
    }
}
