//! A one-shot HTTP/1.1 GET through the tunnel's stream layer — what the
//! dashboard's 节点测速 (speed test) and other "the app's own sockets are
//! outside the VPN" measurements use. The app's kernel sockets bypass the
//! tunnel (VpnService leaves this package out), so the only way to measure
//! from inside is to dial with the core's own streams: `Conn::open` to the
//! target, write a request, read the answer.
//!
//! `FetchJob` is handed to the tunnel loop (`run_tun`) through `QUEUE`; the
//! loop drives a `FetchDrive` state machine each turn (open → write request
//! → read headers/body → stop at Content-Length/the cap) and delivers one
//! JSON string back to the waiting JNI thread.

use std::io::{Read, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore};
use crate::stream::Conn;

/// Requests waiting for the tunnel loop to pick them up.
pub static QUEUE: Mutex<Vec<Arc<FetchJob>>> = Mutex::new(Vec::new());

pub struct FetchJob {
    /// "ip:port" the stream is opened to (the exit dials it).
    pub addr: String,
    pub request: Vec<u8>,
    pub max_bytes: usize,
    pub timeout_ms: u64,
    pub tls_host: Option<String>,
    out: Mutex<Option<String>>,
    cv: Condvar,
}

impl FetchJob {
    pub fn new(
        addr: String,
        request: Vec<u8>,
        max_bytes: usize,
        timeout_ms: u64,
        tls_host: Option<String>,
    ) -> FetchJob {
        FetchJob {
            addr,
            request,
            max_bytes,
            timeout_ms,
            tls_host,
            out: Mutex::new(None),
            cv: Condvar::new(),
        }
    }

    pub fn wait(&self, wait_ms: u64) -> String {
        let mut g = match self.out.lock() {
            Ok(g) => g,
            Err(_) => return json_err("fetch lock poisoned"),
        };
        let deadline = Instant::now() + std::time::Duration::from_millis(wait_ms);
        loop {
            if let Some(s) = g.take() {
                return s;
            }
            let now = Instant::now();
            if now >= deadline {
                return json_err("timeout waiting for the tunnel");
            }
            let (ng, to) = match self.cv.wait_timeout(g, deadline - now) {
                Ok(v) => v,
                Err(_) => return json_err("fetch lock poisoned"),
            };
            g = ng;
            if to.timed_out() && g.is_none() {
                return json_err("timeout waiting for the tunnel");
            }
        }
    }

    /// Hand the result JSON to the waiter (first caller wins).
    pub fn deliver(&self, json: String) {
        if let Ok(mut g) = self.out.lock() {
            if g.is_none() {
                *g = Some(json);
            }
        }
        self.cv.notify_all();
    }
}

pub fn submit(job: Arc<FetchJob>) {
    if let Ok(mut q) = QUEUE.lock() {
        q.push(job);
        crate::engine::notify();
    }
}

/// Fail every queued (not yet picked up) request, e.g. when the loop stops.
pub fn fail_queue(msg: &str) {
    if let Ok(mut q) = QUEUE.lock() {
        for j in q.drain(..) {
            j.deliver(json_err(msg));
        }
    }
}

fn json_err(msg: &str) -> String {
    format!("{{\"ok\":false,\"error\":\"{}\"}}", esc(msg))
}

