//! Following the MacBook lid for the lid animation (`lid_view` draws it).
//!
//! The lid-angle sensor is "las" on the Apple SPU, HID usage page 0x20,
//! usage 0x8A. Its feature report 1 holds the angle in degrees as a
//! little-endian u16: 0 closed, about 100-130 in use. Reading it needs no
//! permission. Desktop Macs and older MacBooks have no sensor.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::Thread;
use std::time::{Duration, Instant};

use objc2::MainThreadMarker;

use objc2_core_foundation::{CFDictionary, CFIndex, CFNumber, CFRetained, CFString};
use objc2_io_kit::{IOHIDDevice, IOHIDManager, IOHIDReportType, kIOReturnSuccess};

struct LidSensor {
    _manager: CFRetained<IOHIDManager>,
    device: CFRetained<IOHIDDevice>,
}

// SAFETY: IOHIDDevice reports can be read from any thread; the sensor is
unsafe impl Send for LidSensor {}

impl LidSensor {
    /// The sensor, if this Mac has one.
    fn open() -> Option<Self> {
        let manager = IOHIDManager::new(None, 0);
        let key = CFString::from_static_str;
        let matching = CFDictionary::<CFString, CFNumber>::from_slices(
            &[
                &key("VendorID"),
                &key("ProductID"),
                &key("PrimaryUsagePage"),
                &key("PrimaryUsage"),
            ],
            &[
                &CFNumber::new_i32(0x05AC),
                &CFNumber::new_i32(0x8104),
                &CFNumber::new_i32(0x20),
                &CFNumber::new_i32(0x8A),
            ],
        );
        // SAFETY: the dictionary maps CFString keys to CFNumber values, as
        unsafe { manager.set_device_matching(Some(matching.as_opaque())) };
        if manager.open(0) != kIOReturnSuccess {
            return None;
        }
        let devices = manager.devices()?;
        if devices.count() < 1 {
            return None;
        }
        let mut values: Vec<*const c_void> =
            vec![std::ptr::null(); usize::try_from(devices.count()).ok()?];
        // SAFETY: `values` has room for every element of the set.
        unsafe { devices.values(values.as_mut_ptr()) };
        let first = NonNull::new(values[0].cast_mut().cast::<IOHIDDevice>())?;
        // SAFETY: the set holds IOHIDDevice references; retain one for us.
        let device = unsafe { CFRetained::retain(first) };
        if device.open(0) != kIOReturnSuccess {
            return None;
        }
        Some(Self {
            _manager: manager,
            device,
        })
    }

    /// The lid angle in degrees.
    fn angle(&self) -> Option<u16> {
        let mut report = [0u8; 8];
        let mut length: CFIndex = report.len().try_into().ok()?;
        // SAFETY: both pointers point to live, correctly sized buffers.
        let status = unsafe {
            self.device.report(
                IOHIDReportType::Feature,
                1,
                NonNull::new_unchecked(report.as_mut_ptr()),
                NonNull::from(&mut length),
            )
        };
        (status == kIOReturnSuccess && length >= 3)
            .then(|| u16::from_le_bytes([report[1], report[2]]))
    }
}

/// What a reading means for the animation.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Reading {
    /// 0 at rest to 1 nearly shut.
    progress: f64,
    /// Whether the effect is under way, which can hold at progress 0.
    engaged: bool,
}

/// Turns angles into the animation's progress: 0 at rest, 1 nearly shut.
/// It is relative to where the lid usually rests, so it starts as soon as
/// the lid begins to close from any working angle.
#[derive(Debug, Default)]
struct Tracker {
    /// The angle the lid rests at, once known.
    rest: Option<f64>,
    /// A lower angle the lid has stayed at, and since when.
    settling: Option<(u16, Instant)>,
    /// Set once the lid closes past the start, cleared only once it opens
    /// [`Self::RELEASE`] beyond it. Readings are whole degrees and flicker
    /// between two neighbours, so without this margin a lid held at the
    /// start would show and hide the effect over and over.
    engaged: bool,
}

impl Tracker {
    /// How far below the resting angle the effect starts.
    const SLACK: f64 = 6.0;
    /// The effect never starts above this, so shifting a lid that rests
    /// wide open, on a couch or in bed, does not set it off.
    const HIGHEST_START: f64 = 90.0;
    /// The angle at which the effect is complete.
    const SHUT: f64 = 8.0;
    /// Below this, the lid is closing rather than resting.
    const LOWEST_REST: u16 = 45;
    /// How long the lid has to stay put at a lower angle to rest there.
    const SETTLE: Duration = Duration::from_secs(3);
    /// How far above the start the lid has to open to end the effect.
    const RELEASE: f64 = 2.0;

