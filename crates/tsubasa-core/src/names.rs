//! DNS desk: classify DNS questions before they enter the tunnel.
//!
//! The desk sits on the IPv4 UDP path of the client.  For a name ruled
//! `direct` it asks the domestic resolvers outside the tunnel and answers the
//! application itself; a `block` name is answered NXDOMAIN; everything else
//! is left to the tunnel exactly as before.  It also exposes `probe`, which
//! asks the domestic resolver what address a client here would be given and
//! checks whether that address is served domestically (the `names.probe`
//! control-plane view).
//!
//! Only IPv4 DNS is intercepted here.  IPv6 DNS continues to ride the tunnel
//! untouched, as the Rust client has always done.

use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::rules::{Action, RuleSet};

pub const DOMESTIC_DNS: &[&str] = &["223.5.5.5:53", "119.29.29.29:53"];
const MAX_DECISIONS: usize = 64;
const QUERY_WAIT: Duration = Duration::from_millis(1800);
const MAX_CACHE: usize = 256;
const MAX_PENDING: usize = 128;

/// Result of handing one TUN packet to the DNS desk without blocking the
/// forwarding thread.
#[derive(Debug)]
pub enum Intercept {
    /// Build a DNS reply locally and write it back to the TUN.
    Reply(Vec<u8>),
    /// A domestic resolver query is in flight; do not forward the packet.
    Pending,
    /// Not a directly resolved DNS question: send it through the tunnel.
    Pass,
}

/// Completed asynchronous DNS work: either a reply for the app or the
/// original query to forward through the tunnel after resolver failure.
#[derive(Debug)]
pub enum DnsPoll {
    Reply(Vec<u8>),
    Forward(Vec<u8>),
}

struct DnsJob {
    id: u64,
    query: Vec<u8>,
}

struct DnsAnswer {
    id: u64,
    response: Option<Vec<u8>>,
}

struct PendingRequest {
    src: SocketAddr,
    dst: SocketAddr,
    query_id: u16,
    original: Vec<u8>,
}

struct PendingQuery {
    name: String,
    qtype: u16,
    requests: Vec<PendingRequest>,
}

struct CacheEntry {
    response: Vec<u8>,
    addrs: Vec<Ipv4Addr>,
    expires: Instant,
}

#[derive(Clone, Debug)]
pub struct DnsDecision {
    pub at: Instant,
    pub name: String,
    pub verdict: String,
    pub addrs: Vec<String>,
}

#[derive(Default)]
struct Counters {
    questions: u64,
    direct: u64,
    blocked: u64,
    passed: u64,
    failed: u64,
}

pub struct DnsDesk {
    rules: RuleSet,
    counters: Counters,
    decisions: VecDeque<DnsDecision>,
    answers: HashMap<Ipv4Addr, Action>,
    resolvers: Vec<String>,
    tx: Option<Sender<DnsJob>>,
    rx: Receiver<DnsAnswer>,
    pending: HashMap<u64, PendingQuery>,
    inflight: HashMap<(String, u16), u64>,
    cache: HashMap<(String, u16), CacheEntry>,
    next_job: u64,
}

impl DnsDesk {
    pub fn new(rules: RuleSet) -> Self {
        Self::with_resolvers(rules, DOMESTIC_DNS.iter().copied())
    }

    /// A desk using explicit resolvers. The resolver thread owns no rules, so
    /// replacing the desk drops the job channel and retires the old worker.
    pub fn with_resolvers<I, S>(rules: RuleSet, resolvers: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let resolvers: Vec<String> = resolvers.into_iter().map(Into::into).collect();
        let (job_tx, job_rx) = mpsc::channel::<DnsJob>();
        let (answer_tx, rx) = mpsc::channel::<DnsAnswer>();
        let worker_resolvers = resolvers.clone();
        let spawned = thread::Builder::new()
            .name("tsubasa-dns".into())
            .spawn(move || {
                let _notify = crate::engine::NotifyOnDrop;
                while let Ok(job) = job_rx.recv() {
                    let response =
                        query_domestic_with(&worker_resolvers, &job.query, QUERY_WAIT);
                    if answer_tx
                        .send(DnsAnswer {
                            id: job.id,
                            response,
                        })
                        .is_err()
                    {
                        break;
                    }
                    crate::engine::notify();
                }
            })
            .is_ok();
        DnsDesk {
            rules,
            counters: Counters::default(),
            decisions: VecDeque::new(),
            answers: HashMap::new(),
            resolvers,
            tx: if spawned { Some(job_tx) } else { None },
            rx,
            pending: HashMap::new(),
            inflight: HashMap::new(),
            cache: HashMap::new(),
            next_job: 1,
        }
    }

