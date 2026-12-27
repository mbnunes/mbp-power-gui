//! FreeBSD data sources: sysctl(3), kenv(2) for SMBIOS, kern.proc for processes.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::io;
use std::mem::size_of;
use std::ptr;

use super::{Battery, GpuLive, MemLive, MemSeg, PciGpu, Rows, clean, dash};

// ---------------------------------------------------------------- sysctl helpers

fn sysctl_raw(name: &str) -> Option<Vec<u8>> {
    let cname = CString::new(name).ok()?;
    let mut len = 0usize;
    // SAFETY: size query with null buffer.
    if unsafe { libc::sysctlbyname(cname.as_ptr(), ptr::null_mut(), &mut len, ptr::null(), 0) } != 0 {
        return None;
    }
    let mut buf = vec![0u8; len + 16];
    let mut got = buf.len();
    // SAFETY: buffer of `got` bytes.
    if unsafe { libc::sysctlbyname(cname.as_ptr(), buf.as_mut_ptr().cast(), &mut got, ptr::null(), 0) } != 0 {
        return None;
    }
    buf.truncate(got);
    Some(buf)
}

/// Signed 32-bit sysctl (e.g. hw.acpi.battery.rate, which is -1 on AC).
fn sysctl_int(name: &str) -> Option<i32> {
    let b = sysctl_raw(name)?;
    Some(i32::from_ne_bytes(b.get(..4)?.try_into().ok()?))
}

/// Unsigned sysctl of 4 or 8 bytes.
fn sysctl_num(name: &str) -> Option<u64> {
    let b = sysctl_raw(name)?;
    match b.len() {
        4 => Some(u64::from(u32::from_ne_bytes(b[..4].try_into().ok()?))),
        8 => Some(u64::from_ne_bytes(b[..8].try_into().ok()?)),
        _ => None,
    }
}

fn sysctl_string(name: &str) -> Option<String> {
    let b = sysctl_raw(name)?;
    let s = CStr::from_bytes_until_nul(&b)
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_else(|_| String::from_utf8_lossy(&b).into_owned());
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    (!s.is_empty()).then_some(s)
}

// ---------------------------------------------------------------- SMBIOS via kenv(2)

unsafe extern "C" {
    fn kenv(action: libc::c_int, name: *const libc::c_char, value: *mut libc::c_char, len: libc::c_int) -> libc::c_int;
}
const KENV_GET: libc::c_int = 0;

fn smbios(key: &str) -> Option<String> {
    let name = CString::new(key).ok()?;
    let mut buf = [0 as libc::c_char; 256];
    // SAFETY: buffer and length match.
    let r = unsafe { kenv(KENV_GET, name.as_ptr(), buf.as_mut_ptr(), buf.len() as libc::c_int) };
    if r < 0 {
        return None;
    }
    // SAFETY: kenv NUL-terminates within len.
    clean(&unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy())
}

// ---------------------------------------------------------------- battery

pub fn battery() -> Battery {
    let rate = sysctl_int("hw.acpi.battery.rate"); // mW, -1 when on AC
    let life = sysctl_int("hw.acpi.battery.life");
    Battery {
        draw_w: rate.filter(|&mw| mw > 0).map(|mw| f64::from(mw) / 1000.0),
        life_pct: life.filter(|&l| (0..=100).contains(&l)),
        present: rate.is_some(),
    }
}

// ---------------------------------------------------------------- processes

/// `ps -ax -o %cpu,comm` equivalent. Stateless on FreeBSD: the kernel already keeps a
/// decaying CPU average per process (ki_pctcpu).
#[derive(Default)]
pub struct ProcSampler;

impl ProcSampler {
    pub fn new() -> Self {
        Self
    }

    /// CPU% summed per command name, excluding the kernel "idle" process.
    pub fn sample(&mut self) -> io::Result<Vec<(String, f64)>> {
        const FSCALE: f64 = 2048.0; // 1 << FSHIFT(11)
        let mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PROC];
        let esz = size_of::<libc::kinfo_proc>();

