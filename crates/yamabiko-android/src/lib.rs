//! The Android side of the Rust core: a VpnService TUN fd in, a UDP
//! connection out, the tunnel loop in between. Kotlin calls `nativeStart`
//! with the fd the VpnService built and the server settings; the loop runs
//! on its own thread until `nativeStop`.

use tsubasa_core::config::{TunnelConfig as TunCfg, LaneConfig as LaneCfg, parse_lanes};
#[cfg(any(target_os = "android", test))]
use tsubasa_core::config::parse_tunnel_config as parse_tun_cfg;
use std::collections::VecDeque;
use std::net::UdpSocket;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use tsubasa_core::tunnel::Tunnel;

mod fetch;

// The service's counters, readable from Kotlin at any time (nativeStats).
static STATS_REQUESTED: AtomicBool = AtomicBool::new(true);
static WAKE: std::sync::OnceLock<tsubasa_core::engine::EventWake> = std::sync::OnceLock::new();
fn wake_engine() { if let Some(wake) = WAKE.get() { wake.signal(); } }
static TUN_INTERFACE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static S_UP: AtomicBool = AtomicBool::new(false);
/// What the live tunnel is actually doing: "quic" (direct UDP look) or
/// "tls" (local TLS relay fallback), plus whether FEC repair generation is
/// on. The Flutter home screen used to hard-code "UDP+BBR" regardless.
static S_LOOK: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// Extra diagnostics for the one-tap report: buffer peaks, lane counts,
/// reconnect count, Direct slot usage, TUN queue depth.
static S_DIAG_JSON: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static S_FEC: AtomicBool = AtomicBool::new(true);
/// Successful background reconnects (main tunnel) since start.
static S_RECONNECTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn now_unix() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

static S_SESSION: AtomicU32 = AtomicU32::new(0);
/// Seconds since the current session was established (0 = none).
static S_SESSION_AGE_S: AtomicU64 = AtomicU64::new(0);
/// Wall-clock seconds when the current session started.
static S_SESSION_START: AtomicU64 = AtomicU64::new(0);
static S_TUN_IN: AtomicU64 = AtomicU64::new(0);
static S_TUN_OUT: AtomicU64 = AtomicU64::new(0);
static S_V6: AtomicU64 = AtomicU64::new(0);
static S_SIX: AtomicU64 = AtomicU64::new(0);
static S_TCP_IN: AtomicU64 = AtomicU64::new(0);
static S_FLOWS: AtomicU64 = AtomicU64::new(0);
static S_SFX: AtomicU64 = AtomicU64::new(0);
static S_SFRX: AtomicU64 = AtomicU64::new(0);
static S_SENT: AtomicU64 = AtomicU64::new(0);
static S_RECV: AtomicU64 = AtomicU64::new(0);
static S_TX_BYTES: AtomicU64 = AtomicU64::new(0);
static S_RX_BYTES: AtomicU64 = AtomicU64::new(0);
static S_SFX_BYTES: AtomicU64 = AtomicU64::new(0);
static S_SFRX_BYTES: AtomicU64 = AtomicU64::new(0);
static S_RAW_TX_BYTES: AtomicU64 = AtomicU64::new(0);
static S_RAW_RX_BYTES: AtomicU64 = AtomicU64::new(0);
static S_RTT_US: AtomicU64 = AtomicU64::new(0);
static S_MIN_RTT_US: AtomicU64 = AtomicU64::new(0);
static S_LOSS_PM: AtomicU64 = AtomicU64::new(0);
static S_CWND: AtomicU64 = AtomicU64::new(0);
static S_SENT_PKTS: AtomicU64 = AtomicU64::new(0);
static S_DELIVERED: AtomicU64 = AtomicU64::new(0);
static S_LOST: AtomicU64 = AtomicU64::new(0);
static S_REBUILT: AtomicU64 = AtomicU64::new(0);
static S_REPAIRED: AtomicU64 = AtomicU64::new(0);
static S_REPAIRS: AtomicU64 = AtomicU64::new(0);
static S_REPAIRS_LATE: AtomicU64 = AtomicU64::new(0);
static S_REPAIRS_OVER: AtomicU64 = AtomicU64::new(0);
static S_STRIPES: AtomicU64 = AtomicU64::new(0);
static S_STRIPE_PKTS: AtomicU64 = AtomicU64::new(0);
static S_RTT_P50_US: AtomicU64 = AtomicU64::new(0);
static S_RTT_P95_US: AtomicU64 = AtomicU64::new(0);
static S_BW: AtomicU64 = AtomicU64::new(0);
static S_CC_MODE: AtomicU64 = AtomicU64::new(0);
static S_DIRECTS: AtomicU64 = AtomicU64::new(0);
static S_DIRECT_TX: AtomicU64 = AtomicU64::new(0);
static S_DIRECT_RX: AtomicU64 = AtomicU64::new(0);
static S_PATHS_JSON: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static S_HOPS_JSON: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static S_DNS_STATS_JSON: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static S_DNS_DECISIONS_JSON: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static S_FLOWS_JSON: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static S_DECISIONS_JSON: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static S_HOSTS_JSON: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static S_APPS_JSON: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static S_OWNERS_PENDING: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static S_OWNERS_UPDATE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static S_FOREGROUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// True while a hot switch is handshaking; the old tunnel keeps carrying
/// traffic, and the app waits on `switching` instead of trusting `up`.
static S_SWITCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static S_SWITCH_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
// Serializes owners of global telemetry without blocking JNI callers.
static ENGINE: std::sync::Mutex<()> = std::sync::Mutex::new(());
static S_ERR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static LOGS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn set_err(e: String) {
    if let Ok(mut g) = S_ERR.lock() {
        *g = Some(e);
    }
}

fn reset_stats() {
    if let Ok(mut name) = TUN_INTERFACE.lock() { *name = None; }
    for a in [
        &S_TUN_IN, &S_TUN_OUT, &S_V6, &S_SIX, &S_TCP_IN, &S_FLOWS, &S_SFX, &S_SFRX, &S_SENT, &S_RECV,
        &S_TX_BYTES, &S_RX_BYTES, &S_SFX_BYTES, &S_SFRX_BYTES,
        &S_RAW_TX_BYTES, &S_RAW_RX_BYTES,
        &S_RTT_US, &S_MIN_RTT_US, &S_LOSS_PM, &S_CWND, &S_SENT_PKTS, &S_DELIVERED,
        &S_LOST, &S_REBUILT, &S_REPAIRED, &S_REPAIRS, &S_BW, &S_CC_MODE,
        &S_REPAIRS_LATE, &S_REPAIRS_OVER, &S_STRIPES, &S_STRIPE_PKTS,
        &S_RTT_P50_US, &S_RTT_P95_US, &S_SESSION_AGE_S, &S_SESSION_START,
        &S_DIRECTS, &S_DIRECT_TX, &S_DIRECT_RX, &S_RECONNECTS,
    ] {
        a.store(0, Ordering::Relaxed);
    }
    S_SESSION.store(0, Ordering::Relaxed);
    S_FEC.store(true, Ordering::Relaxed);
    if let Ok(mut g) = S_LOOK.lock() { *g = None; }
    if let Ok(mut g) = S_DIAG_JSON.lock() { g.clear(); }
    S_UP.store(false, Ordering::Relaxed);
    if let Ok(mut g) = S_ERR.lock() {
        *g = None;
    }
    if let Ok(mut g) = LOGS.lock() {
        g.clear();
    }
    if let Ok(mut g) = S_FLOWS_JSON.lock() {
        g.clear();
    }
    if let Ok(mut g) = S_DECISIONS_JSON.lock() {
        g.clear();
    }
    if let Ok(mut g) = S_HOSTS_JSON.lock() {
        g.clear();
    }
    if let Ok(mut g) = S_APPS_JSON.lock() {
        g.clear();
    }
    if let Ok(mut g) = S_OWNERS_PENDING.lock() {
        g.clear();
    }
    if let Ok(mut g) = S_HOPS_JSON.lock() {
        g.clear();
    }
    if let Ok(mut g) = S_DNS_STATS_JSON.lock() {
        g.clear();
    }
    if let Ok(mut g) = S_DNS_DECISIONS_JSON.lock() {
        g.clear();
    }
    if let Ok(mut g) = S_OWNERS_UPDATE.lock() {
        *g = None;
    }
    if let Ok(mut g) = S_PATHS_JSON.lock() {
        g.clear();
    }
    S_SWITCHING.store(false, Ordering::Relaxed);
    if let Ok(mut g) = S_SWITCH_ERROR.lock() {
        *g = None;
    }
}