    pub fn stats_json(&self) -> String {
        format!(
            "{{\"questions\":{},\"direct\":{},\"blocked\":{},\"passed\":{},\"failed\":{},\"routes\":{}}}",
            self.counters.questions,
            self.counters.direct,
            self.counters.blocked,
            self.counters.passed,
            self.counters.failed,
            self.answers.len()
        )
    }

    pub fn decisions_json(&self) -> String {
        let mut out = String::from("[");
        for (i, d) in self.decisions.iter().rev().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"name\":\"{}\",\"verdict\":\"{}\",\"addrs\":[{}]}}",
                esc(&d.name),
                esc(&d.verdict),
                d.addrs
                    .iter()
                    .map(|a| format!("\"{a}\""))
                    .collect::<Vec<_>>()
                    .join(",")
            ));
        }
        out.push(']');
        out
    }

    pub fn note(&mut self, name: &str, verdict: &str, addrs: &[Ipv4Addr]) {
        if self.decisions.len() >= MAX_DECISIONS {
            self.decisions.pop_front();
        }
        self.decisions.push_back(DnsDecision {
            at: Instant::now(),
            name: name.to_string(),
            verdict: verdict.to_string(),
            addrs: addrs.iter().map(|a| a.to_string()).collect(),
        });
    }

    /// Inspect one IPv4 packet from the TUN.  Returns a packet to write back
    /// to the TUN, or `None` when the packet should continue to the tunnel.
    pub fn intercept(&mut self, pkt: &[u8]) -> Option<Vec<u8>> {
        let q = parse_udp4(pkt)?;
        if q.dst_port != 53 || q.payload.len() < 12 || q.payload[2] & 0x80 != 0 {
            return None;
        }
        let (name, q_end) = parse_question(q.payload)?;
        self.counters.questions += 1;
        let action = self.rules.domain(&name);
        match action {
            Some(Action::Block) => {
                self.counters.blocked += 1;
                self.note(&name, "block", &[]);
                let payload = nxdomain(q.payload, q_end);
                build_udp4(q.dst, q.src, &payload)
            }
            Some(Action::Direct) => {
                self.counters.direct += 1;
                match query_domestic(q.payload) {
                    Some(resp) => {
                        let addrs = answer_addrs(&resp);
                        for a in &addrs {
                            self.answers.insert(*a, Action::Direct);
                        }
                        self.note(&name, "direct", &addrs);
                        build_udp4(q.dst, q.src, &resp)
                    }
                    None => {
                        self.counters.failed += 1;
                        self.note(&name, "direct-failed", &[]);
                        None // fall back to the tunnel rather than drop
                    }
                }
            }
            _ => {
                self.counters.passed += 1;
                None
            }
        }
    }

    /// Inspect one IPv4 DNS packet without ever waiting on a resolver.
    ///
    /// Direct names use a TTL cache, coalesce concurrent questions for the
    /// same (name, qtype), and otherwise hand the query to the DNS worker.
    /// The caller keeps forwarding other packets and drains `poll_async`.
    pub fn intercept_async(&mut self, pkt: &[u8]) -> Intercept {
        let Some(q) = parse_udp4(pkt) else {
            return Intercept::Pass;
        };
        if q.dst_port != 53 || q.payload.len() < 12 || q.payload[2] & 0x80 != 0 {
            return Intercept::Pass;
        }
        let Some((name, q_end)) = parse_question(q.payload) else {
            return Intercept::Pass;
        };
        let qtype = be16(q.payload, q_end - 4);
        let query_id = be16(q.payload, 0);
        self.counters.questions += 1;
        match self.rules.domain(&name) {
            Some(Action::Block) => {
                self.counters.blocked += 1;
                self.note(&name, "block", &[]);
                let payload = nxdomain(q.payload, q_end);
                build_udp4(q.dst, q.src, &payload)
                    .map(Intercept::Reply)
                    .unwrap_or(Intercept::Pass)
            }
            Some(Action::Direct) => {
                self.counters.direct += 1;
                let key = (name.clone(), qtype);
                let now = Instant::now();
                if let Some(entry) = self.cache.get(&key) {
                    if entry.expires > now {
                        let addrs = entry.addrs.clone();
                        let response = rewrite_id(&entry.response, query_id);
                        self.note(&name, "direct", &addrs);
                        return build_udp4(q.dst, q.src, &response)
                            .map(Intercept::Reply)
                            .unwrap_or(Intercept::Pass);
                    }
                    self.cache.remove(&key);
                }

                let request = PendingRequest {
                    src: q.src,
                    dst: q.dst,
                    query_id,
                    original: pkt.to_vec(),
                };
                if let Some(id) = self.inflight.get(&key).copied() {
                    if let Some(batch) = self.pending.get_mut(&id) {
                        batch.requests.push(request);
                        return Intercept::Pending;
                    }
                }

                if self.pending.len() >= MAX_PENDING {
                    // A bounded desk must not lose traffic. Let the caller send
                    // this one through the tunnel rather than queue forever.
                    return Intercept::Pass;
                }
                let id = self.next_job;
                self.next_job = self.next_job.wrapping_add(1).max(1);
                self.pending.insert(
                    id,
                    PendingQuery {
                        name: name.clone(),
                        qtype,
                        requests: vec![request],
                    },
                );
                self.inflight.insert(key.clone(), id);
                let query = q.payload.to_vec();
                if let Some(tx) = &self.tx {
                    if tx.send(DnsJob { id, query }).is_ok() {
                        return Intercept::Pending;
                    }
                } else {
                    let response = query_domestic_with(&self.resolvers, &query, QUERY_WAIT);
                    return self.finish_direct(id, response).into_iter().next()
                        .map(|p| match p {
                            DnsPoll::Reply(v) => Intercept::Reply(v),
                            DnsPoll::Forward(v) => {
                                // The synchronous fallback packet is the
                                // original query, which is still in hand.
                                let _ = v;
                                Intercept::Pass
                            }
                        })
                        .unwrap_or(Intercept::Pass);
                }
                // The worker channel closed unexpectedly; forward unchanged.
                if let Some(batch) = self.pending.remove(&id) {
                    self.inflight.remove(&key);
                    self.counters.direct = self.counters.direct.saturating_sub(
                        batch.requests.len() as u64,
                    );
                    self.counters.passed += batch.requests.len() as u64;
                }
                Intercept::Pass
            }
            _ => {
                self.counters.passed += 1;
                Intercept::Pass
            }
        }
    }

    fn finish_direct(&mut self, id: u64, response: Option<Vec<u8>>) -> Vec<DnsPoll> {
        let Some(batch) = self.pending.remove(&id) else {
            return Vec::new();
        };
        let key = (batch.name.clone(), batch.qtype);
        self.inflight.remove(&key);
        let mut out = Vec::with_capacity(batch.requests.len());
        match response {
            Some(resp) => {
                let addrs = answer_addrs(&resp);
                let ttl = answer_ttl(&resp);
                for a in &addrs {
                    self.answers.insert(*a, Action::Direct);
                }
                self.note(&batch.name, "direct", &addrs);
                if ttl > 0 {
                    if self.cache.len() >= MAX_CACHE {
                        let now = Instant::now();
                        self.cache.retain(|_, entry| entry.expires > now);
                        if self.cache.len() >= MAX_CACHE {
                            self.cache.clear();
                        }
                    }
                    self.cache.insert(
                        key,
                        CacheEntry {
                            response: resp.clone(),
                            addrs,
                            expires: Instant::now() + Duration::from_secs(ttl as u64),
                        },
                    );
                }
                for request in batch.requests {
                    let payload = rewrite_id(&resp, request.query_id);
                    match build_udp4(request.dst, request.src, &payload) {
                        Some(packet) => out.push(DnsPoll::Reply(packet)),
                        None => out.push(DnsPoll::Forward(request.original)),
                    }
                }
            }
            None => {
                self.counters.failed += batch.requests.len() as u64;
                self.note(&batch.name, "direct-failed", &[]);
                for request in batch.requests {
                    out.push(DnsPoll::Forward(request.original));
                }
            }
        }
        out
    }

    /// Drain finished resolver work. Replies go back to the app; failures are
    /// the original query packets so the caller can forward them normally.
    pub fn poll_async(&mut self) -> Vec<DnsPoll> {
        let mut out = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(answer) => out.extend(self.finish_direct(answer.id, answer.response)),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let ids: Vec<u64> = self.pending.keys().copied().collect();
                    for id in ids {
                        out.extend(self.finish_direct(id, None));
                    }
                    break;
                }
            }
        }
        out
    }

    /// True while any domestic resolver query is awaiting its worker.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Address overrides learned from DNS answers (the IPv4 address of a
    /// directly resolved name).
    pub fn answer_routes(&self) -> &HashMap<Ipv4Addr, Action> {
        &self.answers
    }
}

