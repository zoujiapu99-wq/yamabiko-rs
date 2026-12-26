//! iOS packet-tunnel engine for the Rust core. NetworkExtension owns the
//! adapter; Swift feeds packets through `ym_input` and drains `ym_take`.
//! The tunnel, netstack, streams, lanes and DNS desk are the same
//! tsubasa-core code as Android.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::net::UdpSocket;
use std::os::raw::c_char;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use tsubasa_core::config::parse_lanes;
use tsubasa_core::fetch::{self, FetchDrive};
use tsubasa_core::names;
use tsubasa_core::netstack::{NetStack, RouteCfg};
use tsubasa_core::probe;
use tsubasa_core::rules::RuleSet;
use tsubasa_core::stream::conn::{Config as StreamConfig, Conn};
use tsubasa_core::tunnel::Tunnel;

static WAKE: OnceLock<Option<tsubasa_core::engine::EventWake>> = OnceLock::new();
fn event_wake() -> Option<&'static tsubasa_core::engine::EventWake> {
    WAKE.get_or_init(|| tsubasa_core::engine::EventWake::new().ok()).as_ref()
}
fn wake_engine() { if let Some(wake) = event_wake() { wake.signal(); } }

static STOP: AtomicBool = AtomicBool::new(false);
static ENGINE: OnceLock<Mutex<Option<thread::JoinHandle<()>>>> = OnceLock::new();
/// Serialises `ym_start_ex` (stop old, wait, reset globals, spawn) so two
/// concurrent starts cannot interleave: the old one's thread could clear the
/// stop flag a new engine set, or join a handle while a new one is spawned.
static START_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
/// Node-level FEC switch, set by the Swift/Kotlin host before `ym_start_ex`.
/// Kept as a global so `ym_start_ex`'s C ABI does not grow another parameter
/// (existing Swift callers compiled against Bridging.h keep working).
static FEC_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static READY_SIGNAL: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());
static STATS_REQUESTED: AtomicBool = AtomicBool::new(true);
fn publish_ready(value: i32) {
    let _guard = READY_SIGNAL.0.lock().unwrap_or_else(|e| e.into_inner());
    READY.store(value, Ordering::SeqCst);
    READY_SIGNAL.1.notify_all();
}
static READY: AtomicI32 = AtomicI32::new(0);
static IN_Q: OnceLock<Mutex<VecDeque<Vec<u8>>>> = OnceLock::new();
static IN_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static OUT_Q: OnceLock<Mutex<VecDeque<Vec<u8>>>> = OnceLock::new();
static LOGS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
static STATS: OnceLock<Mutex<String>> = OnceLock::new();
static ERR: OnceLock<Mutex<String>> = OnceLock::new();
static FLOWS_JSON: OnceLock<Mutex<String>> = OnceLock::new();
static DECISIONS_JSON: OnceLock<Mutex<String>> = OnceLock::new();
static HOSTS_JSON: OnceLock<Mutex<String>> = OnceLock::new();
static APPS_JSON: OnceLock<Mutex<String>> = OnceLock::new();
thread_local! {
    static ERR_C: RefCell<CString> = RefCell::new(CString::new("").unwrap());
    static LOGS_C: RefCell<CString> = RefCell::new(CString::new("").unwrap());
    static STATS_C: RefCell<CString> = RefCell::new(CString::new("").unwrap());
    static PROBE_C: RefCell<CString> = RefCell::new(CString::new("").unwrap());
    static DERIVE_C: RefCell<CString> = RefCell::new(CString::new("").unwrap());
    static TRY_C: RefCell<CString> = RefCell::new(CString::new("").unwrap());
    static COUNTRIES_C: RefCell<CString> = RefCell::new(CString::new("").unwrap());
    static DOMESTIC_C: RefCell<CString> = RefCell::new(CString::new("").unwrap());
    static FLOWS_C: RefCell<CString> = RefCell::new(CString::new("").unwrap());
    static DECISIONS_C: RefCell<CString> = RefCell::new(CString::new("").unwrap());
    static HOSTS_C: RefCell<CString> = RefCell::new(CString::new("").unwrap());
    static APPS_C: RefCell<CString> = RefCell::new(CString::new("").unwrap());
    static FETCH_C: RefCell<CString> = RefCell::new(CString::new("").unwrap());
}

/// Hand a string to Swift without a dangling pointer: each thread keeps its
/// own buffer, so the pointer stays valid until that thread asks again.
fn tls_c(key: &'static std::thread::LocalKey<RefCell<CString>>, text: &str) -> *const c_char {
    key.with(|slot| {
        let c = CString::new(text).unwrap_or_else(|_| CString::new("error").unwrap());
        *slot.borrow_mut() = c;
        slot.borrow().as_ptr()
    })
}

