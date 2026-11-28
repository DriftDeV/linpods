// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! The tray icon (TrayApp.cs, TrayMenu.cs) and its battery glyph (TrayIconRenderer.cs): track ring, battery arc from
//! 12 o'clock clockwise with round caps, the device glyph (or a bolt while charging), the mic dot cut out with a gap.
//! Drawn here with signed distance fields from the 32 px rendition's geometry. Linux trays (StatusNotifierItem via
//! libappindicator) report no clicks on the icon itself: the menu is the way in.

use std::sync::Mutex;

use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Manager, Wry};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    ToggleStartup,
    Quit,
}

/// The menu's texts, from the page's labels tray.open, tray.startup, tray.quit.
pub struct Labels<'a> {
    pub open: &'a str,
    pub startup: &'a str,
    pub quit: &'a str,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Device {
    #[default]
    Buds,
    Case,
    Max,
}

/// Everything the icon depends on (TrayGlyph); it is redrawn only when this changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Glyph {
    /// Colours for a light panel (dark ink) instead of a dark one.
    pub light_panel: bool,
    pub connected: bool,
    pub device: Device,
    /// Battery 0-100, None while not reported (track only).
    pub level: Option<u8>,
    pub charging: bool,
    pub mic: bool,
}

struct Tray {
    icon: TrayIcon,
    open: MenuItem<Wry>,
    startup: CheckMenuItem<Wry>,
    quit: MenuItem<Wry>,
    glyph: Mutex<Glyph>,
}

/// Icon size in pixels; the panel scales it down.
const SIZE: u32 = 64;

/// Adds the tray icon (disconnected glyph) with the menu Open / Start at login (checked from autostart) / Quit.
pub fn setup(
    app: &AppHandle,
    labels: &Labels,
    on: impl Fn(TrayAction) + Send + Sync + 'static,
) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", labels.open, true, None::<&str>)?;
    let startup = CheckMenuItem::with_id(
        app,
        "startup",
        labels.startup,
        true,
        super::autostart::is_enabled(),
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", labels.quit, true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &startup, &quit])?;
    let icon = TrayIconBuilder::with_id("linpods")
        .icon(render(&Glyph::default(), SIZE))
        .menu(&menu)
        .on_menu_event(move |_, event| match event.id().as_ref() {
            "open" => on(TrayAction::Open),
            "startup" => on(TrayAction::ToggleStartup),
            "quit" => on(TrayAction::Quit),
            _ => {}
        })
        .build(app)?;
    app.manage(Tray {
        icon,
        open,
        startup,
        quit,
        glyph: Mutex::new(Glyph::default()),
    });
    Ok(())
}

pub fn set_glyph(app: &AppHandle, glyph: Glyph) -> tauri::Result<()> {
    let Some(tray) = app.try_state::<Tray>() else {
        return Ok(());
    };
    let mut last = tray.glyph.lock().unwrap_or_else(|e| e.into_inner());
    if *last == glyph {
        return Ok(());
    }
    *last = glyph;
    tray.icon.set_icon(Some(render(&glyph, SIZE)))
}

/// The check mark of Start at login (the menu toggles it on click; set it back from `autostart::is_enabled`).
pub fn set_startup(app: &AppHandle, enabled: bool) -> tauri::Result<()> {
    match app.try_state::<Tray>() {
        Some(tray) => tray.startup.set_checked(enabled),
        None => Ok(()),
    }
}

pub fn set_labels(app: &AppHandle, labels: &Labels) -> tauri::Result<()> {
    let Some(tray) = app.try_state::<Tray>() else {
        return Ok(());
    };
    tray.open.set_text(labels.open)?;
    tray.startup.set_text(labels.startup)?;
    tray.quit.set_text(labels.quit)
}

// ---- Renderer ----

type Rgba = [f32; 4];

