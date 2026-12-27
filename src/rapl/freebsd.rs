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

use super::{Counter, Kind};

const DEVICE: &str = "/dev/cpuctl0";

pub const HINT: &str = "Load the driver with `sudo kldload cpuctl` (or add cpuctl_load=\"YES\" to /boot/loader.conf) \
                        and grant read access to /dev/cpuctl* (see README). Retrying automatically.";

/// The only registers this program reads.
#[derive(Clone, Copy, Debug)]
enum Reg {
    /// MSR_RAPL_POWER_UNIT
    PowerUnit = 0x606,
    /// MSR_PKG_ENERGY_STATUS
    PkgEnergy = 0x611,
    /// MSR_PKG_POWER_INFO (bits 14:0 = thermal spec power / TDP)
    PkgPowerInfo = 0x614,
    /// MSR_DRAM_ENERGY_STATUS (server CPUs / Xeon E5 and later)
    DramEnergy = 0x619,
    /// MSR_PP0_ENERGY_STATUS (CPU cores)
    Pp0Energy = 0x639,
    /// MSR_PP1_ENERGY_STATUS (integrated GPU, client CPUs only)
    Pp1Energy = 0x641,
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

struct Msr {
    file: File,
}

impl Msr {
    fn open() -> io::Result<Self> {
        // File::open == O_RDONLY | O_CLOEXEC
        Ok(Self { file: File::open(DEVICE)? })
    }

    fn read(&self, reg: Reg) -> io::Result<u64> {
        let mut args = CpuctlMsrArgs { msr: reg as libc::c_int, data: 0 };
        // SAFETY: valid fd, args is a correctly sized/aligned struct for this ioctl.
        let r = unsafe { libc::ioctl(self.file.as_raw_fd(), CPUCTL_RDMSR, &mut args) };
        if r == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(args.data)
    }
}

pub struct Backend {
    msr: Msr,
    /// Register for each counter, index-aligned with the returned `Vec<Counter>`.
    regs: Vec<Reg>,
}

impl Backend {
    pub fn open() -> io::Result<(Self, Vec<Counter>, Option<f64>, String)> {
        let msr = Msr::open()?;
        let unit = msr.read(Reg::PowerUnit)?;
        // Energy Status Unit: bits 12:8, energy unit = 1 / 2^ESU joules.
        let esu = ((unit >> 8) & 0x1f) as u32;
        let jpt = 1.0 / f64::from(1u32 << esu);
        // Power unit: bits 3:0, 1 / 2^PU watts.
        let pu = f64::from(1u32 << (unit & 0xf));
        let tdp_w = msr.read(Reg::PkgPowerInfo).ok().map(|v| (v & 0x7fff) as f64 / pu).filter(|&w| w > 0.0);

        let mut regs = Vec::new();
        let mut counters = Vec::new();
        for (reg, kind) in
            [(Reg::PkgEnergy, Kind::Pkg), (Reg::Pp0Energy, Kind::Pp0), (Reg::Pp1Energy, Kind::Pp1), (Reg::DramEnergy, Kind::Dram)]
        {
            // Unsupported MSRs fault (#GP) and the kernel returns an error: skip them.
            if msr.read(reg).is_ok() {
                regs.push(reg);
                // The energy counters are 32 bits wide.
                counters.push(Counter { kind, wrap: 1 << 32, joules_per_tick: jpt });
            }
        }
        let label = format!("{DEVICE} · {:.1} µJ/tick", jpt * 1e6);
        Ok((Self { msr, regs }, counters, tdp_w, label))
    }

    pub fn read(&self, i: usize) -> Option<u64> {
        self.msr.read(self.regs[i]).ok().map(|v| v & 0xffff_ffff)
    }
}
