//! Desktop offline tools. No privileged system networking is installed.
use std::cell::RefCell;
use std::ffi::{CString, c_char};
thread_local! { static RESULT: RefCell<CString> = RefCell::new(CString::new("{}").unwrap()); }
/// Result stays valid on the calling thread until the next invocation.
#[no_mangle]
pub extern "C" fn ym_desktop_simulate(preset: u32, seed: u32, fec: u32) -> *const c_char {
    let json = std::panic::catch_unwind(|| tsubasa_core::simulation::run_json(preset as usize, u64::from(seed), fec != 0))
        .unwrap_or_else(|_| "{\"passed\":false,\"error\":\"simulation panic\"}".into());
    RESULT.with(|slot| { *slot.borrow_mut() = CString::new(json).unwrap(); slot.borrow().as_ptr() })
}
