# `unsafe` pre-review: `resincore-platform` and `resincore-sandbox`

> **This is a pre-review, not the review ADR 0011 C.3 requires.** ADR 0011 C.3 requires every
> `unsafe` module of the exempt crates to be reviewed by a named person other than its author.
> This document is an independent reading meant to help that reviewer: it lists every block,
> gives a verdict and the reasoning, and ranks what it found. It does not replace or count as
> that sign-off. **The named human review is still outstanding.**

- **Revision reviewed:** `bd623db` (branch `main` at the time of writing).
- **Scope:** every `unsafe` block, `unsafe impl` and `unsafe fn` in
  `crates/resincore-platform/src/{shm.rs, ffi/windows.rs, ffi/unix.rs}` and
  `crates/resincore-sandbox/src/ffi/{windows.rs, linux.rs, macos.rs}`, against
  `crates/*/UNSAFE.md` and [ADR 0011](../decisions/0011-dependency-and-unsafe-policy.md) C.
- **Method:** reading the code. The Windows paths were also exercised by
  `cargo test -p resincore-platform -p resincore-sandbox` on Windows 11 (see "Test run" at the
  end). The Linux and macOS paths have only been compiled and linted, never run (as
  `resincore-platform/src/lib.rs` says), so their verdicts rest on reading alone.
- **Verdicts:** **OK** = the `// SAFETY:` comment is true and nothing was found; **concern** =
  sound today, but it depends on an assumption a reviewer should confirm, or it has a
  non-memory-safety weakness (a handle leak or a race); **bug** = wrong behaviour on a reachable
  path. No block was found to be memory-unsafe on a path that is reachable today.

## Policy checks (ADR 0011 C.2 / C.3)

| Check | Result |
|---|---|
| Workspace `unsafe_code = "forbid"`; the two crates use `deny` so that a module-level `allow` works | OK: `Cargo.toml` `[workspace.lints.rust]`; each crate's `Cargo.toml` `[lints.rust]` has `unsafe_code = "deny"` and `unsafe_op_in_unsafe_fn = "deny"` (C.2). |
| `unsafe` only in modules named `ffi` / `shm` | OK. `resincore-platform/src/lib.rs` has `#[allow(unsafe_code)]` on `mod ffi;` and `mod shm;` only; `resincore-sandbox/src/lib.rs` on `mod ffi;` only. A grep for the `unsafe` token in both crates outside `ffi/` and `shm.rs` finds only doc comments. Because the crates `deny` `unsafe_code`, the compiler enforces this. |
| Every block carries `// SAFETY:` | OK. Count of `unsafe` tokens (blocks, `unsafe impl`, `unsafe fn`, `unsafe extern`) against `SAFETY` comments: `shm.rs` 3/3, platform `windows.rs` 50/50, `unix.rs` 38/38, sandbox `windows.rs` 11/11, `linux.rs` 15 blocks + 3 `unsafe fn` declarations / 15 (the `unsafe fn`s have a `# Safety` doc section instead), `macos.rs` 4 blocks + the `unsafe extern` block / 4. `clippy::undocumented_unsafe_blocks` is `warn` in both crates. |
| Every block listed in `UNSAFE.md` | OK. The per-file counts in both `UNSAFE.md` files (3, 50, 38, 11, 15, 4) match the code, and every function holding a block appears in a table row. One formatting fault: see N5. |
| Safe wrapper is the only way other crates get in | OK. `ffi` is private (`mod ffi`, items `pub(crate)`); `shm` exports only `SharedMemory`, `ShmMapping` and `MAX_SHM_LEN`, whose public methods are safe and bounds-checked. |

## Per-file tables

Line numbers are those of `bd623db`.

### `resincore-platform/src/shm.rs` (3)

| # | Block | Location | Verdict | Reasoning |
|---|---|---|---|---|
| 1 | `unsafe impl Send for ShmMapping` | 269 | OK | `RawMapping` holds a raw pointer to process-wide memory; nothing ties it to a thread. Not `Sync`, so two threads cannot call `read_at` at once on one mapping, and `write_at` needs `&mut self`. |
| 2 | `read_at` `copy_nonoverlapping` | 305 | OK (see C1) | `range_end` uses `checked_add` and compares with `raw.len()`, the exact length mapped, so `offset + len <= mapped`. No overflow, and the zero-length case returns before the pointer arithmetic. The destination is a Rust slice and no reference into the mapping exists (M1), so the ranges cannot overlap. A peer writing at the same time is a cross-process data race on non-atomic memory, formally outside Rust's memory model (C1). The bytes are only copied, and validation happens on the copy. |
| 3 | `write_at` `copy_nonoverlapping` | 327 | OK | Same bounds check. `writable` comes from the `map_with` argument, and the OS refused the mapping if the handle could not write (Windows `FILE_MAP_WRITE`, Unix `PROT_WRITE` against the fd mode and seals). So a write never targets a read-only view; it fails in `write_at` instead of faulting. |

### `resincore-platform/src/ffi/windows.rs` (50)