fn esc(s: &str) -> String {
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

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// The state machine for one job, owned by the tunnel loop.
pub struct FetchDrive {
    pub job: Arc<FetchJob>,
    stream: u64,
    sent: usize,
    started: Instant,
    head: Vec<u8>,
    head_done: bool,
    status: u16,
    content_len: Option<u64>,
    ttfb_ms: u64,
    body_bytes: u64,
    /// Chunked transfer decoding: the raw bytes on the wire carry chunk
    /// size lines and CRLFs; counting those as payload made an HTTP test
    /// read a few percent fast. We keep a small state machine so
    /// `body_bytes` is payload only, and `wire_bytes` is what went over
    /// the tunnel (this is what the user pays for and what the cap uses).
    chunked: bool,
    /// Feed state for chunk framing: 0 = reading size line, 1 = in data,
    /// 2 = after data CRLF, 3 = trailers, 4 = done; `chunk_rem` is what is left of the
    /// current chunk.
    chunk_state: u8,
    chunk_rem: u64,
    chunk_line: Vec<u8>,
    wire_bytes: u64,
    err: String,
    tls: Option<ClientConnection>,
    tls_out: Vec<u8>,
    tls_sent: usize,
    tls_init: bool,
}

impl FetchDrive {
    pub fn new(job: Arc<FetchJob>, now: Instant) -> FetchDrive {
        FetchDrive {
            job,
            stream: 0,
            sent: 0,
            started: now,
            head: Vec::new(),
            head_done: false,
            status: 0,
            content_len: None,
            ttfb_ms: 0,
            body_bytes: 0,
            chunked: false,
            chunk_state: 0,
            chunk_rem: 0,
            chunk_line: Vec::new(),
            wire_bytes: 0,
            err: String::new(),
            tls: None,
            tls_out: Vec::new(),
            tls_sent: 0,
            tls_init: false,
        }
    }

    pub fn next_deadline(&self) -> Instant {
        if self.stream == 0 { return Instant::now(); }
        self.started + std::time::Duration::from_millis(self.job.timeout_ms + 1)
    }

    /// One turn: drive the stream and return the result JSON once finished.
    pub fn step(&mut self, conn: &mut Conn, now: Instant) -> Option<String> {
        if self.stream == 0 {
            self.started = now;
            self.stream = conn.open(&self.job.addr);
            if self.stream == 0 {
                return Some(self.finish(conn, now, Some("cannot open a stream")));
            }
            return None;
        }
        if self.job.tls_host.is_some() {
            self.drive_tls(conn, now);
        } else {
            self.drive_plain(conn, now);
        }
        if self.head_done && self.err.is_empty() {
            if self.status != 200 {
                self.err = format!("the test file answered {}", self.status);
            } else if (self.chunked && self.chunk_state == 4) || self.wire_bytes >= self.job.max_bytes as u64 {
                self.err = String::new();
                return Some(self.finish(conn, now, None));
            }
        }
        if !self.err.is_empty() {
            return Some(self.finish(conn, now, Some(&self.err.clone())));
        }
        let elapsed_ms = now.duration_since(self.started).as_millis() as u64;
        if elapsed_ms > self.job.timeout_ms {
            return Some(self.finish(conn, now, Some("timeout")));
        }
        if conn.stream_finished(self.stream) {
            if !self.head_done {
                return Some(self.finish(conn, now, Some("closed before a response")));
            }
            if self.chunked && self.chunk_state != 4 {
                return Some(self.finish(conn, now, Some("chunked body ended early")));
            }
            if let Some(cl) = self.content_len {
                if self.body_bytes < cl {
                    return Some(self.finish(conn, now, Some("body ended early")));
                }
            }
            return Some(self.finish(conn, now, None));
        }
        if conn.is_closed() {
            return Some(self.finish(conn, now, Some("tunnel closed")));
        }
        None
    }

    fn drive_plain(&mut self, conn: &mut Conn, now: Instant) {
        // Request -> stream. No half-close here: a FIN right behind the open
        // makes the far end reject the stream (a request still goes out fine).
        while self.sent < self.job.request.len() && self.err.is_empty() {
            let req = &self.job.request;
            let n = conn.write(self.stream, &req[self.sent..], false);
            if n == 0 {
                break;
            }
            self.sent += n;
        }
        // Stream -> response.
        while let Some(d) = conn.read(self.stream) {
            self.feed(&d, now);
        }
    }

    fn tls_config() -> ClientConfig {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        // Keep the ring provider selected by all mobile manifests. rustls now
        // deprecates this provider for lacking PQ, not for an API replacement;
        // switching native crypto toolchains belongs in a separate migration.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        ClientConfig::builder_with_provider(std::sync::Arc::new(provider))
            .with_safe_default_protocol_versions().expect("ring supports the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth()
    }

    fn drive_tls(&mut self, conn: &mut Conn, now: Instant) {
        if !self.tls_init {
            self.tls_init = true;
            let host = self
                .job
                .tls_host
                .as_deref()
                .unwrap_or("")
                .to_string();
            match ServerName::try_from(host) {
                Ok(name) => match ClientConnection::new(Arc::new(Self::tls_config()), name) {
                    Ok(t) => self.tls = Some(t),
                    Err(e) => self.err = format!("tls: {e}"),
                },
                Err(e) => self.err = format!("tls name: {e}"),
            }
        }
        let Some(mut tls) = self.tls.take() else {
            return;
        };
        // Encrypted bytes from the tunnel -> rustls.
        while let Some(d) = conn.read(self.stream) {
            let mut rd: &[u8] = &d;
            while !rd.is_empty() {
                match tls.read_tls(&mut rd) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(e) => {
                        self.err = format!("tls read: {e}");
                        break;
                    }
                }
                // Drain each record before feeding another; otherwise
                // rustls's deframer buffer fills up under a fast download.
                if let Err(e) = tls.process_new_packets() {
                    self.err = format!("tls: {e}");
                    break;
                }
                // Drain decrypted bytes before the next record; rustls's
                // plaintext buffer is small and fills under a fast download.
                let mut plain = [0u8; 16 * 1024];
                loop {
                    match tls.reader().read(&mut plain) {
                        Ok(0) => break,
                        Ok(n) => self.feed(&plain[..n], now),
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(e) => {
                            self.err = format!("tls read: {e}");
                            break;
                        }
                    }
                }
            }
            if !self.err.is_empty() {
                break;
            }
        }
        // Handshake done -> write the request into the TLS stream.
        if self.err.is_empty() && !tls.is_handshaking() && self.sent < self.job.request.len() {
            let req = &self.job.request;
            match tls.writer().write(&req[self.sent..]) {
                Ok(n) => self.sent += n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => self.err = format!("tls write: {e}"),
            }
        }
        // Plaintext response -> the HTTP parser.
        if self.err.is_empty() {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match tls.reader().read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => self.feed(&buf[..n], now),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) => {
                        self.err = format!("tls read: {e}");
                        break;
                    }
                }
            }
        }
        // Any TLS output (handshake, request, alerts) -> tunnel.
        while tls.wants_write() {
            let mut out = Vec::new();
            if let Err(e) = tls.write_tls(&mut out) {
                self.err = format!("tls flush: {e}");
                break;
            }
            self.tls_out.extend_from_slice(&out);
        }
        while self.tls_sent < self.tls_out.len() {
            let n = conn.write(self.stream, &self.tls_out[self.tls_sent..], false);
            if n == 0 {
                break;
            }
            self.tls_sent += n;
        }
        if self.tls_sent >= self.tls_out.len() {
            self.tls_out.clear();
            self.tls_sent = 0;
        }
        self.tls = Some(tls);
    }

    fn feed(&mut self, d: &[u8], now: Instant) {
        if !self.head_done {
            self.head.extend_from_slice(d);
            if let Some(p) = find_sub(&self.head, b"\r\n\r\n") {
                let hdr = self.head[..p].to_vec();
                self.parse_head(&hdr);
                self.ttfb_ms = now.duration_since(self.started).as_millis() as u64;
                let body = self.head[p + 4..].to_vec();
                self.head.clear();
                self.head_done = true;
                self.feed_body(&body, now);
            } else if self.head.len() > 32 * 1024 {
                self.err = "response headers too large".into();
            }
            return;
        }
        self.feed_body(d, now);
    }

    /// Body bytes after the header: count payload only. For chunked
    /// responses strip the chunk-size lines and trailing CRLFs so the
    /// reported throughput is payload, not framing.
    fn feed_body(&mut self, mut d: &[u8], _now: Instant) {
        self.wire_bytes += d.len() as u64;
        if !self.chunked {
            self.body_bytes += d.len() as u64;
            return;
        }
        while !d.is_empty() && self.err.is_empty() {
            match self.chunk_state {
                0 | 2 | 3 => {
                    let byte = d[0];
                    d = &d[1..];
                    self.chunk_line.push(byte);
                    if self.chunk_line.len() > 8192 {
                        self.err = "chunk framing line too long".into();
                        return;
                    }
                    if byte != b'\n' { continue; }
                    if !self.chunk_line.ends_with(b"\r\n") {
                        self.err = "invalid chunk CRLF".into(); return;
                    }
                    let line = &self.chunk_line[..self.chunk_line.len() - 2];
                    match self.chunk_state {
                        0 => {
                            let size = line.split(|b| *b == b';').next().unwrap_or_default();
                            let parsed = std::str::from_utf8(size).ok()
                                .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
                                .and_then(|s| u64::from_str_radix(s, 16).ok());
                            let Some(size) = parsed else { self.err = "invalid chunk size".into(); return; };
                            self.chunk_rem = size;
                            self.chunk_state = if size == 0 { 3 } else { 1 };
                        }
                        2 => {
                            if !line.is_empty() { self.err = "invalid chunk delimiter".into(); return; }
                            self.chunk_state = 0;
                        }
                        _ => {
                            if line.is_empty() { self.chunk_state = 4; }
                            else if !line.contains(&b':') { self.err = "invalid chunk trailer".into(); return; }
                        }
                    }
                    self.chunk_line.clear();
                }
                1 => {
                    let take = std::cmp::min(d.len() as u64, self.chunk_rem) as usize;
                    self.body_bytes += take as u64;
                    self.chunk_rem -= take as u64;
                    d = &d[take..];
                    if self.chunk_rem == 0 { self.chunk_state = 2; }
                }
                _ => return,
            }
        }
    }

    fn parse_head(&mut self, hdr: &[u8]) {
        let t = String::from_utf8_lossy(hdr);
        let mut lines = t.split("\r\n");
        if let Some(first) = lines.next() {
            let mut it = first.split_whitespace();
            let _ver = it.next();
            self.status = it
                .next()
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(0);
        }
        for l in lines {
            if let Some((k, v)) = l.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    self.content_len = v.trim().parse::<u64>().ok();
                } else if k.trim().eq_ignore_ascii_case("transfer-encoding")
                    && v.to_ascii_lowercase().contains("chunked")
                {
                    self.chunked = true;
                }
            }
        }
    }

    fn finish(&mut self, conn: &mut Conn, now: Instant, err: Option<&str>) -> String {
        conn.close_stream(self.stream);
        let ms = now.duration_since(self.started).as_millis() as u64;
        if let Some(e) = err {
            return format!(
                "{{\"ok\":false,\"status\":{},\"bytes\":{},\"ms\":{},\"ttfb_ms\":{},\"error\":\"{}\"}}",
                self.status,
                self.body_bytes,
                ms,
                self.ttfb_ms,
                esc(e)
            );
        }
        let secs = ms as f64 / 1000.0;
        let mbps = if secs > 0.0 {
            self.body_bytes as f64 * 8.0 / 1e6 / secs
        } else {
            0.0
        };
        format!(
            "{{\"ok\":true,\"status\":{},\"bytes\":{},\"ms\":{},\"ttfb_ms\":{},\"mbps\":{:.2},\"error\":\"\"}}",
            self.status, self.body_bytes, ms, self.ttfb_ms, mbps
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_drive() -> FetchDrive {
        let job = Arc::new(FetchJob::new(
            "127.0.0.1:1".to_string(),
            Vec::new(),
            1 << 20,
            10_000,
            None,
        ));
        FetchDrive::new(job, Instant::now())
    }

    #[test]
    fn chunked_framing_is_not_counted_as_payload() {
        let mut d = mk_drive();
        d.head_done = true;
        d.chunked = true;
        // "5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n" -> payload "hello world" = 11
        let wire = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        // feed in awkward slices to exercise the state machine: each byte
        // of the wire is delivered exactly once, in 1/3/2/7/4-byte slices.
        let cuts = [1usize, 3, 2, 7, 4];
        let mut i = 0usize;
        let mut k = 0usize;
        while i < wire.len() {
            let cut = cuts[k % cuts.len()];
            k += 1;
            let j = std::cmp::min(i + cut, wire.len());
            d.feed_body(&wire[i..j], Instant::now());
            i = j;
        }
        assert_eq!(d.body_bytes, 11, "payload must be hello world only");
        assert_eq!(d.wire_bytes, wire.len() as u64);
    }
    #[test]
    fn chunked_trailers_and_invalid_framing() {
        for wire in [b"0\r\nX-Test: yes\r\n\r\n".as_slice(), b"1\r\nx\r\n0\r\n\r\n"] {
            let mut d = mk_drive(); d.chunked = true;
            for byte in wire { d.feed_body(&[*byte], Instant::now()); }
            assert_eq!(d.chunk_state, 4);
            assert!(d.err.is_empty());
        }
        for wire in [b"wat\r\n".as_slice(), b"1\r\nx!\r\n", b"0\r\nbad\r\n"] {
            let mut d = mk_drive(); d.chunked = true;
            d.feed_body(wire, Instant::now());
            assert!(!d.err.is_empty());
        }
        let mut d = mk_drive(); d.chunked = true;
        d.feed_body(b"0\r\nX-Test: yes\r\n", Instant::now());
        assert_eq!(d.chunk_state, 3, "must wait for final trailer CRLF");
    }

}
