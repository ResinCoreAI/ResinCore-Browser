# `unsafe` in `resincore-platform`

For the separate reviewer of ADR 0011 C.3 (phase-3 design §23 item 4). `unsafe` appears only in
`src/ffi/` (`windows.rs`, `unix.rs`) and `src/shm.rs`; `lib.rs` allows `unsafe_code` on those two
`mod` lines only and warns on `clippy::undocumented_unsafe_blocks`. Every block carries a
`// SAFETY:` comment; this file groups them by function and states the invariant once.

Shared invariants:

- **H1 (fresh ownership):** a handle/descriptor is wrapped in `OwnedHandle`/`OwnedFd` only right
  after the OS call that created it succeeded (`owned()` checks null/`INVALID_HANDLE_VALUE`/`-1`),
  so it is closed exactly once.
- **H2 (borrowed handles):** every other call takes `&OwnedHandle`/`&OwnedFd` from a live owner and
  passes the raw value only for the duration of the call.
- **H3 (adopted handles):** a value from a command-line token becomes owned only after
  `handle::claim` recorded it (each value at most once per process) and the OS confirmed it is open
  (`GetHandleInformation` / `fcntl(F_GETFD)`). The token comes from the parent (trusted); a wrong
  value fails the check instead of aliasing unless it names another open handle of the child,
  which the parent would have to do deliberately.
- **M1 (no references into shared memory):** no `&[u8]`/`&mut [u8]` into a mapping is ever
  created; data moves only by `ptr::copy_nonoverlapping` between the mapping and a Rust buffer,
  after a bounds check against the mapped length.
- **M2 (fixed size):** a region cannot shrink while mapped: Windows sections are fixed at creation;
  Linux memfds get `F_SEAL_SHRINK | F_SEAL_GROW` at creation and regions received from a peer are
  refused without `F_SEAL_SHRINK`; macOS shm objects accept a single `ftruncate`. Received regions
  are checked to be at least the claimed length (`fstat` on Unix, the trial `MapViewOfFile` on
  Windows) before mapping, so access never faults (no SIGBUS / access violation).

## `src/shm.rs` (3)

| Item | Invariant |
|---|---|
| `unsafe impl Send for ShmMapping` | The mapping is process-wide memory; the pointer is used only in `read_at`/`write_at`; writes need `&mut self`. Not `Sync`. |
| `ShmMapping::read_at` copy | M1 + bounds `offset + len <= mapped len` (checked with `checked_add`). The peer may write concurrently: callers get some mix of bytes and treat them as untrusted (copy, then validate). Formally a cross-process race on non-atomic memory; this is the standard IPC pattern and nothing in this process holds a reference to the bytes. |
| `ShmMapping::write_at` copy | As above, plus the view was mapped with write access (`writable` is set only then). |

## `src/ffi/windows.rs` (71: 70 blocks and one `unsafe extern` procedure)

