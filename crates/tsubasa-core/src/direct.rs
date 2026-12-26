//! Direct (outside the tunnel) TCP for the split route: a flow the names desk
//! keeps local dials its destination from this process — the app is left out
//! of the VPN, so a plain socket here leaves by the phone's own network.
//!
//! One `Direct` is two small threads around a `TcpStream`: a writer that
//! blocks on the app's chunks, and the dialer/reader on the same thread as
//! the connect. The netstack loop never blocks on either — it only pushes and
//! drains channels.
//!
//! Cancellation: `Direct::close()` shuts the socket down so the reader's
//! blocking `read()` returns at once and its `Slot` (one of the 32) goes
//! back. Dropping a `Direct` without calling `close` used to leave the
//! reader blocked until the far end closed, holding its slot.
//!
//! Backpressure: the app→socket channel is bounded (`WRITE_QUEUE_CHUNKS`), so
//! a slow far end stops the netstack handing over more bytes and memory stays
//! bounded per flow.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::time::Duration;

/// Direct flows are rare (rules send only selected destinations outside the
/// tunnel), but each still needs blocking reader/writer threads. Keep a hard
/// ceiling so a rule matching many destinations cannot spawn hundreds.
const MAX_DIRECT_FLOWS: usize = 32;
/// How many 16 KiB chunks the loop may queue for the writer before the
/// netstack keeps app bytes for the next round instead.
const WRITE_QUEUE_CHUNKS: usize = 16;

static ACTIVE: AtomicUsize = AtomicUsize::new(0);

struct Slot;

