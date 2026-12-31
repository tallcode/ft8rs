//! The picker is a snapshot. Playback resolves the exact endpoint again on
//! its own thread, even if the OS changed devices between two scans.
use super::dx;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(super) struct AlertDevice {
    pub id: String,
    // Only a label for a disconnected device. A name is never a selector.
    pub name: String,
}

#[derive(Default)]
pub(super) struct AlertOutputs {
    pub devices: Vec<AlertDevice>,
    scan: Option<JoinHandle<Vec<AlertDevice>>>,
    checked: Option<Instant>,
    test: Option<(String, JoinHandle<bool>)>,
    failed_test: Option<String>,
}

impl AlertOutputs {
    pub fn find(&self, id: &str) -> Option<&AlertDevice> {
        self.devices.iter().find(|device| device.id == id)
    }

    pub fn testing(&self) -> bool {
        self.test.is_some()
    }

    pub fn test_failed(&self, selected: &AlertDevice) -> bool {
        self.failed_test.as_ref() == Some(&selected.id)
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
        self.failed_test = None;
        if let Some(task) = play(&selected.id) {
            self.test = Some((selected.id.clone(), task));
        } else {
            self.failed_test = Some(selected.id.clone());
        }
    }

    pub fn refresh(&mut self) {
        if self.scan.is_some() {
            return;
        }
        let worker = thread::current();
        match thread::Builder::new()
            .name("alert-outputs".into())
            .spawn(move || {
                let devices = dx::alert_devices()
                    .into_iter()
                    .map(|(id, name)| AlertDevice { id, name })
                    .collect();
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
        if self
            .test
            .as_ref()
            .is_some_and(|(_, task)| task.is_finished())
        {
            let (id, task) = self.test.take().unwrap();
            if !task.join().unwrap_or(false) {
                self.failed_test = Some(id);
                self.refresh();
            }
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
