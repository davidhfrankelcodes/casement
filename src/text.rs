//! Text rendering: shaping with cosmic-text, a glyph atlas in one egui texture, and one mesh per pane.

use crate::boxdraw::{self, Prim};
use crate::session::Term;
use crate::settings::{AdjustColors, Color as SColor, CursorShape, Font, IntenseText, Profile, Scheme, Settings};
use crate::sixel::{self, Image};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::selection::SelectionRange;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, CursorShape as AnsiCursor, NamedColor, Rgb};
use cosmic_text::{
    Attrs, Buffer, CacheKey, Family, FeatureTag, FontFeatures, FontSystem, Metrics, Shaping, Style, SwashCache, SwashContent, Weight, Wrap,
};
use eframe::egui::epaint::text::{
    FallbackRequest, FontInsert, FontPriority, GlyphBitmap, GlyphRasterizer, RasterizedGlyph, has_emoji_presentation,
};
use eframe::egui::{self, Color32, ColorImage, Mesh, Pos2, Rect, TextureHandle, TextureOptions, pos2, vec2};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

const ATLAS: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellMetrics {
    /// Whole physical pixels.
    pub w: f32,
    pub h: f32,
    pub baseline: f32,
    pub px: f32,
    pub line: f32,
}

#[derive(Clone, Copy)]
struct Slot {
    uv: Rect,
    left: f32,
    top: f32,
    w: f32,
    h: f32,
    color: bool,
}

struct Glyph {
    /// Byte offset of its cluster in the run.
    start: usize,
    dx: f32,
    dy: f32,
    key: CacheKey,
}

struct Face {
    metrics: CellMetrics,
    family: String,
    weight: u16,
    features: FontFeatures,
}

type FontKey = (String, u32, u32);

pub struct Engine {
    fs: FontSystem,
    swash: SwashCache,
    texture: Option<TextureHandle>,
    shelf: (usize, usize, usize),
    full: bool,
    slots: HashMap<CacheKey, Option<Slot>>,
    shaped: HashMap<(usize, u8, String), Rc<Vec<Glyph>>>,
    faces: Vec<Face>,
    face_ids: HashMap<FontKey, usize>,
    monospace: String,
    /// Images on screen, and in which frame each was last drawn.
    images: HashMap<u64, (TextureHandle, u64)>,
    frame: u64,
}

fn system_monospace() -> Option<String> {
    let out = std::process::Command::new("fc-match").args(["-f", "%{family[0]}", "monospace"]).output().ok()?;
    let s = String::from_utf8(out.stdout).ok()?;
    (!s.trim().is_empty()).then(|| s.trim().to_string())
}

fn shape(fs: &mut FontSystem, text: &str, family: Family, size: f32) -> Option<cosmic_text::LayoutGlyph> {
    let mut buf = Buffer::new(fs, Metrics::new(size, size * 1.25));
    buf.set_text(text, &Attrs::new().family(family), Shaping::Advanced, None);
    buf.shape_until_scroll(fs, false);
    buf.layout_runs().next()?.glyphs.first().filter(|g| g.glyph_id != 0).cloned()
}

/// egui can't draw the glyphs of these, which are pictures.
fn is_emoji_font(f: &cosmic_text::fontdb::FaceInfo) -> bool {
    f.families.iter().any(|f| f.0.contains("Emoji"))
}

fn fallback_font(fs: &mut FontSystem, cluster: &str) -> Option<FontInsert> {
    if has_emoji_presentation(cluster) {
        return None;
    }
    let mut id =
        shape(fs, cluster, Family::SansSerif, 16.0).map(|g| g.font_id).filter(|id| fs.db().face(*id).is_some_and(|f| !is_emoji_font(f)));
    if id.is_none() {
        // Symbols like \u{2733} are also emoji, but meant as text here
        let c = cluster.chars().next()?;
        let mut faces: Vec<_> = fs.db().faces().filter(|f| !is_emoji_font(f) && f.style == Style::Normal).collect();
        faces.sort_by_cached_key(|f| {
            let name = f.families.first().map_or("", |f| &f.0);
            (!name.contains("Symbols"), !name.contains("Sans"), f.weight.0.abs_diff(400), name.to_string())
        });
        let faces: Vec<_> = faces.iter().map(|f| (f.id, f.weight)).collect();
        id = faces.into_iter().find(|(id, w)| fs.get_font(*id, *w).is_some_and(|f| f.as_swash().charmap().map(c) != 0)).map(|f| f.0);
    }
    let id = id?;
    let name = fs.db().face(id)?.post_script_name.clone();
    let (bytes, index) = fs.db().with_face_data(id, |d, i| (d.to_vec(), i))?;
    Some(FontInsert::new(&name, egui::FontData { index, ..egui::FontData::from_owned(bytes) }, vec![]))
}

fn color_pixels(data: &[u8]) -> Vec<Color32> {
    data.as_chunks::<4>().0.iter().map(|p| Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3])).collect()
}

