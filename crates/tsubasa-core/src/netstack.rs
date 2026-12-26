//! Userspace TCP for the client's TUN: the app's TCP connections end here in
//! smoltcp and go out as tsubasa streams (`stream::Conn`), the exit opening
//! its own connection to the destination. Mirrors what yamabiko's Go client
//! does with its netstack engine (`streamRouter`).
//!
//! Everything that is not TCP (UDP, ICMP) stays with the caller, which
//! carries it in the tunnel as a plain packet. IPv6 TCP is carried too when
//! the stack was given an IPv6 address (route.ipv6 = tunnel, as yamabiko
//! 300.04); IPv6 without one is refused by the caller.

use std::collections::{HashMap, VecDeque};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant as StdInstant};

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp::{self, State as TcpState};
use smoltcp::time::Instant as SmolInstant;
use smoltcp::wire::{
    HardwareAddress, IpAddress, IpCidr, IpListenEndpoint, Ipv4Address, Ipv6Address,
};

use crate::direct::{self, Direct};
use crate::rules::{self, Action, RuleSet, Sniff};
use crate::stream::Conn;

const MTU: usize = 1500;
const SOCK_BUF: usize = 256 * 1024;
const MAX_FLOWS: usize = 64;
/// Byte budget per flow for `to_app` and `to_conn` together. A flow at the
/// budget stops reading from its path (stream backpressure) or from the app
/// (socket backpressure) until it drains. 256 KiB × 64 flows = 16 MiB worst
/// case; typical flows stay far below.
const MAX_FLOW_BUFFER: usize = 256 * 1024;

fn json_esc(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

struct TunDev {
    mtu: usize,
    rx: VecDeque<Vec<u8>>,
    tx: Vec<Vec<u8>>,
}

struct RxTok {
    buf: Vec<u8>,
}

impl RxToken for RxTok {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        f(&self.buf)
    }
}

struct TxTok<'a> {
    out: &'a mut Vec<Vec<u8>>,
}

impl<'a> TxToken for TxTok<'a> {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        let mut buf = vec![0u8; len];
        let r = f(&mut buf);
        self.out.push(buf);
        r
    }
}

impl Device for TunDev {
    type RxToken<'a> = RxTok;
    type TxToken<'a> = TxTok<'a>;

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = self.mtu;
        caps
    }

    fn receive(&mut self, _t: SmolInstant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        let pkt = self.rx.pop_front()?;
        Some((
            RxTok { buf: pkt },
            TxTok {
                out: &mut self.tx,
            },
        ))
    }

    fn transmit(&mut self, _t: SmolInstant) -> Option<Self::TxToken<'_>> {
        Some(TxTok {
            out: &mut self.tx,
        })
    }
}

/// How the stack routes TCP flows. 规则模式 = destinations in the registered
/// networks of the home country (`route.domestic`, e.g. "cn") leave by the
/// phone's own network (a direct socket from this process, which sits outside
/// the VPN), all others ride the tunnel's streams. 全局模式 = everything by
/// stream. IPv6 rides the tunnel only (what goes direct goes by IPv4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteCfg {
    pub rule_mode: bool,
    /// Lowercase two-letter country code, or None for no country.
    pub domestic: Option<[u8; 2]>,
}

impl Default for RouteCfg {
    fn default() -> Self {
        RouteCfg {
            rule_mode: false,
            domestic: None,
        }
    }
}

/// Session bytes for one destination. `tx/rx` are the totals; the `direct_*`
/// pair separates bytes that took the local direct socket, and `domestic`
/// records whether the destination was inside the home-country set. The
/// traffic page uses both to propose names that should have gone direct.
#[derive(Default, Clone, Copy)]
struct HostStat {
    tx: u64,
    rx: u64,
    direct_tx: u64,
    direct_rx: u64,
    domestic: bool,
}

/// A raw UDP flow (QUIC, DNS, ...) tracked only for the per-app ledger; it is
/// carried as a plain IP packet by the tunnel, not through smoltcp.
struct UdpFlow {
    tx: u64,
    rx: u64,
    app: Option<String>,
    owner_tried: bool,
    app_tx: u64,
    app_rx: u64,
    last: StdInstant,
}

struct Flow {
    handle: SocketHandle,
    /// Which lane's tunnel carries this flow (0 = the default lane).
    lane: u8,
    /// The tsubasa stream (0 until opened).
    stream: u64,
    /// Split route: dialled outside the tunnel when Some.
    direct: Option<Direct>,
    /// Whether the route decision has been made (after the name sniff).
    decided: bool,
    created: StdInstant,
    /// The host name the sniff found, for the logs/diagnostics.
    domain: Option<String>,
    /// Whether the destination address was inside the home-country set when
    /// this flow was created (the candidate heuristic is address-based).
    domestic: bool,
    /// This flow was routed through the local direct socket at least once; kept
    /// after `direct` is cleared on close so its last bytes are still booked as
    /// direct rather than tunnel.
    directed: bool,
    /// The direct socket has no more to read.
    rx_closed: bool,
    target: String,
    lport: u16,
    remote: IpAddress,
    rport: u16,
    /// Bytes taken from the socket, waiting for room in the stream.
    to_conn: Vec<u8>,
    /// Bytes read from the stream, waiting for room in the socket.
    to_app: Vec<u8>,
    tx: u64,
    rx: u64,
    booked_tx: u64,
    booked_rx: u64,
    /// The app that owns this flow, once Android's ConnectivityManager has
    /// named its UID (empty until then); bytes are credited to the app ledger.
    app: Option<String>,
    /// An owner lookup was already attempted (a failed lookup is not retried
    /// every round).
    owner_tried: bool,
    /// Bytes already credited to the app ledger for this flow.
    app_tx: u64,
    app_rx: u64,
    app_fin: bool,
    far_fin: bool,
}

struct Decision {
    at: StdInstant,
    host: String,
    target: String,
    route: &'static str,
    /// Which rule matched (kind + value + 1-based line in the rule text),
    /// empty for the country/default route.
    rule_kind: &'static str,
    rule_value: String,
    rule_line: usize,
}

pub struct RuleTraceOut {
    pub host: String,
    pub target: String,
    pub route: String,
    pub rule_kind: String,
    pub rule_value: String,
    pub rule_line: usize,
    pub country: String,
}

pub struct NetStack {
    iface: Interface,
    dev: TunDev,
    sockets: SocketSet<'static>,
    t0: StdInstant,
    flows: Vec<Flow>,
    decisions: VecDeque<Decision>,
    host_bytes: HashMap<String, HostStat>,
    app_bytes: HashMap<String, (u64, u64)>,
    udp_flows: HashMap<String, UdpFlow>,
    last_udp_sweep: StdInstant,
    /// Number of tunnel connections (default lane + configured lanes).
    lanes: usize,
    route: RouteCfg,
    rules: RuleSet,
    /// Per-address route overrides learned from the DNS desk.
    ip_rules: HashMap<Ipv4Addr, Action>,
    /// The stack's own IPv4 address; flows get their local endpoint from it.
    local: Ipv4Address,
    /// Whether the stack was given an IPv6 address (route.ipv6 = tunnel).
    v6: bool,
    /// Per-direction TCP socket buffer and concurrent TCP flow cap. The iOS
    /// extension has a 15 MB process budget, so it asks for smaller ones.
    sock_buf: usize,
    max_flows: usize,
    sixes: u64,
    directs: u64,
    direct_tx: u64,
    direct_rx: u64,
    /// Count of flows per lane (lane -> live flows) and lanes that were
    /// remapped away and have no flow left, so the host can recycle them.
    lane_flows: Vec<usize>,
    /// Lanes whose old Conn can be dropped once their flow count hits 0. The
    /// host (Android/iOS) polls `lane_reclaimable()` after every poll().
    reclaimable: Vec<u8>,
    /// Lanes marked retired by the host: new flows never pick them.
    retired: Vec<bool>,
    /// Peak bytes held in flow buffers (to_app + to_conn) this session.
    peak_buffer_bytes: usize,
    /// How many times a flow hit the byte budget and paused reading.
    backpressure_events: u64,
}