fn json_escape(s: &str) -> String {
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

pub fn stats_json() -> String {
    STATS_REQUESTED.store(true, Ordering::Release);
    wake_engine();
    let paths = S_PATHS_JSON.lock().map(|g| g.clone()).unwrap_or_default();
    let paths = if paths.is_empty() { "[]".to_string() } else { paths };
    let hops = S_HOPS_JSON.lock().map(|g| g.clone()).unwrap_or_default();
    let hops = if hops.is_empty() { "[]".to_string() } else { hops };
    let dns = S_DNS_STATS_JSON.lock().map(|g| g.clone()).unwrap_or_default();
    let dns = if dns.is_empty() { "{}".to_string() } else { dns };
    let dns_decisions = S_DNS_DECISIONS_JSON.lock().map(|g| g.clone()).unwrap_or_default();
    let dns_decisions = if dns_decisions.is_empty() { "[]".to_string() } else { dns_decisions };
    let diag = S_DIAG_JSON.lock().map(|g| g.clone()).unwrap_or_default();
    let err = S_ERR
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_default();
    let switch_err = S_SWITCH_ERROR
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_default();
    let json = format!(
        "{{\"up\":{},\"switching\":{},\"switch_err\":\"{}\",\"session\":\"{:08x}\",\"session_age_s\":{},\"paths\":{},\"tun_in\":{},\"tun_out\":{},\"v6\":{},\"six_flows\":{},\"tcp_in\":{},\"flows\":{},\"sfx\":{},\"sfrx\":{},\"sent\":{},\"recv\":{},\"tx_bytes\":{},\"rx_bytes\":{},\"sfx_bytes\":{},\"sfrx_bytes\":{},\"raw_tx_bytes\":{},\"raw_rx_bytes\":{},\"rtt_us\":{},\"min_rtt_us\":{},\"loss_pm\":{},\"cwnd\":{},\"sent_pkts\":{},\"delivered\":{},\"lost\":{},\"rebuilt\":{},\"repaired\":{},\"repairs\":{},\"repairs_late\":{},\"repairs_over\":{},\"stripes\":{},\"stripe_pkts\":{},\"rtt_p50_us\":{},\"rtt_p95_us\":{},\"bw\":{},\"cc\":\"{}\",\"look\":\"{}\",\"fec\":{},\"direct_flows\":{},\"direct_tx\":{},\"direct_rx\":{},\"hops\":{},\"dns\":{},\"dns_decisions\":{},\"diag\":{},\"err\":\"{}\"}}",
        S_UP.load(Ordering::Relaxed),
        S_SWITCHING.load(Ordering::Relaxed),
        json_escape(&switch_err),
        S_SESSION.load(Ordering::Relaxed),
        S_SESSION_AGE_S.load(Ordering::Relaxed),
        paths,
        S_TUN_IN.load(Ordering::Relaxed),
        S_TUN_OUT.load(Ordering::Relaxed),
        S_V6.load(Ordering::Relaxed),
        S_SIX.load(Ordering::Relaxed),
        S_TCP_IN.load(Ordering::Relaxed),
        S_FLOWS.load(Ordering::Relaxed),
        S_SFX.load(Ordering::Relaxed),
        S_SFRX.load(Ordering::Relaxed),
        S_SENT.load(Ordering::Relaxed),
        S_RECV.load(Ordering::Relaxed),
        S_TX_BYTES.load(Ordering::Relaxed),
        S_RX_BYTES.load(Ordering::Relaxed),
        S_SFX_BYTES.load(Ordering::Relaxed),
        S_SFRX_BYTES.load(Ordering::Relaxed),
        S_RAW_TX_BYTES.load(Ordering::Relaxed),
        S_RAW_RX_BYTES.load(Ordering::Relaxed),
        S_RTT_US.load(Ordering::Relaxed),
        S_MIN_RTT_US.load(Ordering::Relaxed),
        S_LOSS_PM.load(Ordering::Relaxed),
        S_CWND.load(Ordering::Relaxed),
        S_SENT_PKTS.load(Ordering::Relaxed),
        S_DELIVERED.load(Ordering::Relaxed),
        S_LOST.load(Ordering::Relaxed),
        S_REBUILT.load(Ordering::Relaxed),
        S_REPAIRED.load(Ordering::Relaxed),
        S_REPAIRS.load(Ordering::Relaxed),
        S_REPAIRS_LATE.load(Ordering::Relaxed),
        S_REPAIRS_OVER.load(Ordering::Relaxed),
        S_STRIPES.load(Ordering::Relaxed),
        S_STRIPE_PKTS.load(Ordering::Relaxed),
        S_RTT_P50_US.load(Ordering::Relaxed),
        S_RTT_P95_US.load(Ordering::Relaxed),
        S_BW.load(Ordering::Relaxed),
        cc_name(S_CC_MODE.load(Ordering::Relaxed)),
        json_escape(&S_LOOK.lock().ok().and_then(|g| g.clone()).unwrap_or_default()),
        S_FEC.load(Ordering::Relaxed),
        S_DIRECTS.load(Ordering::Relaxed),
        S_DIRECT_TX.load(Ordering::Relaxed),
        S_DIRECT_RX.load(Ordering::Relaxed),
        hops,
        dns,
        dns_decisions,
        if diag.is_empty() { "{}".to_string() } else { diag },
        json_escape(&err)
    );
    let name = TUN_INTERFACE.lock().ok().and_then(|n| n.clone());
    tsubasa_core::resources::attach(&json, tsubasa_core::resources::sample(name.as_deref(), None))
}

fn cc_name(v: u64) -> &'static str {
    match v {
        1 => "drain",
        2 => "probeBW",
        3 => "probeRTT",
        _ => "startup",
    }
}

pub fn logs_text() -> String {
    match LOGS.lock() {
        Ok(g) => g.join("\n"),
        Err(_) => String::new(),
    }
}

fn log_push(msg: &str) {
    if let Ok(mut g) = LOGS.lock() {
        if g.len() >= 400 {
            g.remove(0);
        }
        g.push(msg.to_string());
    }
}

#[derive(Default)]
struct Control {
    stop: AtomicBool,
    pending: std::sync::Mutex<Option<HotCfg>>,
    released: std::sync::Mutex<Vec<String>>,
}

impl Control {
    fn release(&self, addr: String) {
        if !addr.is_empty() {
            self.released.lock().unwrap().push(addr);
        }
    }
}

pub struct Session {
    control: Arc<Control>,
    join: Option<JoinHandle<()>>,
}

/// Start the shared Unix data plane. The caller retains the original TUN fd.
pub fn start_session(fd: RawFd, cfg: TunCfg) -> std::io::Result<Session> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let dup = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if dup < 0 { return Err(std::io::Error::last_os_error()); }
    let tun = unsafe { OwnedFd::from_raw_fd(dup) };
    let control = Arc::new(Control::default());
    let worker = control.clone();
    let join = std::thread::Builder::new().name("tun-engine".into()).spawn(move || {
        let _guard = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
        if worker.stop.load(Ordering::Acquire) { return; }
        reset_stats();
        run_tun(tun.as_raw_fd(), &cfg, worker.clone());
        if worker.stop.load(Ordering::Acquire) { reset_stats(); }
    })?;
    Ok(Session { control, join: Some(join) })
}

impl Session {
    /// Join before the desktop owner removes routes and closes the interface.
    pub fn stop(mut self) {
        self.control.stop.store(true, Ordering::Release);
        wake_engine();
        if let Some(join) = self.join.take() { let _ = join.join(); }
    }
    pub fn is_finished(&self) -> bool { self.join.as_ref().is_none_or(|j| j.is_finished()) }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.control.stop.store(true, Ordering::Release);
        wake_engine();
        if let Some(join) = self.join.take() {
            let _ = std::thread::Builder::new().name("tun-stop".into()).spawn(move || {
                let _ = join.join();
            });
        }
    }
}

#[cfg(target_os = "android")]
fn log(msg: &str) {
    use std::ffi::CString;
    extern "C" {
        fn __android_log_write(prio: i32, tag: *const i8, text: *const i8) -> i32;
    }
    log_push(msg);
    if let (Ok(t), Ok(m)) = (CString::new("YamabikoRust"), CString::new(msg)) {
        unsafe {
            __android_log_write(4, t.as_ptr() as *const i8, m.as_ptr() as *const i8);
        }
    }
}

#[cfg(not(target_os = "android"))]
fn log(msg: &str) {
    log_push(msg);
    eprintln!("yamabiko-rust: {msg}");
}