fn draw_emoji(fs: &mut FontSystem, cluster: &str, size: f32) -> Option<RasterizedGlyph> {
    // Others may have it without color
    let family = fs.db().faces().find(|f| is_emoji_font(f))?.families.first()?.0.clone();
    let g = shape(fs, cluster, Family::Name(&family), size)?;
    let img = SwashCache::new().get_image_uncached(fs, g.physical((0.0, 0.0), 1.0).cache_key)?;
    if !matches!(img.content, SwashContent::Color) {
        return None;
    }
    let p = img.placement;
    let image = egui::ColorImage::new([p.width as usize, p.height as usize], color_pixels(&img.data));
    let bitmap = GlyphBitmap { image, offset_px: egui::vec2(p.left as f32, -p.top as f32), is_color: true };
    Some(RasterizedGlyph { bitmap, advance_px: g.w })
}

impl Engine {
    pub fn new() -> Self {
        let mut fs = FontSystem::new();
        let monospace = system_monospace().unwrap_or_else(|| "Noto Sans Mono".into());
        fs.db_mut().set_monospace_family(&monospace);
        Engine {
            fs,
            swash: SwashCache::new(),
            texture: None,
            shelf: (4, 0, 4),
            full: false,
            slots: HashMap::new(),
            shaped: HashMap::new(),
            faces: vec![],
            face_ids: HashMap::new(),
            images: HashMap::new(),
            frame: 0,
            monospace,
        }
    }

    /// Monospaced families, or every family.
    pub fn families(&self, mono_only: bool) -> Vec<String> {
        let mut v: Vec<String> =
            self.fs.db().faces().filter(|f| !mono_only || f.monospaced).filter_map(|f| f.families.first().map(|f| f.0.clone())).collect();
        v.sort_by_key(|s| s.to_lowercase());
        v.dedup();
        v
    }

    /// Bytes of the first installed family, for egui's own text.
    pub fn font_data(&self, names: &[&str], weight: u16) -> Option<(Vec<u8>, u32)> {
        let fams: Vec<cosmic_text::fontdb::Family> = names.iter().map(|n| cosmic_text::fontdb::Family::Name(n)).collect();
        let id = self.fs.db().query(&cosmic_text::fontdb::Query { families: &fams, weight: Weight(weight), ..Default::default() })?;
        self.fs.db().with_face_data(id, |d, i| (d.to_vec(), i))
    }

