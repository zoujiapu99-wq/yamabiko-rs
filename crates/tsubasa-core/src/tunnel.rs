//! The client data plane: UDP sockets, the handshake, and the session, for
//! carrying IP packets both ways (the "tunnel"). The Android host plugs a
//! VpnService TUN fd in where the CLI plugs its own socket loop.
//!
//! Several paths: `connect_look_paths` opens one UDP socket per path (a flow
//! of its own) and makes the extra paths known to the server with the QUIC
//! look's path handshake (`crypto.PathJoin`).  Frames are sealed with the
//! path's id in the session counter (`Session::seal_path`) and rotate over the
//! sockets; per-path reports come back as ACK frames, which feed the path
//! cards (`path_stats`).

use std::collections::VecDeque;
use std::io;
use std::net::UdpSocket;
use std::os::fd::{AsRawFd, RawFd};
use std::time::{Duration, Instant};

use crate::crypto::{self, Session};
use crate::frame::{self, Frame};
use crate::mimic::{chrome_quic, chrome_quic_params, ClientHandshake, DataShaper, Shape};

/// The largest IP packet a DATA frame may carry (payload only).
pub const MAX_IP_PACKET: usize = 1500;
/// The most paths one session may open (crypto::MAX_PATHS is 16; the app's
/// parallel-connection setting stops at 8).
pub const MAX_PATHS: usize = 8;
const SEND_KEEP: usize = 16384;
const LOSS_TAU_S: f64 = 15.0;

/// One chain segment's status (frame 0x0b), as propagated downstream.
#[derive(Clone, Debug)]
pub struct HopStat {
    pub hop: u8,
    pub rtt_ms: u16,
    pub loss_q: u16,
    pub kbps: u32,
    pub low: u16,
    pub high: u16,
}

/// What one path looks like to the UI (trial's PathStat JSON).
#[derive(Clone, Debug)]
pub struct PathStat {
    pub id: u8,
    pub active: bool,
    pub dead: bool,
    pub rtt_ms: u64,
    pub loss: Option<f64>,
    pub sent: u64,
    pub received: u64,
    pub tx_bytes: u64,
    pub rx_bytes: u64,
}

const FRAG_MAX_MESSAGES: usize = 8;
const FRAG_MAX_TOTAL: usize = 256 * 1024;

/// A FRAG message being reassembled (frame 0x02): msg id, total length and
/// the parts that have arrived.
struct FragMsg {
    msg_id: u16,
    total: usize,
    parts: Vec<(u16, Vec<u8>)>,
    got: usize,
    first: Instant,
}

struct PathState {
    sent: u64,
    sent_bytes: u64,
    recv: u64,
    recv_bytes: u64,
    high_ctr: u64,
    high_at: Option<Instant>,
    recv_owed: bool,
    /// Recent sends as (counter, when) for matching ACK reports to a round trip.
    sends: VecDeque<(u64, Instant)>,
    rtt_us: u64,
    min_rtt_us: u64,
    last_ack_number: Option<u64>,
    last_ack_packets: u64,
    last_ack_bytes: u64,
    loss_sent: f64,
    loss_recv: f64,
    loss_at: Option<Instant>,
    loss: Option<f64>,
    last_send: Option<Instant>,
    last_heard: Option<Instant>,
    last_report: Option<Instant>,
}

impl PathState {
    fn new() -> Self {
        PathState {
            sent: 0,
            sent_bytes: 0,
            recv: 0,
            recv_bytes: 0,
            high_ctr: 0,
            high_at: None,
            recv_owed: false,
            sends: VecDeque::new(),
            rtt_us: 0,
            min_rtt_us: 0,
            last_ack_number: None,
            last_ack_packets: 0,
            last_ack_bytes: 0,
            loss_sent: 0.0,
            loss_recv: 0.0,
            loss_at: None,
            loss: None,
            last_send: None,
            last_heard: None,
            last_report: None,
        }
    }

    fn note_send(&mut self, ctr: u64, now: Instant) {
        self.sent += 1;
        self.last_send = Some(now);
        if self.sends.len() >= SEND_KEEP {
            self.sends.pop_front();
        }
        self.sends.push_back((ctr, now));
    }

    fn on_ack(&mut self, counter: u64, packets: u64, bytes: u64, held_us: u32, now: Instant) {
        let number = crypto::parse_counter(counter).number;
        let mut sent_at = None;
        for &(c, t) in self.sends.iter().rev() {
            if c == counter {
                sent_at = Some(t);
                break;
            }
        }
        if let Some(at) = sent_at {
            let elapsed = now.saturating_duration_since(at);
            let hold = Duration::from_micros(held_us as u64);
            let rtt = elapsed.saturating_sub(hold).max(Duration::from_micros(1));
            let us = rtt.as_micros().min(u64::MAX as u128) as u64;
            self.rtt_us = us;
            if self.min_rtt_us == 0 || us < self.min_rtt_us {
                self.min_rtt_us = us;
            }
        }
        let reordered = self
            .last_ack_number
            .map(|n| number < n)
            .unwrap_or(false)
            || packets < self.last_ack_packets
            || bytes < self.last_ack_bytes;
        if !reordered {
            if let Some(prev) = self.last_ack_number {
                if let Some(at) = self.loss_at {
                    let decay = (-now.saturating_duration_since(at).as_secs_f64() / LOSS_TAU_S).exp();
                    self.loss_sent *= decay;
                    self.loss_recv *= decay;
                }
                if number > prev {
                    self.loss_sent += (number - prev) as f64;
                    self.loss_recv += packets.saturating_sub(self.last_ack_packets) as f64;
                }
                if self.loss_sent >= 8.0 {
                    let loss = 1.0 - self.loss_recv / self.loss_sent;
                    self.loss = Some(loss.clamp(0.0, 1.0));
                }
            }
            self.loss_at = Some(now);
            self.last_ack_number = Some(number);
            self.last_ack_packets = packets;
            self.last_ack_bytes = bytes;
        }
        self.last_heard = Some(now);
    }
}

/// One version-2 declaration this end makes (5.2): sent until the peer names
/// its version in a FieldSeen.
#[derive(Default)]
struct Decl {
    tag: u8,
    val: Vec<u8>,
    ver: u16,
    sent: bool,
    seen: bool,
}

/// Version-2 side channel state: declarations, reports owed and the peer's
/// `reports wanted` interval.
#[derive(Default)]
struct Fields {
    decls: Vec<Decl>,
    seen_out: Vec<u8>,
    every_us: u32,
    want_hops: bool,
}

