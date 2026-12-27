//! Linux data sources: procfs and sysfs. Read-only, and no root needed except for
//! the files the kernel itself restricts (SMBIOS entry point, RAPL energy).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::{Battery, GpuLive, MemLive, MemSeg, PciGpu, Rows, chassis_name, clean, dash};

fn read(p: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

fn read_num<T: std::str::FromStr>(p: impl AsRef<Path>) -> Option<T> {
    read(p)?.parse().ok()
}

fn read_hex(p: impl AsRef<Path>) -> Option<u32> {
    u32::from_str_radix(read(p)?.trim_start_matches("0x"), 16).ok()
}

/// Lines "Key: value" (or "Key\tvalue kB") from files such as /proc/meminfo.
fn kv_file(p: impl AsRef<Path>) -> HashMap<String, String> {
    fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            Some((k.trim().to_string(), v.trim().to_string()))
        })
        .collect()
}

// ---------------------------------------------------------------- battery

pub fn battery() -> Battery {
    battery_in(Path::new("/"))
}

/// `root` is "/" in production; tests point it at a fixture tree.
fn battery_in(root: &Path) -> Battery {
    let mut b = Battery::default();
    let Ok(dir) = fs::read_dir(root.join("sys/class/power_supply")) else { return b };
    let mut draw = 0.0;
    let mut discharging = false;
    for e in dir.filter_map(|e| e.ok()) {
        let p = e.path();
        if read(p.join("type")).as_deref() != Some("Battery") {
            continue;
        }
        // Skip peripheral batteries (mice, keyboards) that report scope=Device.
        if read(p.join("scope")).as_deref() == Some("Device") {
            continue;
        }
        b.present = true;
        if b.life_pct.is_none() {
            b.life_pct = read_num(p.join("capacity"));
        }
        if read(p.join("status")).as_deref() == Some("Discharging") {
            discharging = true;
            // power_now is in µW; some batteries only report current (µA) and voltage (µV).
            let w = read_num::<f64>(p.join("power_now")).map(|uw| uw / 1e6).or_else(|| {
                let ua = read_num::<f64>(p.join("current_now"))?;
                let uv = read_num::<f64>(p.join("voltage_now"))?;
                Some(ua * uv / 1e12)
            });
            draw += w.unwrap_or(0.0).abs();
        }
    }
    b.draw_w = (discharging && draw > 0.0).then_some(draw);
    b
}

// ---------------------------------------------------------------- processes

/// Linux has no per-process CPU% in the kernel, so it is computed from the change in
/// utime+stime between two calls. The first call returns an empty list.
pub struct ProcSampler {
    root: PathBuf,
    prev: HashMap<u32, u64>,
    last: Option<Instant>,
    hz: f64,
}

impl ProcSampler {
    pub fn new() -> Self {
        // SAFETY: sysconf has no preconditions.
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        Self { root: PathBuf::from("/"), prev: HashMap::new(), last: None, hz: if hz > 0 { hz as f64 } else { 100.0 } }
    }

    pub fn sample(&mut self) -> io::Result<Vec<(String, f64)>> {
        let now = Instant::now();
        let dt = self.last.map(|t| (now - t).as_secs_f64());
        let mut cur: HashMap<u32, u64> = HashMap::new();
        let mut by_cmd: HashMap<String, f64> = HashMap::new();

        for e in fs::read_dir(self.root.join("proc"))?.filter_map(|e| e.ok()) {
            let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
            // The process may exit at any moment: ignore read errors.
            let Ok(stat) = fs::read_to_string(e.path().join("stat")) else { continue };
            let Some((comm, ticks)) = parse_stat(&stat) else { continue };
            cur.insert(pid, ticks);
            if let (Some(dt), Some(&before)) = (dt, self.prev.get(&pid))
                && dt > 0.0
                && ticks >= before
            {
                let pct = (ticks - before) as f64 / self.hz / dt * 100.0;
                if pct > 0.0 {
                    *by_cmd.entry(comm.to_string()).or_default() += pct;
                }
            }
        }
        self.prev = cur;
        self.last = Some(now);
        Ok(by_cmd.into_iter().collect())
    }
}