    /// Have egui's own text find what its fonts don't have, such as Japanese or emoji in the title of a tab.
    pub fn add_fallbacks(&self, ctx: &egui::Context) {
        let fs = Arc::new(Mutex::new(FontSystem::new_with_locale_and_db(self.fs.locale().into(), self.fs.db().clone())));
        let (first, last) = (fs.clone(), fs.clone());
        ctx.add_font_provider(Arc::new(move |r: &FallbackRequest<'_>| fallback_font(&mut fs.lock().unwrap(), r.cluster)));
        // Fonts found for something else may have emoji too, without color
        let emoji = GlyphRasterizer::new("sashlight::emoji", move |r| {
            has_emoji_presentation(r.cluster).then(|| draw_emoji(&mut first.lock().unwrap(), r.cluster, r.font_size_px))?
        });
        ctx.add_glyph_rasterizer(emoji.with_priority(FontPriority::Highest));
        // Better a picture of a symbol than none
        ctx.add_glyph_rasterizer(GlyphRasterizer::new("sashlight::symbols", move |r| {
            draw_emoji(&mut last.lock().unwrap(), r.cluster, r.font_size_px)
        }));
    }

    pub fn monospace_family(&self) -> &str {
        &self.monospace
    }

    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        self.images.retain(|_, (_, used)| *used + 2 > self.frame);
        if self.texture.is_none() || self.full {
            let mut px = vec![Color32::TRANSPARENT; ATLAS * ATLAS];
            for y in 0..3 {
                px[y * ATLAS..y * ATLAS + 3].fill(Color32::WHITE);
            }
            let img = ColorImage::new([ATLAS, ATLAS], px);
            self.texture = Some(ctx.load_texture("glyphs", img, TextureOptions::NEAREST));
            self.slots.clear();
            self.shelf = (4, 0, 4);
            self.full = false;
        }
        if self.shaped.len() > 20_000 {
            self.shaped.clear();
        }
    }

    pub fn face(&mut self, font: &Font, zoom: f32, ppp: f32) -> usize {
        let px = (font.size * zoom * 96.0 / 72.0 * ppp).clamp(4.0, 400.0);
        let key =
            (serde_json::json!([font.face, font.weight, font.cell_height, font.cell_width, font.features]).to_string(), px.to_bits(), 0);
        if let Some(i) = self.face_ids.get(&key) {
            return *i;
        }
        // Like WT, `face` may list fallbacks separated by commas
        let installed = |n: &str| self.fs.db().faces().any(|f| f.families.iter().any(|(name, _)| name.eq_ignore_ascii_case(n)));
        let family = font.face.split(',').map(|f| f.trim().trim_matches('"')).find(|f| installed(f)).unwrap_or(&self.monospace).to_string();
        let mut features = FontFeatures::new();
        for (tag, v) in &font.features {
            if let Ok(t) = <[u8; 4]>::try_from(tag.as_bytes()) {
                features.set(FeatureTag::new(&t), *v);
            }
        }
        let mut face = Face {
            metrics: CellMetrics { w: 1.0, h: 1.0, baseline: 1.0, px, line: (px / 14.0).round().max(1.0) },
            family,
            weight: font.weight_number(),
            features,
        };
        let mut buf = Buffer::new(&mut self.fs, Metrics::new(px, px * 1.2));
        buf.set_text("0", &attrs(&face, 0), Shaping::Advanced, None);
        buf.shape_until_scroll(&mut self.fs, false);
        let g = buf.layout_runs().next().and_then(|r| r.glyphs.first().map(|g| (g.w, g.font_id, g.font_weight)));
        let (adv, asc, desc, gap) = match g {
            Some((w, id, weight)) => match self.fs.get_font(id, weight) {
                Some(f) => {
                    let m = f.as_swash().metrics(&[]).scale(px);
                    (w, m.ascent, m.descent.abs(), m.leading)
                }
                None => (w, px * 0.95, px * 0.25, 0.0),
            },
            None => (px * 0.6, px * 0.95, px * 0.25, 0.0),
        };
        // "1.2" and "1.2em" scale the font size, "20px" and "15pt" are absolute, "120%" scales the font size
        let dim = |v: &Option<serde_json::Value>, natural: f32| -> f32 {
            let s = match v {
                Some(serde_json::Value::Number(n)) => n.to_string(),
                Some(serde_json::Value::String(s)) => s.trim().to_lowercase(),
                _ => return natural,
            };
            let num = |suffix: &str| s.strip_suffix(suffix).and_then(|n| n.trim().parse::<f32>().ok());
            let v = num("px")
                .map(|n| n * ppp)
                .or(num("pt").map(|n| n * 96.0 / 72.0 * ppp))
                .or(num("%").map(|n| n / 100.0 * px))
                .or(num("em").map(|n| n * px))
                .or(num("ch").map(|n| n * adv))
                .or(num("").map(|n| n * px));
            v.filter(|v| *v >= 1.0).unwrap_or(natural)
        };
        let w = dim(&font.cell_width, adv).round().max(1.0);
        let h = dim(&font.cell_height, asc + desc + gap).round().max(2.0);
        face.metrics.w = w;
        face.metrics.h = h;
        face.metrics.baseline = ((h - asc - desc) / 2.0 + asc).round();
        self.faces.push(face);
        self.face_ids.insert(key, self.faces.len() - 1);
        self.faces.len() - 1
    }

    pub fn metrics(&self, face: usize) -> CellMetrics {
        self.faces[face].metrics
    }

    fn shape(&mut self, face: usize, style: u8, text: &str) -> Rc<Vec<Glyph>> {
        if let Some(g) = self.shaped.get(&(face, style, text.to_string())) {
            return g.clone();
        }
        let f = &self.faces[face];
        let mut buf = Buffer::new(&mut self.fs, Metrics::new(f.metrics.px, f.metrics.px * 1.2));
        buf.set_wrap(Wrap::None);
        buf.set_monospace_width(Some(f.metrics.w));
        buf.set_text(text, &attrs(f, style), Shaping::Advanced, None);
        buf.shape_until_scroll(&mut self.fs, false);
        let mut out = vec![];
        let mut anchor = (usize::MAX, 0.0);
        for run in buf.layout_runs() {
            for g in run.glyphs {
                if g.start != anchor.0 {
                    anchor = (g.start, g.x);
                }
                let (key, ..) = CacheKey::new(g.font_id, g.glyph_id, g.font_size, (0.0, 0.0), g.font_weight, g.cache_key_flags);
                out.push(Glyph {
                    start: g.start,
                    dx: (g.x - anchor.1 + g.x_offset * g.font_size).round(),
                    dy: (-g.y_offset * g.font_size).round(),
                    key,
                });
            }
        }
        let out = Rc::new(out);
        self.shaped.insert((face, style, text.to_string()), out.clone());
        out
    }

    fn slot(&mut self, key: CacheKey) -> Option<Slot> {
        if let Some(s) = self.slots.get(&key) {
            return *s;
        }
        let s = self.rasterize(key);
        if !self.full {
            self.slots.insert(key, s);
        }
        s
    }

    fn rasterize(&mut self, key: CacheKey) -> Option<Slot> {
        let img = self.swash.get_image_uncached(&mut self.fs, key)?;
        let (w, h) = (img.placement.width as usize, img.placement.height as usize);
        if w == 0 || h == 0 || w >= ATLAS - 1 {
            return None;
        }
        let color = matches!(img.content, SwashContent::Color);
        let pixels: Vec<Color32> = match img.content {
            SwashContent::Mask => img.data.iter().map(|&a| Color32::from_rgba_premultiplied(a, a, a, a)).collect(),
            SwashContent::Color => color_pixels(&img.data),
            SwashContent::SubpixelMask => {
                img.data.as_chunks::<4>().0.iter().map(|p| Color32::from_rgba_premultiplied(p[1], p[1], p[1], p[1])).collect()
            }
        };
        if pixels.len() != w * h {
            return None;
        }
        let (mut x, mut y, mut row) = self.shelf;
        if x + w + 1 > ATLAS {
            (x, y, row) = (0, y + row + 1, 0);
        }
        if y + h + 1 > ATLAS {
            // Start over next frame. Glyphs already drawn this frame stay valid.
            self.full = true;
            return None;
        }
        self.texture.as_mut()?.set_partial([x, y], ColorImage::new([w, h], pixels), TextureOptions::NEAREST);
        self.shelf = (x + w + 1, y, row.max(h));
        let s = ATLAS as f32;
        Some(Slot {
            uv: Rect::from_min_size(pos2(x as f32 / s, y as f32 / s), vec2(w as f32 / s, h as f32 / s)),
            left: img.placement.left as f32,
            top: img.placement.top as f32,
            w: w as f32,
            h: h as f32,
            color,
        })
    }

    /// Paint a short string (an icon, say) centered in `rect`, with color emoji support.
    pub fn paint_icon(&mut self, painter: &egui::Painter, rect: Rect, text: &str, color: Color32) {
        let ppp = painter.ctx().pixels_per_point();
        let font = Font { size: rect.height() * 0.62, ..Font::default() };
        let face = self.face(&font, 1.0, ppp);
        let glyphs = self.shape(face, 0, text);
        let mut mesh = Mesh::with_texture(self.texture.as_ref().unwrap().id());
        for g in glyphs.iter().take(1) {
            if let Some(s) = self.slot(g.key) {
                let c = rect.center() * ppp;
                let p = pos2((c.x - s.w / 2.0).round(), (c.y - s.h / 2.0).round());
                quad(&mut mesh, Rect::from_min_size(p, vec2(s.w, s.h)), s.uv, if s.color { Color32::WHITE } else { color }, ppp);
            }
        }
        painter.add(mesh);
    }

    fn image_texture(&mut self, ctx: &egui::Context, i: &Image) -> egui::TextureId {
        let t = self.images.entry(i.id).or_insert_with(|| {
            // Leave out pixels if it is too large for the graphics card
            let step = i.width.max(i.height).div_ceil(ctx.input(|i| i.max_texture_side).max(1));
            let small = |n: usize| n.div_ceil(step);
            let img = if step == 1 {
                ColorImage::from_rgba_unmultiplied([i.width, i.height], &i.rgba)
            } else {
                let at = |x: usize, y: usize| &i.rgba[(y * i.width + x) * 4..][..4];
                let rgba: Vec<u8> =
                    (0..small(i.height)).flat_map(|y| (0..small(i.width)).flat_map(move |x| at(x * step, y * step))).copied().collect();
                ColorImage::from_rgba_unmultiplied([small(i.width), small(i.height)], &rgba)
            };
            (ctx.load_texture("image", img, TextureOptions::LINEAR), 0)
        });
        t.1 = self.frame;
        t.0.id()
    }

    /// Draw the visible part of `term` with its top left cell at `origin`.
    pub fn paint_term(&mut self, painter: &egui::Painter, origin: Pos2, face: usize, term: &Term, look: &Look, d: &Draw) {
        let ppp = painter.ctx().pixels_per_point();
        let m = self.metrics(face);
        let o = pos2((origin.x * ppp).round(), (origin.y * ppp).round());
        let grid = term.grid();
        let offset = grid.display_offset() as i32;
        let colors = look.resolve(term);
        let mut back = Mesh::with_texture(self.texture.as_ref().unwrap().id());
        let mut front = back.clone();
        let mut extra: Vec<egui::Shape> = vec![];
        let mut images: Vec<(u64, Mesh)> = vec![];

        let (cursor, cursor_shape) = crate::session::cursor(term);
        let cursor_row = cursor.line.0 + offset;
        let cursor_visible = d.cursor && cursor_shape != AnsiCursor::Hidden && cursor_row >= 0 && cursor_row < term.screen_lines() as i32;
        let shape = match cursor_shape {
            AnsiCursor::Block => CursorShape::FilledBox,
            AnsiCursor::Beam => CursorShape::Bar,
            AnsiCursor::Underline => CursorShape::Underscore,
            _ => look.cursor_shape,
        };
        // An unfocused pane shows a hollow box, as WT does
        let shape = if d.focused { shape } else { CursorShape::EmptyBox };

        let mut run = String::new();
        let mut cols: Vec<(usize, usize)> = vec![];
        let mut fgs: Vec<Color32> = vec![Color32::WHITE; term.columns()];
        for row in 0..term.screen_lines() {
            let line = Line(row as i32 - offset);
            let y = o.y + row as f32 * m.h;
            let cells = &grid[line];
            let mut style = 0u8;
            let mut bg_run: Option<(usize, usize, Color32)> = None;
            for c in 0..=term.columns() {
                let cell = (c < term.columns()).then(|| &cells[Column(c)]);
                let (mut ch, mut cell_style, mut wide) = (' ', 0, false);
                let mut bg_here = None;
                if let Some(cell) = cell {
                    let p = Point::new(line, Column(c));
                    let (mut fg, bg) = look.cell_colors(cell, &colors);
                    let mut bg = (bg != colors.bg).then_some(bg);
                    let selected = d.selection.as_ref().is_some_and(|s| s.contains(p));
                    if selected {
                        bg = Some(colors.selection);
                        if contrast(fg, colors.selection) < 3.0 {
                            fg = if luminance(colors.selection) > 0.18 { Rgb { r: 0, g: 0, b: 0 } } else { Rgb { r: 255, g: 255, b: 255 } };
                        }
                    } else if let Some(h) = d.highlights.iter().rev().find(|h| p >= h.0 && p <= h.1) {
                        bg = Some(if h.2 { Rgb { r: 255, g: 150, b: 50 } } else { Rgb { r: 255, g: 230, b: 100 } });
                        fg = Rgb { r: 0, g: 0, b: 0 };
                    }
                    if cursor_visible && row as i32 == cursor_row && c == cursor.column.0 && shape == CursorShape::FilledBox {
                        fg = colors.bg;
                    }
                    fgs[c] = rgb32(fg);
                    bg_here = bg.map(rgb32);
                    wide = cell.flags.contains(Flags::WIDE_CHAR);
                    if !cell.flags.intersects(Flags::HIDDEN | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                        ch = cell.c;
                    }
                    cell_style = look.style(cell.flags);
                    let x = o.x + c as f32 * m.w;
                    if let Some((id, col, row)) = sixel::at(cell)
                        && let Some(i) = d.images.get(&id)
                        && col * i.cell.0 < i.width
                        && row * i.cell.1 < i.height
                    {
                        if images.last().is_none_or(|l| l.0 != id) {
                            images.push((id, Mesh::with_texture(self.image_texture(painter.ctx(), i))));
                        }
                        // The part of the image in this cell, whose size may have changed since
                        let (left, top) = (col * i.cell.0, row * i.cell.1);
                        let (w, h) = (i.cell.0.min(i.width - left) as f32, i.cell.1.min(i.height - top) as f32);
                        let size = vec2(w * m.w / i.cell.0 as f32, h * m.h / i.cell.1 as f32);
                        let whole = vec2(i.width as f32, i.height as f32);
                        let uv = Rect::from_min_size(pos2(left as f32 / whole.x, top as f32 / whole.y), vec2(w, h) / whole);
                        quad(&mut images.last_mut().unwrap().1, Rect::from_min_size(pos2(x, y), size), uv, Color32::WHITE, ppp);
                        if selected {
                            solid(&mut front, x, y, x + size.x, y + size.y, rgb32(colors.selection).gamma_multiply(0.4), ppp);
                        }
                    }
                    let ul = cell.underline_color().map_or(fgs[c], |u| rgb32(colors.get(u)));
                    let link = d.link.is_some_and(|(a, b)| p >= a && p <= b);
                    if cell.flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
                        || link
                        || cell.hyperlink().is_some_and(|h| !crate::session::is_private_uri(h.uri()))
                    {
                        decorate(&mut front, cell.flags, link, cell.hyperlink().is_some(), x, y, &m, ul, fgs[c], ppp);
                    }
                }
                // Backgrounds, merged into runs
                match (&mut bg_run, bg_here) {
                    (Some((_, end, col)), Some(b)) if *col == b => *end = c + 1,
                    (r, b) => {
                        if let Some((a, e, col)) = r.take() {
                            solid(&mut back, o.x + a as f32 * m.w, y, o.x + e as f32 * m.w, y + m.h, col, ppp);
                        }
                        *r = b.map(|b| (c, c + 1, b));
                    }
                }
                // Text, shaped a word at a time
                let builtin = d.builtin_glyphs && boxdraw::is_builtin(ch);
                let breaks = ch == ' ' || ch == '\t' || ch == '\0' || builtin || wide || cell_style != style || run.len() > 120;
                if breaks && !run.is_empty() {
                    self.flush(&mut front, face, style, &run, &cols, &fgs, o.x, y, &m, ppp);
                    run.clear();
                    cols.clear();
                }
                style = cell_style;
                if builtin {
                    let x = o.x + c as f32 * m.w;
                    for p in boxdraw::shapes(ch, m.w, m.h, m.line) {
                        match p {
                            Prim::Rect(a, b, z, e, alpha) => {
                                solid(&mut front, x + a, y + b, x + z, y + e, fgs[c].gamma_multiply(alpha), ppp)
                            }
                            Prim::Tri(t) => extra.push(egui::Shape::convex_polygon(
                                t.iter().map(|(px, py)| pos2((x + px) / ppp, (y + py) / ppp)).collect(),
                                fgs[c],
                                egui::Stroke::NONE,
                            )),
                            Prim::Line(l, w) => extra.push(egui::Shape::line(
                                l.iter().map(|(px, py)| pos2((x + px) / ppp, (y + py) / ppp)).collect(),
                                egui::Stroke::new(w / ppp, fgs[c]),
                            )),
                        }
                    }
                } else if ch != ' ' && ch != '\t' && ch != '\0' {
                    cols.push((run.len(), c));
                    run.push(ch);
                    if let Some(z) = cell.and_then(|c| c.zerowidth()) {
                        run.extend(z);
                    }
                    if wide {
                        self.flush(&mut front, face, style, &run, &cols, &fgs, o.x, y, &m, ppp);
                        run.clear();
                        cols.clear();
                    }
                }
            }
            if let Some((a, e, col)) = bg_run {
                solid(&mut back, o.x + a as f32 * m.w, y, o.x + e as f32 * m.w, y + m.h, col, ppp);
            }
        }

        if cursor_visible {
            let p = cursor;
            let cell = &grid[p];
            let w = if cell.flags.contains(Flags::WIDE_CHAR) { m.w * 2.0 } else { m.w };
            let (x, y) = (o.x + p.column.0 as f32 * m.w, o.y + cursor_row as f32 * m.h);
            let col = rgb32(colors.cursor);
            let t = m.line;
            match shape {
                CursorShape::FilledBox => solid(&mut back, x, y, x + w, y + m.h, col, ppp),
                CursorShape::Bar => solid(&mut front, x, y, x + (t * 1.5).round().max(1.0), y + m.h, col, ppp),
                CursorShape::Vintage => {
                    solid(&mut front, x, y + m.h - (m.h * look.cursor_height as f32 / 100.0).round().max(1.0), x + w, y + m.h, col, ppp)
                }
                CursorShape::Underscore => solid(&mut front, x, y + m.h - t * 2.0, x + w, y + m.h - t, col, ppp),
                CursorShape::DoubleUnderscore => {
                    solid(&mut front, x, y + m.h - t * 2.0, x + w, y + m.h - t, col, ppp);
                    solid(&mut front, x, y + m.h - t * 4.0, x + w, y + m.h - t * 3.0, col, ppp);
                }
                CursorShape::EmptyBox => {
                    for (a, b, c, d) in [(0.0, 0.0, w, t), (0.0, m.h - t, w, m.h), (0.0, 0.0, t, m.h), (w - t, 0.0, w, m.h)] {
                        solid(&mut front, x + a, y + b, x + c, y + d, col, ppp);
                    }
                }
            }
        }
        painter.add(back);
        painter.extend(images.into_iter().map(|(_, m)| egui::Shape::mesh(m)));
        painter.extend(extra);
        painter.add(front);
        if self.full {
            painter.ctx().request_repaint();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn flush(
        &mut self,
        mesh: &mut Mesh,
        face: usize,
        style: u8,
        run: &str,
        cols: &[(usize, usize)],
        fgs: &[Color32],
        ox: f32,
        y: f32,
        m: &CellMetrics,
        ppp: f32,
    ) {
        for g in self.shape(face, style, run).iter() {
            let Some(s) = self.slot(g.key) else { continue };
            let i = cols.partition_point(|(b, _)| *b <= g.start).saturating_sub(1);
            let col = cols[i].1;
            let p = pos2(ox + col as f32 * m.w + g.dx + s.left, y + m.baseline + g.dy - s.top);
            quad(mesh, Rect::from_min_size(p, vec2(s.w, s.h)), s.uv, if s.color { Color32::WHITE } else { fgs[col] }, ppp);
        }
    }
}

fn attrs(f: &Face, style: u8) -> Attrs<'_> {
    let weight = if style & 1 != 0 { (f.weight + 300).clamp(700, 900) } else { f.weight };
    Attrs::new()
        .family(Family::Name(&f.family))
        .weight(Weight(weight))
        .style(if style & 2 != 0 { Style::Italic } else { Style::Normal })
        .font_features(f.features.clone())
}

fn quad(mesh: &mut Mesh, r: Rect, uv: Rect, c: Color32, ppp: f32) {
    mesh.add_rect_with_uv(Rect::from_min_max(r.min / ppp, r.max / ppp), uv, c);
}

fn solid(mesh: &mut Mesh, x0: f32, y0: f32, x1: f32, y1: f32, c: Color32, ppp: f32) {
    let p = 1.0 / ATLAS as f32;
    quad(mesh, Rect::from_min_max(pos2(x0, y0), pos2(x1, y1)), Rect::from_min_max(pos2(p, p), pos2(p * 2.0, p * 2.0)), c, ppp);
}

#[allow(clippy::too_many_arguments)]
fn decorate(mesh: &mut Mesh, flags: Flags, link: bool, hyper: bool, x: f32, y: f32, m: &CellMetrics, ul: Color32, fg: Color32, ppp: f32) {
    let t = m.line;
    let base = (y + m.baseline + t).min(y + m.h - t);
    if flags.contains(Flags::STRIKEOUT) {
        let sy = (y + m.baseline - m.px * 0.28).round();
        solid(mesh, x, sy, x + m.w, sy + t, fg, ppp);
    }
    if flags.contains(Flags::DOUBLE_UNDERLINE) {
        let b = base.min(y + m.h - t * 3.0);
        solid(mesh, x, b, x + m.w, b + t, ul, ppp);
        solid(mesh, x, b + t * 2.0, x + m.w, b + t * 3.0, ul, ppp);
    } else if flags.contains(Flags::UNDERCURL) {
        let amp = (m.h - m.baseline - t).clamp(t, t * 3.0);
        let steps = m.w as i32;
        for i in 0..steps {
            let phase = (i as f32 + 0.5) / m.w * std::f32::consts::TAU;
            let dy = ((phase.sin() + 1.0) / 2.0 * (amp - t)).round();
            let b = (y + m.h - amp + dy).round();
            solid(mesh, x + i as f32, b, x + i as f32 + 1.0, b + t, ul, ppp);
        }
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        let q = (m.w / 4.0).round();
        solid(mesh, x, base, x + q, base + t, ul, ppp);
        solid(mesh, x + m.w - q, base, x + m.w, base + t, ul, ppp);
    } else if flags.contains(Flags::UNDERLINE) || link {
        solid(mesh, x, base, x + m.w, base + t, ul, ppp);
    } else if flags.contains(Flags::DOTTED_UNDERLINE) || hyper {
        let mut dx = 0.0;
        while dx < m.w {
            solid(mesh, x + dx, base, x + (dx + t).min(m.w), base + t, ul, ppp);
            dx += t * 2.0;
        }
    }
}

pub fn rgb32(c: Rgb) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}

fn luminance(c: Rgb) -> f32 {
    let l = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * l(c.r) + 0.7152 * l(c.g) + 0.0722 * l(c.b)
}

pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Per-draw state that isn't part of the profile.
#[derive(Default)]
pub struct Draw {
    pub cursor: bool,
    pub focused: bool,
    pub selection: Option<SelectionRange>,
    /// Inclusive spans; the flag marks the current search match.
    pub highlights: Vec<(Point, Point, bool)>,
    pub link: Option<(Point, Point)>,
    pub builtin_glyphs: bool,
    pub images: HashMap<u64, Arc<Image>>,
}

/// A profile's colors and cursor, ready to draw with.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub fg: Rgb,
    pub bg: Rgb,
    pub cursor: Rgb,
    pub selection: Rgb,
    pub table: [Rgb; 16],
    pub intense: IntenseText,
    pub adjust: AdjustColors,
    pub cursor_shape: CursorShape,
    pub cursor_height: u32,
}