/// "10.9.0.2/24" (or a bare IPv4) -> the TUN's own IPv4 address; a comma
/// separated tun-addr may carry an IPv6 address too. Anything else leaves
/// the default 10.9.0.2.
fn tun_local(s: &str) -> [u8; 4] {
    for entry in s.split(',') {
        let ip = entry.trim().split('/').next().unwrap_or("").trim();
        if ip.is_empty() || ip.contains(':') {
            continue;
        }
        let mut out = [10u8, 9, 0, 2];
        let mut n = 0;
        let mut ok = true;
        for part in ip.split('.') {
            if n >= 4 {
                ok = false;
                break;
            }
            match part.parse::<u8>() {
                Ok(v) => {
                    out[n] = v;
                    n += 1;
                }
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && n == 4 {
            return out;
        }
    }
    [10, 9, 0, 2]
}

/// "…,fd09::2/64" -> the IPv6 address the stack carries IPv6 on. None when
/// tun_addr names no IPv6 address: route.ipv6 stays refused (the default).
fn tun_local6(s: &str) -> Option<[u8; 16]> {
    for entry in s.split(',') {
        let ip = entry.trim().split('/').next().unwrap_or("").trim();
        if !ip.contains(':') {
            continue;
        }
        if let Ok(a) = ip.parse::<std::net::Ipv6Addr>() {
            return Some(a.octets());
        }
    }
    None
}

/// The home country for `route.domestic`: blank or "none" -> None, a
/// two-letter code the registries table has -> Some(lowercase pair), any
/// other value -> None (the caller logs it).
fn route_domestic(s: &str) -> Option<[u8; 2]> {
    let n = tsubasa_core::countries::normalize(s)?;
    let b = n.as_bytes();
    Some([b[0], b[1]])
}

/// Read the rules text for the core: inline `kind|value|action` lines plus
/// any `@path` lines (the downloaded rule pack in the app's files dir).
fn collect_rules(rules_text: &str) -> String {
    let mut all = rules_text.lines().map(|l| if l.trim().starts_with('@') { "" } else { l }).collect::<Vec<_>>().join("\n");
    for line in rules_text.lines() {
        if let Some(path) = line.trim().strip_prefix('@') {
            match std::fs::read_to_string(path) {
                Ok(t) => {
                    all.push('\n');
                    all.push_str(&t);
                }
                Err(e) => log(&format!("rules pack {path}: {e}")),
            }
        }
    }
    all
}

/// The node listens on a small range (15300-15307). If the configured port
/// gets no answer, probe the other ports in parallel and connect to whichever
/// answers first. Cheap (0.9s) and only runs after a real no-answer.
///
/// Always probe the standard range: hop ranges and hand-entered nodes can use
/// any port, and feedback showed failures on 50087/20638 that never reached
/// the old 15000-15999-only fallback.
fn fallback_ports(base: u16) -> Vec<u16> {
    (15300..=15307).filter(|p| *p != base).collect()
}

fn scan_adjacent_port(server: &str, psk: [u8; 32], sni: &str) -> Option<String> {
    let i = server.rfind(':')?;
    let base: u16 = server[i + 1..].parse().ok()?;
    let candidate_ports = fallback_ports(base);
    if candidate_ports.is_empty() {
        return None;
    }
    let host = &server[..i];
    let results: Vec<(u64, String)> = std::thread::scope(|scope| {
        let handles: Vec<_> = candidate_ports
            .into_iter()
            .filter_map(|port| {
                let candidate = format!("{host}:{port}");
                Some(scope.spawn(move || {
                    match tsubasa_core::probe::look_rtt(
                        &candidate,
                        psk,
                        sni,
                        Duration::from_millis(900),
                    ) {
                        Some(ms) => (ms, candidate),
                        None => (u64::MAX, candidate),
                    }
                }))
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().ok())
            .collect()
    });
    results
        .into_iter()
        .filter(|(ms, _)| *ms < u64::MAX)
        .min_by_key(|(ms, _)| *ms)
        .map(|(_, c)| c)
}

/// The whole native config in one struct: the JNI boundary carries one JSON
/// string instead of 15 positional arguments (Kotlin has two shells with
/// different parameter lists — a positional mismatch there was a startup
/// crash; JSON makes a missing field default instead of shifting every arg).
/// A switch requested while the tunnel is up. The primary handshake and any
/// new lane handshakes happen on a worker thread; the old default/lane
/// tunnels stay alive for the TCP flows already bound to them.
#[derive(Clone)]
struct HotCfg {
    server: String,
    password: String,
    sni: String,
    split: String,
    domestic: String,
    paths: usize,
    rules_text: String,
    lanes_text: String,
    lanes: Vec<LaneCfg>,
    fallback: String,
    look: String,
    transport: String,
    fec: bool,
}

struct HotDone {
    cfg: HotCfg,
    result: Result<HotUp, String>,
}

struct HotUp {
    primary: Tunnel,
    lanes: Vec<(String, Tunnel, bool)>,
}


fn bind_udp_for(target: &str) -> std::io::Result<UdpSocket> {
    if target.trim_start().starts_with('[') {
        UdpSocket::bind("[::]:0")
    } else {
        UdpSocket::bind("0.0.0.0:0")
    }
}

fn tun_read(fd: RawFd, packet: &mut [u8]) -> isize {
    #[cfg(target_os = "macos")]
    {
        let mut family = [0u8; 4];
        let mut vectors = [
            libc::iovec { iov_base: family.as_mut_ptr().cast(), iov_len: 4 },
            libc::iovec { iov_base: packet.as_mut_ptr().cast(), iov_len: packet.len() },
        ];
        let n = unsafe { libc::readv(fd, vectors.as_mut_ptr(), 2) };
        if n >= 4 { n - 4 } else if n >= 0 { 0 } else { n }
    }
    #[cfg(not(target_os = "macos"))]
    unsafe { libc::read(fd, packet.as_mut_ptr().cast(), packet.len()) }
}

fn tun_write_packet(fd: RawFd, packet: &[u8]) -> isize {
    #[cfg(target_os = "macos")]
    {
        let family = if packet.first().is_some_and(|b| b >> 4 == 6) { libc::AF_INET6 } else { libc::AF_INET };
        let header = (family as u32).to_be_bytes();
        let vectors = [
            libc::iovec { iov_base: header.as_ptr() as *mut _, iov_len: 4 },
            libc::iovec { iov_base: packet.as_ptr() as *mut _, iov_len: packet.len() },
        ];
        let n = unsafe { libc::writev(fd, vectors.as_ptr(), 2) };
        if n >= 4 { n - 4 } else if n >= 0 { 0 } else { n }
    }
    #[cfg(not(target_os = "macos"))]
    unsafe { libc::write(fd, packet.as_ptr().cast(), packet.len()) }
}

/// Queue a packet for the TUN when a non-blocking write is short or gets
/// EAGAIN. A full queue drops the newest packet rather than growing without
/// bound; once POLLOUT is reported, `flush_tun` drains in order.
fn tun_write(fd: RawFd, pending: &mut VecDeque<Vec<u8>>, data: &[u8]) {
    if !pending.is_empty() {
        if pending.len() < 512 { pending.push_back(data.to_vec()); }
        return;
    }
    let n = tun_write_packet(fd, data);
    if n >= 0 && n as usize == data.len() {
        return;
    }
    if n > 0 {
        pending.push_back(data[n as usize..].to_vec());
        return;
    }
    let err = std::io::Error::last_os_error();
    if matches!(err.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) {
        pending.push_back(data.to_vec());
    }
}

fn flush_tun(fd: RawFd, pending: &mut VecDeque<Vec<u8>>) {
    while let Some(front) = pending.front() {
        let n = tun_write_packet(fd, front);
        if n > 0 {
            let done = n as usize;
            if done >= front.len() {
                pending.pop_front();
            } else if let Some(f) = pending.front_mut() {
                f.drain(..done);
            }
            continue;
        }
        let err = std::io::Error::last_os_error();
        if matches!(err.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) {
            break;
        }
        pending.pop_front();
    }
}

// Reserve all stable slots before touching the live tunnel.
fn reserve_lanes(lanes: &[Tunnel], count: usize) -> Option<Vec<u8>> {
    let ids: Vec<_> = (1..=u8::MAX)
        .filter(|id| lanes.get(usize::from(*id) - 1).is_none_or(Tunnel::is_dead))
        .take(count)
        .collect();
    (ids.len() == count).then_some(ids)
}

fn connect_primary(
    stop: &AtomicBool,
    server: &str,
    psk: [u8; 32],
    sni: &str,
    paths: usize,
    fallback: &str,
    look: &str,
    transport: &str,
) -> Result<Tunnel, String> {
    let cancelled = || stop.load(Ordering::Acquire);
    if cancelled() { return Err("cancelled".into()); }
    let transport = transport.trim().to_ascii_lowercase();
    let look = look.trim().to_ascii_lowercase();
    let force_tls = transport == "tcp" || look == "tls";
    if force_tls {
        if fallback.is_empty() {
            return Err("TLS transport selected but the node relay is unavailable".into());
        }
        let fs = bind_udp_for(fallback).map_err(|e| format!("TLS relay bind: {e}"))?;
        fs.connect(fallback)
            .map_err(|e| format!("TLS relay connect: {e}"))?;
        return Tunnel::connect_cancellable(fs, psk, sni, Duration::from_secs(8), paths.max(1), cancelled).map(Tunnel::via_tls);
    }
    let mut target = server.to_string();
    let mut last_err = String::new();
    for attempt in 0..2 {
        if cancelled() { return Err("cancelled".into()); }
        let sock = bind_udp_for(&target).map_err(|e| format!("bind: {e}"))?;
        sock.connect(&target)
            .map_err(|e| format!("connect: {e}"))?;
        match Tunnel::connect_cancellable(
            sock,
            psk,
            sni,
            Duration::from_secs(if attempt == 0 { 6 } else { 8 }),
            paths.max(1), cancelled,
        ) {
            Ok(t) => return Ok(t),
            Err(e) => {
                last_err = e.clone();
                if attempt == 0 && e.contains("no answer") {
                    if transport != "udp" && !fallback.is_empty() {
                        if let Ok(fs) = bind_udp_for(fallback) {
                            if fs.connect(fallback).is_ok() {
                                if let Ok(t) = Tunnel::connect_cancellable(
                                    fs,
                                    psk,
                                    sni,
                                    Duration::from_secs(4),
                                    paths.max(1), cancelled,
                                ) {
                                    return Ok(t.via_tls());
                                }
                            }
                        }
                    }
                    if cancelled() { return Err("cancelled".into()); }
                    if let Some(alt) = scan_adjacent_port(server, psk, sni) {
                        target = alt;
                    }
                    continue;
                }
                break;
            }
        }
    }
    Err(last_err)
}

/// Run the tunnel loop for one native session. `cfg` carries every start
/// parameter (parsed from the JSON `nativeStartJson` receives); the loop
/// runs until `stop` is set or the TUN goes away.
fn run_tun(fd: RawFd, cfg: &TunCfg, control: Arc<Control>) {
    if let Ok(mut name) = TUN_INTERFACE.lock() {
        *name = tsubasa_core::resources::interface_for_tun_fd(fd);
    }
    let stop = &control.stop;
    use std::time::Instant as StdInstant;
    use tsubasa_core::names;
    use tsubasa_core::netstack::{NetStack, RouteCfg};
    use tsubasa_core::rules::RuleSet;
    use tsubasa_core::stream::{Config as StreamConfig, Conn};

    let server: &str = &cfg.server;
    let password: &str = &cfg.password;
    let sni: &str = &cfg.sni;
    let split: &str = &cfg.split;
    let tun_addr: &str = &cfg.tun_addr;
    let domestic: &str = &cfg.domestic;
    let paths: usize = cfg.paths;
    let rules_text: &str = &cfg.rules_text;
    let fallback: &str = &cfg.fallback;
    let lanes_text: &str = &cfg.lanes_text;
    let mtu: usize = cfg.mtu;
    let fec: bool = cfg.fec;
    let look: &str = &cfg.look;
    let transport: &str = &cfg.transport;

    let psk = tsubasa_core::crypto::derive_psk(password.as_bytes());
    let paths = paths.clamp(1, tsubasa_core::tunnel::MAX_PATHS);
    let mut tunnel = match connect_primary(stop, server, psk, sni, paths, fallback, look, transport) {
        Ok(t) => t,
        Err(last_err) => {
            log(&format!("handshake: {last_err}"));
            let hint = if last_err.contains("no answer") {
                "（节点无应答：可能离线、端口被屏蔽，或仍是 310 之前版本；请确认节点在线后重试）"
            } else {
                ""
            };
            set_err(format!("handshake: {last_err}{hint}"));
            return;
        }
    };
    // Lanes: additional nodes, each with its own session and stream relay.
    let mut lane_tunnels: Vec<Tunnel> = Vec::new();
    let mut lane_fec = Vec::new();
    let mut lane_map: std::collections::HashMap<String, u8> = std::collections::HashMap::new();
    for cfg in parse_lanes(lanes_text) {
        if stop.load(Ordering::Acquire) { return; }
        let Ok(idx) = u8::try_from(lane_tunnels.len() + 1) else {
            set_err("too many lanes".into());
            return;
        };
        let lpsk = tsubasa_core::crypto::derive_psk(cfg.password.as_bytes());
        let sock = match bind_udp_for(&cfg.server) {
            Ok(s) => s,
            Err(e) => {
                log(&format!("lane {}: bind: {e}", cfg.name));
                continue;
            }
        };
        if let Err(e) = sock.connect(&cfg.server) {
            log(&format!("lane {}: connect: {e}", cfg.name));
            continue;
        }
        match Tunnel::connect_cancellable(sock, lpsk, &cfg.sni, Duration::from_secs(8), cfg.paths, || stop.load(Ordering::Acquire)) {
            Ok(t) => {
                log(&format!(
                    "lane {}: tunnel up: session {:08x} paths {}",
                    cfg.name, t.session.id(), t.path_count()
                ));
                lane_map.insert(cfg.name.to_ascii_lowercase(), idx);
                lane_tunnels.push(t);
                lane_fec.push(cfg.fec);
            }
            Err(e) => log(&format!("lane {}: handshake: {e}", cfg.name)),
        }
    }
    if stop.load(Ordering::Acquire) { return; }
    S_SESSION.store(tunnel.session.id(), Ordering::Relaxed);
    S_SESSION_START.store(now_unix(), Ordering::Relaxed);
    if let Ok(mut g) = S_LOOK.lock() { *g = Some(tunnel.transport().into()); }
    S_FEC.store(cfg.fec, Ordering::Relaxed);
    S_UP.store(true, Ordering::Relaxed);
    log(&format!(
        "tunnel up: session {:08x} caps {:x} paths {}",
        tunnel.session.id(),
        tunnel.session.caps(),
        tunnel.path_count()
    ));
    if let Ok(mut g) = S_PATHS_JSON.lock() {
        *g = tunnel.paths_json();
    }

    // The stream layer: TCP connections end in smoltcp and ride as streams;
    // everything else is carried as plain IP packets in DATA frames.
    let make_conn = |fec: bool| Conn::new(StreamConfig {
        client: true,
        max_packet: 1200,
        stream_window: 16 << 20,
        conn_window: 64 << 20,
        tail_repair: fec,
        fec,
        keepalive: Some(Duration::from_secs(5)),
        ..StreamConfig::default()
    });
    let mut conns: Vec<Conn> = vec![make_conn(fec)];
    for fec in lane_fec {
        conns.push(make_conn(fec));
    }
    let mut token: u32 = {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
            | 0xa500_0000
    };
    let lane_count = conns.len();
    let mut tokens: Vec<u32> = vec![token];
    for i in 0..lane_tunnels.len() {
        tokens.push(token.wrapping_add((i + 1) as u32));
    }
    let local = tun_local(tun_addr);
    let local6 = tun_local6(tun_addr);
    if local != [10, 9, 0, 2] || local6.is_some() {
        let a6 = local6
            .map(|a| format!(" + {}", std::net::Ipv6Addr::from(a)))
            .unwrap_or_default();
        log(&format!(
            "tun addr: {}.{}.{}.{}{}",
            local[0], local[1], local[2], local[3], a6
        ));
    }
    let mut net = NetStack::with_tuning(local, local6, 256 * 1024, 64, mtu);
    let rule_mode = split != "global";
    let dom = route_domestic(domestic);
    if rule_mode
        && dom.is_none()
        && !domestic.trim().is_empty()
        && domestic.trim() != "none"
    {
        log(&format!("domestic: {domestic} 不在登记表里，全部经隧道"));
    }
    net.set_route(RouteCfg {
        rule_mode,
        domestic: dom,
    });
    // Inline manual rules, plus any `@file` lines (the downloaded rule pack,
    // kept in the app's files dir): read here so a 360k-line pack never
    // travels over the method channel.
    let rules_all = collect_rules(rules_text);
    let parse_at = StdInstant::now();
    let rules = RuleSet::parse_with_lanes(&rules_all, &lane_map);
    let rule_count = rules.len();
    net.set_lanes(lane_count);
    net.set_rules(rules.clone());
    let mut dns_desk = names::DnsDesk::new(rules);
    if rule_count > 0 {
        log(&format!(
            "rules: 域名/网段规则 / 规则包 {rule_count} 条（解析 {} ms）",
            parse_at.elapsed().as_millis()
        ));
    }
    let route_msg = if rule_mode {
        match dom {
            Some(cc) => {
                let code = std::str::from_utf8(&cc).unwrap_or("?");
                format!(
                    "route: 规则模式（{} 登记网段直连 {} 条，其余经隧道）",
                    code,
                    tsubasa_core::countries::count(code)
                )
            }
            None => "route: 规则模式（无直连国家，全部经隧道）".to_string(),
        }
    } else {
        "route: 全局模式（全部经隧道）".to_string()
    };
    log(&route_msg);
    let mut fetch_job: Option<fetch::FetchDrive> = None;
    let mut tun_pending: VecDeque<Vec<u8>> = VecDeque::new();
    let mut lanes_now = lanes_text.to_string();
    if WAKE.get().is_none() {
        match tsubasa_core::engine::EventWake::new() {
            Ok(wake) => { let _ = WAKE.set(wake); }
            Err(error) => { set_err(format!("event socket: {error}")); return; }
        }
    }
    let wake = WAKE.get().unwrap();
    tsubasa_core::engine::set_notifier(Arc::new(wake_engine));
    let mut timers = tsubasa_core::engine::TimerQueue::default();
    let mut fds: Vec<libc::pollfd> = Vec::new();
    let mut lane_fd_ranges = Vec::new();
    let mut primary_relay = fallback.to_owned();
    let mut candidate = String::new();
    let mut draining: VecDeque<(u8, String, StdInstant)> = VecDeque::new();
    let mut hot_rx: Option<std::sync::mpsc::Receiver<HotDone>> = None;

    let mut buf = [0u8; 4096];
    // Drain the adapter in batches. One read per poll round was the old
    // loop, and the poll + stats + smoltcp poll round cost more than the
    // packet itself on a fast link. The fd is made non-blocking so the
    // draining read stops at EAGAIN instead of sleeping on an empty queue.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL, 0) };
    let nonblock = flags >= 0
        && unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == 0;
    let mut last_report = StdInstant::now();
    STATS_REQUESTED.store(true, Ordering::Release);
    let mut in_pkts = 0u64;
    let mut out_pkts = 0u64;
    let mut v6_skipped = 0u64;
    let mut tcp_in = 0u64;
    let mut sfx = 0u64;
    let mut sfrx = 0u64;
    let mut tx_bytes = 0u64;
    let mut rx_bytes = 0u64;
    let mut sfx_bytes = 0u64;
    let mut sfrx_bytes = 0u64;
    let mut raw_tx_bytes = 0u64;
    let mut raw_rx_bytes = 0u64;
    loop {
        if last_report.elapsed()
            >= if S_FOREGROUND.load(std::sync::atomic::Ordering::Relaxed) {
                Duration::from_secs(5)
            } else {
                Duration::from_secs(30)
            }
        {
            last_report = StdInstant::now();
            log(&format!(
                "stats: tun_in={} tun_out={} v6_skipped={} v6_flows={} tcp_in={} flows={} direct={} sfx={} sfrx={} sent={} recv={}",
                in_pkts,
                out_pkts,
                v6_skipped,
                net.six_flows(),
                tcp_in,
                net.flows(),
                net.directs(),
                sfx,
                sfrx,
                tunnel.sent,
                tunnel.recv
            ));
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        // Recycle lanes whose flows all finished after a hot switch: drop
        // the drained Conn/Tunnel/slot (fd, socket memory, ping traffic).
        // The slot in `conns`/`lane_tunnels` becomes an empty placeholder
        // (closed Conn, dead Tunnel) so indices stay stable for rules/lanes.
        for old in net.take_reclaimable() {
            let idx = old as usize;
            if idx == 0 || idx >= conns.len() {
                continue;
            }
            if let Some(pos) = draining.iter().position(|entry| entry.0 == old) {
                if let Some((_, addr, _)) = draining.remove(pos) {
                    control.release(addr);
                }
            }
            conns[idx] = make_conn(false);
            conns[idx].close();
            lane_tunnels[idx - 1] = Tunnel::dead();
            tokens[idx] = 0;
            // A lane entry that pointed at this slot is now dead: drop the
            // mapping so the rule parser stops sending new flows there.
            lane_map.retain(|_, v| *v != old);
            log(&format!(
                "lane slot {idx} recycled (drained); lanemap now {}",
                lane_map.len()
            ));
        }
        // Bound the number and age of retired primary sockets. Closing
        // the Conn also aborts its last TCP flows on the next stack turn.
        while draining.len() > 4 || draining.front().is_some_and(|e| e.2.elapsed() >= Duration::from_secs(120)) {
            if let Some((id, addr, _)) = draining.pop_front() {
                conns[usize::from(id)].close();
                control.release(addr);
            }
        }
        // Pick up a switch requested by the Android service and start its
        // handshakes on a worker thread. The current tunnel keeps running
        // until the new primary (and any new lanes) are all up.
        if hot_rx.is_none() {
            let pending = control.pending.lock().ok().and_then(|mut g| g.take());
            if let Some(mut cfg) = pending {
                if cfg.lanes_text == lanes_now {
                    cfg.lanes.clear();
                }
                S_SWITCHING.store(true, Ordering::Relaxed);
                if let Ok(mut g) = S_SWITCH_ERROR.lock() {
                    *g = None;
                }
                log(&format!(
                    "hot switch: starting {} paths {} lane-configs {}",
                    cfg.server, cfg.paths, cfg.lanes.len()
                ));
                let (tx, rx) = std::sync::mpsc::channel::<HotDone>();
                hot_rx = Some(rx);
                candidate = cfg.fallback.clone();
                let work = cfg;
                let worker = control.clone();
                let _ = std::thread::Builder::new()
                    .name("tsubasa-hot-switch".into())
                    .spawn(move || {
                        let result = connect_primary(
                            &worker.stop,
                            &work.server,
                            tsubasa_core::crypto::derive_psk(work.password.as_bytes()),
                            &work.sni,
                            work.paths,
                            &work.fallback,
                            &work.look,
                            &work.transport,
                        )
                        .and_then(|primary| {
                            let mut lanes = Vec::new();
                            for lc in &work.lanes {
                                if worker.stop.load(Ordering::Acquire) { return Err("cancelled".into()); }
                                let lpsk = tsubasa_core::crypto::derive_psk(
                                    lc.password.as_bytes(),
                                );
                                let sock = bind_udp_for(&lc.server)
                                    .map_err(|e| format!("lane {}: bind: {e}", lc.name))?;
                                sock.connect(&lc.server)
                                    .map_err(|e| format!("lane {}: connect: {e}", lc.name))?;
                                let t = Tunnel::connect_cancellable(
                                    sock,
                                    lpsk,
                                    &lc.sni,
                                    Duration::from_secs(8),
                                    lc.paths,
                                    || worker.stop.load(Ordering::Acquire),
                                )
                                .map_err(|e| format!("lane {}: {e}", lc.name))?;
                                lanes.push((lc.name.clone(), t, lc.fec));
                            }
                            Ok(HotUp { primary, lanes })
                        });
                        let _ = tx.send(HotDone { cfg: work, result });
                        wake_engine();
                    });
            }
        }
        if let Some(rx) = hot_rx.as_ref() {
            match rx.try_recv() {
                Ok(done) => {
                    hot_rx = None;
                    match done.result.and_then(|up| {
                        let slots = reserve_lanes(&lane_tunnels, 1 + up.lanes.len())
                            .ok_or_else(|| "no free tunnel lane".to_string())?;
                        Ok((up, slots))
                    }) {
                        Err(e) => {
                            control.release(std::mem::take(&mut candidate));
                            log(&format!("hot switch failed; keeping old tunnel: {e}"));
                            S_SWITCHING.store(false, Ordering::Relaxed);
                            if let Ok(mut g) = S_SWITCH_ERROR.lock() {
                                *g = Some(format!("切换失败，当前连接保持：{e}"));
                            }
                        }
                        Ok((up, slots)) => {
                            if let Some(f) = fetch_job.take() {
                                f.job.deliver(
                                    "{\"ok\":false,\"error\":\"hot switch\"}".to_string(),
                                );
                            }
                            let old_lane_count = lane_tunnels.len();
                            let old_idx = slots[0];
                            let lanes_changed = done.cfg.lanes_text != lanes_now;
                            if lanes_changed {
                                for i in 1..=old_lane_count {
                                    if !lane_tunnels[i - 1].is_dead() {
                                        net.retire_lane(u8::try_from(i).expect("bounded lane table"));
                                    }
                                }
                            }
                            let size = usize::from(*slots.last().unwrap()) + 1;
                            if size > conns.len() {
                                conns.resize_with(size, || make_conn(false));
                                tokens.resize(size, 0);
                                lane_tunnels.resize_with(size - 1, Tunnel::dead);
                            }
                            net.set_lanes(conns.len());
                            net.retire_lane(0);
                            net.remap_lane(0, old_idx);
                            let idx = usize::from(old_idx);
                            conns.swap(0, idx);
                            conns[0] = make_conn(done.cfg.fec);
                            tokens[idx] = tokens[0];
                            lane_tunnels[idx - 1] = std::mem::replace(&mut tunnel, up.primary);
                            let old_relay = std::mem::replace(&mut primary_relay, std::mem::take(&mut candidate));
                            draining.push_back((old_idx, old_relay, StdInstant::now()));

                            let fresh_token = {
                                use std::time::{SystemTime, UNIX_EPOCH};
                                let n = SystemTime::now()
                                    .duration_since(UNIX_EPOCH)
                                    .map(|d| d.subsec_nanos())
                                    .unwrap_or(0);
                                (n ^ 0x9e37_0000) | 0xa500_0000
                            };
                            token = fresh_token;
                            tokens[0] = fresh_token;

                            if lanes_changed {
                                lane_map.clear();
                                for ((name, t, fec), id) in up.lanes.into_iter().zip(slots.into_iter().skip(1)) {
                                    let idx = usize::from(id);
                                    lane_map.insert(name.to_ascii_lowercase(), id);
                                    lane_tunnels[idx - 1] = t;
                                    conns[idx] = make_conn(fec);
                                    tokens[idx] = fresh_token.wrapping_add(u32::from(id) + 0x100);
                                }
                            }
                            net.set_ip_rules(Default::default());
                            let rules_all = collect_rules(&done.cfg.rules_text);
                            let fresh_rules = RuleSet::parse_with_lanes(&rules_all, &lane_map);
                            net.set_rules(fresh_rules.clone());
                            dns_desk = names::DnsDesk::new(fresh_rules);
                            net.set_lanes(conns.len());
                            net.set_route(RouteCfg {
                                rule_mode: done.cfg.split != "global",
                                domestic: route_domestic(&done.cfg.domestic),
                            });
                            lanes_now = done.cfg.lanes_text;
                            S_SESSION.store(tunnel.session.id(), Ordering::Relaxed);
                            S_SESSION_START.store(now_unix(), Ordering::Relaxed);
                            S_SESSION_AGE_S.store(0, Ordering::Relaxed);
                            S_FEC.store(done.cfg.fec, Ordering::Relaxed);
                            if let Ok(mut g) = S_LOOK.lock() { *g = Some(tunnel.transport().into()); }
                            S_UP.store(true, Ordering::Relaxed);
                            S_SWITCHING.store(false, Ordering::Relaxed);
                            if let Ok(mut g) = S_SWITCH_ERROR.lock() {
                                *g = None;
                            }
                            if let Ok(mut g) = S_PATHS_JSON.lock() {
                                *g = tunnel.paths_json();
                            }
                            if let Ok(mut g) = S_HOPS_JSON.lock() {
                                *g = tunnel.hops_json();
                            }
                            log(&format!(
                                "hot switch complete: session {:08x} paths {} drained_lanes {} new_lanes {}",
                                tunnel.session.id(),
                                tunnel.path_count(),
                                old_lane_count,
                                lane_tunnels.len()
                            ));
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    hot_rx = None;
                    control.release(std::mem::take(&mut candidate));
                    *S_SWITCH_ERROR.lock().unwrap() = Some("切换线程退出".into());
                    S_SWITCHING.store(false, Ordering::Relaxed);
                }
            }
        }
        if let Ok(mut g) = S_OWNERS_UPDATE.lock() {
            if let Some(text) = g.take() {
                net.set_owners(&text);
            }
        }
        if fetch_job.is_none() {
            if let Ok(mut q) = fetch::QUEUE.lock() {
                if !q.is_empty() {
                    let j = q.remove(0);
                    fetch_job = Some(fetch::FetchDrive::new(j, StdInstant::now()));
                }
            }
        }
        let dl_now = StdInstant::now();
        timers.clear();
        for c in &mut conns { timers.schedule(c.next_deadline(dl_now)); }
        timers.schedule(tunnel.next_deadline());
        for lane in &lane_tunnels { timers.schedule(lane.next_deadline()); }
        timers.schedule(net.next_deadline(dl_now));
        if let Some(job) = &fetch_job { timers.schedule(Some(job.next_deadline())); }
        if let Some(entry) = draining.front() {
            timers.schedule(Some(entry.2 + Duration::from_secs(120)));
        }
        if STATS_REQUESTED.load(Ordering::Acquire) { timers.schedule(Some(dl_now)); }
        let wait_ms = timers.timeout(dl_now).as_micros().div_ceil(1000).min(i32::MAX as u128) as i32;
        fds.clear();
        let mut tun_events = libc::POLLIN;
        if !tun_pending.is_empty() {
            tun_events |= libc::POLLOUT;
        }
        fds.push(libc::pollfd {
            fd,
            events: tun_events,
            revents: 0,
        });
        // Per-pollfd index ranges: [1, main_fds]), then each lane's range.
        // Worker completion and control changes wake the same poll set.
        let main_paths = tunnel.raw_fds();
        let main_fd_end = fds.len() + main_paths.len();
        for sfd in main_paths {
            fds.push(libc::pollfd {
                fd: sfd,
                events: libc::POLLIN,
                revents: 0,
            });
        }
        // Auxiliary lanes: their UDP sockets must wake poll too — before,
        // only the main tunnel's paths were in the set, so a lane reply
        // waited for the next timer or the 1 s idle tick (and lane
        // retransmits / FEC repairs were delayed by it).
        lane_fd_ranges.clear();
        for lt in lane_tunnels.iter() {
            let start = fds.len();
            for sfd in lt.raw_fds() {
                fds.push(libc::pollfd {
                    fd: sfd,
                    events: libc::POLLIN,
                    revents: 0,
                });
            }
            lane_fd_ranges.push((start, fds.len()));
        }
        fds.push(libc::pollfd { fd: wake.raw_fd(), events: libc::POLLIN, revents: 0 });
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait_ms) };
        let poll_error = (rc < 0).then(std::io::Error::last_os_error);
        wake.drain();
        if stop.load(Ordering::Acquire) { break; }
        if let Some(error) = poll_error {
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if fds[0].revents & libc::POLLOUT != 0 && !tun_pending.is_empty() {
            flush_tun(fd, &mut tun_pending);
        }
        if fds[0].revents & libc::POLLIN != 0 {
            let mut tun_gone = false;
            let mut batch = 0usize;
            let mut read_more = true;
            while read_more && batch < 128 {
                let n = tun_read(fd, &mut buf);
                if n > 0 {
                    batch += 1;
                    tx_bytes += n as u64;
                    let p = &buf[..n as usize];
                    let ver = p[0] >> 4;
                    let mut raw = false;
                    if ver == 6 {
                        if local6.is_none() {
                            // route.ipv6 at its default: IPv6 stays here.
                            v6_skipped += 1;
                        } else if net.input(p) {
                            // Plain IPv6 TCP: the stack answers the app.
                            tcp_in += 1;
                        } else {
                            // Extension headers, UDP, ICMPv6: to the exit's gateway.
                            raw = true;
                        }
                    } else if ver == 4 && p.len() >= 20 && p[9] == 6 {
                        tcp_in += 1;
                        net.input(p);
                    } else {
                        raw = true;
                    }
                    if raw {
                        match dns_desk.intercept_async(p) {
                            names::Intercept::Reply(resp) => {
                                out_pkts += 1;
                                rx_bytes += resp.len() as u64;
                                raw_rx_bytes += resp.len() as u64;
                                tun_write(fd, &mut tun_pending, &resp);
                            }
                            names::Intercept::Pending => {}
                            names::Intercept::Pass => {
                                in_pkts += 1;
                                raw_tx_bytes += p.len() as u64;
                                if let Err(e) = tunnel.send_ip(p) {
                                    log(&format!("send_ip: {e}"));
                                }
                            }
                        }
                    }
                    read_more = nonblock;
                } else if n == 0 {
                    tun_gone = true; // the TUN is gone
                    break;
                } else {
                    let e = std::io::Error::last_os_error();
                    match e.kind() {
                        std::io::ErrorKind::WouldBlock => read_more = false,
                        std::io::ErrorKind::Interrupted => {}
                        _ => read_more = false,
                    }
                }
            }
            if tun_gone {
                break;
            }
        }

        // Finish any domestic DNS lookups without waiting inside the TUN read.
        // Replies go back to the app; failures become normal tunnel packets.
        let mut dns_changed = false;
        for item in dns_desk.poll_async() {
            dns_changed = true;
            match item {
                names::DnsPoll::Reply(resp) => {
                    out_pkts += 1;
                    rx_bytes += resp.len() as u64;
                    raw_rx_bytes += resp.len() as u64;
                    tun_write(fd, &mut tun_pending, &resp);
                }
                names::DnsPoll::Forward(pkt) => {
                    in_pkts += 1;
                    raw_tx_bytes += pkt.len() as u64;
                    if let Err(e) = tunnel.send_ip(&pkt) {
                        log(&format!("dns fallback send_ip: {e}"));
                    }
                }
            }
        }
        if dns_changed {
            net.set_ip_rules(dns_desk.answer_routes().clone());
        }

        // smoltcp: answer the app, take what it wrote, hand it to the streams.
        let now = StdInstant::now();
        for ip in net.poll(now, &mut conns) {
            out_pkts += 1;
            rx_bytes += ip.len() as u64;
            tun_write(fd, &mut tun_pending, &ip);
        }

        // Stream layer turn: timers, sends, and the wire.
        let now = StdInstant::now();
        conns[0].on_timers(now);
        conns[0].send_all(now);
        for p in conns[0].take_out() {
            sfx += 1;
            sfx_bytes += p.len() as u64;
            if let Err(e) = tunnel.send_stream(token, &p) {
                log(&format!("send_stream: {e}"));
            }
        }

        let net_ready = fds[1..main_fd_end].iter().any(|p| p.revents & libc::POLLIN != 0);
        if net_ready {
            let (ips, streams) = tunnel.poll_mixed(Duration::from_millis(0));
            for ip in ips {
                out_pkts += 1;
                rx_bytes += ip.len() as u64;
                raw_rx_bytes += ip.len() as u64;
                net.note_udp_in(&ip);
                tun_write(fd, &mut tun_pending, &ip);
            }
            for (t, data) in streams {
                if t == token {
                    sfrx += 1;
                    sfrx_bytes += data.len() as u64;
                    conns[0].receive(&data, StdInstant::now());
                }
            }
            // Same turn: flush whatever the streams just freed up.
            let now = StdInstant::now();
            conns[0].on_timers(now);
            conns[0].send_all(now);
            for p in conns[0].take_out() {
                sfx += 1;
                sfx_bytes += p.len() as u64;
                if let Err(e) = tunnel.send_stream(token, &p) {
                    log(&format!("send_stream: {e}"));
                }
            }
            for ip in net.poll(now, &mut conns) {
                out_pkts += 1;
                rx_bytes += ip.len() as u64;
                tun_write(fd, &mut tun_pending, &ip);
            }
        }
        // Lane sessions: poll each lane's UDP socket and stream relay.
        // A lane with no ready fd and no pending stream work is skipped:
        // `poll_mixed` on every lane each turn was O(lanes) syscalls even
        // when idle (plus per-lane net.poll below).
        let lane_has_work = |li: usize, fds: &[libc::pollfd]| -> bool {
            let (a, b) = lane_fd_ranges.get(li).copied().unwrap_or((0, 0));
            fds.get(a..b)
                .map(|r| r.iter().any(|p| p.revents & libc::POLLIN != 0))
                .unwrap_or(false)
        };
        for li in 0..lane_tunnels.len() {
            if lane_tunnels[li].is_dead() {
                continue;
            }
            if !lane_has_work(li, &fds) && conns.get_mut(li + 1).map(|c| {
                let now = StdInstant::now();
                !c.needs_poll(now)
            }).unwrap_or(true)
            {
                continue;
            }
            let (ips, streams) = lane_tunnels[li].poll_mixed(Duration::from_millis(0));
            for ip in ips {
                out_pkts += 1;
                rx_bytes += ip.len() as u64;
                raw_rx_bytes += ip.len() as u64;
                net.note_udp_in(&ip);
                tun_write(fd, &mut tun_pending, &ip);
            }
            for (t, data) in streams {
                if t == tokens[li + 1] {
                    sfrx += 1;
                    sfrx_bytes += data.len() as u64;
                    conns[li + 1].receive(&data, StdInstant::now());
                }
            }
            let now = StdInstant::now();
            conns[li + 1].on_timers(now);
            conns[li + 1].send_all(now);
            for p in conns[li + 1].take_out() {
                sfx += 1;
                sfx_bytes += p.len() as u64;
                if let Err(e) = lane_tunnels[li].send_stream(tokens[li + 1], &p) {
                    log(&format!("lane {} send_stream: {e}", li + 1));
                }
            }
        }
        // One stack turn after every lane's received stream bytes are in:
        // the loop used to call net.poll() once per lane, each time walking
        // every flow in the stack (O(lanes × flows)).
        if fds[1..main_fd_end].iter().any(|p| p.revents & libc::POLLIN != 0)
            || fds.iter().enumerate().any(|(i, p)| i >= 1 && p.revents & libc::POLLIN != 0)
        {
            for ip in net.poll(StdInstant::now(), &mut conns) {
                out_pkts += 1;
                rx_bytes += ip.len() as u64;
                tun_write(fd, &mut tun_pending, &ip);
            }
        }
        // A fetch job (speed test) rides the same streams as the flows.
        let mut fetch_done: Option<String> = None;
        if let Some(f) = fetch_job.as_mut() {
            let now = StdInstant::now();
            fetch_done = f.step(&mut conns[0], now);
        }
        if fetch_job.is_some() {
            let now = StdInstant::now();
            conns[0].on_timers(now);
            conns[0].send_all(now);
            for p in conns[0].take_out() {
                sfx += 1;
                sfx_bytes += p.len() as u64;
                if let Err(e) = tunnel.send_stream(token, &p) {
                    log(&format!("send_stream: {e}"));
                }
            }
            for ip in net.poll(now, &mut conns) {
                out_pkts += 1;
                rx_bytes += ip.len() as u64;
                tun_write(fd, &mut tun_pending, &ip);
            }
            if let Some(json) = fetch_done {
                if let Some(f) = fetch_job.take() {
                    f.job.deliver(json);
                }
            }
        }

        S_TUN_IN.store(in_pkts, Ordering::Relaxed);
        S_TUN_OUT.store(out_pkts, Ordering::Relaxed);
        S_V6.store(v6_skipped, Ordering::Relaxed);
        S_SIX.store(net.six_flows(), Ordering::Relaxed);
        S_TCP_IN.store(tcp_in, Ordering::Relaxed);
        S_FLOWS.store(net.flows() as u64, Ordering::Relaxed);
        S_DIRECTS.store(net.directs(), Ordering::Relaxed);
        S_DIRECT_TX.store(net.direct_tx(), Ordering::Relaxed);
        S_DIRECT_RX.store(net.direct_rx(), Ordering::Relaxed);
        S_SFX.store(sfx, Ordering::Relaxed);
        S_SFRX.store(sfrx, Ordering::Relaxed);
        S_SENT.store(tunnel.sent, Ordering::Relaxed);
        S_RECV.store(tunnel.recv, Ordering::Relaxed);
        S_TX_BYTES.store(tx_bytes, Ordering::Relaxed);
        S_RX_BYTES.store(rx_bytes, Ordering::Relaxed);
        S_SFX_BYTES.store(sfx_bytes, Ordering::Relaxed);
        S_SFRX_BYTES.store(sfrx_bytes, Ordering::Relaxed);
        S_RAW_TX_BYTES.store(raw_tx_bytes, Ordering::Relaxed);
        S_RAW_RX_BYTES.store(raw_rx_bytes, Ordering::Relaxed);
        if STATS_REQUESTED.swap(false, Ordering::AcqRel) {
            if let Ok(mut g) = S_PATHS_JSON.lock() {
                *g = tunnel.paths_json();
            }
            if let Ok(mut g) = S_HOPS_JSON.lock() {
                *g = tunnel.hops_json();
            }
            if let Ok(mut g) = S_FLOWS_JSON.lock() {
                *g = net.flow_json();
            }
            if let Ok(mut g) = S_DECISIONS_JSON.lock() {
                *g = net.decisions_json();
            }
            if let Ok(mut g) = S_DNS_STATS_JSON.lock() {
                *g = dns_desk.stats_json();
            }
            if let Ok(mut g) = S_DNS_DECISIONS_JSON.lock() {
                *g = dns_desk.decisions_json();
            }
            net.set_ip_rules(dns_desk.answer_routes().clone());
            if let Ok(mut g) = S_HOSTS_JSON.lock() {
                *g = net.hosts_json();
            }
            if let Ok(mut g) = S_APPS_JSON.lock() {
                *g = net.apps_json();
            }
            if let Ok(mut g) = S_OWNERS_PENDING.lock() {
                *g = net.pending_owners();
            }
            let (peak_buf, bp_events) = net.buffer_stats();
            let (lanes_active, lanes_retiring) = net.lane_counts();
            let rec = S_RECONNECTS.load(Ordering::Relaxed);
            let direct_slots = tsubasa_core::direct::active();
            if let Ok(mut g) = S_DIAG_JSON.lock() {
                *g = format!(
                    "{{\"peak_buf\":{},\"backpressure\":{},\"lanes_active\":{},\"lanes_retiring\":{},\"reconnects\":{},\"direct_slots\":{},\"tun_wait\":{}}}",
                    peak_buf,
                    bp_events,
                    lanes_active,
                    lanes_retiring,
                    rec,
                    direct_slots,
                    tun_pending.len(),
                );
            }
        }
        {
            let st = conns[0].stats();
            let age = if S_SESSION.load(Ordering::Relaxed) == 0 { 0 } else {
                now_unix().saturating_sub(S_SESSION_START.load(Ordering::Relaxed))
            };
            S_SESSION_AGE_S.store(age, Ordering::Relaxed);
            S_RTT_US.store(st.srtt.as_micros() as u64, Ordering::Relaxed);
            S_MIN_RTT_US.store(st.min_rtt.as_micros() as u64, Ordering::Relaxed);
            let loss = if st.loss.is_finite() && st.loss > 0.0 { st.loss } else { 0.0 };
            S_LOSS_PM.store((loss * 1000.0) as u64, Ordering::Relaxed);
            S_CWND.store(st.cwnd as u64, Ordering::Relaxed);
            S_SENT_PKTS.store(st.sent_packets, Ordering::Relaxed);
            S_DELIVERED.store(st.delivered_bytes, Ordering::Relaxed);
            S_LOST.store(st.lost, Ordering::Relaxed);
            S_REBUILT.store(st.rebuilt, Ordering::Relaxed);
            S_REPAIRED.store(st.repaired, Ordering::Relaxed);
            S_REPAIRS.store(st.repairs, Ordering::Relaxed);
            S_REPAIRS_LATE.store(st.repairs_late, Ordering::Relaxed);
            S_REPAIRS_OVER.store(st.repairs_over, Ordering::Relaxed);
            S_STRIPES.store(st.stripes, Ordering::Relaxed);
            S_STRIPE_PKTS.store(st.stripe_packets, Ordering::Relaxed);
            S_RTT_P50_US.store(st.rtt_p50_us, Ordering::Relaxed);
            S_RTT_P95_US.store(st.rtt_p95_us, Ordering::Relaxed);
            let bw = if st.bandwidth.is_finite() && st.bandwidth > 0.0 { st.bandwidth } else { 0.0 };
            S_BW.store(bw as u64, Ordering::Relaxed);
            let m = match st.mode { "drain" => 1, "probeBW" => 2, "probeRTT" => 3, _ => 0 };
            S_CC_MODE.store(m, Ordering::Relaxed);
        }
        for (i, t) in lane_tunnels.iter_mut().enumerate() {
            if t.is_dead() { continue; }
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
            let quiet = tunnel.quiet_for();
            match tunnel.reconnect_split() {
                Ok(()) => log(&format!(
                    "reconnect: background handshake started after {}s of silence",
                    quiet.as_secs()
                )),
                Err(e) => log(&format!("reconnect: {e}")),
            }
        }
        if tunnel.reconnecting() {
            match tunnel.poll_reconnect() {
                None => {}
                Some(Ok(())) => {
                    S_SESSION.store(tunnel.session.id(), Ordering::Relaxed);
                    S_SESSION_START.store(now_unix(), Ordering::Relaxed);
                    S_SESSION_AGE_S.store(0, Ordering::Relaxed);
                    log("session reconnected (background)");
                    S_RECONNECTS.fetch_add(1, Ordering::Relaxed);
                    for c in conns.iter_mut() { c.ping(); }
                }
                Some(Err(e)) => log(&format!("reconnect: {e}")),
            }
        }
        tunnel.idle_tick(Duration::from_millis(0));
    }
    if let Some(f) = fetch_job.take() {
        f.job.deliver("{\"ok\":false,\"error\":\"tunnel stopped\"}".to_string());
    }
    fetch::fail_queue("tunnel stopped");
    S_UP.store(false, Ordering::Relaxed);
    log("tunnel stopped");
}

/// Queue a hot switch: fills the same `HotCfg` the loop polls and sets the
/// switching flags. Both the JSON and the positional JNI entry points call
/// this so behaviour is identical.
#[cfg(target_os = "android")]
fn queue_hot(control: &Control, cfg: TunCfg) {
    let lanes_text = cfg.lanes_text.clone();
    let hot = HotCfg {
        server: cfg.server,
        password: cfg.password,
        sni: cfg.sni,
        split: cfg.split,
        domestic: cfg.domestic,
        paths: cfg.paths.max(1),
        rules_text: cfg.rules_text,
        lanes: parse_lanes(&lanes_text),
        lanes_text,
        fallback: cfg.fallback,
        look: cfg.look,
        transport: cfg.transport,
        fec: cfg.fec,
    };
    let mut pending = control.pending.lock().unwrap();
    if let Some(superseded) = pending.replace(hot) {
        control.release(superseded.fallback);
    }
    S_SWITCHING.store(true, Ordering::Relaxed);
    wake_engine();
    if let Ok(mut g) = S_SWITCH_ERROR.lock() {
        *g = None;
    }
}

#[cfg(target_os = "android")]
mod jni_api {
    use super::*;
    use jni::objects::{JClass, JString};
    use jni::sys::{jboolean, jint, jlong, jstring};
    use jni::JNIEnv;

    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeSetOsVersion(
        mut env: JNIEnv, _class: JClass, version: JString,
    ) {
        if let Ok(version) = env.get_string(&version) {
            tsubasa_core::resources::set_os_version(version.into());
        }
    }

    fn start(fd: jint, cfg: TunCfg) -> jlong {
        match start_session(fd, cfg) {
            Ok(session) => Box::into_raw(Box::new(session)) as jlong,
            Err(_) => 0,
        }
    }

    // The service calls this and nativeStop on the same Android main looper.
    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeReleasedRelays(
        env: JNIEnv, _class: JClass, handle: jlong,
    ) -> jstring {
        if handle == 0 { return std::ptr::null_mut(); }
        let session = unsafe { &*(handle as *const Session) };
        let mut released = session.control.released.lock().unwrap();
        let Ok(value) = env.new_string(released.join("\n")) else { return std::ptr::null_mut() };
        released.clear();
        value.into_raw()
    }

    /// Check one host against the rule set (manual rules + downloaded pack):
    /// returns {"verdict":"direct|proxy|block"} or {"verdict":""} when no
    /// domain rule matches (the flow would fall to the address / country set).
    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeTryName(
        mut env: JNIEnv,
        _class: JClass,
        rules: JString,
        host: JString,
    ) -> jstring {
        let rules_text: String = env
            .get_string(&rules)
            .map(|s| s.into())
            .unwrap_or_default();
        let host: String = env
            .get_string(&host)
            .map(|s| s.into())
            .unwrap_or_default();
        let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
        let all = collect_rules(&rules_text);
        let set = tsubasa_core::rules::RuleSet::parse(&all);
        let verdict = match if host.is_empty() { None } else { set.domain(&host) } {
            Some(tsubasa_core::rules::Action::Direct) => "direct",
            Some(tsubasa_core::rules::Action::Tunnel) => "proxy",
            Some(tsubasa_core::rules::Action::Block) => "block",
            Some(tsubasa_core::rules::Action::Lane(_)) => "",
            None => "",
        };
        let out = format!("{{\"verdict\":\"{verdict}\"}}");
        env.new_string(out)
            .map(|s| s.into_raw())
            .unwrap_or(std::ptr::null_mut())
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeSimulate(
        env: JNIEnv, _class: JClass, preset: jint, seed: jint, fec: jboolean,
    ) -> jstring {
        let json = tsubasa_core::simulation::run_json(preset as usize, u64::from(seed as u32), fec != 0);
        env.new_string(json).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
    }

    /// Rule diagnostics: duplicate and malformed lines in the rules text
    /// (with the same `collect_rules` expansion the core applies), for the
    /// rule editor's "为什么生效/重复规则" banner.
    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeRulesDiag(
        mut env: JNIEnv,
        _class: JClass,
        rules: JString,
    ) -> jstring {
        let rules_text: String = env
            .get_string(&rules)
            .map(|s| s.into())
            .unwrap_or_default();
        let all = collect_rules(&rules_text);
        let set = tsubasa_core::rules::RuleSet::diagnose(&all);
        env.new_string(set.diagnostics_json())
            .map(|s| s.into_raw())
            .unwrap_or(std::ptr::null_mut())
    }

    /// `names.probe`: ask the domestic resolver what address this name gets
    /// and whether that address is in the CN registry (domestic).
    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeProbeName(
        mut env: JNIEnv,
        _class: JClass,
        host: JString,
    ) -> jstring {
        let host: String = env
            .get_string(&host)
            .map(|s| s.into())
            .unwrap_or_default();
        let out = tsubasa_core::names::probe(host.trim());
        env.new_string(out)
            .map(|s| s.into_raw())
            .unwrap_or(std::ptr::null_mut())
    }

    /// One QUIC-look handshake against a node: handshake ms, or -1. The app's
    /// node list latency badge uses this instead of a TCP connect (the node
    /// listens on UDP only).
    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeProbe(
        mut env: JNIEnv,
        _class: JClass,
        server: JString,
        password: JString,
        sni: JString,
    ) -> jint {
        let server: String = env
            .get_string(&server)
            .map(|s| s.into())
            .unwrap_or_default();
        let password: String = env
            .get_string(&password)
            .map(|s| s.into())
            .unwrap_or_default();
        let sni: String = env
            .get_string(&sni)
            .map(|s| s.into())
            .unwrap_or_else(|_| "www.cloudflare.com".to_string());
        if server.is_empty() || password.is_empty() {
            return -1;
        }
        let psk = tsubasa_core::crypto::derive_psk(password.as_bytes());
        match tsubasa_core::probe::look_rtt(&server, psk, &sni, Duration::from_millis(1800)) {
            Some(ms) => ms.min(i32::MAX as u64) as jint,
            None => -1,
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeStart(
        mut env: JNIEnv,
        _class: JClass,
        fd: jint,
        cfg_json: JString,
    ) -> jlong {
        let json: String = env.get_string(&cfg_json).map(|s| s.into()).unwrap_or_default();
        let Ok(cfg) = parse_tun_cfg(&json) else { return 0 };
        start(fd, cfg)
    }

    /// Start from the legacy positional argument list (the 15-argument
    /// Kotlin shell). Kept so old shells keep working: builds the same
    /// TunCfg the JSON entry point does.
    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeStartArgs(
        mut env: JNIEnv,
        _class: JClass,
        fd: jint,
        server: JString,
        password: JString,
        sni: JString,
        split: JString,
        tun_addr: JString,
        domestic: JString,
        paths: jint,
        rules: JString,
        fallback: JString,
        lanes: JString,
        mtu: jint,
        fec: jboolean,
        look: JString,
        transport: JString,
    ) -> jlong {
        let get = |env: &mut JNIEnv, s: JString| -> String {
            env.get_string(&s).map(|v| v.into()).unwrap_or_default()
        };
        let mut cfg = TunCfg::default();
        cfg.server = get(&mut env, server);
        cfg.password = get(&mut env, password);
        let sni = get(&mut env, sni);
        if !sni.trim().is_empty() { cfg.sni = sni; }
        let split = get(&mut env, split);
        if !split.trim().is_empty() { cfg.split = split; }
        cfg.tun_addr = get(&mut env, tun_addr);
        let domestic = get(&mut env, domestic);
        if !domestic.trim().is_empty() { cfg.domestic = domestic; }
        cfg.paths = paths.max(1) as usize;
        cfg.rules_text = get(&mut env, rules);
        cfg.fallback = get(&mut env, fallback);
        cfg.lanes_text = get(&mut env, lanes);
        cfg.mtu = mtu.max(576) as usize;
        cfg.fec = fec != 0;
        cfg.look = get(&mut env, look);
        cfg.transport = get(&mut env, transport);
        start(fd, cfg)
    }

    /// Queue a switch on the live tunnel loop. Returns false when there is no
    /// live handle (the service then falls back to stop/start). Existing TCP
    /// flows stay on the old tunnel while the new primary/lanes handshake.
    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeHotSwitch(
        mut env: JNIEnv,
        _class: JClass,
        handle: jlong,
        cfg_json: JString,
    ) -> jboolean {
        if handle == 0 {
            return 0;
        }
        let json: String = env.get_string(&cfg_json).map(|s| s.into()).unwrap_or_default();
        let Ok(cfg) = parse_tun_cfg(&json) else { return 0 };
        if cfg.server.is_empty() || cfg.password.is_empty() {
            return 0;
        }
        let session = unsafe { &*(handle as *const Session) };
        if session.join.as_ref().is_none_or(JoinHandle::is_finished) { return 0; }
        queue_hot(&session.control, cfg);
        1
    }

    /// Legacy positional hot switch (same argument order as the old 15-arg
    /// start minus fd/tun_addr/mtu), kept for old Kotlin shells.
    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeHotSwitchArgs(
        mut env: JNIEnv,
        _class: JClass,
        handle: jlong,
        server: JString,
        password: JString,
        sni: JString,
        split: JString,
        domestic: JString,
        paths: jint,
        rules: JString,
        fallback: JString,
        lanes: JString,
        fec: jboolean,
        look: JString,
        transport: JString,
    ) -> jboolean {
        if handle == 0 {
            return 0;
        }
        let get = |env: &mut JNIEnv, s: JString| -> String {
            env.get_string(&s).map(|v| v.into()).unwrap_or_default()
        };
        let mut cfg = TunCfg::default();
        cfg.server = get(&mut env, server);
        cfg.password = get(&mut env, password);
        let sni = get(&mut env, sni);
        if !sni.trim().is_empty() { cfg.sni = sni; }
        let split = get(&mut env, split);
        if !split.trim().is_empty() { cfg.split = split; }
        let domestic = get(&mut env, domestic);
        if !domestic.trim().is_empty() { cfg.domestic = domestic; }
        cfg.paths = paths.max(1) as usize;
        cfg.rules_text = get(&mut env, rules);
        cfg.fallback = get(&mut env, fallback);
        cfg.lanes_text = get(&mut env, lanes);
        cfg.fec = fec != 0;
        cfg.look = get(&mut env, look);
        cfg.transport = get(&mut env, transport);
        if cfg.server.is_empty() || cfg.password.is_empty() {
            return 0;
        }
        let session = unsafe { &*(handle as *const Session) };
        if session.join.as_ref().is_none_or(JoinHandle::is_finished) { return 0; }
        queue_hot(&session.control, cfg);
        1
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeStats(
        env: JNIEnv,
        _class: JClass,
    ) -> jni::sys::jstring {
        match env.new_string(super::stats_json()) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeFlows(
        env: JNIEnv,
        _class: JClass,
    ) -> jni::sys::jstring {
        let s = super::S_FLOWS_JSON.lock().map(|g| g.clone()).unwrap_or_default();
        match env.new_string(if s.is_empty() { "[]".to_string() } else { s }) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeDecisions(
        env: JNIEnv,
        _class: JClass,
    ) -> jni::sys::jstring {
        let s = super::S_DECISIONS_JSON.lock().map(|g| g.clone()).unwrap_or_default();
        match env.new_string(if s.is_empty() { "[]".to_string() } else { s }) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeSetForeground(
        _env: JNIEnv,
        _class: JClass,
        on: jni::sys::jboolean,
    ) {
        super::S_FOREGROUND.store(on != 0, std::sync::atomic::Ordering::Relaxed);
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeHosts(
        env: JNIEnv,
        _class: JClass,
    ) -> jni::sys::jstring {
        let s = super::S_HOSTS_JSON.lock().map(|g| g.clone()).unwrap_or_default();
        match env.new_string(if s.is_empty() { "[]".to_string() } else { s }) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeApps(
        env: JNIEnv,
        _class: JClass,
    ) -> jni::sys::jstring {
        let s = super::S_APPS_JSON.lock().map(|g| g.clone()).unwrap_or_default();
        match env.new_string(if s.is_empty() { "[]".to_string() } else { s }) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeOwners(
        env: JNIEnv,
        _class: JClass,
    ) -> jni::sys::jstring {
        let s = super::S_OWNERS_PENDING.lock().map(|g| g.clone()).unwrap_or_default();
        match env.new_string(s) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeSetOwners(
        mut env: JNIEnv,
        _class: JClass,
        text: JString,
    ) {
        let t: String = env.get_string(&text).map(|s| s.into()).unwrap_or_default();
        if let Ok(mut g) = super::S_OWNERS_UPDATE.lock() {
            *g = Some(t);
            wake_engine();
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeLogs(
        env: JNIEnv,
        _class: JClass,
    ) -> jni::sys::jstring {
        match env.new_string(super::logs_text()) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    }

    /// The embedded China CIDR set's date and size for the split page.
    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeChnrouteInfo(
        env: JNIEnv,
        _class: JClass,
    ) -> jni::sys::jstring {
        let json = format!(
            "{{\"date\":\"{}\",\"count\":{}}}",
            tsubasa_core::chnroute::date(),
            tsubasa_core::chnroute::cidrs()
        );
        match env.new_string(json) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    }

    /// `{"cc":"cn","count":5515}` for the split page's home-country line.
    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeDomesticInfo(
        mut env: JNIEnv,
        _class: JClass,
        cc: JString,
    ) -> jni::sys::jstring {
        let cc: String = env.get_string(&cc).map(|s| s.into()).unwrap_or_default();
        let cc = cc.trim().to_ascii_lowercase();
        let json = match tsubasa_core::countries::normalize(&cc) {
            Some(code) => format!(
                "{{\"cc\":\"{}\",\"count\":{}}}",
                code,
                tsubasa_core::countries::count(&code)
            ),
            None => format!("{{\"cc\":\"{}\",\"count\":0}}", json_escape(&cc)),
        };
        match env.new_string(json) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    }

    /// Every country code the registries table has, for the picker.
    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeCountries(
        env: JNIEnv,
        _class: JClass,
    ) -> jni::sys::jstring {
        let mut out = String::from("[");
        for (i, c) in tsubasa_core::countries::codes().iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push('"');
            out.push_str(c);
            out.push('"');
        }
        out.push(']');
        match env.new_string(out) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    }

    fn to_jstring(env: &mut JNIEnv, s: &str) -> jni::sys::jstring {
        match env.new_string(s) {
            Ok(js) => js.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    }

    /// One HTTP/1.1 GET over a stream (`fetch.rs`): addr is "ip:port", the
    /// request is the raw HTTP request text. Returns the result JSON.
    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeFetch(
        mut env: JNIEnv,
        _class: JClass,
        addr: JString,
        request: JString,
        max_bytes: jint,
        timeout_ms: jlong,
        tls_host: JString,
    ) -> jni::sys::jstring {
        let addr: String = env.get_string(&addr).map(|s| s.into()).unwrap_or_default();
        let request: String = env
            .get_string(&request)
            .map(|s| s.into())
            .unwrap_or_default();
        let tls_host: String = env
            .get_string(&tls_host)
            .map(|s| s.into())
            .unwrap_or_default();
        if !S_UP.load(Ordering::Relaxed) {
            return to_jstring(&mut env, "{\"ok\":false,\"error\":\"tunnel not running\"}");
        }
        if addr.is_empty() || request.is_empty() {
            return to_jstring(&mut env, "{\"ok\":false,\"error\":\"bad fetch request\"}");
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
        to_jstring(&mut env, &json)
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_yamabiko_rust_RustTunnel_nativeStop(
        _env: JNIEnv,
        _class: JClass,
        handle: jlong,
    ) {
        if handle == 0 {
            return;
        }
        drop(unsafe { Box::from_raw(handle as *mut Session) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_requires_credentials_and_valid_unicode() {
        for invalid in [r#"{}"#, r#"{"server":"x"}"#, r#"{"server":"x","password":"\u1你界"}"#,
            r#"{"server":"x","password":"x"}junk"#, r#"{"server":"x","password":false}"#] {
            assert!(parse_tun_cfg(invalid).is_err());
        }
        let cfg = parse_tun_cfg(r#"{"server":"x","password":"密\ud83d\ude00","rules":"行","fec":false}"#).unwrap();
        assert_eq!(cfg.password, "密😀");
        assert_eq!(cfg.rules_text, "行");
        assert!(!cfg.fec);
    }

    #[test]
    fn reserve_reuses_holes_and_rejects_overflow() {
        assert_eq!(reserve_lanes(&[Tunnel::dead()], 2), Some(vec![1, 2]));
        assert_eq!(reserve_lanes(&[], 256), None);
    }

    #[test]
    fn tun_addr_splits_v4_and_v6() {
        assert_eq!(tun_local(""), [10, 9, 0, 2]);
        assert_eq!(tun_local("10.9.2.2/24,fd09::2/64"), [10, 9, 2, 2]);
        assert_eq!(tun_local("fd09::2/64,10.9.2.3/24"), [10, 9, 2, 3]);
        assert_eq!(tun_local6("10.9.2.2/24"), None);
        let mut want = [0u8; 16];
        want[0] = 0xfd;
        want[1] = 0x09;
        want[15] = 2;
        assert_eq!(tun_local6("10.9.2.2/24,fd09::2/64"), Some(want));
        assert_eq!(tun_local6("10.9.2.2/24,not-an-ip"), None);
    }

    #[test]
    fn domestic_only_known_countries() {
        assert_eq!(route_domestic("CN"), Some(*b"cn"));
        assert_eq!(route_domestic(" jp "), Some(*b"jp"));
        assert_eq!(route_domestic(""), None);
        assert_eq!(route_domestic("none"), None);
        assert_eq!(route_domestic("zz"), None);
        assert_eq!(route_domestic("cnn"), None);
    }

    #[test]
    fn fallback_ports_always_scan_standard_range() {
        let custom = fallback_ports(20638);
        assert_eq!(custom.len(), 8);
        assert!(custom.contains(&15300));
        assert!(custom.contains(&15307));

        let standard = fallback_ports(15303);
        assert_eq!(standard.len(), 7);
        assert!(!standard.contains(&15303));
        assert!(standard.contains(&15300));
    }

    #[test]
    fn reset_stats_drops_stale_path_snapshot() {
        S_PATHS_JSON
            .lock()
            .unwrap()
            .push_str("[{\"id\":0,\"active\":true,\"tx_bytes\":123}]");
        S_SESSION.store(7, Ordering::Relaxed);
        S_RECONNECTS.store(9, Ordering::Relaxed);
        *S_DIAG_JSON.lock().unwrap() = "stale".into();
        *S_LOOK.lock().unwrap() = Some("tls".into());
        reset_stats();
        assert!(S_PATHS_JSON.lock().unwrap().is_empty());
        assert_eq!(S_SESSION.load(Ordering::Relaxed), 0);
        assert!(!S_UP.load(Ordering::Relaxed));
        assert_eq!(S_RECONNECTS.load(Ordering::Relaxed), 0);
        assert!(S_DIAG_JSON.lock().unwrap().is_empty());
        assert!(S_LOOK.lock().unwrap().is_none());
    }
}