impl NetStack {
    pub fn new(local: [u8; 4], local6: Option<[u8; 16]>) -> NetStack {
        Self::with_limits(local, local6, SOCK_BUF, MAX_FLOWS)
    }

    /// A stack with explicit per-direction TCP buffer bytes and flow cap.
    pub fn with_limits(local: [u8; 4], local6: Option<[u8; 16]>, sock_buf: usize, max_flows: usize) -> NetStack {
        Self::with_tuning(local, local6, sock_buf, max_flows, MTU)
    }

    /// A stack with explicit TCP tuning and TUN MTU. The MTU is clamped to
    /// 576..=1500 (the tunnel's DATA frame carries one IP packet and its
    /// MAX_IP_PACKET is 1500).
    pub fn with_tuning(
        local: [u8; 4],
        local6: Option<[u8; 16]>,
        sock_buf: usize,
        max_flows: usize,
        mtu: usize,
    ) -> NetStack {
        let sock_buf = sock_buf.max(16 * 1024);
        let max_flows = max_flows.max(4);
        let mtu = mtu.clamp(576, MTU);
        let mut dev = TunDev {
            mtu,
            rx: VecDeque::new(),
            tx: Vec::new(),
        };
        let mut config = Config::new(HardwareAddress::Ip);
        config.random_seed = 0x9e37_79b9_7f4a_7c15;
        let mut iface = Interface::new(config, &mut dev, SmolInstant::from_millis(0));
        let ip = Ipv4Address::new(local[0], local[1], local[2], local[3]);
        let ip6 = local6.map(Ipv6Address::from);
        iface.update_ip_addrs(|addrs| {
            let _ = addrs.push(IpCidr::new(IpAddress::Ipv4(ip), 24));
            if let Some(a6) = ip6 {
                let _ = addrs.push(IpCidr::new(IpAddress::Ipv6(a6), 64));
            }
        });
        // AnyIP: a route whose gateway is our own address makes the stack
        // answer for whatever destination the app dialled.
        let _ = iface.routes_mut().add_default_ipv4_route(ip);
        if let Some(a6) = ip6 {
            let _ = iface.routes_mut().add_default_ipv6_route(a6);
        }
        iface.set_any_ip(true);
        NetStack {
            iface,
            dev,
            sockets: SocketSet::new(vec![]),
            t0: StdInstant::now(),
            flows: Vec::new(),
            decisions: VecDeque::new(),
            host_bytes: HashMap::new(),
            app_bytes: HashMap::new(),
            udp_flows: HashMap::new(),
            last_udp_sweep: StdInstant::now(),
            lanes: 1,
            route: RouteCfg::default(),
            rules: RuleSet::default(),
            ip_rules: HashMap::new(),
            local: ip,
            v6: local6.is_some(),
            sock_buf,
            max_flows,
            sixes: 0,
            directs: 0,
            direct_tx: 0,
            direct_rx: 0,
            lane_flows: vec![0],
            reclaimable: Vec::new(),
            retired: Vec::new(),
            peak_buffer_bytes: 0,
            backpressure_events: 0,
        }
    }

    /// The split-route settings for flows opened from now on.
    pub fn set_route(&mut self, r: RouteCfg) {
        self.route = r;
    }

    /// The number of tunnel lanes the caller has connections for.
    pub fn set_lanes(&mut self, n: usize) {
        self.lanes = n.max(1);
        if self.lane_flows.len() < self.lanes {
            self.lane_flows.resize(self.lanes, 0);
        }
    }

    /// Grow the per-lane flow accounting when the host appends lanes (hot
    /// switch adds fresh lanes) and return the new lane count.
    pub fn add_lanes(&mut self, n: usize) -> usize {
        let new_len = self.lane_flows.len() + n;
        self.lane_flows.resize(new_len, 0);
        self.lanes = new_len;
        new_len
    }

    /// Move every flow bound to one lane onto another. Used when the old
    /// default tunnel is kept as a draining lane after a hot switch: its TCP
    /// streams stay on the old Conn while new flows use lane 0.
    pub fn remap_lane(&mut self, from: u8, to: u8) {
        for f in &mut self.flows {
            if f.lane == from {
                f.lane = to;
            }
        }
        if from != to {
            self.lane_flows[from as usize] = 0;
            self.reclaimable.push(from);
        }
    }

    /// Lanes (old Conn/Tunnel indices) whose flows have all finished. The
    /// host drops the matching Conn and Tunnel and calls `take_reclaimable`.
    pub fn take_reclaimable(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut keep = Vec::new();
        for lane in self.reclaimable.drain(..) {
            if self.lane_flows.get(lane as usize).copied().unwrap_or(0) == 0 {
                out.push(lane);
            } else {
                keep.push(lane);
            }
        }
        self.reclaimable = keep;
        out
    }

    /// Mark a lane whose tunnel/conn is gone (host recycled it): no flow may
    /// stay on it. The host passes the old lane index.
    pub fn retire_lane(&mut self, lane: u8) {
        if self.retired.len() < self.lane_flows.len() {
            self.retired.resize(self.lane_flows.len(), false);
        }
        if let Some(r) = self.retired.get_mut(lane as usize) {
            *r = true;
        }
    }

    /// Peak buffered bytes (to_app + to_conn across flows) and how often the
    /// byte budget paused a flow's reads.
    /// Lane counts for the diagnostics report: active (not retired) and
    /// retired-but-still-draining lanes. Derived from `lane_flows` +
    /// `retired` so it never disagrees with the reclamation logic.
    pub fn lane_counts(&self) -> (usize, usize) {
        let n = self.lane_flows.len();
        let mut retiring = 0usize;
        for i in 0..n {
            if self.retired.get(i).copied().unwrap_or(false)
                && self.lane_flows[i] > 0
            {
                retiring += 1;
            }
        }
        let active = n.saturating_sub(self.retired.iter().filter(|r| **r).count());
        (active, retiring)
    }

    pub fn buffer_stats(&self) -> (usize, u64) {
        (self.peak_buffer_bytes, self.backpressure_events)
    }