    /// Feeds a reading taken at `now`.
    fn update(&mut self, angle: u16, now: Instant) -> Reading {
        let value = f64::from(angle);
        match self.rest {
            Some(rest) if value <= rest => {
                if angle >= Self::LOWEST_REST {
                    match self.settling {
                        Some((at, since)) if at == angle => {
                            if now.duration_since(since) >= Self::SETTLE {
                                self.rest = Some(value);
                                self.settling = None;
                            }
                        }
                        _ => self.settling = Some((angle, now)),
                    }
                } else {
                    self.settling = None;
                }
            }
            _ => {
                self.rest = Some(value.max(f64::from(Self::LOWEST_REST)));
                self.settling = None;
            }
        }
        let start = self.start();
        if value < start {
            self.engaged = true;
        } else if value >= start + Self::RELEASE {
            self.engaged = false;
        }
        Reading {
            progress: ((start - value) / (start - Self::SHUT)).clamp(0.0, 1.0),
            engaged: self.engaged,
        }
    }

    /// The angle below which the effect begins.
    fn start(&self) -> f64 {
        let rest = self.rest.unwrap_or_else(|| f64::from(Self::LOWEST_REST));
        (rest - Self::SLACK).min(Self::HIGHEST_START)
    }
}

/// Eases the shown progress toward the sensor's, so whole-degree readings
/// become a continuous movement.
#[derive(Debug, Default)]
struct Smoother {
    value: f64,
}

impl Smoother {
    /// How quickly it follows, as a time constant.
    const LAG: f64 = 0.07;

    fn step(&mut self, target: f64, dt: Duration) -> f64 {
        let k = 1.0 - (-dt.as_secs_f64() / Self::LAG).exp();
        self.value += (target - self.value) * k;
        if (target - self.value).abs() < 0.001 {
            self.value = target;
        }
        self.value
    }
}

/// How long the lid counts as moving after its angle last changed. A lid
/// moved slowly reads the same degree for a while; polling stays fast
/// meanwhile, so the effect starts on time when it crosses the start.
const STILL_AFTER: Duration = Duration::from_secs(1);

/// Whether the lid animation is on. The watcher sleeps while it is off.
static ENABLED: AtomicBool = AtomicBool::new(false);
/// The watcher, started the first time the animation is turned on; `None`
/// without a sensor.
static WATCHER: OnceLock<Option<Thread>> = OnceLock::new();

/// Follows the lid while `on`. Nothing else needs the sensor, so it is not
/// read at all while the lid animation is off.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    if on && let Some(watcher) = WATCHER.get_or_init(watch) {
        watcher.unpark();
    }
}