/// `/proc/<pid>/stat` → (comm, utime + stime in clock ticks).
/// Format: "pid (comm) state ppid ... utime stime ..."; comm may contain spaces and parens.
fn parse_stat(stat: &str) -> Option<(&str, u64)> {
    let (open, close) = (stat.find('(')?, stat.rfind(')')?);
    let comm = stat.get(open + 1..close)?;
    let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
    // rest[0] is field 3 (state); utime and stime are fields 14 and 15.
    let ut: u64 = rest.get(11)?.parse().ok()?;
    let st: u64 = rest.get(12)?.parse().ok()?;
    Some((comm, ut + st))
}

// ---------------------------------------------------------------- CPU

pub fn cpu_cur_mhz() -> Option<u64> {
    read_num::<u64>("/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq").map(|khz| khz / 1000).or_else(|| {
        let info = fs::read_to_string("/proc/cpuinfo").ok()?;
        let line = info.lines().find(|l| l.starts_with("cpu MHz"))?;
        line.split(':').nth(1)?.trim().parse::<f64>().ok().map(|m| m as u64)
    })
}

/// (physical id, core id) pairs from /proc/cpuinfo.
fn cpuinfo_cores() -> (HashSet<(u32, u32)>, HashSet<u32>) {
    let info = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let mut cores = HashSet::new();
    let mut sockets = HashSet::new();
    let (mut phys, mut core) = (None, None);
    for l in info.lines().chain(std::iter::once("")) {
        if l.trim().is_empty() {
            if let (Some(p), Some(c)) = (phys, core) {
                cores.insert((p, c));
            }
            if let Some(p) = phys {
                sockets.insert(p);
            }
            (phys, core) = (None, None);
            continue;
        }
        let Some((k, v)) = l.split_once(':') else { continue };
        match k.trim() {
            "physical id" => phys = v.trim().parse().ok(),
            "core id" => core = v.trim().parse().ok(),
            _ => {}
        }
    }
    (cores, sockets)
}

/// (physical cores, logical CPUs, threads per core)
pub fn cpu_topology() -> (Option<u64>, u32, Option<u64>) {
    // SAFETY: sysconf has no preconditions.
    let n = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    let ncpu = if n > 0 { n as u32 } else { 1 };
    let (cores, _) = cpuinfo_cores();
    let c = (!cores.is_empty()).then_some(cores.len() as u64);
    (c, ncpu, c.map(|c| (u64::from(ncpu) / c.max(1)).max(1)))
}

/// (min, max) MHz from cpufreq.
pub fn cpu_freq_range() -> (Option<u32>, Option<u32>) {
    let f = |n: &str| read_num::<u32>(format!("/sys/devices/system/cpu/cpu0/cpufreq/{n}")).map(|khz| khz / 1000);
    (f("cpuinfo_min_freq"), f("cpuinfo_max_freq"))
}

// ---------------------------------------------------------------- board / BIOS

fn dmi(name: &str) -> Option<String> {
    clean(&read(format!("/sys/class/dmi/id/{name}"))?)
}

/// SMBIOS version from the entry point (root-only on most distros).
fn smbios_version() -> Option<String> {
    let ep = fs::read("/sys/firmware/dmi/tables/smbios_entry_point").ok()?;
    if ep.starts_with(b"_SM3_") && ep.len() > 9 {
        Some(format!("{}.{}", ep[7], ep[8]))
    } else if ep.starts_with(b"_SM_") && ep.len() > 7 {
        Some(format!("{}.{}", ep[6], ep[7]))
    } else {
        None
    }
}