    /// Explain the route one hostname / address would take right now: which
    /// rule matched and how. Used by the rule-trace page.
    pub fn trace(&self, host: &str, ip: Option<Ipv4Addr>) -> RuleTraceOut {
        let host_clean = host.trim().trim_end_matches('.');
        let mut out = RuleTraceOut {
            host: host_clean.to_ascii_lowercase(),
            target: host_clean.to_ascii_lowercase(),
            route: String::new(),
            rule_kind: String::new(),
            rule_value: String::new(),
            rule_line: 0,
            country: String::new(),
        };
        let mut route = |r: &str, k: &str, v: String| {
            out.route = r.to_string();
            out.rule_kind = k.to_string();
            out.rule_value = v;
        };
        if let Some(t) = self.rules.trace_domain(&out.host) {
            let v = t.value.clone();
            out.rule_line = t.line;
            match t.action {
                Action::Direct => route("direct", t.kind.as_str(), v),
                Action::Tunnel => route("tunnel", t.kind.as_str(), v),
                Action::Block => route("block", t.kind.as_str(), v),
                Action::Lane(n) => route(&format!("lane{}", n), t.kind.as_str(), v),
            }
            return out;
        }
        if let Some(ip) = ip {
            if let Some(t) = self.rules.trace_ipv4(ip) {
                let v = t.value.clone();
                match t.action {
                    Action::Direct => route("direct", t.kind.as_str(), v),
                    Action::Tunnel => route("tunnel", t.kind.as_str(), v),
                    Action::Block => route("block", t.kind.as_str(), v),
                    Action::Lane(n) => route(&format!("lane{}", n), t.kind.as_str(), v),
                }
                return out;
            }
            if let Some(a) = self.ip_rules.get(&ip).copied() {
                let v = format!("{ip}");
                match a {
                    Action::Direct => route("direct", "dns", v),
                    Action::Tunnel => route("tunnel", "dns", v),
                    Action::Block => route("block", "dns", v),
                    Action::Lane(n) => route(&format!("lane{}", n), "dns", v),
                }
                return out;
            }
            if self.route.rule_mode {
                if let Some(cc) = self.route.domestic {
                    let code = std::str::from_utf8(&cc).unwrap_or("");
                    if crate::countries::contains(code, ip.octets()) {
                        out.country = code.to_string();
                        route("direct", "country", code.to_string());
                        return out;
                    }
                }
            }
        }
        route("tunnel", "default", String::new());
        out
    }

    pub fn trace_json(&self, host: &str, ip: Option<Ipv4Addr>) -> String {
        let t = self.trace(host, ip);
        format!(
            "{{\"host\":\"{}\",\"route\":\"{}\",\"kind\":\"{}\",\"value\":\"{}\",\"line\":{},\"country\":\"{}\",\"lanes\":{}}}",
            json_esc(&t.host),
            json_esc(&t.route),
            json_esc(&t.rule_kind),
            json_esc(&t.rule_value),
            t.rule_line,
            json_esc(&t.country),
            self.lanes
        )
    }

    /// The domain / IP-CIDR rules checked before the home-country set.
    pub fn set_rules(&mut self, r: RuleSet) {
        self.rules = r;
    }

    pub fn rules(&self) -> &RuleSet {
        &self.rules
    }

    /// Address overrides learned from DNS answers (for names ruled direct).
    pub fn set_ip_rules(&mut self, r: HashMap<Ipv4Addr, Action>) {
        self.ip_rules = r;
    }

    /// Flows dialled directly since the stack was made / bytes each way.
    pub fn directs(&self) -> u64 {
        self.directs
    }
    pub fn direct_tx(&self) -> u64 {
        self.direct_tx
    }
    pub fn direct_rx(&self) -> u64 {
        self.direct_rx
    }
    /// IPv6 TCP flows opened since the stack was made.
    pub fn six_flows(&self) -> u64 {
        self.sixes
    }

    /// Feed one packet read from the TUN. IPv4 TCP is taken; IPv6 TCP too
    /// when the stack carries IPv6 (a plain TCP header only — extension
    /// headers stay with the caller, as yamabiko leaves them to the tunnel).
    /// Returns true when the packet went to the stack; the caller carries
    /// everything else in the tunnel as a plain packet.
    pub fn input(&mut self, pkt: &[u8]) -> bool {
        if pkt.len() < 20 {
            return false;
        }
        match pkt[0] >> 4 {
            4 if pkt[9] == 6 => self.input4(pkt),
            6 if self.v6 && pkt.len() >= 60 && pkt[6] == 6 => self.input6(pkt),
            _ => {
                if pkt[9] == 17 || (pkt[0] >> 4 == 6 && pkt[6] == 17) {
                    self.note_udp_out(pkt);
                }
                false
            }
        }
    }

    fn input4(&mut self, pkt: &[u8]) -> bool {
        let ihl = ((pkt[0] & 0x0f) as usize) * 4;
        if ihl < 20 || pkt.len() < ihl + 20 {
            return false;
        }
        let remote = IpAddress::Ipv4(Ipv4Address::new(pkt[16], pkt[17], pkt[18], pkt[19]));
        self.take_tcp(pkt, ihl, remote);
        true
    }

    fn input6(&mut self, pkt: &[u8]) -> bool {
        let mut o = [0u8; 16];
        o.copy_from_slice(&pkt[24..40]);
        let remote = IpAddress::Ipv6(Ipv6Address::from(o));
        self.take_tcp(pkt, 40, remote);
        true
    }

    /// Take one TCP packet for `remote`: a SYN without a flow opens one (the
    /// socket is the destination end, listening on what the app dialled),
    /// then the packet goes to smoltcp.
    fn take_tcp(&mut self, pkt: &[u8], off: usize, remote: IpAddress) {
        let tcp = &pkt[off..];
        let lport = u16::from_be_bytes([tcp[0], tcp[1]]);
        let rport = u16::from_be_bytes([tcp[2], tcp[3]]);
        let flags = tcp[13];
        let known = self
            .flows
            .iter()
            .any(|f| f.lport == lport && f.remote == remote && f.rport == rport);
        if flags & 0x02 != 0 && flags & 0x10 == 0 && !known {
            if self.flows.len() >= self.max_flows {
                return; // smoltcp will answer with a RST
            }
            let rx = tcp::SocketBuffer::new(vec![0u8; self.sock_buf]);
            let tx = tcp::SocketBuffer::new(vec![0u8; self.sock_buf]);
            let mut sock = tcp::Socket::new(rx, tx);
            // The socket is the destination end: its local endpoint is what
            // the app dialled (the remote address and port), not the app's.
            if sock
                .listen(IpListenEndpoint {
                    addr: Some(remote),
                    port: rport,
                })
                .is_ok()
            {
                let handle = self.sockets.add(sock);
                let target = match remote {
                    IpAddress::Ipv4(a) => format!("{a}:{rport}"),
                    IpAddress::Ipv6(a) => format!("[{a}]:{rport}"),
                };
                if matches!(remote, IpAddress::Ipv6(_)) {
                    self.sixes += 1;
                }
                let domestic = match (remote, self.route.domestic) {
                    (IpAddress::Ipv4(a), Some(cc)) => crate::countries::contains(
                        std::str::from_utf8(&cc).unwrap_or(""),
                        a.octets(),
                    ),
                    _ => false,
                };
                self.flows.push(Flow {
                    handle,
                    lane: 0,
                    stream: 0,
                    direct: None,
                    decided: false,
                    created: StdInstant::now(),
                    domain: None,
                    domestic,
                    directed: false,
                    rx_closed: false,
                    target,
                    lport,
                    remote,
                    rport,
                    to_conn: Vec::new(),
                    to_app: Vec::new(),
                    tx: 0,
                    rx: 0,
                    booked_tx: 0,
                    booked_rx: 0,
                    app: None,
                    owner_tried: false,
                    app_tx: 0,
                    app_rx: 0,
                    app_fin: false,
                    far_fin: false,
                });
            }
        }
        self.dev.rx.push_back(pkt.to_vec());
    }