/// Ask the domestic resolvers; returns the first well-formed answer.
pub fn query_domestic(msg: &[u8]) -> Option<Vec<u8>> {
    let servers: Vec<String> = DOMESTIC_DNS.iter().map(|s| s.to_string()).collect();
    query_domestic_with(&servers, msg, QUERY_WAIT)
}

fn query_domestic_with(servers: &[String], msg: &[u8], wait: Duration) -> Option<Vec<u8>> {
    for server in servers {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(server).is_ok() {
                let _ = sock.set_read_timeout(Some(wait));
                if sock.send(msg).is_ok() {
                    let mut buf = [0u8; 4096];
                    if let Ok(n) = sock.recv(&mut buf) {
                        if n >= 12 && buf[0] == msg[0] && buf[1] == msg[1] {
                            return Some(buf[..n].to_vec());
                        }
                    }
                }
            }
        }
    }
    None
}

/// `names.probe`: what does the domestic resolver answer for this name, and
/// would that address (or any of its A records) be routed domestically?
pub fn probe(name: &str) -> String {
    let Some(query) = build_query(name, 1) else {
        return "{\"name\":\"\",\"ok\":false,\"error\":\"bad-name\"}".to_string();
    };
    let Some(resp) = query_domestic(&query) else {
        return format!(
            "{{\"name\":\"{}\",\"ok\":false,\"error\":\"no-answer\"}}",
            esc(name)
        );
    };
    let addrs = answer_addrs(&resp);
    let domestic = addrs
        .iter()
        .any(|a| crate::countries::contains("cn", a.octets()));
    let list = addrs
        .iter()
        .map(|a| format!("\"{a}\""))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"name\":\"{}\",\"ok\":true,\"domestic\":{},\"addrs\":[{}]}}",
        esc(name),
        domestic,
        list
    )
}

