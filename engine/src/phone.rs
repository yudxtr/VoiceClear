//! The microphone of a phone, arriving over the network in numbered packets.

use crate::engine::{lock, Capture};
use crate::{HOP, SAMPLE_RATE};
use rtrb::{Producer, RingBuffer};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::Thread;
use std::time::{Duration, Instant};

/// The microphone name in the settings that stands for the phone.
pub const PHONE: &str = "My phone";
/// The longest name a user can give their phone.
pub const LONGEST_NAME: usize = 40;
/// Without packets for this long, silence takes over, so sounds from the soundboard still play.
const QUIET: Duration = Duration::from_millis(200);
/// Longer gaps are not filled: that would only add delay.
const LONGEST_GAP: u32 = 10;

#[derive(Default)]
pub struct PhoneInput {
    connected: AtomicBool,
    line: Mutex<Option<Line>>,
}

struct Line {
    tx: Producer<f32>,
    wake: Thread,
    /// The number the next packet should have, if there was one before.
    next: Option<u32>,
    heard: Instant,
    last: f32,
}

impl Line {
    fn push(&mut self, samples: impl Iterator<Item = f32>) {
        for v in samples {
            // A full queue means the DSP thread stalled; dropping is all we can do.
            let _ = self.tx.push(v);
            self.last = v;
        }
    }

    /// Silence that begins softly, because a jump would click.
    fn silence(&mut self, length: usize) {
        let mut v = self.last;
        self.push((0..length).map(|_| {
            v = if v.abs() < 1e-4 { 0.0 } else { v * 0.95 };
            v
        }));
    }
}

impl PhoneInput {
    pub fn connected(&self) -> bool {
        self.connected.load(Relaxed)
    }

    pub fn set_connected(&self, on: bool) {
        self.connected.store(on, Relaxed);
        if let Some(l) = lock(&self.line).as_mut() {
            // Another phone counts its packets from the start.
            l.next = None;
        }
    }

    /// Takes one packet of 48 kHz samples. Lost packets become silence and late ones are dropped.
    pub fn packet(&self, number: u32, samples: &[f32]) {
        let mut line = lock(&self.line);
        let Some(l) = line.as_mut() else { return };
        let lost = l.next.map_or(0, |next| number.wrapping_sub(next));
        if lost > u32::MAX / 2 {
            return;
        }
        if (1..=LONGEST_GAP).contains(&lost) {
            l.silence(lost as usize * samples.len());
        }
        let soft = l.next.is_none() || lost > 0;
        let rise = |i: usize| if soft { (i as f32 / 96.0).min(1.0) } else { 1.0 };
        l.push(samples.iter().enumerate().map(|(i, v)| v * rise(i)));
        l.next = Some(number.wrapping_add(1));
        l.heard = Instant::now();
        l.wake.unpark();
    }

    /// Starts passing sound on to the thread `wake`, until `close`.
    pub(crate) fn open(&self, wake: Thread) -> Capture {
        let (tx, samples) = RingBuffer::new(SAMPLE_RATE / 2);
        let (_, stamps) = RingBuffer::new(1);
        let long_ago = Instant::now().checked_sub(QUIET).unwrap_or_else(Instant::now);
        *lock(&self.line) = Some(Line { tx, wake, next: None, heard: long_ago, last: 0.0 });
        Capture { samples, stamps, rate: SAMPLE_RATE as u32 }
    }

    pub(crate) fn close(&self) {
        *lock(&self.line) = None;
    }

    /// Stands in for a silent phone, one frame at a time.
    fn fill(&self) {
        if let Some(l) = lock(&self.line).as_mut().filter(|l| l.heard.elapsed() >= QUIET) {
            l.next = None;
            l.silence(HOP);
            l.wake.unpark();
        }
    }
}

/// Keeps the sound going at the right pace while no phone sends any, until `stop`.
pub(crate) fn keep_going(phone: Arc<PhoneInput>, stop: Arc<AtomicBool>) {
    let frame = Duration::from_secs_f64(HOP as f64 / SAMPLE_RATE as f64);
    let mut due = Instant::now();
    while !stop.load(Relaxed) {
        due += frame;
        match due.checked_duration_since(Instant::now()) {
            Some(wait) => std::thread::sleep(wait),
            // The PC slept or stalled. There is no need to catch up.
            None if due.elapsed() > Duration::from_millis(100) => due = Instant::now(),
            None => {}
        }
        phone.fill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(c: &mut Capture) -> Vec<f32> {
        std::iter::from_fn(|| c.samples.pop().ok()).collect()
    }

    #[test]
    fn packets_stay_in_place_when_some_are_lost_or_late() {
        let phone = PhoneInput::default();
        phone.packet(0, &[0.5; HOP]);
        let mut c = phone.open(std::thread::current());
        for n in [7, 8, 11, 9, 12] {
            phone.packet(n, &[0.5; HOP]);
        }
        let got = collect(&mut c);
        // 9 and 10 were missing when 11 came, and 9 was too late then.
        assert_eq!(got.len(), 6 * HOP);
        assert!(got[HOP..2 * HOP].iter().all(|v| *v == 0.5));
        assert!(got[2 * HOP + 200..4 * HOP].iter().all(|v| *v == 0.0));
        assert!(got[5 * HOP..].iter().all(|v| *v == 0.5));
        assert!(got.windows(2).all(|w| (w[1] - w[0]).abs() < 0.03), "a jump would click");

        // Another phone starts from zero, and a long pause is not made up for.
        phone.set_connected(true);
        phone.packet(0, &[0.5; HOP]);
        phone.packet(500, &[0.5; HOP]);
        assert_eq!(collect(&mut c).len(), 2 * HOP);
        phone.close();
        phone.packet(501, &[0.5; HOP]);
        assert!(collect(&mut c).is_empty());
    }

    #[test]
    fn silence_keeps_the_pace_of_a_real_microphone() {
        let phone = Arc::new(PhoneInput::default());
        let mut c = phone.open(std::thread::current());
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let (phone, stop) = (phone.clone(), stop.clone());
            move || keep_going(phone, stop)
        });
        let started = Instant::now();
        let mut got = 0;
        while started.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(50));
            got += collect(&mut c).len();
        }
        let expected = started.elapsed().as_secs_f32() * SAMPLE_RATE as f32;
        assert!((got as f32 / expected - 1.0).abs() < 0.1, "{got} of {expected}");
        // A phone that sends takes over at once.
        phone.packet(3, &[0.5; HOP]);
        collect(&mut c);
        std::thread::sleep(Duration::from_millis(100));
        assert!(collect(&mut c).is_empty());
        stop.store(true, Relaxed);
        thread.join().unwrap();
    }
}