    /// Run the stack and the stream relay. Returns IPv4 packets for the TUN.
    pub fn poll(&mut self, now: StdInstant, conns: &mut [Conn]) -> Vec<Vec<u8>> {
        let ts = SmolInstant::from_millis(now.duration_since(self.t0).as_millis() as i64);
        for _ in 0..8 {
            if self.iface.poll(ts, &mut self.dev, &mut self.sockets)
                == smoltcp::iface::PollResult::None
            {
                break;
            }
        }
        let route = self.route;
        let rules = &self.rules;
        let sockets = &mut self.sockets;
        let flows = &mut self.flows;
        let decisions = &mut self.decisions;
        let host_bytes = &mut self.host_bytes;
        let app_bytes = &mut self.app_bytes;
        let mut dead: Vec<usize> = Vec::new();
        let mut directs = 0u64;
        let mut d_tx = 0u64;
        let mut d_rx = 0u64;
        if self.lane_flows.len() != self.lanes {
            self.lane_flows.resize(self.lanes, 0);
        }
        let mut lane_flows = std::mem::take(&mut self.lane_flows);
        let mut retired = std::mem::take(&mut self.retired);
        if retired.len() != self.lanes {
            retired.resize(self.lanes, false);
        }
        let mut peak = self.peak_buffer_bytes;
        let mut paused = self.backpressure_events;
        for (i, f) in flows.iter_mut().enumerate() {
            let sock = sockets.get_mut::<tcp::Socket>(f.handle);
            let st = sock.state();
            // App -> path: read first, so the name sniff can see it before
            // the flow is routed. Bounded: a flow whose path buffers are
            // already at MAX_FLOW_BUFFER stops reading until they drain.
            if sock.may_recv() {
                if f.to_conn.len() < MAX_FLOW_BUFFER {
                    let room = MAX_FLOW_BUFFER - f.to_conn.len();
                    let _ = sock.recv(|buf| {
                        let take = buf.len().min(room);
                        f.to_conn.extend_from_slice(&buf[..take]);
                        (take, ())
                    });
                } else {
                    paused += 1;
                }
            }
            if !f.decided && f.stream == 0 && f.direct.is_none() && st != TcpState::Listen && st != TcpState::Closed
            {
                // A flow is routed by name/address rules even when the
                // default tunnel is down: "direct" and "block" do not need
                // it. Only a tunnel action waits for a live Conn.
                let lane_open = conns.get(f.lane as usize).map(|c| !c.is_closed()).unwrap_or(false);
                let name_port = matches!(f.rport, 443 | 8443 | 80 | 8080 | 53);
                let waited = now.saturating_duration_since(f.created);
                let sniff = if name_port && waited < Duration::from_millis(600) {
                    rules::sniff(&f.to_conn, f.rport)
                } else {
                    Sniff::Done(None)
                };
                if let Sniff::Done(domain) = sniff {
                    f.decided = true;
                    f.domain = domain.clone();
                    let host = f.domain.clone().unwrap_or_else(|| f.target.clone());
                    let mut trace_kind: &'static str = "default";
                    let mut trace_value = String::new();
                    let mut trace_line: usize = 0;
                    let (by_rule, kind, value, line) = {
                        if let Some(d) = domain.as_deref() {
                            if let Some(t) = rules.trace_domain(d) {
                                (Some(t.action), t.kind.as_str(), t.value, t.line)
                            } else if let IpAddress::Ipv4(a) = f.remote {
                                if let Some(t) = rules.trace_ipv4(a) {
                                    (Some(t.action), t.kind.as_str(), t.value, t.line)
                                } else if let Some(a2) = self.ip_rules.get(&a).copied() {
                                    (Some(a2), "dns", format!("{a}"), 0)
                                } else {
                                    (None, "", String::new(), 0)
                                }
                            } else {
                                (None, "", String::new(), 0)
                            }
                        } else if let IpAddress::Ipv4(a) = f.remote {
                            if let Some(t) = rules.trace_ipv4(a) {
                                (Some(t.action), t.kind.as_str(), t.value, t.line)
                            } else if let Some(a2) = self.ip_rules.get(&a).copied() {
                                (Some(a2), "dns", format!("{a}"), 0)
                            } else {
                                (None, "", String::new(), 0)
                            }
                        } else {
                            (None, "", String::new(), 0)
                        }
                    };
                    if by_rule.is_some() {
                        trace_kind = kind;
                        trace_value = value.clone();
                        trace_line = line;
                    }
                    let mut took: &'static str = "tunnel";
                    let mut lane_used: u8 = f.lane;
                    let mut direct_failed = false;
                    match by_rule {
                        Some(Action::Block) => {
                            sock.abort();
                            took = "block";
                        }
                        Some(Action::Direct) => {
                            let d = direct::dial(&f.target);
                            if d.to_net.is_some() { directs += 1; }
                            if d.to_net.is_none() {
                                // The local dial failed (slot full, connect
                                // refused): fall back to the tunnel instead
                                // of killing the app's flow.
                                direct_failed = true;
                            }
                            f.direct = Some(d);
                            f.directed = true;
                            took = "direct";
                        }
                        Some(Action::Tunnel) => {
                            if lane_open && !retired.get(f.lane as usize).copied().unwrap_or(true) {
                                f.stream = conns[f.lane as usize].open(&f.target);
                            }
                        }
                        Some(Action::Lane(lane)) => {
                            let lane = (lane as usize).min(self.lanes - 1) as u8;
                            f.lane = lane;
                            lane_used = lane;
                            if conns.get(lane as usize).map(|c| !c.is_closed()).unwrap_or(false)
                                && !retired.get(lane as usize).copied().unwrap_or(true)
                            {
                                f.stream = conns[lane as usize].open(&f.target);
                            }
                        }
                        None => {
                            let direct_hit = route.rule_mode
                                && match (f.remote, route.domestic) {
                                    (IpAddress::Ipv4(a), Some(cc)) => crate::countries::contains(
                                        std::str::from_utf8(&cc).unwrap_or(""),
                                        a.octets(),
                                    ),
                                    _ => false,
                                };
                            if direct_hit {
                                let d = direct::dial(&f.target);
                                if d.to_net.is_some() { directs += 1; }
                                if d.to_net.is_none() {
                                    direct_failed = true;
                                }
                                f.direct = Some(d);
                                f.directed = true;
                                took = "direct";
                                trace_kind = "country";
                                trace_value = route
                                    .domestic
                                    .map(|cc| std::str::from_utf8(&cc).unwrap_or("").to_string())
                                    .unwrap_or_default();
                            } else if lane_open && !retired.get(f.lane as usize).copied().unwrap_or(true) {
                                f.stream = conns[f.lane as usize].open(&f.target);
                            }
                        }
                    }
                    if direct_failed {
                        // Local socket unavailable: prefer a live tunnel Conn.
                        let mut lane = lane_used;
                        if !conns.get(lane as usize).map(|c| !c.is_closed()).unwrap_or(false)
                            || retired.get(lane as usize).copied().unwrap_or(true)
                        {
                            lane = 0;
                            f.lane = 0;
                        }
                        f.direct = None;
                        if conns.get(lane as usize).map(|c| !c.is_closed()).unwrap_or(false) {
                            f.stream = conns[lane as usize].open(&f.target);
                        }
                        took = "tunnel";
                        trace_kind = "direct-fallback";
                        trace_value = "direct socket unavailable".into();
                    }
                    if decisions.len() >= 64 {
                        decisions.pop_front();
                    }
                    decisions.push_back(Decision {
                        at: now,
                        host,
                        target: f.target.clone(),
                        route: took,
                        rule_kind: trace_kind,
                        rule_value: trace_value,
                        rule_line: trace_line,
                    });
                    if let Some(n) = lane_flows.get_mut(lane_used as usize) {
                        *n += 1;
                    }
                }
            }
            // Only flows that ride the default tunnel (no stream opened yet
            // and no stream started) die with a closed Conn: a decided
            // direct/block flow is independent of the tunnel's state.
            let waiting_for_tunnel =
                !f.decided || (f.stream == 0 && f.direct.is_none() && !f.directed);
            if waiting_for_tunnel && conns.get(f.lane as usize).map(|c| c.is_closed()).unwrap_or(true)
            {
                sock.abort();
            }
            if let Some(d) = f.direct.as_mut() {
                if !f.to_conn.is_empty() {
                    if let Some(tx) = d.to_net.as_ref() {
                        // try_send: a full writer queue means the far end is
                        // slow; keep the bytes here and retry next round.
                        let n = f.to_conn.len() as u64;
                        match tx.try_send(std::mem::take(&mut f.to_conn)) {
                            Ok(()) => {
                                d_tx += n;
                                f.tx += n;
                            }
                            Err(std::sync::mpsc::TrySendError::Full(bytes)) => {
                                f.to_conn = bytes;
                            }
                            Err(std::sync::mpsc::TrySendError::Disconnected(bytes)) => {
                                let _ = bytes;
                                f.to_conn.clear();
                            }
                        }
                    } else {
                        f.to_conn.clear();
                    }
                }
            } else if f.stream != 0 && !f.to_conn.is_empty() {
                let n = conns[f.lane as usize].write(f.stream, &f.to_conn, false);
                f.to_conn.drain(..n);
                f.tx += n as u64;
            }
            // App's FIN -> the path's write side.
            if (f.stream != 0 || f.direct.is_some())
                && !f.app_fin
                && f.to_conn.is_empty()
                && matches!(
                    st,
                    TcpState::CloseWait | TcpState::Closing | TcpState::LastAck | TcpState::TimeWait
                )
            {
                if f.stream != 0 {
                    conns[f.lane as usize].write_close(f.stream);
                }
                if let Some(d) = f.direct.as_mut() {
                    d.to_net = None;
                }
                f.app_fin = true;
            }
            // Path -> app.
            let far_done = if let Some(d) = f.direct.as_ref() {
                // Drain a bounded slice from the socket each round: a fast
                // far end with a slow app keeps the backlog in the socket
                // (kernel backpressure) instead of in `to_app`.
                let mut taken = 0usize;
                loop {
                    if taken >= MAX_FLOW_BUFFER {
                        break;
                    }
                    match d.from_net.try_recv() {
                        Ok(b) => {
                            taken += b.len();
                            d_rx += b.len() as u64;
                            f.rx += b.len() as u64;
                            f.to_app.extend_from_slice(&b);
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            f.rx_closed = true;
                            break;
                        }
                    }
                }
                f.rx_closed
            } else {
                if f.stream != 0 && !conns[f.lane as usize].is_closed() {
                    // Bounded read: take no more than what is still buffered
                    // (MAX_FLOW_BUFFER - to_app.len()) from the stream.
                    // `read_into` only counts what it actually consumed as
                    // delivered, so the stream window stays closed until the
                    // app has the bytes — the old `read()` emptied the whole
                    // read queue and marked it consumed, losing flow control.
                    let room = MAX_FLOW_BUFFER.saturating_sub(f.to_app.len());
                    if room > 0 {
                        let d = conns[f.lane as usize].read_into(f.stream, room, &mut f.to_app);
                        if d > 0 {
                            f.rx += d as u64;
                        }
                    } else {
                        paused += 1;
                    }
                }
                f.stream != 0
                    && conns.get(f.lane as usize).map(|c| c.stream_finished(f.stream)).unwrap_or(true)
            };
            if !f.to_app.is_empty() && sock.can_send() {
                if let Ok(n) = sock.send_slice(&f.to_app) {
                    f.to_app.drain(..n);
                }
            }
            let held = f.to_app.len() + f.to_conn.len();
            if held > peak {
                peak = held;
            }
            // The far end's FIN -> FIN to the app once everything went.
            if (f.stream != 0 || f.direct.is_some())
                && !f.far_fin
                && far_done
                && f.to_app.is_empty()
            {
                sock.close();
                f.far_fin = true;
            }
            if st == TcpState::Closed {
                if f.stream != 0 {
                    if let Some(c) = conns.get_mut(f.lane as usize) {
                        if !c.is_closed() {
                            c.close_stream(f.stream);
                        }
                    }
                }
                if let Some(d) = f.direct.as_mut() {
                    d.close();
                }
                f.direct = None;
                f.stream = 0;
                dead.push(i);
                if let Some(n) = lane_flows.get_mut(f.lane as usize) {
                    *n = n.saturating_sub(1);
                }
            }
        }
        for f in flows.iter_mut() {
            let dtx = f.tx - f.booked_tx;
            let drx = f.rx - f.booked_rx;
            if dtx != 0 || drx != 0 {
                let key = f
                    .domain
                    .clone()
                    .unwrap_or_else(|| f.target.clone());
                let e = host_bytes.entry(key).or_default();
                e.tx += dtx;
                e.rx += drx;
                if f.domestic {
                    e.domestic = true;
                }
                if f.directed {
                    e.direct_tx += dtx;
                    e.direct_rx += drx;
                }
                f.booked_tx = f.tx;
                f.booked_rx = f.rx;
                if let Some(app) = f.app.clone() {
                    let atx = f.tx.saturating_sub(f.app_tx);
                    let arx = f.rx.saturating_sub(f.app_rx);
                    if atx != 0 || arx != 0 {
                        let ae = app_bytes.entry(app).or_insert((0, 0));
                        ae.0 += atx;
                        ae.1 += arx;
                        f.app_tx = f.tx;
                        f.app_rx = f.rx;
                    }
                }
            }
        }
        for &i in dead.iter().rev() {
            let f = self.flows.remove(i);
            self.sockets.remove(f.handle);
        }
        self.directs += directs;
        self.direct_tx += d_tx;
        self.direct_rx += d_rx;
        self.lane_flows = lane_flows;
        self.retired = retired;
        self.peak_buffer_bytes = peak;
        self.backpressure_events = paused;
        for i in 0..self.retired.len() {
            if self.retired[i] && self.lane_flows.get(i).copied().unwrap_or(0) == 0 {
                self.reclaimable.push(i as u8);
                self.retired[i] = false;
            }
        }
        std::mem::take(&mut self.dev.tx)
    }

