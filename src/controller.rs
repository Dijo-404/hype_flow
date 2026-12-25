use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub const DOUBLE_PRESS: Duration = Duration::from_millis(300);
pub type Transcript = (String, String, Option<String>, bool, Instant);

#[derive(Debug)]
pub struct Job {
    pub generation: u64,
    pub cancelled: Arc<AtomicBool>,
    pub target: Option<Value>,
    cut_short: bool,
    outcome: Option<anyhow::Result<Transcript>>,
}

#[derive(Debug)]
pub struct Session {
    pub phase: &'static str,
    pub generation: u64,
    pub ready: bool,
    pub busy: bool,
    pub unloaded: bool,
    pub closing: bool,
    pub jobs: VecDeque<Job>,
    pub delivering: Option<Arc<AtomicBool>>,
    pub lesson: Option<u64>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            phase: "loading",
            generation: 0,
            ready: false,
            busy: false,
            unloaded: false,
            closing: false,
            jobs: VecDeque::new(),
            delivering: None,
            lesson: None,
        }
    }
}

impl Session {
    pub fn capturing(&self) -> bool {
        matches!(self.phase, "starting" | "recording")
    }

    pub fn unfinished(&self) -> bool {
        self.delivering.is_some() || !self.jobs.is_empty()
    }

    pub fn occupied(&self) -> bool {
        self.busy || self.capturing() || self.unfinished()
    }

    pub fn accidental(&self, since_last_press: Duration) -> bool {
        self.phase != "idle" && since_last_press < DOUBLE_PRESS
            || self.jobs.back().is_some_and(|job| job.cut_short)
    }

    pub fn start(&mut self) -> Option<u64> {
        if !self.ready || self.busy || self.capturing() || self.closing {
            return None;
        }
        self.generation += 1;
        self.phase = "starting";
        Some(self.generation)
    }

    pub fn start_lesson(&mut self) -> Option<u64> {
        if self
            .jobs
            .iter()
            .any(|job| self.lesson == Some(job.generation))
        {
            return None;
        }
        self.lesson = Some(self.start()?);
        self.lesson
    }

    pub fn newest_is_lesson(&self) -> bool {
        let newest = if self.capturing() {
            Some(self.generation)
        } else {
            self.jobs.back().map(|job| job.generation)
        };
        newest.is_some() && newest == self.lesson
    }

    pub fn frame(&mut self, generation: u64) -> bool {
        if self.current(generation) && self.capturing() {
            self.phase = "recording";
            true
        } else {
            false
        }
    }

    pub fn stop(&mut self, target: Option<Value>, cut_short: bool) -> Option<Arc<AtomicBool>> {
        if !self.capturing() {
            return None;
        }
        self.phase = "transcribing";
        Some(self.queue(target, cut_short))
    }

    pub fn queue(&mut self, target: Option<Value>, cut_short: bool) -> Arc<AtomicBool> {
        let cancelled = Arc::new(AtomicBool::new(false));
        self.jobs.push_back(Job {
            generation: self.generation,
            cancelled: cancelled.clone(),
            target,
            cut_short,
            outcome: None,
        });
        cancelled
    }

    pub fn finish(&mut self, generation: u64, outcome: anyhow::Result<Transcript>) {
        let mut jobs = self.jobs.iter_mut();
        if let Some(job) = jobs.find(|job| job.generation == generation) {
            job.outcome = Some(outcome);
        }
    }

    pub fn next_outcome(&mut self) -> Option<(Job, anyhow::Result<Transcript>)> {
        if self.delivering.is_some() {
            return None;
        }
        let outcome = self.jobs.front_mut()?.outcome.take()?;
        Some((self.jobs.pop_front()?, outcome))
    }

    pub fn current(&self, generation: u64) -> bool {
        !self.closing && generation == self.generation
    }

    pub fn cancel(&mut self) -> bool {
        if !self.capturing() {
            let Some(job) = self.jobs.pop_back() else {
                return false;
            };
            job.cancelled.store(true, Ordering::Release);
        }
        self.generation += 1;
        self.phase = "idle";
        true
    }

