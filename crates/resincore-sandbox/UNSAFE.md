# `unsafe` in `resincore-sandbox`

For the separate reviewer of ADR 0011 C.3 (phase-3 design §23 item 4). `unsafe` appears only in
`src/ffi/` (`windows.rs`, `linux.rs`, `macos.rs`); `lib.rs` allows `unsafe_code` on that one `mod`
line and warns on `clippy::undocumented_unsafe_blocks`. Every block carries a `// SAFETY:`
comment; this file groups them by function. Everything outside `ffi` is safe code, including the
seccomp program builder (`src/seccomp.rs`) and the Landlock masks (`src/linux.rs`).

The spawn-time attributes (AppContainer, job, start-up mitigations, Linux namespaces) are in
`resincore-platform` and listed in its `UNSAFE.md`.

## `src/ffi/windows.rs` (11)

| Function | Calls | Invariant |
|---|---|---|
| `mitigation_get` | `GetProcessMitigationPolicy` | Every policy passed (`RUNTIME_MITIGATIONS`, `WIN32K_MITIGATION`) is a single 32-bit flags word; the buffer is a local `u32` of exactly that size; the pseudo-handle names this process. |
| `ensure_mitigation` | `SetProcessMitigationPolicy` | As above; the call only reads the local `u32`. The result is read back and compared. |
| `check_job` | `QueryInformationJobObject` ×2 | Null job handle = the job of this process; each buffer is a zero-initialized local of the class's struct with its exact `size_of`; the length out-param is optional (null). |
| `token_info` | `GetTokenInformation` ×2 | First call: null buffer of size 0 (length query only). Second: a `Vec<u64>` (8-byte aligned) of at least the returned length. |
| `token_state` | `OpenProcessToken`, `OwnedHandle::from_raw_handle`, read of `TOKEN_MANDATORY_LABEL`, `GetSidSubAuthorityCount`, `GetSidSubAuthority` | The token handle is owned right after it was opened (closed once); the label buffer is aligned and checked to hold the struct; its SID points into the same live buffer; the sub-authority index is below the SID's own count. |
| `registry_write_probe` | `RegCreateKeyExW`, `RegCloseKey`, `RegDeleteKeyW` | Predefined root key, NUL-terminated subkey, null class and security attributes; the key is closed once, only after a successful create. |

## `src/ffi/linux.rs` (15)

| Function | Calls | Invariant |
|---|---|---|
| `set_no_new_privs` | `prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0)` | Integer arguments only (typed `c_ulong` locals for the variadic call). |
| `landlock_abi` | `syscall(landlock_create_ruleset, NULL, 0, VERSION)` | With the version flag the kernel reads no memory. |
| `Ruleset::create` | `syscall(landlock_create_ruleset)`, `OwnedFd::from_raw_fd` | The attribute struct is a live, fully initialized `#[repr(C)]` local passed with its `size_of` (24 bytes, the ABI-6 layout; older kernels accept it because the fields they do not know are zero). The returned descriptor is owned at once (closed once). |
| `Ruleset::allow_beneath` | `syscall(landlock_add_rule, PATH_BENEATH)` | The rule struct is `#[repr(C, packed)]` like the kernel's; the ruleset and the `O_PATH` directory descriptor stay open for the whole call. |
| `Ruleset::restrict_self` | `syscall(landlock_restrict_self)` | A descriptor we own, zero flags. |
| `seccomp_install` | `syscall(seccomp, SET_MODE_FILTER, TSYNC, &sock_fprog)` | The program is copied into a `Vec<libc::sock_filter>` (libc's layout of the kernel struct) that outlives the call; length checked to 1..=4096 (`BPF_MAXINSNS`); the kernel copies and verifies the program before installing it. A positive result (a thread that could not be synchronized) is an error. |

| `set_syscall_result` (x86-64, aarch64; an `unsafe fn`) | write of RAX / x0 in `ucontext_t.uc_mcontext` | Only called from the `SIGSYS` handler with the `ucontext_t` the kernel passed it, which is live until the handler returns; the register holds the trapped call's result. |
| `on_denied_call` (the `SIGSYS` handler) | unaligned read of `si_syscall`, `libc::write`, `set_syscall_result` | The `siginfo_t` pointer is the kernel's (null-checked); `si_syscall` is the `i32` at byte 24 of the 64-bit layout (`_sigsys`: `_call_addr` then `_syscall`), inside the 128-byte struct. Only async-signal-safe work: an atomic counter, a stack buffer, `write(2)` (allowed by both filters). The call returns `-EPERM`, as `SECCOMP_RET_ERRNO` would. |
| `install_denied_call_logger` | `mem::zeroed::<sigaction>`, `sigemptyset`, `sigaction(SIGSYS)` | An all-zero `sigaction` is valid (no handler, no restorer); the handler is a function pointer of the `SA_SIGINFO` signature; the struct outlives the call; the old action is not requested. Installed before the filter, and only when `SECCOMP_LOG_ENV=1` (diagnostics: the denial itself is the same). |

## `src/ffi/macos.rs` (4)

| Function | Calls | Invariant |
|---|---|---|
| `apply_profile` | `sandbox_init(profile, 0, &err)`, `CStr::from_ptr`, `sandbox_free_error` | The profile is a `CString` (no interior NUL, checked) that outlives the call; flags 0 = SBPL source. On failure the error string is copied, then freed once with the matching function; a null error pointer is not read. |
| `mach_lookup` | read of `bootstrap_port`, `bootstrap_look_up`, read of `mach_task_self_`, `mach_port_deallocate` | Both statics are set by libSystem before `main` and never written by us; the service name is a `&CStr`; the send right we get is released once, only after a successful lookup. |

## Known limits for review

- Landlock restricts only the calling thread and threads created after it (seccomp, by contrast,
  is synchronized to every thread): `lockdown` must run before worker threads start.
- macOS: `sandbox_init` is deprecated in the SDK headers (still the documented way to apply an
  SBPL string); `bootstrap_port` and `mach_task_self_` are declared by hand rather than through
  bindings.
