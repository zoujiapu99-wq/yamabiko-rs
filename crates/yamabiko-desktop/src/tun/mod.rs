//! Privileged system interfaces. Every successful route addition has an undo.
use std::io;
use std::net::Ipv4Addr;

#[derive(Debug, Clone)]
pub struct TunConfig {
    pub address: Ipv4Addr,
    pub prefix: u8,
    pub mtu: u16,
    pub server: Ipv4Addr,
}
impl TunConfig {
    pub fn validate(&self) -> io::Result<()> {
        if self.prefix > 32 || !(576..=1500).contains(&self.mtu) || self.server.is_unspecified() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid IPv4 TUN address, prefix, MTU or server"));
        }
        Ok(())
    }
}

#[cfg(unix)]
mod commands {
    use super::*;
    pub fn run(program: &str, args: &[String]) -> io::Result<String> {
        let result = std::process::Command::new(program).args(args).output()?;
        if !result.status.success() {
            return Err(io::Error::other(format!("{program} {}: {} (system VPN requires network administration privileges)", args.join(" "), String::from_utf8_lossy(&result.stderr).trim())));
        }
        Ok(String::from_utf8_lossy(&result.stdout).into_owned())
    }
    #[derive(Default)]
    pub struct Routes(Vec<(String, Vec<String>)>);
    impl Routes {
        pub fn add(&mut self, program: &str, args: Vec<String>, undo: Vec<String>) -> io::Result<()> {
            run(program, &args)?;
            self.0.push((program.into(), undo));
            Ok(())
        }
    }
    impl Drop for Routes {
        fn drop(&mut self) {
            for (program, args) in self.0.iter().rev() {
                if let Err(error) = run(program, args) { eprintln!("route cleanup: {error}"); }
            }
        }
    }
}
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::SystemTun;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::SystemTun;

/// Handles reserved for a future dynamically loaded Wintun session.
/// No driver is loaded and no routes are changed by this stub.
#[derive(Debug, Default)]
pub struct Wintun {
    pub adapter: Option<std::ptr::NonNull<std::ffi::c_void>>,
    pub session: Option<std::ptr::NonNull<std::ffi::c_void>>,
}
impl Wintun {
    pub fn create(_: &TunConfig) -> io::Result<Self> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "Windows system VPN is not implemented: Wintun driver/session and route integration are pending"))
    }
}
#[cfg(target_os = "windows")]
pub use Wintun as SystemTun;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_invalid_config_and_windows_stub() {
        let mut cfg = TunConfig { address: "10.9.0.2".parse().unwrap(), prefix: 24, mtu: 1380, server: "192.0.2.1".parse().unwrap() };
        assert!(cfg.validate().is_ok());
        assert_eq!(Wintun::create(&cfg).unwrap_err().kind(), io::ErrorKind::Unsupported);
        cfg.prefix = 33;
        assert!(cfg.validate().is_err());
    }
}
