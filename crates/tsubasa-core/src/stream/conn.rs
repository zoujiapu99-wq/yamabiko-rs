//! The connection: reliable, flow-controlled streams over numbered packets,
//! one turn at a time: `internal/stream/conn.go` (with the Conn-side halves of
//! `stripe.go`, `tally.go`, `resume.go` and the receive side of
//! `datagram.go`).
//!
//! Single-threaded port. Go's goroutine loop (`run`) becomes the caller:
//! pump `receive` / `on_timers` / `send_all` / `take_out` by hand (the tests
//! below do exactly that). Go's `time.Time` zeros become `Option<Instant>`.
//! `Instant` has no saturating add/sub, so `ia`/`ib` clamp instead (an
//! overflowed deadline lands in the past and fires at once, which is what
//! the zero-time semantics amounted to).
//!
//! Omitted from the Go original, and why:
//! - `Config.Send`/`SendBatch`/`Reserve`/`Arrived`/`Logf`: packets go to
//!   `outq`, drained by `take_out`; the tunnel's arrived count (`Arrived`,
//!   and with it `appendSeen`'s body and `sizing`'s stand-in branch) has no
//!   counterpart here, so `append_seen` returns its input unchanged.
//! - datagram *sending* (`dgOut`, `fillDatagrams`, `datagramHead`): received
//!   datagrams are kept on the stream (`push_datagram`) and counted; nothing
//!   is queued to go, so `datagram_head()` is always 0.
//! - `Stream.fed`/`wakeWriters`/blocking `Write`/`Read`: writers are
//!   synchronous (`Conn::write` queues what fits and reports how much).
//! - `Dump`/`note`/`trace`, deadlines, `turns`/`flushes` counters.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::bbr::{Bbr, BbrMode, PhaseFate, RateSample};
use super::fec::{rebuild as fec_rebuild, Block, Repair as FecRepair};
use super::resume::{
    Resume, CR_EXCESS_LOSS, CR_PHASE, CR_QUEUE_RTT, CR_RETREAT_SHARE, CR_RTT_HIGH, CR_RTT_LOW,
};
use super::stream::{Stream, StreamErr, WINDOW_STEP};
use super::stripe::*;
use super::tally::{append_tally, Arrivals, HeldStripe, Tally, MAX_STRIPES_NAMED};
use super::wire::*;

// ---- constants (conn.go) ----

const ACK_EVERY: u64 = 8; // acknowledge at once after this many packets that ask for one
const MAX_PTO_PROBES: i32 = 2;
const RESET_STOPPED: u8 = 4; // reset code: data for a stream closed here
const MAX_SHORT_BURST: u64 = 256 << 10; // a burst after a pause this short goes out within a quarter round trip
const PACING_QUANTUM: Duration = Duration::from_millis(1);
const MIN_PACKET_BYTES: usize = 256;
const NO_PACKET_POLL: Duration = Duration::from_millis(20);
pub const DEFAULT_STREAM_WINDOW: u64 = 8 << 20;
pub const DEFAULT_CONN_WINDOW: u64 = 32 << 20;
const ACCEPT_QUEUE: usize = 64;

#[inline]
fn ia(t: Instant, d: Duration) -> Instant {
    t.checked_add(d).unwrap_or(t)
}

#[inline]
fn ib(t: Instant, d: Duration) -> Instant {
    t.checked_sub(d).unwrap_or(t)
}

/// Duration::from_nanos takes u64; the arithmetic around RTT is u128.
#[inline]
fn dur_nanos(ns: u128) -> Duration {
    Duration::from_nanos(std::cmp::min(ns, u64::MAX as u128) as u64)
}

// ---- config ----

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub client: bool,
    pub max_packet: usize, // 0 -> 1200 (constant)
    pub stream_window: u64, // 0 -> 8 MiB
    pub conn_window: u64,   // 0 -> 32 MiB
    pub send_buffer: usize, // 0 -> 8 MiB
    pub max_ack_delay: Duration, // 0 -> 5 ms
    pub max_streams: usize, // 0 -> 1024
    pub initial_rtt: Duration, // 0 -> 300 ms
    pub tail_repair: bool,
    /// Node-level FEC switch. False stops this endpoint from generating stripe
    /// repairs; repair frames already in flight are still accepted.
    pub fec: bool,
    pub resume: Option<Resume>,
    pub keepalive: Option<Duration>,
    pub idle_timeout: Option<Duration>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            client: false,
            max_packet: 0,
            stream_window: 0,
            conn_window: 0,
            send_buffer: 0,
            max_ack_delay: Duration::ZERO,
            max_streams: 0,
            initial_rtt: Duration::ZERO,
            tail_repair: false,
            fec: true,
            resume: None,
            keepalive: None,
            idle_timeout: None,
        }
    }
}

impl Config {
    fn defaults(&mut self) {
        if self.stream_window == 0 {
            self.stream_window = DEFAULT_STREAM_WINDOW;
        }
        if self.conn_window == 0 {
            self.conn_window = DEFAULT_CONN_WINDOW;
        }
        if self.send_buffer == 0 {
            self.send_buffer = 8 << 20;
        }
        if self.max_ack_delay.is_zero() {
            self.max_ack_delay = Duration::from_millis(5);
        }
        if self.max_streams == 0 {
            self.max_streams = 1024;
        }
        if self.initial_rtt.is_zero() {
            self.initial_rtt = Duration::from_millis(300);
        }
        if self.max_packet == 0 {
            self.max_packet = 1200;
        }
        if !self.fec {
            self.tail_repair = false;
        }
    }
}

// ---- stats ----

/// A small log-scale histogram of RTT samples, reset on read so the
/// percentiles describe the last window. 64 buckets cover 1µs..64s in
/// powers of two, which is enough resolution to see jitter.
struct RttHist {
    buckets: [u32; 64],
    total: u32,
}

impl RttHist {
    fn new() -> Self {
        Self { buckets: [0; 64], total: 0 }
    }

    fn record(&mut self, d: Duration) {
        let us = d.as_micros().max(1) as u64;
        // bucket = floor(log2(us)), 0..63
        let b = (63 - us.leading_zeros()) as usize;
        let b = b.min(63);
        self.buckets[b] += 1;
        self.total += 1;
    }

    fn percentile(&self, p: f64) -> u64 {
        if self.total == 0 {
            return 0;
        }
        let target = ((self.total as f64) * p).ceil() as u32;
        let mut seen = 0u32;
        for (i, &c) in self.buckets.iter().enumerate() {
            seen += c;
            if seen >= target {
                // Bucket i spans [2^i, 2^(i+1)) µs; report the bucket's
                // midpoint, clamped to a u64 that fits microseconds.
                let lo = 1u64.checked_shl(i as u32).unwrap_or(u64::MAX);
                let hi = lo.saturating_mul(2);
                return lo.saturating_add(hi.saturating_sub(lo) / 2);
            }
        }
        u64::MAX
    }
}

pub struct Stats {
    pub srtt: Duration,
    pub min_rtt: Duration,
    pub bandwidth: f64,
    pub cwnd: usize,
    pub inflight: i64,
    pub streams: usize,
    pub repairs: u64,
    pub repaired: u64,
    pub rebuilt: u64,
    pub repairs_in: u64,
    pub repairs_late: u64,
    pub repairs_over: u64,
    pub stripes: u64,
    pub stripe_packets: u64,
    pub lost: u64,
    pub ptos: u64,
    pub spurious: u64,
    pub datagrams_recv: u64,
    pub datagrams_overrun: u64,
    pub sent_bytes: u64,
    pub sent_packets: u64,
    pub lost_bytes: u64,
    pub delivered_bytes: u64,
    pub filled: bool,
    pub loss: f64,
    pub mode: &'static str,
    pub pacing_rate: f64,
    pub loss_factor: f64,
    pub loss_below: f64,
    pub loss_at: f64,
    pub overdriven: bool,
    pub knee: f64,
    pub path_rtt: Duration,
    pub packet_loss: f64,
    pub resume: &'static str,
    /// RTT percentile estimates over the recent samples (microseconds).
    pub rtt_p50_us: u64,
    pub rtt_p95_us: u64,
}

// ---- the connection's own packet types ----

#[derive(Debug, Clone, Copy, Default)]
pub struct SentFrame {
    pub typ: u8,
    pub id: u64,
    pub off: u64,
    pub len: u64,
    pub fin: bool,
    pub max: u64,
    pub code: u8,
}

pub struct SentPacket {
    pub pn: u64,
    pub at: Instant,
    pub size: usize,
    pub frames: Vec<SentFrame>,
    pub delivered: u64,
    pub delivered_at: Option<Instant>,
    pub first_sent_at: Option<Instant>,
    pub app_limited: bool,
    pub phase: u8, // the congestion controller's, when it was sent
    pub cycle: u8, // and its gain cycle (bbr.cycleID)
    pub mark: u64, // the watermark it carried
    pub st: Option<StripeRef>, // the stripe it is of, or is a repair of
    pub repair: bool, // a repair of st
    pub b: Option<Vec<u8>>, // the packet as it went, until st has it laid out for coding or is whole
    pub must: bool,  // something in it has to arrive
    pub r#in: bool,  // the far end has it
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CtrlFrame {
    pub typ: u8,
    pub id: u64,
    pub max: u64,
    pub off: u64,
    pub code: u8,
}

struct GoneStream {
    at: Instant,
    high: u64, // its highest offset received
}

/// farState is the far end's account as its last report said it. The next
/// is not to say less: reports have no numbers, and over several paths an
/// older one may come after a newer.
#[derive(Debug, Clone, Copy, Default)]
pub struct FarState {
    pub largest: u64,
    pub settled: u64,
    pub next: u64,
    pub bytes: u64,
    pub ahead: u64,
    pub missing: u64,
}

// ---- careful resume (resume.go) ----

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CrState {
    Off,
    Recon,
    Unvalidated,
    Validating,
    Done,
}

pub struct Careful {
    pub state: CrState,
    pub hint: Resume,
    pub until: Option<Instant>, // the unvalidated round trip ends
    pub last_pn: u64, // the last packet sent unvalidated
    pub sent: f64,    // bytes sent unvalidated
    pub fate: PhaseFate, // what became of them
    pub max_rtt: Duration,
    pub outcome: &'static str, // "jumped", "retreated", "not used: ..."
    pub jumped_at: Option<Instant>,
}

impl Default for Careful {
    fn default() -> Self {
        Careful {
            state: CrState::Off,
            hint: Resume::default(),
            until: None,
            last_pn: 0,
            sent: 0.0,
            fate: PhaseFate::default(),
            max_rtt: Duration::ZERO,
            outcome: "",
            jumped_at: None,
        }
    }
}

// ---- the connection ----

pub struct Conn {
    cfg: Config,
    streams: HashMap<u64, Rc<RefCell<Stream>>>,
    next_id: u64,
    closed: bool,
    pn: u64,
    unacked: Vec<Rc<RefCell<SentPacket>>>, // the numbered packets sent, from the far end's settled mark up, in order
    listed: i64,     // their bytes
    settled: u64,    // the bytes of those that were below it
    inflight: i64,   // listed, less what the far end says has arrived of them
    srtt: Duration,
    rttvar: Duration,
    latest_rtt: Duration,
    rtt_reset_due: Option<Instant>,
    rtt_hist: RttHist,
    min_rtt: Duration,
    pto_count: i32,
    last_eliciting: Option<Instant>,
    probes_due: i32,
    delivered: u64,
    delivered_at: Option<Instant>,
    first_sent_at: Option<Instant>,
    app_limited_until: u64,
    cc: Bbr,
    next_send: Option<Instant>,
    elicited_no_ak: i32,
    ack_thresh: usize, // acknowledge after this many packets that ask for one (the peer's fAckFreq)
    ack_delay: Duration, // or this long after the first of them
    peer_af_seq: u64, // the peer's latest fAckFreq
    af_seq: u64,      // ours: the latest sent, and what it asked
    af_thresh: usize,
    af_delay: Duration,
    ack_due: Option<Instant>,
    ack_now: bool,
    conn_peer_max: u64, // the peer lets us send this many new bytes in all
    peer_window: u64,   // and each stream this far, to begin with
    conn_told: bool,    // the peer has since said how far in all (fMaxData)
    windows_due: bool,  // this end's windows are not the usual ones, and still to be said
    conn_sent: u64,
    conn_recv_max: u64, // what we have let the peer send
    conn_recvd: u64,    // highest offsets received, summed over streams
    conn_consumed: u64,
    ctrl: Vec<CtrlFrame>,
    last_recv: Instant, // when a packet last arrived
    last_send_at: Option<Instant>, // when an ack-eliciting packet last went out
    ping_due: bool,
    sent_bytes: u64, // handed to the sender, every kind of packet
    sent_packets: u64,
    lost_bytes: u64, // of packets found lost
    outq: Vec<Vec<u8>>, // packets built and waiting for take_out
    head_len: usize, // the bytes of the packet being built that every packet begins with
    loss: LossShare, // the share of packets lost lately
    seen_said: usize, // numbered packets arrived since the tunnel's count last went back
    seen_once: bool,  // it has gone back at least once
    told: LossShare,  // the share of this end's packets the far end last said never reached it
    // Go's `standIn`, `dgSent` and `dgDropped` are omitted: standIn only fed
    // sizing's Arrived branch (not ported), and datagram send is not ported.
    cr: Careful,
    spurious: u64, // packets the far end counted missing that arrived after all
    dg_recv: u64,
    dg_overrun: u64, // received, and dropped unread: the stream held 64
    new_data: bool,  // the packet being built carries data never sent before
    backlog: u64,    // bytes the streams hold unsent, as of the turn's start
    burst_left: i64, // bytes of a short burst after a pause still to send at burstRate
    burst_rate: f64, // bytes per second
    lost_count: u64,
    pto_total: u64,
    stripes: Vec<StripeRef>,
    live: i32, // of them, not yet done
    open: Option<StripeRef>,
    touched: Vec<StripeRef>,
    supply: Vec<StripeRef>, // those being sent repairs, oldest first
    quiet_due: Option<Instant>, // when the sender's stop closes the open stripe
    quiet_held: bool,       // it stopped because the window holds it, not for want of anything to send
    quiet_done: bool,       // the stop has been acted on
    last_member: u64,       // the last packet put in a stripe
    peer_mark: u64,         // the highest watermark a packet known to have arrived carried
    mark_due: Option<Instant>, // when a ping goes to carry a later one (markDelay)
    repairs_sent: u64,
    repaired: u64,
    stripes_closed: u64,
    stripe_packets: u64,
    store: RecvStore,
    sets: Vec<RecvSet>,
    arr: Arrivals, // the account of what has arrived, as the reports say it (tally.go)
    far: FarState, // and the far end's, as its last report said it
    tell_whole: i32, // reports still to go by themselves after a stripe became whole (reportsSent)
    rebuilt: u64,    // packets rebuilt from repairs
    repairs_in: u64,
    repairs_late: u64,
    repairs_over: u64,
    conn_consumed_base: u64, // what streams since forgotten had consumed
    forgotten: HashMap<u64, GoneStream>, // streams forgotten lately
    accept_q: Vec<Rc<RefCell<Stream>>>, // streams announced and waiting for accept()
}

impl Conn {
    /// In-memory regression harness constructor; production uses entropy and
    /// real time through `new`. This seed affects BBR only, never session keys.
    pub fn for_simulation(cfg: Config, now: Instant, seed: u64) -> Conn {
        let mut c = Self::new(cfg);
        c.last_recv = now;
        c.cc.seed_for_simulation(seed);
        c
    }

