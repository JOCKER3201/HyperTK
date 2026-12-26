//! HyperTK, no upstream counterpart: the skyline packer of the glyph atlas
//! pages and the page bookkeeping (which glyph is where, least recently
//! used pages).

use std::collections::HashMap;

use hypertk_text::{GlyphFormat, GlyphKey};

/// Bottom-left skyline packing: the top edge of the used area is a list of
/// horizontal segments; a rectangle goes where its top ends lowest (ties:
/// leftmost), and the segments under it are replaced by its top edge.
#[derive(Clone, Debug)]
pub(crate) struct Skyline {
    width: u32,
    height: u32,
    /// Segments `(x, y, width)` from left to right, covering `0..width`.
    segments: Vec<(u32, u32, u32)>,
}

impl Skyline {
    pub fn new(width: u32, height: u32) -> Skyline {
        Skyline {
            width,
            height,
            segments: vec![(0, 0, width)],
        }
    }

    pub fn clear(&mut self) {
        self.segments.clear();
        self.segments.push((0, 0, self.width));
    }

    /// Places a `w × h` rectangle; returns its top-left corner.
    pub fn allocate(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        if w == 0 || h == 0 || w > self.width || h > self.height {
            return None;
        }
        let mut best: Option<(usize, u32, u32)> = None; // (segment, x, y)
        for i in 0..self.segments.len() {
            let x = self.segments[i].0;
            if x + w > self.width {
                break;
            }
            // The rectangle rests on the highest segment it spans.
            let mut y = 0;
            let mut covered = 0;
            let mut j = i;
            while covered < w {
                let (_, sy, sw) = self.segments[j];
                y = y.max(sy);
                covered += sw;
                j += 1;
            }
            if y + h > self.height {
                continue;
            }
            if best.is_none_or(|(_, _, by)| y < by) {
                best = Some((i, x, y));
            }
        }
        let (index, x, y) = best?;
        self.place(index, x, y + h, w);
        Some((x, y))
    }

    /// Replaces the skyline over `x..x + w` (starting at segment `index`)
    /// with a segment at height `top`.
    fn place(&mut self, index: usize, x: u32, top: u32, w: u32) {
        let end = x + w;
        let i = index;
        let mut tail: Option<(u32, u32, u32)> = None;
        while i < self.segments.len() {
            let (sx, sy, sw) = self.segments[i];
            if sx >= end {
                break;
            }
            let seg_end = sx + sw;
            self.segments.remove(i);
            if seg_end > end {
                tail = Some((end, sy, seg_end - end));
                break;
            }
        }
        let mut insert = vec![(x, top, w)];
        if let Some(t) = tail {
            insert.push(t);
        }
        for (k, seg) in insert.into_iter().enumerate() {
            self.segments.insert(index + k, seg);
        }
        // Merge neighbours of equal height.
        let mut k = 0;
        while k + 1 < self.segments.len() {
            let (ax, ay, aw) = self.segments[k];
            let (_, by, bw) = self.segments[k + 1];
            if ay == by {
                self.segments[k] = (ax, ay, aw + bw);
                self.segments.remove(k + 1);
            } else {
                k += 1;
            }
        }
    }
}

/// Where a rasterised glyph lives.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct GlyphSlot {
    /// Index into [`Atlas::pages`].
    pub page: usize,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
}

/// One atlas page: a texture of the renderer plus its packer.
pub(crate) struct Page {
    pub format: GlyphFormat,
    pub texture: u64,
    pub packer: Skyline,
    pub last_used: u64,
}

/// The glyph cache: pages per format and the slot of every glyph (`None`
/// for glyphs without an image, such as spaces).
pub(crate) struct Atlas {
    pub size: u32,
    pub pages: Vec<Page>,
    pub glyphs: HashMap<GlyphKey, Option<GlyphSlot>>,
}