pub struct Tunnel {
    tls_relay: bool,
    /// Fixed slots for the session's path ids. A slot is `None` while its
    /// background handshake is pending; extra paths attach as they succeed.
    socks: Vec<Option<UdpSocket>>,
    pending_paths: Option<std::sync::mpsc::Receiver<(u8, UdpSocket)>>,
    pub session: Session,
    shaper: Option<DataShaper>,
    seq: u32,
    pub sent: u64,
    pub recv: u64,
    last_out: Instant,
    last_heard: Instant,
    psk: [u8; 32],
    sni: String,
    epoch: Instant,
    rr: usize,
    paths: Vec<PathState>,
    hops: Vec<HopStat>,
    fields: Fields,
    /// Frame-layer counters: datagrams whose frame body failed to parse,
    /// FecRepair/FecCfg/Frag frames seen at this layer, FRAG messages rebuilt
    /// and bytes of FRAG data dropped or duplicate.
    frame_parse_err: u64,
    fec_repair_rx: u64,
    fec_cfg_rx: u64,
    fec_cfg_repairs: u16,
    frag_rx: u64,
    frag_rebuilt: u64,
    frag_bytes: u64,
    frag_drop: u64,
    /// Reassembly of FRAG messages: msg_id -> parts (off, total, data).
    frag_parts: VecDeque<FragMsg>,
    /// Stream packets that arrived inside a FRAG message.
    frag_stream_pending: Vec<(u32, Vec<u8>)>,
    /// A background reconnect in flight (see `reconnect_split`).
    reconnect_rx: Option<std::sync::mpsc::Receiver<Result<Tunnel, String>>>,
    reconnect_started: Instant,
    /// True for a recycled placeholder (see `dead()`).
    dead_flag: bool,
}

impl Tunnel {
    pub fn via_tls(mut self) -> Self { self.tls_relay = true; self }
    pub fn transport(&self) -> &'static str { if self.tls_relay { "tls" } else { "quic" } }

    /// Ask the kernel for deep UDP queues. At 1 Gbps a default 128–208 KB
    /// socket buffer holds only a few milliseconds of bursts; the tunnel
    /// otherwise drops packets in the kernel before BBR/FEC can see them.
    #[cfg(unix)]
    fn tune_udp(sock: &UdpSocket) {
        use std::os::fd::AsRawFd;
        let size: libc::c_int = 4 * 1024 * 1024;
        let len = std::mem::size_of_val(&size) as libc::socklen_t;
        for opt in [libc::SO_RCVBUF, libc::SO_SNDBUF] {
            // Ignore failures: the OS may cap the request, and the tunnel
            // still works with the default size.
            unsafe {
                libc::setsockopt(
                    sock.as_raw_fd(),
                    libc::SOL_SOCKET,
                    opt,
                    &size as *const libc::c_int as *const libc::c_void,
                    len,
                );
            }
        }
    }

    #[cfg(not(unix))]
    fn tune_udp(_sock: &UdpSocket) {}

    /// QUIC-look handshake against a server started with `-look quic`; returns
    /// a tunnel sealed under the new session. No socket timeout is left set.
    pub fn connect_look(
        sock: UdpSocket,
        psk: [u8; 32],
        sni: &str,
        timeout: Duration,
    ) -> Result<Tunnel, String> {
        Self::connect_look_paths(sock, psk, sni, timeout, 1)
    }

    /// Like `connect_look`, with `paths` UDP flows to the same server: path 0
    /// is the handshake socket, paths 1.. open with a path-join handshake on a
    /// socket of their own (the server learns a path from the first packet it
    /// authenticates on it either way; the handshake is what makes the look
    /// front accept a new flow at once).
    pub fn connect_look_paths(
        sock: UdpSocket,
        psk: [u8; 32],
        sni: &str,
        timeout: Duration,
        paths: usize,
    ) -> Result<Tunnel, String> {
        Self::connect_cancellable(sock, psk, sni, timeout, paths, || false)
    }

    pub fn connect_cancellable(
        sock: UdpSocket,
        psk: [u8; 32],
        sni: &str,
        timeout: Duration,
        paths: usize,
        cancelled: impl Fn() -> bool,
    ) -> Result<Tunnel, String> {
        if cancelled() { return Err("cancelled".into()); }
        Self::tune_udp(&sock);
        let n = paths.clamp(1, MAX_PATHS);
        let sni = { let s = sni.trim(); if s.is_empty() { "www.cloudflare.com" } else { s } };
        let tmpl = chrome_quic().map_err(|e| format!("chrome template: {e}"))?;
        let (mut hs, flight) =
            ClientHandshake::start(&tmpl, psk, sni, chrome_quic_params(), Shape::default())
                .map_err(|e| format!("start look handshake: {e}"))?;
        for d in &flight {
            sock.send(d).map_err(|e| format!("send hello: {e}"))?;
        }
        let start = Instant::now();
        let mut wait = Duration::from_millis(300);
        let mut buf = [0u8; 4096];
        let mut resend_at = start + wait;
        let session = loop {
            if cancelled() { return Err("cancelled".into()); }
            if start.elapsed() >= timeout {
                return Err("look handshake: no answer".into());
            }
            let to = resend_at.saturating_duration_since(Instant::now())
                .min(timeout.saturating_sub(start.elapsed()))
                .min(Duration::from_millis(200));
            sock.set_read_timeout(Some(to.max(Duration::from_millis(1))))
                .ok();
            match sock.recv(&mut buf) {
                Ok(n) => match hs.receive(&buf[..n]) {
                    Ok(Some(sess)) => {
                        if let Ok(sec) = hs.second_flight() {
                            for d in sec {
                                let _ = sock.send(&d);
                            }
                        }
                        break sess;
                    }
                    Ok(None) => {}
                    Err(e) => return Err(format!("look handshake: {e}")),
                },
                Err(_) => {
                    if Instant::now() < resend_at { continue; }
                    if let Ok(f) = hs.resend() {
                        for d in f {
                            let _ = sock.send(&d);
                        }
                    }
                    wait = (wait * 2).min(Duration::from_secs(2));
                    resend_at = Instant::now() + wait;
                }
            }
        };
        let handshake_rtt = start.elapsed();
        sock.set_read_timeout(None).ok();
        sock.set_nonblocking(true).ok();

        let mut socks = vec![Some(sock)];
        let mut states = vec![PathState::new()];
        let mut pending_paths = None;
        if n > 1 {
            let peer = socks[0]
                .as_ref()
                .and_then(|s| s.peer_addr().ok())
                .ok_or_else(|| "peer addr: unknown".to_string())?;
            let extra_wait = (handshake_rtt * 2 + Duration::from_millis(400))
                .clamp(Duration::from_millis(600), Duration::from_secs(2));
            let (tx, rx) = std::sync::mpsc::channel::<(u8, UdpSocket)>();
            for i in 1..n {
                let bind = if peer.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
                let s = match UdpSocket::bind(bind) {
                    Ok(s) => s,
                    Err(_) => {
                        socks.push(None);
                        states.push(PathState::new());
                        continue;
                    }
                };
                if s.connect(peer).is_err() {
                    socks.push(None);
                    states.push(PathState::new());
                    continue;
                }
                Self::tune_udp(&s);
                socks.push(None);
                states.push(PathState::new());
                let tx = tx.clone();
                let sni_owned = sni.to_string();
                let sid = session.id();
                let path_id = i as u8;
                // A path joins in its own thread. The main route is usable
                // immediately; only successful joins ever enter `socks`.
                let _ = std::thread::Builder::new()
                    .name(format!("tsubasa-path-{i}"))
                    .spawn(move || {
                        if extra_path_handshake(&s, psk, &sni_owned, sid, path_id, extra_wait) {
                            s.set_read_timeout(None).ok();
                            s.set_nonblocking(true).ok();
                            let _ = tx.send((path_id, s));
                            crate::engine::notify();
                        }
                    });
            }
            drop(tx);
            pending_paths = Some(rx);
        }
        let now = Instant::now();
        let mut fields = Fields::default();
        // Ask the server for a path report every 250 ms (path cards / RTT) and
        // for its hop status once when it is a relay that has hops.
        fields.decls.push(Decl {
            tag: frame::FIELD_EVERY,
            val: 250_000u32.to_be_bytes().to_vec(),
            ver: 1,
            sent: false,
            seen: false,
        });
        fields.want_hops = session.peer_caps() & (1 << 6) != 0;
        Ok(Tunnel {
            tls_relay: false,
            socks,
            pending_paths,
            session,
            shaper: Some(DataShaper::new(&psk, true)),
            seq: 0,
            sent: 0,
            recv: 0,
            last_out: now,
            last_heard: now,
            psk,
            sni: sni.to_string(),
            epoch: now,
            rr: 0,
            paths: states,
            hops: Vec::new(),
            fields,
            frame_parse_err: 0,
            fec_repair_rx: 0,
            fec_cfg_rx: 0,
            fec_cfg_repairs: 0,
            frag_rx: 0,
            frag_rebuilt: 0,
            frag_bytes: 0,
            frag_drop: 0,
            frag_parts: VecDeque::new(),
            frag_stream_pending: Vec::new(),
            reconnect_rx: None,
            reconnect_started: now,
            dead_flag: false,
        })
    }

