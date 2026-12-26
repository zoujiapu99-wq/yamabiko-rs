use super::{commands::{run, Routes}, TunConfig};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};

pub struct SystemTun {
    // Roll back routes while the interface still exists.
    _routes: Routes,
    fd: OwnedFd,
    pub name: String,
}
impl AsRawFd for SystemTun { fn as_raw_fd(&self) -> i32 { self.fd.as_raw_fd() } }
impl SystemTun {
    pub fn create(cfg: &TunConfig) -> io::Result<Self> {
        cfg.validate()?;
        // Resolve the original next hop before adding the capture routes.
        let server = cfg.server.to_string();
        let original = run("ip", &["-j".into(), "route".into(), "get".into(), server.clone()])?;
        let routes: serde_json::Value = serde_json::from_str(&original)?;
        let route = &routes[0];
        let dev = route["dev"].as_str().ok_or_else(|| io::Error::other("server route has no interface"))?;
        let mut bypass = vec!["route".into(), "add".into(), format!("{server}/32")];
        if let Some(gateway) = route["gateway"].as_str() { bypass.extend(["via".into(), gateway.into()]); }
        bypass.extend(["dev".into(), dev.into()]);
        let fd: OwnedFd = std::fs::OpenOptions::new().read(true).write(true).open("/dev/net/tun")?.into();
        let mut req: libc::ifreq = unsafe { std::mem::zeroed() };
        for (out, byte) in req.ifr_name.iter_mut().zip(b"ym%d") { *out = *byte as _; }
        req.ifr_ifru.ifru_flags = (libc::IFF_TUN | libc::IFF_NO_PI) as _;
        if unsafe { libc::ioctl(fd.as_raw_fd(), libc::TUNSETIFF, &mut req) } < 0 { return Err(io::Error::last_os_error()); }
        let name = unsafe { std::ffi::CStr::from_ptr(req.ifr_name.as_ptr()) }.to_string_lossy().into_owned();
        let mut tun = Self { _routes: Routes::default(), fd, name };
        run("ip", &["address".into(), "add".into(), format!("{}/{}", cfg.address, cfg.prefix), "dev".into(), tun.name.clone()])?;
        run("ip", &["link".into(), "set".into(), "dev".into(), tun.name.clone(), "mtu".into(), cfg.mtu.to_string(), "up".into()])?;
        let mut undo = bypass.clone(); undo[1] = "del".into();
        tun._routes.add("ip", bypass, undo)?;
        for cidr in ["0.0.0.0/1", "128.0.0.0/1"] {
            let add = vec!["route".into(), "add".into(), cidr.into(), "dev".into(), tun.name.clone()];
            let mut undo = add.clone(); undo[1] = "del".into();
            tun._routes.add("ip", add, undo)?;
        }
        Ok(tun)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "run in an isolated network namespace with CAP_NET_ADMIN"]
    fn interface_and_routes_roll_back() {
        assert_eq!(std::env::var("YAMABIKO_TUN_TEST").as_deref(), Ok("isolated"));
        let ip = |args: &[&str]| run("ip", &args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        ip(&["link", "add", "uplink", "type", "dummy"]);
        ip(&["address", "add", "192.0.2.2/24", "dev", "uplink"]);
        ip(&["link", "set", "uplink", "up"]);
        ip(&["route", "add", "default", "via", "192.0.2.254"]);
        let before = ip(&["route", "show"]);
        let cfg = TunConfig { address: "10.9.0.2".parse().unwrap(), prefix: 24, mtu: 1380, server: "198.51.100.1".parse().unwrap() };
        let tun = SystemTun::create(&cfg).unwrap();
        let routes = ip(&["route", "show"]);
        assert!(routes.contains("128.0.0.0/1"));
        assert!(routes.contains("198.51.100.1 via 192.0.2.254"));
        assert!(ip(&["link", "show", &tun.name]).contains("mtu 1380"));
        let name = tsubasa_core::resources::interface_for_tun_fd(tun.as_raw_fd()).unwrap();
        assert_eq!(name, tun.name);
        assert_eq!(tsubasa_core::resources::sample(Some(&name), None).effective_mtu, Some(1380));
        drop(tun);
        assert_eq!(ip(&["route", "show"]), before);
        // Force the second capture route to fail: all earlier additions unwind.
        ip(&["route", "add", "128.0.0.0/1", "dev", "uplink"]);
        let before_failure = ip(&["route", "show"]);
        assert!(SystemTun::create(&cfg).is_err());
        assert_eq!(ip(&["route", "show"]), before_failure);
    }
}
