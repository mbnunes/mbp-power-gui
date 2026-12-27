//! Hardware / OS inventory (CPU-Z style), platform-neutral parts: CPUID, uname,
//! os-release, the pci.ids database and `nvidia-smi` (spawned directly, no shell,
//! fixed arguments, empty environment). OS-specific sources live in `crate::os`.

use std::ffi::CStr;
use std::process::Command;

use crate::os::{self, GpuLive, PciGpu, Rows, dash};

// ---------------------------------------------------------------- OS

pub struct OsInfo {
    /// e.g. "GhostBSD 26.3.R15.1p8" or "Ubuntu 24.04.1 LTS"
    pub pretty: String,
    /// e.g. "FreeBSD 15.1-RELEASE-p8 · amd64 · hostname"
    pub kernel: String,
}

fn uname() -> Option<(String, String, String, String)> {
    // SAFETY: utsname is plain data; uname fills it.
    let mut u: libc::utsname = unsafe { std::mem::zeroed() };
    if unsafe { libc::uname(&mut u) } != 0 {
        return None;
    }
    // SAFETY: uname NUL-terminates each field.
    let f = |a: &[libc::c_char]| unsafe { CStr::from_ptr(a.as_ptr()) }.to_string_lossy().into_owned();
    Some((f(&u.sysname), f(&u.release), f(&u.machine), f(&u.nodename)))
}

pub fn os_info() -> OsInfo {
    let rel = ["/var/run/os-release", "/etc/os-release", "/usr/lib/os-release", "/usr/local/etc/os-release"]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    let field = |k: &str| {
        rel.lines()
            .find_map(|l| l.strip_prefix(k)?.strip_prefix('='))
            .map(|v| v.trim().trim_matches('"').to_string())
            .filter(|v| !v.is_empty())
    };
    let (sys, release, machine, host) = uname().unwrap_or_else(|| ("Unknown OS".into(), String::new(), String::new(), String::new()));
    // PRETTY_NAME on Linux is usually "Ubuntu 24.04.1 LTS"; GhostBSD/FreeBSD set NAME + VERSION.
    let pretty = match (field("NAME"), field("VERSION"), field("PRETTY_NAME")) {
        (_, _, Some(p)) if sys == "Linux" => p,
        (Some(n), Some(v), _) => format!("{n} {v}"),
        (Some(n), None, _) => n,
        (None, _, Some(p)) => p,
        _ => format!("{sys} {release}"),
    };
    let kernel = [format!("{sys} {release}"), machine, host].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join(" · ");
    OsInfo { pretty, kernel }
}

// ---------------------------------------------------------------- CPU via CPUID

pub struct Cache {
    pub label: String,
    pub size_kb: u32,
    pub ways: u32,
    pub instances: u32,
}

pub struct CpuInfo {
    pub rows: Rows,
    pub features: Vec<&'static str>,
    pub caches: Vec<Cache>,
    pub max_mhz: Option<u32>,
}

fn codename(vendor: &str, family: u32, model: u32) -> &'static str {
    match vendor {
        "GenuineIntel" if family == 6 => match model {
            0x1A | 0x1E | 0x1F | 0x2E => "Nehalem",
            0x25 | 0x2C | 0x2F => "Westmere",
            0x2A => "Sandy Bridge",
            0x2D => "Sandy Bridge-EP/E",
            0x3A => "Ivy Bridge",
            0x3E => "Ivy Bridge-EP/E",
            0x3C | 0x45 | 0x46 => "Haswell",
            0x3F => "Haswell-EP/E",
            0x3D | 0x47 => "Broadwell",
            0x4F | 0x56 => "Broadwell-EP/E",
            0x4E | 0x5E => "Skylake",
            0x55 => "Skylake-SP / Cascade Lake",
            0x8E | 0x9E => "Kaby / Coffee Lake",
            0xA5 | 0xA6 => "Comet Lake",
            0x7D | 0x7E => "Ice Lake",
            0x8C | 0x8D => "Tiger Lake",
            0xA7 => "Rocket Lake",
            0x97 | 0x9A => "Alder Lake",
            0xB7 | 0xBA | 0xBF => "Raptor Lake",
            0xAA | 0xAC => "Meteor Lake",
            0xBD => "Lunar Lake",
            0xC5 | 0xC6 => "Arrow Lake",
            _ => "—",
        },
        "AuthenticAMD" => match (family, model) {
            (0x15, _) => "Bulldozer family",
            (0x16, _) => "Jaguar / Puma",
            (0x17, 0x00..=0x0F) => "Zen / Zen+",
            (0x17, 0x10..=0x2F) => "Zen / Zen+ (APU)",
            (0x17, _) => "Zen 2",
            (0x19, 0x00..=0x5F) => "Zen 3",
            (0x19, _) => "Zen 4",
            (0x1A, _) => "Zen 5",
            _ => "—",
        },
        _ => "—",
    }
}

