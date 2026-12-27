//! RAPL energy counters through the Linux powercap framework:
//! `/sys/class/powercap/intel-rapl:<pkg>[:<sub>]/energy_uj`.
//! Works for Intel and for AMD Zen (the AMD driver registers under the same name).
//! Read-only: this module only ever reads sysfs files.

use std::fs;
use std::io;
use std::path::PathBuf;

use super::{Counter, Kind};

pub const HINT: &str = "Make sure the RAPL driver is loaded (`sudo modprobe intel_rapl_msr`). Since kernel 5.10, \
                        energy_uj is readable by root only: run with `sudo -E`, or grant read access to a group with \
                        a tmpfiles.d rule (see README). Retrying automatically.";

pub struct Backend {
    /// energy_uj path for each counter, index-aligned with the returned `Vec<Counter>`.
    files: Vec<PathBuf>,
}

fn read_trim(p: &std::path::Path) -> io::Result<String> {
    fs::read_to_string(p).map(|s| s.trim().to_string())
}

impl Backend {
    pub fn open() -> io::Result<(Self, Vec<Counter>, Option<f64>, String)> {
        Self::open_in(std::path::Path::new("/sys/class/powercap"))
    }

    /// `root` is /sys/class/powercap in production; tests point it at a fixture tree.
    fn open_in(root: &std::path::Path) -> io::Result<(Self, Vec<Counter>, Option<f64>, String)> {
        let dir = fs::read_dir(root).map_err(|e| {
            io::Error::new(e.kind(), format!("{} not available ({e}); is the RAPL driver loaded?", root.display()))
        })?;
        let mut zones: Vec<PathBuf> = dir
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            // "intel-rapl:0", "intel-rapl:0:1"; skip "intel-rapl-mmio:*", which duplicates package 0.
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("intel-rapl:")))
            .collect();
        zones.sort();
        if zones.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no RAPL zones in /sys/class/powercap (is the intel_rapl_common / rapl driver loaded?)",
            ));
        }

        let mut files = Vec::new();
        let mut counters = Vec::new();
        let mut tdp_uw: Option<u64> = None;
        let mut first_err: Option<io::Error> = None;
        for z in &zones {
            let Ok(name) = read_trim(&z.join("name")) else { continue };
            let kind = match name.as_str() {
                n if n.starts_with("package") => Kind::Pkg,
                "core" => Kind::Pp0,
                "uncore" => Kind::Pp1,
                "dram" => Kind::Dram,
                _ => continue, // "psys" etc.
            };
            let energy = z.join("energy_uj");
            if let Err(e) = read_trim(&energy) {
                first_err.get_or_insert(e);
                continue;
            }
            let wrap = read_trim(&z.join("max_energy_range_uj")).ok().and_then(|s| s.parse::<u64>().ok()).map_or(u64::MAX, |m| m + 1);
            files.push(energy);
            counters.push(Counter { kind, wrap, joules_per_tick: 1e-6 });

            if kind == Kind::Pkg {
                // The "long_term" constraint (PL1) is the sustained power limit, normally the TDP.
                for c in 0..4 {
                    let cname = read_trim(&z.join(format!("constraint_{c}_name")));
                    if cname.as_deref().ok() == Some("long_term")
                        && let Some(uw) =
                            read_trim(&z.join(format!("constraint_{c}_power_limit_uw"))).ok().and_then(|s| s.parse::<u64>().ok())
                    {
                        *tdp_uw.get_or_insert(0) += uw;
                    }
                }
            }
        }

        if counters.is_empty() {
            return Err(first_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no usable RAPL zones")));
        }
        let label = format!("powercap · {} zone{}", counters.len(), if counters.len() == 1 { "" } else { "s" });
        let tdp_w = tdp_uw.map(|uw| uw as f64 / 1e6).filter(|&w| w > 0.0);
        Ok((Self { files }, counters, tdp_w, label))
    }

    pub fn read(&self, i: usize) -> Option<u64> {
        read_trim(&self.files[i]).ok()?.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mbp-rapl-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn zone(root: &Path, dir: &str, files: &[(&str, &str)]) {
        let z = root.join(dir);
        fs::create_dir_all(&z).unwrap();
        for (f, v) in files {
            fs::write(z.join(f), format!("{v}\n")).unwrap();
        }
    }

    /// Layout of a dual-socket Intel server (as seen on real kernels), plus psys and mmio zones.
    fn dual_socket(root: &Path) {
        let pkg = |e: &'static str| -> Vec<(&'static str, &'static str)> {
            vec![
                ("energy_uj", e),
                ("max_energy_range_uj", "262143328850"),
                ("constraint_0_name", "long_term"),
                ("constraint_0_power_limit_uw", "135000000"),
                ("constraint_1_name", "short_term"),
                ("constraint_1_power_limit_uw", "162000000"),
            ]
        };
        zone(root, "intel-rapl:0", &[pkg("1000"), vec![("name", "package-0")]].concat());
        zone(root, "intel-rapl:0:0", &[("name", "core"), ("energy_uj", "500"), ("max_energy_range_uj", "262143328850")]);
        zone(root, "intel-rapl:0:1", &[("name", "dram"), ("energy_uj", "10"), ("max_energy_range_uj", "65712999613")]);
        zone(root, "intel-rapl:1", &[pkg("2000"), vec![("name", "package-1")]].concat());
        zone(root, "intel-rapl:1:0", &[("name", "core"), ("energy_uj", "700"), ("max_energy_range_uj", "262143328850")]);
        zone(root, "intel-rapl:2", &[("name", "psys"), ("energy_uj", "1"), ("max_energy_range_uj", "262143328850")]);
        zone(root, "intel-rapl-mmio:0", &[("name", "package-0"), ("energy_uj", "999"), ("max_energy_range_uj", "262143328850")]);
    }

    #[test]
    fn discovers_zones_and_tdp() {
        let root = tmp("dual");
        dual_socket(&root);
        let (b, counters, tdp, label) = Backend::open_in(&root).unwrap();
        let kinds: Vec<Kind> = counters.iter().map(|c| c.kind).collect();
        // psys and the mmio duplicate are skipped; zones are sorted.
        assert_eq!(kinds, [Kind::Pkg, Kind::Pp0, Kind::Dram, Kind::Pkg, Kind::Pp0]);
        assert_eq!(counters[0].wrap, 262_143_328_851);
        assert_eq!(tdp, Some(270.0), "long_term limits of both packages are summed");
        assert_eq!(label, "powercap · 5 zones");
        assert_eq!(b.read(0), Some(1000));
        assert_eq!(b.read(4), Some(700));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn amd_client_layout() {
        // AMD Zen exposes package + core zones under the same intel-rapl name, without constraints.
        let root = tmp("amd");
        zone(&root, "intel-rapl:0", &[("name", "package-0"), ("energy_uj", "42"), ("max_energy_range_uj", "4294967295")]);
        zone(&root, "intel-rapl:0:0", &[("name", "core"), ("energy_uj", "21"), ("max_energy_range_uj", "4294967295")]);
        let (_, counters, tdp, _) = Backend::open_in(&root).unwrap();
        assert_eq!(counters.len(), 2);
        assert_eq!(counters[0].wrap, 1 << 32);
        assert_eq!(tdp, None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn empty_or_missing_powercap_is_an_error() {
        let root = tmp("empty");
        assert_eq!(Backend::open_in(&root).err().unwrap().kind(), io::ErrorKind::NotFound);
        assert!(Backend::open_in(&root.join("nope")).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unreadable_energy_reports_permission_denied() {
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } == 0 {
            return; // root can read anything
        }
        use std::os::unix::fs::PermissionsExt;
        let root = tmp("perm");
        zone(&root, "intel-rapl:0", &[("name", "package-0"), ("energy_uj", "1")]);
        let f = root.join("intel-rapl:0/energy_uj");
        fs::set_permissions(&f, fs::Permissions::from_mode(0o000)).unwrap();
        let err = Backend::open_in(&root).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