pub struct Resolved {
    pub fg: Rgb,
    pub bg: Rgb,
    pub cursor: Rgb,
    pub selection: Rgb,
    table: Vec<Rgb>,
}

impl Resolved {
    fn get(&self, c: Color) -> Rgb {
        match c {
            Color::Spec(c) => c,
            Color::Indexed(i) => self.table[i as usize],
            Color::Named(n) => match n {
                NamedColor::Foreground | NamedColor::BrightForeground => self.fg,
                NamedColor::Background => self.bg,
                NamedColor::Cursor => self.cursor,
                NamedColor::DimForeground => dim(self.fg, self.bg),
                n if (n as usize) < 16 => self.table[n as usize],
                n => dim(self.table[(n as usize - NamedColor::DimBlack as usize).min(7)], self.bg),
            },
        }
    }
}

fn dim(c: Rgb, bg: Rgb) -> Rgb {
    let m = |a: u8, b: u8| ((a as u16 * 3 + b as u16 * 2) / 5) as u8;
    Rgb { r: m(c.r, bg.r), g: m(c.g, bg.g), b: m(c.b, bg.b) }
}

impl Look {
    pub fn new(p: &Profile, scheme: &Scheme) -> Self {
        let or = |o: Option<SColor>, d: SColor| o.unwrap_or(d).rgb();
        Look {
            fg: or(p.foreground, scheme.foreground),
            bg: or(p.background, scheme.background),
            cursor: or(p.cursor_color, scheme.cursor),
            selection: or(p.selection_background, scheme.selection),
            table: scheme.table.map(SColor::rgb),
            intense: p.intense_text_style,
            adjust: p.adjust_indistinguishable_colors,
            cursor_shape: p.cursor_shape,
            cursor_height: p.cursor_height.clamp(1, 100),
        }
    }
    pub fn for_profile(p: &Profile, s: &Settings, dark: bool) -> Self {
        Self::new(p, s.scheme(&p.scheme_name(dark)))
    }