pub fn board_rows() -> (Rows, Rows) {
    let (_, sockets) = cpuinfo_cores();
    let board = vec![
        ("Manufacturer", dash(dmi("board_vendor").or_else(|| dmi("sys_vendor")))),
        ("Model", dash(dmi("board_name"))),
        ("Revision", dash(dmi("board_version"))),
        ("System", dash(dmi("product_name"))),
        ("Chassis", dash(read_num::<u32>("/sys/class/dmi/id/chassis_type").and_then(chassis_name).map(String::from))),
        ("CPU sockets", if sockets.is_empty() { "—".into() } else { format!("{} populated", sockets.len()) }),
    ];
    let bios = vec![
        ("Vendor", dash(dmi("bios_vendor"))),
        ("Version", dash(dmi("bios_version"))),
        ("Date", dash(dmi("bios_date"))),
        ("Revision", dash(dmi("bios_release"))),
        ("SMBIOS", smbios_version().unwrap_or_else(|| "— (needs root)".into())),
    ];
    (board, bios)
}

// ---------------------------------------------------------------- memory

fn gib(b: u64) -> String {
    format!("{:.1} GiB", b as f64 / (1u64 << 30) as f64)
}

/// "16384 kB" → bytes
fn kb(m: &HashMap<String, String>, k: &str) -> Option<u64> {
    m.get(k)?.split_whitespace().next()?.parse::<u64>().ok().map(|v| v * 1024)
}

/// Physical memory present, from online memory blocks (unprivileged, unlike DMI type 17).
fn installed_bytes() -> Option<u64> {
    let block = u64::from_str_radix(&read("/sys/devices/system/memory/block_size_bytes")?, 16).ok()?;
    let n = fs::read_dir("/sys/devices/system/memory")
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with("memory")))
        .filter(|e| read(e.path().join("online")).as_deref() == Some("1"))
        .count() as u64;
    (n > 0).then_some(n * block)
}

pub fn mem_static() -> Rows {
    let mi = kv_file("/proc/meminfo");
    vec![
        ("Installed (memory blocks)", installed_bytes().map_or("—".into(), gib)),
        ("Usable by OS", kb(&mi, "MemTotal").map_or("—".into(), gib)),
    ]
}

pub fn mem_live() -> Option<MemLive> {
    mem_live_from(&kv_file("/proc/meminfo"))
}

fn mem_live_from(mi: &HashMap<String, String>) -> Option<MemLive> {
    let total = kb(mi, "MemTotal")?;
    let free = kb(mi, "MemFree")?;
    let cache = kb(mi, "Buffers").unwrap_or(0) + kb(mi, "Cached").unwrap_or(0) + kb(mi, "SReclaimable").unwrap_or(0);
    let used = total.saturating_sub(free).saturating_sub(cache);
    Some(MemLive {
        total,
        free,
        segments: vec![
            MemSeg { name: "Used", bytes: used, used: true },
            MemSeg { name: "Buffers/cache", bytes: cache, used: false },
        ],
    })
}

// ---------------------------------------------------------------- GPUs

pub fn nvidia_driver_installed() -> bool {
    Path::new("/proc/driver/nvidia/version").exists()
}

pub fn gpu_devices() -> Vec<PciGpu> {
    gpu_devices_in(Path::new("/"))
}