fn rcode(resp: &[u8]) -> u8 {
    resp.get(3).map(|b| b & 0x0f).unwrap_or(3)
}

/// All A-record IPv4 addresses in a DNS response (ignores CNAME chains being
/// followed — the resolver already returns the final A records).
pub fn answer_addrs(resp: &[u8]) -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    if resp.len() < 12 || rcode(resp) != 0 {
        return out;
    }
    let qd = be16(resp, 4) as usize;
    let an = be16(resp, 6) as usize;
    let mut p = 12;
    for _ in 0..qd {
        let Some((_, e)) = parse_question_at(resp, p) else {
            return out;
        };
        p = e;
    }
    for _ in 0..an {
        let Some(name_end) = skip_name(resp, p) else {
            break;
        };
        p = name_end;
        if p + 10 > resp.len() {
            break;
        }
        let typ = be16(resp, p);
        let class = be16(resp, p + 2);
        let rdlen = be16(resp, p + 8) as usize;
        p += 10;
        if p + rdlen > resp.len() {
            break;
        }
        if typ == 1 && class == 1 && rdlen == 4 {
            out.push(Ipv4Addr::new(
                resp[p],
                resp[p + 1],
                resp[p + 2],
                resp[p + 3],
            ));
        }
        p += rdlen;
    }
    out
}