fn in_q() -> &'static Mutex<VecDeque<Vec<u8>>> { IN_Q.get_or_init(|| Mutex::new(VecDeque::new())) }
fn out_q() -> &'static Mutex<VecDeque<Vec<u8>>> { OUT_Q.get_or_init(|| Mutex::new(VecDeque::new())) }
fn logs() -> &'static Mutex<Vec<String>> { LOGS.get_or_init(|| Mutex::new(Vec::new())) }
fn stats() -> &'static Mutex<String> { STATS.get_or_init(|| Mutex::new(String::new())) }
fn err() -> &'static Mutex<String> { ERR.get_or_init(|| Mutex::new(String::new())) }
fn flows_json() -> &'static Mutex<String> { FLOWS_JSON.get_or_init(|| Mutex::new(String::new())) }
fn decisions_json() -> &'static Mutex<String> { DECISIONS_JSON.get_or_init(|| Mutex::new(String::new())) }
fn hosts_json() -> &'static Mutex<String> { HOSTS_JSON.get_or_init(|| Mutex::new(String::new())) }
fn apps_json() -> &'static Mutex<String> { APPS_JSON.get_or_init(|| Mutex::new(String::new())) }

fn log(s: &str) {
    if let Ok(mut g) = logs().lock() {
        g.push(s.to_string());
        if g.len() > 400 { let n = g.len() - 400; g.drain(0..n); }
    }
}

fn set_err(s: String) {
    log(&s);
    if let Ok(mut g) = err().lock() { *g = s; }
    publish_ready(-1);
}

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

fn route_domestic(s: &str) -> Option<[u8; 2]> {
    let s = s.trim().to_ascii_lowercase();
    if s.is_empty() || s == "none" { return None; }
    let b = s.as_bytes();
    if b.len() == 2 && b[0].is_ascii_alphabetic() && b[1].is_ascii_alphabetic() {
        return Some([b[0], b[1]]);
    }
    None
}

/// Password is normally Argon2id-derived here. NetworkExtension gives a
/// 15 MB process, which is below Argon2's 64 MiB: the application derives the
/// key and passes `psk:<hex>`. Derive only as a fallback for direct callers.
fn psk_for(password: &[u8]) -> [u8; tsubasa_core::crypto::PSK_SIZE] {
    let mut out = [0u8; tsubasa_core::crypto::PSK_SIZE];
    if password.starts_with(b"psk:") {
        let hex = &password[4..];
        if hex.len() == out.len() * 2 {
            let mut ok = true;
            for i in 0..out.len() {
                let h = |b: u8| -> Option<u8> {
                    match b { b'0'..=b'9' => Some(b - b'0'), b'a'..=b'f' => Some(b - b'a' + 10), b'A'..=b'F' => Some(b - b'A' + 10), _ => None }
                };
                match (h(hex[i * 2]), h(hex[i * 2 + 1])) {
                    (Some(a), Some(b)) => out[i] = (a << 4) | b,
                    _ => { ok = false; break; }
                }
            }
            if ok { return out; }
        }
    }
    tsubasa_core::crypto::derive_psk(password)
}

fn bind_udp_for(server: &str) -> std::io::Result<UdpSocket> {
    let bind = if server.trim_start().starts_with('[') { "[::]:0" } else { "0.0.0.0:0" };
    UdpSocket::bind(bind)
}

/// Expand the app's `@rules-pack` lines before parsing. The app also copies
/// its Documents pack into the shared App Group, where this process can read
/// it; resolving a missing file is logged and leaves the line untouched.
fn collect_rules(rules_text: &str) -> String {
    let mut all = String::with_capacity(rules_text.len());
    for line in rules_text.lines() {
        let trimmed = line.trim();
        if let Some(path) = trimmed.strip_prefix('@') {
            match std::fs::read_to_string(path) {
                Ok(text) => {
                    all.push_str(&text);
                    all.push('\n');
                }
                Err(e) => log(&format!("rules pack {path}: {e}")),
            }
        } else {
            all.push_str(line);
            all.push('\n');
        }
    }
    all
}

fn new_net() -> NetStack {
    // Matches the address given to NetworkExtension: fd09::2/64. The stack
    // handles IPv6 TCP and carries UDP/ICMPv6/extension headers as raw IP.
    NetStack::with_limits([10, 9, 0, 2], Some([0xfd, 0x09, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2]), 128 * 1024, 32)
}

