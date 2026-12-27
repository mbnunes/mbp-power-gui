mod hw;
mod os;
mod rapl;
mod ui_kit;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Stroke, Vec2};

const HISTORY_SECS: f64 = 180.0;
const TOP_APPS: usize = 20;
/// Samples kept per app for the trend sparkline.
const APP_HIST: usize = 60;

#[derive(Clone, Copy, Default)]
struct Sample {
    t: f64,
    pkg: Option<f64>,
    cpu: Option<f64>,
    gpu: Option<f64>,
    dram: Option<f64>,
    bat: Option<f64>,
    /// Sum of discrete NVIDIA GPU board power (nvidia-smi).
    dgpu: Option<f64>,
}

impl Sample {
    fn uncore(&self) -> Option<f64> {
        let rest = self.pkg? - self.cpu? - self.gpu.unwrap_or(0.0);
        Some(rest.max(0.0))
    }
}

/// One power domain: shown as a card and as a chart series.
struct Series {
    title: &'static str,
    short: &'static str,
    sub: &'static str,
    color: Color32,
    get: fn(&Sample) -> Option<f64>,
    /// Whether this machine exposes the domain at all.
    available: fn(&Shared) -> bool,
}

const SERIES: [Series; 7] = [
    Series {
        title: "Battery draw",
        short: "Battery",
        sub: "hw.acpi.battery.rate",
        color: Color32::from_rgb(0xC0, 0x5A, 0xE0),
        get: |s| s.bat,
        available: |s| s.battery.present,
    },
    Series {
        title: "CPU package (total)",
        short: "Package",
        sub: "MSR 0x611",
        color: Color32::from_rgb(0xF2, 0x8C, 0x28),
        get: |s| s.pkg,
        available: |s| s.domains.pkg,
    },
    Series {
        title: "CPU cores (PP0)",
        short: "Cores",
        sub: "MSR 0x639",
        color: Color32::from_rgb(0x3D, 0x8B, 0xFD),
        get: |s| s.cpu,
        available: |s| s.domains.pp0,
    },
    Series {
        title: "Integrated GPU (PP1)",
        short: "iGPU",
        sub: "MSR 0x641",
        color: Color32::from_rgb(0x2E, 0xB8, 0x72),
        get: |s| s.gpu,
        available: |s| s.domains.pp1,
    },
    Series {
        title: "Uncore / other",
        short: "Uncore",
        sub: "Package − cores − iGPU",
        color: Color32::from_rgb(0x9A, 0x9A, 0xA6),
        get: |s| s.uncore(),
        available: |s| s.domains.pkg && s.domains.pp0,
    },
    Series {
        title: "Memory (DRAM)",
        short: "DRAM",
        sub: "MSR 0x619 · not in package",
        color: Color32::from_rgb(0xE0, 0x4F, 0x6A),
        get: |s| s.dram,
        // Many desktop BIOSes (e.g. X79) leave the DRAM counter disabled at 0: hide it then.
        available: |s| s.domains.dram && s.history.iter().any(|x| x.dram.is_some_and(|w| w > 0.0)),
    },
    Series {
        title: "Graphics card",
        short: "GPU",
        sub: "nvidia-smi / amdgpu hwmon",
        color: Color32::from_rgb(0x76, 0xB9, 0x00),
        get: |s| s.dgpu,
        available: |s| s.history.iter().any(|x| x.dgpu.is_some()),
    },
];

struct AppRow {
    name: String,
    cpu_pct: f64,
    watts: f64,
}

#[derive(Default)]
struct Shared {
    latest: Option<Sample>,
    history: VecDeque<Sample>,
    battery: os::Battery,
    domains: rapl::Domains,
    apps: Vec<AppRow>,
    /// Sum of CPU% over all processes (denominator for "share of active load").
    active_total: f64,
    /// Per-command CPU% history, newest last, always APP_HIST long.
    app_hist: HashMap<String, VecDeque<f32>>,
    rapl_err: Option<String>,
    proc_err: Option<String>,
    /// Where the RAPL data comes from (shown next to the interval slider).
    rapl_label: Option<String>,
    tdp_w: Option<f64>,
    mem: Option<os::MemLive>,
    /// Live GPU telemetry, index-aligned with the inventory's GPU list.
    gpu_live: Vec<Option<os::GpuLive>>,
    cpu_mhz: Option<u64>,
}

