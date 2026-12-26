//! Foreground privileged helper; stdin EOF or SIGINT/SIGTERM stops the VPN.
#[cfg(unix)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::atomic::{AtomicBool, Ordering};
    static STOP: AtomicBool = AtomicBool::new(false);
    extern "C" fn stop(_: libc::c_int) { STOP.store(true, Ordering::Relaxed); }
    let file = std::env::args().nth(1).ok_or("usage: yamabiko-vpn CONFIG.json (stop with Ctrl-C or stdin EOF)")?;
    let config = std::fs::read_to_string(file)?;
    unsafe {
        libc::signal(libc::SIGINT, stop as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, stop as *const () as libc::sighandler_t);
    }
    let vpn = yamabiko_desktop::vpn::DesktopVpn::start(&config)?;
    std::thread::spawn(|| {
        use std::io::Read;
        let mut byte = [0];
        while std::io::stdin().read(&mut byte).is_ok_and(|n| n > 0) {}
        STOP.store(true, Ordering::Relaxed);
    });
    while !STOP.load(Ordering::Relaxed) && !vpn.is_finished() {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    eprintln!("{}", yamabiko_android::stats_json());
    drop(vpn);
    Ok(())
}
#[cfg(not(unix))]
fn main() {
    eprintln!("Windows system VPN is not implemented: Wintun integration is pending");
    std::process::exit(1);
}
