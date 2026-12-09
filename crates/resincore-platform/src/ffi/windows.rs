//! Windows: every call into `kernel32`/`user32`/`advapi32`/`userenv` that the crate makes.
//!
//! Each function takes and returns safe types (`OwnedHandle`, slices, `io::Result`); the raw
//! handle values never leave this module except as plain integers for command-line tokens.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_BROKEN_PIPE,
    ERROR_INSUFFICIENT_BUFFER, ERROR_NO_DATA, GENERIC_ALL, GENERIC_EXECUTE, GENERIC_READ,
    GetHandleInformation, GlobalFree, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, LocalFree,
    SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT,
    SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP,
    TRUSTEE_W,
};
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
    DACL_SECURITY_INFORMATION, EqualSid, FreeSid, GetAce, GetAclInformation, INHERIT_ONLY_ACE,
    NO_INHERITANCE, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, ReadFile, WriteFile,
};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_UILIMIT_DESKTOP,
    JOB_OBJECT_UILIMIT_DISPLAYSETTINGS, JOB_OBJECT_UILIMIT_EXITWINDOWS,
    JOB_OBJECT_UILIMIT_GLOBALATOMS, JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_READCLIPBOARD,
    JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
    JOBOBJECT_BASIC_LIMIT_INFORMATION, JOBOBJECT_BASIC_UI_RESTRICTIONS,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicUIRestrictions,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, GMEM_MOVEABLE, GlobalAlloc, GlobalLock,
    GlobalSize, GlobalUnlock, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE,
    UnmapViewOfFile,
};
use windows_sys::Win32::System::Pipes::{CreatePipe, PeekNamedPipe};
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    PROCESS_MEMORY_COUNTERS_EX2,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DETACHED_PROCESS,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
    STARTUPINFOEXW, STARTUPINFOW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};
use windows_sys::Win32::System::Time::{
    DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation,
    GetDynamicTimeZoneInformationEffectiveYears, GetTimeZoneInformationForYear,
    TIME_ZONE_ID_INVALID, TIME_ZONE_INFORMATION,
};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetClientRect, HTCAPTION, HTMAXBUTTON, HTTOP, HTTOPLEFT, HTTOPRIGHT, IsZoomed,
    NCCALCSIZE_PARAMS, SM_CXPADDEDBORDER, SM_CYSIZEFRAME, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST,
    WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE,
};

use crate::caption::{CaptionNotice, CaptionShared, NcHit};
use crate::timezone::{WinTransition, WinZone, WinZoneRule};

/// `CF_UNICODETEXT` (`windows-sys` puts it behind the `Win32_System_Ole` feature, which pulls in
/// much more than this one constant).
const CF_UNICODETEXT: u32 = 13;

/// Buffer size hint for each direction of an anonymous pipe.
const PIPE_BUFFER: u32 = 64 * 1024;

fn last_error() -> io::Error {
    io::Error::last_os_error()
}

fn is_error(e: &io::Error, code: u32) -> bool {
    e.raw_os_error() == Some(code as i32)
}

/// Takes ownership of a handle the OS just returned to us.
fn owned(h: HANDLE) -> io::Result<OwnedHandle> {
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    // SAFETY: `h` is a valid handle that a successful OS call just created for this process;
    // no other owner exists, so `OwnedHandle` may close it exactly once.
    Ok(unsafe { OwnedHandle::from_raw_handle(h) })
}

/// The integer value of a handle, for a command-line token.
pub(crate) fn raw_value(h: &OwnedHandle) -> u64 {
    h.as_raw_handle() as usize as u64
}

/// Takes ownership of a handle a parent passed to this process by inheritance.
///
/// The caller (`handle::OsHandle::from_arg`) guarantees each value is adopted at most once per
/// process. The handle is checked with `GetHandleInformation` and made non-inheritable again so
/// it does not leak into grandchildren.
pub(crate) fn adopt_inherited(value: u64) -> io::Result<OwnedHandle> {
    // Real handle values are small multiples of 4; pseudo-handles (-1, -2, ...) and 0 are not
    // handles that can be owned.
    if value == 0 || value % 4 != 0 || value > u64::from(u32::MAX) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a handle value",
        ));
    }
    let h = value as usize as HANDLE;
    let mut flags = 0u32;
    // SAFETY: `GetHandleInformation` only reads the handle table entry for `h` and writes
    // `flags`, a valid local; an invalid value makes it fail without side effects.
    if unsafe { GetHandleInformation(h, &mut flags) } == 0 {
        return Err(last_error());
    }
    // SAFETY: `h` names an open handle of this process (checked above) that the parent handed
    // over by inheritance; the claim registry ensures nothing else in the process owns it.
    let owned = unsafe { OwnedHandle::from_raw_handle(h) };
    set_inherit(owned.as_raw_handle(), false)?;
    Ok(owned)
}

/// Sets or clears `HANDLE_FLAG_INHERIT`.
pub(crate) fn set_inherit(h: RawHandle, inherit: bool) -> io::Result<()> {
    let flags = if inherit { HANDLE_FLAG_INHERIT } else { 0 };
    // SAFETY: `h` is borrowed from a live `OwnedHandle` held by the caller; the call only
    // changes the handle's flags.
    if unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, flags) } == 0 {
        return Err(last_error());
    }
    Ok(())
}

/// Duplicates `h` within this process, non-inheritable. `access = None` keeps the same rights;
/// `Some(mask)` asks for exactly `mask` (used to make a read-only section handle).
pub(crate) fn duplicate(h: &OwnedHandle, access: Option<u32>) -> io::Result<OwnedHandle> {
    let (mask, options) = match access {
        Some(m) => (m, 0),
        None => (0, DUPLICATE_SAME_ACCESS),
    };
    let mut out: HANDLE = ptr::null_mut();
    // SAFETY: source and target process are the current-process pseudo-handle, `h` is a live
    // handle borrowed from the caller, and `out` is a valid local that receives the new handle.
    let ok = unsafe {
        let me = GetCurrentProcess();
        DuplicateHandle(me, h.as_raw_handle(), me, &mut out, mask, 0, options)
    };
    if ok == 0 {
        return Err(last_error());
    }
    owned(out)
}

// ---------------------------------------------------------------------------------------------
// Shared memory

/// Section access mask for a handle that may only be mapped for reading.
pub(crate) const SECTION_READ_ONLY: u32 = FILE_MAP_READ;

/// Self-relative security descriptor for new sections: a protected DACL with one ACE,
/// `OWNER RIGHTS` (S-1-3-4) allowed `GENERIC_READ`, i.e. SDDL `D:P(A;;GR;;;OW)`.
///
/// The creating handle still gets full access (access is granted at creation), but any later
/// access check, such as `DuplicateHandle` asking for more rights than a read-only handle has,
/// only finds read access. The `OWNER RIGHTS` ACE also removes the owner's implicit
/// `READ_CONTROL | WRITE_DAC`, so a same-user peer cannot rewrite the DACL either. Built as
/// bytes so the crate needs no `advapi32` import.
#[repr(C, align(4))]
struct SectionSecurity([u8; 48]);

