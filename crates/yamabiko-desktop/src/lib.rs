//! Desktop simulation and privileged system VPN lifecycle.
pub mod tun;
pub mod vpn;
use std::cell::RefCell;
use std::ffi::{CString, c_char};
thread_local! { static RESULT: RefCell<CString> = RefCell::new(CString::new("{}").unwrap()); }
/// Result stays valid on the calling thread until the next invocation.
#[no_mangle]
pub extern "C" fn ym_desktop_simulate(preset: u32, seed: u32, fec: u32) -> *const c_char {
    #[cfg(unix)]
    let json = std::panic::catch_unwind(|| tsubasa_core::simulation::run_json(preset as usize, u64::from(seed), fec != 0))
        .unwrap_or_else(|_| "{\"passed\":false,\"error\":\"simulation panic\"}".into());
    #[cfg(not(unix))]
    let json = {
        let _ = (preset, seed, fec);
        "{\"passed\":false,\"error\":\"Windows native simulation is not implemented\"}".to_string()
    };
    RESULT.with(|slot| { *slot.borrow_mut() = CString::new(json).unwrap(); slot.borrow().as_ptr() })
}

static VPN: std::sync::Mutex<Option<vpn::DesktopVpn>> = std::sync::Mutex::new(None);

fn result(json: String) -> *const c_char {
    RESULT.with(|slot| {
        *slot.borrow_mut() = CString::new(json).expect("JSON has no literal NUL");
        slot.borrow().as_ptr()
    })
}

/// Starts a system VPN. Result is JSON, valid until the next call on this thread.
/// # Safety
/// `config` must point to a valid NUL-terminated UTF-8 string for this call.
#[no_mangle]
pub unsafe extern "C" fn ym_desktop_vpn_start(config: *const c_char) -> *const c_char {
    let start = || -> Result<(), String> {
        if config.is_null() { return Err("config is null".into()); }
        let text = unsafe { std::ffi::CStr::from_ptr(config) }.to_str().map_err(|e| e.to_string())?;
        let mut vpn = VPN.lock().map_err(|_| "VPN lock poisoned")?;
        if vpn.as_ref().is_some_and(|v| !v.is_finished()) { return Err("VPN already running".into()); }
        *vpn = None;
        *vpn = Some(vpn::DesktopVpn::start(text).map_err(|e| e.to_string())?);
        Ok(())
    };
    let value = match start() {
        Ok(()) => serde_json::json!({"ok": true}),
        Err(error) => serde_json::json!({"ok": false, "error": error}),
    };
    result(value.to_string())
}
#[no_mangle]
pub extern "C" fn ym_desktop_vpn_stop() {
    if let Ok(mut vpn) = VPN.lock() { *vpn = None; }
}
#[no_mangle]
pub extern "C" fn ym_desktop_vpn_stats() -> *const c_char {
    #[cfg(unix)]
    { result(yamabiko_android::stats_json()) }
    #[cfg(not(unix))]
    { result(serde_json::json!({"up": false, "err": "Windows system VPN is not implemented"}).to_string()) }
}
