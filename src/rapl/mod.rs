//! CPU energy counters (Intel/AMD RAPL), behind one platform-neutral API.
//!
//! * FreeBSD: MSRs read through cpuctl(4), read-only (`freebsd.rs`).
//! * Linux:   the powercap sysfs interface, `/sys/class/powercap/intel-rapl:*` (`linux.rs`).

#[cfg(target_os = "freebsd")]
mod freebsd;
#[cfg(target_os = "freebsd")]
use freebsd as imp;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as imp;

use std::io;

/// How to grant access, shown when opening the counters fails.
pub const HINT: &str = imp::HINT;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Whole CPU package.
    Pkg,
    /// Cores.
    Pp0,
    /// Integrated GPU ("uncore" zone on Linux client CPUs).
    Pp1,
    /// Memory.
    Dram,
}

/// One hardware energy counter.
pub struct Counter {
    pub kind: Kind,
    /// The counter wraps to 0 when it reaches this value.
    pub wrap: u64,
    pub joules_per_tick: f64,
}

/// Which domains this machine exposes.
#[derive(Clone, Copy, Default)]
pub struct Domains {
    pub pkg: bool,
    pub pp0: bool,
    pub pp1: bool,
    pub dram: bool,
}

/// Watts per domain over one interval (summed over all packages/sockets).
#[derive(Clone, Copy, Default)]
pub struct Power {
    pub pkg: Option<f64>,
    pub pp0: Option<f64>,
    pub pp1: Option<f64>,
    pub dram: Option<f64>,
}

/// Raw counter values, index-aligned with `Rapl::counters`.
pub struct Snapshot(Vec<Option<u64>>);

pub struct Rapl {
    backend: imp::Backend,
    counters: Vec<Counter>,
    pub domains: Domains,
    /// Package thermal design power / long-term power limit, if known.
    pub tdp_w: Option<f64>,
    /// Where the data comes from, e.g. "/dev/cpuctl0 · 15.3 µJ/tick".
    pub label: String,
}

impl Rapl {
    pub fn open() -> io::Result<Self> {
        let (backend, counters, tdp_w, label) = imp::Backend::open()?;
        let has = |k| counters.iter().any(|c| c.kind == k);
        let domains = Domains { pkg: has(Kind::Pkg), pp0: has(Kind::Pp0), pp1: has(Kind::Pp1), dram: has(Kind::Dram) };
        Ok(Self { backend, counters, domains, tdp_w, label })
    }

    pub fn sample(&self) -> Snapshot {
        Snapshot((0..self.counters.len()).map(|i| self.backend.read(i)).collect())
    }

    /// Average power between two snapshots taken `secs` apart. Handles counter wraparound.
    pub fn power(&self, a: &Snapshot, b: &Snapshot, secs: f64) -> Power {
        compute_power(&self.counters, &a.0, &b.0, secs)
    }
}

fn compute_power(counters: &[Counter], a: &[Option<u64>], b: &[Option<u64>], secs: f64) -> Power {
    let mut p = Power::default();
    if secs <= 0.0 {
        return p;
    }
    for (i, c) in counters.iter().enumerate() {
        let (Some(x), Some(y)) = (a[i], b[i]) else { continue };
        let ticks = if y >= x { y - x } else { c.wrap.saturating_sub(x) + y };
        let w = ticks as f64 * c.joules_per_tick / secs;
        let slot = match c.kind {
            Kind::Pkg => &mut p.pkg,
            Kind::Pp0 => &mut p.pp0,
            Kind::Pp1 => &mut p.pp1,
            Kind::Dram => &mut p.dram,
        };
        *slot = Some(slot.unwrap_or(0.0) + w);
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(kind: Kind, wrap: u64) -> Counter {
        Counter { kind, wrap, joules_per_tick: 1e-6 }
    }

    #[test]
    fn power_sums_domains_and_handles_wrap() {
        // Two packages (summed), one core counter that wraps, one unreadable counter.
        let counters = [c(Kind::Pkg, 1_000_000_000), c(Kind::Pkg, 1_000_000_000), c(Kind::Pp0, 1_000_000), c(Kind::Dram, 1 << 32)];
        let a = [Some(10_000_000), Some(0), Some(900_000), None];
        let b = [Some(30_000_000), Some(5_000_000), Some(100_000), Some(5)];
        let p = compute_power(&counters, &a, &b, 2.0);
        // (20 J + 5 J) / 2 s
        assert!((p.pkg.unwrap() - 12.5).abs() < 1e-9);
        // wrapped: (1_000_000 - 900_000 + 100_000) µJ = 0.2 J over 2 s
        assert!((p.pp0.unwrap() - 0.1).abs() < 1e-9);
        assert!(p.pp1.is_none());
        assert!(p.dram.is_none(), "a missing first reading must not produce a value");
    }

    #[test]
    fn power_zero_interval_is_empty() {
        let p = compute_power(&[c(Kind::Pkg, 100)], &[Some(1)], &[Some(2)], 0.0);
        assert!(p.pkg.is_none());
    }

    #[test]
    fn freebsd_32bit_counter_wrap() {
        let jpt = 1.0 / f64::from(1u32 << 16); // ESU 16
        let counters = [Counter { kind: Kind::Pkg, wrap: 1 << 32, joules_per_tick: jpt }];
        let p = compute_power(&counters, &[Some(0xFFFF_0000)], &[Some(0x0001_0000)], 1.0);
        // 0x20000 ticks = 131072 / 65536 = 2 J in 1 s
        assert!((p.pkg.unwrap() - 2.0).abs() < 1e-9);
    }
}