static SECTION_SECURITY: SectionSecurity = SectionSecurity([
    // SECURITY_DESCRIPTOR_RELATIVE: revision 1, Sbz1, control = SE_SELF_RELATIVE |
    // SE_DACL_PROTECTED | SE_DACL_PRESENT (0x9004), owner 0, group 0, SACL 0, DACL at 20.
    1, 0, 0x04, 0x90, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 20, 0, 0, 0,
    // ACL: revision 2, Sbz1, size 28, one ACE, Sbz2.
    2, 0, 28, 0, 1, 0, 0, 0,
    // ACCESS_ALLOWED_ACE: type 0, flags 0, size 20, mask GENERIC_READ (0x80000000).
    0, 0, 20, 0, 0, 0, 0, 0x80,
    // SID S-1-3-4: revision 1, one sub-authority, authority 3, sub-authority 4.
    1, 1, 0, 0, 0, 0, 0, 3, 4, 0, 0, 0,
]);

/// An unnamed, pagefile-backed section of `len` bytes (non-inheritable handle) whose security
/// descriptor only allows read access to later access checks (see [`SECTION_SECURITY`]).
pub(crate) fn shm_create(len: usize) -> io::Result<OwnedHandle> {
    let size = len as u64;
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: (&raw const SECTION_SECURITY).cast_mut().cast(),
        bInheritHandle: 0,
    };
    // SAFETY: `INVALID_HANDLE_VALUE` asks for a pagefile-backed section; `sa` points to a
    // well-formed, 4-byte-aligned self-relative security descriptor in a static that the OS
    // only reads (and copies) during the call, and asks for a non-inheritable handle; a null
    // name keeps the section out of the object namespace.
    let h = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            &sa,
            PAGE_READWRITE,
            (size >> 32) as u32,
            size as u32,
            ptr::null(),
        )
    };
    owned(h)
}

/// A mapped view; unmapped on drop.
#[derive(Debug)]
pub(crate) struct RawMapping {
    ptr: *mut u8,
    len: usize,
}

impl RawMapping {
    /// Start of the view. Valid for `len()` bytes until `self` is dropped.
    pub(crate) fn as_ptr(&self) -> *mut u8 {
        self.ptr
    }

    /// Length the view was requested with.
    pub(crate) fn len(&self) -> usize {
        self.len
    }
}

impl Drop for RawMapping {
    fn drop(&mut self) {
        // SAFETY: `ptr` is the base address `MapViewOfFile` returned and has not been unmapped
        // (this is the only place that unmaps it, and drop runs once).
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.ptr.cast(),
            });
        }
    }
}

/// Maps the first `len` bytes of the section. Fails if the section is smaller than `len` or the
/// handle lacks the requested access (for example a read-only handle asked for a writable view).
pub(crate) fn shm_map(h: &OwnedHandle, len: usize, writable: bool) -> io::Result<RawMapping> {
    let access = if writable {
        FILE_MAP_READ | FILE_MAP_WRITE
    } else {
        FILE_MAP_READ
    };
    // SAFETY: `h` is a live handle borrowed from the caller; offset 0 and an explicit length
    // make the OS check the view against the section size and the handle's access rights.
    let view = unsafe { MapViewOfFile(h.as_raw_handle(), access, 0, 0, len) };
    if view.Value.is_null() {
        return Err(last_error());
    }
    Ok(RawMapping {
        ptr: view.Value.cast(),
        len,
    })
}

// ---------------------------------------------------------------------------------------------
// Pipes

/// One anonymous pipe: `(read end, write end)`, both non-inheritable.
pub(crate) fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let mut r: HANDLE = ptr::null_mut();
    let mut w: HANDLE = ptr::null_mut();
    // SAFETY: `r` and `w` are valid locals; null security attributes give non-inheritable
    // handles.
    if unsafe { CreatePipe(&mut r, &mut w, ptr::null(), PIPE_BUFFER) } == 0 {
        return Err(last_error());
    }
    let r = owned(r)?;
    let w = owned(w)?;
    Ok((r, w))
}

/// Blocking read. `Ok(0)` means the write end was closed (or `buf` is empty).
pub(crate) fn pipe_read(h: &OwnedHandle, buf: &mut [u8]) -> io::Result<usize> {
    if buf.is_empty() {
        return Ok(0);
    }
    let want = buf.len().min(u32::MAX as usize) as u32;
    let mut got = 0u32;
    // SAFETY: `buf` is valid for writes of `want` bytes (`want <= buf.len()`), `got` is a valid
    // local, and the handle is synchronous so no OVERLAPPED is needed.
    let ok = unsafe {
        ReadFile(
            h.as_raw_handle(),
            buf.as_mut_ptr(),
            want,
            &mut got,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        let e = last_error();
        if is_error(&e, ERROR_BROKEN_PIPE) {
            return Ok(0);
        }
        return Err(e);
    }
    Ok((got as usize).min(buf.len()))
}

/// Bytes ready to read without blocking; `None` when the write end is closed and nothing is
/// left.
pub(crate) fn pipe_available(h: &OwnedHandle) -> io::Result<Option<usize>> {
    let mut avail = 0u32;
    // SAFETY: a null buffer of size 0 asks only for the counts; `avail` is a valid local and
    // the other out-pointers may be null.
    let ok = unsafe {
        PeekNamedPipe(
            h.as_raw_handle(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            &mut avail,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        let e = last_error();
        if is_error(&e, ERROR_BROKEN_PIPE) {
            return Ok(None);
        }
        return Err(e);
    }
    Ok(Some(avail as usize))
}

/// Writes some of `buf`; returns how many bytes were taken.
pub(crate) fn pipe_write(h: &OwnedHandle, buf: &[u8]) -> io::Result<usize> {
    let want = buf.len().min(u32::MAX as usize) as u32;
    let mut put = 0u32;
    // SAFETY: `buf` is valid for reads of `want` bytes and `put` is a valid local; synchronous
    // handle, no OVERLAPPED.
    let ok = unsafe {
        WriteFile(
            h.as_raw_handle(),
            buf.as_ptr(),
            want,
            &mut put,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        let e = last_error();
        if is_error(&e, ERROR_NO_DATA) || is_error(&e, ERROR_BROKEN_PIPE) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, e));
        }
        return Err(e);
    }
    Ok(put as usize)
}

// ---------------------------------------------------------------------------------------------
// Processes

/// What the child gets as stdin/stdout/stderr.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ChildStdio {
    /// No standard handles; no console window.
    Null,
    /// The parent's standard handles.
    Inherit,
}

/// Duplicates of the parent's standard handles, or `None` where the parent has none.
fn std_handle_copies() -> io::Result<[Option<OwnedHandle>; 3]> {
    let mut out: [Option<OwnedHandle>; 3] = [None, None, None];
    for (slot, which) in out
        .iter_mut()
        .zip([STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE])
    {
        // SAFETY: `GetStdHandle` has no preconditions; it returns null or INVALID when unset.
        let h = unsafe { GetStdHandle(which) };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            continue;
        }
        let mut copy: HANDLE = ptr::null_mut();
        // SAFETY: duplicating within the current process; `h` is the process's own standard
        // handle (not owned by us, so it is only borrowed here) and `copy` is a valid local.
        let ok = unsafe {
            let me = GetCurrentProcess();
            DuplicateHandle(me, h, me, &mut copy, 0, 0, DUPLICATE_SAME_ACCESS)
        };
        if ok == 0 {
            // A standard handle that cannot be duplicated (closed console) is treated as unset.
            continue;
        }
        *slot = Some(owned(copy)?);
    }
    Ok(out)
}

