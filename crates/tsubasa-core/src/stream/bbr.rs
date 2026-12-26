//! BBR congestion control for the stream layer: `internal/stream/bbr.go`
//! (and the `bbr` parts of `resume.go`).

use std::time::{Duration, Instant};

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BbrMode {
    Startup,
    Drain,
    ProbeBw,
    ProbeRtt,
}

const BBR_HIGH_GAIN: f64 = 2.885;
const LOSS_ROUND_PACKETS: usize = 32;
const LOSS_ROUNDS_OVER: usize = 2;
const ALIKE_SHARE: f64 = 0.6;
const STARTUP_QUEUE_RTT: f64 = 1.25;
const CSS_GAIN: f64 = 1.0 + (BBR_HIGH_GAIN - 1.0) / 4.0;
const STARTUP_QUEUE_ROUNDS: i32 = 3;
const BW_ROUNDS: usize = 10;
const MIN_RTT_WINDOW: Duration = Duration::from_secs(10);
const PROBE_RTT_TIME: Duration = Duration::from_millis(200);
const MIN_CWND_PACKETS: usize = 4;
const INIT_CWND_PACKETS: usize = 32;
const PHASE_UNCOUNTED: u8 = 3;
const KNEE_PACKETS: f64 = 30.0;
const CR_CEILING: f64 = 0.9;

const PROBE_BW_GAINS: [f64; 8] = [1.25, 0.75, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0];