#[cfg(target_arch = "x86_64")]
pub fn cpu_info() -> CpuInfo {
    use std::arch::x86_64::{__cpuid, __cpuid_count};
    // CPUID is an unprivileged instruction and has no side effects.
    let l0 = __cpuid(0);
    let max_leaf = l0.eax;
    let vendor: Vec<u8> = [l0.ebx, l0.edx, l0.ecx].iter().flat_map(|r| r.to_le_bytes()).collect();
    let vendor = String::from_utf8_lossy(&vendor).into_owned();

    let l1 = __cpuid(1);
    let stepping = l1.eax & 0xf;
    let base_model = (l1.eax >> 4) & 0xf;
    let base_family = (l1.eax >> 8) & 0xf;
    let ext_model = (l1.eax >> 16) & 0xf;
    let ext_family = (l1.eax >> 20) & 0xff;
    let family = if base_family == 0xf { base_family + ext_family } else { base_family };
    let model = if base_family == 6 || base_family == 0xf { (ext_model << 4) | base_model } else { base_model };

    let max_ext = __cpuid(0x8000_0000).eax;
    let brand = if max_ext >= 0x8000_0004 {
        let b: Vec<u8> = (0x8000_0002..=0x8000_0004)
            .flat_map(|l| {
                let r = __cpuid(l);
                [r.eax, r.ebx, r.ecx, r.edx].into_iter().flat_map(u32::to_le_bytes)
            })
            .collect();
        String::from_utf8_lossy(&b).trim_matches(char::from(0)).split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        "Unknown CPU".into()
    };

    let l7 = if max_leaf >= 7 { Some(__cpuid_count(7, 0)) } else { None };
    let e1 = if max_ext >= 0x8000_0001 { Some(__cpuid(0x8000_0001)) } else { None };
    let bit = |r: u32, b: u32| (r >> b) & 1 == 1;
    let mut features = Vec::new();
    let mut f = |on: bool, n: &'static str| {
        if on {
            features.push(n)
        }
    };
    f(bit(l1.edx, 23), "MMX");
    f(bit(l1.edx, 25), "SSE");
    f(bit(l1.edx, 26), "SSE2");
    f(bit(l1.ecx, 0), "SSE3");
    f(bit(l1.ecx, 9), "SSSE3");
    f(bit(l1.ecx, 19), "SSE4.1");
    f(bit(l1.ecx, 20), "SSE4.2");
    f(e1.is_some_and(|r| bit(r.ecx, 6)), "SSE4A");
    f(e1.is_some_and(|r| bit(r.edx, 29)), "x86-64");
    f(bit(l1.ecx, 5), "VT-x");
    f(e1.is_some_and(|r| bit(r.ecx, 2)), "AMD-V");
    f(bit(l1.ecx, 25), "AES");
    f(bit(l1.ecx, 1), "PCLMUL");
    f(bit(l1.ecx, 28), "AVX");
    f(l7.is_some_and(|r| bit(r.ebx, 5)), "AVX2");
    f(l7.is_some_and(|r| bit(r.ebx, 16)), "AVX-512F");
    f(bit(l1.ecx, 12), "FMA3");
    f(bit(l1.ecx, 29), "F16C");
    f(bit(l1.ecx, 23), "POPCNT");
    f(l7.is_some_and(|r| bit(r.ebx, 3)), "BMI1");
    f(l7.is_some_and(|r| bit(r.ebx, 8)), "BMI2");
    f(l7.is_some_and(|r| bit(r.ebx, 29)), "SHA");
    f(bit(l1.ecx, 30), "RDRAND");
    f(e1.is_some_and(|r| bit(r.edx, 20)), "NX");
    f(bit(l1.edx, 28), "HTT");

    let (cores, ncpu, tpc) = os::cpu_topology();

    // Deterministic cache parameters: leaf 4 on Intel, leaf 0x8000001D on AMD (same layout).
    let cache_leaf = match vendor.as_str() {
        "GenuineIntel" if max_leaf >= 4 => Some(4),
        "AuthenticAMD" if max_ext >= 0x8000_001D => Some(0x8000_001D),
        _ => None,
    };
    let mut caches = Vec::new();
    if let Some(leaf) = cache_leaf {
        for i in 0..16 {
            let r = __cpuid_count(leaf, i);
            let kind = r.eax & 0x1f;
            if kind == 0 {
                break;
            }
            let level = (r.eax >> 5) & 7;
            let ways = ((r.ebx >> 22) & 0x3ff) + 1;
            let parts = ((r.ebx >> 12) & 0x3ff) + 1;
            let line = (r.ebx & 0xfff) + 1;
            let sets = r.ecx + 1;
            let shared = ((r.eax >> 14) & 0xfff) + 1;
            let suffix = match kind {
                1 => " Data",
                2 => " Inst.",
                _ => "",
            };
            caches.push(Cache {
                label: format!("L{level}{suffix}"),
                size_kb: ways * parts * line * sets / 1024,
                ways,
                instances: ncpu.div_ceil(shared).max(1),
            });
        }
    }

    let (min_mhz, max_mhz) = os::cpu_freq_range();

    let rows = vec![
        ("Name", brand),
        ("Vendor", vendor.clone()),
        ("Code name", codename(&vendor, family, model).into()),
        ("Family / Model / Stepping", format!("{family:X} / {model:X} / {stepping:X}")),
        ("Ext. family / Ext. model", format!("{ext_family:X} / {ext_model:X}")),
        ("Signature", format!("0x{:05X}", l1.eax & 0x0fff_3fff)),
        (
            "Cores / Threads",
            match cores {
                Some(c) => format!("{c} cores / {ncpu} threads ({} per core)", tpc.unwrap_or(1)),
                None => format!("{ncpu} threads"),
            },
        ),
        (
            "Clock range (cpufreq)",
            match (min_mhz, max_mhz) {
                (Some(a), Some(b)) => format!("{a} – {b} MHz"),
                _ => "—".into(),
            },
        ),
    ];
    CpuInfo { rows, features, caches, max_mhz }
}