/// One entry of a `PROC_THREAD_ATTRIBUTE_LIST`. Each variant borrows the value the attribute
/// points to, so the value outlives the list and therefore `CreateProcessW`.
enum Attribute<'a> {
    /// `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`: the only handles the child inherits.
    Handles(&'a [HANDLE]),
    /// `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`: start the child in an AppContainer.
    SecurityCapabilities(&'a SECURITY_CAPABILITIES),
    /// `PROC_THREAD_ATTRIBUTE_JOB_LIST`: jobs the child belongs to from its first instruction.
    Jobs(&'a [HANDLE]),
    /// `PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY` (the first 64-bit word only).
    Mitigation(&'a u64),
    /// `PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY`.
    ChildProcessPolicy(&'a u32),
}

impl Attribute<'_> {
    /// `(attribute id, pointer to the value, size of the value in bytes)`.
    fn raw(&self) -> (usize, *const core::ffi::c_void, usize) {
        match self {
            Attribute::Handles(h) => (
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                h.as_ptr().cast(),
                size_of_val(*h),
            ),
            Attribute::SecurityCapabilities(c) => (
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                ptr::from_ref(*c).cast(),
                size_of::<SECURITY_CAPABILITIES>(),
            ),
            Attribute::Jobs(h) => (
                PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                h.as_ptr().cast(),
                size_of_val(*h),
            ),
            Attribute::Mitigation(m) => (
                PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY as usize,
                ptr::from_ref(*m).cast(),
                size_of::<u64>(),
            ),
            Attribute::ChildProcessPolicy(p) => (
                PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY as usize,
                ptr::from_ref(*p).cast(),
                size_of::<u32>(),
            ),
        }
    }
}

/// An initialized `PROC_THREAD_ATTRIBUTE_LIST` holding `attrs`.
struct AttributeList<'a> {
    /// Backing storage; `usize` elements keep it pointer-aligned. Only reached through `ptr`.
    _buf: Vec<usize>,
    /// `_buf`'s heap buffer, taken with `as_mut_ptr` (the buffer does not move with the Vec).
    ptr: *mut core::ffi::c_void,
    /// The entries; their values must outlive `CreateProcessW` (lifetime `'a`).
    _attrs: Vec<Attribute<'a>>,
}

impl<'a> AttributeList<'a> {
    fn new(attrs: Vec<Attribute<'a>>) -> io::Result<Self> {
        let count = u32::try_from(attrs.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "too many attributes"))?;
        let mut size = 0usize;
        // SAFETY: a null list with a valid `size` pointer asks only for the required size; the
        // call is documented to fail with ERROR_INSUFFICIENT_BUFFER in that case.
        let ok = unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), count, 0, &mut size) };
        if ok == 0 {
            let e = last_error();
            if !is_error(&e, ERROR_INSUFFICIENT_BUFFER) {
                return Err(e);
            }
        }
        let words = size.div_ceil(size_of::<usize>()).max(1);
        let mut buf = vec![0usize; words];
        let mut size = words * size_of::<usize>();
        let ptr: *mut core::ffi::c_void = buf.as_mut_ptr().cast();
        // SAFETY: `ptr` is writable for `size` bytes, which is at least what the first call
        // asked for, and pointer-aligned.
        let ok = unsafe { InitializeProcThreadAttributeList(ptr, count, 0, &mut size) };
        if ok == 0 {
            return Err(last_error());
        }
        let raw: Vec<_> = attrs.iter().map(Attribute::raw).collect();
        let list = AttributeList {
            _buf: buf,
            ptr,
            _attrs: attrs,
        };
        for (id, value, len) in raw {
            // SAFETY: the list was initialized above for `count` entries and gets exactly that
            // many; `value` points to `len` readable bytes borrowed by `list._attrs` for `'a`,
            // so the pointer stays valid until `DeleteProcThreadAttributeList` in drop. On an
            // error, `list` is dropped, which deletes it.
            let ok = unsafe {
                UpdateProcThreadAttribute(
                    list.as_ptr(),
                    0,
                    id,
                    value,
                    len,
                    ptr::null_mut(),
                    ptr::null(),
                )
            };
            if ok == 0 {
                return Err(last_error());
            }
        }
        Ok(list)
    }

    fn as_ptr(&self) -> *mut core::ffi::c_void {
        self.ptr
    }
}

impl Drop for AttributeList<'_> {
    fn drop(&mut self) {
        // SAFETY: the list was initialized by `InitializeProcThreadAttributeList` (a value of
        // this type exists only after that succeeded) and is deleted exactly once.
        unsafe { DeleteProcThreadAttributeList(self.as_ptr()) };
    }
}

// ---------------------------------------------------------------------------------------------
// Sandbox spawn attributes (phase-3 design §14)

/// `PROCESS_CREATION_MITIGATION_POLICY_*` bits (`winbase.h`, Windows SDK 10.0.26100.0).
const MITIGATION_FORCE_RELOCATE_IMAGES_ALWAYS_ON: u64 = 1 << 8;
const MITIGATION_HEAP_TERMINATE_ALWAYS_ON: u64 = 1 << 12;
const MITIGATION_BOTTOM_UP_ASLR_ALWAYS_ON: u64 = 1 << 16;
const MITIGATION_HIGH_ENTROPY_ASLR_ALWAYS_ON: u64 = 1 << 20;
const MITIGATION_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON: u64 = 1 << 28;
const MITIGATION_EXTENSION_POINT_DISABLE_ALWAYS_ON: u64 = 1 << 32;
const MITIGATION_FONT_DISABLE_ALWAYS_ON: u64 = 1 << 48;
const MITIGATION_IMAGE_LOAD_NO_REMOTE_ALWAYS_ON: u64 = 1 << 52;
const MITIGATION_IMAGE_LOAD_NO_LOW_LABEL_ALWAYS_ON: u64 = 1 << 56;
const MITIGATION_IMAGE_LOAD_PREFER_SYSTEM32_ALWAYS_ON: u64 = 1 << 60;

/// Mitigations that are safe from the first instruction of any of our children. Dynamic code
/// (ACG), Microsoft-signed images (CIG) and strict handle checks are switched on by the child
/// itself in `resincore_sandbox::lockdown`, after its startup code has run.
pub(crate) const SPAWN_MITIGATIONS: u64 = MITIGATION_FORCE_RELOCATE_IMAGES_ALWAYS_ON
    | MITIGATION_HEAP_TERMINATE_ALWAYS_ON
    | MITIGATION_BOTTOM_UP_ASLR_ALWAYS_ON
    | MITIGATION_HIGH_ENTROPY_ASLR_ALWAYS_ON
    | MITIGATION_EXTENSION_POINT_DISABLE_ALWAYS_ON
    | MITIGATION_FONT_DISABLE_ALWAYS_ON
    | MITIGATION_IMAGE_LOAD_NO_REMOTE_ALWAYS_ON
    | MITIGATION_IMAGE_LOAD_NO_LOW_LABEL_ALWAYS_ON
    | MITIGATION_IMAGE_LOAD_PREFER_SYSTEM32_ALWAYS_ON;