fn gpu_devices_in(root: &Path) -> Vec<PciGpu> {
    let Ok(dir) = fs::read_dir(root.join("sys/bus/pci/devices")) else { return Vec::new() };
    let mut devs: Vec<PathBuf> = dir
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| read_hex(p.join("class")).is_some_and(|c| c >> 16 == 0x03))
        .collect();
    devs.sort();

    devs.into_iter()
        .map(|p| {
            let location = p.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
            // "0000:04:00.0" → (4, 0, 0)
            let bdf = {
                let parts: Vec<&str> = location.split([':', '.']).collect();
                (parts.len() == 4).then(|| {
                    let h = |s: &str| u32::from_str_radix(s, 16).ok();
                    Some((h(parts[1])?, h(parts[2])?, h(parts[3])?))
                })
            }
            .flatten();
            let ven = read_hex(p.join("vendor")).unwrap_or(0) as u16;
            let drv_name = fs::read_link(p.join("driver")).ok().and_then(|l| l.file_name()?.to_str().map(String::from));

            let mut extra = Rows::new();
            let mut driver = drv_name.clone();
            if drv_name.as_deref() == Some("nvidia") {
                // /proc/driver/nvidia/gpus/<bdf>/information: "Model: \t NVIDIA GeForce ...", "Video BIOS: ..."
                let info = kv_file(root.join(format!("proc/driver/nvidia/gpus/{location}/information")));
                if let Some(m) = info.get("Model").and_then(|m| clean(m)) {
                    extra.push(("Model", m));
                }
                extra.push(("VBIOS", dash(info.get("Video BIOS").and_then(|v| clean(v)))));
                // "NVRM version: NVIDIA UNIX x86_64 Kernel Module  550.54.14  Thu Feb ..."
                let ver = read(root.join("proc/driver/nvidia/version")).and_then(|v| {
                    let toks: Vec<&str> = v.lines().next()?.split_whitespace().collect();
                    let i = toks.iter().position(|t| *t == "Module")?;
                    toks.get(i + 1).map(|s| s.to_string())
                });
                driver = Some(ver.map_or("nvidia".into(), |v| format!("nvidia {v}")));
            } else if let Some(d) = &drv_name
                && let Some(v) = read(root.join(format!("sys/module/{d}/version")))
            {
                driver = Some(format!("{d} {v}"));
            }
            if drv_name.as_deref() == Some("amdgpu")
                && let Some(v) = read(p.join("vbios_version"))
            {
                extra.push(("VBIOS", v));
            }

            PciGpu {
                ven,
                dev: read_hex(p.join("device")).unwrap_or(0) as u16,
                sven: read_hex(p.join("subsystem_vendor")).unwrap_or(0) as u16,
                sdev: read_hex(p.join("subsystem_device")).unwrap_or(0) as u16,
                bdf,
                location,
                driver,
                extra,
                sysfs: Some(p),
            }
        })
        .collect()
}

/// "8.0 GT/s PCIe" → PCIe generation.
fn pcie_gen(speed: &str) -> Option<f64> {
    let gts: f64 = speed.split_whitespace().next()?.parse().ok()?;
    Some(match gts {
        x if x < 3.0 => 1.0,
        x if x < 6.0 => 2.0,
        x if x < 10.0 => 3.0,
        x if x < 20.0 => 4.0,
        x if x < 40.0 => 5.0,
        _ => 6.0,
    })
}

/// Current and max clock (MHz) from amdgpu's pp_dpm_* files ("1: 1800Mhz *").
fn dpm_clocks(p: &Path) -> (Option<f64>, Option<f64>) {
    let Some(s) = read(p) else { return (None, None) };
    let mhz = |l: &str| l.split_whitespace().nth(1)?.trim_end_matches("Mhz").trim_end_matches("MHz").parse::<f64>().ok();
    let cur = s.lines().find(|l| l.trim_end().ends_with('*')).and_then(mhz);
    let max = s.lines().filter_map(mhz).fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
    (cur, max)
}