fn run_engine(server: String, password: String, sni: String, rules_text: String,
              paths: usize, domestic: String, lanes_text: String, fallback: String) {
    let psk = psk_for(password.as_bytes());
    let sock = match bind_udp_for(&server) {
        Ok(s) => s,
        Err(e) => { set_err(format!("bind: {e}")); return; }
    };
    if let Err(e) = sock.connect(&server) { set_err(format!("connect: {e}")); return; }
    // Main path + fallback must fit inside Swift's 20 s wait. Extra paths no
    // longer extend this handshake: tunnel.rs attaches them in the background.
    let mut tunnel = match Tunnel::connect_look_paths(sock, psk, &sni, Duration::from_secs(11), paths.max(1)) {
        Ok(t) => t,
        Err(e) => {
            if !fallback.is_empty() {
                log(&format!("handshake: UDP no answer, trying TLS fallback {fallback}"));
                let fs = match UdpSocket::bind("127.0.0.1:0") { Ok(s) => s, Err(fe) => { set_err(format!("fallback bind: {fe}")); return; } };
                if let Err(fe) = fs.connect(&fallback) { set_err(format!("fallback connect: {fe}")); return; }
                match Tunnel::connect_look_paths(fs, psk, &sni, Duration::from_secs(6), paths.max(1)) {
                    Ok(t) => { log("handshake: TLS fallback succeeded"); t.via_tls() }
                    Err(fe) => { set_err(format!("handshake: {e}; TLS fallback: {fe}")); return; }
                }
            } else { set_err(format!("handshake: {e}")); return; }
        }
    };
    log(&format!("tunnel up: session {:08x} paths {}", tunnel.session.id(), tunnel.path_count()));

    // Connect configured lanes concurrently: each waits at most 8 s, but N
    // lanes no longer add N * 8 s to startup.
    let lane_cfgs = parse_lanes(&lanes_text);
    let mut lane_handles = Vec::new();
    for cfg in lane_cfgs {
        let psk_text = cfg.password.clone();
        let name = cfg.name.clone();
        lane_handles.push((name, cfg.fec, std::thread::spawn(move || {
            let lpsk = psk_for(psk_text.as_bytes());
            let sock = bind_udp_for(&cfg.server).ok()?;
            sock.connect(&cfg.server).ok()?;
            Tunnel::connect_look_paths(sock, lpsk, &cfg.sni, Duration::from_secs(8), cfg.paths).ok()
        })));
    }
    let mut lane_tunnels: Vec<Tunnel> = Vec::new();
    let mut lane_map: std::collections::HashMap<String, u8> = std::collections::HashMap::new();
    let mut lane_fec = Vec::new();
    for (name, fec, handle) in lane_handles {
        match handle.join().ok().flatten() {
            Some(t) => {
                let idx = (lane_tunnels.len() + 1) as u8;
                log(&format!("lane {}: tunnel up: session {:08x} paths {}", name, t.session.id(), t.path_count()));
                lane_map.insert(name, idx);
                lane_tunnels.push(t);
                lane_fec.push(fec);
            }
            None => log(&format!("lane {}: handshake failed", name)),
        }
    }

    let all_rules = collect_rules(&rules_text);
    let rule_count = all_rules.lines().count();
    let mut net = new_net();
    net.set_route(RouteCfg { rule_mode: true, domestic: route_domestic(&domestic) });
    let rules = RuleSet::parse_with_lanes(&all_rules, &lane_map);
    net.set_rules(rules.clone());
    net.set_lanes(1 + lane_tunnels.len());
    let rules_base = rules.clone();
    let mut dns_desk = names::DnsDesk::new(rules);
    log(&format!("rules loaded: {} lines, {} parsed", rule_count, rules_base.len()));

    let make_conn = |fec| Conn::new(StreamConfig {
        client: true,
        max_packet: 1200,
        stream_window: 16 << 20,
        conn_window: 64 << 20,
        tail_repair: fec,
        fec,
        keepalive: Some(Duration::from_secs(5)),
        ..StreamConfig::default()
    });
    let mut conns: Vec<Conn> = vec![make_conn(FEC_ON.load(Ordering::SeqCst))];
    for &fec in &lane_fec { conns.push(make_conn(fec)); }
    let mut token: u32 = {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0) | 0xa500_0000
    };
    let mut tokens: Vec<u32> = vec![token];
    for i in 0..lane_tunnels.len() { tokens.push(token.wrapping_add((i + 1) as u32)); }
    let mut fetch_job: Option<FetchDrive> = None;
    let mut reconnects = 0u64;
    let mut wait_fds = Vec::new();
    let mut timers = tsubasa_core::engine::TimerQueue::default();
    tsubasa_core::engine::set_notifier(Arc::new(wake_engine));

    publish_ready(1);
    let mut tun_in = 0u64; let mut tun_out = 0u64; let mut sfx = 0u64; let mut sfrx = 0u64;
    let mut tx_bytes = 0u64; let mut rx_bytes = 0u64;
    let mut sfx_bytes = 0u64; let mut sfrx_bytes = 0u64;
    let mut raw_tx_bytes = 0u64; let mut raw_rx_bytes = 0u64;
    let mut tcp_in = 0u64; let v6_skipped = 0u64;

    while !STOP.load(Ordering::Relaxed) {
        if fetch_job.is_none() {
            if let Ok(mut q) = fetch::QUEUE.lock() {
                if !q.is_empty() {
                    let j = q.remove(0);
                    fetch_job = Some(FetchDrive::new(j, Instant::now()));
                }
            }
        }
        let mut batch = Vec::new();
        if let Ok(mut q) = in_q().lock() {
            let mut popped = 0usize;
            while let Some(p) = q.pop_front() { popped += p.len(); batch.push(p); }
            IN_BYTES.fetch_sub(popped, Ordering::Relaxed);
        }
        let mut did_work = !batch.is_empty();
        let mut outbound: Vec<Vec<u8>> = Vec::new();
        let mut dns_changed = false;

        for p in batch {
            tun_in += 1;
            tx_bytes += p.len() as u64;
            match dns_desk.intercept_async(&p) {
                names::Intercept::Reply(resp) => {
                    tun_out += 1;
                    rx_bytes += resp.len() as u64;
                    raw_rx_bytes += resp.len() as u64;
                    outbound.push(resp);
                }
                names::Intercept::Pending => { did_work = true; }
                names::Intercept::Pass => {
                    if net.input(&p) {
                        tcp_in += 1;
                    } else {
                        raw_tx_bytes += p.len() as u64;
                        if let Err(e) = tunnel.send_ip(&p) { log(&format!("send_ip: {e}")); }
                    }
                }
            }
        }

        for item in dns_desk.poll_async() {
            dns_changed = true;
            did_work = true;
            match item {
                names::DnsPoll::Reply(resp) => {
                    tun_out += 1;
                    rx_bytes += resp.len() as u64;
                    raw_rx_bytes += resp.len() as u64;
                    outbound.push(resp);
                }
                names::DnsPoll::Forward(pkt) => {
                    raw_tx_bytes += pkt.len() as u64;
                    if let Err(e) = tunnel.send_ip(&pkt) { log(&format!("dns fallback send_ip: {e}")); }
                }
            }
        }
        if dns_changed {
            net.set_ip_rules(dns_desk.answer_routes().clone());
        }

        let (ips, streams) = tunnel.poll_mixed(Duration::from_millis(0));
        for ip in ips {
            tun_out += 1;
            rx_bytes += ip.len() as u64;
            raw_rx_bytes += ip.len() as u64;
            did_work = true;
            net.note_udp_in(&ip);
            outbound.push(ip);
        }
        for (t, data) in streams {
            if t == tokens[0] {
                sfrx += 1;
                sfrx_bytes += data.len() as u64;
                conns[0].receive(&data, Instant::now());
            }
        }
        for li in 0..lane_tunnels.len() {
            let (ips, streams) = lane_tunnels[li].poll_mixed(Duration::from_millis(0));
            for ip in ips {
                tun_out += 1;
                rx_bytes += ip.len() as u64;
                raw_rx_bytes += ip.len() as u64;
                did_work = true;
                net.note_udp_in(&ip);
                outbound.push(ip);
            }
            for (t, data) in streams {
                if t == tokens[li + 1] {
                    sfrx += 1;
                    sfrx_bytes += data.len() as u64;
                    conns[li + 1].receive(&data, Instant::now());
                }
            }
        }
        let now = Instant::now();
        for i in 0..conns.len() {
            conns[i].on_timers(now);
            conns[i].send_all(now);
            for p in conns[i].take_out() {
                sfx += 1;
                sfx_bytes += p.len() as u64;
                let sent = if i == 0 { tunnel.send_stream(tokens[0], &p) }
                    else { lane_tunnels[i - 1].send_stream(tokens[i], &p) };
                if let Err(e) = sent { log(&format!("lane {i} send_stream: {e}")); }
            }
        }
        for ip in net.poll(now, &mut conns) {
            tun_out += 1;
            rx_bytes += ip.len() as u64;
            outbound.push(ip);
        }

        // Speed-test / HTTP fetch work rides conns[0] exactly like the
        // Android tunnel loop. The requester blocks on its own thread; this
        // engine thread only advances the state machine each turn.
        let mut fetch_done: Option<String> = None;
        if let Some(f) = fetch_job.as_mut() {
            let now = Instant::now();
            fetch_done = f.step(&mut conns[0], now);
        }
        if fetch_job.is_some() {
            let now = Instant::now();
            conns[0].on_timers(now);
            conns[0].send_all(now);
            for p in conns[0].take_out() {
                sfx += 1;
                sfx_bytes += p.len() as u64;
                if let Err(e) = tunnel.send_stream(tokens[0], &p) {
                    log(&format!("fetch send_stream: {e}"));
                }
            }
        }
        if let Some(json) = fetch_done {
            if let Some(f) = fetch_job.take() {
                f.job.deliver(json);
            }
        }
        if !outbound.is_empty() {
            if let Ok(mut q) = out_q().lock() {
                q.extend(outbound);
                if q.len() > 4096 { let n = q.len() - 4096; q.drain(0..n); }
            }
        }
        if STATS_REQUESTED.swap(false, Ordering::AcqRel) {
            let st = conns[0].stats();
            let loss = if st.loss.is_finite() && st.loss > 0.0 { st.loss } else { 0.0 };
            let bw = if st.bandwidth.is_finite() && st.bandwidth > 0.0 { st.bandwidth } else { 0.0 };
            let cc = match st.mode { "drain" => "drain", "probeBW" => "probeBW", "probeRTT" => "probeRTT", _ => "startup" };
            let paths = tunnel.paths_json();
            let hops = tunnel.hops_json();
            let dns = dns_desk.stats_json();
            let dns_decisions = dns_desk.decisions_json();
            let (peak, backpressure) = net.buffer_stats();
            let look = tunnel.transport();
            let fec = FEC_ON.load(Ordering::Relaxed);
            let slots = tsubasa_core::direct::active();
            let active = lane_tunnels.len() + 1;
            let j = format!(
                "{{\"look\":\"{look}\",\"fec\":{fec},\"diag\":{{\"peak_buf\":{peak},\"backpressure\":{backpressure},\"direct_slots\":{slots},\"reconnects\":{reconnects},\"lanes_active\":{active},\"lanes_retiring\":0}},\"up\":true,\"session\":\"{:08x}\",\"paths\":{paths},\"tun_in\":{tun_in},\"tun_out\":{tun_out},\"v6\":{v6_skipped},\"six_flows\":{},\"tcp_in\":{tcp_in},\"flows\":{},\"sfx\":{sfx},\"sfrx\":{sfrx},\"sent\":{},\"recv\":{},\"tx_bytes\":{tx_bytes},\"rx_bytes\":{rx_bytes},\"sfx_bytes\":{sfx_bytes},\"sfrx_bytes\":{sfrx_bytes},\"raw_tx_bytes\":{raw_tx_bytes},\"raw_rx_bytes\":{raw_rx_bytes},\"rtt_us\":{},\"min_rtt_us\":{},\"loss_pm\":{},\"cwnd\":{},\"sent_pkts\":{},\"delivered\":{},\"lost\":{},\"rebuilt\":{},\"repaired\":{},\"repairs\":{},\"bw\":{},\"cc\":\"{cc}\",\"direct_flows\":{},\"direct_tx\":{},\"direct_rx\":{},\"hops\":{hops},\"dns\":{dns},\"dns_decisions\":{dns_decisions},\"err\":\"\"}}",
                tunnel.session.id(), net.six_flows(), net.flows(),
                tunnel.sent, tunnel.recv,
                st.srtt.as_micros(), st.min_rtt.as_micros(), (loss * 1000.0) as u64,
                st.cwnd, st.sent_packets, st.delivered_bytes,
                st.lost, st.rebuilt, st.repaired, st.repairs, bw as u64,
                net.directs(), net.direct_tx(), net.direct_rx()
            );
            if let Ok(mut g) = stats().lock() { *g = j; }
            if let Ok(mut g) = flows_json().lock() { *g = net.flow_json(); }
            if let Ok(mut g) = decisions_json().lock() { *g = net.decisions_json(); }
            if let Ok(mut g) = hosts_json().lock() { *g = net.hosts_json(); }
            if let Ok(mut g) = apps_json().lock() { *g = net.apps_json(); }
        }
        tunnel.idle_tick(Duration::from_millis(0));
        for (i, t) in lane_tunnels.iter_mut().enumerate() {
            if t.needs_reconnect() && !t.reconnecting() {
                if let Err(error) = t.reconnect_split() { log(&format!("lane reconnect: {error}")); }
            }
            if let Some(result) = t.poll_reconnect() {
                match result {
                    Ok(()) => conns[i + 1].ping(),
                    Err(error) => log(&format!("lane reconnect: {error}")),
                }
            }
            t.idle_tick(Duration::ZERO);
        }
        if tunnel.needs_reconnect() && !tunnel.reconnecting() {
            match tunnel.reconnect_split() {
                Ok(()) => log("reconnect: background handshake started"),
                Err(e) => log(&format!("reconnect: {e}")),
            }
        }
        if tunnel.reconnecting() {
            let quiet = tunnel.quiet_for();
            if let Some(r) = tunnel.poll_reconnect() {
                match r {
                    Ok(()) => {
                        reconnects += 1;
                        log("session reconnected (background)");
                        if quiet > Duration::from_secs(120) {
                            net = new_net();
                            net.set_route(RouteCfg { rule_mode: true, domestic: route_domestic(&domestic) });
                            net.set_rules(rules_base.clone());
                            net.set_lanes(1 + lane_tunnels.len());
                            dns_desk = names::DnsDesk::new(rules_base.clone());
                            token = {
                                use std::time::{SystemTime, UNIX_EPOCH};
                                SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0) | 0xa500_0000
                            };
                            tokens[0] = token;
                            for i in 1..tokens.len() {
                                tokens[i] = token.wrapping_add(i as u32);
                            }
                            for (i, c) in conns.iter_mut().enumerate() { *c = make_conn(if i == 0 { FEC_ON.load(Ordering::SeqCst) } else { lane_fec[i - 1] }); }
                            if let Some(f) = fetch_job.take() {
                                f.job.deliver("{\"ok\":false,\"error\":\"session reset\"}".to_string());
                            }
                            log("stream layer and netstack reset after long silence");
                        }
                        for c in conns.iter_mut() { c.ping(); }
                    }
                    Err(e) => log(&format!("reconnect: {e}")),
                }
            }
        }
        let now = Instant::now();
        timers.clear();
        for c in &mut conns { timers.schedule(c.next_deadline(now)); }
        timers.schedule(tunnel.next_deadline());
        for lane in &lane_tunnels { timers.schedule(lane.next_deadline()); }
        timers.schedule(net.next_deadline(now));
        if let Some(job) = &fetch_job { timers.schedule(Some(job.next_deadline())); }
        // Work can create relay output after the stack pass. Drain it once
        // before blocking; the next quiet pass waits solely on deadlines.
        if did_work { timers.schedule(Some(now)); }
        let Some(wake) = event_wake() else {
            set_err("cannot create engine event socket".into());
            break;
        };
        let sockets = tunnel.raw_fds().into_iter().chain(lane_tunnels.iter().flat_map(Tunnel::raw_fds));
        if let Err(error) = wake.wait(sockets, timers.timeout(now), &mut wait_fds) {
            if error.kind() != std::io::ErrorKind::Interrupted {
                set_err(format!("event wait: {error}")); break;
            }
        }
    }
    log("stopped");
    if let Some(f) = fetch_job.take() {
        f.job.deliver("{\"ok\":false,\"error\":\"tunnel stopped\"}".to_string());
    }
    fetch::fail_queue("tunnel stopped");
    publish_ready(0);
}