/// No win32k system calls at all (needs a binary that does not load `user32` at startup).
pub(crate) const MITIGATION_WIN32K_DISABLE: u64 = MITIGATION_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON;

/// `PROCESS_CREATION_CHILD_PROCESS_RESTRICTED` (`winbase.h`).
const CHILD_PROCESS_RESTRICTED: u32 = 0x01;

/// `ACCESS_ALLOWED_ACE_TYPE` (`winnt.h`; `windows-sys` keeps it behind another feature).
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

/// UI limits of a sandbox job: no desktop switch, display settings, logoff, global atoms,
/// USER handles of other processes, clipboard or system parameters.
const JOB_UI_LIMITS: u32 = JOB_OBJECT_UILIMIT_DESKTOP
    | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
    | JOB_OBJECT_UILIMIT_EXITWINDOWS
    | JOB_OBJECT_UILIMIT_GLOBALATOMS
    | JOB_OBJECT_UILIMIT_HANDLES
    | JOB_OBJECT_UILIMIT_READCLIPBOARD
    | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
    | JOB_OBJECT_UILIMIT_WRITECLIPBOARD;

/// A new job for one sandboxed child: one active process (the child cannot start another),
/// the UI limits above, no error-reporting dialog, and the child is killed when the last
/// handle to the job closes. The handle is not inheritable.
pub(crate) fn job_create() -> io::Result<OwnedHandle> {
    // SAFETY: null security attributes give a non-inheritable handle; a null name keeps the
    // job out of the object namespace.
    let job = owned(unsafe { CreateJobObjectW(ptr::null(), ptr::null()) })?;
    let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
            LimitFlags: JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
            ActiveProcessLimit: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: `job` is a live job handle; the buffer is a fully initialized struct of the
    // stated size that the call only reads.
    let ok = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
        UIRestrictionsClass: JOB_UI_LIMITS,
    };
    // SAFETY: as above, with a `JOBOBJECT_BASIC_UI_RESTRICTIONS`.
    let ok = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectBasicUIRestrictions,
            (&raw const ui).cast(),
            size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(job)
}

/// `HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS)`.
const HRESULT_ALREADY_EXISTS: i32 = 0x8007_00B7_u32 as i32;

/// The SID of an AppContainer, freed on drop.
pub(crate) struct AppContainerSid(PSID);

impl AppContainerSid {
    /// Registers the AppContainer profile `name` for the current user if it does not exist
    /// yet (Windows creates a child in an AppContainer only if its profile, and with it the
    /// container's object directory, exists) and returns its SID.
    pub(crate) fn derive(name: &str) -> io::Result<Self> {
        // Two first spawns at once would both try to register the profile; the loser can get
        // E_UNEXPECTED, or "already exists" before the winner has finished.
        static PROFILE_LOCK: Mutex<()> = Mutex::new(());
        let _guard = PROFILE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let wide = wide_nul(OsStr::new(name))?;
        let mut sid: PSID = ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated and serves as name, display name and description;
        // no capabilities (null, 0); `sid` is a valid out-parameter that receives a SID
        // allocated by the system, which `Drop` frees with `FreeSid`.
        let hr = unsafe {
            CreateAppContainerProfile(
                wide.as_ptr(),
                wide.as_ptr(),
                wide.as_ptr(),
                ptr::null(),
                0,
                &mut sid,
            )
        };
        if hr == 0 && !sid.is_null() {
            return Ok(Self(sid));
        }
        if hr != HRESULT_ALREADY_EXISTS {
            return Err(io::Error::other(format!(
                "cannot create the AppContainer profile {name:?} (HRESULT {hr:#010x})"
            )));
        }
        // SAFETY: as above; the profile exists, so its SID is derived from the name.
        let hr = unsafe { DeriveAppContainerSidFromAppContainerName(wide.as_ptr(), &mut sid) };
        if hr != 0 || sid.is_null() {
            return Err(io::Error::other(format!(
                "cannot derive the AppContainer SID of {name:?} (HRESULT {hr:#010x})"
            )));
        }
        Ok(Self(sid))
    }
}

impl Drop for AppContainerSid {
    fn drop(&mut self) {
        // SAFETY: the SID came from CreateAppContainerProfile or
        // DeriveAppContainerSidFromAppContainerName, whose results are freed with FreeSid, and
        // this is the only place that frees it.
        unsafe { FreeSid(self.0) };
    }
}

/// Memory from `LocalAlloc` (security descriptors, ACLs), freed on drop.
struct LocalBox(*mut core::ffi::c_void);

impl Drop for LocalBox {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer was returned by an API documented to allocate it with
            // LocalAlloc and is freed only here.
            unsafe { LocalFree(self.0) };
        }
    }
}

/// `ALL APPLICATION PACKAGES` (S-1-15-2-1): an ACE for it lets every AppContainer in.
#[repr(C, align(4))]
struct StaticSid([u8; 16]);

static ALL_APPLICATION_PACKAGES: StaticSid = StaticSid([
    // revision 1, two sub-authorities, authority 15 (APP_PACKAGE), sub-authorities 2 and 1.
    1, 2, 0, 0, 0, 0, 0, 15, 2, 0, 0, 0, 1, 0, 0, 0,
]);

/// The rights an AppContainer needs on the executable and on its directory to start from it.
const READ_EXECUTE: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;

/// Serializes the read-modify-write of a DACL (two spawns at once would race).
static GRANT_LOCK: Mutex<()> = Mutex::new(());

fn win32_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

/// Makes sure the AppContainer `sid` may read and execute `path` (the executable or its
/// directory): if no allow entry for `sid` or for `ALL APPLICATION PACKAGES` grants it yet,
/// one is added, without inheritance, so nothing propagates to the directory's other files.
pub(crate) fn grant_app_container(sid: &AppContainerSid, path: &Path) -> io::Result<()> {
    let _guard = GRANT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let wide = wide_nul(path.as_os_str())?;
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated; the out-parameters are valid locals. On success `sd` is
    // a LocalAlloc'd descriptor (freed by `LocalBox`) that `dacl` points into.
    let err = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    if err != 0 {
        return Err(win32_error(err));
    }
    let sd = LocalBox(sd);
    // A null DACL grants everyone everything.
    if dacl.is_null() || dacl_allows(dacl, sid)? {
        return Ok(());
    }
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: READ_EXECUTE,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: NO_INHERITANCE,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: sid.0.cast(),
        },
    };
    let mut new_acl: *mut ACL = ptr::null_mut();
    // SAFETY: `entry` is one initialized entry whose trustee is the live SID `sid`; `dacl` is the
    // object's DACL inside `sd`, alive until `sd` drops; `new_acl` receives a LocalAlloc'd ACL.
    let err = unsafe { SetEntriesInAclW(1, &entry, dacl, &mut new_acl) };
    if err != 0 {
        return Err(win32_error(err));
    }
    let new_acl = LocalBox(new_acl.cast());
    // SAFETY: `wide` is NUL-terminated and `new_acl` is the valid ACL built above; owner, group
    // and SACL are left unchanged (null with only DACL_SECURITY_INFORMATION set).
    let err = unsafe {
        SetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            new_acl.0.cast::<ACL>().cast_const(),
            ptr::null(),
        )
    };
    drop(new_acl);
    drop(sd);
    if err != 0 {
        return Err(win32_error(err));
    }
    Ok(())
}