fn sampler(shared: Arc<Mutex<Shared>>, interval_ms: Arc<AtomicU64>, ctx: egui::Context, gpus: Vec<os::PciGpu>) {
    let start = Instant::now();
    let mut rapl: Option<rapl::Rapl> = None;
    let mut procs_sampler = os::ProcSampler::new();
    let has_nvidia = hw::nvidia_available();
    loop {
        let interval = Duration::from_millis(interval_ms.load(Ordering::Relaxed));

        if rapl.is_none() {
            match rapl::Rapl::open() {
                Ok(r) => {
                    let mut s = shared.lock().unwrap();
                    s.rapl_label = Some(r.label.clone());
                    s.domains = r.domains;
                    s.tdp_w = r.tdp_w;
                    s.rapl_err = None;
                    rapl = Some(r);
                }
                Err(e) => shared.lock().unwrap().rapl_err = Some(e.to_string()),
            }
        }

        let e1 = rapl.as_ref().map(|r| (Instant::now(), r.sample()));
        thread::sleep(interval);
        let e2 = rapl.as_ref().map(|r| (Instant::now(), r.sample()));

        let mut smp = Sample { t: start.elapsed().as_secs_f64(), ..Default::default() };
        if let (Some(r), Some((t1, a)), Some((t2, b))) = (&rapl, e1, e2) {
            // Use the real elapsed time, not the nominal interval.
            let p = r.power(&a, &b, (t2 - t1).as_secs_f64());
            (smp.pkg, smp.cpu, smp.gpu, smp.dram) = (p.pkg, p.pp0, p.pp1, p.dram);
        }

        let bat = os::battery();
        smp.bat = bat.draw_w;

        let procs = procs_sampler.sample();
        let nv: HashMap<(u32, u32, u32), os::GpuLive> = if has_nvidia { hw::nvidia_live().into_iter().collect() } else { HashMap::new() };
        let gpu_live: Vec<Option<os::GpuLive>> = gpus
            .iter()
            .map(|g| {
                let extra = os::gpu_live_extra(g);
                match g.bdf.and_then(|b| nv.get(&b)) {
                    Some(n) => Some(n.clone().merge(extra)),
                    None => extra,
                }
            })
            .collect();
        // NVIDIA GPUs that PCI enumeration missed still count towards total GPU power.
        let unmatched = nv.iter().filter(|(b, _)| !gpus.iter().any(|g| g.bdf == Some(**b))).map(|(_, l)| l);
        let gpu_pw: Vec<f64> = gpu_live.iter().flatten().chain(unmatched).filter_map(|g| g.power_w).collect();
        smp.dgpu = (!gpu_pw.is_empty()).then(|| gpu_pw.iter().sum());
        let mem = os::mem_live();
        let cpu_mhz = os::cpu_cur_mhz();

        let mut s = shared.lock().unwrap();
        s.battery = bat;
        s.gpu_live = gpu_live;
        s.mem = mem;
        s.cpu_mhz = cpu_mhz;
        match procs {
            Ok(list) => {
                s.proc_err = None;
                let active: f64 = list.iter().map(|(_, c)| c).sum();
                s.active_total = active;
                // Trend history: every known command gets a sample this tick.
                let now: HashMap<&str, f64> = list.iter().map(|(n, c)| (n.as_str(), *c)).collect();
                for (name, h) in s.app_hist.iter_mut() {
                    h.push_back(now.get(name.as_str()).copied().unwrap_or(0.0) as f32);
                    h.pop_front();
                }
                for (name, c) in &list {
                    s.app_hist.entry(name.clone()).or_insert_with(|| {
                        let mut h: VecDeque<f32> = std::iter::repeat_n(0.0, APP_HIST - 1).collect();
                        h.push_back(*c as f32);
                        h
                    });
                }
                s.app_hist.retain(|_, h| h.iter().any(|&v| v > 0.0));
                let cpu_w = smp.cpu.unwrap_or(0.0);
                let mut rows: Vec<AppRow> = list
                    .into_iter()
                    .map(|(name, cpu_pct)| AppRow {
                        watts: if active > 0.0 { cpu_pct / active * cpu_w } else { 0.0 },
                        name,
                        cpu_pct,
                    })
                    .collect();
                rows.sort_by(|a, b| b.cpu_pct.total_cmp(&a.cpu_pct));
                rows.truncate(TOP_APPS);
                s.apps = rows;
            }
            Err(e) => s.proc_err = Some(e.to_string()),
        }
        s.latest = Some(smp);
        s.history.push_back(smp);
        while s.history.front().is_some_and(|f| smp.t - f.t > HISTORY_SECS) {
            s.history.pop_front();
        }
        drop(s);
        ctx.request_repaint();
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Power,
    Hardware,
}

/// Inventory collected once at startup.
struct Inventory {
    os: hw::OsInfo,
    cpu: hw::CpuInfo,
    board: os::Rows,
    bios: os::Rows,
    mem: os::Rows,
    gpus: Vec<hw::GpuStatic>,
}

struct PowerApp {
    shared: Arc<Mutex<Shared>>,
    interval_ms: Arc<AtomicU64>,
    inv: Inventory,
    tab: Tab,
    /// Per-series chart visibility (index into SERIES).
    show: [bool; SERIES.len()],
    /// How many rows of "Top active apps" to show.
    top_n: usize,
    ncpu: u32,
}

impl PowerApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        ui_kit::apply_theme(&cc.egui_ctx);
        let shared = Arc::new(Mutex::new(Shared::default()));
        let interval_ms = Arc::new(AtomicU64::new(1000));
        let (board, bios) = os::board_rows();
        let inv = Inventory {
            os: hw::os_info(),
            cpu: hw::cpu_info(),
            board,
            bios,
            mem: os::mem_static(),
            gpus: hw::gpus(),
        };
        {
            let (s, i, c) = (shared.clone(), interval_ms.clone(), cc.egui_ctx.clone());
            let gpus: Vec<os::PciGpu> = inv.gpus.iter().map(|g| g.dev.clone()).collect();
            thread::Builder::new().name("sampler".into()).spawn(move || sampler(s, i, c, gpus)).expect("spawn sampler");
        }
        Self {
            shared,
            interval_ms,
            inv,
            tab: Tab::Power,
            show: [true, true, true, true, false, true, true],
            top_n: 10,
            ncpu: os::cpu_topology().1,
        }
    }
}