/// Set the node-level FEC switch (true = generate stripes, false = off).
#[no_mangle]
pub extern "C" fn ym_set_fec(on: i32) {
    FEC_ON.store(on != 0, Ordering::SeqCst);
}

/// Versioned JSON entry point shared with Android and desktop.
#[no_mangle]
pub extern "C" fn ym_start_json(json: *const c_char) -> i32 {
    let cfg = match tsubasa_core::config::parse_tunnel_config(&cstr(json)) {
        Ok(cfg) => cfg,
        Err(error) => { set_err(error); return -1; }
    };
    let values = [cfg.server, cfg.password, cfg.sni,
        format!("# yamabiko-fec:{}\n{}", cfg.fec, cfg.rules_text),
        cfg.domestic, cfg.lanes_text, cfg.fallback];
    let strings: Result<Vec<_>, _> = values.into_iter().map(CString::new).collect();
    let Ok(s) = strings else { set_err("configuration contains NUL".into()); return -1; };
    ym_start_ex(s[0].as_ptr(), s[1].as_ptr(), s[2].as_ptr(), s[3].as_ptr(),
        cfg.paths as i32, s[4].as_ptr(), s[5].as_ptr(), s[6].as_ptr())
}

#[no_mangle]
pub extern "C" fn ym_start(server: *const c_char, password: *const c_char, sni: *const c_char,
                           rules: *const c_char, paths: i32) -> i32 {
    ym_start_ex(server, password, sni, rules, paths, b"".as_ptr() as *const c_char,
                b"".as_ptr() as *const c_char, b"".as_ptr() as *const c_char)
}