#[derive(Debug, Clone, Copy, Default)]
pub struct PhaseFate {
    pub delivered: f64,
    pub lost: f64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CycleFate {
    pub n: u64,
    pub id: u8,
    pub full: bool,
    pub cruise: Duration,
    pub fate: [PhaseFate; 3],
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MaxFilter {
    pub slots: [Slot; BW_ROUNDS],
    pub max: f64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Slot {
    pub round: u64,
    pub v: f64,
    pub set: bool,
}

impl MaxFilter {
    pub fn update(&mut self, round: u64, v: f64) {
        let s = &mut self.slots[(round as usize) % BW_ROUNDS];
        if !s.set || s.round != round {
            s.round = round;
            s.v = v;
            s.set = true;
        } else if v > s.v {
            s.v = v;
        }
        self.max = 0.0;
        for s in self.slots.iter() {
            if s.set && round - s.round < BW_ROUNDS as u64 && s.v > self.max {
                self.max = s.v;
            }
        }
    }
    pub fn get(&self) -> f64 {
        self.max
    }
    pub fn reset(&mut self, round: u64, v: f64) {
        *self = MaxFilter::default();
        self.update(round, v);
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RateSample {
    pub rate: f64,
    pub prior_delivered: u64,
    pub app_limited: bool,
    pub rtt: Duration,
}

pub struct Bbr {
    pub mss: usize,
    pub init_cwnd: usize,
    pub mode: BbrMode,
    pub pacing_gain: f64,
    pub cwnd_gain: f64,
    pub bw: MaxFilter,
    pub min_rtt: Duration,
    pub min_at: Option<Instant>,
    pub round: u64,
    pub next_round_at: u64,
    pub full_bw: f64,
    pub full_bw_rounds: i32,
    pub filled: bool,
    pub path_sampled: bool,
    pub cycle_idx: usize,
    pub cycle_at: Option<Instant>,
    pub probe_rtt_until: Option<Instant>,
    pub probe_rtt_from: u64,
    pub probe_rtt_min: Duration,
    rng: StdRng,
    pub round_min_rtt: Duration,
    pub inflated_round: i32,
    pub hold: bool,
    pub ceiling: f64,
    pub fate: [PhaseFate; 3],
    pub loss_down: f64,
    pub loss_up: f64,
    pub fate_runs: i32,
    pub cruise_runs: i32,
    pub congested: bool,
    pub knee: f64,
    pub knee_step: f64,
    pub raised: bool,
    pub knee_wait: i32,
    pub knee_clean: i32,
    pub fruitless: i32,
    pub cycles: u64,
    pub since: u64,
    pub skip: bool,
    pub cyc: [CycleFate; 4],
    pub sum: [PhaseFate; 3],
    pub sum_cruise: f64,
    pub round_fate: PhaseFate,
    pub round_at: Option<Instant>,
    pub last_round: f64,
    pub prev_round: f64,
    pub loss_rounds: i32,
    // What became of startup's rounds, and whether drain has emptied the
    // queue startup put in the path: `after startup` in rate.go.
    pub last_fate: PhaseFate,
    pub top_fate: PhaseFate,
    pub start_fate: PhaseFate,
    pub top_open: bool,
    pub drained: bool,
}

fn maxf(a: f64, b: f64) -> f64 {
    if a > b {
        a
    } else {
        b
    }
}
fn minf(a: f64, b: f64) -> f64 {
    if a < b {
        a
    } else {
        b
    }
}
fn hypot(a: f64, b: f64) -> f64 {
    (a * a + b * b).sqrt()
}

impl Bbr {
    pub(crate) fn seed_for_simulation(&mut self, seed: u64) {
        self.rng = StdRng::seed_from_u64(seed);
    }

    pub fn new(mss: usize) -> Self {
        let mut b = Bbr {
            mss,
            init_cwnd: INIT_CWND_PACKETS * mss,
            mode: BbrMode::Startup,
            pacing_gain: BBR_HIGH_GAIN,
            cwnd_gain: BBR_HIGH_GAIN,
            bw: MaxFilter::default(),
            min_rtt: Duration::ZERO,
            min_at: None,
            round: 0,
            next_round_at: 0,
            full_bw: 0.0,
            full_bw_rounds: 0,
            filled: false,
            path_sampled: false,
            cycle_idx: 0,
            cycle_at: None,
            probe_rtt_until: None,
            probe_rtt_from: 0,
            probe_rtt_min: Duration::ZERO,
            rng: StdRng::from_entropy(),
            round_min_rtt: Duration::ZERO,
            inflated_round: 0,
            hold: false,
            ceiling: 0.0,
            fate: [PhaseFate::default(); 3],
            loss_down: 0.0,
            loss_up: 0.0,
            fate_runs: 0,
            cruise_runs: 0,
            congested: false,
            knee: 0.0,
            knee_step: 0.0,
            raised: false,
            knee_wait: 0,
            knee_clean: 0,
            fruitless: 0,
            cycles: 0,
            since: 0,
            skip: false,
            cyc: [CycleFate::default(); 4],
            sum: [PhaseFate::default(); 3],
            sum_cruise: 0.0,
            round_fate: PhaseFate::default(),
            round_at: None,
            last_round: 0.0,
            prev_round: 0.0,
            loss_rounds: 0,
            last_fate: PhaseFate::default(),
            top_fate: PhaseFate::default(),
            start_fate: PhaseFate::default(),
            top_open: false,
            drained: false,
        };
        b.enter_startup();
        b
    }

    pub fn enter_startup(&mut self) {
        self.mode = BbrMode::Startup;
        self.pacing_gain = BBR_HIGH_GAIN;
        self.cwnd_gain = BBR_HIGH_GAIN;
    }

    pub fn on_ack(&mut self, now: Instant, delivered: u64, rs: RateSample, inflight: i64) {
        if rs.rtt > Duration::ZERO
            && (self.round_min_rtt == Duration::ZERO || rs.rtt < self.round_min_rtt)
        {
            self.round_min_rtt = rs.rtt;
        }
        if rs.prior_delivered >= self.next_round_at {
            self.round += 1;
            self.next_round_at = delivered;
            self.check_full_pipe(rs);
            self.check_startup_queue(rs.app_limited);
            self.round_min_rtt = Duration::ZERO;
            let f = self.round_fate;
            if self.mode == BbrMode::Startup {
                self.top_fate = PhaseFate {
                    delivered: self.last_fate.delivered + f.delivered,
                    lost: self.last_fate.lost + f.lost,
                };
                self.last_fate = f;
                self.start_fate.delivered += f.delivered;
                self.start_fate.lost += f.lost;
            }
            self.prev_round = self.last_round;
            self.last_round = 0.0;
            if let Some(at) = self.round_at {
                let d = now.saturating_duration_since(at);
                if d > Duration::ZERO {
                    self.last_round = f.delivered / d.as_secs_f64();
                }
            }
            if f.delivered + f.lost >= (LOSS_ROUND_PACKETS * self.mss) as f64
                && self.past_line(f)
            {
                self.loss_rounds += 1;
            } else {
                self.loss_rounds = 0;
            }
            self.round_fate = PhaseFate::default();
            self.round_at = Some(now);
            self.overrun();
        }
        if rs.rate > 0.0 && (!rs.app_limited || rs.rate > self.bw.get()) {
            let mut rate = rs.rate;
            if self.knee > 0.0 && rate > self.knee {
                rate = self.knee;
            }
            let r = self.round;
            self.bw.update(r, rate);
            self.path_sampled = self.path_sampled || !rs.app_limited;
        }
        let stale = self.min_rtt > Duration::ZERO
            && self
                .min_at
                .map(|a| now.saturating_duration_since(a) > MIN_RTT_WINDOW)
                .unwrap_or(false);
        if rs.rtt > Duration::ZERO {
            if self.min_rtt == Duration::ZERO
                || rs.rtt <= self.min_rtt
                || (stale && rs.app_limited && self.mode != BbrMode::ProbeRtt)
            {
                self.min_rtt = rs.rtt;
                self.min_at = Some(now);
            }
            if self.mode == BbrMode::ProbeRtt
                && self.probe_rtt_until.is_some()
                && (self.probe_rtt_min == Duration::ZERO || rs.rtt < self.probe_rtt_min)
            {
                self.probe_rtt_min = rs.rtt;
            }
        }
        match self.mode {
            BbrMode::Startup => {
                if self.filled {
                    self.mode = BbrMode::Drain;
                    self.pacing_gain = 1.0 / BBR_HIGH_GAIN;
                    self.cwnd_gain = BBR_HIGH_GAIN;
                    self.drained = false;
                    // A start that ended with a queue building filled the path.
                    // One that lost nothing has nothing to make up for; any
                    // other may have ended on its path's line (againOnLine).
                    self.top_open = self.fate_runs == 0
                        && self.top_fate.lost > 0.0
                        && self.inflated_round == 0
                        && self.ceiling == 0.0
                        && !self.hold;
                }
            }
            BbrMode::Drain => {
                if (inflight as f64) <= (self.bdp() as f64) * self.loss_factor() {
                    self.drained = true;
                    if self.top_open {
                        self.pacing_gain = PROBE_BW_GAINS[1];
                    } else {
                        self.enter_probe_bw(now);
                    }
                }
            }
            BbrMode::ProbeBw => self.advance_cycle(now, inflight),
            BbrMode::ProbeRtt => {
                if self.probe_rtt_until.is_none() && inflight <= self.cwnd() as i64 {
                    self.probe_rtt_until = Some(now + PROBE_RTT_TIME);
                    self.probe_rtt_from = self.round;
                } else if let Some(until) = self.probe_rtt_until {
                    if self.round > self.probe_rtt_from && now > until {
                        if self.probe_rtt_min > Duration::ZERO {
                            self.min_rtt = self.probe_rtt_min;
                        }
                        self.min_at = Some(now);
                        if self.filled {
                            self.enter_probe_bw(now);
                        } else {
                            self.enter_startup();
                        }
                    }
                }
            }
        }
        if self.mode != BbrMode::ProbeRtt && self.min_rtt > Duration::ZERO {
            if let Some(a) = self.min_at {
                if now.saturating_duration_since(a) > MIN_RTT_WINDOW {
                    self.mode = BbrMode::ProbeRtt;
                    self.pacing_gain = 1.0;
                    self.cwnd_gain = 1.0;
                    self.probe_rtt_until = None;
                    self.probe_rtt_min = Duration::ZERO;
                }
            }
        }
    }

    fn check_startup_queue(&mut self, app_limited: bool) {
        if self.mode != BbrMode::Startup
            || self.filled
            || self.hold
            || app_limited
            || self.min_rtt == Duration::ZERO
            || self.round_min_rtt == Duration::ZERO
        {
            return;
        }
        let limit = self.min_rtt.mul_f64(STARTUP_QUEUE_RTT) + Duration::from_millis(2);
        if self.round_min_rtt > limit {
            self.inflated_round += 1;
        } else {
            self.inflated_round = 0;
        }
        if self.inflated_round >= STARTUP_QUEUE_ROUNDS {
            self.filled = true;
        } else if self.inflated_round > 0 {
            self.pacing_gain = CSS_GAIN;
        } else {
            self.pacing_gain = BBR_HIGH_GAIN;
        }
    }

    pub fn phase(&self, app_limited: bool) -> u8 {
        if app_limited && self.mode != BbrMode::Startup && self.pacing_gain <= 1.0 {
            return 0;
        }
        match self.mode {
            BbrMode::Drain => {
                if self.drained {
                    0 // what startup put in the queue is gone: what is lost now, the path lost
                } else {
                    PHASE_UNCOUNTED
                }
            }
            BbrMode::Startup => PHASE_UNCOUNTED,
            BbrMode::ProbeBw => {
                if self.pacing_gain < 1.0 {
                    0
                } else if self.pacing_gain > 1.0 {
                    2
                } else {
                    1
                }
            }
            BbrMode::ProbeRtt => PHASE_UNCOUNTED,
        }
    }

    pub fn fate_of(&mut self, phase: u8, delivered: f64, lost: f64) {
        self.round_fate.lost += lost;
        self.round_fate.delivered += delivered;
        if phase > 1 {
            return;
        }
        self.fate[phase as usize].lost += lost;
        self.fate[phase as usize].delivered += delivered;
        self.fold_fate();
    }

    fn fold_fate(&mut self) {
        const MIN_BYTES: f64 = 64.0 * 1024.0;
        let need = if self.fate_runs == 0 {
            (LOSS_ROUND_PACKETS * self.mss) as f64
        } else {
            MIN_BYTES
        };
        let d = self.fate[0];
        if d.delivered + d.lost >= need {
            let ld = d.lost / (d.delivered + d.lost);
            if self.fate_runs == 0 {
                self.loss_down = ld;
            } else {
                self.loss_down += (ld - self.loss_down) / 4.0;
            }
            self.fate_runs += 1;
            self.fate[0] = PhaseFate::default();
            if self.top_open {
                self.top_open = false;
                self.again_on_line(d);
            }
        }
        let u = self.fate[1];
        if u.delivered + u.lost >= MIN_BYTES {
            let lu = u.lost / (u.delivered + u.lost);
            if self.cruise_runs == 0 {
                self.loss_up = lu;
            } else {
                self.loss_up += (lu - self.loss_up) / 4.0;
            }
            self.cruise_runs += 1;
            self.fate[1] = PhaseFate::default();
        }
        self.fate[2] = PhaseFate::default();
        self.congested = self.cruise_runs > 0
            && self.fate_runs > 0
            && self.loss_up > self.loss_down + maxf(0.02, self.loss_down / 2.0);
    }

    pub fn cycle_id(&mut self, app_limited: bool) -> u8 {
        if self.mode != BbrMode::ProbeBw {
            return 0;
        }
        let i = (self.cycles % 4) as usize;
        if app_limited {
            self.cyc[i].full = false;
            return 0;
        }
        self.cyc[i].id
    }

    pub fn cycle_fate_of(&mut self, id: u8, phase: u8, delivered: f64, lost: f64) {
        if id == 0 || phase > 2 {
            return;
        }
        for i in 0..self.cyc.len() {
            if self.cyc[i].id == id {
                self.cyc[i].fate[phase as usize].lost += lost;
                self.cyc[i].fate[phase as usize].delivered += delivered;
                return;
            }
        }
    }

    pub fn begin_cycle(&mut self, full: bool) {
        self.cycles += 1;
        let k = std::cmp::min(self.fruitless, 3) as u32;
        self.skip = !full || (self.fruitless > 0 && self.cycles % (1u64 << k) != 0);
        let i = (self.cycles % 4) as usize;
        self.cyc[i] = CycleFate {
            n: self.cycles,
            id: (1 + self.cycles % 255) as u8,
            full: !self.skip,
            cruise: Duration::ZERO,
            fate: [PhaseFate::default(); 3],
        };
    }

    fn judge_cycle(&mut self, c: CycleFate) {
        if !c.full || c.n < self.since || self.mode != BbrMode::ProbeBw {
            return;
        }
        self.sum_cruise = self.sum_cruise * 3.0 / 4.0 + c.cruise.as_secs_f64();
        let mut l = [0.0f64; 3];
        let mut sd = [0.0f64; 3];
        for k in 0..3 {
            self.sum[k].delivered = self.sum[k].delivered * 3.0 / 4.0 + c.fate[k].delivered;
            self.sum[k].lost = self.sum[k].lost * 3.0 / 4.0 + c.fate[k].lost;
        }
        for k in 0..3 {
            let n = (self.sum[k].delivered + self.sum[k].lost) / self.mss as f64;
            if n < KNEE_PACKETS || self.sum_cruise <= 0.0 {
                return;
            }
            l[k] = self.sum[k].lost / (self.sum[k].delivered + self.sum[k].lost);
            sd[k] = (l[k] * (1.0 - l[k]) / n).sqrt();
        }
        let (down, cruise, probe) = (0usize, 1usize, 2usize);
        let gain = PROBE_BW_GAINS[0];
        let over = l[cruise] - l[down] > maxf(0.02, 2.0 * hypot(sd[cruise], sd[down]));
        let extra = (gain * (1.0 - l[probe]) - (1.0 - l[cruise])) / (gain - 1.0);
        let doubt = 2.0 * hypot(gain * sd[probe], sd[cruise]) / (gain - 1.0);
        let room = extra - doubt > (1.0 - l[down]) / 2.0;
        let none = extra + doubt < (1.0 - l[down]) / 2.0;
        let delivered = self.sum[cruise].delivered / self.sum_cruise;
        let again = |b: &mut Bbr| {
            b.sum = [PhaseFate::default(); 3];
            b.sum_cruise = 0.0;
            b.since = b.cycles + 1;
        };
        if over && (none || self.raised) {
            self.knee = delivered;
            let r = self.round;
            let k = self.knee;
            self.bw.reset(r, k);
            if self.raised {
                self.knee_wait = std::cmp::min(2 * std::cmp::max(self.knee_wait, 1), 64);
            }
            self.raised = false;
            self.knee_step = 1.0 / 32.0;
            self.knee_clean = 0;
            self.fruitless = 0;
            again(self);
        } else if over {
            // leave the knee where it is
        } else if self.knee > 0.0 && (room || self.raised) {
            self.fruitless = 0;
            if self.raised {
                self.raised = false;
                self.knee_wait = 1;
                if self.knee_step >= gain - 1.0 {
                    self.knee = 0.0;
                    return;
                }
            }
            if !room {
                return;
            }
            self.knee_clean += 1;
            if self.knee_clean < self.knee_wait {
                return;
            }
            self.knee *= 1.0 + self.knee_step;
            self.knee_step = minf(2.0 * self.knee_step, gain - 1.0);
            let r = self.round;
            let k = self.knee;
            self.bw.reset(r, k);
            self.raised = true;
            self.knee_clean = 0;
            again(self);
        } else if none {
            self.fruitless += 1;
            self.knee_clean = 0;
        } else if room {
            self.fruitless = 0;
        }
    }

    fn overrun(&mut self) {
        if self.mode != BbrMode::Startup || self.hold || self.loss_rounds < LOSS_ROUNDS_OVER as i32
        {
            return;
        }
        let hi = maxf(self.last_round, self.prev_round);
        let lo = minf(self.last_round, self.prev_round);
        if lo <= 0.0 || lo < ALIKE_SHARE * hi {
            return;
        }
        if hi < self.bw.get() {
            let r = self.round;
            self.bw.reset(r, hi);
        }
        self.filled = true;
    }

    /// Whether a round lost more than the path's line accounts for: more than
    /// chance makes, at one in two thousand, of the share lost below the
    /// rate where that has been measured (`pastLine` in rate.go).
    fn past_line(&self, f: PhaseFate) -> bool {
        if self.fate_runs == 0 || self.congested || self.mss == 0 {
            return f.lost > f.delivered;
        }
        let n = ((f.delivered + f.lost) / self.mss as f64 + 0.5) as usize;
        let k = (f.lost / self.mss as f64 + 0.5) as usize;
        let edge = 1.0 / (n as f64 + 2.0);
        let q = self.loss_down.clamp(edge, 1.0 - edge);
        super::chance::too_many(n, k, q)
    }

    /// Holds the estimate at v, the rate a path with a limiter passes.
    pub fn set_knee(&mut self, v: f64) {
        self.knee = v;
        let r = self.round;
        self.bw.reset(r, v);
        self.knee_step = 1.0 / 32.0;
        self.knee_clean = 0;
        self.fruitless = 0;
        self.sum = [PhaseFate::default(); 3];
        self.sum_cruise = 0.0;
        self.since = self.cycles + 1;
    }

    /// Says what stopped the start that has just ended: a path's line (a
    /// limiter's curve, or a queue that filled) or a path that loses at
    /// random. `againOnLine` in rate.go.
    fn again_on_line(&mut self, d: PhaseFate) {
        if self.mode != BbrMode::Drain || self.mss == 0 {
            return;
        }
        let count = |f: PhaseFate| -> (usize, usize) {
            (
                ((f.delivered + f.lost) / self.mss as f64 + 0.5) as usize,
                (f.lost / self.mss as f64 + 0.5) as usize,
            )
        };
        let (n, lost) = count(d);
        let (tn, tk) = count(self.top_fate);
        let (en, ek) = count(PhaseFate {
            delivered: self.start_fate.delivered - self.top_fate.delivered,
            lost: self.start_fate.lost - self.top_fate.lost,
        });
        let line = super::chance::more_than(tn, tk, n, lost) < super::chance::LOSS_ALARM
            || super::chance::more_than(tn, tk, en, ek) < super::chance::LOSS_ALARM;
        if line {
            if let Some(v) = (self.bw.get() > 0.0).then(|| self.bw.get()) {
                if self.bdp_gain(PROBE_BW_GAINS[1]) >= (KNEE_PACKETS as usize) * self.mss {
                    self.set_knee(v);
                }
            }
        } else if lost > 0 {
            self.loss_down = (tk + ek + lost) as f64 / (tn + en + n) as f64;
            self.filled = false;
            self.full_bw = 0.0;
            self.full_bw_rounds = 0;
            self.loss_rounds = 0;
            self.inflated_round = 0;
            self.enter_startup();
        }
    }

    pub fn loss_factor(&self) -> f64 {
        if self.fate_runs < 1 || self.congested || self.loss_down >= 1.0 {
            return 1.0;
        }
        1.0 / (1.0 - self.loss_down)
    }

    fn check_full_pipe(&mut self, rs: RateSample) {
        if self.filled || self.hold || rs.app_limited {
            return;
        }
        if self.ceiling > 0.0 && self.bw.get() >= CR_CEILING * self.ceiling {
            self.filled = true;
            return;
        }
        let bw = self.bw.get();
        if bw >= self.full_bw * 1.25 {
            self.full_bw = bw;
            self.full_bw_rounds = 0;
            return;
        }
        self.full_bw_rounds += 1;
        if self.full_bw_rounds >= 3 {
            self.filled = true;
        }
    }

    fn enter_probe_bw(&mut self, now: Instant) {
        self.mode = BbrMode::ProbeBw;
        self.cwnd_gain = 2.0;
        self.cycle_idx = 2 + self.rng.gen_range(0..6);
        self.begin_cycle(false);
        self.pacing_gain = PROBE_BW_GAINS[self.cycle_idx];
        self.cycle_at = Some(now);
    }

    fn advance_cycle(&mut self, now: Instant, inflight: i64) {
        let elapsed = self
            .cycle_at
            .map(|at| now.saturating_duration_since(at) > self.min_rtt)
            .unwrap_or(true);
        if self.pacing_gain == 1.25 {
            if !elapsed || inflight < self.bdp_gain(1.25) as i64 {
                return;
            }
        } else if self.pacing_gain == 0.75 {
            if !elapsed && inflight > self.bdp() as i64 {
                return;
            }
        } else if !elapsed {
            return;
        }
        if self.pacing_gain == 1.0 {
            let i = (self.cycles % 4) as usize;
            if let Some(at) = self.cycle_at {
                self.cyc[i].cruise += now.saturating_duration_since(at);
            }
        }
        self.cycle_idx = (self.cycle_idx + 1) % PROBE_BW_GAINS.len();
        match self.cycle_idx {
            0 => self.begin_cycle(true),
            2 => {
                let c = self.cyc[((self.cycles.wrapping_sub(1)) % 4) as usize];
                self.judge_cycle(c);
            }
            _ => {}
        }
        self.pacing_gain = PROBE_BW_GAINS[self.cycle_idx];
        if self.skip && self.cycle_idx < 2 {
            self.pacing_gain = 1.0;
        }
        self.cycle_at = Some(now);
    }

    pub fn bdp(&self) -> usize {
        self.bdp_gain(1.0)
    }

    pub fn bdp_gain(&self, g: f64) -> usize {
        let bw = self.bw.get();
        if bw == 0.0 || self.min_rtt == Duration::ZERO {
            return self.init_cwnd;
        }
        (g * bw * self.min_rtt.as_secs_f64()) as usize
    }

    pub fn cwnd(&self) -> usize {
        if self.mode == BbrMode::ProbeRtt {
            return std::cmp::max(MIN_CWND_PACKETS * self.mss, self.bdp_gain(0.5));
        }
        let mut w = (self.bdp_gain(self.cwnd_gain) as f64 * self.loss_factor()) as usize
            + 3 * self.mss;
        if self.bw.get() == 0.0 || (!self.path_sampled && w < self.init_cwnd) {
            w = self.init_cwnd;
        }
        let min = MIN_CWND_PACKETS * self.mss;
        if w < min {
            w = min;
        }
        w
    }

    pub fn pacing_rate(&self, srtt: Duration) -> f64 {
        let srtt = if srtt.as_secs_f64() <= 0.0 {
            Duration::from_millis(100)
        } else {
            srtt
        };
        let s = srtt.as_secs_f64();
        let mut floor = (MIN_CWND_PACKETS * self.mss) as f64 / s;
        let initial = self.pacing_gain * self.init_cwnd as f64 / s;
        let bw = self.bw.get();
        if bw > 0.0 {
            if !self.filled {
                floor = maxf(floor, initial);
            }
            return maxf(self.pacing_gain * bw * self.loss_factor(), floor);
        }
        maxf(initial, floor)
    }

    // ---- Careful Resume (resume.go) ----

    pub fn jump(&mut self, r: &super::resume::Resume, rtt: Duration) {
        let round = self.round;
        self.bw.update(round, 0.5 * r.bandwidth);
        if self.min_rtt == Duration::ZERO || rtt < self.min_rtt {
            self.min_rtt = rtt;
        }
        if r.loss > 0.0 && self.fate_runs == 0 {
            self.loss_down = r.loss;
            self.fate_runs = 1;
        }
        self.mode = BbrMode::Startup;
        self.pacing_gain = 1.0;
        self.cwnd_gain = 2.0;
        self.hold = true;
    }

    pub fn resume_startup(&mut self, ceiling: f64) {
        self.mode = BbrMode::Startup;
        self.pacing_gain = BBR_HIGH_GAIN;
        self.cwnd_gain = BBR_HIGH_GAIN;
        self.full_bw = 0.0;
        self.full_bw_rounds = 0;
        self.inflated_round = 0;
        self.hold = false;
        self.ceiling = ceiling;
    }

    pub fn retreat(&mut self, rate: f64) {
        self.bw = MaxFilter::default();
        if rate > 0.0 {
            let r = self.round;
            self.bw.update(r, rate);
        }
        self.enter_startup();
        self.full_bw = 0.0;
        self.full_bw_rounds = 0;
        self.inflated_round = 0;
        self.filled = false;
        self.hold = false;
        self.ceiling = 0.0;
    }
}