/// Pages per format before the least recently used one is recycled.
pub(crate) const MAX_PAGES_PER_FORMAT: usize = 4;

/// Gap between glyphs, so that filtering never reads a neighbour.
pub(crate) const PADDING: u32 = 1;

impl Atlas {
    pub fn new(size: u32) -> Atlas {
        Atlas {
            size,
            pages: Vec::new(),
            glyphs: HashMap::new(),
        }
    }

    /// Finds room for a `w × h` glyph in an existing page of `format`.
    pub fn allocate(&mut self, format: GlyphFormat, w: u32, h: u32) -> Option<(usize, u32, u32)> {
        for (i, page) in self.pages.iter_mut().enumerate() {
            if page.format != format {
                continue;
            }
            if let Some((x, y)) = page.packer.allocate(w + PADDING, h + PADDING) {
                return Some((i, x, y));
            }
        }
        None
    }

    pub fn page_count(&self, format: GlyphFormat) -> usize {
        self.pages.iter().filter(|p| p.format == format).count()
    }

    /// The least recently used page of `format` not used in `frame`.
    pub fn eviction_candidate(&self, format: GlyphFormat, frame: u64) -> Option<usize> {
        self.pages
            .iter()
            .enumerate()
            .filter(|(_, p)| p.format == format && p.last_used < frame)
            .min_by_key(|(_, p)| p.last_used)
            .map(|(i, _)| i)
    }

    /// Removes the pages `remove` selects (with their glyphs); returns
    /// their textures.
    pub fn remove_pages(&mut self, mut remove: impl FnMut(&Page) -> bool) -> Vec<u64> {
        let mut removed = Vec::new();
        let mut remap = Vec::with_capacity(self.pages.len());
        let mut kept = Vec::new();
        for page in self.pages.drain(..) {
            if remove(&page) {
                removed.push(page.texture);
                remap.push(None);
            } else {
                remap.push(Some(kept.len()));
                kept.push(page);
            }
        }
        self.pages = kept;
        self.glyphs.retain(|_, slot| match slot {
            None => true,
            Some(s) => match remap[s.page] {
                Some(page) => {
                    s.page = page;
                    true
                }
                None => false,
            },
        });
        removed
    }

    /// Empties a page: its glyphs are rasterised again when next drawn.
    pub fn evict(&mut self, page: usize) {
        self.pages[page].packer.clear();
        self.glyphs
            .retain(|_, slot| slot.is_none_or(|s| s.page != page));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlaps(a: (u32, u32, u32, u32), b: (u32, u32, u32, u32)) -> bool {
        a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
    }

    #[test]
    fn skyline_packs_without_overlap() {
        let mut sky = Skyline::new(64, 64);
        let mut placed = Vec::new();
        let sizes = [
            (10, 12),
            (20, 5),
            (7, 7),
            (30, 9),
            (64, 3),
            (5, 20),
            (13, 13),
        ];
        for &(w, h) in sizes.iter().cycle().take(20) {
            if let Some((x, y)) = sky.allocate(w, h) {
                let r = (x, y, w, h);
                assert!(x + w <= 64 && y + h <= 64);
                for &other in &placed {
                    assert!(!overlaps(r, other), "{r:?} overlaps {other:?}");
                }
                placed.push(r);
            }
        }
        assert!(placed.len() >= 10);
    }

    #[test]
    fn skyline_prefers_lowest_position() {
        let mut sky = Skyline::new(10, 10);
        assert_eq!(sky.allocate(5, 4), Some((0, 0)));
        assert_eq!(sky.allocate(5, 2), Some((5, 0)));
        // Lowest top: on the right segment (height 2).
        assert_eq!(sky.allocate(5, 2), Some((5, 2)));
        assert_eq!(sky.allocate(10, 7), None);
        assert_eq!(sky.allocate(10, 6), Some((0, 4)));
        sky.clear();
        assert_eq!(sky.allocate(10, 10), Some((0, 0)));
    }
}
