# mbp-power-gui

A real-time power monitor and hardware inventory for **FreeBSD** (and derivatives such as
**GhostBSD**), written in **Rust** with **[egui](https://github.com/emilk/egui)**.

It shows how many watts the CPU, memory and graphics card are drawing, which programs use the
most CPU, and CPU-Z-style details about your hardware.

<p align="center">
  <img src="screenshot/1.png" alt="Power tab: per-component power, history and top active apps" width="900">
</p>

<p align="center">
  <img src="screenshot/2.png" alt="Hardware tab: processor, mainboard, memory and graphics card" width="900">
</p>

---

## Features

### ⚡ Power tab

- **Per-component power**, read directly from the Intel RAPL energy counters:
  - CPU package (total)
  - Cores (PP0)
  - Integrated GPU (PP1), on CPUs that have one
  - Uncore / rest of the chip (package − cores − iGPU)
  - DRAM, on server CPUs when the BIOS enables the counter
- **Discrete NVIDIA GPU**, through `nvidia-smi`.
- **Battery**: discharge rate and charge level (%), on laptops with ACPI.
- **3-minute history chart**, with series you can toggle and values on hover.
- **Top active apps**:
  - CPU% coloured by intensity, and a 60 s sparkline per app
  - relative load bar and share of the whole machine
  - estimated watts per app
  - tooltip with average and peak
- **Adjustable sample interval** from 0.25 to 5 s. Watts are computed from the real elapsed time.
- **Automatic detection**: only the cards your hardware actually supports are shown.

### 🖥 Hardware tab

| Section | Details |
|---|---|
| **Processor** | Name, vendor, code name, family/model/stepping, cores/threads, clock range, current clock, TDP, supported instructions (SSE, AVX, AES, VT-x…), L1/L2/L3 caches |
| **Mainboard / BIOS** | Manufacturer, model, revision, chassis, sockets, BIOS vendor/version/date, SMBIOS version |
| **Memory** | Installed, usable, live usage bar (wired / active / laundry / inactive / free) |
| **Graphics** | Name, vendor, PCI IDs, location, VBIOS, driver. NVIDIA cards also show live VRAM, clocks, temperature, utilization, power, fan and PCIe link |

The header shows the operating system and its version (e.g. *GhostBSD 26.3.R15.1p8 · FreeBSD 15.1-RELEASE-p8*).

---

## Requirements

| | |
|---|---|
| **OS** | FreeBSD 13 or newer (tested on FreeBSD 15.1 / GhostBSD 26.3) |
| **Architecture** | amd64 (x86_64) |
| **CPU** | Intel with RAPL (Sandy Bridge, 2011, or newer) for power readings. The other tabs work on any x86_64 CPU |
| **Rust** | 1.95 or newer (required by eframe 0.38) |
| **Display** | X11 or Wayland with OpenGL |
| **Optional** | NVIDIA driver + `nvidia-smi`, for discrete GPU data |

---

## Building on FreeBSD / GhostBSD

### 1. Install dependencies

```sh
sudo pkg install rust pkgconf libX11 libXcursor libXrandr libXi libxkbcommon mesa-libs wayland
```

> If you prefer `rustup` over the `rust` package:
> `sudo pkg install rustup-init && rustup-init`

### 2. Clone and build

```sh
git clone https://github.com/<your-username>/mbp-power-gui.git
cd mbp-power-gui
cargo build --release
```

The binary ends up at `target/release/mbp-power-gui`.

### 3. Run

The Hardware tab and the Top apps list work as a regular user:

```sh
./target/release/mbp-power-gui
```

For the **CPU power readings (RAPL)**, the `cpuctl` driver must be loaded and the app needs read
access to `/dev/cpuctl*`:

```sh
# load the driver (until next reboot)
sudo kldload cpuctl

# or load it on every boot
echo 'cpuctl_load="YES"' | sudo tee -a /boot/loader.conf
```

Then pick **one** of these options:

**A) Run as root (simplest)**

```sh
sudo -E ./target/release/mbp-power-gui
```

**B) Grant read-only access to a group (recommended: the GUI does not run as root)**