        let procs: Vec<libc::kinfo_proc> = loop {
            let mut len = 0usize;
            // SAFETY: size query with null buffer.
            if unsafe { libc::sysctl(mib.as_ptr(), 3, ptr::null_mut(), &mut len, ptr::null(), 0) } == -1 {
                return Err(io::Error::last_os_error());
            }
            len += len / 4 + esz * 16; // headroom for processes spawned meanwhile
            let mut buf: Vec<libc::kinfo_proc> = Vec::with_capacity(len / esz);
            let mut got = buf.capacity() * esz;
            // SAFETY: buffer has `got` bytes of capacity; kernel writes at most `got`.
            let r = unsafe { libc::sysctl(mib.as_ptr(), 3, buf.as_mut_ptr().cast(), &mut got, ptr::null(), 0) };
            if r == -1 {
                let e = io::Error::last_os_error();
                if e.raw_os_error() == Some(libc::ENOMEM) {
                    continue;
                }
                return Err(e);
            }
            // SAFETY: kernel filled `got` bytes worth of whole kinfo_proc records.
            unsafe { buf.set_len(got / esz) };
            break buf;
        };

        if let Some(p) = procs.first()
            && p.ki_structsize as usize != esz
        {
            return Err(io::Error::other(format!("kinfo_proc size mismatch (kernel {} vs libc {esz})", p.ki_structsize)));
        }

        let mut by_cmd: HashMap<String, f64> = HashMap::new();
        for p in &procs {
            // SAFETY: ki_comm is NUL-terminated (COMMLEN + 1).
            let name = unsafe { CStr::from_ptr(p.ki_comm.as_ptr()) }.to_string_lossy().into_owned();
            if name == "idle" {
                continue;
            }
            let pct = 100.0 * f64::from(p.ki_pctcpu) / FSCALE;
            if pct > 0.0 {
                *by_cmd.entry(name).or_default() += pct;
            }
        }
        Ok(by_cmd.into_iter().collect())
    }
}

// ---------------------------------------------------------------- CPU

pub fn cpu_cur_mhz() -> Option<u64> {
    sysctl_num("dev.cpu.0.freq")
}

/// (physical cores, logical CPUs, threads per core)
pub fn cpu_topology() -> (Option<u64>, u32, Option<u64>) {
    let ncpu = sysctl_num("kern.smp.cpus").unwrap_or(1) as u32;
    (sysctl_num("kern.smp.cores"), ncpu, sysctl_num("kern.smp.threads_per_core"))
}

/// (min, max) MHz from cpufreq.
pub fn cpu_freq_range() -> (Option<u32>, Option<u32>) {
    // dev.cpu.0.freq_levels = "2901/135000 2900/135000 ... 1200/45172"
    let levels: Vec<u32> = sysctl_string("dev.cpu.0.freq_levels")
        .map(|s| s.split_whitespace().filter_map(|l| l.split('/').next()?.parse().ok()).collect())
        .unwrap_or_default();
    (levels.iter().copied().min(), levels.iter().copied().max())
}

// ---------------------------------------------------------------- board / BIOS

pub fn board_rows() -> (Rows, Rows) {
    let board = vec![
        ("Manufacturer", dash(smbios("smbios.planar.maker").or_else(|| smbios("smbios.system.maker")))),
        ("Model", dash(smbios("smbios.planar.product"))),
        ("Revision", dash(smbios("smbios.planar.version"))),
        ("System", dash(smbios("smbios.system.product"))),
        ("Chassis", dash(smbios("smbios.chassis.type"))),
        (
            "CPU sockets",
            match (smbios("smbios.socket.populated"), smbios("smbios.socket.enabled")) {
                (Some(p), Some(e)) => format!("{p} populated / {e} enabled"),
                (p, _) => dash(p),
            },
        ),
    ];
    let bios = vec![
        ("Vendor", dash(smbios("smbios.bios.vendor"))),
        ("Version", dash(smbios("smbios.bios.version"))),
        ("Date", dash(smbios("smbios.bios.reldate"))),
        ("Revision", dash(smbios("smbios.bios.revision"))),
        ("SMBIOS", dash(smbios("smbios.version"))),
    ];
    (board, bios)
}