    pub fn new(cfg: Config) -> Conn {
        let mut cfg = cfg;
        cfg.defaults();
        let mss = std::cmp::max(cfg.max_packet, 1200); // not known yet: a typical path's
        let mut c = Conn {
            cfg,
            streams: HashMap::new(),
            next_id: if cfg.client { 1 } else { 2 },
            closed: false,
            pn: 0,
            unacked: Vec::new(),
            listed: 0,
            settled: 0,
            inflight: 0,
            srtt: Duration::ZERO,
            rttvar: Duration::ZERO,
            latest_rtt: Duration::ZERO,
            rtt_reset_due: None,
            rtt_hist: RttHist::new(),
            min_rtt: Duration::ZERO,
            pto_count: 0,
            last_eliciting: None,
            probes_due: 0,
            delivered: 0,
            delivered_at: None,
            first_sent_at: None,
            app_limited_until: 0,
            cc: Bbr::new(mss),
            next_send: None,
            elicited_no_ak: 0,
            ack_thresh: ACK_EVERY as usize,
            ack_delay: cfg.max_ack_delay,
            peer_af_seq: 0,
            af_seq: 0,
            af_thresh: 0,
            af_delay: Duration::ZERO,
            ack_due: None,
            ack_now: false,
            conn_peer_max: DEFAULT_CONN_WINDOW,
            peer_window: DEFAULT_STREAM_WINDOW,
            conn_told: false,
            windows_due: cfg.stream_window != DEFAULT_STREAM_WINDOW
                || cfg.conn_window != DEFAULT_CONN_WINDOW,
            conn_sent: 0,
            conn_recv_max: cfg.conn_window,
            conn_recvd: 0,
            conn_consumed: 0,
            ctrl: Vec::new(),
            last_recv: Instant::now(),
            last_send_at: None,
            ping_due: false,
            sent_bytes: 0,
            sent_packets: 0,
            lost_bytes: 0,
            outq: Vec::new(),
            head_len: 0,
            loss: LossShare::default(),
            seen_said: 0,
            seen_once: false,
            told: LossShare::default(),
            cr: Careful::default(),
            spurious: 0,
            dg_recv: 0,
            dg_overrun: 0,
            new_data: false,
            backlog: 0,
            burst_left: 0,
            burst_rate: 0.0,
            lost_count: 0,
            pto_total: 0,
            stripes: Vec::new(),
            live: 0,
            open: None,
            touched: Vec::new(),
            supply: Vec::new(),
            quiet_due: None,
            quiet_held: false,
            quiet_done: false,
            last_member: 0,
            peer_mark: 0,
            mark_due: None,
            repairs_sent: 0,
            repaired: 0,
            stripes_closed: 0,
            stripe_packets: 0,
            store: RecvStore::default(),
            sets: Vec::new(),
            arr: Arrivals::default(),
            far: FarState::default(),
            tell_whole: 0,
            rebuilt: 0,
            repairs_in: 0,
            repairs_late: 0,
            repairs_over: 0,
            conn_consumed_base: 0,
            forgotten: HashMap::new(),
            accept_q: Vec::new(),
        };
        c.cr_start(cfg.resume.as_ref());
        c
    }

    // ---- the public API ----

    /// Feed one packet in, as the loop's `Receive` would.
    pub fn receive(&mut self, pkt: &[u8], now: Instant) {
        self.on_packet(pkt, now);
    }

    /// What Send/SendBatch would have been handed: the packets built since
    /// the last take_out.
    pub fn take_out(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.outq)
    }

    /// The timers the loop runs each turn.
    pub fn on_timers(&mut self, now: Instant) {
        if self.rtt_reset_due.is_some_and(|due| now >= due) {
            self.rtt_reset_due = None;
            self.srtt = Duration::ZERO;
            self.rttvar = Duration::ZERO;
            self.latest_rtt = Duration::ZERO;
            self.min_rtt = Duration::ZERO;
            self.cc.min_rtt = Duration::ZERO;
        }
        self.cr_check(now);
        if let Some(idle) = self.cfg.idle_timeout {
            if !idle.is_zero() && now.saturating_duration_since(self.last_recv) > idle {
                self.close();
                return;
            }
        }
        if self.keeps_alive() && !self.ping_due {
            if let Some(ka) = self.cfg.keepalive {
                let since = self
                    .last_send_at
                    .map_or(Duration::from_secs(86400), |t| now.saturating_duration_since(t));
                if since >= ka {
                    self.ping_due = true;
                }
            }
        }
        if self.inflight > 0 {
            if let Some(le) = self.last_eliciting {
                if now >= ia(le, self.pto()) {
                    self.pto_count += 1;
                    self.pto_total += 1;
                    if self.pto_count > 10 {
                        self.pto_count = 10;
                    }
                    self.probes_due = MAX_PTO_PROBES;
                    self.last_eliciting = Some(now);
                }
            }
        }
        if let Some(d) = self.ack_due {
            if now >= d {
                self.ack_now = true;
            }
        }
        if let Some(due) = self.arr.settle_due() {
            if now >= due && self.arr.settle(now) {
                self.ack_now = true; // a number waited for is now taken as lost: the sender waits to hear it
            }
        }
        self.quiet_timer(now);
        self.mark_timer(now);
    }

    /// When the next turn is due, or None when the connection is closed.
    pub fn next_deadline(&mut self, now: Instant) -> Option<Instant> {
        if self.closed {
            return None;
        }
        let mut timers = crate::engine::TimerQueue::default();
        let mut consider = |t| timers.schedule(t);
        consider(self.rtt_reset_due);
        if self.cr.state == CrState::Unvalidated { consider(self.cr.until); }
        consider(self.ack_due);
        consider(self.arr.settle_due());
        if let Some(idle) = self.cfg.idle_timeout {
            if !idle.is_zero() {
                consider(Some(ia(ia(self.last_recv, idle), Duration::from_millis(1))));
            }
        }
        if self.keeps_alive() {
            if let Some(ka) = self.cfg.keepalive {
                consider(self.last_send_at.map(|t| ia(t, ka)));
            }
        }
        consider(self.quiet_due);
        consider(self.mark_due);
        if self.inflight > 0 {
            consider(self.last_eliciting.map(|t| ia(t, self.pto())));
        }
        let mp = self.cfg.max_packet;
        if self.want_send() && self.window_open(mp) {
            consider(Some(self.next_send.map_or(now, |t| ib(t, PACING_QUANTUM))));
        }
        let mut d = timers.next_deadline()?.saturating_duration_since(now);
        if mp < MIN_PACKET_BYTES && d < NO_PACKET_POLL {
            d = NO_PACKET_POLL;
        }
        Some(ia(now, d))
    }

    /// One turn of the sender, as the loop's `sendAll`.
    pub fn send_all(&mut self, now: Instant) {
        self.send_all_inner(now);
        self.reap(now);
    }

    fn send_all_inner(&mut self, now: Instant) {
        self.queue_window_updates(now);
        self.queue_ack_frequency();
        // Go defers flush+wakeWriters here; flush is take_out's job and
        // writers are synchronous in this port.
        self.cr_check(now);
        self.stripes_review(now);
        if self.backlog == 0 && self.inflight > 0 {
            self.quiet(now, false);
        }
        if self.inflight == 0
            && self.backlog > 0
            && self.backlog <= MAX_SHORT_BURST
            && self.burst_left <= 0
        {
            let srtt = if self.srtt.is_zero() {
                self.cfg.initial_rtt
            } else {
                self.srtt
            };
            self.burst_left = self.backlog as i64;
            self.burst_rate = self.backlog as f64 / dur_nanos(srtt.as_nanos() / 4).as_secs_f64();
        }
        let waiting = self.backlog + self.supply.len() as u64 * self.cfg.max_packet as u64;
        let bdp = self.cc.bdp() as u64;
        if (self.cc.bw.get() > 0.0 && (self.inflight.max(0) as u64) + waiting < bdp)
            || (self.cc.bw.get() == 0.0
                && waiting < self.cfg.max_packet as u64
                && self.inflight < self.cc.cwnd() as i64)
        {
            self.app_limited_until = std::cmp::max(
                self.app_limited_until,
                self.delivered + self.inflight.max(0) as u64 + waiting + 1,
            );
        }
        for _ in 0..1024 {
            let mp = self.cfg.max_packet;
            if mp < MIN_PACKET_BYTES {
                return;
            }
            let probe = self.probes_due > 0;
            let cwnd_ok = self.window_open(mp);
            if !probe && !(cwnd_ok && self.pace_may_send(now)) {
                if self.ack_now {
                    // a report alone, which neither window nor pacing holds back
                    self.send_packet(now, mp, false);
                }
                if !self.want_send() {
                    self.quiet(now, false);
                } else if !cwnd_ok {
                    self.quiet(now, true);
                }
                return; // a report, or the pacing timer brings the loop back
            }
            let (sent, eliciting) = self.send_packet(now, mp, true);
            if !sent {
                if cwnd_ok && !self.has_unsent() {
                    self.app_limited_until = self.delivered + self.inflight.max(0) as u64 + 1;
                    self.quiet(now, false);
                }
                return;
            }
            if probe && eliciting {
                self.probes_due -= 1;
            }
            if !eliciting {
                return; // a report went out alone: there was no data
            }
            // Go re-reads the clock here; the caller's simulated time does
            // not advance inside one call, so `now` stands.
        }
    }

    pub fn open(&mut self, addr: &str) -> u64 {
        if addr.len() > 255 {
            return 0;
        }
        if self.closed {
            return 0;
        }
        let id = self.next_id;
        self.next_id += 2;
        let s = Rc::new(RefCell::new(Stream::new(
            id,
            addr,
            true,
            self.peer_window,
            self.cfg.stream_window,
            self.cfg.max_packet,
        )));
        self.streams.insert(id, s);
        id
    }

    /// The ids of streams announced since the last accept.
    pub fn accept(&mut self) -> Vec<u64> {
        let q = std::mem::take(&mut self.accept_q);
        q.iter().map(|s| s.borrow().id).collect()
    }

    /// Queue what fits of `data` for stream `id`; returns how much went.
    /// `fin` closes the write side once all of it is queued.
    pub fn write(&mut self, id: u64, data: &[u8], fin: bool) -> usize {
        let Some(s) = self.streams.get(&id).cloned() else {
            return 0;
        };
        let mut sb = s.borrow_mut();
        if sb.err.is_some() || sb.write_closed {
            return 0;
        }
        let room = self.cfg.send_buffer.saturating_sub(sb.send_q.len());
        let n = room.min(data.len());
        if n == 0 {
            return 0;
        }
        sb.send_q.push(&data[..n]);
        if fin && n == data.len() {
            sb.write_closed = true;
        }
        n
    }

    /// Everything delivered and unread for stream `id`, or None.
    pub fn read(&mut self, id: u64) -> Option<Vec<u8>> {
        let Some(s) = self.streams.get(&id).cloned() else {
            return None;
        };
        let mut sb = s.borrow_mut();
        let n = sb.read_q.len();
        if n == 0 {
            return None;
        }
        let mut buf = vec![0u8; n];
        let got = sb.read_q.read(&mut buf);
        if !sb.reset_recv && !sb.reset_sent {
            sb.consumed += got as u64;
        }
        buf.truncate(got);
        Some(buf)
    }