/// Live data from sysfs: PCIe link for any GPU, plus amdgpu telemetry (hwmon, VRAM, busy %).
pub fn gpu_live_extra(gpu: &PciGpu) -> Option<GpuLive> {
    let p = gpu.sysfs.as_ref()?;
    let mut g = GpuLive {
        pcie_gen: read(p.join("current_link_speed")).as_deref().and_then(pcie_gen),
        pcie_width: read_num(p.join("current_link_width")),
        ..Default::default()
    };

    if gpu.driver.as_deref().is_some_and(|d| d.starts_with("amdgpu")) {
        g.util_pct = read_num(p.join("gpu_busy_percent"));
        g.mem_total_mib = read_num::<f64>(p.join("mem_info_vram_total")).map(|b| b / 1048576.0);
        g.mem_used_mib = read_num::<f64>(p.join("mem_info_vram_used")).map(|b| b / 1048576.0);
        (g.clk_gr, g.clk_gr_max) = dpm_clocks(&p.join("pp_dpm_sclk"));
        (g.clk_mem, g.clk_mem_max) = dpm_clocks(&p.join("pp_dpm_mclk"));
        if let Some(hw) = fs::read_dir(p.join("hwmon")).ok().and_then(|mut d| d.next()).and_then(|e| e.ok()).map(|e| e.path()) {
            g.temp_c = read_num::<f64>(hw.join("temp1_input")).map(|m| m / 1000.0);
            g.power_w = read_num::<f64>(hw.join("power1_average"))
                .or_else(|| read_num::<f64>(hw.join("power1_input")))
                .map(|uw| uw / 1e6);
            g.power_limit_w = read_num::<f64>(hw.join("power1_cap")).map(|uw| uw / 1e6);
            g.fan_pct = read_num::<f64>(hw.join("pwm1")).map(|v| v / 255.0 * 100.0);
        }
    }
    Some(g)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mbp-os-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(root: &Path, rel: &str, content: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    #[test]
    fn parse_stat_handles_spaces_and_parens_in_comm() {
        let line = "4242 (tmux: server) S 1 4242 4242 0 -1 4194560 1234 0 0 0 150 30 0 0 20 0 1 0 12345 1000 50";
        assert_eq!(parse_stat(line), Some(("tmux: server", 180)));
        let tricky = "77 (a) b (c)) R 1 77 77 0 -1 0 0 0 0 0 7 3 0 0 20 0 1 0 1 1 1";
        assert_eq!(parse_stat(tricky), Some(("a) b (c)", 10)));
        assert_eq!(parse_stat("garbage"), None);
        assert_eq!(parse_stat("1 (x) S 1 2"), None);
    }

    #[test]
    fn proc_sampler_computes_cpu_percent_from_tick_deltas() {
        let root = tmp("proc");
        let stat = |ticks: u64| format!("1 (worker) S 0 1 1 0 -1 0 0 0 0 0 {ticks} 0 0 0 20 0 1 0 1 1 1");
        put(&root, "proc/100/stat", &stat(1000));
        put(&root, "proc/101/stat", &stat(2000)); // same comm: summed
        put(&root, "proc/self/stat", &stat(0)); // non-numeric: ignored
        put(&root, "proc/meminfo", "MemTotal: 1 kB\n");
        let mut s = ProcSampler { root: root.clone(), prev: HashMap::new(), last: None, hz: 100.0 };
        assert!(s.sample().unwrap().is_empty(), "first sample has no baseline");
        std::thread::sleep(std::time::Duration::from_millis(200));
        put(&root, "proc/100/stat", &stat(1010));
        put(&root, "proc/101/stat", &stat(2010));
        let list = s.sample().unwrap();
        assert_eq!(list.len(), 1);
        let (name, pct) = &list[0];
        assert_eq!(name, "worker");
        // 20 ticks at 100 Hz = 0.2 s of CPU over ~0.2 s wall ≈ 100 %
        assert!((50.0..=110.0).contains(pct), "got {pct}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn battery_discharging_ignores_mains_and_peripherals() {
        let root = tmp("bat");
        put(&root, "sys/class/power_supply/AC/type", "Mains\n");
        put(&root, "sys/class/power_supply/AC/online", "0\n");
        put(&root, "sys/class/power_supply/BAT0/type", "Battery\n");
        put(&root, "sys/class/power_supply/BAT0/status", "Discharging\n");
        put(&root, "sys/class/power_supply/BAT0/power_now", "12500000\n");
        put(&root, "sys/class/power_supply/BAT0/capacity", "81\n");
        put(&root, "sys/class/power_supply/hidpp_battery_0/type", "Battery\n");
        put(&root, "sys/class/power_supply/hidpp_battery_0/scope", "Device\n");
        put(&root, "sys/class/power_supply/hidpp_battery_0/status", "Discharging\n");
        put(&root, "sys/class/power_supply/hidpp_battery_0/power_now", "999000000\n");
        let b = battery_in(&root);
        assert!(b.present);
        assert_eq!(b.life_pct, Some(81));
        assert!((b.draw_w.unwrap() - 12.5).abs() < 1e-9);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn battery_current_times_voltage_and_charging() {
        let root = tmp("bat2");
        put(&root, "sys/class/power_supply/BAT1/type", "Battery\n");
        put(&root, "sys/class/power_supply/BAT1/status", "Discharging\n");
        put(&root, "sys/class/power_supply/BAT1/current_now", "1000000\n");
        put(&root, "sys/class/power_supply/BAT1/voltage_now", "12000000\n");
        assert!((battery_in(&root).draw_w.unwrap() - 12.0).abs() < 1e-9);
        put(&root, "sys/class/power_supply/BAT1/status", "Charging\n");
        let b = battery_in(&root);
        assert!(b.present && b.draw_w.is_none());
        let none = tmp("bat3");
        assert!(!battery_in(&none).present);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(none).unwrap();
    }

    #[test]
    fn meminfo_used_excludes_cache() {
        let root = tmp("mem");
        put(
            &root,
            "meminfo",
            "MemTotal:       32637000 kB\nMemFree:         1113000 kB\nMemAvailable:   20000000 kB\nBuffers:          500000 kB\n\
             Cached:         15000000 kB\nSwapCached:            0 kB\nSReclaimable:    1000000 kB\n",
        );
        let m = mem_live_from(&kv_file(root.join("meminfo"))).unwrap();
        let k = 1024;
        assert_eq!(m.total, 32_637_000 * k);
        assert_eq!(m.free, 1_113_000 * k);
        assert_eq!(m.segments[1].bytes, 16_500_000 * k);
        assert_eq!(m.segments[0].bytes, (32_637_000 - 1_113_000 - 16_500_000) * k);
        assert!(m.segments[0].used && !m.segments[1].used);
        fs::remove_dir_all(root).unwrap();
    }

    fn pci(root: &Path, addr: &str, class: &str, ven: &str, dev: &str, driver: Option<&str>) -> PathBuf {
        let d = root.join("sys/bus/pci/devices").join(addr);
        for (f, v) in [("class", class), ("vendor", ven), ("device", dev), ("subsystem_vendor", ven), ("subsystem_device", "0x1234")] {
            put(root, &format!("sys/bus/pci/devices/{addr}/{f}"), &format!("{v}\n"));
        }
        if let Some(drv) = driver {
            let target = root.join("sys/bus/pci/drivers").join(drv);
            fs::create_dir_all(&target).unwrap();
            std::os::unix::fs::symlink(&target, d.join("driver")).unwrap();
        }
        d
    }

    #[test]
    fn gpus_nvidia_amd_intel_and_non_display_devices() {
        let root = tmp("pci");
        pci(&root, "0000:00:02.0", "0x030000", "0x8086", "0x0412", Some("i915"));
        pci(&root, "0000:00:1f.3", "0x040300", "0x8086", "0xa348", Some("snd_hda_intel")); // audio: excluded
        pci(&root, "0000:01:00.0", "0x030000", "0x10de", "0x2504", Some("nvidia"));
        put(
            &root,
            "proc/driver/nvidia/gpus/0000:01:00.0/information",
            "Model: \t\t NVIDIA GeForce RTX 3060\nIRQ:   \t\t 130\nVideo BIOS: \t 94.06.25.00.bd\nBus Type: \t PCIe\n",
        );
        put(&root, "proc/driver/nvidia/version", "NVRM version: NVIDIA UNIX x86_64 Kernel Module  550.54.14  Thu Feb 22 01:44:30 UTC 2024\nGCC version:  gcc 12\n");
        let amd = pci(&root, "0000:03:00.0", "0x038000", "0x1002", "0x73df", Some("amdgpu"));
        put(&root, "sys/module/amdgpu/version", "6.8.0\n");
        for (f, v) in [
            ("vbios_version", "113-D41203-100"),
            ("gpu_busy_percent", "37"),
            ("mem_info_vram_total", "12868124672"),
            ("mem_info_vram_used", "1073741824"),
            ("pp_dpm_sclk", "0: 500Mhz\n1: 1800Mhz *\n2: 2622Mhz"),
            ("pp_dpm_mclk", "0: 96Mhz\n1: 1000Mhz *"),
            ("current_link_speed", "16.0 GT/s PCIe"),
            ("current_link_width", "16"),
            ("hwmon/hwmon3/temp1_input", "54000"),
            ("hwmon/hwmon3/power1_average", "87000000"),
            ("hwmon/hwmon3/power1_cap", "186000000"),
            ("hwmon/hwmon3/pwm1", "102"),
        ] {
            let p = amd.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, format!("{v}\n")).unwrap();
        }

        let g = gpu_devices_in(&root);
        assert_eq!(g.len(), 3, "audio device must be excluded");
        assert_eq!(g[0].location, "0000:00:02.0");
        assert_eq!(g[0].driver.as_deref(), Some("i915"));
        assert_eq!(g[1].bdf, Some((1, 0, 0)));
        assert_eq!(g[1].driver.as_deref(), Some("nvidia 550.54.14"));
        assert_eq!(g[1].extra[0], ("Model", "NVIDIA GeForce RTX 3060".to_string()));
        assert_eq!(g[1].extra[1], ("VBIOS", "94.06.25.00.bd".to_string()));
        assert_eq!((g[2].ven, g[2].dev, g[2].bdf), (0x1002, 0x73df, Some((3, 0, 0))));
        assert_eq!(g[2].driver.as_deref(), Some("amdgpu 6.8.0"));
        assert_eq!(g[2].extra, vec![("VBIOS", "113-D41203-100".to_string())]);

        let live = gpu_live_extra(&g[2]).unwrap();
        assert_eq!(live.temp_c, Some(54.0));
        assert_eq!(live.power_w, Some(87.0));
        assert_eq!(live.power_limit_w, Some(186.0));
        assert_eq!(live.fan_pct, Some(40.0));
        assert_eq!(live.util_pct, Some(37.0));
        assert_eq!((live.clk_gr, live.clk_gr_max), (Some(1800.0), Some(2622.0)));
        assert_eq!((live.clk_mem, live.clk_mem_max), (Some(1000.0), Some(1000.0)));
        assert_eq!((live.pcie_gen, live.pcie_width), (Some(4.0), Some(16.0)));
        assert_eq!(live.mem_used_mib, Some(1024.0));

        // Intel iGPU: no amdgpu telemetry, no PCIe link files → only empty fields.
        let igpu = gpu_live_extra(&g[0]).unwrap();
        assert!(igpu.power_w.is_none() && igpu.pcie_gen.is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pcie_generation_mapping() {
        for (s, g) in [("2.5 GT/s PCIe", 1.0), ("5.0 GT/s PCIe", 2.0), ("8.0 GT/s PCIe", 3.0), ("16.0 GT/s PCIe", 4.0), ("32.0 GT/s PCIe", 5.0), ("64.0 GT/s PCIe", 6.0)] {
            assert_eq!(pcie_gen(s), Some(g), "{s}");
        }
        assert_eq!(pcie_gen("Unknown"), None);
    }
}