fn answer_ttl(resp: &[u8]) -> u32 {
    if resp.len() < 12 || rcode(resp) != 0 {
        return 0;
    }
    let qd = be16(resp, 4) as usize;
    let an = be16(resp, 6) as usize;
    let mut p = 12;
    for _ in 0..qd {
        let Some((_, e)) = parse_question_at(resp, p) else {
            return 0;
        };
        p = e;
    }
    let mut ttl = u32::MAX;
    let mut found = false;
    for _ in 0..an {
        let Some(name_end) = skip_name(resp, p) else {
            break;
        };
        p = name_end;
        if p + 10 > resp.len() {
            break;
        }
        let typ = be16(resp, p);
        let class = be16(resp, p + 2);
        let record_ttl = be32(resp, p + 4);
        let rdlen = be16(resp, p + 8) as usize;
        p += 10;
        if p + rdlen > resp.len() {
            break;
        }
        if typ == 1 && class == 1 && rdlen == 4 {
            ttl = ttl.min(record_ttl);
            found = true;
        }
        p += rdlen;
    }
    if found { ttl } else { 0 }
}

fn rewrite_id(response: &[u8], query_id: u16) -> Vec<u8> {
    let mut out = response.to_vec();
    if out.len() >= 2 {
        out[0..2].copy_from_slice(&query_id.to_be_bytes());
    }
    out
}

fn be32(b: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

fn nxdomain(query: &[u8], q_end: usize) -> Vec<u8> {
    let mut r = Vec::with_capacity(q_end);
    r.extend_from_slice(&query[..q_end.min(query.len())]);
    if r.len() < 12 {
        r.resize(12, 0);
    }
    r[2] = 0x81; // QR + RD
    r[3] = 0x83; // RA + NXDOMAIN
    w16(&mut r, 6, 0); // ANCOUNT
    w16(&mut r, 8, 0);
    w16(&mut r, 10, 0);
    r
}

fn build_query(name: &str, qtype: u16) -> Option<Vec<u8>> {
    let mut q = Vec::with_capacity(64);
    q.extend_from_slice(&[0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.trim_end_matches('.').split('.') {
        if label.len() > 63 {
            return None;
        }
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.push(0);
    q.extend_from_slice(&qtype.to_be_bytes());
    q.extend_from_slice(&1u16.to_be_bytes());
    Some(q)
}

struct UdpQuery<'a> {
    src: SocketAddr,
    dst: SocketAddr,
    payload: &'a [u8],
    dst_port: u16,
}

fn parse_udp4(pkt: &[u8]) -> Option<UdpQuery<'_>> {
    if pkt.len() < 28 || pkt[0] >> 4 != 4 || pkt[9] != 17 {
        return None;
    }
    let ihl = (pkt[0] & 0x0f) as usize * 4;
    if ihl < 20 || pkt.len() < ihl + 8 {
        return None;
    }
    if be16(pkt, 6) & 0x3fff != 0 {
        return None; // fragmented
    }
    let total = be16(pkt, 2) as usize;
    if total != pkt.len() {
        return None;
    }
    let udp = &pkt[ihl..];
    if be16(udp, 4) as usize != udp.len() {
        return None;
    }
    let src = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::new(pkt[12], pkt[13], pkt[14], pkt[15])), be16(udp, 0));
    let dst = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::new(pkt[16], pkt[17], pkt[18], pkt[19])), be16(udp, 2));
    Some(UdpQuery {
        src,
        dst,
        payload: &udp[8..],
        dst_port: be16(udp, 2),
    })
}

