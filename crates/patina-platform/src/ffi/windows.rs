//! Windows: every call into `kernel32`/`user32` that the crate makes.
//!
//! Each function takes and returns safe types (`OwnedHandle`, slices, `io::Result`); the raw
//! handle values never leave this module except as plain integers for command-line tokens.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_BROKEN_PIPE,
    ERROR_INSUFFICIENT_BUFFER, ERROR_NO_DATA, GetHandleInformation, GlobalFree, HANDLE,
    HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, GMEM_MOVEABLE, GlobalAlloc, GlobalLock,
    GlobalSize, GlobalUnlock, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE,
    UnmapViewOfFile,
};
use windows_sys::Win32::System::Pipes::{CreatePipe, PeekNamedPipe};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess, INFINITE,
    InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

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

/// An initialized `PROC_THREAD_ATTRIBUTE_LIST` with one `HANDLE_LIST` entry.
struct AttributeList<'a> {
    /// Backing storage; `usize` elements keep it pointer-aligned. Only reached through `ptr`.
    _buf: Vec<usize>,
    /// `_buf`'s heap buffer, taken with `as_mut_ptr` (the buffer does not move with the Vec).
    ptr: *mut core::ffi::c_void,
    /// The handle array the attribute points into; must outlive `CreateProcessW`.
    _handles: &'a [HANDLE],
}

impl<'a> AttributeList<'a> {
    fn with_handle_list(handles: &'a [HANDLE]) -> io::Result<Self> {
        let mut size = 0usize;
        // SAFETY: a null list with a valid `size` pointer asks only for the required size; the
        // call is documented to fail with ERROR_INSUFFICIENT_BUFFER in that case.
        let ok = unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size) };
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
        let ok = unsafe { InitializeProcThreadAttributeList(ptr, 1, 0, &mut size) };
        if ok == 0 {
            return Err(last_error());
        }
        let list = AttributeList {
            _buf: buf,
            ptr,
            _handles: handles,
        };
        // SAFETY: the list was initialized above; `handles` is a live slice of
        // `handles.len()` handles that `list` borrows for its whole life, so the pointer stays
        // valid until `DeleteProcThreadAttributeList` in drop.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                list.as_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(handles),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if ok == 0 {
            return Err(last_error());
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

/// A spawned process: its handle and id.
pub(crate) struct SpawnedProcess {
    pub(crate) process: OwnedHandle,
    pub(crate) pid: u32,
}

/// `CreateProcessW` with inheritance limited to `pass` (and the standard handles when
/// `stdio == Inherit`) through `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`.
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
    let result = spawn_with_list(app, command_line, env, &list, &std_copies, stdio);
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
) -> io::Result<SpawnedProcess> {
    let attrs = if list.is_empty() {
        None
    } else {
        Some(AttributeList::with_handle_list(list)?)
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
    if stdio == ChildStdio::Null {
        flags |= CREATE_NO_WINDOW;
    }
    let inherit = i32::from(attrs.is_some());
    let mut pi = PROCESS_INFORMATION::default();
    // SAFETY: `app` and `command_line` are NUL-terminated (checked by `spawn`), and
    // `command_line` is writable as CreateProcessW requires; `env` is double-NUL-terminated
    // UTF-16 matching CREATE_UNICODE_ENVIRONMENT; `si` is a fully initialized STARTUPINFOEXW
    // whose `cb` matches the flags, and its attribute list (if any) borrows `list`, which
    // outlives the call; `pi` is a valid out-parameter.
    let ok = unsafe {
        CreateProcessW(
            app.as_ptr(),
            command_line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            inherit,
            flags,
            env.map_or(ptr::null(), |e| e.as_ptr().cast()),
            ptr::null(),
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

/// Waits for the process to exit. `None` waits forever. Returns `true` once it has exited.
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
