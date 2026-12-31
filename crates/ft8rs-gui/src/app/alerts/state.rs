//! The picker is a snapshot. Playback resolves the exact endpoint again on
//! its own thread, even if the OS changed devices between two scans.
use super::devices::{self, AlertDevice};
use std::collections::HashMap;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Test,
    Notification,
}

struct Playback {
    id: String,
    purpose: Purpose,
    task: JoinHandle<bool>,
    superseded: bool,
}

#[derive(Default)]
pub(in crate::app) struct AlertOutputs {
    pub devices: Vec<AlertDevice>,
    scan: Option<JoinHandle<Vec<AlertDevice>>>,
    checked: Option<Instant>,
    playing: Vec<Playback>,
    failures: HashMap<String, Purpose>,
}

impl AlertOutputs {
    pub fn find(&self, id: &str) -> Option<&AlertDevice> {
        self.devices.iter().find(|device| device.id == id)
    }

    pub fn testing(&self) -> bool {
        self.playing.iter().any(|p| p.purpose == Purpose::Test)
    }

    pub fn test_failed(&self, selected: &AlertDevice) -> bool {
        !self.testing() && self.failures.get(&selected.id) == Some(&Purpose::Test)
    }

    pub fn playback_failed(&self, selected: &AlertDevice) -> bool {
        self.failures.contains_key(&selected.id)
    }

    pub fn notify(
        &mut self,
        selected: &AlertDevice,
        play: impl FnOnce(&str) -> Option<JoinHandle<bool>>,
    ) {
        // The scan is only a UI snapshot. Playback checks the endpoint again.
        self.start(selected, Purpose::Notification, play);
    }

    pub fn start_test(
        &mut self,
        selected: &AlertDevice,
        selector: &str,
        play: impl FnOnce(&str) -> Option<JoinHandle<bool>>,
    ) {
        // Reject stale clicks after changing outputs. The UI can only confirm
        // the saved endpoint, never route a test to an arbitrary device.
        if self.testing()
            || selector.strip_prefix("id:") != Some(&selected.id)
            || self.find(&selected.id).is_none()
        {
            return;
        }
        self.start(selected, Purpose::Test, play);
    }

    fn start(
        &mut self,
        selected: &AlertDevice,
        purpose: Purpose,
        play: impl FnOnce(&str) -> Option<JoinHandle<bool>>,
    ) {
        // Newer attempts on this endpoint own its status. Keep an older test
        // until it finishes so that another test cannot overlap it.
        self.playing.retain_mut(|p| {
            if p.id == selected.id {
                p.superseded = true;
            }
            !p.superseded || p.purpose == Purpose::Test
        });
        if let Some(task) = play(&selected.id) {
            self.playing.push(Playback {
                id: selected.id.clone(),
                purpose,
                task,
                superseded: false,
            });
        } else {
            self.failures.insert(selected.id.clone(), purpose);
        }
    }

    fn poll_playback(&mut self) -> bool {
        let mut failed = false;
        for i in (0..self.playing.len()).rev() {
            if !self.playing[i].task.is_finished() {
                continue;
            }
            let playback = self.playing.swap_remove(i);
            let ok = playback.task.join().unwrap_or(false);
            if playback.superseded {
                continue;
            }
            if ok {
                self.failures.remove(&playback.id);
            } else {
                self.failures.insert(playback.id, playback.purpose);
                failed = true;
            }
        }
        failed
    }

    pub fn refresh(&mut self) {
        if self.scan.is_some() {
            return;
        }
        let worker = thread::current();
        match thread::Builder::new()
            .name("alert-outputs".into())
            .spawn(move || {
                let devices = devices::list();
                worker.unpark();
                devices
            }) {
            Ok(scan) => self.scan = Some(scan),
            Err(error) => {
                self.devices.clear();
                self.checked = Some(Instant::now());
                log::warn!("Cannot refresh alert outputs: {error}");
            }
        }
    }