#[no_mangle]
pub extern "C" fn ym_start_ex(server: *const c_char, password: *const c_char, sni: *const c_char,
                              rules: *const c_char, paths: i32, domestic: *const c_char,
                              lanes: *const c_char, fallback: *const c_char) -> i32 {
    // One engine at a time. Hold the start lock across the whole
    // stop/join/reset/spawn sequence: two quick stop+start calls (Swift's
    // queue racing with the extension) could otherwise both join and both
    // spawn, with the newer engine clearing the stop flag the older one set.
    let _guard = START_LOCK.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner());
    STOP.store(true, Ordering::SeqCst);
    wake_engine();
    let slot = ENGINE.get_or_init(|| Mutex::new(None));
    let old = slot.lock().ok().and_then(|mut g| g.take());
    if let Some(h) = old { let _ = h.join(); }
    STOP.store(false, Ordering::SeqCst);
    publish_ready(0);
    if let Ok(mut g) = err().lock() { g.clear(); }
    for slot in [stats(), flows_json(), decisions_json(), hosts_json(), apps_json()] {
        if let Ok(mut g) = slot.lock() { g.clear(); }
    }
    if let Ok(mut q) = in_q().lock() { q.clear(); }
    IN_BYTES.store(0, Ordering::Relaxed);
    if let Ok(mut q) = out_q().lock() { q.clear(); }
    let server = cstr(server); let password = cstr(password); let sni = cstr(sni); let rules_text = cstr(rules);
    // Versioned metadata travels through the existing rules ABI, so older
    // Swift providers also honor Flutter's explicit FEC setting.
    if let Some(value) = rules_text.lines().find_map(|l| l.strip_prefix("# yamabiko-fec:")) {
        FEC_ON.store(value != "false", Ordering::SeqCst);
    }
    let domestic = cstr(domestic); let lanes = cstr(lanes); let fallback = cstr(fallback);
    if server.is_empty() || password.is_empty() {
        set_err("server and password are required".into());
        return -1;
    }
    let paths = paths.max(1) as usize;
    let h = thread::spawn(move || run_engine(server, password, sni, rules_text, paths, domestic, lanes, fallback));
    if let Ok(mut g) = slot.lock() { *g = Some(h); }
    0
}

