use serde::Serialize;
use std::{
    collections::HashSet,
    net::IpAddr,
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed},
        Mutex,
    },
    time::Instant,
};
#[derive(Default)]
pub struct Slot {
    pub end: AtomicI64,
    pub tail_ready: AtomicBool,
    pub protected: AtomicI64,
    pub limit: AtomicI64,
    pub bytes: AtomicU64,
    pub reading: AtomicBool,
    pub last: AtomicU64,
    pub recycle: AtomicBool,
    pub eligible: AtomicBool,
}
pub struct Metrics {
    epoch: Instant,
    pub slots: Vec<Slot>,
    pub stolen: AtomicU64,
    pub recycled: AtomicU64,
    pub errors: AtomicU64,
    pub throttled: AtomicBool,
    pub depth: AtomicUsize,
    peers: Mutex<HashSet<IpAddr>>,
    protocols: AtomicUsize,
}
#[derive(Clone, Serialize)]
pub struct Snapshot {
    pub id: i64,
    pub protocol: &'static str,
    pub ips: usize,
    pub active: usize,
    pub stolen: u64,
    pub recycled: u64,
    pub depth: usize,
    pub received: u64,
    pub elapsed_ms: u64,
}
impl Metrics {
    pub fn new(count: usize) -> Self {
        Self {
            epoch: Instant::now(),
            slots: (0..count).map(|_| Slot::default()).collect(),
            stolen: 0.into(),
            recycled: 0.into(),
            errors: 0.into(),
            throttled: AtomicBool::new(false),
            depth: 0.into(),
            peers: Default::default(),
            protocols: 0.into(),
        }
    }
    pub fn ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }
    pub fn connected(&self, r: &reqwest::Response) {
        if let Some(ip) = r.remote_addr() {
            self.peers.lock().unwrap().insert(ip.ip());
        }
        self.protocols.fetch_or(
            if r.version() == reqwest::Version::HTTP_2 {
                2
            } else {
                1
            },
            Relaxed,
        );
    }
    pub fn snapshot(&self, id: i64) -> Snapshot {
        Snapshot {
            id,
            elapsed_ms: self.ms(),
            protocol: match self.protocols.load(Relaxed) {
                1 => "HTTP/1.1 multi-socket",
                2 => "HTTP/2 fallback",
                3 => "HTTP/1.1 + HTTP/2",
                _ => "Connecting",
            },
            ips: self.peers.lock().unwrap().len(),
            active: self
                .slots
                .iter()
                .filter(|s| s.reading.load(Relaxed))
                .count(),
            received: self.slots.iter().map(|s| s.bytes.load(Relaxed)).sum(),
            depth: self.depth.load(Relaxed),
            stolen: self.stolen.load(Relaxed),
            recycled: self.recycled.load(Relaxed),
        }
    }
}
#[derive(Default, Clone)]
struct Sample {
    bytes: u64,
    ewma: f64,
    slow: f64,
}
pub struct Controller {
    last: Instant,
    trial: Instant,
    bytes: u64,
    baseline: Option<f64>,
    errors: u64,
    samples: Vec<Sample>,
    settled: bool,
    last_recycle: Option<Instant>,
}
impl Controller {
    pub fn new(n: usize) -> Self {
        let now = Instant::now();
        Self {
            last: now,
            trial: now,
            bytes: 0,
            baseline: None,
            errors: 0,
            samples: vec![Sample::default(); n],
            settled: false,
            last_recycle: None,
        }
    }
    pub fn tick(
        &mut self,
        m: &Metrics,
        active: usize,
        cap: usize,
        adaptive: bool,
        limited: bool,
    ) -> usize {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f64();
        self.last = now;
        let mut peers = Vec::new();
        let mut total = 0;
        for (slot, s) in m.slots.iter().zip(&mut self.samples) {
            let b = slot.bytes.load(Relaxed);
            total += b;
            let rate = (b - s.bytes) as f64 / dt.max(0.001);
            s.bytes = b;
            s.ewma += (rate - s.ewma) * (1.0 - (-dt / 3.0).exp());
            if slot.reading.load(Relaxed) && s.ewma > 0. {
                peers.push(s.ewma);
            }
        }
        peers.sort_by(f64::total_cmp);
        let median = peers.get(peers.len() / 2).copied().unwrap_or(0.);
        let mut worst = None;
        let mut longest_delay = 0.;
        for (slot, s) in m.slots.iter().zip(&mut self.samples) {
            if limited || !slot.reading.load(Relaxed) || !slot.eligible.load(Relaxed) {
                s.slow = 0.;
                continue;
            }
            if s.ewma < median * 0.20 {
                s.slow += dt
            } else {
                s.slow = 0.
            }
            let silence = m.ms().saturating_sub(slot.last.load(Relaxed)) as f64 / 1000.;
            if s.slow >= 2.5 || silence >= 1.5 {
                let delay = s.slow.max(silence);
                if delay > longest_delay {
                    longest_delay = delay;
                    worst = Some(slot);
                }
            }
        }
        // Keep other warm sockets alive during a shared network pause.
        if let Some(slot) = worst {
            if self.last_recycle.is_none_or(|at| now.duration_since(at).as_secs_f64() >= 1.5) {
                slot.recycle.store(true, Relaxed);
                self.last_recycle = Some(now);
            }
        }
        if !adaptive
            || limited
            || self.settled
            || active >= cap
            || now.duration_since(self.trial).as_secs_f64() < 1.25
        {
            return active;
        }
        let rate = (total - self.bytes) as f64 / now.duration_since(self.trial).as_secs_f64();
        self.trial = now;
        self.bytes = total;
        let errors = m.errors.load(Relaxed);
        if rate <= 0.
            || m.throttled.load(Relaxed)
            || self.baseline.is_some_and(|prior| rate <= prior * 1.06)
            || errors > self.errors
        {
            self.settled = true;
            return active;
        }
        self.errors = errors;
        self.baseline = Some(rate);
        [12, 16, 24, 32]
            .into_iter()
            .find(|n| *n > active)
            .unwrap_or(cap)
            .min(cap)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn adaptive_trials_stop_when_more_sockets_do_not_improve_throughput() {
        let m = Metrics::new(32);
        let mut c = Controller::new(32);
        let interval = Duration::from_millis(2510);
        for (workers, bytes, expected) in [
            (8, 1000, 12),
            (12, 1500, 16),
            (16, 1510, 16),
            (16, 4000, 16),
        ] {
            c.trial = Instant::now() - interval;
            m.slots[0].bytes.fetch_add(bytes, Relaxed);
            assert_eq!(c.tick(&m, workers, 32, true, false), expected);
        }
    }

    #[test]
    fn stalled_socket_recycles_only_during_an_uncapped_network_read() {
        let mut m = Metrics::new(2);
        m.epoch = Instant::now() - Duration::from_secs(4);
        let lane = &m.slots[0];
        lane.reading.store(true, Relaxed);
        let mut c = Controller::new(2);
        c.tick(&m, 2, 2, false, false);
        assert!(!lane.recycle.load(Relaxed));
        lane.eligible.store(true, Relaxed);
        c.tick(&m, 2, 2, false, true);
        assert!(!lane.recycle.load(Relaxed));
        c.tick(&m, 2, 2, false, false);
        assert!(lane.recycle.load(Relaxed));
    }

    #[test]
    fn shared_stall_preserves_other_warm_sockets() {
        let mut m = Metrics::new(8);
        m.epoch = Instant::now() - Duration::from_secs(4);
        for lane in &m.slots {
            lane.reading.store(true, Relaxed);
            lane.eligible.store(true, Relaxed);
        }
        let mut c = Controller::new(8);
        for _ in 0..4 {
            c.tick(&m, 8, 8, false, false);
        }
        assert_eq!(m.slots.iter().filter(|s| s.recycle.load(Relaxed)).count(), 1);
    }
}
