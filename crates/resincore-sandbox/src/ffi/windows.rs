//! Windows: the token, job and mitigation queries of `lockdown`, and the registry probe.
//!
//! Each function takes and returns safe types (`io::Result`, plain integers). The spawn
//! attributes themselves (AppContainer, job, start-up mitigations) live in `resincore-platform`.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_INFORMATION_CLASS,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenCapabilities, TokenIntegrityLevel,
    TokenIsAppContainer,
};
use windows_sys::Win32::System::JobObjects::{
    JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_UILIMIT_DESKTOP, JOB_OBJECT_UILIMIT_DISPLAYSETTINGS, JOB_OBJECT_UILIMIT_EXITWINDOWS,
    JOB_OBJECT_UILIMIT_GLOBALATOMS, JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_READCLIPBOARD,
    JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
    JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicUIRestrictions, JobObjectExtendedLimitInformation, QueryInformationJobObject,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_VOLATILE, RegCloseKey, RegCreateKeyExW,
    RegDeleteKeyW,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessMitigationPolicy, OpenProcessToken, PROCESS_MITIGATION_POLICY,
    ProcessDynamicCodePolicy, ProcessExtensionPointDisablePolicy, ProcessFontDisablePolicy,
    ProcessImageLoadPolicy, ProcessSignaturePolicy, ProcessStrictHandleCheckPolicy,
    ProcessSystemCallDisablePolicy, SetProcessMitigationPolicy,
};

use crate::TokenState;

fn last_error() -> io::Error {
    io::Error::last_os_error()
}

/// UI limits `resincore-platform` puts on a sandbox job (all of `JOB_OBJECT_UILIMIT_*` that
/// `windows-sys` names).
const JOB_UI_LIMITS: u32 = JOB_OBJECT_UILIMIT_DESKTOP
    | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
    | JOB_OBJECT_UILIMIT_EXITWINDOWS
    | JOB_OBJECT_UILIMIT_GLOBALATOMS
    | JOB_OBJECT_UILIMIT_HANDLES
    | JOB_OBJECT_UILIMIT_READCLIPBOARD
    | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
    | JOB_OBJECT_UILIMIT_WRITECLIPBOARD;

/// Mitigations `lockdown` switches on (if `prepare_spawn` has not already) and verifies:
/// `(step name, policy, flag bits)`. Each of these policies is one 32-bit flags word
/// (`winnt.h`, `PROCESS_MITIGATION_*_POLICY`).
pub(crate) const RUNTIME_MITIGATIONS: [(&str, PROCESS_MITIGATION_POLICY, u32); 6] = [
    // ProhibitDynamicCode (ACG): no executable memory can be created or changed.
    ("dynamic code policy (ACG)", ProcessDynamicCodePolicy, 0b1),
    // RaiseExceptionOnInvalidHandleReference | HandleExceptionsPermanentlyEnabled.
    ("strict handle checks", ProcessStrictHandleCheckPolicy, 0b11),
    // DisableExtensionPoints (AppInit DLLs, IMEs, hooks).
    (
        "extension point policy",
        ProcessExtensionPointDisablePolicy,
        0b1,
    ),
    // MicrosoftSignedOnly (CIG): only Microsoft-signed images load from now on.
    ("signed image policy (CIG)", ProcessSignaturePolicy, 0b1),
    // NoRemoteImages | NoLowMandatoryLabelImages | PreferSystem32Images.
    ("image load policy", ProcessImageLoadPolicy, 0b111),
    // DisableNonSystemFonts.
    ("font policy", ProcessFontDisablePolicy, 0b1),
];

/// `DisallowWin32kSystemCalls` of `PROCESS_MITIGATION_SYSTEM_CALL_DISABLE_POLICY`.
pub(crate) const WIN32K_MITIGATION: (&str, PROCESS_MITIGATION_POLICY, u32) =
    ("win32k lockdown", ProcessSystemCallDisablePolicy, 0b1);