    /// The colors programs see when they ask, indexed as alacritty_terminal does.
    pub fn palette(&self) -> Vec<Rgb> {
        let mut v = xterm_table(&self.table);
        v.extend([self.fg, self.bg, self.cursor]);
        v
    }

    pub fn resolve(&self, term: &Term) -> Resolved {
        let set = term.colors();
        let mut table = xterm_table(&self.table);
        for (i, c) in table.iter_mut().enumerate() {
            if let Some(o) = set[i] {
                *c = o;
            }
        }
        let named = |n: NamedColor, d: Rgb| set[n].unwrap_or(d);
        Resolved {
            fg: named(NamedColor::Foreground, self.fg),
            bg: named(NamedColor::Background, self.bg),
            cursor: named(NamedColor::Cursor, self.cursor),
            selection: self.selection,
            table,
        }
    }

    /// The selection as HTML, keeping its colors.
    pub fn html(&self, term: &Term, font: &Font) -> Option<String> {
        let range = term.selection.as_ref()?.to_range(term)?;
        let r = self.resolve(term);
        let hex = |c: Rgb| format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
        let mut out = format!(
            "<pre style=\"background:{};font-family:'{}',monospace;font-size:{}pt\">",
            hex(r.bg),
            font.face.replace(['\'', '"', '<'], ""),
            font.size
        );
        for l in range.start.line.0..=range.end.line.0 {
            let row = &term.grid()[Line(l)];
            let last = (0..term.columns())
                .rev()
                .find(|c| range.contains(Point::new(Line(l), Column(*c))) && row[Column(*c)].c != ' ')
                .map_or(0, |c| c + 1);
            let mut style = None;
            for c in 0..last {
                let cell = &row[Column(c)];
                if !range.contains(Point::new(Line(l), Column(c))) || cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                let now = (self.cell_colors(cell, &r), self.style(cell.flags));
                if style != Some(now) {
                    out += if style.is_some() { "</span>" } else { "" };
                    let extra =
                        [if now.1 & 1 != 0 { ";font-weight:bold" } else { "" }, if now.1 & 2 != 0 { ";font-style:italic" } else { "" }]
                            .concat();
                    out += &format!("<span style=\"color:{};background:{}{extra}\">", hex(now.0.0), hex(now.0.1));
                    style = Some(now);
                }
                match cell.c {
                    '<' => out += "&lt;",
                    '&' => out += "&amp;",
                    c => out.push(c),
                }
                out.extend(cell.zerowidth().unwrap_or(&[]));
            }
            out += if style.is_some() { "</span>\n" } else { "\n" };
        }
        Some(out + "</pre>")
    }