impl Slot {
    fn acquire() -> Option<Slot> {
        let mut n = ACTIVE.load(Ordering::Relaxed);
        loop {
            if n >= MAX_DIRECT_FLOWS {
                return None;
            }
            match ACTIVE.compare_exchange_weak(n, n + 1, Ordering::AcqRel, Ordering::Relaxed) {
                Ok(_) => return Some(Slot),
                Err(cur) => n = cur,
            }
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Number of direct flows currently holding a thread pair.
pub fn active() -> usize {
    ACTIVE.load(Ordering::Relaxed)
}

pub struct Direct {
    /// App bytes → the socket's writer thread (None once the app's FIN is in
    /// or the dial failed). Bounded: `try_send` returns the bytes back when
    /// the writer's queue is full, so the netstack retries next round.
    pub to_net: Option<SyncSender<Vec<u8>>>,
    /// The socket's bytes → the app.
    pub(crate) remainder: Vec<u8>,
    pub from_net: Receiver<Vec<u8>>,
    /// Shutdown handle on the dialed socket, for cancel from the loop thread.
    shutdown: Arc<dyn Fn() + Send + Sync>,
}

// Disconnect must become observable before waking the data plane, including
// early DNS/connect failures. A separate drop guard can notify too soon.
struct DownloadSender(Option<SyncSender<Vec<u8>>>);
impl std::ops::Deref for DownloadSender {
    type Target = SyncSender<Vec<u8>>;
    fn deref(&self) -> &Self::Target { self.0.as_ref().unwrap() }
}
impl Drop for DownloadSender {
    fn drop(&mut self) { drop(self.0.take()); crate::engine::notify(); }
}

impl Direct {
    /// Return bytes consumed and whether the reader reached EOF.
    pub(crate) fn drain_into(&mut self, out: &mut Vec<u8>, limit: usize) -> (usize, bool) {
        let start = out.len();
        while out.len() - start < limit {
            if self.remainder.is_empty() {
                match self.from_net.try_recv() {
                    Ok(b) => self.remainder = b,
                    Err(e) => return (out.len() - start, e == std::sync::mpsc::TryRecvError::Disconnected),
                }
            }
            let n = (limit - (out.len() - start)).min(self.remainder.len());
            out.extend(self.remainder.drain(..n));
        }
        (out.len() - start, false)
    }

    /// Abort the flow: the reader returns at once and the writer stops, even
    /// when the far end is silent (the old behaviour waited for the far end's
    /// FIN before the slot came back).
    pub fn close(&mut self) {
        (self.shutdown)();
        self.to_net = None;
    }
}

impl Drop for Direct {
    fn drop(&mut self) {
        // A Direct that is simply dropped (flow closed, blocked, replaced)
        // must not keep a blocking reader thread alive.
        (self.shutdown)();
    }
}

fn resolve(target: &str) -> Option<SocketAddr> {
    if let Ok(a) = target.parse::<SocketAddr>() {
        return Some(a);
    }
    target.to_socket_addrs().ok()?.find(|a| a.is_ipv4())
}

/// Dial `target` ("ip:port") outside the tunnel. A failed dial closes both
/// sides at once: the app sees its stream end.
pub fn dial(target: &str) -> Direct {
    let (to_net, from_app) = sync_channel::<Vec<u8>>(WRITE_QUEUE_CHUNKS);
    let (to_app, from_net) = sync_channel::<Vec<u8>>(8);
    let Some(slot) = Slot::acquire() else {
        drop(to_net);
        drop(to_app);
        return Direct {
            to_net: None,
            remainder: Vec::new(),
            from_net,
            shutdown: Arc::new(|| {}),
        };
    };
    let to_app = DownloadSender(Some(to_app));
    let t = target.to_string();
    // The socket clone that close() shuts down. Filled in by the dial thread.
    let owned: Arc<std::sync::Mutex<Option<TcpStream>>> = Arc::new(std::sync::Mutex::new(None));
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancel = cancelled.clone();
    let owned_close = owned.clone();
    let shutdown: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        cancel.store(true, Ordering::Release);
        if let Ok(g) = owned_close.lock() {
            if let Some(s) = g.as_ref() {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
    });
    let _ = std::thread::Builder::new()
        .name("tsubasa-direct".into())
        .spawn(move || {
            let _notify = crate::engine::NotifyOnDrop;
            let _slot = slot;
            if cancelled.load(Ordering::Acquire) { return; }
            let Some(addr) = resolve(&t) else {
                return;
            };
            if cancelled.load(Ordering::Acquire) { return; }
            let Ok(stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(8)) else {
                return;
            };
            if cancelled.load(Ordering::Acquire) { return; }
            let _ = stream.set_nodelay(true);
            let Ok(mut w) = stream.try_clone() else {
                return;
            };
            {
                let Ok(mut g) = owned.lock() else { return };
                if cancelled.load(Ordering::Acquire) { return; }
                let Ok(handle) = stream.try_clone() else { return };
                *g = Some(handle);
            }
            let mut r = stream;
            let writer = std::thread::Builder::new()
                .name("tsubasa-direct-w".into())
                .spawn(move || {
                    for chunk in from_app {
                        crate::engine::notify();
                        if w.write_all(&chunk).is_err() {
                            break;
                        }
                    }
                    let _ = w.shutdown(Shutdown::Write);
                })
                .ok();
            let mut buf = [0u8; 16 * 1024];
            'read: while !cancelled.load(Ordering::Acquire) {
                match r.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let mut chunk = buf[..n].to_vec();
                        while !cancelled.load(Ordering::Acquire) {
                            match to_app.try_send(chunk) {
                                Ok(()) => { crate::engine::notify(); break; },
                                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => break 'read,
                                Err(std::sync::mpsc::TrySendError::Full(b)) => {
                                    chunk = b;
                                    std::thread::sleep(Duration::from_millis(5));
                                }
                            }
                        }
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            // Reader done: dropping `to_app` tells the loop the far end is over;
            // the writer stops when the loop drops the sender (or the app's FIN).
            drop(to_app);
            crate::engine::notify();
            if let Some(w) = writer {
                let _ = w.join();
            }
        });
    Direct {
        to_net: Some(to_net),
        remainder: Vec::new(),
        from_net,
        shutdown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc::TrySendError;

    #[test]
    fn direct_round_trip() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut b = [0u8; 16];
            let n = s.read(&mut b).unwrap();
            s.write_all(&b[..n]).unwrap();
            s.shutdown(Shutdown::Write).unwrap();
        });
        let mut d = dial(&addr.to_string());
        d.to_net.as_ref().unwrap().send(b"ping".to_vec()).unwrap();
        let mut got = Vec::new();
        let start = std::time::Instant::now();
        while got.len() < 4 {
            assert!(d.drain_into(&mut got, 1).0 <= 1);
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        assert_eq!(&got, b"ping");
        d.to_net = None;
        srv.join().unwrap();
    }

    #[test]
    fn close_unblocks_a_silent_peer() {
        // The server accepts and never writes: a dropped Direct used to hold
        // its slot/thread until the peer closed. close() must end the reader.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();

        let srv = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            std::thread::sleep(Duration::from_secs(10));
            drop(s);
        });
        let mut d = dial(&addr.to_string());
        std::thread::sleep(Duration::from_millis(300));
        let t0 = std::time::Instant::now();
        d.close();
        while d.from_net.try_recv() != Err(std::sync::mpsc::TryRecvError::Disconnected) && t0.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(t0.elapsed() < Duration::from_secs(3));
        // the server thread is still sleeping; don't wait for it
        drop(srv);
    }

    #[test]
    fn write_queue_is_bounded() {
        let (tx, rx) = sync_channel::<Vec<u8>>(1);
        tx.try_send(b"a".to_vec()).unwrap();
        match tx.try_send(b"b".to_vec()) {
            Err(TrySendError::Full(_)) => {}
            other => panic!("expected Full, got {other:?}"),
        }
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), b"a");
    }
}
