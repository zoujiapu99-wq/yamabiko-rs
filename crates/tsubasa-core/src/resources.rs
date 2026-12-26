//! On-demand process and interface measurements. Missing values stay null;
//! configured MTU and kernel version are never presented as mobile OS metrics.
use serde::Serialize;
use std::sync::Mutex;

static OS_VERSION: Mutex<Option<String>> = Mutex::new(None);

pub fn set_os_version(version: String) {
    if let Ok(mut slot) = OS_VERSION.lock() {
        *slot = (!version.trim().is_empty()).then(|| version.chars().take(128).collect());
    }
}

#[derive(Debug, Serialize)]
pub struct ResourceStats {
    pub sampled_at_ms: u64,
    pub rss_bytes: Option<u64>,
    pub fd_count: Option<u64>,
    pub os_version: Option<String>,
    pub effective_mtu: Option<u32>,
}

pub fn sample(interface: Option<&str>, local_ipv4: Option<[u8; 4]>) -> ResourceStats {
    let interface = interface.map(str::to_owned).or_else(|| local_ipv4.and_then(interface_for_ipv4));
    ResourceStats {
        sampled_at_ms: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default().as_millis().min(u64::MAX as u128) as u64,
        rss_bytes: resident_bytes(),
        fd_count: fd_count(),
        os_version: OS_VERSION.lock().ok().and_then(|s| s.clone()).or_else(system_version),
        effective_mtu: interface.as_deref().and_then(interface_mtu),
    }
}

