//! Tab lifecycle and memory pressure (phase-3 design §16, WP-LC): the thresholds tied to the
//! machine's memory ([`MemoryPolicy`]), what the runtime measures ([`MemoryReport`], through a
//! [`MemorySource`] that tests replace), and how often it measures ([`MemorySampler`]).
//!
//! The decisions themselves (which tab is frozen or discarded, which process a new site
//! goes to) are made by `Browser`, which knows the tabs; everything here is plain data and
//! arithmetic so each rule is tested on its own.

use std::time::{Duration, Instant};

use resincore_ipc::types::RendererId;
use resincore_platform::ChildProcess;

use crate::memory::MAX_RENDERER_PROCESSES;

/// A background tab is frozen after this long in the background (ms on the browser clock).
pub const FREEZE_AFTER_MS: u64 = 5 * 60 * 1000;
/// The runtime measures memory this often.
pub const MEMORY_SAMPLE_INTERVAL: Duration = Duration::from_secs(10);
/// Most sites whose cookie state the browser remembers; a site beyond it counts as having
/// cookies (it never shares a process).
pub const MAX_COOKIE_SITES: usize = 1024;
/// Fewest renderer processes any machine gets.
pub const MIN_RENDERER_PROCESSES: usize = 4;
/// Most renderer processes any machine gets.
pub const MAX_RENDERER_CAP: usize = 32;

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// How hard the browser should work to give memory back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pressure {
    /// Below the moderate threshold: only tabs hidden for long are frozen.
    Normal,
    /// At or above the moderate threshold: every background tab is frozen.
    Moderate,
    /// At or above the critical threshold: frozen, and one tab discarded per report.
    Critical,
}

/// Thresholds tied to the machine's memory (design §16.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryPolicy {
    /// Most renderer processes (design §16.5; ARCHITECTURE §3.3: 8 GB → 12).
    pub renderer_cap: usize,
    /// Total bytes from which every background tab is frozen.
    pub moderate: u64,
    /// Total bytes from which background tabs are discarded.
    pub critical: u64,
}

impl Default for MemoryPolicy {
    /// The policy of a machine whose memory is not known (that of 8 GB).
    fn default() -> Self {
        MemoryPolicy::for_ram(None)
    }
}

impl MemoryPolicy {
    /// The policy for a machine with `ram` bytes (`None`: not known, taken as 8 GiB but with
    /// the cap of [`MAX_RENDERER_PROCESSES`]).
    pub fn for_ram(ram: Option<u64>) -> MemoryPolicy {
        let ram_known = ram.filter(|r| *r > 0);
        let ram = ram_known.unwrap_or(8 * GIB);
        let renderer_cap = match ram_known {
            // Rounded to the nearest GiB, so 7.9 GiB of usable memory on an "8 GB" machine
            // still gets 12.
            Some(r) => {
                let gib = r.saturating_add(GIB / 2) / GIB;
                let cap = usize::try_from(gib.saturating_mul(3) / 2).unwrap_or(usize::MAX);
                cap.clamp(MIN_RENDERER_PROCESSES, MAX_RENDERER_CAP)
            }
            None => MAX_RENDERER_PROCESSES,
        };
        MemoryPolicy {
            renderer_cap,
            moderate: (ram / 8).max(256 * MIB),
            critical: (ram / 4).max(512 * MIB),
        }
    }

    /// The pressure at `total` bytes.
    pub fn pressure(&self, total: u64) -> Pressure {
        if total >= self.critical {
            Pressure::Critical
        } else if total >= self.moderate {
            Pressure::Moderate
        } else {
            Pressure::Normal
        }
    }
}

/// One renderer process in a [`MemoryReport`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RendererProcessMemory {
    /// Its OS process id.
    pub pid: u32,
    /// The renderer channels (tabs) it hosts; empty for the spare.
    pub channels: Vec<RendererId>,
    /// Its private bytes.
    pub bytes: u64,
}

/// Memory of every process of the browser at one moment (design §16.3, ADR 0012).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryReport {
    /// Private bytes of the browser process.
    pub browser: u64,
    /// Private bytes of the network process, if it runs apart.
    pub network: Option<u64>,
    /// Every renderer process that runs apart, the spare included.
    pub renderers: Vec<RendererProcessMemory>,
    /// Bytes of tile buffers in shared sections that are in use, counted once (the private
    /// figures above leave shared sections out).
    pub tiles: u64,
}

impl MemoryReport {
    /// Everything: what ADR 0012 calls the memory of the browser.
    pub fn total(&self) -> u64 {
        self.renderers
            .iter()
            .fold(self.browser, |sum, r| sum.saturating_add(r.bytes))
            .saturating_add(self.network.unwrap_or(0))
            .saturating_add(self.tiles)
    }

    /// The renderer process hosting `channel`, if one in this report does.
    pub fn renderer_of(&self, channel: RendererId) -> Option<&RendererProcessMemory> {
        self.renderers
            .iter()
            .find(|r| r.channels.contains(&channel))
    }
}