/// The flags word of a mitigation policy of this process.
fn mitigation_get(policy: PROCESS_MITIGATION_POLICY) -> io::Result<u32> {
    let mut flags = 0u32;
    // SAFETY: every policy passed here is a single 32-bit flags word, and `flags` is a valid,
    // writable buffer of exactly that size; the pseudo-handle names this process.
    let ok = unsafe {
        GetProcessMitigationPolicy(
            GetCurrentProcess(),
            policy,
            (&raw mut flags).cast(),
            size_of::<u32>(),
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(flags)
}

/// Makes sure every bit of `bits` is set in `policy`: sets it if it is not, then reads it
/// back. Mitigations can only be tightened, so setting never weakens another bit.
pub(crate) fn ensure_mitigation(policy: PROCESS_MITIGATION_POLICY, bits: u32) -> io::Result<()> {
    if mitigation_get(policy)? & bits == bits {
        return Ok(());
    }
    // SAFETY: as in `mitigation_get`; the call only reads the 32-bit `bits`.
    let ok =
        unsafe { SetProcessMitigationPolicy(policy, (&raw const bits).cast(), size_of::<u32>()) };
    if ok == 0 {
        return Err(last_error());
    }
    let now = mitigation_get(policy)?;
    if now & bits != bits {
        return Err(io::Error::other(format!(
            "policy {policy} is {now:#x} after asking for {bits:#x}"
        )));
    }
    Ok(())
}

/// Checks that this process sits in a job with the limits of `resincore-platform`'s sandbox
/// job: one active process, killed on job close, every UI limit.
pub(crate) fn check_job() -> io::Result<()> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // SAFETY: a null job handle queries the job this process belongs to (the innermost when
    // nested); `limits` is a writable buffer of the stated size; the length out-param is
    // optional.
    let ok = unsafe {
        QueryInformationJobObject(
            ptr::null_mut(),
            JobObjectExtendedLimitInformation,
            (&raw mut limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    let basic = limits.BasicLimitInformation;
    let need = JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if basic.LimitFlags & need != need || basic.ActiveProcessLimit != 1 {
        return Err(io::Error::other(format!(
            "job limits {:#x} with an active-process limit of {}",
            basic.LimitFlags, basic.ActiveProcessLimit
        )));
    }
    let mut ui = JOBOBJECT_BASIC_UI_RESTRICTIONS::default();
    // SAFETY: as above, with a `JOBOBJECT_BASIC_UI_RESTRICTIONS` buffer.
    let ok = unsafe {
        QueryInformationJobObject(
            ptr::null_mut(),
            JobObjectBasicUIRestrictions,
            (&raw mut ui).cast(),
            size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    if ui.UIRestrictionsClass & JOB_UI_LIMITS != JOB_UI_LIMITS {
        return Err(io::Error::other(format!(
            "job UI limits {:#x}",
            ui.UIRestrictionsClass
        )));
    }
    Ok(())
}

/// A token information class read into a buffer of `u64` words (8-byte aligned, so the
/// structures inside can be read in place).
fn token_info(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
    let mut len = 0u32;
    // SAFETY: a null buffer of size 0 asks only for the needed length, written to `len`; the
    // call is expected to fail with ERROR_INSUFFICIENT_BUFFER.
    unsafe { GetTokenInformation(token.as_raw_handle(), class, ptr::null_mut(), 0, &mut len) };
    if len == 0 {
        return Err(last_error());
    }
    let words = (len as usize).div_ceil(size_of::<u64>()).max(1);
    let mut buf = vec![0u64; words];
    let size = u32::try_from(words * size_of::<u64>())
        .map_err(|_| io::Error::other("token information too large"))?;
    // SAFETY: `buf` is writable for `size >= len` bytes and 8-byte aligned; `len` is a local.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            buf.as_mut_ptr().cast(),
            size,
            &mut len,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(buf)
}

/// AppContainer membership, integrity level and capability count of this process's token.
pub(crate) fn token_state() -> io::Result<TokenState> {
    let mut raw: HANDLE = ptr::null_mut();
    // SAFETY: the pseudo-handle names this process; `raw` receives a new token handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err(last_error());
    }
    if raw.is_null() {
        return Err(io::Error::other("no token handle"));
    }
    // SAFETY: `raw` is a token handle OpenProcessToken just opened for us; nothing else owns it.
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };

    let is_app_container = token_info(&token, TokenIsAppContainer)?;
    let app_container = is_app_container.first().is_some_and(|w| *w as u32 != 0);

    let label = token_info(&token, TokenIntegrityLevel)?;
    if label.len() * size_of::<u64>() < size_of::<TOKEN_MANDATORY_LABEL>() {
        return Err(io::Error::other("short integrity label"));
    }
    // SAFETY: the buffer is 8-byte aligned and holds a TOKEN_MANDATORY_LABEL (size checked)
    // whose SID pointer points into the same buffer, which lives until the end of this
    // function; the sub-authority index is below the SID's own count.
    let integrity_rid = unsafe {
        let sid = label
            .as_ptr()
            .cast::<TOKEN_MANDATORY_LABEL>()
            .read()
            .Label
            .Sid;
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            0
        } else {
            *GetSidSubAuthority(sid, u32::from(count) - 1)
        }
    };

    let caps = token_info(&token, TokenCapabilities)?;
    // TOKEN_GROUPS starts with its 32-bit GroupCount (the low half of the first word on a
    // little-endian machine).
    let capability_count = caps.first().map_or(0, |w| *w as u32);
    Ok(TokenState {
        app_container,
        integrity_rid,
        capability_count,
    })
}

/// Creates (then deletes again) a volatile key under `HKEY_CURRENT_USER\Software`. Succeeds
/// only if the sandbox fails to stop registry writes.
pub(crate) fn registry_write_probe() -> io::Result<()> {
    let subkey: Vec<u16> = "Software\\ResinCoreSandboxProbe"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut key: HKEY = ptr::null_mut();
    // SAFETY: a predefined root key, a NUL-terminated subkey, no class, no security
    // attributes; `key` is a valid out-parameter and the disposition out-parameter is
    // optional.
    let err = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            ptr::null(),
            REG_OPTION_VOLATILE,
            KEY_WRITE,
            ptr::null(),
            &mut key,
            ptr::null_mut(),
        )
    };
    if err != 0 {
        return Err(io::Error::from_raw_os_error(err as i32));
    }
    // SAFETY: `key` was just opened and is closed once; the probe key is then removed by name.
    unsafe {
        RegCloseKey(key);
        RegDeleteKeyW(HKEY_CURRENT_USER, subkey.as_ptr());
    }
    Ok(())
}
