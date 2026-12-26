use super::{commands::{run, Routes}, TunConfig};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

pub struct SystemTun {
    _routes: Routes,
    fd: OwnedFd,
    pub name: String,
}
impl AsRawFd for SystemTun { fn as_raw_fd(&self) -> i32 { self.fd.as_raw_fd() } }
impl SystemTun {
    pub fn create(cfg: &TunConfig) -> io::Result<Self> {
        cfg.validate()?;
        let server = cfg.server.to_string();
        let original = run("/sbin/route", &["-n".into(), "get".into(), server.clone()])?;
        let value = |key: &str| original.lines().find_map(|line| line.trim().strip_prefix(key).map(str::trim));
        let gateway = value("gateway:").filter(|s| s.parse::<std::net::Ipv4Addr>().is_ok());
        let interface = value("interface:").ok_or_else(|| io::Error::other("server route has no interface"))?;
        let raw = unsafe { libc::socket(libc::PF_SYSTEM, libc::SOCK_DGRAM, libc::SYSPROTO_CONTROL) };
        if raw < 0 { return Err(io::Error::last_os_error()); }
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        if unsafe { libc::fcntl(raw, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 { return Err(io::Error::last_os_error()); }
        let mut info: libc::ctl_info = unsafe { std::mem::zeroed() };
        for (out, byte) in info.ctl_name.iter_mut().zip(b"com.apple.net.utun_control") { *out = *byte as _; }
        if unsafe { libc::ioctl(raw, libc::CTLIOCGINFO, &mut info) } < 0 { return Err(io::Error::last_os_error()); }
        let mut addr: libc::sockaddr_ctl = unsafe { std::mem::zeroed() };
        addr.sc_len = std::mem::size_of_val(&addr) as u8;
        addr.sc_family = libc::AF_SYSTEM as u8;
        addr.ss_sysaddr = libc::AF_SYS_CONTROL as u16;
        addr.sc_id = info.ctl_id;
        // Unit zero asks the kernel to allocate an available utun.
        if unsafe { libc::connect(raw, (&addr as *const libc::sockaddr_ctl).cast(), std::mem::size_of_val(&addr) as _) } < 0 { return Err(io::Error::last_os_error()); }
        let mut name = [0i8; libc::IFNAMSIZ];
        let mut len = name.len() as libc::socklen_t;
        if unsafe { libc::getsockopt(raw, libc::SYSPROTO_CONTROL, libc::UTUN_OPT_IFNAME, name.as_mut_ptr().cast(), &mut len) } < 0 { return Err(io::Error::last_os_error()); }
        let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) }.to_string_lossy().into_owned();
        let mut tun = Self { _routes: Routes::default(), fd, name };
        let mask = std::net::Ipv4Addr::from(u32::MAX.checked_shl(32 - u32::from(cfg.prefix)).unwrap_or(0));
        run("/sbin/ifconfig", &[tun.name.clone(), "inet".into(), cfg.address.to_string(), cfg.address.to_string(), "netmask".into(), mask.to_string(), "mtu".into(), cfg.mtu.to_string(), "up".into()])?;
        let mut bypass = vec!["-n".into(), "add".into(), "-host".into(), server];
        if let Some(gateway) = gateway { bypass.push(gateway.into()); }
        else { bypass.extend(["-interface".into(), interface.into()]); }
        let mut undo = bypass.clone(); undo[1] = "delete".into();
        tun._routes.add("/sbin/route", bypass, undo)?;
        for cidr in ["0.0.0.0/1", "128.0.0.0/1"] {
            let add = vec!["-n".into(), "add".into(), "-net".into(), cidr.into(), "-interface".into(), tun.name.clone()];
            let mut undo = add.clone(); undo[1] = "delete".into();
            tun._routes.add("/sbin/route", add, undo)?;
        }
        Ok(tun)
    }
}
