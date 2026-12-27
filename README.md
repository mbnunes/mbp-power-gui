# mbp-power-gui

> Software created at the request of the author of the original script: **Ross Lozynskyy** (Telegram).

A real-time power monitor and hardware inventory for **FreeBSD** (and derivatives such as
**GhostBSD**) and **Linux**, written in **Rust** with **[egui](https://github.com/emilk/egui)**.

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

- **Per-component power**, read directly from the RAPL energy counters (Intel, and AMD Zen on Linux):
  - CPU package (total)
  - Cores (PP0)
  - Integrated GPU (PP1), on CPUs that have one
  - Uncore / rest of the chip (package − cores − iGPU)
  - DRAM, on server CPUs when the BIOS enables the counter
- **Graphics card power**: NVIDIA through `nvidia-smi`; AMD (`amdgpu`) through hwmon on Linux.
- **Battery**: discharge rate and charge level (%), on laptops.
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
| **Graphics** | Name, vendor, PCI IDs, location, VBIOS, driver. NVIDIA cards (and AMD cards on Linux) also show live VRAM, clocks, temperature, utilization, power, fan and PCIe link |

The header shows the operating system and its version (e.g. *GhostBSD 26.3.R15.1p8 · FreeBSD 15.1-RELEASE-p8*
or *Ubuntu 24.04.1 LTS · Linux 6.8.0*).

---

## Requirements

| | |
|---|---|
| **OS** | FreeBSD 13 or newer (tested on FreeBSD 15.1 / GhostBSD 26.3), or Linux 5.x / 6.x |
| **Architecture** | amd64 / x86_64 |
| **CPU** | For power readings: Intel with RAPL (Sandy Bridge, 2011, or newer). On Linux, AMD Zen as well. The other tabs work on any x86_64 CPU |
| **Rust** | 1.95 or newer (required by eframe 0.38) |
| **Display** | X11 or Wayland with OpenGL |
| **Optional** | NVIDIA driver + `nvidia-smi`, for NVIDIA GPU data |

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
git clone https://github.com/mbnunes/mbp-power-gui.git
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

## Building on Linux

### 1. Install Rust

Use [rustup](https://rustup.rs) (distribution packages are often older than 1.95):

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

### 2. Install dependencies

**Debian / Ubuntu / Mint / Pop!_OS**

```sh
sudo apt install build-essential pkg-config libx11-dev libxcursor-dev libxrandr-dev libxi-dev \
                 libxkbcommon-dev libgl1-mesa-dev libegl1-mesa-dev libwayland-dev
```

**Fedora / RHEL / Rocky / Alma**

```sh
sudo dnf install gcc pkgconf-pkg-config libX11-devel libXcursor-devel libXrandr-devel libXi-devel \
                 libxkbcommon-devel mesa-libGL-devel mesa-libEGL-devel wayland-devel
```

**Arch / Manjaro / EndeavourOS**

```sh
sudo pacman -S --needed base-devel libx11 libxcursor libxrandr libxi libxkbcommon mesa wayland
```

**openSUSE**

```sh
sudo zypper install gcc pkg-config libX11-devel libXcursor-devel libXrandr-devel libXi-devel \
                    libxkbcommon-devel Mesa-libGL-devel Mesa-libEGL-devel wayland-devel
```

### 3. Clone and build

```sh
git clone https://github.com/mbnunes/mbp-power-gui.git
cd mbp-power-gui
cargo build --release
```

### 4. Run

The Hardware tab and the Top apps list work as a regular user:

```sh
./target/release/mbp-power-gui
```

CPU power readings come from `/sys/class/powercap/intel-rapl:*` (this also covers AMD Zen CPUs).
The RAPL driver is normally loaded automatically. If it is not:

```sh
sudo modprobe intel_rapl_msr
```

Since Linux 5.10 the `energy_uj` files are readable by root only. Pick **one** of these options:

**A) Run as root (simplest)**

```sh
sudo -E ./target/release/mbp-power-gui
```

**B) Grant read-only access to a group (recommended: the GUI does not run as root)**

```sh
sudo groupadd rapl
sudo usermod -aG rapl $USER
```

Create `/etc/tmpfiles.d/rapl.conf`:

```
z /sys/class/powercap/intel-rapl:*/energy_uj   0440 root rapl - -
z /sys/class/powercap/intel-rapl:*:*/energy_uj 0440 root rapl - -
```

Apply it now (it is also applied on every boot), then log out and back in:

```sh
sudo systemd-tmpfiles --create /etc/tmpfiles.d/rapl.conf
```

---

