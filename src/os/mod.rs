//! Operating-system specific data sources. `freebsd.rs` and `linux.rs` expose the
//! same set of functions; everything above this module is platform-neutral.
//!
//! Functions each backend provides:
//! battery, ProcSampler, cpu_cur_mhz, cpu_topology, cpu_freq_range, board_rows,
//! mem_static, mem_live, gpu_devices, gpu_live_extra, nvidia_driver_installed.

#[cfg(target_os = "freebsd")]
mod freebsd;
#[cfg(target_os = "freebsd")]
pub use freebsd::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(not(any(target_os = "freebsd", target_os = "linux")))]
compile_error!("mbp-power-gui supports FreeBSD and Linux only");

pub type Rows = Vec<(&'static str, String)>;

#[derive(Clone, Copy, Default)]
pub struct Battery {
    /// Discharge rate in watts (None if not discharging / unavailable).
    pub draw_w: Option<f64>,
    /// Charge percentage.
    pub life_pct: Option<i32>,
    /// Whether a battery exists at all.
    pub present: bool,
}

/// One slice of the memory usage bar.
pub struct MemSeg {
    pub name: &'static str,
    pub bytes: u64,
    /// Counts as "in use" (as opposed to reclaimable cache).
    pub used: bool,
}

pub struct MemLive {
    pub total: u64,
    pub free: u64,
    pub segments: Vec<MemSeg>,
}

/// A display-class PCI device.
#[derive(Clone)]
pub struct PciGpu {
    pub ven: u16,
    pub dev: u16,
    pub sven: u16,
    pub sdev: u16,
    /// PCI bus / device / function, used to match nvidia-smi output.
    pub bdf: Option<(u32, u32, u32)>,
    /// Human-readable location, e.g. "pci0:4:0:0" or "0000:04:00.0".
    pub location: String,
    /// Kernel driver name and version, if known.
    pub driver: Option<String>,
    /// Extra platform-specific rows (model, VBIOS…).
    pub extra: Rows,
    /// Linux sysfs directory (for live amdgpu / PCIe data).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub sysfs: Option<std::path::PathBuf>,
}

/// Live GPU telemetry.
#[derive(Clone, Default)]
pub struct GpuLive {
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

impl GpuLive {
    /// Fill fields that are None in `self` from `other`.
    pub fn merge(mut self, other: Option<GpuLive>) -> GpuLive {
        let Some(o) = other else { return self };
        macro_rules! m { ($($f:ident),*) => { $( if self.$f.is_none() { self.$f = o.$f; } )* } }
        m!(temp_c, util_pct, mem_used_mib, mem_total_mib, clk_gr, clk_mem, clk_gr_max, clk_mem_max, power_w, power_limit_w, fan_pct, pcie_gen, pcie_width);
        self
    }
}

/// Vendor placeholder strings that mean "no data".
pub fn clean(v: &str) -> Option<String> {
    let v = v.trim();
    let lower = v.to_ascii_lowercase();
    let junk = v.is_empty()
        || lower.contains("to be filled")
        || lower.contains("default string")
        || lower == "not specified"
        || lower == "not applicable"
        || lower == "system product name"
        || lower == "none"
        || lower == "0x0000";
    (!junk).then(|| v.to_string())
}

pub fn dash(v: Option<String>) -> String {
    v.unwrap_or_else(|| "—".into())
}

/// SMBIOS chassis type code (DSP0134 §7.4.1) to name.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn chassis_name(code: u32) -> Option<&'static str> {
    Some(match code {
        3 => "Desktop",
        4 => "Low Profile Desktop",
        5 => "Pizza Box",
        6 => "Mini Tower",
        7 => "Tower",
        8 => "Portable",
        9 => "Laptop",
        10 => "Notebook",
        11 => "Hand Held",
        13 => "All in One",
        14 => "Sub Notebook",
        17 => "Main Server Chassis",
        23 => "Rack Mount Chassis",
        24 => "Sealed-case PC",
        30 => "Tablet",
        31 => "Convertible",
        32 => "Detachable",
        33 => "IoT Gateway",
        34 => "Embedded PC",
        35 => "Mini PC",
        36 => "Stick PC",
        _ => return None,
    })
}