fn fmt_w(v: Option<f64>) -> String {
    v.map_or_else(|| "—".into(), |w| format!("{w:.2} W"))
}

fn nice_ceil(v: f64) -> f64 {
    if v <= 0.0 {
        return 1.0;
    }
    let mag = 10f64.powf(v.log10().floor());
    let n = v / mag;
    let step = if n <= 1.0 { 1.0 } else if n <= 2.0 { 2.0 } else if n <= 5.0 { 5.0 } else { 10.0 };
    step * mag
}

/// `visible` = indices into SERIES that are available and toggled on.
fn chart(ui: &mut egui::Ui, hist: &VecDeque<Sample>, visible: &[usize]) {
    let size = Vec2::new(ui.available_width(), 220.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
    let p = ui.painter_at(rect);
    let vis = ui.visuals();
    p.rect_filled(rect, 6.0, vis.extreme_bg_color);

    let plot = Rect::from_min_max(rect.min + Vec2::new(44.0, 10.0), rect.max - Vec2::new(10.0, 22.0));
    // Newest sample is always pinned to the right edge.
    let t_end = hist.back().map_or(0.0, |s| s.t);
    let t_start = t_end - HISTORY_SECS;
    let ymax = nice_ceil(
        hist.iter().flat_map(|s| visible.iter().filter_map(move |&i| (SERIES[i].get)(s))).fold(0.0, f64::max) * 1.1,
    );

    let to_screen = |t: f64, w: f64| {
        Pos2::new(
            plot.left() + ((t - t_start) / HISTORY_SECS) as f32 * plot.width(),
            plot.bottom() - (w / ymax) as f32 * plot.height(),
        )
    };

    let grid = Stroke::new(1.0, vis.weak_text_color().gamma_multiply(0.25));
    let font = FontId::monospace(10.0);
    for i in 0..=4 {
        let w = ymax * f64::from(i) / 4.0;
        let y = to_screen(t_start, w).y;
        p.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], grid);
        let label = if ymax < 4.0 { format!("{w:.1}W") } else { format!("{w:.0}W") };
        p.text(Pos2::new(plot.left() - 6.0, y), Align2::RIGHT_CENTER, label, font.clone(), vis.weak_text_color());
    }
    for s in (0..=HISTORY_SECS as i32).step_by(30) {
        let x = to_screen(t_end - f64::from(s), 0.0).x;
        p.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], grid);
        p.text(Pos2::new(x, plot.bottom() + 4.0), Align2::CENTER_TOP, format!("-{s}s"), font.clone(), vis.weak_text_color());
    }

    for &i in visible {
        let ser = &SERIES[i];
        let stroke = Stroke::new(2.0, ser.color);
        // Break the line where data is missing.
        let mut seg: Vec<Pos2> = Vec::new();
        for s in hist {
            match (ser.get)(s) {
                Some(w) => seg.push(to_screen(s.t, w)),
                None if seg.len() > 1 => {
                    p.line(std::mem::take(&mut seg), stroke);
                }
                None => seg.clear(),
            }
        }
        if seg.len() > 1 {
            p.line(seg, stroke);
        }
    }

    // Hover crosshair with values.
    if let Some(pos) = resp.hover_pos().filter(|p| plot.contains(*p)) {
        let t = t_start + f64::from((pos.x - plot.left()) / plot.width()) * HISTORY_SECS;
        if let Some(s) = hist.iter().min_by(|a, b| (a.t - t).abs().total_cmp(&(b.t - t).abs())) {
            let x = to_screen(s.t, 0.0).x;
            p.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], Stroke::new(1.0, vis.text_color()));
            let lines: Vec<String> =
                visible.iter().map(|&i| format!("{:<8}{}", SERIES[i].short, fmt_w((SERIES[i].get)(s)))).collect();
            let txt = format!("{:.0}s ago\n{}", t_end - s.t, lines.join("\n"));
            let right = x > plot.center().x;
            let anchor = if right { Align2::RIGHT_TOP } else { Align2::LEFT_TOP };
            let off = if right { -8.0 } else { 8.0 };
            let galley = p.layout_no_wrap(txt, font.clone(), vis.text_color());
            let r = anchor.anchor_size(Pos2::new(x + off, plot.top() + 4.0), galley.size()).expand(4.0);
            p.rect_filled(r, 4.0, vis.window_fill.gamma_multiply(0.95));
            p.galley(r.min + Vec2::splat(4.0), galley, vis.text_color());
        }
    }
}

