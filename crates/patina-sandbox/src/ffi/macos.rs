//! macOS: Seatbelt (`sandbox_init` with an SBPL profile string) and the bootstrap name lookup
//! of the keychain probe. Both live in `libSystem`, which every binary links.

use std::ffi::{CStr, CString, c_char, c_int};
use std::io;
use std::ptr;

#[allow(non_camel_case_types)]
type mach_port_t = u32;
#[allow(non_camel_case_types)]
type kern_return_t = c_int;

unsafe extern "C" {
    // <sandbox.h>; deprecated in the SDK headers but still the call every sandboxed
    // application uses for a profile string (`flags` 0).
    fn sandbox_init(profile: *const c_char, flags: u64, errorbuf: *mut *mut c_char) -> c_int;
    fn sandbox_free_error(errorbuf: *mut c_char);

    // <servers/bootstrap.h>, <mach/mach_init.h>, <mach/mach_port.h>.
    #[allow(non_upper_case_globals)]
    static bootstrap_port: mach_port_t;
    #[allow(non_upper_case_globals)]
    static mach_task_self_: mach_port_t;
    fn bootstrap_look_up(
        bp: mach_port_t,
        service_name: *const c_char,
        sp: *mut mach_port_t,
    ) -> kern_return_t;
    fn mach_port_deallocate(task: mach_port_t, name: mach_port_t) -> kern_return_t;
}

/// Applies the SBPL `profile` to this process for the rest of its life (every thread).
pub(crate) fn apply_profile(profile: &str) -> io::Result<()> {
    let profile = CString::new(profile)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "profile holds a NUL byte"))?;
    let mut error: *mut c_char = ptr::null_mut();
    // SAFETY: `profile` is NUL-terminated and outlives the call; `error` is a valid
    // out-pointer that the call leaves null or sets to a string we free below.
    let r = unsafe { sandbox_init(profile.as_ptr(), 0, &mut error) };
    if r == 0 {
        return Ok(());
    }
    let message = if error.is_null() {
        "sandbox_init failed".to_owned()
    } else {
        // SAFETY: on failure `error` is a NUL-terminated string owned by libsandbox; it is
        // copied, then freed exactly once with the matching function.
        unsafe {
            let m = CStr::from_ptr(error).to_string_lossy().into_owned();
            sandbox_free_error(error);
            m
        }
    };
    Err(io::Error::other(message))
}

/// Looks up the Mach service `name` through the bootstrap server: `Ok` if this process may
/// talk to it (the send right is released at once).
pub(crate) fn mach_lookup(name: &CStr) -> io::Result<()> {
    let mut port: mach_port_t = 0;
    // SAFETY: `bootstrap_port` is set by libSystem before `main` and only read here; `name` is
    // NUL-terminated and `port` is a valid out-pointer.
    let kr = unsafe { bootstrap_look_up(bootstrap_port, name.as_ptr(), &mut port) };
    if kr != 0 {
        return Err(io::Error::other(format!("bootstrap_look_up returned {kr}")));
    }
    // SAFETY: `port` is a send right this call just gave us; it is released once.
    unsafe {
        mach_port_deallocate(mach_task_self_, port);
    }
    Ok(())
}