    pub fn flows(&self) -> usize {
        self.flows.len()
    }

    /// Live TCP flows for the split page: host (sniffed domain when there is
    /// one), address:port, the route taken and bytes each way. JSON array.
    pub fn flow_json(&self) -> String {
        let mut out = String::from("[");
        for (i, f) in self.flows.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let route = if !f.decided {
                "pending"
            } else if f.direct.is_some() {
                "direct"
            } else if f.stream != 0 {
                "tunnel"
            } else {
                "block"
            };
            let host = f.domain.as_deref().unwrap_or("");
            out.push_str("{\"host\":\"");
            out.push_str(&json_esc(host));
            out.push_str("\",\"app\":\"");
            out.push_str(&json_esc(f.app.as_deref().unwrap_or("")));
            out.push_str("\",\"proto\":\"tcp\",\"local\":\"");
            out.push_str(&format!("{}:{}", self.local, f.lport));
            out.push_str("\",\"remote\":\"");
            out.push_str(&json_esc(&f.target));
            out.push_str("\",\"target\":\"");
            out.push_str(&json_esc(&f.target));
            out.push_str("\",\"route\":\"");
            out.push_str(route);
            out.push_str("\",\"lane\":");
            out.push_str(&f.lane.to_string());
            out.push_str(",\"tx\":");
            out.push_str(&f.tx.to_string());
            out.push_str(",\"rx\":");
            out.push_str(&f.rx.to_string());
            out.push_str(",\"age\":");
            out.push_str(&f.created.elapsed().as_secs().to_string());
            out.push('}');
        }
        out.push(']');
        out
    }

    /// This session's bytes per host (sniffed domain, or address:port),
    /// heaviest first (json array, at most 20).
    pub fn hosts_json(&self) -> String {
        let mut rows: Vec<(&String, &HostStat)> = self.host_bytes.iter().collect();
        rows.sort_by(|a, b| (b.1).tx.cmp(&(a.1).tx));
        let mut out = String::from("[");
        for (i, (h, st)) in rows.into_iter().take(20).enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"host\":\"");
            out.push_str(&json_esc(h));
            out.push_str("\",\"tx\":");
            out.push_str(&st.tx.to_string());
            out.push_str(",\"rx\":");
            out.push_str(&st.rx.to_string());
            out.push_str(",\"direct_tx\":");
            out.push_str(&st.direct_tx.to_string());
            out.push_str(",\"direct_rx\":");
            out.push_str(&st.direct_rx.to_string());
            out.push_str(",\"domestic\":");
            out.push_str(if st.domestic { "true" } else { "false" });
            out.push('}');
        }
        out.push(']');
        out
    }

    /// Drop UDP ledger rows idle for five minutes; cap the table so a scan
    /// cannot grow it without bound. The ledger is only for the flow page.
    fn sweep_udp(&mut self) {
        if self.udp_flows.len() < 256 {
            return;
        }
        let now = StdInstant::now();
        // Once the table is merely full, a full retain on every packet is a
        // hot-path tax. Expire rows at most every 10 s; only the hard 1024
        // cap forces an immediate trim.
        if self.udp_flows.len() <= 1024
            && now.saturating_duration_since(self.last_udp_sweep) < Duration::from_secs(10)
        {
            return;
        }
        self.last_udp_sweep = now;
        self.udp_flows.retain(|_, f| now.saturating_duration_since(f.last) < Duration::from_secs(300));
        while self.udp_flows.len() > 1024 {
            let oldest = self.udp_flows.iter().min_by_key(|(_, f)| f.last).map(|(k, _)| k.clone());
            match oldest {
                Some(k) => { self.udp_flows.remove(&k); }
                None => break,
            }
        }
    }

    /// Account one outbound raw UDP packet (QUIC, DNS, ...) for the app ledger.
    pub fn note_udp_out(&mut self, pkt: &[u8]) {
        self.sweep_udp();
        let Some((local, remote)) = udp_ends(pkt) else {
            return;
        };
        let key = format!("{local}|{remote}");
        let f = self.udp_flows.entry(key).or_insert(UdpFlow {
            tx: 0,
            rx: 0,
            app: None,
            owner_tried: false,
            app_tx: 0,
            app_rx: 0,
            last: StdInstant::now(),
        });
        f.tx += pkt.len() as u64;
        f.last = StdInstant::now();
        let app = f.app.clone();
        let dtx = f.tx - f.app_tx;
        let drx = f.rx - f.app_rx;
        if let Some(app) = app {
            let e = self.app_bytes.entry(app).or_insert((0, 0));
            e.0 += dtx;
            e.1 += drx;
            f.app_tx = f.tx;
            f.app_rx = f.rx;
        }
    }

    /// Account one inbound raw UDP packet (its endpoints are reversed).
    pub fn note_udp_in(&mut self, pkt: &[u8]) {
        self.sweep_udp();
        let Some((remote, local)) = udp_ends(pkt) else {
            return;
        };
        let key = format!("{local}|{remote}");
        let f = self.udp_flows.entry(key).or_insert(UdpFlow {
            tx: 0,
            rx: 0,
            app: None,
            owner_tried: false,
            app_tx: 0,
            app_rx: 0,
            last: StdInstant::now(),
        });
        f.rx += pkt.len() as u64;
        f.last = StdInstant::now();
        let app = f.app.clone();
        let dtx = f.tx - f.app_tx;
        let drx = f.rx - f.app_rx;
        if let Some(app) = app {
            let e = self.app_bytes.entry(app).or_insert((0, 0));
            e.0 += dtx;
            e.1 += drx;
            f.app_tx = f.tx;
            f.app_rx = f.rx;
        }
    }

    /// Live TCP flows whose app is not known yet: one `tcp|local|remote` line
    /// each, for Android's ConnectivityManager owner lookup. UDP flows (QUIC,
    /// DNS) are listed the same way with `udp`.
    pub fn pending_owners(&self) -> String {
        let mut out = String::new();
        for f in &self.flows {
            if f.app.is_some() || f.owner_tried || (f.tx == 0 && f.rx == 0) {
                continue;
            }
            out.push_str(&format!(
                "tcp|{}:{}|{}\n",
                self.local, f.lport, f.target
            ));
        }
        for (key, f) in &self.udp_flows {
            if f.app.is_some() || f.owner_tried || (f.tx == 0 && f.rx == 0) {
                continue;
            }
            let (local, remote) = key.rsplit_once('|').unwrap_or(("", ""));
            out.push_str(&format!("udp|{local}|{remote}\n"));
        }
        out
    }

    /// Apply Android's owner answers (`proto|local|remote|label` lines). An
    /// empty label marks the lookup as tried so the flow is not asked again.
    pub fn set_owners(&mut self, text: &str) {
        let local_addr = self.local;
        let (flows, app_bytes) = (&mut self.flows, &mut self.app_bytes);
        for line in text.lines() {
            let mut it = line.splitn(4, '|');
            let (Some(proto), Some(local), Some(remote), Some(label)) =
                (it.next(), it.next(), it.next(), it.next())
            else {
                continue;
            };
            let label = label.trim();
            if proto == "udp" {
                let key = format!("{local}|{remote}");
                if let Some(f) = self.udp_flows.get_mut(&key) {
                    f.owner_tried = true;
                    if !label.is_empty() && f.app.is_none() {
                        f.app = Some(label.to_string());
                        if f.tx > f.app_tx || f.rx > f.app_rx {
                            let e = app_bytes.entry(label.to_string()).or_insert((0, 0));
                            e.0 += f.tx - f.app_tx;
                            e.1 += f.rx - f.app_rx;
                            f.app_tx = f.tx;
                            f.app_rx = f.rx;
                        }
                    }
                }
                continue;
            }
            let Some(f) = flows
                .iter_mut()
                .find(|f| format!("{}:{}", local_addr, f.lport) == local && f.target == remote)
            else {
                continue;
            };
            f.owner_tried = true;
            if label.is_empty() || f.app.is_some() {
                continue;
            }
            f.app = Some(label.to_string());
            if f.tx > f.app_tx || f.rx > f.app_rx {
                let e = app_bytes.entry(label.to_string()).or_insert((0, 0));
                e.0 += f.tx - f.app_tx;
                e.1 += f.rx - f.app_rx;
                f.app_tx = f.tx;
                f.app_rx = f.rx;
            }
        }
    }

    /// This session's bytes per app, heaviest first (JSON array, at most 8).
    pub fn apps_json(&self) -> String {
        let mut rows: Vec<(&String, &(u64, u64))> = self.app_bytes.iter().collect();
        rows.sort_by(|a, b| ((b.1).0 + (b.1).1).cmp(&((a.1).0 + (a.1).1)));
        let mut out = String::from("[");
        for (i, (app, (tx, rx))) in rows.into_iter().take(8).enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"label\":\"");
            out.push_str(&json_esc(app));
            out.push_str("\",\"tx\":");
            out.push_str(&tx.to_string());
            out.push_str(",\"rx\":");
            out.push_str(&rx.to_string());
            out.push('}');
        }
        out.push(']');
        out
    }

    /// The last 64 route decisions, newest first (json array).
    pub fn decisions_json(&self) -> String {
        let mut out = String::from("[");
        for (i, d) in self.decisions.iter().rev().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"host\":\"");
            out.push_str(&json_esc(&d.host));
            out.push_str("\",\"target\":\"");
            out.push_str(&json_esc(&d.target));
            out.push_str("\",\"route\":\"");
            out.push_str(d.route);
            out.push_str("\",\"rule_kind\":\"");
            out.push_str(d.rule_kind);
            out.push_str("\",\"rule_value\":\"");
            out.push_str(&json_esc(&d.rule_value));
            out.push_str("\",\"rule_line\":");
            out.push_str(&d.rule_line.to_string());
            out.push_str("\",\"age\":");
            out.push_str(&d.at.elapsed().as_secs().to_string());
            out.push('}');
        }
        out.push(']');
        out
    }
}


