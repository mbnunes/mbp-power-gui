//! Small visual building blocks: theme, cards, sparklines, metric tiles and
//! the "Top active apps" list.

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, TextFormat, Vec2,
    ecolor::Hsva, epaint::Mesh, text::LayoutJob,
};

// ---------------------------------------------------------------- theme

pub fn apply_theme(ctx: &egui::Context) {
    ctx.all_styles_mut(|st| {
        st.spacing.item_spacing = Vec2::new(8.0, 6.0);
        st.spacing.button_padding = Vec2::new(10.0, 5.0);
        let w = &mut st.visuals.widgets;
        for v in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            v.corner_radius = CornerRadius::same(6);
        }
    });
}

pub const GREEN: Color32 = Color32::from_rgb(0x2E, 0xB8, 0x72);
pub const AMBER: Color32 = Color32::from_rgb(0xF2, 0xB1, 0x28);
pub const RED: Color32 = Color32::from_rgb(0xE5, 0x48, 0x4D);

/// Load colour: 0 = idle (green), 0.5 = amber, 1 = one full core or more (red).
pub fn heat(load: f32) -> Color32 {
    let t = load.clamp(0.0, 1.0);
    if t < 0.5 { GREEN.lerp_to_gamma(AMBER, t * 2.0) } else { AMBER.lerp_to_gamma(RED, (t - 0.5) * 2.0) }
}

/// Stable, pleasant colour derived from a name (FNV-1a hash → hue).
pub fn name_color(name: &str) -> Color32 {
    let h = name.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    // Golden-ratio hue stepping spreads similar hashes far apart on the wheel.
    let hue = (f64::from(h >> 8) * 0.618_033_988_75).fract() as f32;
    Hsva::new(hue, 0.55, 0.72, 1.0).into()
}

// ---------------------------------------------------------------- containers

pub fn card_frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(10.0)
        .inner_margin(14.0)
}

/// Card with a title row (left) and optional right-aligned controls.
/// `state` is handed to both closures so header controls can mutate what the body reads.
pub fn card<S: ?Sized>(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: Option<String>,
    state: &mut S,
    right: impl FnOnce(&mut egui::Ui, &mut S),
    body: impl FnOnce(&mut egui::Ui, &mut S),
) {
    card_frame(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(title).strong().size(15.0));
                if let Some(s) = subtitle {
                    ui.label(egui::RichText::new(s).small().weak());
                }
            });
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| right(ui, state));
        });
        ui.add_space(8.0);
        body(ui, state);
    });
    ui.add_space(10.0);
}

// ---------------------------------------------------------------- sparkline

/// Line + soft gradient area. `max` sets the vertical scale.
pub fn sparkline(p: &egui::Painter, rect: Rect, vals: &[f32], max: f32, color: Color32) {
    if vals.len() < 2 {
        return;
    }
    let max = max.max(1e-3);
    let n = (vals.len() - 1) as f32;
    let pts: Vec<Pos2> = vals
        .iter()
        .enumerate()
        .map(|(i, v)| Pos2::new(rect.left() + rect.width() * i as f32 / n, rect.bottom() - (v / max).clamp(0.0, 1.0) * rect.height()))
        .collect();
    let mut mesh = Mesh::default();
    let (top, bottom) = (color.gamma_multiply(0.30), Color32::TRANSPARENT);
    for (i, pt) in pts.iter().enumerate() {
        mesh.colored_vertex(*pt, top);
        mesh.colored_vertex(Pos2::new(pt.x, rect.bottom()), bottom);
        if i > 0 {
            let k = i as u32 * 2;
            mesh.add_triangle(k - 2, k - 1, k);
            mesh.add_triangle(k - 1, k + 1, k);
        }
    }
    p.add(mesh);
    p.line(pts, Stroke::new(1.5, color));
}

// ---------------------------------------------------------------- metric tile

const TILE_W: f32 = 172.0;
const TILE_H: f32 = 100.0;

pub fn metric_tile(ui: &mut egui::Ui, title: &str, value: &str, unit: &str, sub: &str, color: Color32, spark: &[f32]) {
    // Reserve the tile's full outer size up front so a wrapping layout knows its size
    // before drawing and can move it to the next line when it does not fit.
    // Outer = content + inner margin (16 + 12, 10 + 10) + 1 px stroke on each side.
    let outer = Vec2::new(TILE_W + 28.0 + 2.0, TILE_H + 20.0 + 2.0);
    ui.allocate_ui(outer, |ui| metric_tile_inner(ui, title, value, unit, sub, color, spark));
}