fn parse_question(msg: &[u8]) -> Option<(String, usize)> {
    parse_question_at(msg, 12)
}

fn parse_question_at(msg: &[u8], start: usize) -> Option<(String, usize)> {
    let mut p = start;
    let mut labels = Vec::new();
    loop {
        if p >= msg.len() {
            return None;
        }
        let l = msg[p] as usize;
        p += 1;
        if l == 0 {
            break;
        }
        if l & 0xc0 != 0 || p + l > msg.len() {
            return None;
        }
        labels.push(std::str::from_utf8(&msg[p..p + l]).ok()?.to_ascii_lowercase());
        p += l;
    }
    if p + 4 > msg.len() {
        return None;
    }
    Some((labels.join("."), p + 4))
}

fn skip_name(msg: &[u8], mut p: usize) -> Option<usize> {
    loop {
        if p >= msg.len() {
            return None;
        }
        let l = msg[p];
        if l == 0 {
            return Some(p + 1);
        }
        if l & 0xc0 == 0xc0 {
            return Some(p + 2);
        }
        if l & 0xc0 != 0 {
            return None;
        }
        p += 1 + l as usize;
        if p > msg.len() {
            return None;
        }
    }
}

fn build_udp4(src: SocketAddr, dst: SocketAddr, payload: &[u8]) -> Option<Vec<u8>> {
    let (std::net::IpAddr::V4(s), std::net::IpAddr::V4(d)) = (src.ip(), dst.ip()) else {
        return None;
    };
    let total = 28 + payload.len();
    if total > 65535 {
        return None;
    }
    let mut p = vec![0u8; total];
    p[0] = 0x45;
    p[2..4].copy_from_slice(&(total as u16).to_be_bytes());
    p[8] = 64;
    p[9] = 17;
    p[12..16].copy_from_slice(&s.octets());
    p[16..20].copy_from_slice(&d.octets());
    let c = checksum(&p[..20], 0);
    p[10..12].copy_from_slice(&c.to_be_bytes());
    p[20..22].copy_from_slice(&src.port().to_be_bytes());
    p[22..24].copy_from_slice(&dst.port().to_be_bytes());
    p[24..26].copy_from_slice(&((8 + payload.len()) as u16).to_be_bytes());
    p[28..].copy_from_slice(payload);
    let mut sum = 17u32 + (8 + payload.len()) as u32;
    sum = sum_hi(&p[12..20], sum);
    let c = checksum(&p[20..], sum);
    let c = if c == 0 { 0xffff } else { c };
    p[26..28].copy_from_slice(&c.to_be_bytes());
    Some(p)
}