// ---------------------------------------------------------------- GPU

pub struct GpuStatic {
    pub rows: Rows,
    pub dev: PciGpu,
}

/// Look up vendor / device / subsystem names in the pci.ids database.
fn pci_names(ven: u16, dev: u16, sven: u16, sdev: u16) -> (Option<String>, Option<String>, Option<String>) {
    let db = [
        "/usr/local/share/pciids/pci.ids",
        "/usr/share/misc/pci_vendors",
        "/usr/share/hwdata/pci.ids",
        "/usr/share/misc/pci.ids",
        "/usr/share/pci.ids",
    ]
    .iter()
    .find_map(|p| std::fs::read_to_string(p).ok());
    let Some(db) = db else { return (None, None, None) };
    let (vh, dh, sh) = (format!("{ven:04x}  "), format!("\t{dev:04x}  "), format!("\t\t{sven:04x} {sdev:04x}  "));
    let (mut vname, mut dname, mut sname) = (None, None, None);
    let mut in_vendor = false;
    let mut in_device = false;
    for line in db.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if !line.starts_with('\t') {
            if in_vendor {
                break; // past our vendor block
            }
            if let Some(n) = line.strip_prefix(&vh) {
                vname = Some(n.to_string());
                in_vendor = true;
            }
        } else if in_vendor {
            if !line.starts_with("\t\t") {
                in_device = false;
                if let Some(n) = line.strip_prefix(&dh) {
                    dname = Some(n.to_string());
                    in_device = true;
                }
            } else if in_device && let Some(n) = line.strip_prefix(&sh) {
                sname = Some(n.to_string());
            }
        }
    }
    (vname, dname, sname)
}

pub fn gpus() -> Vec<GpuStatic> {
    os::gpu_devices()
        .into_iter()
        .map(|d| {
            let (vname, dname, sname) = pci_names(d.ven, d.dev, d.sven, d.sdev);
            let model = d.extra.iter().find(|(k, _)| *k == "Model").map(|(_, v)| v.clone());
            let mut rows: Rows = vec![
                ("Name", dash(model.or(dname))),
                ("Vendor", dash(vname)),
                ("Board (subsystem)", dash(sname)),
                ("PCI ID", format!("{:04X}:{:04X}  sub {:04X}:{:04X}", d.ven, d.dev, d.sven, d.sdev)),
                ("Location", if d.location.is_empty() { "—".into() } else { d.location.clone() }),
                ("Driver", dash(d.driver.clone())),
            ];
            rows.extend(d.extra.iter().filter(|(k, _)| *k != "Model").cloned());
            GpuStatic { rows, dev: d }
        })
        .collect()
}