fn metric_tile_inner(ui: &mut egui::Ui, title: &str, value: &str, unit: &str, sub: &str, color: Color32, spark: &[f32]) {
    let resp = card_frame(ui).inner_margin(egui::Margin { left: 16, right: 12, top: 10, bottom: 10 }).show(ui, |ui| {
        // Fixed size + top-down layout: inside a horizontal_wrapped row the frame would
        // otherwise stretch to the row height, making each tile taller than the last.
        ui.set_width(TILE_W);
        ui.set_height(TILE_H);
        ui.with_layout(egui::Layout::top_down(Align::Min), |ui| {
        ui.label(egui::RichText::new(title.to_uppercase()).size(10.5).weak().strong());
        let mut job = LayoutJob::default();
        let strong = ui.visuals().strong_text_color();
        job.append(value, 0.0, TextFormat { font_id: FontId::proportional(26.0), color: strong, ..Default::default() });
        job.append(
            unit,
            4.0,
            TextFormat { font_id: FontId::proportional(13.0), color: ui.visuals().weak_text_color(), valign: Align::BOTTOM, ..Default::default() },
        );
        ui.label(job);
        let (r, _) = ui.allocate_exact_size(Vec2::new(TILE_W, 24.0), Sense::hover());
        let max = spark.iter().copied().fold(0.0, f32::max) * 1.15;
        sparkline(ui.painter(), r, spark, max, color);
        ui.label(egui::RichText::new(sub).size(10.5).weak());
        });
    });
    // Accent stripe on the left edge.
    let r = resp.response.rect;
    ui.painter().rect_filled(
        Rect::from_min_max(Pos2::new(r.left() + 5.0, r.top() + 12.0), Pos2::new(r.left() + 8.0, r.bottom() - 12.0)),
        2.0,
        color,
    );
}

// ---------------------------------------------------------------- top apps

pub struct AppView<'a> {
    pub name: &'a str,
    pub cpu_pct: f64,
    /// None when core power (RAPL) is unavailable.
    pub watts: Option<f64>,
    pub hist: &'a [f32],
}

struct Cols {
    rank: f32,
    avatar: f32,
    name: f32,
    trend: (f32, f32),
    cpu_r: f32,
    bar: (f32, f32),
    watt_r: f32,
}

fn cols(rect: Rect) -> Cols {
    const GAP: f32 = 14.0;
    let fixed = 26.0 + 34.0 + 110.0 + 64.0 + 76.0 + GAP * 5.0 + 16.0;
    let flex = (rect.width() - fixed).max(200.0);
    let name_w = (flex * 0.40).clamp(150.0, 230.0);
    let bar_w = flex - name_w;
    let mut x = rect.left() + 8.0;
    let rank = x;
    x += 26.0;
    let avatar = x;
    x += 34.0;
    let name = x;
    x += name_w + GAP;
    let trend = (x, x + 110.0);
    x += 110.0 + GAP;
    let cpu_r = x + 64.0;
    x += 64.0 + GAP;
    let bar = (x, x + bar_w);
    x += bar_w + GAP;
    Cols { rank, avatar, name, trend, cpu_r, bar, watt_r: x + 76.0 }
}