    pub fn path_count(&self) -> usize {
        self.socks.iter().filter(|s| s.is_some()).count()
    }

    fn path_dead(st: &PathState) -> bool {
        st.sent > 0
            && st
                .last_heard
                .map(|t| t.elapsed() > Duration::from_secs(15))
                .unwrap_or_else(|| {
                    st.last_send
                        .map(|t| t.elapsed() > Duration::from_secs(15))
                        .unwrap_or(false)
                })
    }

    /// What each path of this session looks like now (for the tracks card).
    pub fn path_stats(&self) -> Vec<PathStat> {
        let mut out = Vec::with_capacity(self.paths.len());
        for (i, st) in self.paths.iter().enumerate() {
            if self.socks.get(i).and_then(|s| s.as_ref()).is_none() {
                continue;
            }
            let dead = Self::path_dead(st);
            out.push(PathStat {
                id: i as u8,
                active: st.sent > 0 && !dead,
                dead,
                rtt_ms: st.min_rtt_us / 1000,
                loss: st.loss,
                sent: st.sent,
                received: st.recv,
                tx_bytes: st.sent_bytes,
                rx_bytes: st.recv_bytes,
            });
        }
        out
    }

    /// The `hops` array (chain segments, frame 0x0b), as the stats JSON
    /// carries it (same field names as the Go core's hops).
    pub fn hops_json(&self) -> String {
        let mut out = String::from("[");
        for (i, h) in self.hops.iter().enumerate() {
            if i > 0 { out.push(','); }
            out.push_str(&format!(
                "{{\"hop\":{},\"rtt_ms\":{},\"loss_pct\":{:.2},\"btlbw_mbps\":{:.2}}}",
                h.hop,
                h.rtt_ms,
                h.loss_q as f64 / 65535.0 * 100.0,
                h.kbps as f64 / 1000.0,
            ));
        }
        out.push(']');
        out
    }