    pub fn poll(&mut self, watch: bool) {
        if self.poll_playback() {
            self.refresh();
        }
        if self.scan.as_ref().is_some_and(JoinHandle::is_finished) {
            self.devices = self.scan.take().unwrap().join().unwrap_or_default();
            self.checked = Some(Instant::now());
        }
        if watch
            && self
                .checked
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(5))
        {
            self.refresh();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finish_playback(outputs: &mut AlertOutputs) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !outputs.playing.is_empty() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
            outputs.poll_playback();
        }
    }

    #[test]
    fn playback_failure_follows_the_endpoint_until_a_successful_test_or_call() {
        let mut outputs = AlertOutputs::default();
        let a = AlertDevice {
            id: "coreaudio:a".into(),
            name: "USB".into(),
        };
        let b = AlertDevice {
            id: "coreaudio:b".into(),
            name: "USB".into(),
        };
        outputs.devices.extend([a.clone(), b.clone()]);
        outputs.notify(&a, |id| {
            assert_eq!(id, a.id);
            Some(thread::spawn(|| false))
        });
        outputs.notify(&b, |_| None);
        finish_playback(&mut outputs);
        assert!(outputs.playback_failed(&a));
        assert!(!outputs.test_failed(&a));
        assert!(outputs.playback_failed(&b));

        outputs.start_test(&a, "id:coreaudio:a", |_| Some(thread::spawn(|| true)));
        assert!(outputs.playback_failed(&a));
        finish_playback(&mut outputs);
        assert!(!outputs.playback_failed(&a));
        assert!(outputs.playback_failed(&b));

        outputs.notify(&b, |_| Some(thread::spawn(|| true)));
        finish_playback(&mut outputs);
        assert!(!outputs.playback_failed(&b));
    }

    #[test]
    fn stale_completions_cannot_overwrite_a_newer_result_on_the_same_device() {
        let mut outputs = AlertOutputs::default();
        let device = AlertDevice {
            id: "coreaudio:a".into(),
            name: "USB".into(),
        };
        outputs.devices.push(device.clone());
        outputs.start_test(&device, "id:coreaudio:a", |_| Some(thread::spawn(|| true)));
        outputs.notify(&device, |_| None);
        assert!(outputs.testing());
        finish_playback(&mut outputs);
        assert!(outputs.playback_failed(&device));
        assert!(!outputs.test_failed(&device));
        outputs.notify(&device, |_| Some(thread::spawn(|| false)));
        outputs.start_test(&device, "id:coreaudio:a", |_| Some(thread::spawn(|| true)));
        finish_playback(&mut outputs);
        assert!(!outputs.playback_failed(&device));
    }

    #[test]
    fn test_beep_requires_the_same_live_endpoint_and_never_overlaps() {
        let mut outputs = AlertOutputs::default();
        let speakers = AlertDevice {
            id: "coreaudio:speakers".into(),
            name: "USB".into(),
        };
        let radio = AlertDevice {
            id: "coreaudio:radio".into(),
            name: "USB".into(),
        };
        let reject = |_: &str| -> Option<JoinHandle<bool>> { panic!("unexpected playback") };
        outputs.devices.push(radio.clone());
        outputs.start_test(&speakers, "id:coreaudio:speakers", reject);
        outputs.devices.push(speakers.clone());
        for stale in ["", "default", "USB", "id:coreaudio:radio"] {
            outputs.start_test(&speakers, stale, reject);
        }
        outputs.start_test(&speakers, "id:coreaudio:speakers", |id| {
            assert_eq!(id, speakers.id);
            None
        });
        assert!(outputs.test_failed(&speakers));
        assert!(!outputs.test_failed(&radio));
        outputs.start_test(&speakers, "id:coreaudio:speakers", |id| {
            assert_eq!(id, speakers.id);
            Some(thread::spawn(|| true))
        });
        assert!(outputs.testing());
        assert!(!outputs.test_failed(&speakers));
        outputs.start_test(&speakers, "id:coreaudio:speakers", reject);
        let deadline = Instant::now() + Duration::from_secs(2);
        while outputs.testing() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
            outputs.poll(false);
        }
        assert!(!outputs.test_failed(&speakers));
    }
}