/// The 32 px rendition of TrayIconRenderer.Renditions, in its own units (centre C, ring radius R, stroke W).
mod g {
    pub const C: f32 = 16.0;
    pub const R: f32 = 13.75;
    pub const W: f32 = 2.5;
    pub const GAP: f32 = 1.5;
    pub const DOT: (f32, f32, f32) = (26.75, 5.25, 4.0);
    pub const HEAD_Y: f32 = 11.5;
    pub const HEAD_R: f32 = 3.5;
    pub const HEAD_X: [f32; 2] = [11.5, 20.5];
    pub const STEM_W: f32 = 2.25;
    pub const STEM_X: [f32; 2] = [12.5, 17.25];
    pub const STEM_BOTTOM: f32 = 23.5;
    pub const CASE: (f32, f32, f32, f32, f32) = (8.0, 9.0, 16.0, 14.0, 4.25);
    pub const SEAM: (f32, f32) = (12.5, 1.5);
    pub const BAND: (f32, f32, f32) = (16.5, 7.25, 1.75);
    pub const CUP_X: [f32; 2] = [7.5, 19.5];
    pub const CUP: (f32, f32, f32) = (15.25, 9.5, 5.0);
    pub const BOLT_BOX: (f32, f32, f32, f32) = (11.5, 7.75, 9.0, 16.5);
}

/// Bolt polygon in its box (fractions of width, height).
const BOLT_SHAPE: [(f32, f32); 7] = [
    (0.62, 0.0),
    (0.04, 0.56),
    (0.46, 0.56),
    (0.36, 1.0),
    (0.96, 0.42),
    (0.54, 0.42),
    (0.72, 0.0),
];

struct Palette {
    ink: Rgba,
    track: Rgba,
    faint: Rgba,
    green: Rgba,
    red: Rgba,
    orange: Rgba,
}

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Rgba {
    [
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        a as f32 / 255.0,
    ]
}

const DARK_PANEL: Palette = Palette {
    ink: rgba(0xFF, 0xFF, 0xFF, 255),
    track: rgba(0xFF, 0xFF, 0xFF, 61),
    faint: rgba(0xFF, 0xFF, 0xFF, 128),
    green: rgba(0x30, 0xD1, 0x58, 255),
    red: rgba(0xFF, 0x45, 0x3A, 255),
    orange: rgba(0xFF, 0x9F, 0x0A, 255),
};

const LIGHT_PANEL: Palette = Palette {
    ink: rgba(0x1B, 0x1B, 0x1B, 255),
    track: rgba(0, 0, 0, 41),
    faint: rgba(0, 0, 0, 107),
    green: rgba(0x24, 0x8A, 0x3D, 255),
    red: rgba(0xD7, 0x00, 0x15, 255),
    orange: rgba(0xC9, 0x34, 0x00, 255),
};

fn len(x: f32, y: f32) -> f32 {
    x.hypot(y)
}

fn circle(x: f32, y: f32, cx: f32, cy: f32, r: f32) -> f32 {
    len(x - cx, y - cy) - r
}