// ---------------------------------------------------------------- memory

fn gib(b: u64) -> String {
    format!("{:.1} GiB", b as f64 / (1u64 << 30) as f64)
}

pub fn mem_static() -> Rows {
    vec![
        (
            "Installed (SMBIOS)",
            smbios("smbios.memory.enabled").and_then(|k| k.parse::<u64>().ok()).map_or("—".into(), |kb| gib(kb * 1024)),
        ),
        ("Usable by OS", sysctl_num("hw.physmem").map_or("—".into(), gib)),
    ]
}

pub fn mem_live() -> Option<MemLive> {
    let page = sysctl_num("hw.pagesize")?;
    let pg = |n: &str| sysctl_num(&format!("vm.stats.vm.{n}")).map(|v| v * page);
    Some(MemLive {
        total: pg("v_page_count")?,
        free: pg("v_free_count")?,
        segments: vec![
            MemSeg { name: "Wired", bytes: pg("v_wire_count")?, used: true },
            MemSeg { name: "Active", bytes: pg("v_active_count")?, used: true },
            MemSeg { name: "Laundry", bytes: pg("v_laundry_count").unwrap_or(0), used: true },
            MemSeg { name: "Inactive", bytes: pg("v_inactive_count")?, used: false },
        ],
    })
}

// ---------------------------------------------------------------- GPUs

pub fn nvidia_driver_installed() -> bool {
    sysctl_string("hw.nvidia.version").is_some()
}

pub fn gpu_devices() -> Vec<PciGpu> {
    let mut out = Vec::new();
    for i in 0..8 {
        let Some(pnp) = sysctl_string(&format!("dev.vgapci.{i}.%pnpinfo")) else { break };
        let get = |k: &str| {
            pnp.split_whitespace()
                .find_map(|kv| kv.strip_prefix(k)?.strip_prefix('='))
                .and_then(|h| u32::from_str_radix(h.trim_start_matches("0x"), 16).ok())
                .unwrap_or(0) as u16
        };
        // %location: "slot=0 function=0 dbsf=pci0:4:0:0"
        let location = sysctl_string(&format!("dev.vgapci.{i}.%location"))
            .and_then(|l| l.split_whitespace().find_map(|kv| kv.strip_prefix("dbsf=").map(String::from)))
            .unwrap_or_default();
        let bdf = {
            let n: Vec<u32> = location.trim_start_matches("pci").split(':').filter_map(|x| x.parse().ok()).collect();
            (n.len() == 4).then(|| (n[1], n[2], n[3]))
        };
        let ven = get("vendor");
        let mut extra = Rows::new();
        let mut driver = None;
        if ven == 0x10de {
            if let Some(m) = sysctl_string(&format!("hw.nvidia.gpus.{i}.model")) {
                extra.push(("Model", m));
            }
            extra.push(("VBIOS", dash(sysctl_string(&format!("hw.nvidia.gpus.{i}.vbios")))));
            // "NVIDIA UNIX x86_64 Kernel Module  620.73.04  Fri Nov 13 ..."
            driver = Some(
                sysctl_string("hw.nvidia.version")
                    .and_then(|v| v.split_whitespace().nth(5).map(|ver| format!("nvidia {ver}")))
                    .unwrap_or_else(|| "nvidia".into()),
            );
        }
        out.push(PciGpu {
            ven,
            dev: get("device"),
            sven: get("subvendor"),
            sdev: get("subdevice"),
            bdf,
            location,
            driver,
            extra,
            sysfs: None,
        });
    }
    out
}

/// Non-NVIDIA live telemetry: not available through a stable interface on FreeBSD.
pub fn gpu_live_extra(_gpu: &PciGpu) -> Option<GpuLive> {
    None
}
