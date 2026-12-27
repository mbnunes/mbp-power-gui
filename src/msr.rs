//! Read-only access to Intel RAPL MSRs through FreeBSD's cpuctl(4).
//!
//! Safety design:
//! * `/dev/cpuctl0` is opened **O_RDONLY**. The kernel (sys/dev/cpuctl/cpuctl.c)
//!   rejects WRMSR, MSRSBIT, MSRCBIT, UPDATE and EVAL_CPU_FEATURES with EPERM
//!   on a descriptor without FWRITE, even if this process runs as root.
//! * The only ioctl ever issued is CPUCTL_RDMSR.
//! * Only the MSRs in [`Reg`] can be requested; there is no "read arbitrary MSR" API.

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;

pub const DEVICE: &str = "/dev/cpuctl0";

/// The only registers this program reads.
#[derive(Clone, Copy, Debug)]
pub enum Reg {
    /// MSR_RAPL_POWER_UNIT
    PowerUnit = 0x606,
    /// MSR_PKG_ENERGY_STATUS
    PkgEnergy = 0x611,
    /// MSR_PP0_ENERGY_STATUS (CPU cores)
    Pp0Energy = 0x639,
    /// MSR_PP1_ENERGY_STATUS (integrated GPU, client CPUs only)
    Pp1Energy = 0x641,
    /// MSR_DRAM_ENERGY_STATUS (server CPUs / Xeon E5 and later)
    DramEnergy = 0x619,
    /// MSR_PKG_POWER_INFO (bits 14:0 = thermal spec power / TDP)
    PkgPowerInfo = 0x614,
}

/// Mirrors `cpuctl_msr_args_t` from <sys/cpuctl.h> (16 bytes on amd64).
#[repr(C)]
struct CpuctlMsrArgs {
    msr: libc::c_int,
    data: u64,
}

/// `_IOWR('c', 1, cpuctl_msr_args_t)`; verified against the system header.
const CPUCTL_RDMSR: libc::c_ulong = 0xc010_6301;
const _: () = assert!(std::mem::size_of::<CpuctlMsrArgs>() == 16);

pub struct Msr {
    file: File,
}

impl Msr {
    pub fn open() -> io::Result<Self> {
        // File::open == O_RDONLY | O_CLOEXEC
        Ok(Self { file: File::open(DEVICE)? })
    }

    pub fn read(&self, reg: Reg) -> io::Result<u64> {
        let mut args = CpuctlMsrArgs { msr: reg as libc::c_int, data: 0 };
        // SAFETY: valid fd, args is a correctly sized/aligned struct for this ioctl.
        let r = unsafe { libc::ioctl(self.file.as_raw_fd(), CPUCTL_RDMSR, &mut args) };
        if r == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(args.data)
    }
}

/// One reading of the three energy counters (low 32 bits, as the script used).
#[derive(Clone, Copy)]
pub struct EnergyRaw {
    pub pkg: Option<u32>,
    pub pp0: Option<u32>,
    pub pp1: Option<u32>,
    pub dram: Option<u32>,
}

/// Which RAPL domains this CPU actually exposes (probed once at startup).
#[derive(Clone, Copy, Default)]
pub struct Domains {
    pub pkg: bool,
    pub pp0: bool,
    pub pp1: bool,
    pub dram: bool,
}

pub struct Rapl {
    msr: Msr,
    /// Joules per counter tick.
    pub joules_per_tick: f64,
    pub esu: u32,
    pub domains: Domains,
    /// Package thermal design power, if MSR_PKG_POWER_INFO is readable.
    pub tdp_w: Option<f64>,
}

impl Rapl {
    pub fn open() -> io::Result<Self> {
        let msr = Msr::open()?;
        let unit = msr.read(Reg::PowerUnit)?;
        // Energy Status Unit: bits 12:8, energy unit = 1 / 2^ESU joules.
        let esu = ((unit >> 8) & 0x1f) as u32;
        let has = |r| msr.read(r).is_ok();
        let domains = Domains {
            pkg: has(Reg::PkgEnergy),
            pp0: has(Reg::Pp0Energy),
            pp1: has(Reg::Pp1Energy),
            dram: has(Reg::DramEnergy),
        };
        // Power unit: bits 3:0, 1 / 2^PU watts.
        let pu = f64::from(1u32 << (unit & 0xf));
        let tdp_w = msr.read(Reg::PkgPowerInfo).ok().map(|v| (v & 0x7fff) as f64 / pu).filter(|&w| w > 0.0);
        Ok(Self { msr, joules_per_tick: 1.0 / f64::from(1u32 << esu), esu, domains, tdp_w })
    }

    pub fn sample(&self) -> EnergyRaw {
        let d = self.domains;
        let rd = |on: bool, r| if on { self.msr.read(r).ok().map(|v| v as u32) } else { None };
        EnergyRaw {
            pkg: rd(d.pkg, Reg::PkgEnergy),
            pp0: rd(d.pp0, Reg::Pp0Energy),
            pp1: rd(d.pp1, Reg::Pp1Energy),
            dram: rd(d.dram, Reg::DramEnergy),
        }
    }

    /// Watts between two counter readings; handles 32-bit wraparound.
    pub fn watts(&self, a: Option<u32>, b: Option<u32>, secs: f64) -> Option<f64> {
        let (a, b) = (a?, b?);
        if secs <= 0.0 {
            return None;
        }
        Some(f64::from(b.wrapping_sub(a)) * self.joules_per_tick / secs)
    }
}
