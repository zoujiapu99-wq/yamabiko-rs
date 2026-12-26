//! Shared event-loop building blocks. Platform adapters retain ownership of
//! their TUN/NetworkExtension lifecycle and pass socket readiness here.
#[cfg(unix)]
mod wake {
    use std::io;
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::net::UnixDatagram;
    use std::time::Duration;

    pub struct EventWake {
        reader: UnixDatagram,
        writer: UnixDatagram,
    }

    impl EventWake {
        pub fn new() -> io::Result<Self> {
            let (reader, writer) = UnixDatagram::pair()?;
            reader.set_nonblocking(true)?;
            writer.set_nonblocking(true)?;
            Ok(Self { reader, writer })
        }

        /// A full socket already means readable: coalesced wakeups are safe.
        pub fn signal(&self) { let _ = self.writer.send(&[1]); }
        pub fn raw_fd(&self) -> RawFd { self.reader.as_raw_fd() }
        pub fn drain(&self) {
            let mut buf = [0; 256];
            while self.reader.recv(&mut buf).is_ok() {}
        }

        pub fn wait(&self, sockets: impl IntoIterator<Item = RawFd>, timeout: Duration,
                    scratch: &mut Vec<libc::pollfd>) -> io::Result<()> {
            scratch.clear();
            scratch.push(libc::pollfd { fd: self.reader.as_raw_fd(), events: libc::POLLIN, revents: 0 });
            scratch.extend(sockets.into_iter().map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }));
            // Round up sub-millisecond deadlines to avoid a busy spin.
            let ms = timeout.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32;
            let rc = unsafe { libc::poll(scratch.as_mut_ptr(), scratch.len() as libc::nfds_t, ms) };
            if rc < 0 { return Err(io::Error::last_os_error()); }
            if scratch[0].revents & libc::POLLIN != 0 {
                let mut buf = [0; 256];
                while self.reader.recv(&mut buf).is_ok() {}
            }
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn wake_and_network_events_interrupt_wait() {
            let wake = EventWake::new().unwrap();
            let mut fds = Vec::new();
            wake.signal();
            wake.wait([], Duration::from_secs(1), &mut fds).unwrap();
            assert_ne!(fds[0].revents & libc::POLLIN, 0);
            let (a, b) = UnixDatagram::pair().unwrap();
            b.send(&[7]).unwrap();
            wake.wait([a.as_raw_fd()], Duration::from_secs(1), &mut fds).unwrap();
            assert_ne!(fds[1].revents & libc::POLLIN, 0);
            wake.wait([], Duration::ZERO, &mut fds).unwrap();
            assert_eq!(fds[0].revents, 0, "wake must be drained");
        }
    }
}
#[cfg(unix)]
pub use wake::EventWake;

/// A rebuilt deadline queue has no stale entries after replacing a connection.
#[derive(Default)]
pub struct TimerQueue(std::collections::BinaryHeap<std::cmp::Reverse<std::time::Instant>>);
impl TimerQueue {
    pub fn clear(&mut self) { self.0.clear(); }
    pub fn schedule(&mut self, deadline: Option<std::time::Instant>) {
        if let Some(deadline) = deadline { self.0.push(std::cmp::Reverse(deadline)); }
    }
    pub fn next_deadline(&self) -> Option<std::time::Instant> { self.0.peek().map(|d| d.0) }
    pub fn timeout(&self, now: std::time::Instant) -> std::time::Duration {
        self.next_deadline().map_or(std::time::Duration::from_secs(i32::MAX as u64 / 1000),
            |due| due.saturating_duration_since(now))
    }
}

type Notifier = std::sync::Arc<dyn Fn() + Send + Sync>;
static NOTIFIER: std::sync::Mutex<Option<Notifier>> = std::sync::Mutex::new(None);
/// One engine owns the process data plane; workers publish before notifying it.
pub fn set_notifier(notifier: Notifier) {
    *NOTIFIER.lock().unwrap_or_else(|e| e.into_inner()) = Some(notifier);
}
pub fn notify() {
    let callback = NOTIFIER.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(callback) = callback { callback(); }
}
pub struct NotifyOnDrop;
impl Drop for NotifyOnDrop { fn drop(&mut self) { notify(); } }

#[cfg(test)]
mod timer_tests {
    use super::*;
    use std::time::{Duration, Instant};
    #[test]
    fn nearest_deadline_and_replacement() {
        let now = Instant::now();
        let mut timers = TimerQueue::default();
        timers.schedule(Some(now + Duration::from_secs(15)));
        timers.schedule(Some(now + Duration::from_millis(2)));
        assert_eq!(timers.timeout(now), Duration::from_millis(2));
        assert_eq!(timers.timeout(now + Duration::from_secs(1)), Duration::ZERO);
        timers.clear();
        assert!(timers.next_deadline().is_none());
    }
}