fn section(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style()).inner_margin(10.0).corner_radius(8.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).strong().size(15.0));
        ui.add_space(4.0);
        add(ui);
    });
    ui.add_space(6.0);
}

fn kv_grid(ui: &mut egui::Ui, id: &str, rows: &[(&str, String)]) {
    egui::Grid::new(id).num_columns(2).spacing([24.0, 4.0]).striped(true).show(ui, |ui| {
        for (k, v) in rows {
            ui.label(RichText::new(*k).weak());
            ui.label(RichText::new(v).monospace());
            ui.end_row();
        }
    });
}

fn opt(v: Option<f64>, unit: &str, prec: usize) -> String {
    v.map_or_else(|| "—".into(), |x| format!("{x:.prec$} {unit}"))
}

impl PowerApp {
    fn power_tab(&mut self, ui: &mut egui::Ui, s: &Shared) {
        let latest = s.latest.unwrap_or_default();
        let available: Vec<usize> = (0..SERIES.len()).filter(|&i| (SERIES[i].available)(s)).collect();

        if let Some(err) = &s.rapl_err {
            egui::Frame::new().fill(Color32::from_rgb(0x5a, 0x1d, 0x1d)).inner_margin(8.0).corner_radius(6.0).show(ui, |ui| {
                ui.colored_label(Color32::WHITE, format!("Unable to read the CPU energy counters (RAPL): {err}"));
                ui.colored_label(Color32::LIGHT_GRAY, rapl::HINT);
            });
            ui.add_space(6.0);
        }

        ui.horizontal(|ui| {
            ui.label(RichText::new("Sample interval").weak());
            let mut secs = self.interval_ms.load(Ordering::Relaxed) as f64 / 1000.0;
            if ui.add(egui::Slider::new(&mut secs, 0.25..=5.0).step_by(0.25).suffix(" s")).changed() {
                self.interval_ms.store((secs * 1000.0) as u64, Ordering::Relaxed);
            }
            if let Some(label) = &s.rapl_label {
                ui.label(RichText::new(label).small().weak());
            }
        });
        ui.add_space(4.0);

        // Top-aligned wrapping row (horizontal_wrapped centres items vertically, which
        // staggers the tiles downwards like a staircase).
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true), |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);
            for &i in &available {
                let ser = &SERIES[i];
                let spark: Vec<f32> =
                    s.history.iter().rev().take(APP_HIST).rev().map(|x| (ser.get)(x).unwrap_or(0.0) as f32).collect();
                if i == 0 {
                    let b = &s.battery;
                    let (val, unit, sub) = match b.draw_w {
                        Some(w) => (format!("{w:.2}"), "W", b.life_pct.map_or("discharging".into(), |l| format!("{l}% · discharging"))),
                        None => ("AC".into(), "power", b.life_pct.map_or("on AC".into(), |l| format!("{l}% · on AC"))),
                    };
                    ui_kit::metric_tile(ui, ser.title, &val, unit, &sub, ser.color, &spark);
                } else {
                    let val = (ser.get)(&latest).map_or("—".into(), |w| format!("{w:.2}"));
                    ui_kit::metric_tile(ui, ser.title, &val, "W", ser.sub, ser.color, &spark);
                }
            }
        });
        ui.add_space(10.0);

        ui_kit::card(
            ui,
            "Power history",
            Some("last 3 minutes · hover for values".into()),
            &mut self.show,
            |ui, show| {
                for &i in available.iter().rev() {
                    ui.checkbox(&mut show[i], RichText::new(SERIES[i].short).color(SERIES[i].color));
                }
            },
            |ui, show| {
                let visible: Vec<usize> = available.iter().copied().filter(|&i| show[i]).collect();
                chart(ui, &s.history, &visible);
            },
        );

        let n_active = s.apps.len();
        let machine_pct = s.active_total / (f64::from(self.ncpu.max(1)) * 100.0) * 100.0;
        let ncpu = self.ncpu;
        ui_kit::card(
            ui,
            "Top active apps",
            Some({
                let mut sub = format!("{:.0}% active CPU · {machine_pct:.1}% of {ncpu} threads", s.active_total);
                if let Some(w) = latest.cpu {
                    sub.push_str(&format!(" · cores {w:.1} W"));
                }
                sub
            }),
            &mut self.top_n,
            |ui, top_n| {
                for n in [20usize, 10, 5] {
                    ui.selectable_value(top_n, n, format!("Top {n}"));
                }
            },
            |ui, top_n| {
                if let Some(err) = &s.proc_err {
                    ui.colored_label(Color32::LIGHT_RED, format!("process list unavailable: {err}"));
                }
                let empty: [f32; 0] = [];
                let hist: Vec<Vec<f32>> = s
                    .apps
                    .iter()
                    .take(*top_n)
                    .map(|a| s.app_hist.get(&a.name).map(|h| h.iter().copied().collect()).unwrap_or_default())
                    .collect();
                let views: Vec<ui_kit::AppView<'_>> = s
                    .apps
                    .iter()
                    .take(*top_n)
                    .zip(&hist)
                    .map(|(a, h)| ui_kit::AppView {
                        name: &a.name,
                        cpu_pct: a.cpu_pct,
                        watts: latest.cpu.map(|_| a.watts),
                        hist: if h.is_empty() { &empty } else { h },
                    })
                    .collect();
                ui_kit::app_list(ui, &views, s.active_total, ncpu);
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!(
                        "Showing {} of {n_active} busiest commands. Power = share of active CPU × core (PP0) power; a rough estimate.",
                        views.len()
                    ))
                    .small()
                    .weak(),
                );
            },
        );
    }

    fn hardware_tab(&self, ui: &mut egui::Ui, s: &Shared) {
        let inv = &self.inv;
        let gib = |b: u64| b as f64 / (1u64 << 30) as f64;

        section(ui, "Processor", |ui| {
            let mut rows: Vec<(&str, String)> = inv.cpu.rows.clone();
            rows.push((
                "Current clock",
                match (s.cpu_mhz, inv.cpu.max_mhz) {
                    (Some(c), Some(m)) => format!("{c} MHz (max {m})"),
                    (Some(c), None) => format!("{c} MHz"),
                    _ => "—".into(),
                },
            ));
            rows.push(("TDP / power limit", s.tdp_w.map_or("— (needs RAPL access)".into(), |w| format!("{w:.0} W"))));
            kv_grid(ui, "cpu", &rows);
            ui.add_space(6.0);
            ui.label(RichText::new("Instructions").weak());
            ui.horizontal_wrapped(|ui| {
                for f in &inv.cpu.features {
                    egui::Frame::new()
                        .fill(ui.visuals().faint_bg_color)
                        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                        .corner_radius(4.0)
                        .inner_margin(egui::Margin::symmetric(6, 2))
                        .show(ui, |ui| ui.label(RichText::new(*f).monospace().small()));
                }
            });
            if !inv.cpu.caches.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new("Caches").weak());
                egui::Grid::new("caches").num_columns(3).spacing([24.0, 4.0]).striped(true).show(ui, |ui| {
                    for c in &inv.cpu.caches {
                        ui.label(RichText::new(&c.label).weak());
                        let size = if c.size_kb >= 1024 { format!("{} MB", c.size_kb / 1024) } else { format!("{} KB", c.size_kb) };
                        ui.label(RichText::new(format!("{} × {size}", c.instances)).monospace());
                        ui.label(RichText::new(format!("{}-way", c.ways)).monospace());
                        ui.end_row();
                    }
                });
            }
        });

        ui.columns(2, |cols| {
            section(&mut cols[0], "Mainboard", |ui| kv_grid(ui, "board", &inv.board));
            section(&mut cols[1], "BIOS", |ui| kv_grid(ui, "bios", &inv.bios));
        });

        section(ui, "Memory", |ui| {
            let mut rows = inv.mem.clone();
            if let Some(m) = &s.mem {
                let used: u64 = m.segments.iter().filter(|g| g.used).map(|g| g.bytes).sum();
                let used_names: Vec<&str> = m.segments.iter().filter(|g| g.used).map(|g| g.name).collect();
                rows.push(("In use", format!("{:.1} GiB ({})", gib(used), used_names.join(" + ").to_lowercase())));
                for g in m.segments.iter().filter(|g| !g.used) {
                    rows.push(("Cache", format!("{:.1} GiB ({})", gib(g.bytes), g.name.to_lowercase())));
                }
                rows.push(("Free", format!("{:.1} GiB", gib(m.free))));
                kv_grid(ui, "mem", &rows);
                ui.add_space(6.0);
                // Stacked usage bar.
                const PALETTE: [Color32; 4] = [
                    Color32::from_rgb(0xE0, 0x4F, 0x6A),
                    Color32::from_rgb(0x3D, 0x8B, 0xFD),
                    Color32::from_rgb(0xF2, 0x8C, 0x28),
                    Color32::from_rgb(0x9A, 0x9A, 0xA6),
                ];
                let color = |i: usize, used: bool| if used { PALETTE[i % 3] } else { PALETTE[3] };
                let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 14.0), egui::Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
                let mut x = rect.left();
                for (i, g) in m.segments.iter().enumerate() {
                    let w = (g.bytes as f32 / m.total.max(1) as f32) * rect.width();
                    p.rect_filled(Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(w, rect.height())), 0.0, color(i, g.used));
                    x += w;
                }
                ui.horizontal(|ui| {
                    for (i, g) in m.segments.iter().enumerate() {
                        ui.label(RichText::new(format!("■ {} {:.1} GiB", g.name, gib(g.bytes))).small().color(color(i, g.used)));
                    }
                });
            } else {
                kv_grid(ui, "mem", &rows);
            }
            ui.label(
                RichText::new("Per-module details (type, speed, slots) need root access to the raw SMBIOS tables, which this program does not read.")
                    .small()
                    .weak(),
            );
        });

        if inv.gpus.is_empty() {
            section(ui, "Graphics", |ui| {
                ui.label("No VGA-class PCI device found.");
            });
        }
        for (i, g) in inv.gpus.iter().enumerate() {
            section(ui, &format!("Graphics #{i}"), |ui| {
                let mut rows = g.rows.clone();
                if let Some(Some(n)) = s.gpu_live.get(i) {
                    rows.push(("Memory", match (n.mem_used_mib, n.mem_total_mib) {
                        (Some(u), Some(t)) => format!("{u:.0} / {t:.0} MiB used"),
                        (_, t) => opt(t, "MiB", 0),
                    }));
                    rows.push(("GPU clock", format!("{} (max {})", opt(n.clk_gr, "MHz", 0), opt(n.clk_gr_max, "MHz", 0))));
                    rows.push(("Memory clock", format!("{} (max {})", opt(n.clk_mem, "MHz", 0), opt(n.clk_mem_max, "MHz", 0))));
                    rows.push(("Temperature", opt(n.temp_c, "°C", 0)));
                    rows.push(("Utilization", opt(n.util_pct, "%", 0)));
                    rows.push(("Power", format!("{} (limit {})", opt(n.power_w, "W", 1), opt(n.power_limit_w, "W", 0))));
                    rows.push(("Fan", opt(n.fan_pct, "%", 0)));
                    rows.push(("PCIe link", match (n.pcie_gen, n.pcie_width) {
                        (Some(g), Some(w)) => format!("Gen {g:.0} x{w:.0}"),
                        _ => "—".into(),
                    }));
                }
                kv_grid(ui, &format!("gpu{i}"), &rows);
            });
        }
    }
}

impl eframe::App for PowerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let shared = self.shared.clone();
        let s = shared.lock().unwrap();

        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading(RichText::new(&self.inv.os.pretty).strong());
                ui.label(RichText::new(&self.inv.os.kernel).weak());
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Power, RichText::new("⚡ Power").size(14.0));
                ui.selectable_value(&mut self.tab, Tab::Hardware, RichText::new("🖥 Hardware").size(14.0));
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| match self.tab {
                Tab::Power => self.power_tab(ui, &s),
                Tab::Hardware => self.hardware_tab(ui, &s),
            });
        });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("System Monitor")
            .with_inner_size([900.0, 720.0])
            .with_min_inner_size([640.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native("mbp-power-gui", options, Box::new(|cc| Ok(Box::new(PowerApp::new(cc)))))
}