| # | Block | Location | Verdict | Reasoning |
|---|---|---|---|---|
| 1 | `owned`: `from_raw_handle` | 91 | OK | Callers pass only a handle an OS call just returned; null and `INVALID_HANDLE_VALUE` are rejected first (H1). `GetCurrentProcess()` pseudo-handles never reach it. |
| 2 | `adopt_inherited`: `GetHandleInformation` | 117 | OK | Out-param is a local. The value is pre-filtered (non-zero, multiple of 4, at most `u32::MAX`), so pseudo-handles are refused. |
| 3 | `adopt_inherited`: `from_raw_handle` | 122 | OK (see C6) | H3: `handle::claim` records each value once per process before the OS check, and a failed adoption leaves the value claimed, which errs on the safe side. If `set_inherit` then fails, `owned` drops and closes the handle; nothing else owns it, so it is closed exactly once. The trust assumption that the parent names only handles it passed is C6. |
| 4 | `set_inherit`: `SetHandleInformation` | 132 | OK | Takes a `RawHandle`, not `&OwnedHandle`. All callers pass values from live owners (`spawn`'s `list`, `adopt_inherited`), and the test at `process.rs:632` uses a live pipe. This is crate-internal, but the signature does not enforce H2 the way the other functions do. |
| 5 | `duplicate`: `GetCurrentProcess` + `DuplicateHandle` | 148 | OK | Same process on both sides, `bInheritHandle = 0`, out-param is a local, result goes through `owned`. |
| 6 | `shm_create`: `CreateFileMappingW` | 200 | OK | I checked the SD bytes. Header: revision 1, control `0x9004`, DACL at offset 20. ACL: rev 2, size 28, 1 ACE. ACE: size 20, mask `0x80000000`, SID S-1-3-4 (12 bytes). Total 48 bytes, 4-aligned via `#[repr(C, align(4))]`. The OS only reads `lpSecurityDescriptor`, so the `cast_mut` on a static is fine. `len <= 256 MiB`, so the high DWORD is 0. |
| 7 | `RawMapping::drop`: `UnmapViewOfFile` | 236 | OK | `ptr` is the non-null base returned by `MapViewOfFile` (checked in `shm_map`). `RawMapping` is not `Clone`, so it is unmapped once. |
| 8 | `shm_map`: `MapViewOfFile` | 254 | OK (see C2) | An explicit `len` makes the OS reject a view larger than the section, or one that needs rights the handle lacks. True for sections we created. For a section created by a hostile process, see C2. |
| 9 | `pipe`: `CreatePipe` | 273 | OK | Out-params are locals, used only after success. |
| 10 | `pipe_read`: `ReadFile` | 290 | OK | `want = min(len, u32::MAX)`. Empty buffer short-circuits. The returned count is clamped to `buf.len()`. Synchronous handle, null `OVERLAPPED`. |
| 11 | `pipe_available`: `PeekNamedPipe` | 315 | OK | Null buffer, size 0; only `avail` is written. |
| 12 | `pipe_write`: `WriteFile` | 341 | OK | `want <= buf.len()`. An empty `buf` gives a valid zero-length write (the pointer is dangling but the length is 0). |
| 13 | `std_handle_copies`: `GetStdHandle` | 380 | OK | No preconditions; null/INVALID are skipped. |
| 14 | `std_handle_copies`: `DuplicateHandle` | 387 | OK | Borrows the process's std handle only for the call; the copy goes through `owned`. On an early `?` return, copies already made drop and close. |
| 15 | `AttributeList::new`: size query | 465 | OK | Null list plus `&mut size`; only `ERROR_INSUFFICIENT_BUFFER` is accepted as "failure". |
| 16 | `AttributeList::new`: init | 478 | OK | `Vec<usize>` gives pointer alignment, rounded up to at least `size`. The heap buffer does not move when the `Vec` moves into the struct. If init fails, there is nothing to delete. |
| 17 | `AttributeList::new`: `UpdateProcThreadAttribute` | 493 | OK | Exactly `count` entries. Each value pointer comes from an `Attribute<'a>` that borrows the value for `'a`, and `spawn_with_list` declares every value before `attrs`. Sizes come from `size_of_val`/`size_of`. On failure, `list` drops and runs `DeleteProcThreadAttributeList`. |
| 18 | `AttributeList::drop` | 520 | OK | A value exists only after init succeeded; dropped once. |
| 19 | `job_create`: `CreateJobObjectW` | 578 | OK | Null SA and name; through `owned`. |
| 20 | `job_create`: `SetInformationJobObject` (extended limits) | 591 | OK | Fully initialised local of the class's struct, exact `size_of`. On failure `job` drops and closes. |
| 21 | `job_create`: `SetInformationJobObject` (UI) | 606 | OK | As above. |
| 22 | `AppContainerSid::derive`: `CreateAppContainerProfile` | 642 | OK | NUL-terminated `wide` outlives the call. The SID is kept only on `S_OK` with a non-null value. On `ALREADY_EXISTS` the API sets no out-param, so nothing leaks. `PROFILE_LOCK` serialises first registration within the process. |
| 23 | `AppContainerSid::derive`: `DeriveAppContainerSidFromAppContainerName` | 661 | OK | Out-param used only on `S_OK` with non-null. |
| 24 | `AppContainerSid::drop`: `FreeSid` | 676 | OK | Both APIs document `FreeSid` as the matching free. Constructed only non-null. `PSID` makes the type `!Send`/`!Sync`, so it cannot be freed on another thread while in use. |
| 25 | `LocalBox::drop`: `LocalFree` | 688 | OK | Holds only `GetNamedSecurityInfoW`'s `ppSecurityDescriptor` and `SetEntriesInAclW`'s `NewAcl`, both documented as `LocalAlloc`'d. Null is skipped. |
| 26 | `grant_app_container`: `GetNamedSecurityInfoW` | 724 | OK | `sd` is wrapped in `LocalBox` only after `err == 0`; `dacl` points into `sd` and is used only while `sd` lives. |
| 27 | `grant_app_container`: `SetEntriesInAclW` | 759 | OK | Trustee is the live SID (`sid` outlives the call). `dacl` is still inside the live `sd`. `new_acl` is wrapped only on success. |
| 28 | `grant_app_container`: `SetNamedSecurityInfoW` | 766 | OK (see L4) | `new_acl` is alive during the call; it drops before `sd`, and neither depends on the other after the call. `GRANT_LOCK` serialises the read-modify-write within one process only (L4). |
| 29 | `dacl_allows`: `GetAclInformation` | 806 | OK | Exact `size_of::<ACL_SIZE_INFORMATION>()`. |
| 30 | `dacl_allows`: `GetAce` | 821 | OK | `i < AceCount` of an OS-validated ACL. |
| 31 | `dacl_allows`: header `read_unaligned` | 825 | OK | Every ACE starts with a 4-byte `ACE_HEADER` inside the ACL. |
| 32 | `dacl_allows`: mask read + `SidStart` offset | 834 | OK | Read only after `AceType == ACCESS_ALLOWED` and `AceSize >= size_of::<ACCESS_ALLOWED_ACE>()` (12 bytes: header 4 + mask 4 + first SID dword 4), so the 12-byte unaligned read stays inside the ACE. |
| 33 | `dacl_allows`: `EqualSid` ×2 | 843 | OK | `EqualSid` reads the SID beyond `SidStart` according to its own `SubAuthorityCount`. Whether that stays inside the ACE depends on the ACL being well-formed, which holds because it came from `GetNamedSecurityInfoW` (the OS validates ACLs it stores). The static SID S-1-15-2-1 is 16 bytes, 4-aligned, and correct. |
| 34 | `spawn_with_list`: `CreateProcessW` | 1009 | OK (see L1, L2) | Every string is checked for NUL termination in `spawn`; the env block ends `0,0`. `command_line` is `&mut`. `cb` matches `EXTENDED_STARTUPINFO_PRESENT`. Std handles are `null` when `Null`. Every attribute value outlives the call (`caps`, `jobs`, `child_policy` are locals declared before `attrs`; `list` and `conf` are borrowed from the caller). `bInheritHandles` is true only when there is a handle list. |
| 35 | `spawn_with_list`: `CloseHandle(pi.hThread)` | 1029 | OK | Valid on success; closed once; never wrapped. |
| 36 | `process_wait`: `WaitForSingleObject` | 1045 | OK | H2; a finite timeout is capped below `INFINITE`. |
| 37 | `process_exit_code`: `GetExitCodeProcess` | 1056 | OK | H2; out-param is a local. |
| 38 | `process_kill`: `TerminateProcess` | 1065 | OK | H2. |
| 39 | `OpenClipboardGuard::open`: `OpenClipboard` | 1095 | OK | Null owner allowed. The guard is created only on success. |
| 40 | `OpenClipboardGuard::drop`: `CloseClipboard` | 1109 | OK | Closed once. The guard is `!Send` only by accident of being a ZST with no marker. It is never moved across threads (it lives inside one function), but a `PhantomData<*const ()>` would make "same thread" explicit. Nit. |
| 41 | `clipboard_read`: `GetClipboardData` | 1118 | OK | Clipboard is open; the handle is borrowed and never freed by us. |
| 42 | `clipboard_read`: `GlobalSize` | 1123 | OK | Returns 0 on failure, so `units = 0` and the copy is empty. |
| 43 | `clipboard_read`: `GlobalLock` | 1126 | OK | Null checked; there is no unlock on the error path because nothing was locked. |
| 44 | `clipboard_read`: copy + `GlobalUnlock` | 1133 | OK | `units = min(bytes / 2, max)`, so `units * 2 <= bytes`. No overflow because `units <= MAX_CLIPBOARD_UNITS`. Byte copy, no alignment assumption. Another process's text is decoded lossily. |
| 45 | `clipboard_write`: `GlobalAlloc` | 1150 | OK | `bytes > 0` because `units` ends in a NUL. |
| 46 | `clipboard_write`: `GlobalFree` (closure) | 1156 | OK | Called only on paths where ownership did not pass to the system. Each path calls it at most once. |
| 47 | `clipboard_write`: `GlobalLock` | 1159 | OK | Null checked, freed on failure. |
| 48 | `clipboard_write`: copy + `GlobalUnlock` | 1166 | OK | Exactly `size_of_val(units)` bytes, into an allocation of that size. |
| 49 | `clipboard_write`: `EmptyClipboard` | 1178 | OK | Clipboard open; freed on failure. |
| 50 | `clipboard_write`: `SetClipboardData` | 1184 | OK (see N4) | Ownership passes only on a non-null return; otherwise freed once. |

### `resincore-platform/src/ffi/unix.rs` (38)

| # | Block | Location | Verdict | Reasoning |
|---|---|---|---|---|
| 1 | `owned`: `from_raw_fd` | 29 | OK | `cvt` rejects negative values; the fd is fresh (H1). |
| 2 | `set_cloexec`: `fcntl(F_SETFD)` | 34 | OK | Integer arguments. Takes a `RawFd` (same remark as Windows #4); all callers pass fds from live owners. |
| 3 | `adopt_inherited`: `fcntl(F_GETFD)` | 54 | OK | 0–2 refused; EBADF on a closed fd. |
| 4 | `adopt_inherited`: `from_raw_fd` | 57 | OK (see C6) | H3, as on Windows. If `set_cloexec` fails, the fd is closed once by the drop. |
| 5 | `shm_create` (Linux): `memfd_create` | 85 | OK | Static NUL-terminated name; `MFD_CLOEXEC | MFD_ALLOW_SEALING`. `c_long -> c_int` via `try_from`; `-1` reaches `owned`'s error path. |
| 6 | `shm_create` (Linux): `ftruncate` | 95 | OK | `off_t::try_from(len)`; `len <= 256 MiB`. |
| 7 | `shm_create` (Linux): `F_ADD_SEALS` | 97 | OK (see N2) | `SHRINK | GROW` are set before the fd leaves the function (M2). There is no `F_SEAL_SEAL`, so N2 applies. |
| 8 | `shm_create` (macOS): `shm_open` (create) | 125 | OK | `CString` with no NUL possible; `O_EXCL` retry on `EEXIST`; mode passed as `c_int` for the variadic call. |
| 9 | `shm_create` (macOS): `shm_open` (ro twin) | 141 | OK (see L6) | Opened before the unlink. If either `owned` fails, the unlink still runs before the `?` (line 144), so no name leaks. L6 covers the short window between create and unlink. |
| 10 | `shm_create` (macOS): `shm_unlink` | 143 | OK | Result ignored deliberately (best-effort removal of the name). |
| 11 | `shm_create` (macOS): `ftruncate` | 148 | OK | The first and only `ftruncate` on a new object (macOS refuses a second one, which is the basis of M2 on macOS). |
| 12 | `shm_size`: `fstat` | 161 | OK | `MaybeUninit` written by the kernel. |
| 13 | `shm_size`: `assume_init` | 163 | OK | Only after `fstat` succeeded. |
| 14 | `shm_size_is_fixed` (Linux): `F_GET_SEALS` | 173 | OK (see C2) | A non-memfd fd fails with `EINVAL`, so it is rejected (good). The macOS branch returns `true` without asking: see C2. |
| 15 | `shm_seal_read_only` (Linux): `F_SEAL_FUTURE_WRITE` | 189 | OK (see N3) | Integer arguments. Needs Linux 5.1 or later. N3 covers a failure after the seal. |
| 16 | `shm_seal_read_only` (Linux): `open(/proc/self/fd/N)` | 193 | OK | NUL-terminated `CString`; `O_CLOEXEC`; through `owned`. |
| 17 | `RawMapping::drop`: `munmap` | 218 | OK | Exactly the pointer/length of the `mmap`; not `Clone`; once. |
| 18 | `shm_map`: `mmap(MAP_SHARED)` | 232 | OK (see C2) | `len > 0` is guaranteed by `check_len` in every caller. `MAP_FAILED` is checked. The kernel enforces `prot` against the fd mode and seals. A fault-free mapping relies on M2, which holds for regions we created (see C2 for peer-created ones). |
| 19 | `socket_pair`: `socketpair` | 259 | OK (see L5) | `[c_int; 2]` out array. On Linux `SOCK_CLOEXEC` is atomic. On macOS, close-on-exec is set afterwards (L5). |
| 20 | `socket_pair` (macOS): `setsockopt(SO_NOSIGPIPE)` | 268 | OK | `one` is a live `c_int`; the length matches. |
| 21 | `sock_recv`: `recv` | 294 | OK | Buffer length is exact; result clamped; `EINTR` retried; `MSG_DONTWAIT` is per call. |
| 22 | `sock_send`: `send` | 317 | OK | `MSG_NOSIGNAL` on Linux, `SO_NOSIGPIPE` on macOS. |
| 23 | `fd_scan_limit`: `sysconf` | 335 | **bug** (L3) | The call itself is fine. But `sysconf` returns `-1` for "indeterminate", `c_int::try_from(-1)` succeeds, and the clamp turns it into **256**, not 65 536. |
| 24 | `write_proc_file`: `open` | 344 | OK | Static NUL-terminated path, no `O_CREAT`. |
| 25 | `write_proc_file`: `write` | 349 | OK | Buffer formatted before the fork; exact length. |
| 26 | `write_proc_file`: `close` | 358 | OK | Once, on every path after a successful `open`. |
| 27 | `enter_namespaces`: `unshare` | 369 | OK | Flags only. Runs only in a freshly forked, single-threaded child, which `CLONE_NEWUSER` requires. |
| 28 | `namespaces_usable`: `fork` | 389 | OK | The child runs only `enter_namespaces` (open/write/close/unshare, no allocation; `io::Error::last_os_error` and `from_raw_os_error` do not allocate) and then `_exit`. Safe in a multi-threaded parent. |
| 29 | `namespaces_usable`: `_exit` | 397 | OK | Never returns into Rust code; no atexit handlers run. |
| 30 | `namespaces_usable`: `waitpid` | 405 | OK (nit) | Exact pid; `EINTR` retried. If the host has set `SIGCHLD` to `SIG_IGN`, `waitpid` fails with `ECHILD`, and namespaces are reported as unusable without any log line. Fail-safe (the result is `Reduced`), but silent. |
| 31 | `spawn`: `getuid`/`getgid` | 434 | OK | No preconditions. |
| 32 | `spawn`: `F_DUPFD_CLOEXEC` copies | 449 | OK | Copies get numbers at or above `first_free = 3 + n`; on an error, earlier copies drop. |
| 33 | `spawn`: `F_GETFD` probe | 461 | OK (see L2) | Query only. The probe races with other threads; see L2. |
| 34 | `spawn`: placeholder `F_DUPFD_CLOEXEC` | 464 | OK (see L2) | Close-on-exec, owned, dropped after `spawn` returns. |
| 35 | `spawn` hook: `dup2` | 498 | OK | `src >= first_free > target`, so `dup2` always clears `FD_CLOEXEC` on `target` and never closes a source. Runs between fork and exec: no allocation (`sources` and `id_maps` were allocated before the fork and are only read). |
| 36 | `spawn`: `CommandExt::pre_exec` | 508 | OK | The hook is async-signal-safe as described. `pre_exec` makes std use `fork`+`exec` instead of `posix_spawn`, which the design needs. |
| 37 | `mark_cloexec_from` (Linux): `close_range(CLOEXEC)` | 521 | OK | Only changes flags. `ENOSYS`/`EINVAL` (Linux before 5.11) fall back to the loop. |
| 38 | `mark_cloexec_from`: `F_SETFD` loop | 535 | concern (L3) | Each call is harmless, but the loop stops at `min(limit, 65536)`. On macOS this loop is the only mechanism. See L3. |

### `resincore-sandbox/src/ffi/windows.rs` (11)

| # | Block | Location | Verdict | Reasoning |
|---|---|---|---|---|
| 1 | `mitigation_get`: `GetProcessMitigationPolicy` | 83 | OK | Every policy in `RUNTIME_MITIGATIONS` / `WIN32K_MITIGATION` (dynamic code, strict handle, extension point, signature, image load, font, system-call disable) is a one-`DWORD` union in `winnt.h`. The buffer is a local `u32`, passed with `size_of::<u32>()`. |
| 2 | `ensure_mitigation`: `SetProcessMitigationPolicy` | 105 | OK | Reads the local `u32` only. The bit values match `winnt.h` (ImageLoad bits 0–2 = NoRemote / NoLowLabel / PreferSystem32; StrictHandle bits 0–1). The result is read back and compared. |
| 3 | `check_job`: `QueryInformationJobObject` (extended) | 125 | OK | Null job = this process's job; the buffer is a zero-initialised struct of exact size; the length out-param is optional. |
| 4 | `check_job`: `QueryInformationJobObject` (UI) | 147 | OK | As above. |
| 5 | `token_info`: size query | 174 | OK | Null/0 buffer; the error is ignored deliberately, and `len == 0` is treated as failure. |
| 6 | `token_info`: `GetTokenInformation` | 183 | OK | `Vec<u64>` is 8-aligned and at least `len` bytes; the size fits in `u32`. |
| 7 | `token_state`: `OpenProcessToken` | 202 | OK | Out-param is a local, used only on success (also null-checked). |
| 8 | `token_state`: `from_raw_handle` | 209 | OK | Fresh token handle, owned once. |
| 9 | `token_state`: label read, `GetSidSubAuthorityCount`, `GetSidSubAuthority` | 221 | OK | The buffer holds at least `size_of::<TOKEN_MANDATORY_LABEL>()` (checked) and is 8-aligned, so `.read()` is aligned. `Label.Sid` points into the same live `Vec`. The index is `count - 1` with `count > 0`. The SID is OS-produced, so its `SubAuthorityCount` matches its length. |
| 10 | `registry_write_probe`: `RegCreateKeyExW` | 258 | OK | NUL-terminated subkey; predefined root; `key` used only on `ERROR_SUCCESS`. |
| 11 | `registry_write_probe`: `RegCloseKey` + `RegDeleteKeyW` | 275 | OK | Closed once, then deleted by name (results ignored; the probe only matters if the create succeeded). |

### `resincore-sandbox/src/ffi/linux.rs` (15 blocks + 3 `unsafe fn`)

| # | Block | Location | Verdict | Reasoning |
|---|---|---|---|---|
| 1 | `set_no_new_privs`: `prctl` | 52 | OK | Typed `c_ulong` variadic arguments. |
| 2 | `landlock_abi`: `landlock_create_ruleset(NULL, 0, VERSION)` | 66 | OK | The kernel reads no memory in this mode. |
| 3 | `Ruleset::create`: `landlock_create_ruleset` | 102 | OK | 24-byte `#[repr(C)]` struct, the ABI-6 layout. The kernel uses `copy_struct_from_user`, so older kernels accept it only when the trailing fields are zero. `linux.rs` passes `net = 0` below ABI 4 and `scoped = 0` below ABI 6, which satisfies that. |
| 4 | `Ruleset::create`: `from_raw_fd` | 115 | OK | `r >= 0` checked; `i32::try_from`; fresh fd. |
| 5 | `allow_beneath`: `landlock_add_rule` | 134 | OK | `#[repr(C, packed)]` 12 bytes, matching `struct landlock_path_beneath_attr`. The `O_PATH` fd is alive for the call. Only a raw pointer to the packed struct is taken (no reference to a packed field), which is correct. |
| 6 | `restrict_self`: `landlock_restrict_self` | 155 | OK | Owned fd, zero flags; the fd closes after the call, which is allowed (enforcement does not need it). |
| 7 | `seccomp_install`: `seccomp(SET_MODE_FILTER, TSYNC)` | 190 | OK | `filter` outlives the call; length 1..=4096; `u16` length cannot truncate inside that range. A positive TSYNC result is treated as failure. |
| 8 | `set_syscall_result` (x86-64): `unsafe fn` + RAX write | 265 / 269 | OK | Called only from the handler with the kernel's `ucontext_t`. Writing RAX before `rt_sigreturn` is the standard way to set the trapped call's result (Chromium does the same). |
| 9 | `set_syscall_result` (aarch64): `unsafe fn` + x0 write | 277 / 280 | OK | As above, on `regs[0]`. |
| 10 | `set_syscall_result` (other): `unsafe fn` | 288 | OK | Empty. No filter is built on other architectures (`seccomp.rs` refuses), so it is never reached. |
| 11 | `on_denied_call`: `si_syscall` read | 302 | OK | Offset 24 is correct for the 64-bit `siginfo_t` (`si_signo`, `si_errno`, `si_code`, 4 bytes padding, then the union; `_sigsys._call_addr` is 8 bytes). Inside 128 bytes; read unaligned; null-checked. |
| 12 | `on_denied_call`: `write(2)` | 318 | OK | Stack buffer; `len <= LINE` by construction of `put_bytes`. `write`, `rt_sigreturn` and `sigaltstack` are in the allowlist (`seccomp.rs` 79, 95, 96), so neither the handler nor the return from it traps again. `errno` is clobbered, but the libc wrapper of the trapped call overwrites it from the forced `-EPERM` return. |
| 13 | `on_denied_call`: `set_syscall_result` call | 324 | OK | Context null-checked. |
| 14 | `install_denied_call_logger`: `mem::zeroed::<sigaction>` | 336 | OK | All-zero is a valid `sigaction`. glibc's and musl's `sigaction` wrappers supply `sa_restorer` themselves. |
| 15 | `install_denied_call_logger`: `sigemptyset` | 342 | OK | Local. |
| 16 | `install_denied_call_logger`: `sigaction(SIGSYS)` | 345 | OK | `SA_SIGINFO | SA_NODEFER`; the handler signature matches. `SA_NODEFER` matters: a SIGSYS raised while SIGSYS is blocked would make the kernel kill the process instead. |

### `resincore-sandbox/src/ffi/macos.rs` (4 + `unsafe extern`)

| # | Block | Location | Verdict | Reasoning |
|---|---|---|---|---|
| 0 | `unsafe extern "C"` declarations | 13 | concern (N1) | The signatures match `<sandbox.h>`, `<servers/bootstrap.h>` and `<mach/mach_port.h>`. `bootstrap_port` and `mach_task_self_` are declared as immutable `static`s, but libSystem writes both (at start-up and again in a forked child). See N1. |
| 1 | `apply_profile`: `sandbox_init` | 39 | OK | `CString` outlives the call; `error` is a local out-param. |
| 2 | `apply_profile`: `CStr::from_ptr` + `sandbox_free_error` | 48 | OK | Only on failure with non-null `error`; copied first, freed once with the matching function. |
| 3 | `mach_lookup`: `bootstrap_look_up` (reads `bootstrap_port`) | 63 | OK (N1) | `&CStr` name; `port` is a local out-param. |
| 4 | `mach_lookup`: `mach_port_deallocate` (reads `mach_task_self_`) | 68 | OK | Only after `KERN_SUCCESS`; once. |

## Findings, ranked by severity

Severity is about what a hostile renderer or the environment can do. "Latent" means the path
cannot be reached today, but a change already planned for wave B (child-to-parent handle passing;
`pipe.rs` mentions `SCM_RIGHTS`) would make it reachable.

### C2 — Medium, latent: a peer-created region can still fault on Windows, macOS and Linux

**Where:** `SharedMemory::from_handle` (`shm.rs:223`), `ffi::shm_size_is_fixed`
(`unix.rs:169`, the macOS branch), `ffi::shm_map` (both OSes). `UNSAFE.md` invariant M2.

**What:** M2 says received regions are checked so that access "never faults". That is true for
regions created by `SharedMemory::create`. It is not true for a region created by a hostile
process:

- **macOS:** `shm_size_is_fixed` returns `true` for any descriptor. A regular file, or a file on
  a filesystem the peer controls, passes the `fstat` size check and maps. The peer then
  `ftruncate`s it to 0, and the next `read_at` raises **SIGBUS** in the reader.
- **Windows:** the trial `MapViewOfFile` checks size and rights, not backing. A section created
  with `SEC_RESERVE` maps successfully, but touching an uncommitted page raises an **access
  violation**. A section backed by a file on a network share or removable drive can raise
  `EXCEPTION_IN_PAGE_ERROR`.
- **Linux:** the seal check accepts an `MFD_HUGETLB` memfd. Faulting a hugetlb page when the
  hugepage pool is exhausted raises **SIGBUS**.

**Today:** handles flow only from parent to child (`Command::pass_*` → `*::from_arg`). The trusted
browser creates every region, so this is not reachable.

**Failure scenario once regions can flow child → browser:** a compromised renderer sends a
`SEC_RESERVE` section (Windows) or a truncatable file fd (macOS) as a "frame buffer". The
browser's `read_at` crashes the browser process. Every tab dies (DoS of the trusted process).

**Suggested direction for the reviewer to decide on:**
- Restrict `from_handle` to `from_arg` (parent-supplied) until a peer-facing receive path exists.
- That receive path should verify the object type: Windows `NtQuerySection`
  `SectionBasicInformation` attributes (reject `SEC_RESERVE` / image / file-backed); macOS: refuse
  anything that is not a POSIX shm object, or use Mach memory entries; Linux: refuse
  `MFD_HUGETLB` (check `fstatfs` for `HUGETLBFS_MAGIC`).
- Fix the M2 text in `UNSAFE.md` to say "created by us".

### L1 — Low: an early `?` in Windows `spawn` leaves passed handles inheritable

**Where:** `ffi/windows.rs:920-922`.

**What:** `for &h in &list { set_inherit(h, true)?; }` returns on the first failure, so the
handles already flagged are not reset. The cleanup loop at lines 924-928 is skipped. The `pass`
handles belong to the `Command` and live on in the parent until it drops.

**Failure scenario:** `SetHandleInformation` fails on the k-th handle (rare: for example, an
invalid value among the std copies). Handles 0..k−1, which may be the renderer's IPC pipe ends or
a writable section, stay inheritable. The next `std::process::Command` anywhere in the browser
(std passes `bInheritHandles = TRUE` with no handle list) or a shell-execute helper then inherits
them. An unrelated child gets the renderer's pipe or a writable section.

**Fix:** run the reset loop on every path (a guard that clears the flag on drop), or flag
handles one at a time and reset the ones already flagged before returning the error.

### L2 — Low: inheritance and close-on-exec windows that race with other threads

Two related races, each partly listed in the "Known limits" of `UNSAFE.md`:

- **Windows** (known limit, confirmed): between `set_inherit(true)` and `set_inherit(false)`,
  any `CreateProcess` on another thread with `bInheritHandles = TRUE` (std's `Command`, and
  anything that uses `ShellExecute`) inherits the renderer's handles.
  **Failure scenario:** the browser spawns a renderer while the updater thread runs a
  `std::process::Command`. The updater child inherits the renderer's pipe and section handles.
  Mitigation: route every spawn in the browser through `resincore-platform` (one lock), or
  document that std's `Command` must not be used in the browser process.
- **Unix** (not listed): placeholders fill free targets in `3..first_free` (`unix.rs:457-469`).
  If another thread *closes* a descriptor in that range after the probe and before the fork, a
  free target number reappears. std's exec-error pipe can land there, and the child's
  `dup2(src, target)` then replaces it.
  **Failure scenario:** `exec` of the renderer binary fails (deleted during update). std's child
  writes its 8-byte error to the descriptor that now sits at `target`, which is the renderer's IPC
  socket end. The parent sees "spawned" instead of the error, and the browser's IPC reader receives 8
  bytes of garbage. Not memory-unsafe; misreported failure plus a malformed frame (which the IPC
  decoder must reject anyway).

### L3 — Low (bug): `fd_scan_limit` maps "indeterminate" to 256, and the fallback stops at 65 536

**Where:** `unix.rs:333-337`, `unix.rs:533-536`.

**What:** `sysconf(_SC_OPEN_MAX)` returns `-1` when the limit is indeterminate.
`c_int::try_from(-1)` is `Ok(-1)`, and `.clamp(256, 65_536)` gives **256**; the `unwrap_or(65_536)`
default is never used for this case. Separately, the documented cap of 65 536 applies whenever
`close_range(CLOSE_RANGE_CLOEXEC)` is unavailable: always on macOS, and on Linux before 5.11.

**Failure scenario (macOS, where the loop is the only mechanism):** a browser launched from a
shell with a raised `ulimit -n` holds a non-close-on-exec descriptor above the scan limit (a
library or GPU driver fd opened without `O_CLOEXEC`). The renderer inherits it. That is a sandbox
escape primitive if the fd is, for example, a writable file or a socket to a privileged service.
The `-1 → 256` case widens the gap from "above 65 536" to "above 256".

**Fix:** treat a negative `sysconf` as "unknown" and use 65 536. On macOS, consider
`posix_spawn` with `POSIX_SPAWN_CLOEXEC_DEFAULT` (already noted in Known limits).

### L4 — Low: `GRANT_LOCK` serialises only one process; `SetNamedSecurityInfoW` on a directory walks its tree

**Where:** `ffi/windows.rs:706-783`.

**What:** The DACL read-modify-write is serialised within one browser process. Two browser
processes starting renderers with *different* AppContainer names at the same moment can each
read the old DACL and write back their own version. The second write drops the first ACE, and the
first renderer's spawn fails with access denied (fail-closed, so DoS only). Separately, calling
`SetNamedSecurityInfoW(DACL_SECURITY_INFORMATION)` on the executable's directory, without a
`PROTECTED_`/`UNPROTECTED_` flag, re-propagates inheritable ACEs to every file below it. That is
slow on a large directory (a `target/` tree), and if it fails partway it leaves the tree partly
rewritten. It also needs `WRITE_DAC` on the install directory, which an ordinary user does not
have under `Program Files`. Not memory safety; listed because the block's correctness argument
leans on the lock.

### L5 — Low (macOS): `socket_pair` sets close-on-exec after creation

**Where:** `unix.rs:252-279`.

**What:** macOS has no `SOCK_CLOEXEC`, so `set_cloexec` runs after `socketpair`. A `fork`+`exec`
on another thread in that window inherits both ends. Same class as L2. A process-wide spawn lock
shared with `spawn` would close it.

### L6 — Low (macOS): the shm name exists briefly with read-write access for the same user

**Where:** `unix.rs:118-149`.

**What:** Between `shm_open(O_CREAT | O_EXCL, 0600)` and `shm_unlink`, any process of the same
user that guesses the name (`/pt<pid>.<n>.<nanos>`, mostly predictable) can `shm_open` it
read-write and keep a writable descriptor. A Seatbelt-confined renderer should not have
`ipc-posix-shm` rights, so this matters only for non-sandboxed same-user code, which is already
trusted at that level. Worth confirming in the Seatbelt profile.

### C1 — Informational: cross-process data race on shared memory

`read_at` / `write_at` use `ptr::copy_nonoverlapping` on memory the peer may write at the same
time. Under the Rust/C++ memory model that is a data race. In practice the compiler cannot see the
other process, the copy is not elided or reordered in a harmful way, and the "copy, then
validate" rule means no decision is made on bytes that can still change. This is how Chromium
(Mojo) and other IPC layers do it. The reviewer should consciously accept it, or ask for
volatile or atomic per-word copies if they want to stay strictly inside the model.

### C6 — Informational: H3 trusts the parent's token values

`adopt_inherited` makes sure a value is adopted once and is open. It cannot tell whether the value
names the handle the parent passed or some other handle the child already owns, such as one std
opened. A wrong token from the parent would create two owners and a double close. The parent is
trusted and the tokens are generated by `Command`, so this is acceptable. It is stated in
`UNSAFE.md`; listed so the reviewer signs off on the trust assumption explicitly.

### N1 — Nit (macOS): mutable C globals declared as immutable `static`

`bootstrap_port` and `mach_task_self_` are written by libSystem at initialisation and again in a
forked child (`_mach_fork_child`). Declaring them as plain `static` lets the compiler assume they
never change. Reads happen only after `main` in the process that called `lockdown`, so it is
harmless today. Declare them as `static mut` and read with `ptr::read(&raw const X)`, or use
the `mach_task_self()` function, to be exact.

### N2 — Nit (Linux): no `F_SEAL_SEAL` on new memfds

A peer holding the read-write descriptor can add `F_SEAL_FUTURE_WRITE` (or `F_SEAL_WRITE`
once no writable mapping exists). Our later writable `map()` then fails. That is DoS of the
producer only, not memory safety. Adding `F_SEAL_SEAL` after the shrink/grow seals would stop it,
but it would also block the later `F_SEAL_FUTURE_WRITE` that `seal_read_only` needs. So this is a
design choice to record, not a change to make blindly.

### N3 — Nit (Linux): `seal_read_only` can leave `writable = true` after sealing

If `F_ADD_SEALS(F_SEAL_FUTURE_WRITE)` succeeds and the `/proc/self/fd` reopen then fails (for
example, `/proc` is not mounted), `SharedMemory::seal_read_only` returns the error with `writable`
still `true`. A later `map()` then asks for `PROT_WRITE` and fails with `EPERM`. That is an
error, not UB, and the state flag is inconsistent.

### N4 — Nit (Windows): `OpenClipboard(NULL)` then `EmptyClipboard`

The documentation says a null-owner open makes `SetClipboardData` fail after `EmptyClipboard`.
In practice it works on current Windows, and the error path frees the allocation correctly, so
memory handling is fine. Listed because the `// SAFETY:` comment at line 1183 says the system owns `h` "on
success", which is correct, but success is not guaranteed by the documentation.

### N5 — Nit: `resincore-sandbox/UNSAFE.md` table split by a blank line

In the `src/ffi/linux.rs` table, a blank line before the `set_syscall_result` row ends the table.
The last three rows (`set_syscall_result`, `on_denied_call`, `install_denied_call_logger`) do not
render as a table, so they are easy to miss in review.

## Observations not about `unsafe`

These came up while reading and are outside this review's scope:

- `set_inherit` and `set_cloexec` take raw values instead of `&OwnedHandle` / `&OwnedFd`, so H2
  is upheld by the callers rather than by the types. A borrowed-handle type (`BorrowedHandle<'_>`,
  `BorrowedFd<'_>`) would let the compiler check it.
- `dacl_allows` skips deny ACEs (documented). A deny ACE for the container makes the spawn fail
  closed.

## Test run

`cargo test -p resincore-platform -p resincore-sandbox` on Windows 11 (x86-64), at `bd623db`:
all pass. `resincore-platform`: 35 unit tests passed (1 ignored) and 9 `child_process` tests
passed. `resincore-sandbox`: 7 `selftest` tests passed. The tests cover the Windows blocks only.
Linux and macOS were not run (no machine available), so every Linux/macOS verdict above comes
from reading only.

## What the human reviewer still has to do

1. Read every block, using the tables above as a checklist, not as a conclusion.
2. Decide on C2 before wave B adds any child-to-parent handle transfer.
3. Decide whether L1 and L3 are fixed before the sign-off or tracked.
4. Accept or reject C1 and C6 explicitly.
5. Run the Linux and macOS paths (`resincore-sandbox` self-test) on real machines. None of the
   Unix code has run yet.
6. Record the sign-off, with the reviewer's name and the revision, as ADR 0011 C.3 requires.