#[no_mangle]
pub extern "C" fn ym_wait_ready(ms: i32) -> i32 {
    let guard = READY_SIGNAL.0.lock().unwrap_or_else(|e| e.into_inner());
    let _result = READY_SIGNAL.1.wait_timeout_while(guard,
        Duration::from_millis(ms.max(0) as u64), |_| READY.load(Ordering::SeqCst) == 0)
        .unwrap_or_else(|e| e.into_inner());
    READY.load(Ordering::SeqCst)
}

#[no_mangle]
pub extern "C" fn ym_input(ptr: *const u8, len: usize) -> i32 {
    if ptr.is_null() || len == 0 || len > 65535 { return -1; }
    let p = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
    if let Ok(mut q) = in_q().lock() {
        let bytes = IN_BYTES.load(Ordering::Relaxed);
        if q.len() > 4096 || bytes + p.len() > 8 * 1024 * 1024 { return -1; }
        IN_BYTES.fetch_add(p.len(), Ordering::Relaxed);
        q.push_back(p);
        wake_engine();
        0
    } else { -1 }
}

#[no_mangle]
pub extern "C" fn ym_take(buf: *mut u8, cap: usize) -> i32 {
    if buf.is_null() { return -1; }
    let p = match out_q().lock() { Ok(mut q) => q.pop_front(), Err(_) => None };
    match p {
        None => 0,
        Some(p) => {
            if p.len() > cap { return -1; }
            unsafe { std::ptr::copy_nonoverlapping(p.as_ptr(), buf, p.len()); }
            p.len() as i32
        }
    }
}