| Function | Calls | Invariant |
|---|---|---|
| `owned` | `OwnedHandle::from_raw_handle` | H1. |
| `adopt_inherited` | `GetHandleInformation`, `from_raw_handle` | H3; value pre-filtered (non-zero, multiple of 4, ≤ `u32::MAX`, so no pseudo-handles). Clears `HANDLE_FLAG_INHERIT` afterwards. |
| `set_inherit` | `SetHandleInformation` | H2. |
| `duplicate` | `GetCurrentProcess`, `DuplicateHandle` | H2; source and target are the current process; out-param is a local; result via H1. |
| `shm_create` | `CreateFileMappingW` | Pagefile-backed, unnamed, non-inheritable. `lpSecurityDescriptor` points to `SECTION_SECURITY`, a 4-byte-aligned static self-relative SD (`D:P(A;;GR;;;OW)`) the OS only reads; layout documented byte by byte and covered by `read_only_section_handle_cannot_be_upgraded`. |
| `RawMapping::drop` | `UnmapViewOfFile` | Base address from `MapViewOfFile`, unmapped once. |
| `shm_map` | `MapViewOfFile` | H2; explicit length lets the OS check section size and handle rights. |
| `pipe` | `CreatePipe` | Out-params are locals; null SA = non-inheritable. |
| `pipe_read` | `ReadFile` | `buf` valid for `min(len, u32::MAX)` bytes; synchronous handle; returned count clamped to `buf.len()`. |
| `pipe_available` | `PeekNamedPipe` | Null buffer of size 0; only counts are written. |
| `pipe_write` | `WriteFile` | `buf` valid for the requested bytes. |
| `std_handle_copies` | `GetStdHandle`, `DuplicateHandle` | The process's own std handles are only borrowed; copies via H1. |
| `AttributeList::new` | `InitializeProcThreadAttributeList` ×2, `UpdateProcThreadAttribute` | Size query with null list; buffer is a pointer-aligned `Vec<usize>` of at least that size, reached only through the `ptr` taken with `as_mut_ptr`; initialized for exactly as many entries as it gets. Each `Attribute` variant borrows its value (handle slice, `SECURITY_CAPABILITIES`, job handle slice, mitigation `u64`, child-process `u32`) for the list's whole life (lifetime `'a`), so every pointer outlives `CreateProcessW`; sizes come from `size_of`/`size_of_val` of the borrowed value. |
| `AttributeList::drop` | `DeleteProcThreadAttributeList` | A value exists only after successful initialization; deleted once. |
| `job_create` | `CreateJobObjectW`, `SetInformationJobObject` ×2 | Null security attributes and name (unnamed, non-inheritable); result via H1; each info buffer is a fully initialized local of the class's struct type passed with its exact `size_of`. |
| `AppContainerSid::derive`, `drop` | `CreateAppContainerProfile`, `DeriveAppContainerSidFromAppContainerName`, `FreeSid` | NUL-terminated name (also used as display name and description), no capabilities; the out-SID is used only with `S_OK` and non-null, owned by the wrapper and freed once with the matching `FreeSid`. The profile is registered for the current user on first use (`ERROR_ALREADY_EXISTS` afterwards, when the SID is derived from the name). |
| `LocalBox::drop` | `LocalFree` | Holds only pointers returned by APIs documented to `LocalAlloc` them (`GetNamedSecurityInfoW` descriptor, `SetEntriesInAclW` ACL); freed once, null skipped. |
| `grant_app_container` | `GetNamedSecurityInfoW`, `SetEntriesInAclW`, `SetNamedSecurityInfoW` | NUL-terminated path; out-pointers are locals; the DACL pointer points into the descriptor, which `LocalBox` keeps alive until after the last use; the explicit-access entry's trustee is the live SID. Read-modify-write serialized by `GRANT_LOCK`; the new ACE is `NO_INHERITANCE`, so only the executable and its directory change. |
| `dacl_allows` | `GetAclInformation`, `GetAce`, two unaligned reads, `EqualSid` ×2 | The DACL is valid (from `GetNamedSecurityInfoW`, alive in the caller); ACE index below `AceCount`; ACEs are read with `read_unaligned` (no alignment assumed); an `ACCESS_ALLOWED_ACE` is read only after its type was checked and its `AceSize` is at least the struct size, and its SID starts at `offset_of!(SidStart)` inside the ACE; `ALL_APPLICATION_PACKAGES` is a well-formed 4-byte-aligned static SID that `EqualSid` only reads. |
| `spawn_with_list` | `CreateProcessW`, `CloseHandle` | Strings NUL-terminated (checked in `spawn`; also `current_dir`), command line writable, env block double-NUL-terminated UTF-16 with `CREATE_UNICODE_ENVIRONMENT`, `cb` matches `EXTENDED_STARTUPINFO_PRESENT`; the unneeded thread handle is closed once; process handle via H1. Passed handles are inheritable only between `set_inherit(true)` and `set_inherit(false)` around this call. |
| `process_wait`, `process_exit_code`, `process_kill` | `WaitForSingleObject`, `GetExitCodeProcess`, `TerminateProcess` | H2 on the process handle; out-param is a local. |
| `OpenClipboardGuard` | `OpenClipboard`, `CloseClipboard` | Guard exists only while open; closed once. |
| `clipboard_read` | `GetClipboardData`, `GlobalSize`, `GlobalLock`, copy, `GlobalUnlock` | Clipboard open (guard); the handle is the clipboard's and only borrowed; copy length `units * 2 <= GlobalSize` and capped at `MAX_CLIPBOARD_UNITS`; byte-wise copy, no alignment assumption. Contents are other processes' data and are decoded lossily. |
| `clipboard_write` | `GlobalAlloc`, `GlobalLock`, copy, `GlobalUnlock`, `EmptyClipboard`, `SetClipboardData`, `GlobalFree` | Our allocation of exactly `size_of_val(units)` bytes; freed on every failure path; ownership passes to the system only when `SetClipboardData` succeeds. |
| `private_bytes_raw` | `K32GetProcessMemoryInfo` ×2 | H2 on the process handle (a borrowed child handle, or the current-process pseudo-handle); each out-buffer is a local `PROCESS_MEMORY_COUNTERS_EX2` / `_EX` whose `cb` is its exact `size_of`, passed as the base struct pointer the API takes; the OS writes at most `cb` bytes. Phase-3 design §16.3 (WP-LC). |
| `current_private_bytes` | `GetCurrentProcess` | No preconditions; the pseudo-handle is not closed. |
| `physical_memory` | `GlobalMemoryStatusEx` | Out-param is a local `MEMORYSTATUSEX` whose `dwLength` is its exact size. |
| `local_time_zone` | `GetDynamicTimeZoneInformation`, `GetDynamicTimeZoneInformationEffectiveYears`, `GetTimeZoneInformationForYear` | Out-params are locals of the exact struct types the APIs write (`DYNAMIC_TIME_ZONE_INFORMATION`, `TIME_ZONE_INFORMATION`, two `u32`); the dynamic information is passed back only after the first call filled it in, and is only read; the year is checked to fit `u16`. The key name is read up to its NUL within the fixed array. `src/timezone.rs`. |
| `caption_install` | `SetWindowSubclass`, `Box::from_raw` (failure path), `SetWindowPos` | `SetWindowSubclass` itself refuses a window of another thread or process and an invalid value, so the `HWND` integer from the caller is never used unchecked. The reference data is a `Box<Arc<CaptionShared>>` turned into a raw pointer; on failure nothing else holds it and it is freed once there. `SetWindowPos(SWP_FRAMECHANGED \| SWP_NOMOVE \| SWP_NOSIZE \| SWP_NOZORDER)` only recomputes the frame of that same window. UI rework, custom caption (`src/caption.rs`). |
| `caption_hit` | `ScreenToClient`, `GetClientRect`, `IsZoomed`, `GetDpiForWindow`, `GetSystemMetricsForDpi` ×2 | Runs inside the window's own procedure, so the `HWND` is alive; out-params are locals; failures fall back to the next procedure's answer. |
| `caption_proc` (the `unsafe extern "system"` procedure) | reference-data deref, `IsZoomed`, `NCCALCSIZE_PARAMS` read and write, `DefWindowProcW`, `TrackMouseEvent`, `RemoveWindowSubclass`, `DefSubclassProc` ×2, `Box::from_raw` | Called only by the system with the arguments of a message for the subclassed window. `data` is the pointer from `caption_install`, valid until `WM_NCDESTROY`, where the subclass is removed first, the message passed on, and the box freed once after the last use of the reference (no later message reaches this procedure). `lparam` is dereferenced as `NCCALCSIZE_PARAMS` only for `WM_NCCALCSIZE` with `wparam` TRUE, as documented. `TRACKMOUSEEVENT` is a local with its exact `cbSize`. Nothing in the procedure panics (no `unwrap`, locks are `try_lock`/checked), so no unwind crosses the FFI boundary. |

## `src/ffi/unix.rs` (42) — compiled for Linux and macOS, run by the `resincore-sandbox` tests in CI

| Function | Calls | Invariant |
|---|---|---|
| `owned` | `OwnedFd::from_raw_fd` | H1. |
| `set_cloexec` | `fcntl(F_SETFD)` | H2. |
| `adopt_inherited` | `fcntl(F_GETFD)`, `from_raw_fd` | H3; refuses 0–2; marks the fd close-on-exec. |
| `shm_create` (Linux) | `syscall(SYS_memfd_create)`, `ftruncate`, `fcntl(F_ADD_SEALS)` | Static NUL-terminated name; result via H1; M2 seals. Raw syscall avoids the glibc 2.27 wrapper symbol. |
| `shm_create` (macOS) | `shm_open` ×2, `shm_unlink`, `ftruncate` | Names ≤ 29 bytes, `O_EXCL`, retried on `EEXIST`; read-only twin opened before unlink; unlink runs before any early return. |
| `shm_size` | `fstat`, `assume_init` | `MaybeUninit<stat>` read only after `fstat` succeeded. |
| `shm_size_is_fixed` (Linux) | `fcntl(F_GET_SEALS)` | H2. |
| `shm_seal_read_only` (Linux) | `fcntl(F_ADD_SEALS, F_SEAL_FUTURE_WRITE)`, `open(/proc/self/fd/N, O_RDONLY)` | H2; new fd via H1. Needs Linux ≥ 5.1. |
| `RawMapping::drop` | `munmap` | Exactly the pointer/length of the `mmap`; once. |
| `shm_map` | `mmap(MAP_SHARED)` | Null hint, `len > 0`, M2 checked by the caller before the first map; `MAP_FAILED` checked. |
| `socket_pair` | `socketpair`, `setsockopt(SO_NOSIGPIPE)` (macOS) | Out array of two ints; option value is a live local of matching size. |
| `sock_recv`, `sock_send` | `recv`, `send` | Buffer valid for its length; `EINTR` retried; `MSG_DONTWAIT` instead of toggling `O_NONBLOCK` (which the peer shares). |
| `fd_scan_limit` | `sysconf` | No preconditions. |
| `spawn` | `fcntl(F_DUPFD_CLOEXEC)`, `fcntl(F_GETFD)`, `CommandExt::pre_exec` | Free numbers in `3..3 + n` are filled with close-on-exec placeholders until the spawn returns, so std's exec-error pipe (opened before fork) cannot sit on a dup2 target. Copies are numbered ≥ `3 + n`, so the child's `dup2(copy, 3 + i)` never clobbers a source and always clears `FD_CLOEXEC` on the target. The hook runs between fork and exec: it calls only `dup2`, `fcntl`, `syscall(close_range)` (async-signal-safe), reads a `Vec` allocated before the fork, and allocates nothing. |
| `spawn` | `getuid`, `getgid` (Linux) | No preconditions; read before the fork to format the namespace id maps. |
| `spawn` hook | `dup2` | See above. |
| `write_proc_file` (Linux) | `open`, `write`, `close` | Runs in the `pre_exec` hook: NUL-terminated static path, a buffer formatted before the fork and valid for its length, the descriptor closed once; all three are async-signal-safe and nothing is allocated. |
| `namespaces_usable` (Linux) | `fork`, `_exit`, `waitpid` | Runs once per process (`OnceLock`). The forked child only calls `enter_namespaces` (async-signal-safe, on maps formatted before the fork) and `_exit`, never returning into Rust code, so a multi-threaded parent is safe; the parent waits for exactly that pid (`EINTR` retried). |
| `enter_namespaces` (Linux) | `unshare(CLONE_NEWUSER \| CLONE_NEWNET \| CLONE_NEWIPC)` | Integer flags only; called in the `pre_exec` hook (async-signal-safe); a refusal leaves the child in the parent's namespaces (reported by `resincore_sandbox::lockdown`). |
| `mark_cloexec_from` | `syscall(SYS_close_range, CLOSE_RANGE_CLOEXEC)` (Linux), `fcntl(F_SETFD)` loop | Marks (does not close) every fd ≥ `3 + n`, so std's own exec-error pipe keeps working until exec. Fallback loop stops at `min(_SC_OPEN_MAX, 65536)`: descriptors above that are not marked (a known gap). |
| `page_size` (Linux) | `sysconf(_SC_PAGESIZE)` | No preconditions; a failure (`-1`) falls back to 4096. Phase-3 design §16.3 (WP-LC). |
| `process_footprint` (macOS) | `proc_pid_rusage(RUSAGE_INFO_V2)`, `assume_init` | The out-buffer is a zeroed local `MaybeUninit<rusage_info_v2>` passed as the `rusage_info_t` the API takes for that flavor; it is read only after the call returned 0. A pid that is gone or not ours fails with an error, never a fault. |
| `physical_memory` (macOS) | `sysctlbyname("hw.memsize")` | Static NUL-terminated name; the out-buffer is a local `u64` and the length a local set to its size (a different length afterwards is an error); no new value is written (null/0). |

## Known limits for review

- Windows: handles passed to a child are inheritable for the duration of `CreateProcessW`; a
  `std::process::Command` spawned at that instant on another thread (std uses
  `bInheritHandles = TRUE` without a handle list) could inherit them.
- Unix inheritance relies on close-on-exec marking in the child, not on `POSIX_SPAWN_CLOEXEC_DEFAULT`
  or `posix_spawn_file_actions_addclosefrom_np` (the latter needs glibc 2.34).
- Windows: `grant_app_container` leaves its allow entry on the executable and its directory (every
  later renderer needs it); it is never removed, and a deny entry for the AppContainer is not
  looked for (the spawn then fails with access denied).
