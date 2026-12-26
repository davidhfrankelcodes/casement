//! Icons from image files and SVGs, resized to exactly the pixels they cover.
//!
//! Letting the GPU shrink a 512 pixel image to 16 would skip most of it, so that is done here.

use eframe::egui::{self, Color32, Pos2, Rect, TextureHandle, pos2, vec2};
use image::imageops::FilterType;
use image::{ImageBuffer, Rgba, RgbaImage};
use resvg::{tiny_skia, usvg};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::{Arc, Mutex};

/// Fit an image inside a square of `side` pixels.
fn fit(img: &RgbaImage, side: u32) -> egui::ColorImage {
    let (w, h) = img.dimensions();
    let k = side as f32 / w.max(h).max(1) as f32;
    let scaled = |n: u32| ((n as f32 * k).round() as u32).clamp(1, side.max(1));
    // Blend premultiplied colors, or whatever hides in transparent pixels bleeds into the edges
    let pre: ImageBuffer<Rgba<u16>, Vec<u16>> = ImageBuffer::from_fn(w, h, |x, y| {
        let [r, g, b, a] = img.get_pixel(x, y).0.map(u32::from);
        Rgba([r * a, g * a, b * a, a * 255].map(|c| c as u16))
    });
    let filter = if k < 1.0 { FilterType::Lanczos3 } else { FilterType::CatmullRom };
    let out = image::imageops::resize(&pre, scaled(w), scaled(h), filter);
    let pixels = out
        .pixels()
        .map(|p| {
            let [r, g, b, a] = p.0.map(|c| ((c as u32 + 127) / 255).min(255) as u8);
            // Sharpening can overshoot
            Color32::from_rgba_premultiplied(r.min(a), g.min(a), b.min(a), a)
        })
        .collect();
    egui::ColorImage::new([out.width() as usize, out.height() as usize], pixels)
}

/// Draw an SVG at the size it is shown, rather than drawing it once and resizing that.
pub fn draw_svg(data: &[u8], side: u32) -> Option<egui::ColorImage> {
    let tree = usvg::Tree::from_data(data, &usvg::Options::default(), &Default::default()).ok()?;
    let k = side as f32 / tree.size().width().max(tree.size().height());
    let scaled = |n: f32| ((n * k).round() as u32).clamp(1, side.max(1));
    let mut out = tiny_skia::Pixmap::new(scaled(tree.size().width()), scaled(tree.size().height()))?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(k, k), &mut out.as_mut());
    let pixels = out.pixels().iter().map(|p| Color32::from_rgba_premultiplied(p.red(), p.green(), p.blue(), p.alpha())).collect();
    Some(egui::ColorImage::new([out.width() as usize, out.height() as usize], pixels))
}

fn load(data: &[u8], side: u32) -> Option<egui::ColorImage> {
    match image::load_from_memory(data) {
        Ok(i) => Some(fit(&i.to_rgba8(), side)),
        Err(_) => draw_svg(data, side),
    }
}

enum Icon {
    Loading,
    Ready(TextureHandle),
    /// There is no such image.
    Missing,
}

/// Every icon in use, by path and size in pixels. Loading a large image takes longer than a frame may,
/// so that happens on other threads.
#[derive(Clone, Default)]
struct Icons(Arc<Mutex<HashMap<(String, u32), Icon>>>);

fn icons(ctx: &egui::Context) -> Icons {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Icons>(egui::Id::NULL).clone())
}

/// Load icons in the background, one after the other.
fn start(ctx: &egui::Context, paths: Vec<String>, side: u32) {
    let (ctx, icons) = (ctx.clone(), icons(ctx));
    std::thread::spawn(move || {
        for path in paths {
            let img = std::fs::read(crate::settings::expand(&path)).ok().and_then(|b| load(&b, side));
            let icon = img.map_or(Icon::Missing, |i| Icon::Ready(ctx.load_texture(&path, i, egui::TextureOptions::LINEAR)));
            icons.0.lock().unwrap().insert((path, side), icon);
            ctx.request_repaint();
        }
    });
}

fn side(ctx: &egui::Context, size: f32) -> u32 {
    (size * ctx.pixels_per_point()).round().max(1.0) as u32
}

/// Whether an `icon` setting names a file, rather than being an emoji or a symbol.
pub fn is_file(icon: &str) -> bool {
    icon != "none" && (icon.chars().count() > 8 || icon.contains(['/', '.']))
}