/// Generic rights in an ACE mask expanded to the file rights they map to.
fn expand_generic(mask: u32) -> u32 {
    let mut m = mask;
    if mask & GENERIC_ALL != 0 {
        m |= READ_EXECUTE;
    }
    if mask & GENERIC_READ != 0 {
        m |= FILE_GENERIC_READ;
    }
    if mask & GENERIC_EXECUTE != 0 {
        m |= FILE_GENERIC_EXECUTE;
    }
    m
}

/// Whether `dacl` already has an effective allow entry giving `sid` (or every AppContainer)
/// read and execute access. Deny entries are not considered: none are expected on our files.
fn dacl_allows(dacl: *const ACL, sid: &AppContainerSid) -> io::Result<bool> {
    let mut info = ACL_SIZE_INFORMATION::default();
    // SAFETY: `dacl` points to a valid ACL (from GetNamedSecurityInfoW, alive while the caller
    // holds the descriptor); `info` is a valid out-buffer of the stated size.
    let ok = unsafe {
        GetAclInformation(
            dacl,
            (&raw mut info).cast(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    let any_package: PSID = (&raw const ALL_APPLICATION_PACKAGES).cast_mut().cast();
    for i in 0..info.AceCount {
        let mut ace: *mut core::ffi::c_void = ptr::null_mut();
        // SAFETY: `i` is below the ACE count of this valid ACL; `ace` receives a pointer into it.
        if unsafe { GetAce(dacl, i, &mut ace) } == 0 {
            return Err(last_error());
        }
        // SAFETY: every ACE starts with an ACE_HEADER; read unaligned to assume no alignment.
        let header = unsafe { ace.cast::<ACE_HEADER>().read_unaligned() };
        if header.AceType != ACCESS_ALLOWED_ACE_TYPE
            || u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0
            || usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>()
        {
            continue;
        }
        // SAFETY: an ACCESS_ALLOWED_ACE at least as large as the struct (checked above) holds
        // the mask and is followed in place by its SID, which starts at `SidStart`.
        let (mask, ace_sid) = unsafe {
            let mask = ace.cast::<ACCESS_ALLOWED_ACE>().read_unaligned().Mask;
            let sid_at = ace
                .cast::<u8>()
                .add(core::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart));
            (mask, sid_at.cast::<core::ffi::c_void>())
        };
        // SAFETY: `ace_sid` is the SID stored in a valid ACE, `sid.0` a live SID and
        // `any_package` a well-formed static SID; EqualSid only reads them.
        let same = unsafe { EqualSid(ace_sid, sid.0) != 0 || EqualSid(ace_sid, any_package) != 0 };
        if same && expand_generic(mask) & READ_EXECUTE == READ_EXECUTE {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Sandbox attributes of one spawn (phase-3 design §14); everything is off by default.
#[derive(Default)]
pub(crate) struct Confinement<'a> {
    /// Start the child in this AppContainer, with no capabilities.
    pub(crate) app_container: Option<&'a AppContainerSid>,
    /// Start the child inside this job (see [`job_create`]); also detaches it from the console.
    pub(crate) job: Option<&'a OwnedHandle>,
    /// `PROCESS_CREATION_MITIGATION_POLICY_*` bits.
    pub(crate) mitigation: u64,
    /// Forbid the child to create processes (`PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY`).
    pub(crate) no_child_process: bool,
    /// NUL-terminated working directory of the child (default: the parent's).
    pub(crate) current_dir: Option<&'a [u16]>,
}

/// A spawned process: its handle and id.
pub(crate) struct SpawnedProcess {
    pub(crate) process: OwnedHandle,
    pub(crate) pid: u32,
}

/// `CreateProcessW` with inheritance limited to `pass` (and the standard handles when
/// `stdio == Inherit`) through `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`, plus the sandbox
/// attributes in `conf`.
///
/// `app` is the NUL-terminated wide path of the executable, `command_line` the NUL-terminated
/// command line, `env` an optional double-NUL-terminated `CREATE_UNICODE_ENVIRONMENT` block.
/// The handles in `pass` are made inheritable only for the duration of this call; the caller
/// closes them afterwards.
pub(crate) fn spawn(
    app: &[u16],
    command_line: &mut [u16],
    env: Option<&[u16]>,
    pass: &[&OwnedHandle],
    stdio: ChildStdio,
    conf: &Confinement<'_>,
) -> io::Result<SpawnedProcess> {
    if app.last() != Some(&0) || command_line.last() != Some(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unterminated string",
        ));
    }
    if env.is_some_and(|e| !e.ends_with(&[0, 0])) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unterminated environment",
        ));
    }
    if conf.current_dir.is_some_and(|d| d.last() != Some(&0)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unterminated directory",
        ));
    }
    let std_copies = match stdio {
        ChildStdio::Inherit => std_handle_copies()?,
        ChildStdio::Null => [None, None, None],
    };
    let mut list: Vec<HANDLE> = Vec::with_capacity(pass.len() + 3);
    for h in pass
        .iter()
        .map(|h| h.as_raw_handle())
        .chain(std_copies.iter().flatten().map(|h| h.as_raw_handle()))
    {
        if !h.is_null() && h != INVALID_HANDLE_VALUE && !list.contains(&h) {
            list.push(h);
        }
    }
    for &h in &list {
        set_inherit(h, true)?;
    }
    let result = spawn_with_list(app, command_line, env, &list, &std_copies, stdio, conf);
    for &h in &list {
        // Best effort: on success the handles are closed by the caller right after; on failure
        // they must not stay inheritable.
        let _ = set_inherit(h, false);
    }
    result
}