const NVIDIA_SMI: [&str; 3] = ["/usr/bin/nvidia-smi", "/usr/local/bin/nvidia-smi", "/opt/bin/nvidia-smi"];

fn nvidia_smi_path() -> Option<&'static str> {
    NVIDIA_SMI.iter().copied().find(|p| std::path::Path::new(p).exists())
}

pub fn nvidia_available() -> bool {
    nvidia_smi_path().is_some() && os::nvidia_driver_installed()
}

/// Live NVIDIA telemetry, keyed by PCI (bus, device, function).
pub fn nvidia_live() -> Vec<((u32, u32, u32), GpuLive)> {
    let Some(path) = nvidia_smi_path() else { return Vec::new() };
    let out = Command::new(path)
        .args([
            "--query-gpu=pci.bus_id,temperature.gpu,utilization.gpu,memory.used,memory.total,clocks.gr,clocks.mem,\
             clocks.max.gr,clocks.max.mem,power.draw,power.limit,fan.speed,pcie.link.gen.current,pcie.link.width.current",
            "--format=csv,noheader,nounits",
        ])
        .env_clear()
        .output();
    let Ok(out) = out else { return Vec::new() };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let cols: Vec<&str> = l.split(',').map(str::trim).collect();
            // "00000000:04:00.0" → (4, 0, 0)
            let id: Vec<&str> = cols.first()?.split([':', '.']).collect();
            if id.len() != 4 {
                return None;
            }
            let h = |s: &str| u32::from_str_radix(s, 16).ok();
            let bdf = (h(id[1])?, h(id[2])?, h(id[3])?);
            let g = |i: usize| cols.get(i).and_then(|x| x.parse::<f64>().ok());
            Some((
                bdf,
                GpuLive {
                    temp_c: g(1),
                    util_pct: g(2),
                    mem_used_mib: g(3),
                    mem_total_mib: g(4),
                    clk_gr: g(5),
                    clk_mem: g(6),
                    clk_gr_max: g(7),
                    clk_mem_max: g(8),
                    power_w: g(9),
                    power_limit_w: g(10),
                    fan_pct: g(11),
                    pcie_gen: g(12),
                    pcie_width: g(13),
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn dump_inventory() {
        let os = super::os_info();
        println!("OS: {} | {}", os.pretty, os.kernel);
        let c = super::cpu_info();
        for (k, v) in &c.rows {
            println!("CPU {k}: {v}");
        }
        println!("features: {:?}", c.features);
        for k in &c.caches {
            println!("cache {} {} x {} KB {}-way", k.label, k.instances, k.size_kb, k.ways);
        }
        let (b, bi) = crate::os::board_rows();
        for (k, v) in b.iter().chain(&bi) {
            println!("BOARD {k}: {v}");
        }
        for (k, v) in &crate::os::mem_static() {
            println!("MEM {k}: {v}");
        }
        if let Some(m) = crate::os::mem_live() {
            println!("mem live total={} MiB free={} MiB segs={}", m.total >> 20, m.free >> 20, m.segments.len());
        }
        println!("battery present={}", crate::os::battery().present);
        println!("cpu MHz now={:?}", crate::os::cpu_cur_mhz());
        for g in super::gpus() {
            for (k, v) in &g.rows {
                println!("GPU {k}: {v}");
            }
            println!("GPU live extra: pcie gen={:?}", crate::os::gpu_live_extra(&g.dev).and_then(|l| l.pcie_gen));
        }
        let nv = super::nvidia_live();
        println!("nvidia live: {} gpus, first power={:?}", nv.len(), nv.first().and_then(|(_, g)| g.power_w));
    }

    #[test]
    fn process_list_matches_ps() {
        let mut ps = crate::os::ProcSampler::new();
        ps.sample().expect("first sample");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let list = ps.sample().expect("second sample");
        for (_, pct) in &list {
            assert!(*pct >= 0.0);
        }
        println!("{} commands with CPU>0: {:?}", list.len(), &list[..list.len().min(5)]);
    }
}