#[no_mangle]
pub extern "C" fn ym_probe_name(host: *const c_char) -> *const c_char {
    let h = cstr(host);
    let out = names::probe(h.trim());
    tls_c(&PROBE_C, &out)
}

#[no_mangle]
pub extern "C" fn ym_probe(server: *const c_char, password: *const c_char, sni: *const c_char) -> i32 {
    let server = cstr(server);
    let password = cstr(password);
    let sni = cstr(sni);
    if server.is_empty() || password.is_empty() { return -1; }
    let sni = if sni.trim().is_empty() { "www.cloudflare.com".to_string() } else { sni };
    let psk = psk_for(password.as_bytes());
    match probe::look_rtt(&server, psk, &sni, Duration::from_millis(1800)) {
        Some(ms) => ms.min(i32::MAX as u64) as i32,
        None => -1,
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[no_mangle]
pub extern "C" fn ym_try_name(rules: *const c_char, host: *const c_char) -> *const c_char {
    let rules_text = cstr(rules);
    let host = cstr(host).trim().trim_end_matches('.').to_ascii_lowercase();
    let all = collect_rules(&rules_text);
    let set = RuleSet::parse(&all);
    let verdict = match if host.is_empty() { None } else { set.domain(&host) } {
        Some(tsubasa_core::rules::Action::Direct) => "direct",
        Some(tsubasa_core::rules::Action::Tunnel) => "proxy",
        Some(tsubasa_core::rules::Action::Block) => "block",
        _ => "",
    };
    let out = format!("{{\"verdict\":\"{verdict}\"}}");
    tls_c(&TRY_C, &out)
}

/// Rule diagnostics (duplicate / malformed lines) for the rule editor.
#[no_mangle]
pub extern "C" fn ym_rules_diag(rules: *const c_char) -> *const c_char {
    let rules_text = cstr(rules);
    let all = collect_rules(&rules_text);
    let set = RuleSet::diagnose(&all);
    let out = set.diagnostics_json();
    tls_c(&TRY_C, &out)
}

#[no_mangle]
pub extern "C" fn ym_countries() -> *const c_char {
    let codes = tsubasa_core::countries::codes();
    let mut out = String::from("[");
    for (i, code) in codes.iter().enumerate() {
        if i > 0 { out.push(','); }
        out.push('"'); out.push_str(code); out.push('"');
    }
    out.push(']');
    tls_c(&COUNTRIES_C, &out)
}

#[no_mangle]
pub extern "C" fn ym_domestic_info(cc: *const c_char) -> *const c_char {
    let cc = cstr(cc).trim().to_lowercase();
    let normalized = tsubasa_core::countries::normalize(&cc);
    let code = normalized.as_deref().unwrap_or(cc.as_str());
    let count = normalized.as_deref().map(tsubasa_core::countries::count).unwrap_or(0);
    let out = format!("{{\"cc\":\"{}\",\"count\":{count}}}", json_escape(code));
    tls_c(&DOMESTIC_C, &out)
}

#[no_mangle]
pub extern "C" fn ym_flows() -> *const c_char {
    let text = flows_json().lock().map(|g| g.clone()).unwrap_or_default();
    let owned = if text.is_empty() { "[]".to_string() } else { text };
    tls_c(&FLOWS_C, &owned)
}

#[no_mangle]
pub extern "C" fn ym_decisions() -> *const c_char {
    let text = decisions_json().lock().map(|g| g.clone()).unwrap_or_default();
    let owned = if text.is_empty() { "[]".to_string() } else { text };
    tls_c(&DECISIONS_C, &owned)
}

#[no_mangle]
pub extern "C" fn ym_hosts() -> *const c_char {
    let text = hosts_json().lock().map(|g| g.clone()).unwrap_or_default();
    let owned = if text.is_empty() { "[]".to_string() } else { text };
    tls_c(&HOSTS_C, &owned)
}

#[no_mangle]
pub extern "C" fn ym_apps() -> *const c_char {
    let text = apps_json().lock().map(|g| g.clone()).unwrap_or_default();
    let owned = if text.is_empty() { "[]".to_string() } else { text };
    tls_c(&APPS_C, &owned)
}

#[no_mangle]
pub extern "C" fn ym_fetch(
    addr: *const c_char,
    request: *const c_char,
    max_bytes: i32,
    timeout_ms: i32,
    tls_host: *const c_char,
) -> *const c_char {
    if READY.load(Ordering::SeqCst) != 1 {
        let out = "{\"ok\":false,\"error\":\"tunnel not running\"}";
        return tls_c(&FETCH_C, out);
    }
    let addr = cstr(addr);
    let request = cstr(request);
    let tls_host = cstr(tls_host);
    if addr.is_empty() || request.is_empty() {
        return tls_c(&FETCH_C, "{\"ok\":false,\"error\":\"bad fetch request\"}");
    }
    let mb = if max_bytes <= 0 { 1 << 20 } else { max_bytes as usize };
    let to = if timeout_ms <= 0 { 30_000 } else { timeout_ms as u64 };
    let job = Arc::new(fetch::FetchJob::new(
        addr,
        request.into_bytes(),
        mb,
        to,
        if tls_host.is_empty() { None } else { Some(tls_host) },
    ));
    fetch::submit(job.clone());
    let json = job.wait(to + 4_000);
    tls_c(&FETCH_C, &json)
}

#[no_mangle]
pub extern "C" fn ym_derive_psk(password: *const c_char) -> *const c_char {
    let p = cstr(password);
    let key = tsubasa_core::crypto::derive_psk(p.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in key { hex.push_str(&format!("{:02x}", b)); }
    let owned = hex;
    tls_c(&DERIVE_C, &owned)
}

#[no_mangle]
pub extern "C" fn ym_running() -> i32 {
    if READY.load(Ordering::SeqCst) == 1 { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn ym_stop() {
    let _guard = START_LOCK.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner());
    STOP.store(true, Ordering::SeqCst);
    wake_engine();
}

#[no_mangle]
pub extern "C" fn ym_version() -> *const c_char { b"0.20.14-ios\0".as_ptr() as *const c_char }

#[no_mangle]
pub extern "C" fn ym_error() -> *const c_char {
    let s = err().lock().map(|g| g.clone()).unwrap_or_default();
    let owned = s;
    tls_c(&ERR_C, &owned)
}

#[no_mangle]
pub extern "C" fn ym_logs() -> *const c_char {
    let text = logs().lock().map(|g| g.join("\n")).unwrap_or_default();
    let owned = text;
    tls_c(&LOGS_C, &owned)
}

#[no_mangle]
pub extern "C" fn ym_stats() -> *const c_char {
    STATS_REQUESTED.store(true, Ordering::Release);
    wake_engine();
    let text = stats().lock().map(|g| g.clone()).unwrap_or_default();
    let owned = if text.is_empty() { "{}".to_string() } else { text };
    let resources = tsubasa_core::resources::sample(None,
        (READY.load(Ordering::Acquire) == 1).then_some([10, 9, 0, 2]));
    let owned = tsubasa_core::resources::attach(&owned, resources);
    tls_c(&STATS_C, &owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_pack_file_is_expanded_for_the_ios_core() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("marmot-rules-{}.txt", std::process::id()));
        std::fs::write(&path, "suffix|example.com|direct\n").unwrap();
        let rules = format!("keyword|ads|block\n@{}\n", path.display());
        let expanded = collect_rules(&rules);
        assert!(expanded.contains("keyword|ads|block"));
        assert!(expanded.contains("suffix|example.com|direct"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn ffi_try_name_countries_and_domestic_info() {
        let rules = CString::new("suffix|example.com|direct\nkeyword|ads|block\n").unwrap();
        let host = CString::new("www.example.com").unwrap();
        let verdict = unsafe { CStr::from_ptr(ym_try_name(rules.as_ptr(), host.as_ptr())) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(verdict, "{\"verdict\":\"direct\"}");

        let codes = unsafe { CStr::from_ptr(ym_countries()) }
            .to_string_lossy()
            .into_owned();
        assert!(codes.starts_with('['));
        assert!(codes.contains("\"cn\""));

        let cc = CString::new("CN").unwrap();
        let info = unsafe { CStr::from_ptr(ym_domestic_info(cc.as_ptr())) }
            .to_string_lossy()
            .into_owned();
        assert!(info.starts_with("{\"cc\":\"cn\",\"count\":"));
        assert!(!info.ends_with("\"count\":0}"));
    }
}
