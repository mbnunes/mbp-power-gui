//! Hardware / OS inventory (CPU-Z style). Everything here is read-only and
//! unprivileged: CPUID instruction, sysctl, kenv(2) for SMBIOS, the pci.ids
//! database, and `nvidia-smi` (spawned directly, no shell, fixed arguments).

use std::ffi::{CStr, CString};
use std::process::Command;

use crate::sys::{sysctl_num, sysctl_string};

pub type Rows = Vec<(&'static str, String)>;

// ---------------------------------------------------------------- OS

pub struct OsInfo {
    /// e.g. "GhostBSD 26.3.R15.1p8"
    pub pretty: String,
    /// e.g. "FreeBSD 15.1-RELEASE-p8 · amd64 · hostname"
    pub kernel: String,
}

pub fn os_info() -> OsInfo {
    let rel = ["/var/run/os-release", "/etc/os-release", "/usr/local/etc/os-release"]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    let field = |k: &str| {
        rel.lines()
            .find_map(|l| l.strip_prefix(k)?.strip_prefix('='))
            .map(|v| v.trim().trim_matches('"').to_string())
            .filter(|v| !v.is_empty())
    };
    let ostype = sysctl_string("kern.ostype").unwrap_or_else(|| "Unknown OS".into());
    let osrel = sysctl_string("kern.osrelease").unwrap_or_default();
    let pretty = match (field("NAME"), field("VERSION")) {
        (Some(n), Some(v)) => format!("{n} {v}"),
        (Some(n), None) => n,
        _ => format!("{ostype} {osrel}"),
    };
    let mut kernel = vec![format!("{ostype} {osrel}")];
    kernel.extend(sysctl_string("hw.machine"));
    kernel.extend(sysctl_string("kern.hostname"));
    OsInfo { pretty, kernel: kernel.join(" · ") }
}

// ---------------------------------------------------------------- SMBIOS via kenv(2)

unsafe extern "C" {
    fn kenv(action: libc::c_int, name: *const libc::c_char, value: *mut libc::c_char, len: libc::c_int) -> libc::c_int;
}
const KENV_GET: libc::c_int = 0;

/// SMBIOS string, filtering vendor placeholders like "To be filled by O.E.M.".
pub fn smbios(key: &str) -> Option<String> {
    let name = CString::new(key).ok()?;
    let mut buf = [0 as libc::c_char; 256];
    // SAFETY: buffer and length match.
    let r = unsafe { kenv(KENV_GET, name.as_ptr(), buf.as_mut_ptr(), buf.len() as libc::c_int) };
    if r < 0 {
        return None;
    }
    // SAFETY: kenv NUL-terminates within len.
    let v = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().trim().to_string();
    let lower = v.to_ascii_lowercase();
    let junk = v.is_empty()
        || lower.contains("to be filled")
        || lower.contains("default string")
        || lower == "not specified"
        || lower == "system product name";
    (!junk).then_some(v)
}

fn dash(v: Option<String>) -> String {
    v.unwrap_or_else(|| "—".into())
}

pub fn board_rows() -> (Rows, Rows) {
    let board = vec![
        ("Manufacturer", dash(smbios("smbios.planar.maker").or_else(|| smbios("smbios.system.maker")))),
        ("Model", dash(smbios("smbios.planar.product"))),
        ("Revision", dash(smbios("smbios.planar.version"))),
        ("System", dash(smbios("smbios.system.product"))),
        ("Chassis", dash(smbios("smbios.chassis.type"))),
        ("CPU sockets", match (smbios("smbios.socket.populated"), smbios("smbios.socket.enabled")) {
            (Some(p), Some(e)) => format!("{p} populated / {e} enabled"),
            (p, _) => dash(p),
        }),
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

fn codename(family: u32, model: u32) -> &'static str {
    if family != 6 {
        return "—";
    }
    match model {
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
        0x97 | 0x9A => "Alder Lake",
        0xB7 | 0xBA | 0xBF => "Raptor Lake",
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
        sysctl_string("hw.model").unwrap_or_default()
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
    f(e1.is_some_and(|r| bit(r.edx, 29)), "EM64T");
    f(bit(l1.ecx, 5), "VT-x");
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

    let ncpu = sysctl_num("kern.smp.cpus").unwrap_or(1) as u32;
    let mut caches = Vec::new();
    if vendor == "GenuineIntel" && max_leaf >= 4 {
        for i in 0..16 {
            let r = __cpuid_count(4, i);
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

    // Clocks: dev.cpu.0.freq_levels = "2901/135000 2900/135000 ... 1200/45172"
    let levels: Vec<u32> = sysctl_string("dev.cpu.0.freq_levels")
        .map(|s| s.split_whitespace().filter_map(|l| l.split('/').next()?.parse().ok()).collect())
        .unwrap_or_default();
    let max_mhz = levels.iter().copied().max();
    let min_mhz = levels.iter().copied().min();

    let cores = sysctl_num("kern.smp.cores");
    let tpc = sysctl_num("kern.smp.threads_per_core");
    let rows = vec![
        ("Name", brand),
        ("Vendor", vendor),
        ("Code name", codename(family, model).into()),
        ("Family / Model / Stepping", format!("{family:X} / {model:X} / {stepping:X}")),
        ("Ext. family / Ext. model", format!("{ext_family:X} / {ext_model:X}")),
        ("Signature", format!("0x{:05X}", l1.eax & 0x0fff_3fff)),
        ("Cores / Threads", match cores {
            Some(c) => format!("{c} cores / {ncpu} threads ({} per core)", tpc.unwrap_or(1)),
            None => format!("{ncpu} threads"),
        }),
        ("Clock range (cpufreq)", match (min_mhz, max_mhz) {
            (Some(a), Some(b)) => format!("{a} – {b} MHz"),
            _ => "—".into(),
        }),
    ];
    CpuInfo { rows, features, caches, max_mhz }
}

// ---------------------------------------------------------------- Memory

pub struct MemLive {
    pub total: u64,
    pub wired: u64,
    pub active: u64,
    pub inactive: u64,
    pub laundry: u64,
    pub free: u64,
}

pub fn mem_static() -> Rows {
    let gib = |b: u64| format!("{:.1} GiB", b as f64 / (1u64 << 30) as f64);
    vec![
        ("Installed (SMBIOS)", smbios("smbios.memory.enabled").and_then(|k| k.parse::<u64>().ok()).map_or("—".into(), |kb| gib(kb * 1024))),
        ("Usable by OS", sysctl_num("hw.physmem").map_or("—".into(), gib)),
    ]
}

pub fn mem_live() -> Option<MemLive> {
    let page = sysctl_num("hw.pagesize")?;
    let pg = |n: &str| sysctl_num(&format!("vm.stats.vm.{n}")).map(|v| v * page);
    Some(MemLive {
        total: pg("v_page_count")?,
        wired: pg("v_wire_count")?,
        active: pg("v_active_count")?,
        inactive: pg("v_inactive_count")?,
        laundry: pg("v_laundry_count").unwrap_or(0),
        free: pg("v_free_count")?,
    })
}

// ---------------------------------------------------------------- GPU

pub struct GpuStatic {
    pub rows: Rows,
}

/// Look up vendor / device / subsystem names in the pci.ids database.
fn pci_names(ven: u16, dev: u16, sven: u16, sdev: u16) -> (Option<String>, Option<String>, Option<String>) {
    let db = ["/usr/local/share/pciids/pci.ids", "/usr/share/misc/pci_vendors", "/usr/share/hwdata/pci.ids"]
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
            } else if in_device {
                if let Some(n) = line.strip_prefix(&sh) {
                    sname = Some(n.to_string());
                }
            }
        }
    }
    (vname, dname, sname)
}

pub fn gpus() -> Vec<GpuStatic> {
    let mut out = Vec::new();
    for i in 0..8 {
        let Some(pnp) = sysctl_string(&format!("dev.vgapci.{i}.%pnpinfo")) else { break };
        let get = |k: &str| {
            pnp.split_whitespace()
                .find_map(|kv| kv.strip_prefix(k)?.strip_prefix('='))
                .and_then(|h| u32::from_str_radix(h.trim_start_matches("0x"), 16).ok())
        };
        let (ven, dev) = (get("vendor").unwrap_or(0) as u16, get("device").unwrap_or(0) as u16);
        let (sven, sdev) = (get("subvendor").unwrap_or(0) as u16, get("subdevice").unwrap_or(0) as u16);
        let (vname, dname, sname) = pci_names(ven, dev, sven, sdev);
        let loc = sysctl_string(&format!("dev.vgapci.{i}.%location"))
            .and_then(|l| l.split_whitespace().find_map(|kv| kv.strip_prefix("dbsf=").map(String::from)));

        let mut rows: Rows = vec![
            ("Name", dash(dname)),
            ("Vendor", dash(vname)),
            ("Board (subsystem)", dash(sname)),
            ("PCI ID", format!("{ven:04X}:{dev:04X}  sub {sven:04X}:{sdev:04X}")),
            ("Location", dash(loc)),
        ];
        if ven == 0x10de {
            if let Some(m) = sysctl_string(&format!("hw.nvidia.gpus.{i}.model")) {
                rows[0].1 = m;
            }
            rows.push(("VBIOS", dash(sysctl_string(&format!("hw.nvidia.gpus.{i}.vbios")))));
            let drv = sysctl_string("hw.nvidia.version").and_then(|v| v.split_whitespace().nth(5).map(String::from));
            rows.push(("Driver", drv.map_or("nvidia".into(), |v| format!("nvidia {v}"))));
        }
        out.push(GpuStatic { rows });
    }
    out
}

/// Live NVIDIA telemetry. One entry per GPU, in nvidia-smi index order.
#[derive(Clone, Default)]
pub struct NvLive {
    pub temp_c: Option<f64>,
    pub util_pct: Option<f64>,
    pub mem_used_mib: Option<f64>,
    pub mem_total_mib: Option<f64>,
    pub clk_gr: Option<f64>,
    pub clk_mem: Option<f64>,
    pub clk_gr_max: Option<f64>,
    pub clk_mem_max: Option<f64>,
    pub power_w: Option<f64>,
    pub power_limit_w: Option<f64>,
    pub fan_pct: Option<f64>,
    pub pcie_gen: Option<f64>,
    pub pcie_width: Option<f64>,
}

const NVIDIA_SMI: &str = "/usr/local/bin/nvidia-smi";

pub fn nvidia_available() -> bool {
    std::path::Path::new(NVIDIA_SMI).exists() && sysctl_string("hw.nvidia.version").is_some()
}

pub fn nvidia_live() -> Vec<NvLive> {
    let out = Command::new(NVIDIA_SMI)
        .args([
            "--query-gpu=temperature.gpu,utilization.gpu,memory.used,memory.total,clocks.gr,clocks.mem,\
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
        .map(|l| {
            let v: Vec<Option<f64>> = l.split(',').map(|x| x.trim().parse().ok()).collect();
            let g = |i: usize| v.get(i).copied().flatten();
            NvLive {
                temp_c: g(0),
                util_pct: g(1),
                mem_used_mib: g(2),
                mem_total_mib: g(3),
                clk_gr: g(4),
                clk_mem: g(5),
                clk_gr_max: g(6),
                clk_mem_max: g(7),
                power_w: g(8),
                power_limit_w: g(9),
                fan_pct: g(10),
                pcie_gen: g(11),
                pcie_width: g(12),
            }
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
        for (k, v) in &c.rows { println!("CPU {k}: {v}"); }
        println!("features: {:?}", c.features);
        for k in &c.caches { println!("cache {} {} x {} KB {}-way", k.label, k.instances, k.size_kb, k.ways); }
        let (b, bi) = super::board_rows();
        for (k, v) in b.iter().chain(&bi) { println!("BOARD {k}: {v}"); }
        for (k, v) in &super::mem_static() { println!("MEM {k}: {v}"); }
        let m = super::mem_live().unwrap();
        println!("mem live total={} free={}", m.total >> 20, m.free >> 20);
        for g in super::gpus() { for (k, v) in &g.rows { println!("GPU {k}: {v}"); } }
        let nv = super::nvidia_live();
        println!("nv live: {} gpus, power={:?} temp={:?} mem={:?}/{:?}", nv.len(), nv.first().and_then(|g| g.power_w), nv.first().and_then(|g| g.temp_c), nv.first().and_then(|g| g.mem_used_mib), nv.first().and_then(|g| g.mem_total_mib));
    }
}