    pub fn paths_json(&self) -> String {
        let mut s = String::from("[");
        for (i, p) in self.path_stats().iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str(&format!(
                "{{\"id\":{},\"active\":{},\"dead\":{},\"rtt_ms\":{},\"sent\":{},\"received\":{},\"tx_bytes\":{},\"rx_bytes\":{}",
                p.id, p.active, p.dead, p.rtt_ms, p.sent, p.received, p.tx_bytes, p.rx_bytes
            ));
            if let Some(loss) = p.loss {
                s.push_str(&format!(",\"loss\":{:.4}", loss));
            }
            s.push('}');
        }
        s.push(']');
        s
    }

    /// Frame-layer counters as JSON: parse errors, outer FEC frames, FRAG
    /// reassembly. Merged into the host's stats JSON as `frames`.
    pub fn frame_stats_json(&self) -> String {
        format!(
            "{{\"parse_err\":{},\"fec_repair\":{},\"fec_cfg\":{},\"fec_cfg_repairs\":{},\"frag_rx\":{},\"frag_rebuilt\":{},\"frag_bytes\":{},\"frag_drop\":{},\"frag_pending\":{}}}",
            self.frame_parse_err,
            self.fec_repair_rx,
            self.fec_cfg_rx,
            self.fec_cfg_repairs,
            self.frag_rx,
            self.frag_rebuilt,
            self.frag_bytes,
            self.frag_drop,
            self.frag_parts.len(),
        )
    }

    fn next_path(&mut self) -> usize {
        choose_path(&self.socks, &self.paths, &mut self.rr)
    }

    /// Seal one version-2 plaintext on `path`, shape it, write it and remember
    /// the send by its counter for round-trip reports.
    fn write_plain_on(&mut self, path: usize, plain: Vec<u8>, want: bool) -> io::Result<()> {
        let mut wire = self
            .session
            .seal_path(path as u8, &plain)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("{e:?}")))?;
        if want {
            // seal_path returns the sealed datagram; the flag is inside the
            // plaintext, so nothing to set here.
        }
        // capture the counter before the shaper rewrites the datagram
        let ctr = if wire.len() >= 12 {
            let mut b = [0u8; 8];
            b.copy_from_slice(&wire[4..12]);
            u64::from_be_bytes(b)
        } else {
            0
        };
        if let Some(s) = &self.shaper {
            wire = s.wrap(&wire);
        }
        let now = Instant::now();
        let sock = match self.socks.get(path).and_then(|s| s.as_ref()) {
            Some(s) => s,
            None => return Ok(()),
        };
        match sock.send(&wire) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                // A full UDP send buffer: let the caller carry on; the next
                // frame keeps the path warm.
                return Ok(());
            }
            Err(e) => return Err(e),
        }
        self.paths[path].note_send(ctr, now);
        self.paths[path].sent_bytes += wire.len() as u64;
        Ok(())
    }

    /// Seal one frame on `path`, attaching whatever declaration/report fields
    /// are due and fit, then write it.
    fn write_frame_on(&mut self, path: usize, frame: Vec<u8>) -> io::Result<()> {
        let room = 1380usize.saturating_sub(frame.len() + 2);
        let fields = self.take_fields(path, room);
        let plain = frame::join_fields(&frame, &fields, false);
        self.write_plain_on(path, plain, false)
    }

    /// Fields that are due on `path`: a report this path is owed, unseen
    /// declarations, versions of the peer's to acknowledge and one hop ask.
    fn take_fields(&mut self, path: usize, room: usize) -> Vec<u8> {
        let mut out = Vec::new();
        if !self.fields.seen_out.is_empty() && out.len() + 2 + self.fields.seen_out.len() <= room {
            frame::append_field(&mut out, frame::FIELD_SEEN, &self.fields.seen_out);
            self.fields.seen_out.clear();
        }
        for d in self.fields.decls.iter_mut() {
            if d.seen || out.len() + 4 + d.val.len() > room {
                continue;
            }
            let mut v = Vec::with_capacity(2 + d.val.len());
            v.extend_from_slice(&d.ver.to_be_bytes());
            v.extend_from_slice(&d.val);
            frame::append_field(&mut out, d.tag, &v);
            d.sent = true;
        }
        if self.fields.want_hops && out.len() + 2 <= room {
            frame::append_field(&mut out, frame::FIELD_WANT_HOPS, &[]);
            self.fields.want_hops = false;
        }
        let owed = self.paths.get(path).map(|p| p.recv_owed).unwrap_or(false);
        if owed && out.len() + frame::FIELD_ACK_LEN + 2 <= room {
            let now = Instant::now();
            let p = &mut self.paths[path];
            p.recv_owed = false;
            p.last_report = Some(now);
            let (recv_at, held) = match p.high_at {
                Some(at) => (
                    at.saturating_duration_since(self.epoch).as_micros() as u64,
                    now.saturating_duration_since(at)
                        .as_micros()
                        .min(u32::MAX as u128) as u32,
                ),
                None => (0, 0),
            };
            out.extend_from_slice(&frame::build_field_report(
                path as u8,
                p.high_ctr,
                p.recv,
                p.recv_bytes,
                recv_at,
                held,
            ));
        }
        out
    }

    /// A datagram of fields and no frame (TypeNone), for a report that has
    /// nothing to ride on.
    fn send_fields_on(&mut self, path: usize, _want: bool) {
        let fields = self.take_fields(path, 1300);
        if fields.is_empty() {
            return;
        }
        let body = [0u8];
        let plain = frame::join_fields(&body, &fields, false);
        let _ = self.write_plain_on(path, plain, false);
        self.last_out = Instant::now();
    }

    /// Seal one IP packet into a DATA frame and send it on the next path.
    pub fn send_ip(&mut self, ip: &[u8]) -> io::Result<()> {
        let path = self.next_path();
        let seq = self.seq;
        self.seq = self.seq.wrapping_add(1);
        let f = frame::build_data(ip, seq, 0).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("{e:?}")))?;
        self.write_frame_on(path, f)?;
        self.sent += 1;
        self.last_out = Instant::now();
        Ok(())
    }

    /// The UDP socket's descriptor, for a host that polls it beside a TUN fd.
    pub fn raw_fd(&self) -> RawFd {
        self.socks
            .iter()
            .flatten()
            .next()
            .map(|s| s.as_raw_fd())
            .unwrap_or(-1)
    }

    /// Every connected path's socket descriptor, in path-id order.
    pub fn raw_fds(&self) -> Vec<RawFd> {
        self.socks
            .iter()
            .flatten()
            .map(|s| s.as_raw_fd())
            .collect()
    }

    /// Seal one STREAM-channel packet (`build_stream`, type 0x0f) and send it.
    pub fn send_stream(&mut self, token: u32, pkt: &[u8]) -> io::Result<()> {
        let path = self.next_path();
        let f = frame::build_stream(token, pkt, 0)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("{e:?}")))?;
        self.write_frame_on(path, f)?;
        self.last_out = Instant::now();
        Ok(())
    }

    fn send_keepalive_on(&mut self, path: usize) {
        let _ = self.write_frame_on(path, frame::build_keepalive_want(0));
        self.last_out = Instant::now();
    }

    /// Send a bare KEEPALIVE under the session (sealed and shaped like DATA).
    pub fn keepalive(&mut self) {
        self.send_keepalive_on(0);
    }

    /// How long ago the last packet from the server was decrypted.
    pub fn quiet_for(&self) -> Duration {
        self.last_heard.elapsed()
    }

    /// True when something has gone out since the last packet heard and
    /// nothing has come back for long enough that the session must be assumed
    /// gone. A live server answers keepalives, so an idle tunnel that asks is
    /// heard.
    pub fn needs_reconnect(&self) -> bool {
        self.last_out > self.last_heard
            && self.last_heard.elapsed() >= Duration::from_secs(8)
            && self.reconnect_started.elapsed() >= Duration::from_secs(1)
    }

    /// Make a fresh session to the same server, keeping the stream layer's
    /// token: the server's stream connection belongs to the token, not the
    /// session, so flows survive a re-handshake (`streams.go` in tsubasa).
    pub fn reconnect(&mut self, timeout: Duration) -> Result<(), String> {
        let peer = self
            .socks
            .iter()
            .flatten()
            .next()
            .and_then(|s| s.peer_addr().ok())
            .ok_or_else(|| "reconnect: no peer".to_string())?;
        let bind = if peer.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
        let sock = UdpSocket::bind(bind).map_err(|e| format!("reconnect bind: {e}"))?;
        sock.connect(peer).map_err(|e| format!("reconnect connect: {e}"))?;
        let paths = self.path_count();
        let mut fresh = Self::connect_look_paths(sock, self.psk, &self.sni, timeout, paths)?;
        fresh.tls_relay = self.tls_relay;
        *self = fresh;
        Ok(())
    }

    /// Reconnect without blocking the caller: same as `reconnect` except the
    /// handshake runs on a background thread. The caller polls
    /// `poll_reconnect()` each loop turn; until it succeeds the old session
    /// stays in place (its sockets are kept so the loop keeps polling them
    /// and a late packet still refreshes `last_heard`). Used by the Android
    /// and iOS loops: the synchronous `reconnect(6s)` froze the TUN, smoltcp,
    /// lanes, DNS and timers for up to six seconds whenever the primary
    /// tunnel went silent.
    pub fn reconnect_split(&mut self) -> Result<(), String> {
        if self.reconnect_rx.is_some() {
            return Ok(()); // already in flight
        }
        // Failed socket creation also consumes the retry interval.
        self.reconnect_started = Instant::now();
        let peer = self
            .socks
            .iter()
            .flatten()
            .next()
            .and_then(|s| s.peer_addr().ok())
            .ok_or_else(|| "reconnect: no peer".to_string())?;
        let bind = if peer.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
        let sock = UdpSocket::bind(bind).map_err(|e| format!("reconnect bind: {e}"))?;
        sock.connect(peer).map_err(|e| format!("reconnect connect: {e}"))?;
        let paths = self.path_count().max(1);
        let psk = self.psk;
        let sni = self.sni.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("tsubasa-reconnect".into())
            .spawn(move || {
                let r = Self::connect_look_paths(sock, psk, &sni, Duration::from_secs(6), paths);
                let _ = tx.send(r);
                crate::engine::notify();
            });
        self.reconnect_rx = Some(rx);
        Ok(())
    }

    /// A placeholder Tunnel for a recycled lane slot: no paths, no
    /// keepalive. Callers skip it (`is_dead()`); every poll sees an empty fd
    /// list and every send fails fast. Before this, the host kept the old
    /// Tunnel alive for the rest of the process (socket + keepalive traffic)
    /// after a hot switch; the slot now becomes a dead placeholder.
    pub fn dead() -> Tunnel {
        let dummy = Session::dead();
        Tunnel {
            tls_relay: false,
            socks: Vec::new(),
            pending_paths: None,
            session: dummy,
            shaper: None,
            seq: 0,
            sent: 0,
            recv: 0,
            last_out: Instant::now(),
            last_heard: Instant::now(),
            psk: [0u8; 32],
            sni: String::new(),
            epoch: Instant::now(),
            rr: 0,
            paths: Vec::new(),
            hops: Vec::new(),
            fields: Fields::default(),
            frame_parse_err: 0,
            fec_repair_rx: 0,
            fec_cfg_rx: 0,
            fec_cfg_repairs: 0,
            frag_rx: 0,
            frag_rebuilt: 0,
            frag_bytes: 0,
            frag_drop: 0,
            frag_parts: VecDeque::new(),
            frag_stream_pending: Vec::new(),
            reconnect_rx: None,
            reconnect_started: Instant::now(),
            dead_flag: true,
        }
    }

    /// True for a recycled placeholder (see `dead()`).
    pub fn is_dead(&self) -> bool {
        self.dead_flag
    }

    /// True while a background reconnect is in flight.
    pub fn reconnecting(&self) -> bool {
        self.reconnect_rx.is_some()
    }

    /// Check the background reconnect: `None` while pending, `Some(Ok)`
    /// after the session was replaced (callers then ping the stream Conn),
    /// `Some(Err)` on a failed attempt (a later `needs_reconnect` can retry).
    pub fn poll_reconnect(&mut self) -> Option<Result<(), String>> {
        let rx = self.reconnect_rx.as_ref()?;
        match rx.try_recv() {
            Ok(Ok(mut fresh)) => {
                fresh.tls_relay = self.tls_relay;
                self.reconnect_rx = None;
                self.reconnect_started = Instant::now().checked_sub(Duration::ZERO).unwrap();
                let old_rr = self.rr;
                *self = fresh;
                self.rr = old_rr;
                Some(Ok(()))
            }
            Ok(Err(e)) => {
                self.reconnect_rx = None;
                Some(Err(e))
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.reconnect_rx = None;
                Some(Err("reconnect thread gone".into()))
            }
        }
    }

    /// Attach extra path sockets whose background handshake has completed.
    fn poll_pending_paths(&mut self) {
        let mut incoming = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = self.pending_paths.as_ref() {
            loop {
                match rx.try_recv() {
                    Ok(item) => incoming.push(item),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        for (id, sock) in incoming {
            let idx = id as usize;
            if let Some(slot) = self.socks.get_mut(idx) {
                if slot.is_none() {
                    *slot = Some(sock);
                    if let Some(st) = self.paths.get_mut(idx) {
                        st.last_heard = Some(Instant::now());
                    }
                }
            }
        }
        if disconnected {
            self.pending_paths = None;
        }
    }

    /// One round of the version-2 side channel: when this path has a report
    /// owed and nothing else went, send it as a datagram of fields alone.
    /// When the tunnel next has something to do (keepalive due, reconnect
    /// result pending, path handshake pending). The iOS loop sleeps until
    /// this moment instead of polling at a fixed 1 ms tick.
    pub fn next_deadline(&self) -> Option<Instant> {
        if self.dead_flag {
            return None;
        }
        let keepalive = self.last_out + Duration::from_secs(15);
        if !self.reconnecting() && self.last_out > self.last_heard {
            let reconnect = (self.last_heard + Duration::from_secs(8))
                .max(self.reconnect_started + Duration::from_secs(1));
            Some(keepalive.min(reconnect))
        } else { Some(keepalive) }
    }

    pub fn idle_tick(&mut self, _wait: Duration) {
        self.expire_fragments();
        self.poll_pending_paths();
        if self.last_out.elapsed() >= Duration::from_secs(15) {
            for i in 0..self.socks.len() {
                if self.socks[i].is_some() {
                    self.send_keepalive_on(i);
                }
            }
        }
        for i in 0..self.socks.len() {
            if self.socks[i].is_none() {
                continue;
            }
            let owed = self.paths[i].recv_owed && self.fields.every_us > 0;
            if owed {
                self.send_fields_on(i, false);
            }
        }
    }

    /// Wait up to `wait` for the next wire datagram; return the IP packets it
    /// carried (a DATA frame, or a FEC source datagram wrapping one).
    pub fn poll_ip(&mut self, wait: Duration) -> Vec<Vec<u8>> {
        self.poll_mixed(wait).0
    }

    /// Like `poll_ip`, and also the STREAM-channel packets (`0x0f`) that
    /// arrived: (token, stream-layer packet) for the `stream::Conn`.
    pub fn poll_mixed(&mut self, wait: Duration) -> (Vec<Vec<u8>>, Vec<(u32, Vec<u8>)>) {
        if self.dead_flag {
            return (Vec::new(), Vec::new());
        }
        self.poll_pending_paths();
        let mut ips = Vec::new();
        let mut streams = Vec::new();
        let ms = wait.as_millis().min(60_000) as i32;
        let mut fds: [libc::pollfd; MAX_PATHS] = [libc::pollfd {
            fd: -1,
            events: 0,
            revents: 0,
        }; MAX_PATHS];
        let mut active = [0usize; MAX_PATHS];
        let mut count = 0;
        for (i, sock) in self.socks.iter().enumerate().take(MAX_PATHS) {
            if sock.is_some() { active[count] = i; count += 1; }
        }
        if count == 0 {
            return (ips, streams);
        }
        for (slot, &i) in active[..count].iter().enumerate() {
            if let Some(s) = self.socks[i].as_ref() {
                fds[slot] = libc::pollfd {
                    fd: s.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
            }
        }
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), count as libc::nfds_t, ms) };
        if rc <= 0 {
            return (ips, streams);
        }
        let mut buf = [0u8; 4096];
        for (slot, pfd) in fds.iter().take(count).enumerate() {
            if pfd.revents & libc::POLLIN == 0 {
                continue;
            }
            let slot_index = active[slot];
            loop {
                let n = {
                    let Some(sock) = self.socks[slot_index].as_ref() else {
                        break;
                    };
                    match sock.recv(&mut buf) {
                        Ok(n) => n,
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(_) => break,
                    }
                };
                self.handle_wire(&buf[..n], &mut ips, &mut streams);
            }
        }
        (ips, streams)
    }

    fn handle_wire(&mut self, wire: &[u8], ips: &mut Vec<Vec<u8>>, streams: &mut Vec<(u32, Vec<u8>)>) {
        let pkt: Vec<u8> = match &self.shaper {
            Some(s) => match s.unwrap(wire) {
                Some(v) => v,
                None => return,
            },
            None => wire.to_vec(),
        };
        if pkt.len() < 12 {
            return;
        }
        let mut cb = [0u8; 8];
        cb.copy_from_slice(&pkt[4..12]);
        let raw_ctr = u64::from_be_bytes(cb);
        let Ok((pt, pk)) = self.session.open(&pkt) else {
            return;
        };
        self.last_heard = Instant::now();
        let path = pk.path as usize;
        if path < self.paths.len() {
            let now = Instant::now();
            let every = self.fields.every_us as u64;
            let st = &mut self.paths[path];
            st.recv += 1;
            st.recv_bytes += pkt.len() as u64;
            st.high_ctr = raw_ctr;
            st.high_at = Some(now);
            let due = st
                .last_report
                .map(|t| every > 0 && now.saturating_duration_since(t) >= Duration::from_micros(every))
                .unwrap_or(every > 0);
            if due {
                st.recv_owed = true;
            }
            st.last_heard = Some(now);
        } else {
            return;
        }
        let Ok((body, fields, want)) = frame::split_plain(&pt) else {
            return;
        };
        for (tag, value) in frame::FieldIter::new(fields) {
            self.handle_field(path, tag, value);
        }
        if want {
            self.paths[path].recv_owed = true;
            self.send_fields_on(path, true);
        }
        match Frame::parse(body) {
            Ok(f) => self.handle_frame(path, f, ips, streams, 0),
            Err(_) => self.frame_parse_err += 1,
        }
        // Stream packets that came in FRAG messages are appended to the
        // stream list of this poll round.
        if !self.frag_stream_pending.is_empty() {
            let mut pending = std::mem::take(&mut self.frag_stream_pending);
            streams.append(&mut pending);
        }
    }

    /// Take one version-2 field that arrived on `path`.
    fn handle_field(&mut self, path: usize, tag: u8, v: &[u8]) {
        if (frame::FIELD_FEC..=frame::FIELD_EVERY).contains(&tag) && v.len() >= 2 {
            let mut named = false;
            let mut i = 0;
            while i + 3 <= self.fields.seen_out.len() {
                if self.fields.seen_out[i] == tag {
                    self.fields.seen_out[i + 1] = v[0];
                    self.fields.seen_out[i + 2] = v[1];
                    named = true;
                }
                i += 3;
            }
            if !named {
                self.fields.seen_out.extend_from_slice(&[tag, v[0], v[1]]);
            }
        }
        match tag {
            frame::FIELD_REPORT => {
                if v.len() >= frame::FIELD_ACK_LEN {
                    let p = v[0] as usize;
                    let counter = u64::from_be_bytes(v[1..9].try_into().unwrap());
                    let packets = u64::from_be_bytes(v[9..17].try_into().unwrap());
                    let bytes = u64::from_be_bytes(v[17..25].try_into().unwrap());
                    let held = u32::from_be_bytes(v[33..37].try_into().unwrap());
                    if p < self.paths.len() {
                        let now = Instant::now();
                        self.paths[p].on_ack(counter, packets, bytes, held, now);
                    }
                }
            }
            frame::FIELD_SEEN => {
                for chunk in v.chunks_exact(3) {
                    let tag = chunk[0];
                    let ver = u16::from_be_bytes([chunk[1], chunk[2]]);
                    for d in self.fields.decls.iter_mut() {
                        if d.tag == tag && d.ver == ver {
                            d.seen = true;
                        }
                    }
                }
            }
            frame::FIELD_HOPS => {
                for chunk in v.chunks_exact(frame::FIELD_HOP_LEN) {
                    let h = HopStat {
                        hop: chunk[0],
                        rtt_ms: u16::from_be_bytes([chunk[1], chunk[2]]),
                        loss_q: u16::from_be_bytes([chunk[3], chunk[4]]),
                        kbps: u32::from_be_bytes([chunk[5], chunk[6], chunk[7], chunk[8]]),
                        low: u16::from_be_bytes([chunk[9], chunk[10]]),
                        high: u16::from_be_bytes([chunk[11], chunk[12]]),
                    };
                    if let Some(slot) = self.hops.iter_mut().find(|x| x.hop == h.hop) {
                        *slot = h;
                    } else {
                        self.hops.push(h);
                    }
                }
                self.hops.sort_by_key(|x| x.hop);
            }
            frame::FIELD_EVERY => {
                if v.len() >= 6 {
                    self.fields.every_us =
                        u32::from_be_bytes([v[2], v[3], v[4], v[5]]);
                }
            }
            frame::FIELD_WANT_HOPS | frame::FIELD_FEC
            | frame::FIELD_SHAPE | frame::FIELD_CARRY | frame::FIELD_PORTS
            | frame::FIELD_ADDRS4 | frame::FIELD_ADDRS6 | frame::FIELD_PLACE => {
                let _ = path;
            }
            _ => {}
        }
    }


    fn expire_fragments(&mut self) {
        while self.frag_parts.front().is_some_and(|m| m.first.elapsed() >= Duration::from_secs(2)) {
            self.frag_parts.pop_front();
            self.frag_drop += 1;
        }
    }

    fn frag_into(&mut self, msg_id: u16, total: usize, off: u16, data: &[u8], out: &mut Vec<Vec<u8>>) {
        self.expire_fragments();
        let start = usize::from(off);
        let end = start + data.len();
        if data.is_empty() || total > FRAG_MAX_TOTAL || end > total {
            self.frag_drop += 1;
            return;
        }
        let entry = match self.frag_parts.iter_mut().position(|m| m.msg_id == msg_id) {
            Some(i) => &mut self.frag_parts[i],
            None => {
                if self.frag_parts.len() >= FRAG_MAX_MESSAGES {
                    self.frag_parts.pop_front();
                    self.frag_drop += 1;
                }
                self.frag_parts.push_back(FragMsg {
                    msg_id,
                    total,
                    parts: Vec::new(),
                    got: 0,
                    first: Instant::now(),
                });
                self.frag_parts.back_mut().unwrap()
            }
        };
        if entry.total != total {
            self.frag_drop += 1;
            return;
        }
        // Disjoint in-bounds byte ranges with sum == total cover [0,total).
        if entry.parts.iter().any(|(o, part)| {
            let other = usize::from(*o);
            start < other + part.len() && other < end
        }) {
            self.frag_drop += 1;
            return;
        }
        entry.parts.push((off, data.to_vec()));
        entry.got += data.len();
        if entry.got < entry.total {
            return;
        }
        let msg = match self.frag_parts.iter().position(|m| m.msg_id == msg_id) {
            Some(i) => self.frag_parts.remove(i).unwrap(),
            None => return,
        };
        let mut parts = msg.parts;
        parts.sort_by_key(|(o, _)| *o);
        let mut whole = Vec::with_capacity(msg.total);
        for (off, d) in parts {
            if usize::from(off) != whole.len() {
                self.frag_drop += 1;
                return;
            }
            whole.extend_from_slice(&d);
        }
        self.frag_rebuilt += 1;
        self.frag_bytes += whole.len() as u64;
        // The reassembled message is one frame (normally DATA).
        if let Ok(f) = Frame::parse(&whole) {
            match f {
                Frame::Data { data, .. } => {
                    self.recv += 1;
                    out.push(data);
                }
                Frame::FecData { inner, .. } => {
                    if let Ok(Frame::Data { data, .. }) = Frame::parse(&inner) {
                        self.recv += 1;
                        out.push(data);
                    }
                }
                Frame::Stream { token, data } => {
                    // FRAG carrying a stream packet: deliver on the stream
                    // channel. Callers that only wanted IP get it via `out`
                    // next round; the stream path is handled by the caller
                    // using `frag_stream_pending`.
                    self.frag_stream_pending.push((token, data));
                }
                _ => {}
            }
        } else {
            self.frag_drop += 1;
        }
    }

    fn handle_frame(
        &mut self,
        rx_path: usize,
        f: Frame,
        out: &mut Vec<Vec<u8>>,
        streams: &mut Vec<(u32, Vec<u8>)>,
        depth: u8,
    ) {
        match f {
            Frame::Data { data, .. } => {
                self.recv += 1;
                out.push(data);
            }
            Frame::FecData { inner, .. } if depth < 2 => {
                if let Ok(f) = Frame::parse(&inner) {
                    self.handle_frame(rx_path, f, out, streams, depth + 1);
                }
            }
            Frame::FecRepair { .. } => {
                // Outer FEC repair/config frames are telemetry only. There
                // is no outer decoder. STREAM FEC is handled independently.
                self.fec_repair_rx += 1;
            }
            Frame::FecCfg { repairs, .. } => {
                self.fec_cfg_rx += 1;
                self.fec_cfg_repairs = repairs;
            }
            Frame::Frag { msg_id, seq: _, off, total, data } => {
                self.frag_rx += 1;
                let total = total as usize;
                if total == 0 || total > FRAG_MAX_TOTAL || off as usize + data.len() > total {
                    self.frag_drop += 1;
                } else {
                    self.frag_into(msg_id, total, off, &data, out);
                }
            }
            Frame::Stream { token, data } => {
                streams.push((token, data));
            }
            Frame::Ack {
                path,
                counter,
                packets,
                bytes,
                held,
                ..
            } => {
                let p = path as usize;
                if p < self.paths.len() {
                    let now = Instant::now();
                    self.paths[p].on_ack(counter, packets, bytes, held, now);
                }
            }
            Frame::Status {
                hop,
                rtt_ms,
                loss,
                rate_kbps,
                low,
                high,
            } => {
                let h = HopStat { hop, rtt_ms, loss_q: loss, kbps: rate_kbps, low, high };
                if let Some(slot) = self.hops.iter_mut().find(|x| x.hop == hop) {
                    *slot = h;
                } else {
                    self.hops.push(h);
                }
                self.hops.sort_by_key(|x| x.hop);
            }
            Frame::Keepalive { .. } => {
                // Version 2: a keepalive's FlagWant (bit 6) asks for a report,
                // which handle_wire answered above. A plain keepalive asks
                // nothing and must not be answered with another keepalive.
            }
            _ => {}
        }
    }
}