/// Polls the sensor on a background thread and hands the progress to
/// `lid_view` on the main thread: `None` while the effect is hidden. Fast
/// while the lid moves or the effect shows, slow while it rests, not at all
/// while the animation is off.
fn watch() -> Option<Thread> {
    let Some(sensor) = LidSensor::open() else {
        tracing::info!("no lid sensor; the lid animation is off");
        return None;
    };
    let spawned = std::thread::Builder::new()
        .name("obojeno-lid".into())
        .spawn(move || {
            let mut tracker = Tracker::default();
            let mut smoother = Smoother::default();
            let mut reading = Reading::default();
            let mut sent = None;
            let mut last_angle = None;
            let mut moved = None;
            let mut last_tick = Instant::now();
            loop {
                if !ENABLED.load(Ordering::Relaxed) {
                    (tracker, smoother) = (Tracker::default(), Smoother::default());
                    (reading, sent, last_angle, moved) = (Reading::default(), None, None, None);
                    std::thread::park();
                    last_tick = Instant::now();
                    continue;
                }
                let now = Instant::now();
                let angle = sensor.angle();
                if let Some(angle) = angle {
                    reading = tracker.update(angle, now);
                }
                let target = reading.progress;
                let shown = smoother.step(target, now - last_tick);
                last_tick = now;
                let visible = (reading.engaged || shown > 0.0).then_some(shown);
                if visible != sent {
                    sent = visible;
                    dispatch2::DispatchQueue::main().exec_async(move || {
                        if let Some(mtm) = MainThreadMarker::new() {
                            crate::lid_view::progress(visible, mtm);
                        }
                    });
                }
                if angle != last_angle {
                    moved = Some(now);
                }
                last_angle = angle;
                let moving = moved.is_some_and(|at| now.duration_since(at) < STILL_AFTER);
                let pause = if (shown - target).abs() > f64::EPSILON {
                    8
                } else if moving || visible.is_some() {
                    16
                } else {
                    250
                };
                std::thread::sleep(Duration::from_millis(pause));
            }
        });
    match spawned {
        Ok(handle) => Some(handle.thread().clone()),
        Err(e) => {
            tracing::warn!("cannot watch the lid: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Tracker {
        fn progress_at(&mut self, angle: u16, now: Instant) -> f64 {
            self.update(angle, now).progress
        }
    }

    /// Feeds `angles` a frame apart and returns whether the effect was
    /// engaged after each.
    fn engaged(lid: &mut Tracker, start: Instant, angles: &[u16]) -> Vec<bool> {
        let frame = Duration::from_millis(16);
        (0..)
            .zip(angles)
            .map(|(i, &angle)| lid.update(angle, start + frame * i).engaged)
            .collect()
    }

    #[test]
    fn flicker_at_the_start_does_not_toggle_the_effect() {
        let now = Instant::now();
        let mut lid = Tracker::default();
        lid.update(96, now);
        assert!((lid.start() - 90.0).abs() < f64::EPSILON);
        let flicker = [90, 89, 90, 89, 90, 90, 89, 90, 91];
        let states = engaged(&mut lid, now, &flicker);
        assert!(!states[0], "not before the lid closes past the start");
        assert!(states[1..].iter().all(|&on| on), "{states:?}");
        assert!(lid.update(90, now).progress.abs() < f64::EPSILON);
        assert!(!lid.update(92, now).engaged, "ends once it opens 2° beyond");
        assert!(
            !lid.update(90, now).engaged,
            "and stays off back at the start"
        );
        assert!(lid.update(89, now).engaged);
    }

    #[test]
    fn engaged_follows_the_progress_through_a_slow_sweep() {
        let now = Instant::now();
        let mut lid = Tracker::default();
        lid.update(110, now);
        let down: Vec<u16> = (60..=110).rev().collect();
        let states = engaged(&mut lid, now, &down);
        let first = down
            .iter()
            .zip(&states)
            .find(|(_, on)| **on)
            .map(|(a, _)| *a);
        assert_eq!(first, Some(89), "starts just below 90°");
        let up: Vec<u16> = (60..=110).collect();
        let states = engaged(&mut lid, now, &up);
        let last = up
            .iter()
            .zip(&states)
            .filter(|(_, on)| **on)
            .map(|(a, _)| *a)
            .max();
        assert_eq!(last, Some(91), "holds up to 2° above the start");
        let changes = states.windows(2).filter(|w| w[0] != w[1]).count();
        assert_eq!(changes, 1, "one change on the way up: {states:?}");
    }

    #[test]
    fn settling_in_the_margin_ends_the_effect() {
        let start = Instant::now();
        let later = |s| start + Duration::from_secs(s);
        let mut lid = Tracker::default();
        lid.update(96, start);
        assert!(lid.update(89, later(1)).engaged);
        assert!(lid.update(91, later(2)).engaged, "within the margin");
        assert!(lid.update(91, later(4)).engaged, "not settled yet");
        let settled = lid.update(91, later(5));
        assert!(
            !settled.engaged && settled.progress.abs() < f64::EPSILON,
            "rests at 91°"
        );
    }

    #[test]
    fn effect_starts_below_the_resting_angle() {
        let now = Instant::now();
        let mut lid = Tracker::default();
        assert!(lid.progress_at(101, now) < f64::EPSILON);
        assert!(lid.progress_at(96, now) < f64::EPSILON, "within the slack");
        let half = lid.progress_at(49, now);
        assert!((half - 41.0 / 82.0).abs() < 1e-9, "{half}");
        assert!(lid.progress_at(110, now) < f64::EPSILON);
        assert!(lid.progress_at(92, now) < f64::EPSILON, "never above 90°");
        assert!(lid.progress_at(89, now) > 0.0);
        assert!((lid.progress_at(8, now) - 1.0).abs() < f64::EPSILON);
        assert!(lid.progress_at(95, now) < f64::EPSILON);
    }

    #[test]
    fn rests_lower_only_after_staying_there() {
        let start = Instant::now();
        let later = |s| start + Duration::from_secs(s);
        let mut lid = Tracker::default();
        lid.progress_at(110, start);
        assert!(lid.progress_at(80, later(1)) > 0.0);
        assert!(lid.progress_at(80, later(3)) > 0.0, "not settled yet");
        assert!(
            lid.progress_at(80, later(4)) < f64::EPSILON,
            "settled at 80°"
        );
        assert!(lid.progress_at(70, later(5)) > 0.0);
        lid.progress_at(30, later(6));
        assert!(
            (lid.progress_at(30, later(60)) - lid.progress_at(30, later(61))).abs() < f64::EPSILON
        );
        assert!(lid.progress_at(30, later(62)) > 0.5);
    }

    #[test]
    fn first_seen_closing_assumes_the_lowest_rest() {
        let now = Instant::now();
        let mut lid = Tracker::default();
        let t = lid.progress_at(20, now);
        assert!((t - 19.0 / 31.0).abs() < 1e-9, "{t}");
        assert!(lid.progress_at(40, now) < f64::EPSILON);
    }

    #[test]
    fn smoother_glides_to_the_target() {
        let frame = Duration::from_millis(8);
        let mut smoother = Smoother::default();
        let first = smoother.step(1.0, frame);
        assert!(first > 0.0 && first < 0.2, "{first}");
        let mut previous = first;
        for _ in 0..200 {
            let next = smoother.step(1.0, frame);
            assert!(next >= previous);
            previous = next;
        }
        assert!((previous - 1.0).abs() < f64::EPSILON, "reaches it exactly");
    }

    #[test]
    fn reads_a_plausible_angle_when_present() {
        if let Some(sensor) = LidSensor::open() {
            let angle = sensor.angle().expect("the sensor answers");
            eprintln!("lid angle: {angle}°");
            assert!(angle <= 360, "{angle}");
        }
    }
}