fn spawn_with_list(
    app: &[u16],
    command_line: &mut [u16],
    env: Option<&[u16]>,
    list: &[HANDLE],
    std_copies: &[Option<OwnedHandle>; 3],
    stdio: ChildStdio,
    conf: &Confinement<'_>,
) -> io::Result<SpawnedProcess> {
    // Values the attributes point to; declared before `attrs` so they outlive it.
    let caps = conf.app_container.map(|sid| SECURITY_CAPABILITIES {
        AppContainerSid: sid.0,
        Capabilities: ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    });
    let jobs: Vec<HANDLE> = conf.job.iter().map(|j| j.as_raw_handle()).collect();
    let child_policy = CHILD_PROCESS_RESTRICTED;
    let mut entries = Vec::new();
    if !list.is_empty() {
        entries.push(Attribute::Handles(list));
    }
    if let Some(c) = caps.as_ref() {
        entries.push(Attribute::SecurityCapabilities(c));
    }
    if !jobs.is_empty() {
        entries.push(Attribute::Jobs(&jobs));
    }
    if conf.mitigation != 0 {
        entries.push(Attribute::Mitigation(&conf.mitigation));
    }
    if conf.no_child_process {
        entries.push(Attribute::ChildProcessPolicy(&child_policy));
    }
    let attrs = if entries.is_empty() {
        None
    } else {
        Some(AttributeList::new(entries)?)
    };
    let std_raw = |i: usize| -> HANDLE {
        std_copies
            .get(i)
            .and_then(Option::as_ref)
            .map_or(ptr::null_mut(), |h| h.as_raw_handle())
    };
    let mut si = STARTUPINFOEXW::default();
    si.StartupInfo.cb = if attrs.is_some() {
        size_of::<STARTUPINFOEXW>() as u32
    } else {
        size_of::<STARTUPINFOW>() as u32
    };
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = std_raw(0);
    si.StartupInfo.hStdOutput = std_raw(1);
    si.StartupInfo.hStdError = std_raw(2);
    si.lpAttributeList = attrs
        .as_ref()
        .map_or(ptr::null_mut(), AttributeList::as_ptr);
    let mut flags = CREATE_UNICODE_ENVIRONMENT;
    if attrs.is_some() {
        flags |= EXTENDED_STARTUPINFO_PRESENT;
    }
    if conf.job.is_some() {
        // No console at all: a console host would be a second process in a one-process job.
        flags |= DETACHED_PROCESS;
    } else if stdio == ChildStdio::Null {
        flags |= CREATE_NO_WINDOW;
    }
    // Only the handle list may be inherited; without one, nothing is.
    let inherit = i32::from(!list.is_empty());
    let mut pi = PROCESS_INFORMATION::default();
    // SAFETY: `app` and `command_line` are NUL-terminated (checked by `spawn`), and
    // `command_line` is writable as CreateProcessW requires; `env` is double-NUL-terminated
    // UTF-16 matching CREATE_UNICODE_ENVIRONMENT and `current_dir` NUL-terminated (checked by
    // `spawn`); `si` is a fully initialized STARTUPINFOEXW whose `cb` matches the flags, and
    // its attribute list (if any) borrows `list`, `caps`, `jobs`, `conf` and `child_policy`,
    // which all outlive the call; `pi` is a valid out-parameter.
    let ok = unsafe {
        CreateProcessW(
            app.as_ptr(),
            command_line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            inherit,
            flags,
            env.map_or(ptr::null(), |e| e.as_ptr().cast()),
            conf.current_dir.map_or(ptr::null(), <[u16]>::as_ptr),
            (&raw const si).cast::<STARTUPINFOW>(),
            &mut pi,
        )
    };
    drop(attrs);
    if ok == 0 {
        return Err(last_error());
    }
    // SAFETY: on success CreateProcessW returns a new thread handle that we own and do not
    // need; closing it once is correct.
    unsafe { CloseHandle(pi.hThread) };
    let process = owned(pi.hProcess)?;
    Ok(SpawnedProcess {
        process,
        pid: pi.dwProcessId,
    })
}

// Waits for the process to exit. `None` waits forever. Returns `true` once it has exited.
pub(crate) fn process_wait(h: &OwnedHandle, timeout: Option<Duration>) -> io::Result<bool> {
    let ms = match timeout {
        None => INFINITE,
        // INFINITE is u32::MAX, so cap finite waits one below it.
        Some(d) => d.as_millis().min(u128::from(INFINITE - 1)) as u32,
    };
    // SAFETY: `h` is a live process handle borrowed from the caller.
    match unsafe { WaitForSingleObject(h.as_raw_handle(), ms) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(last_error()),
    }
}

/// Exit code of a process that has exited (call only after `process_wait` returned `true`).
pub(crate) fn process_exit_code(h: &OwnedHandle) -> io::Result<u32> {
    let mut code = 0u32;
    // SAFETY: `h` is a live process handle and `code` a valid local.
    if unsafe { GetExitCodeProcess(h.as_raw_handle(), &mut code) } == 0 {
        return Err(last_error());
    }
    Ok(code)
}

/// Terminates the process with `code`.
pub(crate) fn process_kill(h: &OwnedHandle, code: u32) -> io::Result<()> {
    // SAFETY: `h` is a live process handle borrowed from the caller.
    if unsafe { TerminateProcess(h.as_raw_handle(), code) } == 0 {
        return Err(last_error());
    }
    Ok(())
}

/// NUL-terminated UTF-16 of `s`; fails on an interior NUL.
pub(crate) fn wide_nul(s: &OsStr) -> io::Result<Vec<u16>> {
    let mut v: Vec<u16> = s.encode_wide().collect();
    if v.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "string contains NUL",
        ));
    }
    v.push(0);
    Ok(v)
}

// ---------------------------------------------------------------------------------------------
// Clipboard

/// Holds the clipboard open; closes it on drop.
struct OpenClipboardGuard;

impl OpenClipboardGuard {
    fn open() -> io::Result<Self> {
        // Another process may hold the clipboard for a moment; retry briefly.
        for attempt in 0..10 {
            // SAFETY: a null owner window is allowed; the call only takes the clipboard lock.
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return Ok(Self);
            }
            if attempt < 9 {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        Err(last_error())
    }
}

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: a guard exists only while this thread has the clipboard open.
        unsafe { CloseClipboard() };
    }
}

/// Raw `CF_UNICODETEXT` units (up to `max_units`), or `None` when the clipboard has no text.
pub(crate) fn clipboard_read(max_units: usize) -> io::Result<Option<Vec<u16>>> {
    let _guard = OpenClipboardGuard::open()?;
    // SAFETY: the clipboard is open (guard); the returned handle is owned by the clipboard and
    // only borrowed until the guard closes it.
    let h = unsafe { GetClipboardData(CF_UNICODETEXT) };
    if h.is_null() {
        return Ok(None);
    }
    // SAFETY: `h` is a global memory handle owned by the clipboard while it is open.
    let bytes = unsafe { GlobalSize(h) };
    let units = (bytes / 2).min(max_units);
    // SAFETY: as above; GlobalLock returns null on failure.
    let p = unsafe { GlobalLock(h) }.cast::<u8>();
    if p.is_null() {
        return Err(last_error());
    }
    let mut out = vec![0u16; units];
    // SAFETY: the locked block is readable for `bytes >= units * 2` bytes; the destination is a
    // fresh Vec of `units` u16; copying bytes avoids any alignment assumption about `p`.
    unsafe {
        ptr::copy_nonoverlapping(p, out.as_mut_ptr().cast::<u8>(), units * 2);
        GlobalUnlock(h);
    }
    Ok(Some(out))
}