pub fn app_list(ui: &mut egui::Ui, apps: &[AppView<'_>], total_active: f64, ncpu: u32) {
    let v = ui.visuals().clone();
    let weak = v.weak_text_color();
    let strong = v.strong_text_color();
    let width = ui.available_width();

    // Column header.
    let (hr, _) = ui.allocate_exact_size(Vec2::new(width, 18.0), Sense::hover());
    let c = cols(hr);
    let hf = FontId::proportional(10.5);
    let p = ui.painter();
    let y = hr.center().y;
    p.text(Pos2::new(c.rank, y), Align2::LEFT_CENTER, "#", hf.clone(), weak);
    p.text(Pos2::new(c.name, y), Align2::LEFT_CENTER, "APP", hf.clone(), weak);
    p.text(Pos2::new(c.trend.0, y), Align2::LEFT_CENTER, "TREND · 60 s", hf.clone(), weak);
    p.text(Pos2::new(c.cpu_r, y), Align2::RIGHT_CENTER, "CPU", hf.clone(), weak);
    p.text(Pos2::new(c.bar.0, y), Align2::LEFT_CENTER, "RELATIVE LOAD", hf.clone(), weak);
    p.text(Pos2::new(c.watt_r, y), Align2::RIGHT_CENTER, "POWER", hf, weak);
    p.line_segment([hr.left_bottom() + Vec2::new(0.0, 3.0), hr.right_bottom() + Vec2::new(0.0, 3.0)], v.widgets.noninteractive.bg_stroke);
    ui.add_space(6.0);

    if apps.is_empty() {
        let (r, _) = ui.allocate_exact_size(Vec2::new(width, 60.0), Sense::hover());
        ui.painter().text(r.center(), Align2::CENTER_CENTER, "Waiting for the first sample…", FontId::proportional(13.0), weak);
        return;
    }

    let top = apps[0].cpu_pct.max(1.0);
    let machine = f64::from(ncpu.max(1)) * 100.0;
    for (i, a) in apps.iter().enumerate() {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 42.0), Sense::hover());
        let c = cols(rect);
        let p = ui.painter();
        let cy = rect.center().y;
        let load = (a.cpu_pct / 100.0) as f32;
        let hc = heat(load);

        if resp.hovered() {
            p.rect_filled(rect, 8.0, v.widgets.hovered.weak_bg_fill);
        } else if i % 2 == 1 {
            p.rect_filled(rect, 8.0, v.faint_bg_color);
        }

        // Rank.
        p.text(Pos2::new(c.rank, cy), Align2::LEFT_CENTER, format!("{}", i + 1), FontId::monospace(12.0), weak);

        // Avatar: rounded square with the initial.
        let nc = name_color(a.name);
        let av = Rect::from_center_size(Pos2::new(c.avatar + 13.0, cy), Vec2::splat(26.0));
        p.rect_filled(av, 7.0, nc.gamma_multiply(0.85));
        let initial = a.name.chars().find(|ch| ch.is_alphanumeric()).map_or('?', |ch| ch.to_ascii_uppercase());
        p.text(av.center(), Align2::CENTER_CENTER, initial, FontId::proportional(13.0), Color32::WHITE);

        // Name + share of active load.
        let share = if total_active > 0.0 { a.cpu_pct / total_active * 100.0 } else { 0.0 };
        p.text(Pos2::new(c.name, cy - 7.0), Align2::LEFT_CENTER, a.name, FontId::proportional(14.0), strong);
        p.text(Pos2::new(c.name, cy + 9.0), Align2::LEFT_CENTER, format!("{share:.0}% of active load"), FontId::proportional(11.0), weak);

        // 60 s sparkline (scale at least 25 % so idle noise stays flat).
        let peak = a.hist.iter().copied().fold(0.0, f32::max);
        let tr = Rect::from_min_max(Pos2::new(c.trend.0, cy - 12.0), Pos2::new(c.trend.1, cy + 12.0));
        sparkline(p, tr, a.hist, peak.max(25.0) * 1.1, hc);

        // CPU % (load colour).
        p.text(Pos2::new(c.cpu_r, cy), Align2::RIGHT_CENTER, format!("{:.1}%", a.cpu_pct), FontId::monospace(14.0), hc);

        // Relative bar (animated) + share of whole machine.
        let target = (a.cpu_pct / top) as f32;
        let frac = ui.ctx().animate_value_with_time(egui::Id::unique(("app-bar", a.name)), target, 0.35);
        let track = Rect::from_min_max(Pos2::new(c.bar.0, cy - 9.0), Pos2::new(c.bar.1, cy - 1.0));
        let track_col = if v.dark_mode { Color32::from_white_alpha(14) } else { Color32::from_black_alpha(18) };
        p.rect_filled(track, 4.0, track_col);
        let fill = Rect::from_min_size(track.min, Vec2::new((track.width() * frac).max(4.0), track.height()));
        p.rect_filled(fill, 4.0, hc);
        p.text(
            Pos2::new(c.bar.0, cy + 9.0),
            Align2::LEFT_CENTER,
            format!("{:.1}% of {ncpu} threads", a.cpu_pct / machine * 100.0),
            FontId::proportional(10.5),
            weak,
        );

        // Power: value + dim unit, right aligned.
        match a.watts {
            Some(w) => {
                let ur = p.text(Pos2::new(c.watt_r, cy), Align2::RIGHT_CENTER, " W", FontId::proportional(12.0), weak);
                p.text(Pos2::new(ur.left(), cy), Align2::RIGHT_CENTER, format!("{w:.2}"), FontId::monospace(14.0), strong);
            }
            None => {
                p.text(Pos2::new(c.watt_r, cy), Align2::RIGHT_CENTER, "—", FontId::monospace(14.0), weak);
            }
        }

        let avg = if a.hist.is_empty() { 0.0 } else { a.hist.iter().sum::<f32>() / a.hist.len() as f32 };
        resp.on_hover_ui(|ui| {
            ui.label(egui::RichText::new(a.name).strong());
            egui::Grid::new(("tip", a.name)).num_columns(2).spacing([16.0, 2.0]).show(ui, |ui| {
                for (k, val) in [
                    ("CPU now", format!("{:.1}%", a.cpu_pct)),
                    ("Average 60 s", format!("{avg:.1}%")),
                    ("Peak 60 s", format!("{peak:.1}%")),
                    ("Share of active load", format!("{share:.1}%")),
                    ("Est. core power", a.watts.map_or("— (needs cpuctl)".into(), |w| format!("{w:.2} W"))),
                ] {
                    ui.label(egui::RichText::new(k).weak());
                    ui.label(egui::RichText::new(val).monospace());
                    ui.end_row();
                }
            });
        });
    }
}