fn checksum(data: &[u8], mut sum: u32) -> u16 {
    sum = sum_hi(data, sum);
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn sum_hi(data: &[u8], mut s: u32) -> u32 {
    let mut i = 0;
    while i + 1 < data.len() {
        s += ((data[i] as u32) << 8) | data[i + 1] as u32;
        i += 2;
    }
    if i < data.len() {
        s += (data[i] as u32) << 8;
    }
    s
}

fn be16(b: &[u8], i: usize) -> u16 {
    u16::from_be_bytes([b[i], b[i + 1]])
}

fn w16(b: &mut [u8], i: usize, v: u16) {
    b[i..i + 2].copy_from_slice(&v.to_be_bytes());
}

fn esc(s: &str) -> String {
    s.chars()
        .flat_map(|c| match c {
            '"' => "\\\"".chars().collect::<Vec<_>>(),
            '\\' => "\\\\".chars().collect(),
            '\n' | '\r' | '\t' => vec![' '],
            c => vec![c],
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    fn dns_reply(query: &[u8], address: [u8; 4]) -> Vec<u8> {
        let (_, q_end) = parse_question(query).expect("question");
        let mut r = query[..q_end].to_vec();
        r[2] = 0x81;
        r[3] = 0x80;
        w16(&mut r, 6, 1);
        r.extend_from_slice(&[0xc0, 0x0c, 0x00, 0x01, 0x00, 0x01]);
        r.extend_from_slice(&60u32.to_be_bytes());
        r.extend_from_slice(&[0x00, 0x04]);
        r.extend_from_slice(&address);
        r
    }

    fn query_packet(id: u16, name: &str, client: &str) -> Vec<u8> {
        let mut q = build_query(name, 1).unwrap();
        q[0..2].copy_from_slice(&id.to_be_bytes());
        build_udp4(client.parse().unwrap(), "8.8.8.8:53".parse().unwrap(), &q).unwrap()
    }

    #[test]
    fn async_direct_dns_coalesces_and_caches() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap().to_string();
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen_worker = seen.clone();
        let worker = thread::spawn(move || {
            let mut buf = [0u8; 512];
            server.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let Ok((n, peer)) = server.recv_from(&mut buf) else {
                return;
            };
            seen_worker.fetch_add(1, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(120));
            let reply = dns_reply(&buf[..n], [93, 184, 216, 34]);
            server.send_to(&reply, peer).unwrap();
        });

        let rules = RuleSet::parse("suffix|example.com|direct\n");
        let mut desk = DnsDesk::with_resolvers(rules, [address]);
        let a = query_packet(0x1111, "www.example.com", "10.9.0.2:53001");
        let b = query_packet(0x2222, "www.example.com", "10.9.0.2:53002");

        let start = Instant::now();
        assert!(matches!(desk.intercept_async(&a), Intercept::Pending));
        assert!(matches!(desk.intercept_async(&b), Intercept::Pending));
        assert!(start.elapsed() < Duration::from_millis(80));
        assert_eq!(desk.inflight.len(), 1);
        assert_eq!(desk.pending.values().next().unwrap().requests.len(), 2);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut replies = Vec::new();
        while Instant::now() < deadline && replies.len() < 2 {
            for item in desk.poll_async() {
                if let DnsPoll::Reply(packet) = item {
                    replies.push(packet);
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(replies.len(), 2);
        assert_eq!(&replies[0][28..30], &0x1111u16.to_be_bytes());
        assert_eq!(&replies[1][28..30], &0x2222u16.to_be_bytes());
        assert_eq!(&replies[0][replies[0].len() - 4..], &[93, 184, 216, 34]);
        assert_eq!(desk.answer_routes().get(&Ipv4Addr::new(93, 184, 216, 34)), Some(&Action::Direct));

        // A later query is answered from the TTL cache without a resolver hit.
        let c = query_packet(0x3333, "www.example.com", "10.9.0.2:53003");
        let hit = desk.intercept_async(&c);
        assert!(matches!(hit, Intercept::Reply(_)));
        assert!(desk.poll_async().is_empty());

        let _ = worker.join();
        assert_eq!(seen.load(Ordering::SeqCst), 1);
        drop(desk);
    }

    #[test]
    fn resolver_failure_returns_original_query_for_forwarding() {
        // Nothing listens here, so the worker times out and the desk must
        // forward the original packet rather than dropping the DNS request.
        let rules = RuleSet::parse("suffix|example.com|direct\n");
        let mut desk = DnsDesk::with_resolvers(rules, ["127.0.0.1:9"]);
        let p = query_packet(0x4444, "www.example.com", "10.9.0.2:53004");
        assert!(matches!(desk.intercept_async(&p), Intercept::Pending));
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut forwarded = None;
        while Instant::now() < deadline && forwarded.is_none() {
            for item in desk.poll_async() {
                if let DnsPoll::Forward(packet) = item {
                    forwarded = Some(packet);
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(forwarded.as_deref(), Some(p.as_slice()));
    }
}