/// Replaces the clipboard with `units` (already NUL-terminated `CF_UNICODETEXT`).
pub(crate) fn clipboard_write(units: &[u16]) -> io::Result<()> {
    if units.last() != Some(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "text not NUL-terminated",
        ));
    }
    let bytes = size_of_val(units);
    // SAFETY: GMEM_MOVEABLE allocation of `bytes` (> 0) bytes; null on failure.
    let h = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) };
    if h.is_null() {
        return Err(last_error());
    }
    let free = |h| {
        // SAFETY: `h` came from GlobalAlloc above and ownership did not pass to the clipboard.
        unsafe { GlobalFree(h) };
    };
    // SAFETY: `h` is our own live allocation.
    let p = unsafe { GlobalLock(h) }.cast::<u8>();
    if p.is_null() {
        let e = last_error();
        free(h);
        return Err(e);
    }
    // SAFETY: the locked block is writable for `bytes` bytes and `units` readable for the same.
    unsafe {
        ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), p, bytes);
        GlobalUnlock(h);
    }
    let guard = match OpenClipboardGuard::open() {
        Ok(g) => g,
        Err(e) => {
            free(h);
            return Err(e);
        }
    };
    // SAFETY: the clipboard is open (guard).
    if unsafe { EmptyClipboard() } == 0 {
        let e = last_error();
        free(h);
        return Err(e);
    }
    // SAFETY: the clipboard is open and emptied; on success the system owns `h`.
    if unsafe { SetClipboardData(CF_UNICODETEXT, h) }.is_null() {
        let e = last_error();
        free(h);
        return Err(e);
    }
    drop(guard);
    Ok(())
}

// ---- Memory (phase-3 design §16.3) ------------------------------------------------------

/// Private memory of process `h`: its private working set (ADR 0012), or its private commit
/// on a Windows that does not know `PROCESS_MEMORY_COUNTERS_EX2` (before 10 1809).
fn private_bytes_raw(h: HANDLE) -> io::Result<u64> {
    let mut ex2 = PROCESS_MEMORY_COUNTERS_EX2 {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
        ..Default::default()
    };
    // SAFETY: `h` is a live process handle (borrowed or the current-process pseudo-handle) and
    // the buffer is a local `PROCESS_MEMORY_COUNTERS_EX2` whose `cb` is its exact size; the
    // function writes at most `cb` bytes.
    let ok = unsafe {
        K32GetProcessMemoryInfo(h, (&raw mut ex2).cast::<PROCESS_MEMORY_COUNTERS>(), ex2.cb)
    };
    if ok != 0 && (ex2.PrivateWorkingSetSize > 0 || ex2.WorkingSetSize == 0) {
        return Ok(ex2.PrivateWorkingSetSize as u64);
    }
    let mut ex = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: as above, with a local `PROCESS_MEMORY_COUNTERS_EX` of size `cb`.
    let ok = unsafe {
        K32GetProcessMemoryInfo(h, (&raw mut ex).cast::<PROCESS_MEMORY_COUNTERS>(), ex.cb)
    };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(ex.PrivateUsage as u64)
}

/// Private memory of the child process `h` (see [`private_bytes_raw`]).
pub(crate) fn process_private_bytes(h: &OwnedHandle) -> io::Result<u64> {
    private_bytes_raw(h.as_raw_handle())
}

/// Private memory of this process.
pub(crate) fn current_private_bytes() -> io::Result<u64> {
    // SAFETY: no preconditions; the pseudo-handle needs no closing.
    let h = unsafe { GetCurrentProcess() };
    private_bytes_raw(h)
}

/// Physical memory of the machine (bytes).
pub(crate) fn physical_memory() -> io::Result<u64> {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is a local `MEMORYSTATUSEX` whose `dwLength` is its exact size.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return Err(last_error());
    }
    Ok(status.ullTotalPhys)
}

// --- Time zone (crate::timezone) ----------------------------------------------------------

/// Most years of dynamic DST data read (the registry holds a few dozen at most).
const MAX_ZONE_YEARS: u32 = 200;

fn win_transition(t: &windows_sys::Win32::Foundation::SYSTEMTIME) -> WinTransition {
    WinTransition {
        year: t.wYear,
        month: t.wMonth,
        weekday: t.wDayOfWeek,
        day: t.wDay,
        hour: t.wHour,
        minute: t.wMinute,
        second: t.wSecond,
        millis: t.wMilliseconds,
    }
}

fn win_rule(
    bias: i32,
    standard_bias: i32,
    daylight_bias: i32,
    standard: &windows_sys::Win32::Foundation::SYSTEMTIME,
    daylight: &windows_sys::Win32::Foundation::SYSTEMTIME,
) -> WinZoneRule {
    WinZoneRule {
        bias,
        standard_bias,
        daylight_bias,
        standard_date: win_transition(standard),
        daylight_date: win_transition(daylight),
    }
}

/// The current time zone of the machine: its key name, its rule, and the rule of each year
/// the dynamic DST data covers (`GetTimeZoneInformationForYear`).
pub(crate) fn local_time_zone() -> Option<WinZone> {
    let mut dtzi = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: `dtzi` is a local `DYNAMIC_TIME_ZONE_INFORMATION` the call fills in.
    if unsafe { GetDynamicTimeZoneInformation(&mut dtzi) } == TIME_ZONE_ID_INVALID {
        return None;
    }
    let key = &dtzi.TimeZoneKeyName;
    let len = key.iter().position(|&c| c == 0).unwrap_or(key.len());
    let base = win_rule(
        dtzi.Bias,
        dtzi.StandardBias,
        dtzi.DaylightBias,
        &dtzi.StandardDate,
        &dtzi.DaylightDate,
    );
    let mut years = Vec::new();
    let (mut first, mut last) = (0u32, 0u32);
    // SAFETY: `dtzi` is the initialized local filled in above and only read; the out-params
    // are locals.
    let found =
        unsafe { GetDynamicTimeZoneInformationEffectiveYears(&dtzi, &mut first, &mut last) } == 0;
    if found && first <= last && last <= u32::from(u16::MAX) {
        let first = first.max(last.saturating_sub(MAX_ZONE_YEARS));
        for year in first..=last {
            let mut tzi = TIME_ZONE_INFORMATION::default();
            // SAFETY: `dtzi` is initialized and only read; `tzi` is a local
            // `TIME_ZONE_INFORMATION` the call fills in; `year` fits `u16` (checked above).
            if unsafe { GetTimeZoneInformationForYear(year as u16, &dtzi, &mut tzi) } != 0 {
                years.push((
                    year as u16,
                    win_rule(
                        tzi.Bias,
                        tzi.StandardBias,
                        tzi.DaylightBias,
                        &tzi.StandardDate,
                        &tzi.DaylightDate,
                    ),
                ));
            }
        }
    }
    Some(WinZone {
        key_name: String::from_utf16_lossy(&key[..len]),
        dst_disabled: dtzi.DynamicDaylightTimeDisabled,
        base,
        years,
    })
}

// --- Custom caption (crate::caption) -------------------------------------------------------

/// Id of the caption subclass among the window's subclasses ("RCAP").
const CAPTION_SUBCLASS: usize = 0x5243_4150;