```sh
sudo pw groupadd rapl
sudo pw groupmod rapl -m $USER
```

Add to `/etc/devfs.rules`:

```
[localrules=10]
add path 'cpuctl*' mode 0640 group rapl
```

Add to `/etc/rc.conf`:

```
devfs_system_ruleset="localrules"
```

Apply the rules, then log out and back in:

```sh
sudo service devfs restart
```

> ⚠️ Do not add your user to the `kmem` group: that group can also read `/dev/mem` and `/dev/kmem`.

### Optional install

```sh
sudo install -m 755 target/release/mbp-power-gui /usr/local/bin/
```

---

## Linux

> **Not supported yet.** The project **does not build on Linux** in its current state.

The code talks to the hardware through interfaces that only exist on FreeBSD. A Linux port would
have to replace each of them with its Linux equivalent:

| Data | FreeBSD (current) | Linux equivalent |
|---|---|---|
| RAPL energy | `/dev/cpuctl0` (`CPUCTL_RDMSR` ioctl) | `/sys/class/powercap/intel-rapl:*/energy_uj` or `/dev/cpu/0/msr` |
| Processes and CPU% | `sysctl kern.proc` (`kinfo_proc`) | `/proc/[pid]/stat` |
| Mainboard / BIOS | `kenv smbios.*` | `/sys/class/dmi/id/*` |
| Memory | `sysctl vm.stats.vm.*` | `/proc/meminfo` |
| Battery | `sysctl hw.acpi.battery.*` | `/sys/class/power_supply/BAT*/` |
| Graphics cards | `sysctl dev.vgapci.*` | `/sys/bus/pci/devices/*/` (class `0x03xxxx`) |
| CPU clock | `sysctl dev.cpu.0.freq` | `/sys/devices/system/cpu/cpu0/cpufreq/` |

The GUI (egui), CPUID and `nvidia-smi` code is already portable. Contributions are welcome.

---

## Security

The app is designed to **only read** hardware state, even when run as root:

- **`/dev/cpuctl0` is opened read-only** (`O_RDONLY`). The FreeBSD kernel
  (`sys/dev/cpuctl/cpuctl.c`) rejects MSR writes and microcode updates with `EPERM` on a
  descriptor opened without write access.
- **Only the `CPUCTL_RDMSR` operation is used,** and only on a fixed list of MSRs: `0x606`, `0x611`, `0x614`, `0x619`, `0x639`, `0x641`.
- **The app never loads kernel modules.** If `cpuctl` is not loaded, it tells you how to load it and retries automatically.
- **Nothing goes through a shell.** Processes, battery, memory, SMBIOS and PCI data are read natively (sysctl, kenv, CPUID).
  The only exception is `nvidia-smi`, which runs from the fixed path `/usr/local/bin/nvidia-smi`, with fixed arguments
  and an empty environment.
- **The app never touches `/dev/mem`.** That is why per-module memory details (type, speed, slots) are not shown.

> **About option B:** members of the `rapl` group can read any MSR, including the energy counters.
> These counters can leak information through a power side channel
> ([CVE-2020-8694, "PLATYPUS"](https://platypusattack.com/)). On a single-user machine this is acceptable.

---

## Notes

- **"Est. watts" per app** is an estimate: the app's share of CPU × core (PP0) power.
  It does not include GPU, memory or uncore power.
- **DRAM on desktop boards:** many BIOSes (e.g. X79) leave the DRAM energy counter disabled.
  It stays at 0, and the app hides that card.
- **No battery or no iGPU:** the matching cards are not shown.

---

## Project layout

```
src/
├── main.rs     # egui app, tabs, sampling thread, chart
├── ui_kit.rs   # theme, cards, sparklines, metric tiles, app list
├── msr.rs      # read-only RAPL MSR access through cpuctl(4)
├── sys.rs      # sysctl helpers, battery, process list
└── hw.rs       # inventory: OS, CPUID, SMBIOS, memory, PCI/GPU, nvidia-smi
```

---

## Background

This project started as a `sh` script that read the RAPL MSRs with `cpucontrol` and listed
processes with `ps`. This version does the same natively in Rust, with a graphical interface and
more information.