    fn style(&self, f: Flags) -> u8 {
        let bold = f.contains(Flags::BOLD) && matches!(self.intense, IntenseText::Bold | IntenseText::All);
        bold as u8 | (f.contains(Flags::ITALIC) as u8) << 1
    }

    fn cell_colors(&self, cell: &alacritty_terminal::term::cell::Cell, r: &Resolved) -> (Rgb, Rgb) {
        let mut fgc = cell.fg;
        if cell.flags.contains(Flags::BOLD) && matches!(self.intense, IntenseText::Bright | IntenseText::All) {
            fgc = match fgc {
                Color::Named(n) if (n as usize) < 8 => Color::Indexed(n as u8 + 8),
                Color::Indexed(i) if i < 8 => Color::Indexed(i + 8),
                c => c,
            };
        }
        let (mut fg, mut bg) = (r.get(fgc), r.get(cell.bg));
        if cell.flags.contains(Flags::DIM) {
            fg = dim(fg, bg);
        }
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        let adjust = match self.adjust {
            AdjustColors::Always => true,
            AdjustColors::Indexed => !matches!((cell.fg, cell.bg), (Color::Spec(_), _) | (_, Color::Spec(_))),
            _ => false,
        };
        if adjust && fg != bg {
            fg = readable(fg, bg);
        }
        (fg, bg)
    }
}