    pub fn close(&mut self) {
        self.closing = true;
        self.generation += 1;
        let jobs = self.jobs.drain(..).map(|job| job.cancelled);
        for cancelled in jobs.chain(self.delivering.take()) {
            cancelled.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn idle() -> Session {
        Session {
            ready: true,
            phase: "idle",
            ..Session::default()
        }
    }

    fn heard(text: &str) -> anyhow::Result<Transcript> {
        Ok((text.into(), text.into(), None, false, Instant::now()))
    }

    fn dictate(state: &mut Session, window: u64) -> (u64, Arc<AtomicBool>) {
        let generation = state.start().unwrap();
        assert!(state.frame(generation));
        let target = Some(json!({ "id": window }));
        (generation, state.stop(target, false).unwrap())
    }

    #[test]
    fn stop_only_once_and_reject_old_microphone_callbacks() {
        let mut state = idle();
        let (old, _) = dictate(&mut state, 1);
        assert!(state.stop(None, false).is_none());
        assert!(state.cancel());
        let new = state.start().unwrap();
        assert!(!state.frame(old));
        assert!(state.frame(new));
    }

    #[test]
    fn cancelled_decode_cannot_deliver_and_delivery_cannot_claim_cancellation() {
        let mut state = idle();
        let (generation, cancelled) = dictate(&mut state, 1);
        assert!(state.cancel() && cancelled.load(Ordering::Acquire));
        state.finish(generation, heard("late"));
        assert!(state.next_outcome().is_none());
        let (generation, _) = dictate(&mut state, 1);
        state.finish(generation, heard("words"));
        let (job, _) = state.next_outcome().unwrap();
        state.delivering = Some(job.cancelled.clone());
        assert!(!state.cancel() && !job.cancelled.load(Ordering::Acquire));
        state.close();
        assert!(job.cancelled.load(Ordering::Acquire));
        assert!(!state.current(state.generation));
    }

    #[test]
    fn cancel_without_running_dictation_changes_nothing() {
        for phase in ["idle", "done", "error", "loading", "delivering"] {
            let mut state = Session {
                phase,
                generation: 7,
                ..idle()
            };
            assert!(!state.cancel(), "{phase}");
            assert_eq!((state.phase, state.generation), (phase, 7));
        }
    }

    #[test]
    fn dictations_overlap_and_deliver_in_spoken_order_to_their_own_windows() {
        let mut state = idle();
        let (first, _) = dictate(&mut state, 1);
        let (second, _) = dictate(&mut state, 2);
        assert!(state.occupied());
        state.finish(second, heard("second"));
        assert!(state.next_outcome().is_none());
        state.finish(first, heard("first"));
        let (job, outcome) = state.next_outcome().unwrap();
        assert_eq!(job.target.unwrap()["id"], 1);
        assert_eq!(outcome.unwrap().0, "first");
        state.delivering = Some(job.cancelled);
        assert!(state.start().is_some());
        assert!(state.next_outcome().is_none());
        state.delivering = None;
        let (job, outcome) = state.next_outcome().unwrap();
        assert_eq!(job.target.unwrap()["id"], 2);
        assert_eq!(outcome.unwrap().0, "second");
        assert!(!state.unfinished() && state.occupied());
    }

    #[test]
    fn a_double_press_or_a_late_stop_does_not_start_another_recording() {
        let mut state = idle();
        assert!(!state.accidental(Duration::from_millis(100)));
        state.phase = "done";
        assert!(state.accidental(Duration::from_millis(100)));
        assert!(!state.accidental(DOUBLE_PRESS));
        dictate(&mut state, 1);
        assert!(!state.accidental(DOUBLE_PRESS));
        state.start().unwrap();
        state.stop(None, true).unwrap();
        assert!(state.accidental(Duration::from_secs(1)));
    }

    #[test]
    fn a_setup_reading_is_told_apart_from_a_dictation() {
        let mut state = idle();
        assert!(!state.newest_is_lesson());
        state.start().unwrap();
        assert!(!state.newest_is_lesson() && state.start_lesson().is_none());
        state.stop(None, false).unwrap();
        let lesson = state.start_lesson().unwrap();
        assert!(state.newest_is_lesson());
        state.stop(None, false).unwrap();
        assert!(state.newest_is_lesson() && state.start_lesson().is_none());
        assert_eq!(state.lesson, Some(lesson));
        state.start().unwrap();
        assert!(!state.newest_is_lesson());
        state.stop(None, false).unwrap();
        assert!(!state.newest_is_lesson());
        assert!(state.cancel() && state.newest_is_lesson());
        assert!(state.cancel() && !state.newest_is_lesson());
        assert!(state.start_lesson().is_some());
    }

    #[test]
    fn cancel_drops_only_the_newest_dictation() {
        let mut state = idle();
        let (first, kept) = dictate(&mut state, 1);
        let (_, dropped) = dictate(&mut state, 1);
        state.start().unwrap();
        assert!(state.cancel());
        assert!(!dropped.load(Ordering::Acquire) && state.jobs.len() == 2);
        assert!(state.cancel());
        assert!(dropped.load(Ordering::Acquire) && !kept.load(Ordering::Acquire));
        state.finish(first, heard("first"));
        assert!(state.next_outcome().is_some());
    }
}
