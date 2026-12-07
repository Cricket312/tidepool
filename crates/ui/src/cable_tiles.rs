//! Patchbay cables drawn once into picture tiles.
//!
//! With one drawn item per cable, the renderer drew every cable again on each
//! frame: scrolling a 48 x 24 mix cost ~40 ms a frame (measured). Here the
//! cables are drawn with tiny-skia into square tiles, only where the canvas
//! can be seen, so scrolling just moves pictures. A tile is drawn again only
//! when a cable crossing it changes, and tiles are freed when they leave the
//! view or the patchbay closes (memory follows the window, not the mix).

use std::collections::HashMap;

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tiny_skia::{FillRule, Paint, Path, PathBuilder, PixmapMut, Stroke, Transform};

/// Tile side, in canvas pixels (logical; drawn at the window's scale).
pub const TILE: f32 = 256.0;
/// The view assumed until the patchbay reports its size.
const DEFAULT_VIEW: (f32, f32) = (2560.0, 1600.0);

/// One cable as drawn: its cubic curve, colour (RGBA, not premultiplied) and
/// stroke width, in canvas pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Ink {
    pub p: [(f32, f32); 4],
    pub rgba: [u8; 4],
    pub width: f32,
}

impl Ink {
    /// Bounds (x0, y0, x1, y1), padded for the stroke. The curve lies
    /// inside its control points.
    fn bounds(&self) -> (f32, f32, f32, f32) {
        let pad = self.width + 1.0;
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in &self.p {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
        (x0 - pad, y0 - pad, x1 + pad, y1 + pad)
    }

    fn crosses(&self, (c, r): Key) -> bool {
        let (x0, y0, x1, y1) = self.bounds();
        let (tx, ty) = (c as f32 * TILE, r as f32 * TILE);
        x1 >= tx && x0 <= tx + TILE && y1 >= ty && y0 <= ty + TILE
    }

    /// The stroke's outline, made once and filled into every tile it crosses.
    fn outline(&self, scale: f32) -> Option<Path> {
        let [a, b, c, d] = self.p;
        let mut pb = PathBuilder::new();
        pb.move_to(a.0, a.1);
        pb.cubic_to(b.0, b.1, c.0, c.1, d.0, d.1);
        let stroke = Stroke { width: self.width, ..Default::default() };
        pb.finish()?.stroke(&stroke, scale)
    }

    /// Identity for comparing two sets of cables (floats by their bits).
    fn id(&self) -> ([u32; 8], [u8; 4], u32) {
        let mut p = [0u32; 8];
        for (i, &(x, y)) in self.p.iter().enumerate() {
            (p[2 * i], p[2 * i + 1]) = (x.to_bits(), y.to_bits());
        }
        (p, self.rgba, self.width.to_bits())
    }
}

/// A tile by (column, row) on the canvas.
pub type Key = (i32, i32);

#[derive(Default)]
pub struct CableTiles {
    inks: Vec<Ink>,
    /// Canvas size.
    size: (f32, f32),
    /// The window scale the tiles were drawn at.
    scale: f32,
    /// Visible part of the canvas (x, y, w, h); None while the patchbay is
    /// closed.
    view: Option<(f32, f32, f32, f32)>,
    /// Drawn tiles; None where no cable shows.
    tiles: HashMap<Key, Option<Image>>,
    /// Tiles last handed to the window, in order.
    shown: Vec<Key>,
    /// A shown tile was drawn again since.
    redrawn: bool,
}

impl CableTiles {
    /// New cables: forget only the tiles where something changed.
    pub fn set_inks(&mut self, inks: Vec<Ink>, size: (f32, f32)) {
        self.size = size;
        if inks == self.inks {
            return;
        }
        let mut count: HashMap<_, i32> = HashMap::new();
        for i in &self.inks {
            *count.entry(i.id()).or_default() += 1;
        }
        for i in &inks {
            *count.entry(i.id()).or_default() -= 1;
        }
        // Cables in one set but not the other (also one of two identical).
        let changed: Vec<&Ink> = self.inks.iter().chain(&inks).filter(|i| count.get(&i.id()).is_some_and(|&n| n != 0)).collect();
        let before = self.tiles.len();
        self.tiles.retain(|&k, _| !changed.iter().any(|i| i.crosses(k)));
        self.redrawn |= self.tiles.len() != before;
        self.inks = inks;
    }