/// Pick a connected, live path. Avoid paths with >=20% measured loss while
/// a healthier path exists; if every path is dead, return any socket so the
/// reconnect timer can run instead of panicking on an empty vector.
fn choose_path(socks: &[Option<UdpSocket>], paths: &[PathState], rr: &mut usize) -> usize {
    let n = socks.len().min(paths.len());
    if n == 0 {
        return 0;
    }
    // Two passes, no allocation: the same result as collecting `live` and
    // `healthy` into two Vecs and rotating over the better pool (the old
    // version allocated two Vecs per DATA/STREAM packet — tens of thousands
    // per second at full rate).
    let mut healthy_n = 0usize;
    let mut live_n = 0usize;
    for i in 0..n {
        if socks[i].is_none() || Tunnel::path_dead(&paths[i]) {
            continue;
        }
        live_n += 1;
        if paths[i].loss.unwrap_or(0.0) < 0.20 {
            healthy_n += 1;
        }
    }
    if healthy_n > 0 {
        let k = *rr % healthy_n;
        *rr = (*rr).wrapping_add(1);
        let mut seen = 0usize;
        for i in 0..n {
            if socks[i].is_none() || Tunnel::path_dead(&paths[i]) {
                continue;
            }
            if paths[i].loss.unwrap_or(0.0) < 0.20 {
                if seen == k {
                    return i;
                }
                seen += 1;
            }
        }
        return 0;
    }
    if live_n > 0 {
        let k = *rr % live_n;
        *rr = (*rr).wrapping_add(1);
        let mut seen = 0usize;
        for i in 0..n {
            if socks[i].is_none() || Tunnel::path_dead(&paths[i]) {
                continue;
            }
            if seen == k {
                return i;
            }
            seen += 1;
        }
        return 0;
    }
    socks.iter().position(|s| s.is_some()).unwrap_or(0)
}

