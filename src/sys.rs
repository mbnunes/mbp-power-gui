//! Battery (ACPI sysctls) and per-process CPU usage (kern.proc), read natively
//! instead of spawning `sysctl` / `ps`.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::io;
use std::mem::size_of;
use std::ptr;

/// Raw sysctl value by name.
pub fn sysctl_raw(name: &str) -> Option<Vec<u8>> {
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
pub fn sysctl_int(name: &str) -> Option<i32> {
    let b = sysctl_raw(name)?;
    Some(i32::from_ne_bytes(b.get(..4)?.try_into().ok()?))
}

/// Unsigned sysctl of 4 or 8 bytes.
pub fn sysctl_num(name: &str) -> Option<u64> {
    let b = sysctl_raw(name)?;
    match b.len() {
        4 => Some(u64::from(u32::from_ne_bytes(b[..4].try_into().ok()?))),
        8 => Some(u64::from_ne_bytes(b[..8].try_into().ok()?)),
        _ => None,
    }
}

pub fn sysctl_string(name: &str) -> Option<String> {
    let b = sysctl_raw(name)?;
    let s = CStr::from_bytes_until_nul(&b).map(|c| c.to_string_lossy().into_owned()).unwrap_or_else(|_| String::from_utf8_lossy(&b).into_owned());
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    (!s.is_empty()).then_some(s)
}

#[derive(Clone, Copy, Default)]
pub struct Battery {
    /// Discharge rate in watts (None if not discharging / unavailable).
    pub draw_w: Option<f64>,
    /// Charge percentage.
    pub life_pct: Option<i32>,
    /// Whether the ACPI battery sysctls exist at all.
    pub present: bool,
}

pub fn battery() -> Battery {
    let rate = sysctl_int("hw.acpi.battery.rate"); // mW, -1 when on AC
    let life = sysctl_int("hw.acpi.battery.life");
    Battery {
        draw_w: rate.filter(|&mw| mw > 0).map(|mw| f64::from(mw) / 1000.0),
        life_pct: life.filter(|&l| (0..=100).contains(&l)),
        present: rate.is_some(),
    }
}

/// `ps -ax -o %cpu,comm` equivalent: CPU% summed per command name, excluding "idle".
pub fn cpu_by_command() -> io::Result<Vec<(String, f64)>> {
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

    if let Some(p) = procs.first() {
        if p.ki_structsize as usize != esz {
            return Err(io::Error::other(format!(
                "kinfo_proc size mismatch (kernel {} vs libc {esz})",
                p.ki_structsize
            )));
        }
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

#[cfg(test)]
mod tests {
    #[test]
    fn process_list_matches_ps() {
        let list = super::cpu_by_command().expect("kern.proc sysctl");
        let ps = std::process::Command::new("ps").args(["-ax", "-o", "comm="]).output().unwrap();
        let ps_names: std::collections::HashSet<String> =
            String::from_utf8_lossy(&ps.stdout).lines().map(|l| l.trim().to_string()).collect();
        // Every command we report with CPU time should exist in ps output too.
        for (name, pct) in &list {
            assert!(*pct >= 0.0);
            assert!(ps_names.contains(name), "{name} not in ps output");
        }
        println!("{} commands with CPU>0: {:?}", list.len(), &list[..list.len().min(5)]);
    }
}