/// The local and remote endpoints of a raw IPv4/IPv6 UDP packet, formatted as
/// `ip:port` (IPv6 hosts bracketed).
fn udp_ends(pkt: &[u8]) -> Option<(String, String)> {
    match pkt.first()? >> 4 {
        4 if pkt.len() >= 28 && pkt[9] == 17 => {
            let ihl = ((pkt[0] & 0x0f) as usize) * 4;
            if ihl < 20 || pkt.len() < ihl + 8 {
                return None;
            }
            let src = format!("{}.{}.{}.{}", pkt[12], pkt[13], pkt[14], pkt[15]);
            let dst = format!("{}.{}.{}.{}", pkt[16], pkt[17], pkt[18], pkt[19]);
            let sp = u16::from_be_bytes([pkt[ihl], pkt[ihl + 1]]);
            let dp = u16::from_be_bytes([pkt[ihl + 2], pkt[ihl + 3]]);
            Some((format!("{src}:{sp}"), format!("{dst}:{dp}")))
        }
        6 if pkt.len() >= 48 && pkt[6] == 17 => {
            let mut sa = [0u8; 16];
            sa.copy_from_slice(&pkt[8..24]);
            let mut da = [0u8; 16];
            da.copy_from_slice(&pkt[24..40]);
            let sp = u16::from_be_bytes([pkt[40], pkt[41]]);
            let dp = u16::from_be_bytes([pkt[42], pkt[43]]);
            let src = std::net::Ipv6Addr::from(sa);
            let dst = std::net::Ipv6Addr::from(da);
            Some((format!("[{src}]:{sp}"), format!("[{dst}]:{dp}")))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checksum16(parts: &[&[u8]]) -> u16 {
        let mut buf: Vec<u8> = Vec::new();
        for p in parts {
            buf.extend_from_slice(p);
        }
        let mut sum: u32 = 0;
        let mut i = 0;
        while i + 1 < buf.len() {
            sum += u16::from_be_bytes([buf[i], buf[i + 1]]) as u32;
            i += 2;
        }
        if i < buf.len() {
            sum += (buf[i] as u32) << 8;
        }
        while sum >> 16 != 0 {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        !(sum as u16)
    }

    fn build_syn(sport: u16, dst: [u8; 4], dport: u16, seq: u32) -> Vec<u8> {
        let src = [10u8, 9, 0, 2];
        let mut tcp = vec![0u8; 20];
        tcp[0..2].copy_from_slice(&sport.to_be_bytes());
        tcp[2..4].copy_from_slice(&dport.to_be_bytes());
        tcp[4..8].copy_from_slice(&seq.to_be_bytes());
        tcp[12] = 5 << 4;
        tcp[13] = 0x02; // SYN
        tcp[14..16].copy_from_slice(&65535u16.to_be_bytes());
        let mut pseudo = Vec::new();
        pseudo.extend_from_slice(&src);
        pseudo.extend_from_slice(&dst);
        pseudo.push(0);
        pseudo.push(6);
        pseudo.extend_from_slice(&20u16.to_be_bytes());
        let c = checksum16(&[&pseudo, &tcp]);
        tcp[16..18].copy_from_slice(&c.to_be_bytes());
        let mut ip = vec![0u8; 20];
        ip[0] = 0x45;
        ip[2..4].copy_from_slice(&40u16.to_be_bytes());
        ip[4..6].copy_from_slice(&[0x12, 0x34]);
        ip[6..8].copy_from_slice(&0x4000u16.to_be_bytes());
        ip[8] = 64;
        ip[9] = 6;
        ip[12..16].copy_from_slice(&src);
        ip[16..20].copy_from_slice(&dst);
        let ic = checksum16(&[&ip]);
        ip[10..12].copy_from_slice(&ic.to_be_bytes());
        ip.extend_from_slice(&tcp);
        ip
    }

    fn build_syn6(sport: u16, dst: [u8; 16], dport: u16, seq: u32) -> Vec<u8> {
        let src: [u8; 16] = {
            let mut a = [0u8; 16];
            a[0] = 0xfd;
            a[1] = 0x09;
            a[15] = 0x02;
            a
        };
        let mut tcp = vec![0u8; 20];
        tcp[0..2].copy_from_slice(&sport.to_be_bytes());
        tcp[2..4].copy_from_slice(&dport.to_be_bytes());
        tcp[4..8].copy_from_slice(&seq.to_be_bytes());
        tcp[12] = 5 << 4;
        tcp[13] = 0x02; // SYN
        tcp[14..16].copy_from_slice(&65535u16.to_be_bytes());
        let mut pseudo = Vec::new();
        pseudo.extend_from_slice(&src);
        pseudo.extend_from_slice(&dst);
        pseudo.extend_from_slice(&20u32.to_be_bytes());
        pseudo.extend_from_slice(&[0, 0, 0, 6]);
        let c = checksum16(&[&pseudo, &tcp]);
        tcp[16..18].copy_from_slice(&c.to_be_bytes());
        let mut ip = vec![0u8; 40];
        ip[0] = 0x60;
        ip[4..6].copy_from_slice(&20u16.to_be_bytes());
        ip[6] = 6;
        ip[7] = 64;
        ip[8..24].copy_from_slice(&src);
        ip[24..40].copy_from_slice(&dst);
        ip.extend_from_slice(&tcp);
        ip
    }

    #[test]
    fn syn_gets_synack_from_the_destination() {
        let mut net = NetStack::new([10, 9, 0, 2], None);
        let mut conn = Conn::new(crate::stream::Config {
            client: true,
            ..Default::default()
        });
        net.input(&build_syn(40000, [1, 1, 1, 1], 80, 0x1000));
        let out = net.poll(std::time::Instant::now(), std::slice::from_mut(&mut conn));
        assert_eq!(net.flows(), 1);
        assert_eq!(out.len(), 1, "one SYN-ACK");
        let pkt = &out[0];
        assert_eq!(pkt[0] >> 4, 4);
        assert_eq!(pkt[9], 6);
        assert_eq!(&pkt[12..16], &[1, 1, 1, 1]);
        assert_eq!(&pkt[16..20], &[10, 9, 0, 2]);
        let tcp = &pkt[20..];
        assert_eq!(u16::from_be_bytes([tcp[0], tcp[1]]), 80);
        assert_eq!(u16::from_be_bytes([tcp[2], tcp[3]]), 40000);
        assert_eq!(tcp[13] & 0x12, 0x12, "SYN|ACK");
    }

    #[test]
    fn ipv6_syn_gets_synack_when_carried() {
        let mut net = NetStack::new(
            [10, 9, 0, 2],
            Some([0xfd, 0x09, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02]),
        );
        let mut conn = Conn::new(crate::stream::Config {
            client: true,
            ..Default::default()
        });
        let dst = [
            0x26, 0x06, 0x47, 0x00, 0x47, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0x11, 0x11,
        ];
        assert!(net.input(&build_syn6(40001, dst, 443, 0x2000)));
        let out = net.poll(std::time::Instant::now(), std::slice::from_mut(&mut conn));
        assert_eq!(net.flows(), 1);
        assert_eq!(net.six_flows(), 1);
        assert_eq!(out.len(), 1, "one SYN-ACK");
        let ack = &out[0];
        assert_eq!(ack[0] >> 4, 6);
        assert_eq!(ack[6], 6);
        assert_eq!(&ack[8..24], &dst, "from the destination");
        let mut mine = [0u8; 16];
        mine[0] = 0xfd;
        mine[1] = 0x09;
        mine[15] = 0x02;
        assert_eq!(&ack[24..40], &mine, "to our own IPv6 address");
        let tcp = &ack[40..];
        assert_eq!(u16::from_be_bytes([tcp[0], tcp[1]]), 443);
        assert_eq!(u16::from_be_bytes([tcp[2], tcp[3]]), 40001);
        assert_eq!(tcp[13] & 0x12, 0x12, "SYN|ACK");
    }

    #[test]
    fn ipv6_is_refused_without_an_address() {
        let mut net = NetStack::new([10, 9, 0, 2], None);
        let mut conn = Conn::new(crate::stream::Config {
            client: true,
            ..Default::default()
        });
        let dst = [
            0x26, 0x06, 0x47, 0x00, 0x47, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0x11, 0x11,
        ];
        assert!(!net.input(&build_syn6(40001, dst, 443, 0x2000)));
        let out = net.poll(std::time::Instant::now(), std::slice::from_mut(&mut conn));
        assert_eq!(net.flows(), 0);
        assert_eq!(out.len(), 0);
    }

    #[test]
    fn owner_lookup_credits_app_bytes_and_marks_tried() {
        let mut net = NetStack::new([10, 9, 0, 2], None);
        let mut conn = Conn::new(crate::stream::Config {
            client: true,
            ..Default::default()
        });
        net.input(&build_syn(40000, [1, 1, 1, 1], 443, 0x3000));
        net.poll(std::time::Instant::now(), std::slice::from_mut(&mut conn));
        assert_eq!(net.flows(), 1);
        // A flow with bytes becomes a pending owner question.
        net.flows[0].tx = 120;
        net.flows[0].rx = 80;
        let pending = net.pending_owners();
        assert!(pending.contains("tcp|10.9.0.2:40000|1.1.1.1:443"), "{pending:?}");
        assert_eq!(net.apps_json(), "[]");

        // Android names the owner; all bytes so far move into the app ledger.
        net.set_owners("tcp|10.9.0.2:40000|1.1.1.1:443|Chrome\n");
        let apps = net.apps_json();
        assert!(apps.contains("\"label\":\"Chrome\""), "{apps}");
        assert!(apps.contains("\"tx\":120"), "{apps}");
        assert!(apps.contains("\"rx\":80"), "{apps}");
        assert_eq!(net.pending_owners(), "");

        // A failed lookup (empty label) is remembered, not asked again.
        net.flows[0].app = None;
        net.flows[0].owner_tried = false;
        net.set_owners("tcp|10.9.0.2:40000|1.1.1.1:443|\n");
        assert!(net.pending_owners().is_empty());
    }

    #[test]
    fn udp_owner_lookup_credits_app_bytes() {
        let mut net = NetStack::new([10, 9, 0, 2], None);
        let mut pkt = vec![0u8; 28];
        pkt[0] = 0x45;
        pkt[9] = 17;
        pkt[12..16].copy_from_slice(&[10, 9, 0, 2]);
        pkt[16..20].copy_from_slice(&[1, 1, 1, 1]);
        pkt[20..22].copy_from_slice(&52000u16.to_be_bytes());
        pkt[22..24].copy_from_slice(&443u16.to_be_bytes());
        // The caller carries raw UDP as a packet; input returns false.
        assert!(!net.input(&pkt));
        let pending = net.pending_owners();
        assert!(pending.contains("udp|10.9.0.2:52000|1.1.1.1:443"), "{pending:?}");
        net.set_owners("udp|10.9.0.2:52000|1.1.1.1:443|Browser\n");
        let apps = net.apps_json();
        assert!(apps.contains("\"label\":\"Browser\""), "{apps}");
        assert!(apps.contains("\"tx\":28"), "{apps}");
        // Inbound bytes go to the same flow and app.
        let mut inb = pkt.clone();
        inb[12..16].copy_from_slice(&[1, 1, 1, 1]);
        inb[16..20].copy_from_slice(&[10, 9, 0, 2]);
        inb[20..22].copy_from_slice(&443u16.to_be_bytes());
        inb[22..24].copy_from_slice(&52000u16.to_be_bytes());
        net.note_udp_in(&inb);
        let apps = net.apps_json();
        assert!(apps.contains("\"tx\":28"), "{apps}");
        assert!(apps.contains("\"rx\":28"), "{apps}");
    }

    #[test]
    fn tuning_holds_mtu_and_host_json_reports_direct_split() {
        let mut net = NetStack::with_tuning([10, 9, 0, 2], None, 16 * 1024, 8, 1280);
        assert_eq!(net.dev.mtu, 1280);
        assert_eq!(net.dev.capabilities().max_transmission_unit, 1280);
        net.host_bytes.insert(
            "example.com".into(),
            HostStat {
                tx: 100,
                rx: 200,
                direct_tx: 40,
                direct_rx: 50,
                domestic: true,
            },
        );
        let js = net.hosts_json();
        assert!(js.contains("\"direct_tx\":40"), "{js}");
        assert!(js.contains("\"direct_rx\":50"), "{js}");
        assert!(js.contains("\"domestic\":true"), "{js}");
    }
}
