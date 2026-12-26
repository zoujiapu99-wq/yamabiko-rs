//! Seeded virtual-link regression runner using real STREAM connections. It
//! opens no sockets and advances virtual time without sleeping.
use crate::stream::{Config, Conn};
use rand::{rngs::StdRng, Rng, SeedableRng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub const PRESETS: [&str; 10] = ["clean", "delay", "random_loss", "burst_loss", "reorder", "duplicate", "slow_consumer", "close", "multipath", "hybrid"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub schema_version: u32,
    pub engine: String,
    pub scenario: String,
    pub seed: u64,
    pub fec: bool,
    pub passed: bool,
    pub expected_bytes: usize,
    pub received_bytes: usize,
    pub elapsed_ms: u64,
    pub dropped_packets: u64,
    pub duplicate_packets: u64,
    #[serde(default)]
    pub path_switches: u64,
    pub peak_link_bytes: usize,
    pub backpressure_events: u64,
    pub repairs_sent: u64,
    pub rebuilt_packets: u64,
    pub remaining_events: usize,
    pub error: String,
}

struct Link {
    rng: StdRng,
    events: BTreeMap<(u64, u64), (bool, Vec<u8>)>,
    serial: u64,
    dropped: u64,
    duplicated: u64,
    bytes: usize,
    peak: usize,
    path_switches: u64,
}
impl Link {
    fn send(&mut self, packet: Vec<u8>, to_server: bool, tick: u64, scenario: usize) {
        self.serial += 1;
        // A link handover at 80 ms loses packets during a 25 ms outage;
        // independent random loss and per-packet jitter persist on both paths.
        if scenario == 9 && tick >= 80 { self.path_switches = 1; }
        let drop = match scenario {
            2 => self.rng.gen_ratio(1, 12),
            3 => self.serial % 24 < 4,
            9 => (80..105).contains(&tick) || self.rng.gen_ratio(1, 16),
            8 => tick > 30 && tick < 160 && self.serial % 2 == 0,
            _ => false,
        };
        if drop { self.dropped += 1; return; }
        let delay = match scenario {
            1 => 70,
            9 => if self.path_switches == 0 { self.rng.gen_range(5..55) } else { self.rng.gen_range(2..25) },
            4 => self.rng.gen_range(1..45),
            8 => if self.serial % 2 == 0 { 40 } else { 5 },
            _ => 5,
        };
        let duplicate = scenario == 5 && self.serial % 3 == 0;
        let copies = if duplicate { 2 } else { 1 };
        if duplicate { self.duplicated += 1; }
        for copy in 0..copies {
            self.bytes += packet.len();
            self.peak = self.peak.max(self.bytes);
            self.events.insert((tick + delay + copy, self.serial * 2 + copy), (to_server, packet.clone()));
        }
    }
    fn deliver(&mut self, tick: u64, now: Instant, client: &mut Conn, server: &mut Conn) {
        while self.events.first_key_value().is_some_and(|(key, _)| key.0 <= tick) {
            let (_, (to_server, packet)) = self.events.pop_first().unwrap();
            self.bytes -= packet.len();
            if to_server { server.receive(&packet, now); } else { client.receive(&packet, now); }
        }
    }
}

pub fn run(preset: usize, seed: u64, fec: bool) -> Result<Report, String> {
    let scenario = *PRESETS.get(preset).ok_or("unknown scenario")?;
    let epoch = Instant::now();
    let config = Config { stream_window: 8192, conn_window: 32768, send_buffer: 4096, fec, tail_repair: fec, ..Config::default() };
    let mut client = Conn::for_simulation(Config { client: true, ..config }, epoch, seed);
    let mut server = Conn::for_simulation(Config { client: false, ..config }, epoch, seed.wrapping_add(1));
    let mut link = Link { rng: StdRng::seed_from_u64(seed), events: BTreeMap::new(), serial: 0, dropped: 0, duplicated: 0, bytes: 0, peak: 0, path_switches: 0 };
    let expected: Vec<u8> = (0..32768).map(|i| (i % 251) as u8).collect();
    let id = client.open("simulation.invalid:80");
    let mut accepted = None;
    let mut written = 0;
    let mut received = Vec::new();
    let mut backpressure = 0;
    let mut elapsed = 0;
    let mut completed_at = None;
    for tick in 0..60_000 {
        elapsed = tick;
        let now = epoch + Duration::from_millis(tick);
        link.deliver(tick, now, &mut client, &mut server);
        for stream in server.accept() { accepted = Some(stream); }
        if let Some(stream) = accepted {
            if written < expected.len() {
                let n = server.write(stream, &expected[written..], true);
                if n == 0 { backpressure += 1; }
                written += n;
            }
        }
        if preset != 6 || tick % 10 == 0 {
            client.read_into(id, if preset == 6 { 64 } else { 65536 }, &mut received);
        }
        if preset == 7 && tick == 20 {
            client.close(); server.close();
            link.events.clear(); link.bytes = 0;
            break;
        }
        client.on_timers(now); server.on_timers(now);
        client.send_all(now); server.send_all(now);
        for p in client.take_out() { link.send(p, true, tick, preset); }
        for p in server.take_out() { link.send(p, false, tick, preset); }
        if received.len() >= expected.len() {
            let at = *completed_at.get_or_insert(tick);
            if tick >= at + 150 { break; }
        }
        if link.bytes > 8 * 1024 * 1024 { return Err("simulation link budget exceeded".into()); }
    }
    let passed = if preset == 7 { client.is_closed() && server.is_closed() && link.events.is_empty() } else { received == expected };
    let tx = server.stats();
    let rx = client.stats();
    let report = Report {
        schema_version: 1, engine: "tsubasa-stream".into(), scenario: scenario.into(), seed, fec, passed,
        expected_bytes: expected.len(), received_bytes: received.len(), elapsed_ms: elapsed,
        dropped_packets: link.dropped, duplicate_packets: link.duplicated, path_switches: link.path_switches, peak_link_bytes: link.peak,
        backpressure_events: backpressure, repairs_sent: tx.repairs, rebuilt_packets: rx.rebuilt,
        remaining_events: link.events.len(), error: if passed { String::new() } else { "payload mismatch or virtual timeout".into() },
    };
    Ok(report)
}

pub fn run_json(preset: usize, seed: u64, fec: bool) -> String {
    match run(preset, seed, fec) {
        Ok(report) => serde_json::to_string(&report).unwrap(),
        Err(error) => serde_json::json!({"schema_version":1,"passed":false,"error":error}).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn real_stream_survives_network_matrix() {
        // The combined stress profile below records a known recovery gap.
        for preset in 0..9 {
            let report = run(preset, 42, true).unwrap();
            assert!(report.passed, "{report:?}");
        }
    }
    #[test]
    fn hybrid_reports_combined_stress_recovery_gap_reproducibly() {
        let report = run(9, 42, true).unwrap();
        assert!(!report.passed, "update this baseline when combined recovery is fixed: {report:?}");
        assert!(report.received_bytes < report.expected_bytes);
        assert!(!report.error.is_empty());
        assert!(report.dropped_packets > 0);
        assert_eq!(report.path_switches, 1);
        assert_eq!(report, run(9, 42, true).unwrap());
    }
    #[test]
    fn seeded_runs_reproduce_and_fec_can_be_disabled() {
        assert_eq!(run(2, 19, true).unwrap(), run(2, 19, true).unwrap());
        assert!(run(0, 19, false).unwrap().passed);
        // A failed protocol run is a first-class report, not a successful UI result.
        let no_repair = run(2, 19, false).unwrap();
        assert!(!no_repair.passed);
        assert_eq!(no_repair.repairs_sent, 0);
        assert!(!no_repair.error.is_empty());
        assert!(run(99, 1, true).is_err());
    }
}
