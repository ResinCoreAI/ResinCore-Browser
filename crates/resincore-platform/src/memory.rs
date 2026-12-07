//! Memory of processes and of the machine (phase-3 design §16.3, ADR 0012).
//!
//! "Private bytes" is the measure ADR 0012 sums over every process of the browser:
//!
//! - Windows: the private working set (`PROCESS_MEMORY_COUNTERS_EX2`), or the private commit on
//!   a Windows too old to report it.
//! - Linux: resident minus shared pages of `/proc/<pid>/statm` (an approximation of PSS that
//!   leaves out shared-memory sections and the mapped binary).
//! - macOS: `phys_footprint` (`proc_pid_rusage`).
//!
//! None of them counts the pages of a shared-memory section the process maps, so a caller that
//! creates sections (the browser's tile sections) adds those once itself.

use std::io;

#[cfg(unix)]
use crate::ffi;

/// Physical memory of the machine in bytes.
pub fn physical_memory() -> io::Result<u64> {
    #[cfg(windows)]
    {
        crate::ffi::physical_memory()
    }
    #[cfg(target_os = "macos")]
    {
        ffi::physical_memory()
    }
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/meminfo")?;
        parse_meminfo_total(&text).ok_or_else(|| io::Error::other("no MemTotal in /proc/meminfo"))
    }
}

/// Private bytes of the current process.
pub fn current_process_bytes() -> io::Result<u64> {
    #[cfg(windows)]
    {
        crate::ffi::current_private_bytes()
    }
    #[cfg(unix)]
    {
        pid_private_bytes(std::process::id())
    }
}

/// Private bytes of process `pid` (Unix; on Windows a process is measured through its handle,
/// [`crate::ChildProcess::private_bytes`]).
#[cfg(unix)]
pub(crate) fn pid_private_bytes(pid: u32) -> io::Result<u64> {
    #[cfg(target_os = "macos")]
    {
        ffi::process_footprint(pid)
    }
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string(format!("/proc/{pid}/statm"))?;
        let pages = parse_statm_private(&text)
            .ok_or_else(|| io::Error::other("unexpected /proc/<pid>/statm"))?;
        Ok(pages.saturating_mul(ffi::page_size()))
    }
}

/// Resident minus shared pages from the text of `/proc/<pid>/statm`
/// (`size resident shared text lib data dt`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_statm_private(text: &str) -> Option<u64> {
    let mut fields = text.split_ascii_whitespace().map(str::parse::<u64>);
    let _size = fields.next()?.ok()?;
    let resident = fields.next()?.ok()?;
    let shared = fields.next()?.ok()?;
    Some(resident.saturating_sub(shared))
}

/// `MemTotal` (bytes) from the text of `/proc/meminfo` (`MemTotal:   16318588 kB`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_meminfo_total(text: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
    let mut parts = line["MemTotal:".len()..].split_ascii_whitespace();
    let n: u64 = parts.next()?.parse().ok()?;
    match parts.next() {
        Some("kB") | None => Some(n.saturating_mul(1024)),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statm_is_resident_minus_shared() {
        assert_eq!(parse_statm_private("5000 1200 300 10 0 900 0\n"), Some(900));
        assert_eq!(parse_statm_private("5000 100 300 10 0 900 0"), Some(0));
        assert_eq!(parse_statm_private("5000 1200"), None);
        assert_eq!(parse_statm_private("a b c"), None);
        assert_eq!(parse_statm_private(""), None);
    }

    #[test]
    fn meminfo_total_in_bytes() {
        let text = "MemTotal:       16318588 kB\nMemFree:         1234 kB\n";
        assert_eq!(parse_meminfo_total(text), Some(16_318_588 * 1024));
        assert_eq!(parse_meminfo_total("MemFree: 1 kB\n"), None);
        assert_eq!(parse_meminfo_total("MemTotal: x kB\n"), None);
        assert_eq!(parse_meminfo_total("MemTotal: 5 MB\n"), None);
    }

    #[test]
    fn this_process_and_machine_have_memory() {
        let own = current_process_bytes().expect("own memory");
        let ram = physical_memory().expect("machine memory");
        assert!(own > 0, "{own}");
        assert!(ram >= 256 << 20, "{ram}");
        assert!(own < ram, "{own} < {ram}");
        // Touching 16 MiB shows up as private memory (allow for pages the allocator keeps).
        let block = std::hint::black_box(vec![1u8; 16 << 20]);
        let more = current_process_bytes().expect("own memory");
        assert!(more >= own + (8 << 20), "{own} -> {more}");
        drop(block);
    }
}