    /// The patchbay scrolled, resized, opened (Some) or closed (None).
    pub fn set_view(&mut self, view: Option<(f32, f32, f32, f32)>) {
        self.view = view;
    }

    /// Tiles in a part of the canvas.
    fn range(&self, (x, y, w, h): (f32, f32, f32, f32)) -> impl Iterator<Item = Key> {
        let (w, h) = if w <= 0.0 || h <= 0.0 { DEFAULT_VIEW } else { (w, h) };
        let cols = (self.size.0 / TILE).ceil() as i32;
        let rows = (self.size.1 / TILE).ceil() as i32;
        let span = |a: f32, len: f32, n: i32| {
            let first = (a / TILE).floor() as i32;
            let last = ((a + len) / TILE).ceil() as i32 - 1;
            first.max(0)..=last.min(n - 1)
        };
        let (cs, rs) = (span(x, w, cols), span(y, h, rows));
        rs.flat_map(move |r| cs.clone().map(move |c| (c, r)))
    }

    /// Draw what the view needs and drop the rest (drawing a tile again
    /// costs less than keeping it). Returns the tiles to show when they
    /// changed, else None.
    pub fn update(&mut self, scale: f32) -> Option<Vec<(Key, Image)>> {
        let Some(view) = self.view else {
            self.tiles.clear();
            self.redrawn = false;
            if self.shown.is_empty() {
                return None;
            }
            self.shown.clear();
            return Some(Vec::new());
        };
        if scale != self.scale {
            self.scale = scale;
            self.tiles.clear();
            self.redrawn = true;
        }
        let need: Vec<Key> = self.range(view).collect();
        let missing: Vec<Key> = need.iter().copied().filter(|k| !self.tiles.contains_key(k)).collect();
        if !missing.is_empty() {
            // Each cable's outline is made once, then filled per tile.
            let crossing: Vec<(&Ink, Option<Path>)> = self
                .inks
                .iter()
                .filter(|i| missing.iter().any(|&k| i.crosses(k)))
                .map(|i| (i, i.outline(scale)))
                .collect();
            for k in missing {
                let here: Vec<(&Ink, &Path)> = crossing.iter().filter(|(i, _)| i.crosses(k)).filter_map(|(i, o)| o.as_ref().map(|o| (*i, o))).collect();
                self.tiles.insert(k, draw_tile(&here, k, scale));
            }
        }
        self.tiles.retain(|k, _| need.contains(k));
        let shown: Vec<Key> = need.into_iter().filter(|k| matches!(self.tiles.get(k), Some(Some(_)))).collect();
        if shown == self.shown && !self.redrawn {
            return None;
        }
        self.redrawn = false;
        self.shown = shown;
        Some(self.shown.iter().filter_map(|k| self.tiles.get(k).cloned().flatten().map(|img| (*k, img))).collect())
    }
}

/// One tile with the cables crossing it, or None if nothing shows there.
fn draw_tile(inks: &[(&Ink, &Path)], (c, r): Key, scale: f32) -> Option<Image> {
    if inks.is_empty() {
        return None;
    }
    let px = (TILE * scale).round().max(1.0) as u32;
    let s = px as f32 / TILE;
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(px, px);
    {
        let mut pm = PixmapMut::from_bytes(buf.make_mut_bytes(), px, px)?;
        let t = Transform::from_scale(s, s).pre_translate(-(c as f32) * TILE, -(r as f32) * TILE);
        for (ink, outline) in inks {
            let mut paint = Paint::default();
            let [r, g, b, a] = ink.rgba;
            paint.set_color_rgba8(r, g, b, a);
            pm.fill_path(outline, &paint, FillRule::Winding, t, None);
        }
    }
    if buf.as_bytes().iter().all(|&b| b == 0) {
        return None;
    }
    Some(Image::from_rgba8_premultiplied(buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cable(y: f32) -> Ink {
        // Across the first two tile columns, on one row.
        Ink { p: [(20.0, y), (200.0, y), (300.0, y), (480.0, y)], rgba: [200, 100, 50, 255], width: 2.0 }
    }

    fn keys(t: &Option<Vec<(Key, Image)>>) -> Vec<Key> {
        t.as_ref().map(|v| v.iter().map(|(k, _)| *k).collect()).unwrap_or_default()
    }

    #[test]
    fn draws_only_tiles_with_cables() {
        let mut t = CableTiles::default();
        t.set_inks(vec![cable(100.0)], (1000.0, 1000.0));
        t.set_view(Some((0.0, 0.0, 1000.0, 1000.0)));
        let shown = t.update(1.0);
        assert_eq!(keys(&shown), vec![(0, 0), (1, 0)]);
        // The cable's colour is in the picture, premultiplied, at full scale.
        let img = &shown.unwrap()[0].1;
        let buf = img.to_rgba8_premultiplied().unwrap();
        assert_eq!(buf.width(), 256);
        let px = buf.as_slice()[100 * 256 + 128];
        assert_eq!((px.r, px.g, px.b, px.a), (200, 100, 50, 255));
        // Nothing new: nothing to hand over.
        assert!(t.update(1.0).is_none());
    }

    #[test]
    fn draws_at_the_window_scale() {
        let mut t = CableTiles::default();
        t.set_inks(vec![cable(100.0)], (1000.0, 1000.0));
        t.set_view(Some((0.0, 0.0, 600.0, 400.0)));
        let shown = t.update(1.5).unwrap();
        assert_eq!(shown[0].1.size().width, 384);
    }

    #[test]
    fn redraws_only_where_a_cable_changed() {
        let mut t = CableTiles::default();
        let far = Ink { p: [(20.0, 700.0), (200.0, 700.0), (300.0, 700.0), (480.0, 700.0)], ..cable(0.0) };
        t.set_inks(vec![cable(100.0), far.clone()], (1000.0, 1000.0));
        t.set_view(Some((0.0, 0.0, 1000.0, 1000.0)));
        t.update(1.0);
        assert_eq!(t.tiles.len(), 16);
        // Move the first cable: its row of tiles goes, the far one stays.
        t.set_inks(vec![cable(120.0), far], (1000.0, 1000.0));
        assert!(t.tiles.contains_key(&(0, 2)) && !t.tiles.contains_key(&(0, 0)));
        assert_eq!(keys(&t.update(1.0)), vec![(0, 0), (1, 0), (0, 2), (1, 2)]);
    }

    #[test]
    fn follows_the_view_and_frees_tiles() {
        let mut t = CableTiles::default();
        let long = Ink { p: [(20.0, 100.0), (2000.0, 100.0), (3000.0, 100.0), (4000.0, 100.0)], ..cable(0.0) };
        t.set_inks(vec![long], (4096.0, 512.0));
        t.set_view(Some((0.0, 0.0, 500.0, 500.0)));
        assert_eq!(keys(&t.update(1.0)), vec![(0, 0), (1, 0)]);
        // Scrolled far right: the tiles out of view are dropped.
        t.set_view(Some((3000.0, 0.0, 500.0, 500.0)));
        assert_eq!(keys(&t.update(1.0)), vec![(11, 0), (12, 0), (13, 0)]);
        assert!(!t.tiles.contains_key(&(0, 0)));
        assert!(t.tiles.keys().all(|&(c, _)| (11..=13).contains(&c)));
        // Closed: everything freed.
        t.set_view(None);
        assert_eq!(keys(&t.update(1.0)), Vec::<Key>::new());
        assert!(t.tiles.is_empty());
        assert!(t.update(1.0).is_none());
    }
}