/// Where memory figures come from: the operating system ([`OsMemory`]), or a fake in tests.
pub trait MemorySource {
    /// Private bytes of the browser's own process.
    fn own(&mut self) -> Option<u64>;
    /// Private bytes of a child process.
    fn child(&mut self, child: &ChildProcess) -> Option<u64>;
}

/// The operating system's figures ([`resincore_platform::memory`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct OsMemory;

impl MemorySource for OsMemory {
    fn own(&mut self) -> Option<u64> {
        resincore_platform::memory::current_process_bytes().ok()
    }
    fn child(&mut self, child: &ChildProcess) -> Option<u64> {
        child.private_bytes().ok()
    }
}

/// The machine's memory as the operating system reports it, if it does.
pub fn physical_memory() -> Option<u64> {
    resincore_platform::memory::physical_memory()
        .ok()
        .filter(|r| *r > 0)
}

/// When a runtime measures next, and with what.
pub struct MemorySampler {
    source: Box<dyn MemorySource>,
    interval: Duration,
    next: Option<Instant>,
}

impl std::fmt::Debug for MemorySampler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemorySampler")
            .field("interval", &self.interval)
            .field("next", &self.next)
            .finish()
    }
}

impl Default for MemorySampler {
    fn default() -> Self {
        MemorySampler::new(Box::new(OsMemory), MEMORY_SAMPLE_INTERVAL)
    }
}

impl MemorySampler {
    /// Measures with `source` every `interval` (the first time one interval after the first
    /// [`MemorySampler::due`] call).
    pub fn new(source: Box<dyn MemorySource>, interval: Duration) -> MemorySampler {
        MemorySampler {
            source,
            interval,
            next: None,
        }
    }

    /// Whether a measurement is due now; if so, the next one is one interval later.
    pub fn due(&mut self, now: Instant) -> bool {
        match self.next {
            None => {
                self.next = Some(now + self.interval);
                false
            }
            Some(t) if now >= t => {
                self.next = Some(now + self.interval);
                true
            }
            Some(_) => false,
        }
    }

    /// The source of the figures.
    pub fn source(&mut self) -> &mut dyn MemorySource {
        self.source.as_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cap_follows_the_machine() {
        let cap = |gib: u64| MemoryPolicy::for_ram(Some(gib * GIB)).renderer_cap;
        assert_eq!(cap(8), 12, "ARCHITECTURE §3.3");
        assert_eq!(cap(4), 6);
        assert_eq!(cap(16), 24);
        assert_eq!(cap(2), MIN_RENDERER_PROCESSES);
        assert_eq!(cap(64), MAX_RENDERER_CAP);
        // An "8 GB" machine reports a little less.
        assert_eq!(
            MemoryPolicy::for_ram(Some(8 * GIB - 200 * MIB)).renderer_cap,
            12
        );
        assert_eq!(
            MemoryPolicy::for_ram(None).renderer_cap,
            MAX_RENDERER_PROCESSES
        );
        assert_eq!(
            MemoryPolicy::for_ram(Some(0)).renderer_cap,
            MAX_RENDERER_PROCESSES
        );
    }

    #[test]
    fn thresholds_follow_the_machine() {
        let p = MemoryPolicy::for_ram(Some(8 * GIB));
        assert_eq!((p.moderate, p.critical), (GIB, 2 * GIB));
        let small = MemoryPolicy::for_ram(Some(GIB));
        assert_eq!((small.moderate, small.critical), (256 * MIB, 512 * MIB));
        assert_eq!(MemoryPolicy::default(), MemoryPolicy::for_ram(None));
        assert_eq!(p.pressure(GIB - 1), Pressure::Normal);
        assert_eq!(p.pressure(GIB), Pressure::Moderate);
        assert_eq!(p.pressure(2 * GIB), Pressure::Critical);
        assert_eq!(p.pressure(u64::MAX), Pressure::Critical);
    }

    #[test]
    fn a_report_adds_up_every_process_once() {
        let r = MemoryReport {
            browser: 10,
            network: Some(5),
            renderers: vec![
                RendererProcessMemory {
                    pid: 7,
                    channels: vec![RendererId(1), RendererId(2)],
                    bytes: 20,
                },
                RendererProcessMemory {
                    pid: 8,
                    channels: Vec::new(),
                    bytes: 4,
                },
            ],
            tiles: 100,
        };
        assert_eq!(r.total(), 139);
        assert_eq!(r.renderer_of(RendererId(2)).map(|p| p.pid), Some(7));
        assert_eq!(r.renderer_of(RendererId(3)), None);
        let huge = MemoryReport {
            browser: u64::MAX,
            tiles: 1,
            ..MemoryReport::default()
        };
        assert_eq!(huge.total(), u64::MAX);
    }

    #[test]
    fn the_sampler_waits_one_interval() {
        let mut s = MemorySampler::new(Box::new(OsMemory), Duration::from_secs(10));
        let t0 = Instant::now();
        assert!(!s.due(t0));
        assert!(!s.due(t0 + Duration::from_secs(9)));
        assert!(s.due(t0 + Duration::from_secs(10)));
        assert!(!s.due(t0 + Duration::from_secs(11)));
        assert!(s.due(t0 + Duration::from_secs(20)));
        assert!(s.source().own().is_some_and(|b| b > 0));
    }
}