/// Install the caption subclass on `hwnd` (see `crate::caption`). The `Arc` is boxed and the
/// box's address is the subclass's reference data; it is freed in `WM_NCDESTROY`, or here if
/// the subclass could not be set.
pub(crate) fn caption_install(hwnd: isize, shared: Arc<CaptionShared>) -> io::Result<()> {
    let hwnd = hwnd as HWND;
    if hwnd.is_null() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "null window"));
    }
    let data = Box::into_raw(Box::new(shared));
    // SAFETY: `SetWindowSubclass` checks that `hwnd` is a window of the calling thread and
    // fails otherwise (an invalid or foreign value is refused, not used). `caption_proc` has
    // the `SUBCLASSPROC` signature; `data` is a live heap pointer that `caption_proc` only
    // reads until it frees it once in `WM_NCDESTROY`.
    if unsafe { SetWindowSubclass(hwnd, Some(caption_proc), CAPTION_SUBCLASS, data as usize) } == 0
    {
        let e = last_error();
        // SAFETY: the subclass was not set, so nothing else holds `data`; freed once here.
        drop(unsafe { Box::from_raw(data) });
        return Err(e);
    }
    // Recompute the frame now that `WM_NCCALCSIZE` is ours (no move, size or z-order change).
    // SAFETY: `hwnd` is a window of this thread (checked by `SetWindowSubclass` above); null
    // insert-after with `SWP_NOZORDER` is ignored.
    unsafe {
        SetWindowPos(
            hwnd,
            ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    Ok(())
}

/// Signed x and y of a point packed in an `LPARAM` (screen coordinates of mouse messages).
fn lparam_point(lparam: LPARAM) -> POINT {
    POINT {
        x: i32::from((lparam & 0xFFFF) as u16 as i16),
        y: i32::from(((lparam >> 16) & 0xFFFF) as u16 as i16),
    }
}

/// `WM_NCHITTEST` for a point of the window.
fn caption_hit(hwnd: HWND, lparam: LPARAM, shared: &CaptionShared) -> Option<LRESULT> {
    let mut pt = lparam_point(lparam);
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `hwnd` is the window this message is for (alive while its procedure runs);
    // `pt` and `rc` are locals the calls write.
    let (maximized, dpi, ok) = unsafe {
        let ok = ScreenToClient(hwnd, &mut pt) != 0 && GetClientRect(hwnd, &mut rc) != 0;
        (IsZoomed(hwnd) != 0, GetDpiForWindow(hwnd), ok)
    };
    if !ok {
        return None;
    }
    // SAFETY: integer arguments only; 0 for an unknown DPI gives 0 (no top resize border).
    let border = unsafe {
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    };
    let width = u32::try_from(rc.right - rc.left).unwrap_or(0);
    let hit = shared.hit(pt.x, pt.y, width, border.max(0) as u32, maximized);
    let code = match hit {
        NcHit::Client => return None,
        NcHit::Caption => HTCAPTION,
        NcHit::Maximize => HTMAXBUTTON,
        NcHit::Top => HTTOP,
        NcHit::TopLeft => HTTOPLEFT,
        NcHit::TopRight => HTTOPRIGHT,
    };
    Some(code as LRESULT)
}

/// The caption subclass procedure (see `crate::caption`).
unsafe extern "system" fn caption_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    // SAFETY: `data` is the `Box<Arc<CaptionShared>>` pointer given to `SetWindowSubclass` in
    // `caption_install`; it stays valid until it is freed below in `WM_NCDESTROY`, after the
    // last use of this reference.
    let shared: &CaptionShared = unsafe { &*(data as *const Arc<CaptionShared>) };
    let max_button = wparam == HTMAXBUTTON as WPARAM;
    match msg {
        WM_NCCALCSIZE if wparam != 0 => {
            // SAFETY: `hwnd` is this window, alive while its procedure runs.
            if unsafe { IsZoomed(hwnd) } == 0 {
                // SAFETY: with `wparam` TRUE, `lparam` points to the `NCCALCSIZE_PARAMS` the
                // system passed for this message; it is valid and writable for the call.
                let top = unsafe { (*(lparam as *mut NCCALCSIZE_PARAMS)).rgrc[0].top };
                // SAFETY: the system's own frame computation on the same arguments.
                let r = unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
                if r == 0 {
                    // SAFETY: as above; keep the frame's left, right and bottom, drop the
                    // caption and the top border.
                    unsafe { (*(lparam as *mut NCCALCSIZE_PARAMS)).rgrc[0].top = top };
                }
                return r;
            }
        }
        WM_NCHITTEST => {
            if let Some(r) = caption_hit(hwnd, lparam, shared) {
                return r;
            }
        }
        // The maximise button is drawn by the browser: the system must not track or draw it.
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if max_button => return 0,
        WM_NCLBUTTONUP if max_button => {
            shared.notify(CaptionNotice::MaximizeClick);
            return 0;
        }
        WM_NCMOUSEMOVE => {
            shared.notify(CaptionNotice::MaximizeHover(max_button));
            if max_button {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                // SAFETY: `t` is a local of the size its `cbSize` says, naming this window.
                unsafe { TrackMouseEvent(&mut t) };
                return 0;
            }
        }
        WM_NCMOUSELEAVE => shared.notify(CaptionNotice::MaximizeHover(false)),
        WM_NCDESTROY => {
            // SAFETY: removing this subclass from its own window, then the next procedure in
            // the chain handles the message; `data` is freed once, after its last use, and
            // the subclass that could see it again is gone.
            unsafe {
                RemoveWindowSubclass(hwnd, Some(caption_proc), CAPTION_SUBCLASS);
                let r = DefSubclassProc(hwnd, msg, wparam, lparam);
                drop(Box::from_raw(data as *mut Arc<CaptionShared>));
                return r;
            }
        }
        _ => {}
    }
    // SAFETY: the arguments of this message, passed on to the next procedure in the chain.
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adopt_rejects_values_that_cannot_be_handles() {
        for v in [0u64, 1, 2, 3, 6, u64::MAX, u64::from(u32::MAX) + 4] {
            assert!(adopt_inherited(v).is_err(), "{v}");
        }
    }

    #[test]
    fn read_only_section_handle_cannot_be_upgraded() {
        let rw = shm_create(4096).unwrap();
        // The creator's handle keeps full access (and duplicates with the same access).
        drop(shm_map(&rw, 4096, true).unwrap());
        let same = duplicate(&rw, None).unwrap();
        drop(shm_map(&same, 4096, true).unwrap());
        let ro = duplicate(&rw, Some(SECTION_READ_ONLY)).unwrap();
        assert!(shm_map(&ro, 4096, true).is_err());
        drop(shm_map(&ro, 4096, false).unwrap());
        // Re-duplicating the read-only handle with write access, or with WRITE_DAC to rewrite
        // the DACL, is refused by the section's security descriptor.
        let err = duplicate(&ro, Some(FILE_MAP_READ | FILE_MAP_WRITE)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        const WRITE_DAC: u32 = 0x0004_0000;
        assert!(duplicate(&ro, Some(WRITE_DAC)).is_err());
    }

    #[test]
    fn wide_nul_rejects_interior_nul() {
        assert_eq!(wide_nul(OsStr::new("ab")).unwrap(), vec![97, 98, 0]);
        assert!(wide_nul(OsStr::new("a\0b")).is_err());
    }
}