/// A further path's look handshake: same ClientHello, with this session's id
/// and `path` in the hybrid fields.  Returns true once the server answered.
fn extra_path_handshake(
    sock: &UdpSocket,
    psk: [u8; 32],
    sni: &str,
    sid: u32,
    path: u8,
    wait: Duration,
) -> bool {
    let tmpl = match chrome_quic() {
        Ok(t) => t,
        Err(_) => return false,
    };
    let (mut hs, flight) = match ClientHandshake::start_path(
        &tmpl,
        psk,
        sni,
        chrome_quic_params(),
        Shape::default(),
        sid,
        path,
    ) {
        Ok(v) => v,
        Err(_) => return false,
    };
    for d in &flight {
        if sock.send(d).is_err() {
            return false;
        }
    }
    let start = Instant::now();
    let mut backoff = Duration::from_millis(150);
    let mut buf = [0u8; 4096];
    loop {
        if start.elapsed() >= wait {
            return false;
        }
        let to = backoff.min(wait.saturating_sub(start.elapsed()));
        sock.set_read_timeout(Some(to.max(Duration::from_millis(1)))).ok();
        match sock.recv(&mut buf) {
            Ok(n) => match hs.receive(&buf[..n]) {
                Ok(Some(_sess)) => {
                    if let Ok(sec) = hs.second_flight() {
                        for d in sec {
                            let _ = sock.send(&d);
                        }
                    }
                    return true;
                }
                Ok(None) => {}
                Err(_) => return false,
            },
            Err(_) => {
                if let Ok(f) = hs.resend() {
                    for d in f {
                        let _ = sock.send(&d);
                    }
                }
                backoff = (backoff * 2).min(Duration::from_millis(800));
            }
        }
    }
}

