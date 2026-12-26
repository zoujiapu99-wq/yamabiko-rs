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