fn rounded_rect(x: f32, y: f32, (rx, ry, w, h, r): (f32, f32, f32, f32, f32)) -> f32 {
    let r = r.min(w / 2.0).min(h / 2.0);
    let qx = (x - rx - w / 2.0).abs() - (w / 2.0 - r);
    let qy = (y - ry - h / 2.0).abs() - (h / 2.0 - r);
    len(qx.max(0.0), qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// Stroke of width `w` along the circle (cx, cy, r) from 12 o'clock clockwise over `sweep` radians, round caps.
fn arc(x: f32, y: f32, (cx, cy, r): (f32, f32, f32), sweep: f32, w: f32) -> f32 {
    let (dx, dy) = (x - cx, y - cy);
    let angle = dx.atan2(-dy).rem_euclid(std::f32::consts::TAU);
    if angle <= sweep {
        return (len(dx, dy) - r).abs() - w / 2.0;
    }
    let (ex, ey) = (cx + r * sweep.sin(), cy - r * sweep.cos());
    circle(x, y, cx, cy - r, 0.0).min(circle(x, y, ex, ey, 0.0)) - w / 2.0
}

/// Signed distance to a closed polygon (negative inside).
fn polygon(x: f32, y: f32, points: &[(f32, f32)]) -> f32 {
    let mut distance = f32::MAX;
    let mut inside = false;
    let mut j = points.len() - 1;
    for i in 0..points.len() {
        let ((ax, ay), (bx, by)) = (points[i], points[j]);
        let (ex, ey, wx, wy) = (bx - ax, by - ay, x - ax, y - ay);
        let t = ((wx * ex + wy * ey) / (ex * ex + ey * ey)).clamp(0.0, 1.0);
        distance = distance.min(len(wx - ex * t, wy - ey * t));
        if (ay > y) != (by > y) && x < ax + (y - ay) * ex / ey {
            inside = !inside;
        }
        j = i;
    }
    if inside { -distance } else { distance }
}

fn device(x: f32, y: f32, device: Device) -> f32 {
    use g::*;
    match device {
        Device::Buds => (0..2)
            .map(|i| {
                let head = circle(x, y, HEAD_X[i], HEAD_Y, HEAD_R);
                let stem = rounded_rect(
                    x,
                    y,
                    (
                        STEM_X[i],
                        HEAD_Y,
                        STEM_W,
                        STEM_BOTTOM - HEAD_Y,
                        STEM_W / 2.0,
                    ),
                );
                head.min(stem)
            })
            .fold(f32::MAX, f32::min),
        Device::Case => {
            let seam = rounded_rect(x, y, (CASE.0, SEAM.0, CASE.2, SEAM.1, 0.0));
            rounded_rect(x, y, CASE).max(-seam)
        }
        Device::Max => {
            let (band_y, band_r, band_w) = BAND;
            // The top half of the circle: GDI+ DrawArc from 180 to 360 degrees.
            let band = if y <= band_y {
                (len(x - C, y - band_y) - band_r).abs() - band_w / 2.0
            } else {
                circle(x, y, C - band_r, band_y, 0.0).min(circle(x, y, C + band_r, band_y, 0.0))
                    - band_w / 2.0
            };
            let (cup_y, cup_h, cup_w) = CUP;
            CUP_X
                .iter()
                .map(|&cx| rounded_rect(x, y, (cx, cup_y, cup_w, cup_h, cup_w * 0.42)))
                .fold(band, f32::min)
        }
    }
}

/// Source-over of colour `c` at `coverage` onto the premultiplied pixel `p`.
fn paint(p: &mut Rgba, c: Rgba, coverage: f32) {
    let a = c[3] * coverage;
    for i in 0..3 {
        p[i] = c[i] * a + p[i] * (1.0 - a);
    }
    p[3] = a + p[3] * (1.0 - a);
}

/// Draws the glyph as straight-alpha RGBA, `size` pixels square.
fn render(glyph: &Glyph, size: u32) -> Image<'static> {
    use g::*;
    let k = if glyph.light_panel {
        &LIGHT_PANEL
    } else {
        &DARK_PANEL
    };
    let on = glyph.connected;
    let scale = size as f32 / 2.0 / (R + W / 2.0);
    let level = glyph.level.map_or(0, |l| l.min(100)) as f32;
    let circumference = std::f32::consts::TAU * R;
    let sweep = std::f32::consts::TAU * (circumference * level / 100.0).max(W) / circumference;
    let arc_color = if glyph.charging {
        k.green
    } else if level < 10.0 {
        k.red
    } else {
        k.ink
    };
    let (bolt_x, bolt_y, bolt_w, bolt_h) = BOLT_BOX;
    let bolt: Vec<(f32, f32)> = BOLT_SHAPE
        .iter()
        .map(|(bx, by)| (bolt_x + bx * bolt_w, bolt_y + by * bolt_h))
        .collect();
    let (dot_x, dot_y, dot_r) = DOT;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            // Pixel centre in glyph units; coverage from the signed distance in pixels.
            let x = (px as f32 + 0.5 - size as f32 / 2.0) / scale + C;
            let y = (py as f32 + 0.5 - size as f32 / 2.0) / scale + C;
            let cover = |d: f32| (0.5 - d * scale).clamp(0.0, 1.0);
            let mut p: Rgba = [0.0; 4];
            paint(
                &mut p,
                k.track,
                cover((len(x - C, y - C) - R).abs() - W / 2.0),
            );
            if on && level > 0.0 {
                paint(&mut p, arc_color, cover(arc(x, y, (C, C, R), sweep, W)));
            }
            if on && glyph.charging {
                paint(&mut p, k.green, cover(polygon(x, y, &bolt)));
            } else {
                paint(
                    &mut p,
                    if on { k.ink } else { k.faint },
                    cover(device(x, y, glyph.device)),
                );
            }
            if on && glyph.mic {
                let hole = 1.0 - cover(circle(x, y, dot_x, dot_y, dot_r + GAP));
                p.iter_mut().for_each(|v| *v *= hole);
                paint(&mut p, k.orange, cover(circle(x, y, dot_x, dot_y, dot_r)));
            }
            // Premultiplied -> straight alpha.
            let a = p[3];
            for v in &p[..3] {
                out.push(if a > 0.0 {
                    (v / a * 255.0).round() as u8
                } else {
                    0
                });
            }
            out.push((a * 255.0).round() as u8);
        }
    }
    Image::new_owned(out, size, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(image: &Image, x: f32, y: f32) -> [u8; 4] {
        // Glyph units -> pixel of a SIZE image.
        let scale = SIZE as f32 / 2.0 / (g::R + g::W / 2.0);
        let px = ((x - g::C) * scale + SIZE as f32 / 2.0) as usize;
        let py = ((y - g::C) * scale + SIZE as f32 / 2.0) as usize;
        let i = (py * SIZE as usize + px) * 4;
        image.rgba()[i..i + 4].try_into().expect("4 bytes")
    }

    #[test]
    fn glyph_follows_battery_charging_and_mic() {
        let half = Glyph {
            connected: true,
            level: Some(50),
            ..Glyph::default()
        };
        let image = render(&half, SIZE);
        assert_eq!(image.width(), SIZE);
        // Right of the ring (3 o'clock) is inside the 50 % arc: opaque white; left (9 o'clock) only the track.
        assert_eq!(pixel(&image, g::C + g::R, g::C), [255, 255, 255, 255]);
        assert_eq!(pixel(&image, g::C - g::R, g::C)[3], 61);
        // Left bud's head: ink.
        assert_eq!(pixel(&image, g::HEAD_X[0], g::HEAD_Y), [255, 255, 255, 255]);
        // Corner outside the ring: transparent.
        assert_eq!(pixel(&image, 1.2, 30.8)[3], 0);

        let low = render(
            &Glyph {
                level: Some(5),
                light_panel: true,
                ..half
            },
            SIZE,
        );
        assert_eq!(pixel(&low, g::C, g::C - g::R), [0xD7, 0x00, 0x15, 255]);

        let charging = render(
            &Glyph {
                charging: true,
                mic: true,
                ..half
            },
            SIZE,
        );
        assert_eq!(pixel(&charging, g::C + g::R, g::C), [0x30, 0xD1, 0x58, 255]);
        assert_eq!(
            pixel(&charging, g::DOT.0, g::DOT.1),
            [0xFF, 0x9F, 0x0A, 255]
        );
        // The gap around the dot is cut out of the ring.
        let gap = g::DOT.2 + g::GAP / 2.0;
        assert_eq!(
            pixel(&charging, g::DOT.0 - gap * 0.6, g::DOT.1 + gap * 0.8)[3],
            0
        );

        let off = render(&Glyph::default(), SIZE);
        assert_eq!(pixel(&off, g::HEAD_X[0], g::HEAD_Y)[3], 128);
    }
}