/// Get icons ready to be shown at `size`, and read ones that are already in use again. Those stay
/// on screen until the new ones are there.
pub fn prepare(ctx: &egui::Context, paths: impl Iterator<Item = String>, size: f32) {
    let side = side(ctx, size);
    let mut all: Vec<String> = paths.collect();
    {
        let icons = icons(ctx);
        let mut icons = icons.0.lock().unwrap();
        icons.retain(|k, _| k.1 == side);
        all.extend(icons.keys().map(|k| k.0.clone()));
        all.sort();
        all.dedup();
        for path in &all {
            icons.entry((path.clone(), side)).or_insert(Icon::Loading);
        }
    }
    start(ctx, all, side);
}

/// Forget an icon, so that its file is read again.
pub fn forget(ctx: &egui::Context, path: &str) {
    icons(ctx).0.lock().unwrap().retain(|k, _| k.0 != path);
}

/// Draw an image file in `r`, keeping its shape. False if it can't be read.
pub fn paint(p: &egui::Painter, r: Rect, path: &str) -> bool {
    let ctx = p.ctx();
    let ppp = ctx.pixels_per_point();
    let side = side(ctx, r.width().min(r.height()));
    let tex = match icons(ctx).0.lock().unwrap().entry((path.to_string(), side)) {
        Entry::Occupied(e) => match e.get() {
            Icon::Loading => return true,
            Icon::Ready(t) => t.clone(),
            Icon::Missing => return false,
        },
        Entry::Vacant(e) => {
            e.insert(Icon::Loading);
            start(ctx, vec![path.to_string()], side);
            return true;
        }
    };
    // One image pixel per screen pixel, exactly
    let [w, h] = tex.resolution();
    let size = vec2(w as f32, h as f32);
    let min = (r.center().to_vec2() * ppp - size / 2.0).round();
    let at = Rect::from_min_size((min / ppp).to_pos2(), size / ppp);
    p.image(tex.id(), at, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrinking_uses_every_pixel() {
        // Fine stripes must average out rather than alias into a pattern
        let img = RgbaImage::from_fn(512, 512, |x, _| if x % 2 == 0 { Rgba([255; 4]) } else { Rgba([0, 0, 0, 255]) });
        for side in [16, 24, 32] {
            let out = fit(&img, side);
            assert_eq!(out.resolution(), [side as usize; 2]);
            assert!(out.pixels().iter().all(|c| (120..=135).contains(&c.r()) && c.a() == 255), "{side}: {:?}", &out.pixels()[..4]);
        }
    }

    #[test]
    fn transparent_pixels_do_not_tint_edges() {
        // A white half next to invisible red
        let img = RgbaImage::from_fn(200, 200, |x, _| if x < 95 { Rgba([255; 4]) } else { Rgba([255, 0, 0, 0]) });
        let out = fit(&img, 16);
        assert!(out.pixels().iter().any(|c| c.a() > 0 && c.a() < 255));
        assert!(out.pixels().iter().all(|c| c.r() == c.g() && c.r() == c.a()));
    }

    #[test]
    fn keeps_shape_and_fits() {
        let at = |w, h, side| fit(&RgbaImage::from_pixel(w, h, Rgba([9, 9, 9, 255])), side).resolution();
        assert_eq!(at(400, 100, 16), [16, 4]);
        assert_eq!(at(1, 900, 16), [1, 16]);
        assert_eq!(at(8, 8, 24), [24, 24]);
        assert_eq!(at(24, 24, 24), [24, 24]);
    }

    #[test]
    fn svgs_are_drawn_at_the_size_shown() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 4"><path d="M0 0h4v4H0z" fill="#ff0000"/></svg>"##;
        for side in [16u32, 24, 64] {
            let out = load(svg, side).unwrap();
            let (w, h) = (side as usize, side as usize / 2);
            assert_eq!(out.resolution(), [w, h]);
            // A crisp edge in the middle: solid on one side, nothing on the other
            for (i, c) in out.pixels().iter().enumerate() {
                assert_eq!(*c, if i % w < w / 2 { Color32::RED } else { Color32::TRANSPARENT }, "{side} {i}");
            }
        }
        assert!(load(include_bytes!("../assets/sashlight.svg"), 24).is_some());
        assert!(load(b"not an image", 24).is_none() && load(b"<svg", 24).is_none());
    }

    #[test]
    fn right_sized_icons_are_untouched() {
        let img = RgbaImage::from_fn(16, 16, |x, y| Rgba([(x * 16) as u8, (y * 16) as u8, 77, 255]));
        let want: Vec<_> = img.pixels().map(|p| Color32::from_rgb(p[0], p[1], p[2])).collect();
        assert_eq!(fit(&img, 16).pixels(), want);
    }
}