    /// Read at most `max` bytes of stream `id`'s delivered data into `out`
    /// and return how many were moved. Flow control: only the moved bytes
    /// count as consumed (the stream's window reopens by that amount), so a
    /// caller that cannot buffer yet simply passes `max = 0` and the far end
    /// stops sending — the old `read()` emptied and marked consumed the whole
    /// read queue regardless of how many bytes the app could accept.
    pub fn read_into(&mut self, id: u64, max: usize, out: &mut Vec<u8>) -> usize {
        if max == 0 {
            return 0;
        }
        let Some(s) = self.streams.get(&id).cloned() else {
            return 0;
        };
        let mut sb = s.borrow_mut();
        if sb.read_q.is_empty() {
            return 0;
        }
        let want = max.min(sb.read_q.len());
        let mut buf = vec![0u8; want];
        let got = sb.read_q.read(&mut buf);
        if got == 0 {
            return 0;
        }
        if !sb.reset_recv && !sb.reset_sent {
            sb.consumed += got as u64;
        }
        out.extend_from_slice(&buf[..got]);
        got
    }

    /// Close the connection: every stream fails with Closed.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        let streams: Vec<Rc<RefCell<Stream>>> = self.streams.values().cloned().collect();
        for s in streams {
            s.borrow_mut().fail(StreamErr::Closed);
        }
    }

    /// End a stream both ways: FIN after what has been written, and whatever
    /// still arrives is acknowledged and dropped.
    pub fn close_stream(&mut self, id: u64) {
        if let Some(s) = self.streams.get(&id).cloned() {
            let mut sb = s.borrow_mut();
            sb.write_closed = true;
            sb.read_closed = true;
            if !sb.reset_recv && !sb.reset_sent {
                sb.consumed += sb.read_q.len() as u64;
            }
            sb.read_q.reset();
        }
    }

    /// Send FIN after what has been written (Go's CloseWrite).
    pub fn write_close(&mut self, id: u64) {
        if let Some(s) = self.streams.get(&id).cloned() {
            s.borrow_mut().write_closed = true;
        }
    }

    /// Abort a stream both ways; the peer's end fails with Reset.
    pub fn reset(&mut self, id: u64, code: u8) {
        if let Some(s) = self.streams.get(&id).cloned() {
            let mut sb = s.borrow_mut();
            if !sb.reset_sent && !sb.reset_recv {
                sb.want_reset = true;
                sb.reset_code = code;
            }
            sb.fail(StreamErr::Reset);
        }
    }

    /// Whether the far end has finished the stream and all of it has been
    /// delivered to the reader.
    pub fn stream_finished(&self, id: u64) -> bool {
        self.streams
            .get(&id)
            .map(|s| {
                let sb = s.borrow();
                sb.err.is_some() || (sb.fin_recv && sb.recv_next >= sb.recv_fin_off && sb.read_q.is_empty())
            })
            .unwrap_or(true)
    }

    /// Whether the far end's FIN has arrived for the stream.
    pub fn fin_recv(&self, id: u64) -> bool {
        self.streams.get(&id).map(|s| s.borrow().fin_recv).unwrap_or(false)
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Whether this Conn has anything left to do this turn: queued outgoing
    /// packets, open streams, or a timer due now. Used by the lane loop to
    /// skip an idle lane instead of polling it every round.
    pub fn has_work(&self) -> bool {
        !self.outq.is_empty()
            || !self.streams.is_empty()
            || self.backlog > 0
            || self.ping_due
    }

    pub fn needs_poll(&mut self, now: Instant) -> bool {
        self.has_work() || self.next_deadline(now).is_some_and(|d| d <= now)
    }

    pub fn ping(&mut self) {
        self.ping_due = true;
    }

    pub fn stats(&self) -> Stats {
        let mode = match self.cc.mode {
            BbrMode::Startup => "startup",
            BbrMode::Drain => "drain",
            BbrMode::ProbeBw => "probeBW",
            BbrMode::ProbeRtt => "probeRTT",
        };
        let mut loss = -1.0;
        if self.cc.fate_runs > 0 {
            loss = self.cc.loss_down;
        }
        Stats {
            srtt: self.srtt,
            min_rtt: self.min_rtt,
            bandwidth: self.cc.bw.get(),
            cwnd: self.cc.cwnd(),
            inflight: self.inflight,
            streams: self.streams.len(),
            repairs: self.repairs_sent,
            repaired: self.repaired,
            rebuilt: self.rebuilt,
            repairs_in: self.repairs_in,
            repairs_late: self.repairs_late,
            repairs_over: self.repairs_over,
            stripes: self.stripes_closed,
            stripe_packets: self.stripe_packets,
            lost: self.lost_count,
            ptos: self.pto_total,
            spurious: self.spurious,
            datagrams_recv: self.dg_recv,
            datagrams_overrun: self.dg_overrun,
            sent_bytes: self.sent_bytes,
            sent_packets: self.sent_packets,
            lost_bytes: self.lost_bytes,
            delivered_bytes: self.delivered,
            filled: self.cc.filled,
            loss,
            mode,
            pacing_rate: self.cc.pacing_rate(self.srtt),
            loss_factor: self.cc.loss_factor(),
            loss_below: self.cc.loss_down,
            loss_at: self.cc.loss_up,
            overdriven: self.cc.congested,
            knee: self.cc.knee,
            path_rtt: self.cc.min_rtt,
            packet_loss: self.loss.share,
            resume: self.cr.outcome,
            rtt_p50_us: self.rtt_hist.percentile(0.50),
            rtt_p95_us: self.rtt_hist.percentile(0.95),
        }
    }

    pub fn packet_loss(&self) -> f64 {
        self.loss.share
    }

    // ---- receiving ----

    fn on_packet(&mut self, p: &[u8], now: Instant) {
        let (pn, below, frames) = match parse_packet(p) {
            Ok(x) => x,
            Err(_) => return,
        };
        if below > pn {
            return;
        }
        self.last_recv = now;
        let mut nr = 0usize;
        while nr < frames.len() && is_report(frames[nr].typ) {
            nr += 1;
        }
        self.on_frames(&frames[..nr], now);
        let frames = &frames[nr..];
        if pn == 0 {
            return;
        }
        self.recv_advance(pn - below);
        let mut eliciting = false;
        let mut repair_off: Option<u64> = None;
        for f in frames {
            match f.typ {
                F_TALLY | F_MEMBER | F_SEEN => {}
                F_REPAIR => {
                    eliciting = true;
                    repair_off = Some(f.off);
                }
                _ => eliciting = true,
            }
        }
        let (of, index) = member_of(pn, frames);
        let is_member = of != 0;
        let dup = self.store.got(pn);
        if !dup {
            if (is_member && (self.store.held > self.recv_cap() || !self.set_fits(of)))
                || (repair_off.is_some() && !self.set_fits(repair_off.unwrap()))
            {
                return;
            }
            let keep = if is_member { Some(own_part(p)) } else { None };
            if !self.store.put(pn, keep, of, index) {
                return;
            }
            if is_member {
                let i = self.set_of(of);
                self.sets[i].got += 1;
            }
        }
        let top = self.arr.top;
        let settled = self.arr.settled;
        self.arr.add(pn, p.len(), now, !dup);
        self.seen_said += 1;
        if pn > top {
            if self.arr.settle(now) {
                self.ack_now = true;
            }
        } else if eliciting && pn < settled {
            self.ack_now = true;
        }
        if eliciting {
            self.elicited_no_ak += 1;
            if self.elicited_no_ak >= self.ack_thresh as i32 {
                self.ack_now = true;
            } else if self.ack_due.is_none() {
                self.ack_due = Some(ia(now, self.ack_delay));
            }
        }
        if dup {
            return;
        }
        self.on_frames(frames, now);
        if is_member && !self.sets.is_empty() {
            self.sets_on_data(of, now);
        }
    }

    fn on_rebuilt(&mut self, b: &[u8], now: Instant) {
        let (pn, _, frames) = match parse_packet(b) {
            Ok(x) => x,
            Err(_) => return,
        };
        // its stripe is whole: where it was in it no longer matters
        if self.store.got(pn) || !self.store.put(pn, None, 0, 0) {
            return;
        }
        self.rebuilt += 1;
        self.on_frames(&frames, now);
    }

    fn on_frames(&mut self, frames: &[Frame], now: Instant) {
        for f in frames {
            match f.typ {
                F_TALLY => {
                    if let Some(t) = &f.tally {
                        self.on_tally(t, now);
                    }
                }
                F_GONE => {
                    self.gone();
                }
                F_SEEN => {
                    if f.max > 0 {
                        self.told = LossShare {
                            share: f.off as f64 / f.max as f64,
                            seen: std::cmp::min(f.max as usize, LOSS_SPAN),
                            ..Default::default()
                        };
                    }
                }
                F_REPAIR => {
                    self.on_repair(f, now);
                }
                F_DATAGRAM => {
                    if let Some(s) = self.peer_stream(f.id) {
                        let over = s.borrow_mut().push_datagram(&f.data);
                        if over {
                            self.dg_overrun += 1;
                        }
                        self.dg_recv += 1;
                    }
                }
                F_ACKFREQ => {
                    if f.id > self.peer_af_seq {
                        self.peer_af_seq = f.id;
                        self.ack_thresh =
                            std::cmp::min(std::cmp::max(f.max, 1), ACK_EVERY) as usize;
                        self.ack_delay = Duration::from_micros(f.off).min(self.cfg.max_ack_delay);
                    }
                }
                F_STREAM => {
                    if let Some(s) = self.peer_stream(f.id) {
                        self.on_stream_data(&s, f.off, &f.data, f.fin);
                    } else {
                        self.late_data(f.id, f.off + f.data.len() as u64);
                    }
                }
                F_OPEN => {
                    if let Some(s) = self.peer_stream(f.id) {
                        let announce = {
                            let mut sb = s.borrow_mut();
                            let a = sb.addr.is_empty() && !sb.accepted;
                            sb.addr = f.addr.clone();
                            if a {
                                sb.accepted = true;
                            }
                            a
                        };
                        if announce {
                            if self.accept_q.len() < ACCEPT_QUEUE {
                                self.accept_q.push(s);
                            } else {
                                self.reset_stream(&s, 1);
                            }
                        }
                    }
                }
                F_WINDOWS => {
                    if !self.conn_told {
                        self.conn_peer_max = f.max;
                    }
                    self.peer_window = f.id;
                    let streams: Vec<Rc<RefCell<Stream>>> = self.streams.values().cloned().collect();
                    for s in streams {
                        let mut sb = s.borrow_mut();
                        if !sb.peer_told {
                            sb.peer_max = f.id;
                        }
                    }
                }
                F_MAXDATA => {
                    if f.id == 0 {
                        self.conn_told = true;
                        if f.max > self.conn_peer_max {
                            self.conn_peer_max = f.max;
                        }
                    } else if let Some(s) = self.streams.get(&f.id).cloned() {
                        let mut sb = s.borrow_mut();
                        if f.max > sb.peer_max || !sb.peer_told {
                            sb.peer_max = f.max;
                        }
                        sb.peer_told = true;
                    }
                }
                F_RESET => {
                    if let Some(s) = self.streams.get(&f.id).cloned() {
                        let mut sb = s.borrow_mut();
                        sb.reset_recv = true;
                        sb.write_off_locked();
                        sb.fail(StreamErr::Reset);
                    }
                }
                _ => {}
            }
        }
    }

    fn peer_stream(&mut self, id: u64) -> Option<Rc<RefCell<Stream>>> {
        if let Some(s) = self.streams.get(&id) {
            return Some(s.clone());
        }
        let peer_odd = !self.cfg.client;
        if id == 0 || (id % 2 == 1) != peer_odd || self.closed {
            return None; // ours and gone, or not a number the peer may use
        }
        if self.forgotten.contains_key(&id) {
            return None; // finished here; this is a late copy
        }
        let mut n = 0;
        for sid in self.streams.keys() {
            if (sid % 2 == 1) == peer_odd {
                n += 1;
            }
        }
        if n >= self.cfg.max_streams {
            return None;
        }
        let s = Rc::new(RefCell::new(Stream::new(
            id,
            "",
            false,
            self.peer_window,
            self.cfg.stream_window,
            self.cfg.max_packet,
        )));
        self.streams.insert(id, s.clone());
        Some(s)
    }

    fn on_stream_data(&mut self, s: &Rc<RefCell<Stream>>, off: u64, data: &[u8], fin: bool) {
        let end = off + data.len() as u64;
        let slack =
            std::cmp::max(DEFAULT_STREAM_WINDOW, self.cfg.stream_window) - self.cfg.stream_window;
        enum Act {
            None,
            Reset(u8),
            Data,
        }
        let act = {
            let sb = s.borrow();
            if sb.reset_recv || sb.reset_sent {
                Act::None
            } else if end > sb.recv_max + slack {
                Act::Reset(2) // the peer ignored flow control
            } else if sb.read_closed && end > sb.recv_next && !data.is_empty() {
                Act::Reset(RESET_STOPPED)
            } else {
                Act::Data
            }
        };
        match act {
            Act::Reset(code) => {
                self.reset_stream(s, code);
                return;
            }
            Act::None => {
                let mut sb = s.borrow_mut();
                if end > sb.recv_high {
                    self.conn_recvd += end - sb.recv_high;
                    sb.recv_high = end;
                }
                sb.write_off_locked();
                return;
            }
            Act::Data => {}
        }
        let mut sb = s.borrow_mut();
        if fin {
            sb.fin_recv = true;
            sb.recv_fin_off = end;
        }
        if end > sb.recv_high {
            self.conn_recvd += end - sb.recv_high;
            sb.recv_high = end;
        }
        if end > sb.recv_next && !data.is_empty() {
            if off > sb.recv_next {
                sb.keep_segment(off, data); // ahead of a gap
            } else {
                let start = (sb.recv_next - off) as usize;
                sb.deliver_locked(&data[start..]);
                while !sb.segs.is_empty() && sb.segs[0].off <= sb.recv_next {
                    let sg = sb.segs.remove(0);
                    let e = sg.off + sg.b.len() as u64;
                    if e > sb.recv_next {
                        let start = (sb.recv_next - sg.off) as usize;
                        sb.deliver_locked(&sg.b[start..]);
                    }
                }
                if sb.segs.is_empty() {
                    sb.segs = Vec::new();
                }
            }
        }
    }

    fn update_rtt(&mut self, sample: Duration, ack_delay: Duration, now: Instant) {
        self.rtt_reset_due = Some(now + Duration::from_secs(120));
        if sample.is_zero() {
            return;
        }
        self.latest_rtt = sample;
        self.rtt_hist.record(sample);
        if self.min_rtt.is_zero() || sample < self.min_rtt {
            self.min_rtt = sample;
        }
        let mut ack_delay = ack_delay;
        if ack_delay > self.cfg.max_ack_delay {
            ack_delay = self.cfg.max_ack_delay;
        }
        let adj = match sample.checked_sub(ack_delay) {
            Some(d) if d >= self.min_rtt => d,
            _ => sample,
        };
        if self.srtt.is_zero() {
            self.srtt = adj;
            self.rttvar = dur_nanos(adj.as_nanos() / 2);
            return;
        }
        let d = if self.srtt > adj {
            self.srtt - adj
        } else {
            adj - self.srtt
        };
        let rttvar_ns = (self.rttvar.as_nanos() * 3 + d.as_nanos()) / 4;
        let srtt_ns = (self.srtt.as_nanos() * 7 + adj.as_nanos()) / 8;
        self.rttvar = Duration::from_nanos(std::cmp::min(rttvar_ns, u64::MAX as u128) as u64);
        self.srtt = Duration::from_nanos(std::cmp::min(srtt_ns, u64::MAX as u128) as u64);
    }

    fn on_frames_acked(&mut self, frames: &[SentFrame]) {
        for f in frames {
            match f.typ {
                F_STREAM => {
                    if let Some(s) = self.streams.get(&f.id).cloned() {
                        let mut sb = s.borrow_mut();
                        sb.unacked = sb.unacked.saturating_sub(f.len);
                        if f.fin {
                            sb.fin_acked = true;
                        }
                    }
                }
                F_OPEN => {
                    if let Some(s) = self.streams.get(&f.id).cloned() {
                        s.borrow_mut().open_acked = true;
                    }
                }
                F_RESET => {
                    if let Some(s) = self.streams.get(&f.id).cloned() {
                        s.borrow_mut().reset_acked = true;
                    }
                }
                _ => {}
            }
        }
    }

    fn compact(&mut self) {
        if self.unacked.len() > 256 && self.unacked.capacity() > 4 * self.unacked.len() {
            let v: Vec<Rc<RefCell<SentPacket>>> = self.unacked.iter().cloned().collect();
            self.unacked = v;
        }
    }

    fn queue_ack_frequency(&mut self) {
        if self.srtt.is_zero() {
            return;
        }
        let every = ack_every_for(self.cc.cwnd() as i64, self.cfg.max_packet as i64);
        let delay = {
            let d = dur_nanos(self.srtt.as_nanos() / 4);
            d.max(Duration::from_millis(1)).min(self.cfg.max_ack_delay)
        };
        let af3 = self.af_delay.as_nanos() * 3 / 4;
        let af5 = self.af_delay.as_nanos() * 5 / 4;
        if every == self.af_thresh as i64 && delay.as_nanos() > af3 && delay.as_nanos() < af5 {
            return;
        }
        self.af_seq += 1;
        self.af_thresh = every as usize;
        self.af_delay = delay;
        self.ctrl.push(CtrlFrame {
            typ: F_ACKFREQ,
            id: self.af_seq,
            max: every as u64,
            off: delay.as_micros() as u64,
            ..Default::default()
        });
    }

    fn pto(&self) -> Duration {
        let mut srtt = self.srtt;
        let mut v = self.rttvar;
        if srtt.is_zero() {
            srtt = self.cfg.initial_rtt;
            v = dur_nanos(self.cfg.initial_rtt.as_nanos() / 2);
        }
        if v.as_nanos() * 4 < Duration::from_millis(1).as_nanos() {
            v = Duration::from_micros(250);
        }
        let base_ns = srtt.as_nanos() + 4 * v.as_nanos() + self.cfg.max_ack_delay.as_nanos();
        let shift = std::cmp::min(self.pto_count.max(0) as u32, 63);
        let ns = base_ns.saturating_mul(1u128 << shift);
        Duration::from_nanos(std::cmp::min(ns, u64::MAX as u128) as u64)
    }

    fn keeps_alive(&self) -> bool {
        match self.cfg.keepalive {
            Some(k) if !k.is_zero() => {}
            _ => return false,
        }
        if self.inflight != 0 {
            return false;
        }
        !self.streams.is_empty()
    }

    fn window_open(&self, size: usize) -> bool {
        let mut w = self.cc.cwnd() as i64;
        if let Some(s) = self.supply.first() {
            if s.borrow().tail && self.cc.mode != BbrMode::ProbeRtt {
                w *= 2; // (not in ProbeRTT, which is there to empty the path)
            }
        }
        self.inflight + size as i64 <= w
    }

    fn has_unsent(&self) -> bool {
        if !self.supply.is_empty() {
            return true;
        }
        // dgOut is always empty: datagram sending is omitted from this port
        let streams: Vec<Rc<RefCell<Stream>>> = self.streams.values().cloned().collect();
        for s in streams {
            let sb = s.borrow();
            if !sb.reset_sent && !sb.reset_recv && sb.send_next < sb.fin_off() {
                return true;
            }
        }
        false
    }

    fn want_send(&self) -> bool {
        if !self.ctrl.is_empty() || self.probes_due > 0 || self.ping_due || !self.supply.is_empty()
        {
            return true;
        }
        let streams: Vec<Rc<RefCell<Stream>>> = self.streams.values().cloned().collect();
        for s in streams {
            if s.borrow().has_sendable(self.conn_peer_max > self.conn_sent) {
                return true;
            }
        }
        false
    }

    fn pace_may_send(&self, now: Instant) -> bool {
        self.next_send
            .map_or(true, |t| t.saturating_duration_since(now) <= Duration::from_millis(2))
    }

    // ---- sending ----

    fn send_packet(&mut self, now: Instant, max_packet: usize, with_data: bool) -> (bool, bool) {
        self.stripe_full(now);
        self.pn += 1;
        let pn = self.pn;
        self.new_data = false;
        let mark = self.watermark(pn);
        self.head_len = uv_len(pn) + uv_len(pn - mark);
        let mut rep: Option<StripeRef> = None;
        let mut seed = 0u32;
        let mut sym: Vec<u8> = Vec::new();
        let mut with_data = with_data;
        if with_data && self.cfg.fec {
            rep = self.stripe_owing();
            if rep.is_none() && self.probes_due > 0 {
                rep = self.stripe_probe(now);
            }
            if let Some(r) = &rep {
                (seed, sym) = self.stripe_repair(r);
            }
        }
        let mut need = 0usize;
        if with_data && rep.is_none() {
            need = self.datagram_head(); // 0: datagram sending is omitted
        }
        let head_len = self.head_len;
        let before = |n: usize| 1 + uv_len(n as u64) + n + head_len;
        let mut has_ack = false;
        let ack_rides = !self.ack_now;
        let mut reports: Vec<u8> = Vec::new();
        if (self.ack_now || (self.ack_due.is_some() && with_data)) && self.arr.top_at.is_some() {
            let mut ack = self.append_report(Vec::new(), now);
            ack = self.append_seen(ack);
            let n = before(ack.len());
            let sym_len = sym.len();
            let too_big = (rep.is_some() && n + REPAIR_HEADER + sym_len > max_packet)
                || (need > 0 && n + need > max_packet.saturating_sub(MEMBER_ROOM));
            if too_big {
                if self.ack_now {
                    rep = None;
                    with_data = false;
                    reports = ack;
                    has_ack = true;
                }
            } else {
                reports = ack;
                has_ack = true;
            }
        }
        let mut saw = has_ack;
        if !has_ack && (self.seen_said >= SEEN_EVERY || !self.seen_once) {
            let n = before(SEEN_ROOM);
            let sym_len = sym.len();
            if (rep.is_none() || n + REPAIR_HEADER + sym_len <= max_packet)
                && (need == 0 || n + need <= max_packet.saturating_sub(MEMBER_ROOM))
            {
                reports = self.append_seen(Vec::new());
                saw = !reports.is_empty();
            }
        }
        let mut b = report_part(Vec::with_capacity(max_packet), &reports);
        let own = b.len(); // where the packet's own content begins
        put_uv(&mut b, pn);
        put_uv(&mut b, pn - mark);
        let mut frames: Vec<SentFrame> = Vec::new();
        let mut of: Option<StripeRef> = None; // the stripe this packet is of, if it carries something
        let mut is_member = false;
        let mut must = false;
        if let Some(r) = &rep {
            let (first, span, k) = {
                let rb = r.borrow();
                (rb.first, rb.span, rb.k)
            };
            append_repair(&mut b, first, span, k as u64, seed, &sym);
            frames.push(SentFrame {
                typ: F_REPAIR,
                ..Default::default()
            });
        } else if with_data {
            (b, frames) = self.fill(b, max_packet.saturating_sub(MEMBER_ROOM), frames);
            if frames.is_empty() && (self.ping_due || self.probes_due > 0) {
                b.push(F_PING);
                frames.push(SentFrame {
                    typ: F_PING,
                    ..Default::default()
                });
            }
            (is_member, must) = member(&frames);
            if is_member {
                let (s, index) = self.stripe_for(pn, now);
                let first = match &s {
                    Some(x) => x.borrow().first,
                    None => pn,
                };
                of = s;
                append_member(&mut b, index, pn - first);
            }
        }
        if frames.is_empty() && (!has_ack || ack_rides) {
            self.pn -= 1;
            return (false, false);
        }
        if has_ack {
            self.ack_now = false;
            self.ack_due = None;
            self.elicited_no_ak = 0;
            self.reports_sent(now);
        }
        if saw {
            self.seen_said = 0;
            self.seen_once = true;
        }
        if frames.is_empty() {
            self.pn -= 1;
            b.truncate(own);
            self.emit(now, b);
            return (true, false);
        }
        let own_bytes = b[own..].to_vec();
        let size = b.len();
        self.emit(now, b);
        self.ping_due = false;
        self.last_send_at = Some(now);
        if self.inflight == 0 {
            self.first_sent_at = Some(now);
            self.delivered_at = Some(now);
        }
        let mut carries = rep.is_some();
        for f in &frames {
            if f.typ == F_STREAM || f.typ == F_DATAGRAM {
                carries = true;
                break;
            }
        }
        let limited = self.app_limited_until > 0 || !carries || self.cc.mode == BbrMode::ProbeRtt;
        let phase = self.cr_phase_now(limited);
        let cycle = self.cc.cycle_id(limited);
        let p = Rc::new(RefCell::new(SentPacket {
            pn,
            at: now,
            size,
            frames,
            delivered: self.delivered,
            delivered_at: self.delivered_at,
            first_sent_at: self.first_sent_at,
            app_limited: limited,
            phase,
            cycle,
            mark,
            st: None,
            repair: false,
            b: None,
            must,
            r#in: false,
        }));
        if let Some(r) = &rep {
            p.borrow_mut().st = Some(r.clone());
            p.borrow_mut().repair = true;
            r.borrow_mut().reps.push(p.clone());
            let poke = r.borrow().poke;
            r.borrow_mut().poke = std::cmp::max(poke - 1, 0);
            r.borrow_mut().rep_fly += 1;
            self.repairs_sent += 1;
        } else if is_member {
            self.stripe_add(of.as_ref(), &p, own_bytes, must);
        }
        if phase == CR_PHASE {
            self.cr.sent += size as f64;
        }
        if p.borrow().delivered_at.is_none() {
            p.borrow_mut().delivered_at = Some(now);
        }
        self.unacked.push(p);
        self.listed += size as i64;
        self.inflight += size as i64;
        self.last_eliciting = Some(now);
        let srtt = if self.srtt.is_zero() {
            self.cfg.initial_rtt
        } else {
            self.srtt
        };
        let mut rate = self.cc.pacing_rate(srtt);
        if self.burst_left > 0 {
            rate = rate.max(self.burst_rate);
            self.burst_left -= size as i64;
        } else if let Some(r) = &rep {
            // and the repairs of such a burst are of it
            let br = r.borrow().burst_rate;
            rate = rate.max(br);
        }
        if rate > 0.0 {
            let gap = Duration::from_secs_f64(size as f64 / rate);
            let floor = ib(now, Duration::from_millis(2)); // a quiet spell earns no more than a short burst
            let cur = match self.next_send {
                Some(t) if t >= floor => t,
                _ => floor,
            };
            self.next_send = Some(ia(cur, gap));
        }
        (true, true)
    }

    fn emit(&mut self, _now: Instant, b: Vec<u8>) {
        self.sent_bytes += b.len() as u64;
        self.sent_packets += 1;
        self.outq.push(b);
    }

    fn queue_window_updates(&mut self, now: Instant) {
        self.backlog = 0;
        let rtt = if self.srtt.is_zero() {
            self.cfg.initial_rtt
        } else {
            self.srtt
        };
        let streams: Vec<Rc<RefCell<Stream>>> = self.streams.values().cloned().collect();
        let mut consumed = 0u64;
        let mut resets: Vec<(Rc<RefCell<Stream>>, u8)> = Vec::new();
        for s in &streams {
            let mut sb = s.borrow_mut();
            if sb.want_reset && !sb.reset_sent {
                resets.push((s.clone(), sb.reset_code));
            }
            consumed += sb.consumed;
            if !sb.reset_sent && !sb.reset_recv {
                let fo = sb.fin_off();
                self.backlog += fo - sb.send_next;
            }
            sb.reader_pace(now, rtt);
            if !sb.fin_recv && !sb.reset_recv && !sb.reset_sent {
                let limit = sb.recv_limit();
                if limit >= sb.recv_max + sb.window() / WINDOW_STEP {
                    sb.recv_max = limit;
                    let id = sb.id;
                    let max = sb.recv_max;
                    self.ctrl.push(CtrlFrame {
                        typ: F_MAXDATA,
                        id,
                        max,
                        ..Default::default()
                    });
                }
            }
        }
        for (s, code) in resets {
            self.reset_stream(&s, code);
        }
        // dgOut is always empty: datagram sending is omitted
        self.conn_consumed = self.conn_consumed_base + consumed;
        if self.conn_consumed + self.cfg.conn_window
            >= self.conn_recv_max + self.cfg.conn_window / WINDOW_STEP
        {
            self.conn_recv_max = self.conn_consumed + self.cfg.conn_window;
            self.ctrl.push(CtrlFrame {
                typ: F_MAXDATA,
                id: 0,
                max: self.conn_recv_max,
                ..Default::default()
            });
        }
    }

    fn fill(
        &mut self,
        mut b: Vec<u8>,
        max_packet: usize,
        mut frames: Vec<SentFrame>,
    ) -> (Vec<u8>, Vec<SentFrame>) {
        if self.windows_due {
            let mut nb = b.clone();
            append_windows(&mut nb, self.cfg.stream_window, self.cfg.conn_window);
            if nb.len() <= max_packet {
                b = nb;
                frames.push(SentFrame {
                    typ: F_WINDOWS,
                    ..Default::default()
                });
                self.windows_due = false;
            }
        }
        let mut ci = 0usize;
        while ci < self.ctrl.len() {
            let (typ, id, max, off, code) = {
                let f = &self.ctrl[ci];
                (f.typ, f.id, f.max, f.off, f.code)
            };
            let mut nb = b.clone();
            match typ {
                F_MAXDATA => append_max_data(&mut nb, id, max),
                F_RESET => append_reset(&mut nb, id, code),
                F_ACKFREQ => append_ack_freq(&mut nb, id, max, off),
                _ => {}
            }
            if nb.len() > max_packet {
                break;
            }
            b = nb;
            frames.push(SentFrame { typ, id, max, off, code, ..Default::default() });
            ci += 1;
        }
        if ci > 0 {
            self.ctrl.drain(..ci);
        }
        // fillDatagrams: dgOut is always empty, so this is a no-op here
        let ss: Vec<Rc<RefCell<Stream>>> = self.streams.values().cloned().collect();
        let n = ss.len();
        for k in 0..n {
            let s = &ss[((self.pn as usize) + k) % n];
            let room = max_packet as i64 - b.len() as i64 - STREAM_FRAME_OVERHEAD as i64;
            if room <= 0 {
                break;
            }
            (b, frames) = self.fill_stream(s, b, max_packet, frames);
        }
        (b, frames)
    }

    fn fill_stream(
        &mut self,
        s: &Rc<RefCell<Stream>>,
        mut b: Vec<u8>,
        max_packet: usize,
        mut frames: Vec<SentFrame>,
    ) -> (Vec<u8>, Vec<SentFrame>) {
        loop {
            let zero;
            {
                let mut sb = s.borrow_mut();
                if sb.reset_sent || sb.reset_recv {
                    return (b, frames);
                }
                if sb.local && !sb.open_sent {
                    let mut nb = b.clone();
                    append_open(&mut nb, sb.id, &sb.addr);
                    if nb.len() + STREAM_FRAME_OVERHEAD < max_packet {
                        b = nb;
                        frames.push(SentFrame {
                            typ: F_OPEN,
                            id: sb.id,
                            ..Default::default()
                        });
                        sb.open_sent = true;
                    } else {
                        return (b, frames);
                    }
                }
                let room = max_packet as i64 - b.len() as i64 - STREAM_FRAME_OVERHEAD as i64;
                if room <= 0 {
                    return (b, frames);
                }
                // off/n are assigned on every path that reaches their use
                // below (the one path that skips them returns early).
                let off: u64;
                let mut n: u64;
                let mut fin = false;
                let mut end = sb.fin_off();
                let mut limit = sb.peer_max;
                if self.conn_peer_max > self.conn_sent {
                    let cl = sb.send_next + (self.conn_peer_max - self.conn_sent);
                    if cl < limit {
                        limit = cl;
                    }
                } else {
                    limit = sb.send_next;
                }
                if end > limit {
                    end = limit;
                }
                if sb.send_next >= end {
                    if sb.write_closed && !sb.fin_sent && sb.send_next == sb.fin_off() {
                        // only the FIN is left: it goes alone
                        off = sb.send_next;
                        n = 0;
                        fin = true;
                    } else {
                        return (b, frames);
                    }
                } else {
                    off = sb.send_next;
                    n = end - sb.send_next;
                    if n > room as u64 {
                        n = room as u64;
                    }
                    self.conn_sent += n;
                    self.new_data = true;
                }
                if sb.write_closed && off + n == sb.fin_off() {
                    fin = true;
                }
                append_stream_header(&mut b, sb.id, off, n, fin);
                sb.send_q.append_at(&mut b, 0, n as usize);
                sb.send_q.discard(n as usize);
                sb.send_next += n;
                sb.unacked += n;
                frames.push(SentFrame {
                    typ: F_STREAM,
                    id: sb.id,
                    off,
                    len: n,
                    fin,
                    ..Default::default()
                });
                if fin {
                    sb.fin_sent = true;
                }
                zero = n == 0;
            }
            if zero {
                return (b, frames);
            }
        }
    }

    fn reset_stream(&mut self, s: &Rc<RefCell<Stream>>, code: u8) {
        let already = {
            let mut sb = s.borrow_mut();
            let a = sb.reset_sent;
            sb.reset_sent = true;
            sb.write_off_locked();
            a
        };
        if !already {
            let id = s.borrow().id;
            self.ctrl.push(CtrlFrame {
                typ: F_RESET,
                id,
                code,
                ..Default::default()
            });
        }
        s.borrow_mut().fail(StreamErr::Reset);
    }

    fn reap(&mut self, now: Instant) {
        let entries: Vec<(u64, Rc<RefCell<Stream>>)> =
            self.streams.iter().map(|(k, v)| (*k, v.clone())).collect();
        let mut done: Vec<(u64, u64, u64)> = Vec::new();
        for (id, s) in entries {
            let (fin, consumed, high) = {
                let sb = s.borrow();
                (sb.finished(), sb.consumed, sb.recv_high)
            };
            if fin {
                done.push((id, consumed, high));
            }
        }
        for (id, consumed, high) in done {
            self.conn_consumed_base += consumed;
            self.streams.remove(&id);
            self.forgotten.insert(id, GoneStream { at: now, high });
        }
        if self.forgotten.len() > 1024 {
            let cut = ib(now, Duration::from_secs(60));
            let old: Vec<u64> = self
                .forgotten
                .iter()
                .filter(|(_, g)| g.at < cut)
                .map(|(id, _)| *id)
                .collect();
            for id in old {
                self.forgotten.remove(&id);
            }
        }
    }

    fn late_data(&mut self, id: u64, end: u64) {
        if let Some(g) = self.forgotten.get_mut(&id) {
            if end > g.high {
                self.conn_consumed_base += end - g.high;
                self.conn_recvd += end - g.high;
                g.high = end;
            }
        }
    }

    fn gone(&mut self) {
        let mut reports = Vec::new();
        reports.push(F_GONE);
        let pkt = report_part(Vec::new(), &reports);
        self.outq.push(pkt);
        self.close();
    }

    // ---- the sender's stripes (stripe.go) ----

    /// appendSeen writes the tunnel's count of what arrived here. The
    /// tunnel's Arrived callback is not part of this port, so there is
    /// nothing to say: the input goes back unchanged.
    fn append_seen(&self, b: Vec<u8>) -> Vec<u8> {
        b
    }

    /// sizing is the loss repairs are sized by: this end's own count of what
    /// became of its packets, or the far end's count of them when that rests
    /// on more. (The stand-in branch, which rests on the tunnel's Arrived
    /// count, is not part of this port.)
    fn sizing(&self) -> &LossShare {
        if self.told.seen > self.loss.seen {
            &self.told
        } else {
            &self.loss
        }
    }

    /// watermark is the number of the first packet of the oldest stripe still
    /// to be kept, or pn, the packet being built, when there is none.
    fn watermark(&mut self, pn: u64) -> u64 {
        let mut i = 0;
        while i < self.stripes.len() && self.stripes[i].borrow().done {
            i += 1;
        }
        if i > 0 {
            self.stripes.drain(..i);
        }
        let mut w = pn;
        if let Some(first) = self.stripes.first() {
            w = first.borrow().first;
        }
        w
    }

    fn mark_heard(&mut self, w: u64) {
        self.peer_mark = std::cmp::max(self.peer_mark, w);
    }

    fn mark_timer(&mut self, now: Instant) {
        match self.mark_due {
            Some(d) if now >= d => {}
            _ => return,
        }
        self.mark_due = None;
        if self.live == 0 && self.peer_mark <= self.last_member {
            self.ping_due = true;
        }
    }

    fn stripe_for(&mut self, pn: u64, now: Instant) -> (Option<StripeRef>, usize) {
        let mut s = self.open.clone();
        if let Some(x) = &s {
            let (first, n) = {
                let sb = x.borrow();
                (sb.first, sb.members.len())
            };
            if pn - first >= MAX_STRIPE_SPAN || n as u64 >= super::STRIPE_MAX {
                let conf = self.ahead_conf();
                self.stripe_close(x, now, conf);
                s = None;
            }
        }
        match &s {
            Some(x) => {
                let n = x.borrow().members.len();
                (Some(x.clone()), n)
            }
            None => (None, 0),
        }
    }

    fn stripe_add(
        &mut self,
        s: Option<&StripeRef>,
        p: &Rc<RefCell<SentPacket>>,
        b: Vec<u8>,
        must: bool,
    ) {
        let s = match s {
            Some(x) => x.clone(),
            None => {
                let pn = p.borrow().pn;
                let ns = new_stripe(pn);
                self.stripes.push(ns.clone());
                self.open = Some(ns.clone());
                self.live += 1;
                ns
            }
        };
        self.last_member = p.borrow().pn;
        p.borrow_mut().st = Some(s.clone());
        let blen = b.len();
        p.borrow_mut().b = Some(b);
        p.borrow_mut().must = must;
        {
            let mut sb = s.borrow_mut();
            sb.members.push(p.clone());
            sb.k = sb.members.len() as i64;
            sb.span = p.borrow().pn - sb.first;
            sb.size += blen;
            sb.fly += 1;
            if must {
                sb.must += 1;
            }
            if self.burst_left > 0 {
                sb.burst_rate = self.burst_rate;
            }
        }
        self.quiet_due = None;
        self.quiet_done = false; // the sender is not silent
    }

    fn stripe_size(&self) -> i64 {
        std::cmp::min(
            std::cmp::max((self.cc.bdp() / self.cc.mss) as i64, STRIPE_MIN),
            super::STRIPE_MAX as i64,
        )
    }

    fn stripe_full(&mut self, now: Instant) {
        if let Some(s) = self.open.clone() {
            let (n, first) = {
                let sb = s.borrow();
                (sb.members.len() as i64, sb.first)
            };
            let size = self.stripe_size();
            if n >= size || self.pn + 1 - first >= MAX_STRIPE_SPAN {
                let conf = self.ahead_conf();
                self.stripe_close(&s, now, conf);
            }
        }
    }

    fn ahead_conf(&self) -> f64 {
        if self.app_limited_until > 0 {
            SURE
        } else {
            BULK
        }
    }

    fn stripe_close(&mut self, s: &StripeRef, _now: Instant, conf: f64) {
        if s.borrow().closed {
            return;
        }
        s.borrow_mut().closed = true;
        self.stripes_closed += 1;
        let n = s.borrow().members.len() as u64;
        self.stripe_packets += n;
        if let Some(o) = &self.open {
            if Rc::ptr_eq(o, s) {
                self.open = None;
            }
        }
        if conf > 0.0 {
            self.stripe_ahead(s, conf);
        }
        self.touch(s);
    }

    fn stripe_ahead(&mut self, s: &StripeRef, conf: f64) {
        let (done, got, k) = {
            let sb = s.borrow();
            (sb.done, sb.got, sb.k)
        };
        if !self.cfg.tail_repair || done || got == k {
            return;
        }
        self.stripe_aim(s, conf, true);
    }

    fn stripe_aim(&mut self, s: &StripeRef, conf: f64, ahead: bool) {
        if !self.cfg.fec {
            return;
        }
        {
            let mut sb = s.borrow_mut();
            if conf > sb.aim {
                sb.aim = conf;
                sb.ahead = sb.ahead || ahead;
            } else if !ahead || sb.ahead {
                return;
            } else {
                sb.ahead = true;
            }
        }
        self.stripe_queue(s);
    }

    fn stripe_queue(&mut self, s: &StripeRef) {
        {
            let mut sb = s.borrow_mut();
            if sb.queued || sb.done {
                return;
            }
            sb.queued = true;
        }
        let first = s.borrow().first;
        let i = self.supply.partition_point(|x| x.borrow().first <= first);
        self.supply.insert(i, s.clone());
    }

    fn stripe_wants(&mut self, s: &StripeRef) -> bool {
        if s.borrow().done {
            return false;
        }
        if s.borrow().poke > 0 {
            return true;
        }
        let (aim, rep_fly, k, ahead, fly, tail, size) = {
            let sb = s.borrow();
            (
                sb.aim,
                sb.rep_fly,
                sb.members.len() as i64,
                sb.ahead,
                sb.fly,
                sb.tail,
                sb.size,
            )
        };
        if aim > 0.0 && rep_fly < 4 * k + 8 {
            let srcs = if ahead { fly } else { 0 };
            let mut p = self.sizing().sized(tail || size <= SMALL);
            if aim < SURE && self.cc.fate_runs > 0 {
                p = p.min(self.cc.loss_down);
            }
            let need = {
                let sb = s.borrow();
                sb.need()
            };
            if covered(p, need, srcs, rep_fly) < aim {
                return true;
            }
        }
        let mut sb = s.borrow_mut();
        sb.aim = 0.0;
        sb.ahead = false;
        false
    }

    fn touch(&mut self, s: &StripeRef) {
        let push = {
            let mut sb = s.borrow_mut();
            if !sb.touched && !sb.done {
                sb.touched = true;
                true
            } else {
                false
            }
        };
        if push {
            self.touched.push(s.clone());
        }
    }

    fn stripes_review(&mut self, now: Instant) {
        let mut i = 0;
        while i < self.touched.len() {
            // a review may touch others
            let s = self.touched[i].clone();
            self.touched[i].borrow_mut().touched = false;
            i += 1;
            self.stripe_review(&s, now);
        }
        self.touched.clear();
    }

    fn stripe_review(&mut self, s: &StripeRef, now: Instant) {
        if s.borrow().done {
            return;
        }
        if {
            let sb = s.borrow();
            sb.settled()
        } {
            self.stripe_done(s);
            if self.live == 0 && self.peer_mark <= self.last_member {
                self.mark_due = Some(ia(now, MARK_DELAY));
            }
            return;
        }
        let (must, missing) = {
            let sb = s.borrow();
            (sb.must, sb.missing())
        };
        if must == 0 || missing == 0 {
            return; // nothing that has to arrive is known missing
        }
        if !s.borrow().closed {
            // it needs repairs: they are made of a stripe that is closed
            self.stripe_close(s, now, 0.0);
        }
        let need = {
            let sb = s.borrow();
            sb.need()
        };
        if need <= 0 {
            // The peer has acknowledged repairs enough to rebuild what is
            // missing, and has not said that it did. With nothing more on its
            // way to prompt it, one more repair does.
            let poke = {
                let mut sb = s.borrow_mut();
                if sb.rep_fly == 0 && sb.fly == 0 && sb.aim == 0.0 && sb.poke == 0 {
                    sb.poke = 1;
                    true
                } else {
                    false
                }
            };
            if poke {
                self.stripe_queue(s);
            }
            return;
        }
        let conf = {
            let sb = s.borrow();
            sb.sure()
        };
        let p = self.sizing().sized(false);
        let (aim, rep_fly) = {
            let sb = s.borrow();
            (sb.aim, sb.rep_fly)
        };
        if aim < conf && covered(p, need, 0, rep_fly) < 1.0 - conf {
            self.stripe_aim(s, conf, false);
        }
    }

    fn stripe_done(&mut self, s: &StripeRef) {
        {
            let mut sb = s.borrow_mut();
            sb.done = true;
            sb.aim = 0.0;
            sb.poke = 0;
            let members = sb.members.clone();
            for m in &members {
                m.borrow_mut().b = None;
            }
            sb.members = Vec::new();
            sb.reps = Vec::new();
            sb.block = None;
        }
        self.live -= 1;
    }

    fn stripe_owing(&mut self) -> Option<StripeRef> {
        loop {
            let s = match self.supply.first().cloned() {
                Some(s) => s,
                None => return None,
            };
            if self.stripe_wants(&s) {
                return Some(s);
            }
            s.borrow_mut().queued = false;
            self.supply.remove(0);
            self.touch(&s); // supplied: it may have nothing more to wait for
        }
    }

    fn stripe_probe(&mut self, now: Instant) -> Option<StripeRef> {
        let stripes = self.stripes.clone();
        for s in &stripes {
            let (done, must, got, k) = {
                let sb = s.borrow();
                (sb.done, sb.must, sb.got, sb.k)
            };
            if done || must == 0 || got == k {
                continue;
            }
            if !s.borrow().closed {
                self.stripe_close(s, now, 0.0);
            }
            {
                let mut sb = s.borrow_mut();
                if sb.poke == 0 {
                    sb.poke = 4;
                    let p = self.sizing().sized(true);
                    while sb.poke < 16 && covered(p, 2, 0, sb.poke) < sb.sure() {
                        sb.poke += 1;
                    }
                }
            }
            self.stripe_queue(s);
            return Some(s.clone());
        }
        None
    }

    fn stripe_repair(&mut self, s: &StripeRef) -> (u32, Vec<u8>) {
        let mut built = false;
        {
            let mut sb = s.borrow_mut();
            if sb.block.is_none() {
                let mut src: Vec<Vec<u8>> = Vec::with_capacity(2 * sb.members.len());
                for m in &sb.members {
                    let b = m.borrow().b.clone().unwrap_or_default();
                    let h = (b.len() + 1) / 2;
                    src.push(b[..h].to_vec());
                    src.push(b[h..].to_vec());
                }
                sb.block = Some(Block::new(&src));
                for m in &sb.members {
                    m.borrow_mut().b = None; // the block holds them now
                }
                built = true;
            }
        }
        if built {
            self.repaired += 1;
        }
        let mut sb = s.borrow_mut();
        let block = sb.block.as_ref().expect("block built");
        let (seed, coded) = block.repair(sb.next_r);
        sb.next_r += 1;
        (seed, coded)
    }

    fn quiet(&mut self, now: Instant, held: bool) {
        if self.quiet_done || self.stripes.is_empty() {
            return;
        }
        if self.quiet_due.is_none() {
            self.quiet_due = Some(ia(now, STRIPE_QUIET));
            self.quiet_held = held;
        } else if !held {
            self.quiet_held = false;
        }
    }

    fn quiet_timer(&mut self, now: Instant) {
        match self.quiet_due {
            Some(d) if now >= d => {}
            _ => return,
        }
        self.quiet_due = None;
        self.quiet_done = true;
        let open = self.open.clone();
        if let Some(o) = &open {
            self.stripe_close(o, now, 0.0);
        }
        if self.quiet_held {
            if let Some(o) = &open {
                let conf = self.ahead_conf();
                self.stripe_ahead(o, conf);
                o.borrow_mut().tail = true;
            }
            return;
        }
        let stripes = self.stripes.clone();
        for s in &stripes {
            let (done, closed) = {
                let sb = s.borrow();
                (sb.done, sb.closed)
            };
            if !done && closed {
                let sure = s.borrow().sure();
                self.stripe_ahead(s, sure);
                s.borrow_mut().tail = true;
                self.touch(s);
            }
        }
    }

    // ---- the receiver's store (stripe.go) ----

    fn recv_advance(&mut self, w: u64) {
        if w <= self.store.base {
            return;
        }
        self.store.advance(w);
        let mut i = 0;
        while i < self.sets.len() && self.sets[i].first < w {
            i += 1;
        }
        if i > 0 {
            self.sets.drain(..i);
        }
    }

    fn sets_below(&mut self, next: u64) {
        while self.sets.len() > 1 && self.sets[1].first <= next {
            self.sets.remove(0);
        }
    }

    fn set_fits(&self, first: u64) -> bool {
        if self.find_set(first).1 {
            return true;
        }
        self.sets.len() < MAX_RECV_SETS
    }

    fn set_of(&mut self, first: u64) -> usize {
        let (i, ok) = self.find_set(first);
        if ok {
            return i;
        }
        self.sets.insert(i, RecvSet {
            first,
            ..Default::default()
        });
        i
    }

    fn recv_cap(&self) -> i64 {
        (2 * self.cfg.conn_window) as i64 + (4i64 << 20)
    }

    fn find_set(&self, first: u64) -> (usize, bool) {
        let i = self.sets.partition_point(|s| s.first < first);
        (i, i < self.sets.len() && self.sets[i].first == first)
    }

    fn on_repair(&mut self, f: &Frame, now: Instant) {
        let first = f.off;
        let span = f.max;
        let k = f.id as usize;
        self.repairs_in += 1;
        if first != 0 && first < self.store.base {
            self.repairs_late += 1; // below the watermark: its stripe was whole long since
        }
        if k < 1
            || k > super::STRIPE_MAX as usize
            || span >= MAX_STRIPE_SPAN
            || k as u64 > span + 1
            || f.data.is_empty()
            || first < self.store.base
            || first == 0
        {
            return;
        }
        // A stripe begun below next was heard of when its first packet came:
        // if nothing is known of it now, it was whole and forgotten.
        let (i, ok) = self.find_set(first);
        let late = if !ok {
            first < self.recv_next()
        } else {
            self.sets[i].whole
        };
        if late {
            self.repairs_late += 1;
            self.report_whole(first); // the sender does not know: tell it again
            return;
        }
        let idx = {
            let idx = self.set_of(first);
            let st = &mut self.sets[idx];
            if st.k == 0 {
                st.span = span;
                st.k = k;
                st.e = f.data.len();
            }
            if st.span != span || st.k != k || f.data.len() != st.e || st.repairs.len() >= 2 * k + 8
            {
                return;
            }
            st.repairs.push(RecvRepair {
                seed: f.seed,
                coded: f.data.clone(),
            });
            idx
        };
        self.set_try(idx, now);
    }

    fn sets_on_data(&mut self, first: u64, now: Instant) {
        if let (i, true) = self.find_set(first) {
            self.set_try(i, now);
        }
    }

    fn set_try(&mut self, idx: usize, now: Instant) {
        let (first, span, k, e, whole) = {
            let st = &self.sets[idx];
            (st.first, st.span, st.k, st.e, st.whole)
        };
        if k == 0 || whole {
            return; // no repair of it has come, or none is needed
        }
        // gather: the packets of the set that are here, by index
        let mut have: Vec<Option<Vec<u8>>> = vec![None; k];
        let mut missing = k as i64;
        let mut pn = first;
        let mut bad = false;
        while pn <= first.saturating_add(span) {
            if let Some(sl) = self.store.slot(pn) {
                if sl.got && sl.first == first && sl.index < k && have[sl.index].is_none() {
                    match &sl.b {
                        None => {
                            bad = true; // here, and not kept: nothing can be rebuilt with it
                            break;
                        }
                        Some(b) => {
                            have[sl.index] = Some(b.clone());
                            missing -= 1;
                        }
                    }
                }
            }
            pn += 1;
        }
        if bad {
            return;
        }
        let repairs = self.sets[idx].repairs.clone();
        if missing == 0 {
            self.repairs_over += repairs.len() as u64;
            self.set_whole(idx);
            return;
        }
        if repairs.len() < 2 * missing as usize {
            return; // wait for more
        }
        let mut halves: Vec<Option<Vec<u8>>> = vec![None; 2 * k];
        for (i, b) in have.iter().enumerate() {
            if let Some(b) = b {
                let h = (b.len() + 1) / 2;
                halves[2 * i] = Some(b[..h].to_vec());
                halves[2 * i + 1] = Some(b[h..].to_vec());
            }
        }
        let reps: Vec<FecRepair> = repairs
            .iter()
            .map(|r| FecRepair {
                seed: r.seed,
                coded: r.coded.clone(),
            })
            .collect();
        let got = match fec_rebuild(&halves, &reps, e) {
            Some(g) => g,
            None => return, // the repairs so far were not all independent
        };
        let mut rebuilt: Vec<Vec<u8>> = Vec::new();
        for (i, b) in have.iter().enumerate() {
            if b.is_none() {
                let mut v = got[2 * i].clone().unwrap_or_default();
                v.extend_from_slice(&got[2 * i + 1].clone().unwrap_or_default());
                rebuilt.push(v);
            }
        }
        self.repairs_over += (repairs.len() - 2 * missing as usize) as u64;
        self.set_whole(idx);
        for b in rebuilt {
            self.on_rebuilt(&b, now);
        }
    }

    fn set_whole(&mut self, idx: usize) {
        let (first, span) = {
            let st = &self.sets[idx];
            (st.first, st.span)
        };
        let mut pn = first;
        while pn <= first.saturating_add(span) {
            if pn >= self.store.base && pn - self.store.base < self.store.slots.len() as u64 {
                let sl = &mut self.store.slots[(pn - self.store.base) as usize];
                if sl.first == first {
                    let n = sl.b.as_ref().map_or(0, |b| b.len());
                    sl.b = None;
                    self.store.held -= n as i64;
                }
            }
            pn += 1;
        }
        self.sets[idx].whole = true;
        self.sets[idx].repairs.clear();
        self.report_whole(first);
    }

    fn report_whole(&mut self, _first: u64) {
        self.tell_whole = REPORT_REPEAT;
        self.ack_now = true;
    }

    fn reports_sent(&mut self, now: Instant) {
        if self.tell_whole == 0 {
            return;
        }
        self.tell_whole -= 1;
        if self.tell_whole > 0 && self.ack_due.is_none() {
            let gap = self.report_gap();
            self.ack_due = Some(ia(now, gap));
        }
    }

    fn report_gap(&self) -> Duration {
        let srtt = if self.srtt.is_zero() {
            self.cfg.initial_rtt
        } else {
            self.srtt
        };
        let g = dur_nanos(srtt.as_nanos() / 16);
        std::cmp::min(
            std::cmp::max(g, Duration::from_millis(2)),
            Duration::from_millis(20),
        )
    }

    fn datagram_head(&self) -> usize {
        // dgOut is always empty: datagram sending is omitted from this port
        0
    }

    // ---- the account of what has arrived (tally.go, Conn side) ----

    /// recvNext is the lowest number, from the watermark up, that is not here.
    fn recv_next(&mut self) -> u64 {
        if self.arr.next < self.store.base {
            self.arr.next = self.store.base;
        }
        if self.arr.next == 0 {
            self.arr.next = 1;
        }
        while self.arr.next <= self.arr.top && self.store.got(self.arr.next) {
            self.arr.next += 1;
        }
        self.arr.next
    }

    /// appendReport writes the report as it stands at now.
    fn append_report(&mut self, mut b: Vec<u8>, now: Instant) -> Vec<u8> {
        self.arr.settle(now);
        // The watermark may be ahead of all that has arrived: a packet that
        // brought it and could not be kept. The report says no more than
        // next's place among what did arrive.
        let next = self.recv_next();
        let top_at = self.arr.top_at.unwrap_or(now);
        let mut t = Tally {
            largest: self.arr.top,
            delay: now.saturating_duration_since(top_at).as_micros() as u64,
            settled: self.arr.settled,
            next: std::cmp::min(next, self.arr.top + 1),
            missing: self.arr.missing,
            bytes: self.arr.bytes,
            ahead: self.arr.ahead,
            ..Default::default()
        };
        self.sets_below(next);
        let n = std::cmp::min(self.sets.len(), MAX_STRIPES_NAMED);
        t.more = n < self.sets.len();
        for i in 0..n {
            let st = &self.sets[i];
            t.stripes.push(HeldStripe {
                first: st.first,
                whole: st.whole,
                packets: st.got as i64,
                repairs: st.repairs.len() as i64,
            });
        }
        append_tally(&mut b, &t);
        b
    }

    /// sent is the packet numbered pn, if the far end's settled mark has not
    /// passed it.
    fn sent(&self, pn: u64) -> Option<Rc<RefCell<SentPacket>>> {
        let first = self.unacked.first()?.borrow().pn;
        if pn < first || pn - first >= self.unacked.len() as u64 {
            return None;
        }
        Some(self.unacked[(pn - first) as usize].clone())
    }

    /// onTally takes a report: everything the sender knows of what became of
    /// its packets.
    fn on_tally(&mut self, t: &Tally, now: Instant) {
        if t.largest > self.pn {
            self.gone();
            return;
        }
        // Version 310 TALLY no longer carries bytes/delay/missing; the path
        // account lives in the tunnel's report. Reconstruct enough of the old
        // shape from what this end sent, so the in-process rate control keeps
        // RTT and delivered samples without stalling.
        let t = if t.bytes == 0 && t.ahead == 0 && t.missing == 0 && t.delay == 0 {
            let mut ahead = 0u64;
            let mut upto = 0u64;
            for p in &self.unacked {
                let pb = p.borrow();
                if pb.pn <= t.largest {
                    upto += pb.size as u64;
                    if pb.pn >= t.settled {
                        ahead += pb.size as u64;
                    }
                }
            }
            Tally {
                bytes: self.settled.saturating_add(upto),
                ahead,
                missing: 0,
                delay: 0,
                ..t.clone()
            }
        } else {
            t.clone()
        };
        let t = &t;
        let was = self.far;
        if t.bytes < was.bytes
            || t.settled < was.settled
            || t.next < was.next
            || t.largest < was.largest
        {
            return; // older than one heard already
        }
        self.far = FarState {
            largest: t.largest,
            settled: t.settled,
            next: t.next,
            bytes: t.bytes,
            ahead: t.ahead,
            missing: t.missing,
        };
        // What has arrived, by the far end's count of bytes.
        if t.bytes > was.bytes {
            self.delivered = t.bytes;
            self.delivered_at = Some(now);
            self.pto_count = 0;
        }
        // The round trip and the rate, by the packet that is now the largest
        // to have arrived: when it went, and how much had arrived by then.
        let mut rs = RateSample::default();
        if t.largest > was.largest {
            if let Some(p) = self.sent(t.largest) {
                let mark = p.borrow().mark;
                self.mark_heard(mark);
                let at = p.borrow().at;
                let mut sample = now.saturating_duration_since(at);
                if sample.is_zero() {
                    // Shorter than the clock can tell: a round trip all the same.
                    sample = Duration::from_micros(1);
                }
                self.update_rtt(sample, Duration::from_micros(t.delay), now);
                self.cr_rtt(sample);
                rs.rtt = self.latest_rtt;
                let (p_delivered, p_app_limited, p_first_sent, p_delivered_at) = {
                    let pb = p.borrow();
                    (
                        pb.delivered,
                        pb.app_limited,
                        pb.first_sent_at,
                        pb.delivered_at,
                    )
                };
                self.first_sent_at = Some(at);
                let mut interval = at.saturating_duration_since(p_first_sent.unwrap_or(at));
                if let Some(da) = p_delivered_at {
                    let ack = now.saturating_duration_since(da);
                    if ack > interval {
                        interval = ack;
                    }
                }
                let floor = if self.min_rtt.is_zero() {
                    Duration::from_millis(1)
                } else {
                    self.min_rtt
                };
                let half_floor = dur_nanos(floor.as_nanos() / 2);
                if interval >= half_floor && !interval.is_zero() && self.delivered > p_delivered {
                    rs.rate = (self.delivered - p_delivered) as f64 / interval.as_secs_f64();
                }
                rs.prior_delivered = p_delivered;
                rs.app_limited = p_app_limited;
            }
        }
        if self.app_limited_until > 0 && self.delivered > self.app_limited_until {
            self.app_limited_until = 0;
        }
        self.settle(t, &was);
        self.inflight = std::cmp::max(self.listed - t.ahead as i64, 0);
        self.stripes_held(t, now);
        if t.bytes > was.bytes || t.settled > was.settled {
            self.cc.on_ack(now, self.delivered, rs, self.inflight);
        }
    }

    /// settle takes out of the account of what is on its way the packets the
    /// far end waits for no longer: each has arrived or is lost. Which, the
    /// report does not say: it says how many numbers are missing below the
    /// mark and how many bytes arrived there. Every packet settled together
    /// takes the same share of each.
    fn settle(&mut self, t: &Tally, was: &FarState) {
        let mut n = 0usize;
        let mut sent = 0usize;
        while n < self.unacked.len() && self.unacked[n].borrow().pn < t.settled {
            sent += self.unacked[n].borrow().size;
            n += 1;
        }
        let mut missing = t.missing as i64 - was.missing as i64;
        if missing < 0 {
            self.spurious += (-missing) as u64; // counted missing, and they came after all
            missing = 0;
        }
        self.lost_count = t.missing;
        if n == 0 {
            return;
        }
        let arrived = (t.bytes.saturating_sub(t.ahead)) as f64
            - (was.bytes.saturating_sub(was.ahead)) as f64;
        let share = (arrived / sent as f64).clamp(0.0, 1.0);
        let pkts: Vec<Rc<RefCell<SentPacket>>> = self.unacked[..n].to_vec();
        for p in &pkts {
            let (size, phase, cycle) = {
                let pb = p.borrow();
                (pb.size, pb.phase, pb.cycle)
            };
            let got = size as f64 * share;
            self.cc.fate_of(phase, got, size as f64 - got);
            self.cc.cycle_fate_of(cycle, phase, got, size as f64 - got);
            self.cr_fate(p, got, size as f64 - got);
        }
        let lost = std::cmp::min(missing.max(0) as usize, n);
        self.loss.fates(n, lost);
        self.unacked.drain(..n);
        self.listed -= sent as i64;
        self.settled += sent as u64;
        let arrived_bytes = t.bytes.saturating_sub(t.ahead);
        self.lost_bytes = self
            .settled
            .saturating_sub(std::cmp::min(self.settled, arrived_bytes));
        self.compact();
    }

    /// stripesHeld takes from a report what the far end holds of each stripe.
    fn stripes_held(&mut self, t: &Tally, now: Instant) {
        let mut ni = 0usize; // index into t.stripes, advanced as stripes are passed
        let last = t.stripes.last().map_or(0, |s| s.first);
        let stripes = self.stripes.clone();
        for s in &stripes {
            let (s_first, s_done) = {
                let sb = s.borrow();
                (sb.first, sb.done)
            };
            if s_first >= std::cmp::max(t.settled, t.next) && s_first > last {
                break;
            }
            if s_done {
                continue;
            }
            while ni < t.stripes.len() && t.stripes[ni].first < s_first {
                ni += 1;
            }
            // What its packets below next carried has arrived.
            loop {
                let next_pn = {
                    let sb = s.borrow();
                    if sb.heard < sb.members.len() {
                        sb.members[sb.heard].borrow().pn
                    } else {
                        u64::MAX
                    }
                };
                if next_pn < t.next {
                    let m = {
                        let sb = s.borrow();
                        sb.members[sb.heard].clone()
                    };
                    self.member_in(&m);
                    s.borrow_mut().heard += 1;
                } else {
                    break;
                }
            }
            let (closed, first, span) = {
                let sb = s.borrow();
                (sb.closed, sb.first, sb.span)
            };
            if closed && first.saturating_add(span) < t.next {
                self.stripe_whole(s);
            } else if ni < t.stripes.len() && t.stripes[ni].first == first {
                if t.stripes[ni].whole {
                    if closed {
                        self.stripe_whole(s);
                    }
                } else {
                    self.stripe_count(
                        s,
                        t.stripes[ni].packets as usize,
                        t.stripes[ni].repairs as usize,
                        t.settled,
                    );
                }
            } else if first < t.settled && (!t.more || first < last) {
                let below = {
                    let sb = s.borrow();
                    search_first(&sb.members, |m| m.borrow().pn >= t.next)
                };
                self.stripe_count(s, below, 0, t.settled);
            }
        }
        // A report cut short that speaks of stripes this end is done with was
        // made by a far end that has not heard how far the watermark has come.
        if t.more && !t.stripes.is_empty() {
            self.stripes_review(now);
            if t.stripes[0].first < self.watermark(self.pn + 1) {
                self.ping_due = true;
            }
        }
    }

    fn stripe_count(&mut self, s: &StripeRef, packets: usize, repairs: usize, settled: u64) {
        let whole = {
            let mut sb = s.borrow_mut();
            sb.got = std::cmp::min(packets as i64, sb.k);
            sb.rep_got = repairs as i64;
            // Go: sort.Search for the first member/repair at or above `settled`.
            // (partition_point with a >= predicate is miscompiled by this
            // toolchain, so the search is spelled out; see search_first.)
            sb.fly = sb.members.len() as i64
                - search_first(&sb.members, |m| m.borrow().pn >= settled) as i64;
            sb.rep_fly = sb.reps.len() as i64
                - search_first(&sb.reps, |m| m.borrow().pn >= settled) as i64;
            sb.got == sb.k
        };
        if whole {
            // 300.07: a count that is the stripe's whole acknowledges what its
            // packets carried, even when the report does not call it whole
            // (the far end has not heard how many packets it has). Without
            // this a stream closed behind a lost packet was kept for the
            // connection's whole life.
            let members = s.borrow().members.clone();
            for m in &members {
                self.member_in(m);
            }
        }
        self.touch(s);
    }

    /// stripeWhole takes a stripe to be whole at the far end: every packet of
    /// it arrived or was rebuilt.
    fn stripe_whole(&mut self, s: &StripeRef) {
        let members = {
            let sb = s.borrow();
            sb.members.clone()
        };
        for m in &members {
            self.member_in(m);
        }
        {
            let mut sb = s.borrow_mut();
            sb.got = sb.k;
            sb.fly = 0;
        }
        self.touch(s);
    }

    /// memberIn notes that a packet is at the far end, and with it what it
    /// carried: this is all that says so of a stream's bytes.
    fn member_in(&mut self, p: &Rc<RefCell<SentPacket>>) {
        let (already, frames) = {
            let pb = p.borrow();
            (pb.r#in, pb.frames.clone())
        };
        if already {
            return;
        }
        p.borrow_mut().r#in = true;
        self.on_frames_acked(&frames);
    }

    // ---- careful resume (resume.go, Conn side) ----

    fn cr_start(&mut self, r: Option<&Resume>) {
        if let Some(r) = r {
            if r.bandwidth > 0.0 && r.min_rtt > Duration::ZERO {
                self.cr.state = CrState::Recon;
                self.cr.hint = *r;
                self.cr.outcome = "waiting";
                let m = r.seen.max(r.loss);
                self.loss.remember(m);
            }
        }
    }

    fn cr_check(&mut self, now: Instant) {
        match self.cr.state {
            CrState::Recon => {
                if self.min_rtt.is_zero() || self.backlog <= self.cc.init_cwnd as u64 {
                    return; // no round trip yet, or no more to send than the start allows anyway
                }
                let lo = Duration::from_secs_f64(self.cr.hint.min_rtt.as_secs_f64() * CR_RTT_LOW);
                let hi =
                    Duration::from_secs_f64(self.cr.hint.min_rtt.as_secs_f64() * CR_RTT_HIGH);
                if self.min_rtt < lo || self.min_rtt > hi {
                    self.cr.state = CrState::Done;
                    self.cr.outcome = "not used: the round trip differs";
                    return;
                }
                let rtt = self.min_rtt;
                self.cc.jump(&self.cr.hint, rtt);
                self.cr.state = CrState::Unvalidated;
                self.cr.until = Some(ia(now, rtt));
                self.cr.jumped_at = Some(now);
                self.cr.outcome = "jumped";
            }
            CrState::Unvalidated => {
                if let Some(until) = self.cr.until {
                    if now >= until {
                        self.cr.state = CrState::Validating;
                        self.cr.last_pn = self.pn;
                    }
                }
            }
            _ => {}
        }
    }

    fn cr_phase_now(&mut self, limited: bool) -> u8 {
        if self.cr.state == CrState::Unvalidated {
            return CR_PHASE;
        }
        self.cc.phase(limited)
    }

    fn cr_fate(&mut self, p: &Rc<RefCell<SentPacket>>, delivered: f64, lost: f64) {
        if p.borrow().phase != CR_PHASE {
            return;
        }
        self.cr.fate.lost += lost;
        self.cr.fate.delivered += delivered;
        self.cr_judge();
    }

    fn cr_judge(&mut self) {
        let (state, sent, fate, max_rtt, hint, until, jumped_at) = {
            let cr = &self.cr;
            (
                cr.state,
                cr.sent,
                cr.fate,
                cr.max_rtt,
                cr.hint,
                cr.until,
                cr.jumped_at,
            )
        };
        if state != CrState::Validating {
            return;
        }
        let tot = fate.lost + fate.delivered;
        if tot < sent - 0.5 || tot == 0.0 {
            return;
        }
        let loss = fate.lost / tot;
        let queue = self.min_rtt > Duration::ZERO
            && max_rtt
                > Duration::from_secs_f64(self.min_rtt.as_secs_f64() * CR_QUEUE_RTT)
                + Duration::from_millis(10);
        let usual = hint.loss.max(hint.seen);
        let span = match (until, jumped_at) {
            (Some(u), Some(j)) => u.saturating_duration_since(j),
            _ => Duration::ZERO,
        };
        let span = span.max(self.min_rtt);
        let retreat_rate = CR_RETREAT_SHARE * fate.delivered / span.as_secs_f64().max(1e-9);
        if loss > usual + CR_EXCESS_LOSS.max(usual / 2.0) || queue {
            self.cc.retreat(retreat_rate);
            self.cr.outcome = "retreated";
        } else {
            self.cc.resume_startup(hint.bandwidth);
            self.cr.outcome = "validated";
        }
        self.cr.state = CrState::Done;
    }

    fn cr_rtt(&mut self, rtt: Duration) {
        if self.cr.state == CrState::Unvalidated || self.cr.state == CrState::Validating {
            self.cr.max_rtt = std::cmp::max(self.cr.max_rtt, rtt);
        }
    }
}

fn member_of(pn: u64, frames: &[Frame]) -> (u64, usize) {
    for f in frames {
        if f.typ == F_MEMBER && f.off < pn && f.id < super::STRIPE_MAX {
            return (pn - f.off, f.id as usize);
        }
    }
    (0, 0)
}

/// Go's `sort.Search`: the smallest `i` in `[0, v.len()]` for which
/// `pred(&v[i])` is true, or `v.len()` if none is. `pred` must be false for a
/// prefix and true for a suffix. Spelled out because `slice::partition_point`
/// with a `>=` predicate is miscompiled by rustc 1.100.1 (it returns the wrong
/// boundary); the `<`/`<=` direction is fine, so those call sites keep it.
fn search_first<T, F>(v: &[T], mut pred: F) -> usize
where
    F: FnMut(&T) -> bool,
{
    let (mut i, mut n) = (0usize, v.len());
    while i < n {
        let m = i + (n - i) / 2;
        if pred(&v[m]) {
            n = m;
        } else {
            i = m + 1;
        }
    }
    i
}

fn ack_every_for(cwnd: i64, max_packet: i64) -> i64 {
    std::cmp::min(
        std::cmp::max(cwnd / (4 * max_packet), 1),
        ACK_EVERY as i64,
    )
}

// ---- tests ----

#[cfg(test)]
mod tests {
    use super::*;

    struct Sim {
        now: Instant,
        counter: u64,
        drop_mod: u64,
    }

    impl Sim {
        fn new(drop_mod: u64) -> Sim {
            Sim {
                now: Instant::now(),
                counter: 0,
                drop_mod,
            }
        }

        /// One turn of the loop, in both directions: timers, send, deliver
        /// (dropping every drop_mod-th packet), advance the clock 1 ms.
        fn turn(&mut self, cl: &mut Conn, sv: &mut Conn) {
            cl.on_timers(self.now);
            sv.on_timers(self.now);
            cl.send_all(self.now);
            sv.send_all(self.now);
            let cp = cl.take_out();
            let sp = sv.take_out();
            for p in cp {
                self.counter += 1;
                if self.drop_mod > 1 && self.counter % self.drop_mod == 0 {
                    continue;
                }
                sv.receive(&p, self.now);
            }
            for p in sp {
                self.counter += 1;
                if self.drop_mod > 1 && self.counter % self.drop_mod == 0 {
                    continue;
                }
                cl.receive(&p, self.now);
            }
            self.now = ia(self.now, Duration::from_millis(1));
        }
    }

    fn payload(n: usize) -> Vec<u8> {
        (0..n as u32).map(|i| (i % 251) as u8).collect()
    }

    fn transfer(sim: &mut Sim, cl: &mut Conn, sv: &mut Conn, data: &[u8]) -> Vec<u8> {
        let id = cl.open("example.com:80");
        assert_ne!(id, 0);
        let mut accepted: Vec<u64> = Vec::new();
        let mut written = false;
        let mut got = Vec::new();
        for _ in 0..200_000 {
            sim.turn(cl, sv);
            accepted.extend(sv.accept());
            if !accepted.is_empty() && !written {
                let n = sv.write(accepted[0], data, true);
                assert_eq!(n, data.len());
                written = true;
            }
            while let Some(b) = cl.read(id) {
                got.extend_from_slice(&b);
            }
            if got.len() >= data.len() {
                // Let the last reports and acks reach the far end so its
                // account of what arrived catches up before the test reads it.
                for _ in 0..50 {
                    sim.turn(cl, sv);
                }
                break;
            }
        }
        got
    }

    /// Two connections in memory: the client opens a stream, the server
    /// writes 100 KB, the client reads all of it. This exercises flow
    /// control, acks, tallies, stripes/BBR and pacing.
    #[test]
    fn loopback_hundred_kb() {
        let mut sim = Sim::new(0);
        let mut client = Conn::new(Config {
            client: true,
            tail_repair: true,
            ..Config::default()
        });
        let mut server = Conn::new(Config {
            client: false,
            tail_repair: true,
            ..Config::default()
        });
        let data = payload(100_000);
        let got = transfer(&mut sim, &mut client, &mut server, &data);
        assert_eq!(got.len(), data.len(), "only {} of {} bytes arrived", got.len(), data.len());
        assert_eq!(got, data);
        // The server is the data sender: its delivered account is fed by the
        // client's reports, so it must reach the whole payload.
        let ss = server.stats();
        assert!(
            ss.delivered_bytes >= 100_000,
            "the server's delivered account only reached {}",
            ss.delivered_bytes
        );
        assert!(ss.sent_packets > 0);
        let cs = client.stats();
        assert!(cs.sent_packets > 0, "the client sent no acks");
    }

    /// The same, with every fourth packet dropped in both directions: the
    /// data must still all arrive, by FEC repair and tally settling.
    #[test]
    fn loopback_under_loss() {
        let mut sim = Sim::new(4);
        let mut client = Conn::new(Config {
            client: true,
            tail_repair: true,
            ..Config::default()
        });
        let mut server = Conn::new(Config {
            client: false,
            tail_repair: true,
            ..Config::default()
        });
        let data = payload(100_000);
        let got = transfer(&mut sim, &mut client, &mut server, &data);
        assert_eq!(got.len(), data.len(), "only {} of {} bytes arrived", got.len(), data.len());
        assert_eq!(got, data);
        let cs = client.stats();
        let ss = server.stats();
        assert!(
            cs.repairs + ss.repairs > 0,
            "no repair packets were sent under 25% loss"
        );
        assert!(
            cs.rebuilt + ss.rebuilt > 0,
            "no packet was rebuilt from repairs under 25% loss"
        );
    }

    /// 300.07: a report that says the far end holds a stripe's every packet
    /// (by count, not as whole — it has not heard how many the stripe has)
    /// acknowledges what those packets carried. Before the fix a stream closed
    /// behind a lost packet kept its bytes and end unacknowledged, and was
    /// kept for as long as the connection lived.
    #[test]
    fn stripe_held_by_count_acknowledges_what_it_carried() {
        let now = Instant::now();
        let mut c = Conn::new(Config {
            client: true,
            ..Config::default()
        });
        let id = c.open("x:1");
        assert_ne!(id, 0);
        let strand = c.streams.get(&id).unwrap().clone();
        {
            let mut sb = strand.borrow_mut();
            sb.unacked = 2400;
            sb.write_closed = true;
            sb.fin_sent = true;
            sb.fin_recv = true;
            sb.recv_fin_off = 0;
        }
        let p = Rc::new(RefCell::new(SentPacket {
            pn: 7,
            at: now,
            size: 2420,
            frames: vec![SentFrame {
                typ: F_STREAM,
                id,
                off: 0,
                len: 2400,
                fin: true,
                ..Default::default()
            }],
            delivered: 0,
            delivered_at: None,
            first_sent_at: None,
            app_limited: false,
            phase: 0,
            cycle: 0,
            mark: 7,
            st: None,
            repair: false,
            b: None,
            must: true,
            r#in: false,
        }));
        let st: StripeRef = Rc::new(RefCell::new(Stripe {
            first: 7,
            span: 0,
            k: 1,
            members: vec![p.clone()],
            closed: true,
            ..Default::default()
        }));

        // A count short of the stripe's acknowledges nothing.
        c.stripe_count(&st, 0, 0, 0);
        assert!(!p.borrow().r#in);
        assert_eq!(strand.borrow().unacked, 2400);

        // The count is the stripe's whole: the STREAM frame's bytes and its
        // end are acknowledged, though the report did not call it whole.
        c.stripe_count(&st, 1, 0, 0);
        assert!(p.borrow().r#in, "the packet is at the far end");
        assert_eq!(strand.borrow().unacked, 0, "the bytes are acknowledged");
        assert!(strand.borrow().fin_acked, "the end is acknowledged");
        assert_eq!(st.borrow().got, 1);
        c.reap(now);
        assert!(
            c.streams.is_empty(),
            "the stream is let go once both ends close it"
        );
    }

    #[test]
    fn fec_off_clears_tail_repair() {
        let mut cfg = Config {
            client: true,
            tail_repair: true,
            fec: false,
            ..Config::default()
        };
        cfg.defaults();
        assert!(!cfg.tail_repair, "FEC off must also disable tail repair");
    }
    #[test]
    fn idle_lane_still_polls_expired_ack_and_control_timers() {
        let mut c = Conn::new(Config::default());
        let now = Instant::now();
        c.ack_due = Some(now);
        assert!(c.needs_poll(now));
        c.ack_due = None;
        c.quiet_due = Some(now);
        assert!(c.needs_poll(now));
        c.quiet_due = None;
        c.mark_due = Some(now);
        assert!(c.needs_poll(now));
    }

}

#[cfg(test)]
mod deadline_regression_tests {
    use super::*;
    #[test]
    fn queued_ping_does_not_wait_for_an_unrelated_timer() {
        let now = Instant::now();
        let mut c = Conn::new(Config { idle_timeout: None, keepalive: None, ..Config::default() });
        assert!(c.next_deadline(now).is_none());
        c.ping();
        assert_eq!(c.next_deadline(now), Some(now));
    }

    #[test]
    fn fec_ack_and_rtt_reset_share_the_deadline_queue() {
        let now = Instant::now();
        let mut c = Conn::new(Config { idle_timeout: None, keepalive: None, ..Config::default() });
        c.ack_due = Some(now + Duration::from_millis(2));
        c.quiet_due = Some(now + Duration::from_millis(5));
        c.rtt_reset_due = Some(now + Duration::from_secs(120));
        assert_eq!(c.next_deadline(now), c.ack_due);
        c.ack_due = None;
        assert_eq!(c.next_deadline(now), c.quiet_due);
        c.quiet_due = None;
        c.srtt = Duration::from_millis(40);
        assert_eq!(c.next_deadline(now), c.rtt_reset_due);
        c.on_timers(now + Duration::from_secs(120));
        assert_eq!(c.srtt, Duration::ZERO);
        assert!(c.rtt_reset_due.is_none());
        c.close();
        assert!(c.next_deadline(now).is_none());
    }
}