/// Nudge `fg` toward white or black until it can be read on `bg`.
fn readable(fg: Rgb, bg: Rgb) -> Rgb {
    let target = if luminance(bg) < 0.18 { 255.0 } else { 0.0 };
    let mut c = fg;
    for i in 1..=10 {
        if contrast(c, bg) >= 3.0 {
            break;
        }
        let mix = |v: u8| (v as f32 + (target - v as f32) * i as f32 / 10.0) as u8;
        c = Rgb { r: mix(fg.r), g: mix(fg.g), b: mix(fg.b) };
    }
    c
}

fn xterm_table(base: &[Rgb; 16]) -> Vec<Rgb> {
    let mut v = base.to_vec();
    let lvl = |i: u32| if i == 0 { 0 } else { (55 + 40 * i) as u8 };
    v.extend((0..216).map(|i| Rgb { r: lvl(i / 36), g: lvl(i / 6 % 6), b: lvl(i % 6) }));
    v.extend((0..24).map(|i| Rgb { r: 8 + 10 * i, g: 8 + 10 * i, b: 8 + 10 * i }));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_are_pictures_and_symbols_are_text() {
        let mut fs = FontSystem::new();
        for c in ["🤖", "✅", "🟢", "👨\u{200d}👩\u{200d}👧", "🇺🇸", "❤\u{fe0f}"] {
            assert!(fallback_font(&mut fs, c).is_none(), "{c}");
            let g = draw_emoji(&mut fs, c, 20.0).unwrap_or_else(|| panic!("no picture of {c}"));
            let [w, h] = g.bitmap.image.resolution();
            assert!(g.bitmap.is_color && w.max(h) >= 10 && w.max(h) <= 40 && g.advance_px > 10.0, "{c}: {w}x{h}, {}", g.advance_px);
            assert!(g.bitmap.image.pixels().iter().any(|p| p.a() == 255), "{c}");
        }
        for c in ["✳", "✻", "日", "⚠"] {
            let f = fallback_font(&mut fs, c).unwrap_or_else(|| panic!("no font for {c}"));
            assert!(!f.name.contains("Emoji"), "{c} is from {}", f.name);
        }
        // Nothing has these
        assert!(fallback_font(&mut fs, "\u{10fffd}").is_none() && fallback_font(&mut fs, "").is_none());
        assert!(draw_emoji(&mut fs, "a", 20.0).is_none() && draw_emoji(&mut fs, "", 20.0).is_none());
    }

    #[test]
    fn xterm_colors() {
        let t = xterm_table(&[Rgb { r: 0, g: 0, b: 0 }; 16]);
        assert_eq!(t.len(), 256);
        assert_eq!((t[16], t[196], t[231]), (Rgb { r: 0, g: 0, b: 0 }, Rgb { r: 255, g: 0, b: 0 }, Rgb { r: 255, g: 255, b: 255 }));
        assert_eq!(t[255], Rgb { r: 238, g: 238, b: 238 });
    }

    #[test]
    fn adjusts_unreadable_text() {
        let (bg, fg) = (Rgb { r: 12, g: 12, b: 12 }, Rgb { r: 0, g: 0, b: 90 });
        assert!(contrast(fg, bg) < 3.0);
        assert!(contrast(readable(fg, bg), bg) >= 3.0);
    }

    #[test]
    fn every_shaped_glyph_belongs_to_a_cell() {
        let mut e = Engine::new();
        let f = e.face(&Font::default(), 1.0, 1.0);
        let m = e.metrics(f);
        assert!(m.w >= 5.0 && m.h > m.w && m.baseline < m.h, "{m:?}");
        let g = e.shape(f, 0, "a->b=é");
        assert_eq!(g.len(), 6);
        assert!(g.iter().all(|g| g.start < 8));
    }
}