pub fn attach(json: &str, resources: ResourceStats) -> String {
    let mut value: serde_json::Value = serde_json::from_str(json).unwrap_or_else(|_| serde_json::json!({}));
    if !value.is_object() { value = serde_json::json!({}); }
    value["resources"] = serde_json::to_value(resources).expect("resource metrics are JSON values");
    value.to_string()
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
fn parse_rss(status: &str) -> Option<u64> {
    let mut fields = status.lines().find_map(|line| line.strip_prefix("VmRSS:"))?.split_whitespace();
    let value = fields.next()?.parse::<u64>().ok()?;
    if fields.next()? != "kB" { return None; }
    value.checked_mul(1024)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn resident_bytes() -> Option<u64> { parse_rss(&std::fs::read_to_string("/proc/self/status").ok()?) }

#[cfg(target_vendor = "apple")]
fn resident_bytes() -> Option<u64> {
    let mut info: libc::mach_task_basic_info = unsafe { std::mem::zeroed() };
    let mut count = libc::MACH_TASK_BASIC_INFO_COUNT;
    let result = unsafe {
        libc::task_info(mach2::traps::mach_task_self(), libc::MACH_TASK_BASIC_INFO,
            (&mut info as *mut libc::mach_task_basic_info).cast(), &mut count)
    };
    (result == libc::KERN_SUCCESS).then_some(info.resident_size)
}
#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn resident_bytes() -> Option<u64> { None }

fn fd_count() -> Option<u64> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let path = "/proc/self/fd";
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let path = "/dev/fd";
    if let Some(count) = directory_fd_count(path) { return Some(count); }
    #[cfg(target_vendor = "apple")]
    {
        // iOS sandboxes may deny directory enumeration even for /dev/fd.
        let limit = unsafe { libc::getdtablesize() };
        if limit < 0 { return None; }
        let mut count = 0;
        for fd in 0..limit {
            if unsafe { libc::fcntl(fd, libc::F_GETFD) } >= 0 { count += 1; }
            else if std::io::Error::last_os_error().raw_os_error() != Some(libc::EBADF) { return None; }
        }
        Some(count)
    }
    #[cfg(not(target_vendor = "apple"))]
    { None }
}

fn directory_fd_count(path: &str) -> Option<u64> {
    // read_dir itself holds one descriptor while entries are enumerated.
    let count = std::fs::read_dir(path).ok()?.collect::<std::io::Result<Vec<_>>>().ok()?.len();
    Some(count.saturating_sub(1) as u64)
}

#[cfg(target_vendor = "apple")]
fn system_version() -> Option<String> {
    let mut bytes = [0u8; 128];
    let mut len = bytes.len();
    let rc = unsafe { libc::sysctlbyname(c"kern.osproductversion".as_ptr(), bytes.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    if rc != 0 || len == 0 || len > bytes.len() { return None; }
    Some(std::str::from_utf8(&bytes[..len]).ok()?.trim_end_matches('\0').to_string())
}
#[cfg(target_os = "linux")]
fn system_version() -> Option<String> {
    // Desktop only. Android receives Build.VERSION.RELEASE through JNI.
    let text = std::fs::read_to_string("/etc/os-release").ok()?;
    text.lines().find_map(|line| line.strip_prefix("PRETTY_NAME=")).map(|s| s.trim_matches('"').to_string())
}
#[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
fn system_version() -> Option<String> { None }

#[cfg(unix)]
struct Interfaces(*mut libc::ifaddrs);
#[cfg(unix)]
impl Interfaces {
    fn get() -> Option<Self> {
        let mut head = std::ptr::null_mut();
        (unsafe { libc::getifaddrs(&mut head) } == 0).then(|| Self(head))
    }
}
#[cfg(unix)]
impl Drop for Interfaces { fn drop(&mut self) { unsafe { libc::freeifaddrs(self.0) }; } }

#[cfg(unix)]
fn interface_for_ipv4(ip: [u8; 4]) -> Option<String> {
    let interfaces = Interfaces::get()?;
    let mut cursor = interfaces.0;
    while let Some(entry) = unsafe { cursor.as_ref() } {
        cursor = entry.ifa_next;
        if entry.ifa_addr.is_null() || entry.ifa_name.is_null() { continue; }
        if unsafe { (*entry.ifa_addr).sa_family as i32 } != libc::AF_INET { continue; }
        let addr = unsafe { &*(entry.ifa_addr as *const libc::sockaddr_in) };
        if addr.sin_addr.s_addr.to_ne_bytes() == ip {
            let name = unsafe { std::ffi::CStr::from_ptr(entry.ifa_name) }.to_str().ok()?;
            #[cfg(target_vendor = "apple")]
            if !name.starts_with("utun") { continue; }
            return Some(name.into());
        }
    }
    None
}
#[cfg(not(unix))]
fn interface_for_ipv4(_: [u8; 4]) -> Option<String> { None }

#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn interface_for_tun_fd(fd: std::os::fd::RawFd) -> Option<String> {
    let mut req: libc::ifreq = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(fd, libc::TUNGETIFF as _, &mut req) } < 0 { return None; }
    Some(unsafe { std::ffi::CStr::from_ptr(req.ifr_name.as_ptr()) }.to_str().ok()?.into())
}
#[cfg(target_os = "macos")]
pub fn interface_for_tun_fd(fd: std::os::fd::RawFd) -> Option<String> {
    let mut name = [0i8; libc::IFNAMSIZ];
    let mut len = name.len() as libc::socklen_t;
    if unsafe { libc::getsockopt(fd, libc::SYSPROTO_CONTROL, libc::UTUN_OPT_IFNAME, name.as_mut_ptr().cast(), &mut len) } < 0 { return None; }
    Some(unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) }.to_str().ok()?.into())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn interface_mtu(name: &str) -> Option<u32> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    if name.len() >= libc::IFNAMSIZ || name.contains('\0') { return None; }
    let raw = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
    if raw < 0 { return None; }
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut req: libc::ifreq = unsafe { std::mem::zeroed() };
    for (out, byte) in req.ifr_name.iter_mut().zip(name.bytes()) { *out = byte as _; }
    if unsafe { libc::ioctl(fd.as_raw_fd(), libc::SIOCGIFMTU as _, &mut req) } < 0 { return None; }
    let mtu = unsafe { req.ifr_ifru.ifru_mtu };
    (mtu > 0).then_some(mtu as u32)
}
#[cfg(target_vendor = "apple")]
fn interface_mtu(name: &str) -> Option<u32> {
    let interfaces = Interfaces::get()?;
    let mut cursor = interfaces.0;
    while let Some(entry) = unsafe { cursor.as_ref() } {
        cursor = entry.ifa_next;
        if entry.ifa_name.is_null() || entry.ifa_addr.is_null() || entry.ifa_data.is_null() { continue; }
        if unsafe { (*entry.ifa_addr).sa_family as i32 } != libc::AF_LINK { continue; }
        if unsafe { std::ffi::CStr::from_ptr(entry.ifa_name) }.to_bytes() != name.as_bytes() { continue; }
        let mtu = unsafe { (*(entry.ifa_data as *const libc::if_data)).ifi_mtu };
        return (mtu > 0).then_some(mtu);
    }
    None
}
#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn interface_mtu(_: &str) -> Option<u32> { None }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rss_units_and_missing_measurements() {
        assert_eq!(parse_rss("Name: test\nVmRSS:\t123 kB\n"), Some(125952));
        assert_eq!(parse_rss("VmRSS: 12 MB"), None);
        assert_eq!(parse_rss("VmRSS: 18446744073709551615 kB"), None);
        assert_eq!(parse_rss("VmSize: 100 kB"), None);
        let resources = sample(Some("no-such-tun"), None);
        assert_eq!(resources.effective_mtu, None);
        let value: serde_json::Value = serde_json::from_str(&attach("{\"up\":true}", resources)).unwrap();
        assert_eq!(value["up"], true);
        assert!(value["resources"]["effective_mtu"].is_null());
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn host_measurements_use_real_process_and_interface() {
        let s = sample(Some("lo"), None);
        assert!(s.rss_bytes.unwrap() > 0);
        assert!(s.fd_count.unwrap() >= 3);
        assert_eq!(s.effective_mtu, std::fs::read_to_string("/sys/class/net/lo/mtu").unwrap().trim().parse().ok());
    }
}
