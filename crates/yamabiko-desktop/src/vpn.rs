use std::io;

#[cfg(unix)]
pub struct DesktopVpn {
    stop: std::sync::mpsc::Sender<()>,
    join: Option<std::thread::JoinHandle<()>>,
}
#[cfg(unix)]
impl DesktopVpn {
    pub fn start(json: &str) -> io::Result<Self> {
        use std::net::ToSocketAddrs;
        use std::os::fd::AsRawFd;
        let mut cfg = tsubasa_core::config::parse_tunnel_config(json).map_err(io::Error::other)?;
        validate_mode(&cfg)?;
        let endpoint = cfg.server.to_socket_addrs()?.find(|a| a.is_ipv4())
            .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "desktop system VPN currently requires an IPv4 server"))?;
        cfg.server = endpoint.to_string();
        if cfg.tun_addr.is_empty() { cfg.tun_addr = "10.9.0.2/24".into(); }
        let (address, prefix) = cfg.tun_addr.split_once('/').unwrap_or((&cfg.tun_addr, "24"));
        let invalid = |_| io::Error::new(io::ErrorKind::InvalidInput, "desktop TUN requires one IPv4 CIDR address");
        let tun_cfg = crate::tun::TunConfig {
            address: address.parse().map_err(invalid)?,
            prefix: prefix.parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid TUN prefix"))?,
            mtu: cfg.mtu as u16,
            server: match endpoint.ip() { std::net::IpAddr::V4(ip) => ip, _ => unreachable!() },
        };
        let tun = crate::tun::SystemTun::create(&tun_cfg)?;
        let session = yamabiko_android::start_session(tun.as_raw_fd(), cfg)?;
        let (stop, recv) = std::sync::mpsc::channel();
        let join = std::thread::Builder::new().name("desktop-vpn".into()).spawn(move || {
            // Retain the interface until all data-plane fd users have exited.
            while !session.is_finished() {
                match recv.recv_timeout(std::time::Duration::from_millis(100)) {
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {},
                    _ => break,
                }
            }
            session.stop();
            drop(tun);
        })?;
        Ok(Self { stop, join: Some(join) })
    }
    pub fn is_finished(&self) -> bool { self.join.as_ref().is_none_or(|j| j.is_finished()) }
}
#[cfg(unix)]
impl Drop for DesktopVpn {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(join) = self.join.take() { let _ = join.join(); }
    }
}

// Route-based capture cannot safely support arbitrary direct sockets without
// per-socket bypass policy. Reject those configurations before any OS changes.
#[cfg(unix)]
fn validate_mode(cfg: &tsubasa_core::config::TunnelConfig) -> io::Result<()> {
    if cfg.split != "global" || !cfg.rules_text.trim().is_empty() || !cfg.lanes_text.trim().is_empty()
        || !cfg.fallback.is_empty() || cfg.transport == "tls" {
        return Err(io::Error::new(io::ErrorKind::Unsupported,
            "desktop VPN currently supports IPv4 global UDP mode only (split=global, no rules, lanes or TLS fallback)"));
    }
    Ok(())
}

#[cfg(not(unix))]
pub struct DesktopVpn;
#[cfg(not(unix))]
impl DesktopVpn {
    pub fn start(_: &str) -> io::Result<Self> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "Windows system VPN is not implemented: Wintun integration is pending"))
    }
    pub fn is_finished(&self) -> bool { true }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn unsupported_routes_are_rejected_before_os_changes() {
        let mut cfg = tsubasa_core::config::TunnelConfig::default();
        assert!(validate_mode(&cfg).is_err());
        cfg.split = "global".into();
        assert!(validate_mode(&cfg).is_ok());
        cfg.rules_text = "MATCH,DIRECT".into();
        assert!(validate_mode(&cfg).is_err());
    }
}