## How it reads the hardware

| Data | FreeBSD | Linux |
|---|---|---|
| CPU energy (RAPL) | `/dev/cpuctl0`, `CPUCTL_RDMSR` ioctl | `/sys/class/powercap/intel-rapl:*/energy_uj` |
| Processes and CPU% | `sysctl kern.proc` (`kinfo_proc`) | `/proc/[pid]/stat` (utime + stime deltas) |
| Mainboard / BIOS | `kenv smbios.*` | `/sys/class/dmi/id/*` |
| Memory | `sysctl vm.stats.vm.*` | `/proc/meminfo`, `/sys/devices/system/memory` |
| Battery | `sysctl hw.acpi.battery.*` | `/sys/class/power_supply/*` |
| Graphics cards | `sysctl dev.vgapci.*` | `/sys/bus/pci/devices/*` (class `0x03xxxx`) |
| GPU telemetry | `nvidia-smi` | `nvidia-smi`, `amdgpu` sysfs + hwmon |
| CPU clock | `sysctl dev.cpu.0.freq` | `/sys/devices/system/cpu/cpu0/cpufreq/` |
| CPU model, caches, instructions | CPUID instruction | CPUID instruction |

---

## Security

The app is designed to **only read** hardware state, even when run as root:

- **On Linux, every data source is a file under `/proc` or `/sys` that is only read.**
- **On FreeBSD, `/dev/cpuctl0` is opened read-only** (`O_RDONLY`). The FreeBSD kernel
  (`sys/dev/cpuctl/cpuctl.c`) rejects MSR writes and microcode updates with `EPERM` on a
  descriptor opened without write access.
- **On FreeBSD, only the `CPUCTL_RDMSR` operation is used,** and only on a fixed list of MSRs: `0x606`, `0x611`, `0x614`, `0x619`, `0x639`, `0x641`.
- **The app never loads kernel modules.** If `cpuctl` is not loaded, it tells you how to load it and retries automatically.
- **Nothing goes through a shell.** Processes, battery, memory, SMBIOS and PCI data are read natively
  (sysctl, kenv, procfs, sysfs, CPUID). The only exception is `nvidia-smi`, which runs from a fixed path
  (`/usr/bin/nvidia-smi` or `/usr/local/bin/nvidia-smi`), with fixed arguments and an empty environment.
- **The app never touches `/dev/mem`** or the SMBIOS structure table (on Linux it reads only the small
  entry point, to show the SMBIOS version). That is why per-module memory details (type, speed, slots)
  are not shown.

> **About option B:** on FreeBSD, members of the `rapl` group can read any MSR; on Linux, the energy counters.
> These counters can leak information through a power side channel
> ([CVE-2020-8694, "PLATYPUS"](https://platypusattack.com/)). On a single-user machine this is acceptable.

---

## Notes

- **"Est. watts" per app** is an estimate: the app's share of CPU × core (PP0) power.
  It does not include GPU, memory or uncore power.
- **DRAM on desktop boards:** many BIOSes (e.g. X79) leave the DRAM energy counter disabled.
  It stays at 0, and the app hides that card.
- **Multi-socket systems:** on Linux, all packages are summed. On FreeBSD, only the first socket (`/dev/cpuctl0`) is read.
- **AMD APUs on Linux:** the `amdgpu` power reading of an integrated GPU covers the whole SoC, so it
  overlaps with the CPU package value.
- **No battery or no iGPU:** the matching cards are not shown.

---

## Project layout

```
src/
├── main.rs          # egui app, tabs, sampling thread, chart
├── ui_kit.rs        # theme, cards, sparklines, metric tiles, app list
├── hw.rs            # portable inventory: OS, CPUID, PCI names, nvidia-smi
├── rapl/
│   ├── mod.rs       # platform-neutral energy counter API
│   ├── freebsd.rs   # read-only MSR access through cpuctl(4)
│   └── linux.rs     # powercap sysfs
└── os/
    ├── mod.rs       # shared types (battery, memory, GPU)
    ├── freebsd.rs   # sysctl, kenv, kern.proc
    └── linux.rs     # procfs, sysfs
```

Run the tests with `cargo test`. The Linux backend has fixture tests that recreate `/proc` and `/sys`
layouts (dual-socket Intel RAPL, AMD Zen, NVIDIA/AMD/Intel GPUs, batteries), so they also run on machines
that do not have that hardware.

---

## Background

This project started as a `sh` script that read the RAPL MSRs with `cpucontrol` and listed
processes with `ps`. This version does the same natively in Rust, with a graphical interface and
more information.