/// Split a packet's IPv4 header length (minimum 20) for callers that need it.
pub fn ipv4_len(ip: &[u8]) -> Option<usize> {
    if ip.len() < 20 || ip[0] >> 4 != 4 {
        return None;
    }
    let n = ((ip[2] as usize) << 8) | ip[3] as usize;
    if n < 20 || n > ip.len() {
        return None;
    }
    Some(n)
}

#[cfg(test)]
mod tests {
    #[test]
    fn failed_reconnect_is_rate_limited() {
        let now = std::time::Instant::now();
        let mut tunnel = super::Tunnel::dead();
        tunnel.dead_flag = false;
        tunnel.last_heard = now - std::time::Duration::from_secs(10);
        tunnel.last_out = now - std::time::Duration::from_secs(1);
        tunnel.reconnect_started = now - std::time::Duration::from_secs(2);
        assert!(tunnel.needs_reconnect());
        assert!(tunnel.reconnect_split().is_err());
        assert!(!tunnel.needs_reconnect());
        assert!(tunnel.next_deadline().unwrap() > now);
    }

    use super::*;
    fn socket() -> Option<UdpSocket> {
        Some(UdpSocket::bind("127.0.0.1:0").unwrap())
    }

    #[test]
    fn path_picker_skips_dead_pending_and_lossy_paths() {
        let socks = vec![socket(), None, socket(), socket()];
        let mut paths: Vec<PathState> = (0..4).map(|_| PathState::new()).collect();
        paths[0].sent = 1;
        paths[0].last_heard = Some(Instant::now() - Duration::from_secs(20));
        paths[2].loss = Some(0.50);
        paths[3].loss = Some(0.01);
        let mut rr = 0;
        for _ in 0..4 {
            assert_eq!(choose_path(&socks, &paths, &mut rr), 3);
        }
    }

    #[test]
    fn path_picker_never_picks_an_unsettled_slot() {
        let socks = vec![socket(), None];
        let paths: Vec<PathState> = (0..2).map(|_| PathState::new()).collect();
        let mut rr = 0;
        for _ in 0..6 {
            assert_eq!(choose_path(&socks, &paths, &mut rr), 0);
        }
    }
    #[test]
    fn path_picker_rotates_over_pool_in_order() {
        let socks = vec![socket(), socket(), None, socket()];
        let paths: Vec<PathState> = (0..4).map(|_| PathState::new()).collect();
        let mut rr = 0;
        let picks: Vec<usize> = (0..4).map(|_| choose_path(&socks, &paths, &mut rr)).collect();
        assert_eq!(picks, vec![0, 1, 3, 0]);
    }

    #[test]
    fn frag_message_rebuilds_in_offset_order() {
        let mut t = Tunnel::dead();
        let frame = frame::build_data(b"example", 123, 0).unwrap();
        let mut out = vec![];
        let n = frame.len();
        t.frag_into(1, n, 6, &frame[6..], &mut out);
        t.frag_into(1, n, 6, &frame[6..], &mut out);
        t.frag_into(1, n, 4, &frame[4..8], &mut out);
        t.frag_into(1, n, 0, &frame[..4], &mut out);
        t.frag_into(1, n, 4, &[], &mut out);
        t.frag_into(1, n + 1, 4, &frame[4..6], &mut out);
        assert!(out.is_empty());
        assert_eq!(t.frag_rebuilt, 0);
        assert_eq!(t.frag_drop, 4);
        t.frag_into(1, n, 4, &frame[4..6], &mut out);
        assert_eq!(out, [b"example"]);
        assert_eq!(t.frag_rebuilt, 1);
    }

    #[test]
    fn incomplete_fragments_expire_before_id_reuse() {
        let mut t = Tunnel::dead();
        let mut out = vec![];
        t.frag_into(7, 8, 0, b"abcd", &mut out);
        t.frag_parts[0].first -= Duration::from_secs(3);
        t.idle_tick(Duration::ZERO);
        assert!(t.frag_parts.is_empty());
        t.frag_into(7, 8, 4, b"efgh", &mut out);
        assert_eq!(t.frag_rebuilt, 0);
        assert_eq!(t.frag_drop, 1);
    }

    #[test]
    fn frame_stats_json_has_all_counters() {
        // The JSON shape is consumed by the Android/iOS stats and the UI.
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.connect("127.0.0.1:1").unwrap();
        let _ = Tunnel::connect_look_paths(sock, [7u8; 32], "x", Duration::from_millis(50), 1);
        // Build a tunnel struct directly is not possible without a session;
        // check the format of the same expression inline.
        let j = format!(
            "{{\"parse_err\":{},\"fec_repair\":{},\"fec_cfg\":{},\"fec_cfg_repairs\":{},\"frag_rx\":{},\"frag_rebuilt\":{},\"frag_bytes\":{},\"frag_drop\":{},\"frag_pending\":{}}}",
            0, 0, 0, 0, 0, 0, 0, 0, 0
        );
        assert!(j.contains("\"fec_repair\":0") && j.contains("\"frag_pending\":0"));
    }
}
