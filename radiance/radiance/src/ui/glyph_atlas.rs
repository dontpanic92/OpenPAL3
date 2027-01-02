//! Bounded packing and residency for grayscale UI glyphs.
//!
//! Text layout and rasterization do not depend on residency. The renderer owns the physical
//! texture slots and upload synchronization; this cache only returns locations for drawing.

use std::{collections::HashMap, error::Error, num::NonZeroU64};

use super::glyph_rasterizer::{GlyphFace, RasterError, RasterGlyph, RasterSize};
use crate::rendering::{ComponentFactory, GlyphAtlasPage, GlyphAtlasTextureId};

/// A rasterization identity, not a text layout key. Distinct rasterizer settings must use
/// distinct font instance IDs.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct GlyphKey {
    pub font_instance: u32,
    pub glyph_id: u16,
    pub size: RasterSize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AtlasRegion {
    pub page: usize,
    pub origin: [u16; 2],
    pub extent: [u16; 2],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AtlasGlyph {
    pub region: AtlasRegion,
    /// Pixel offset from the pen's baseline, positive down/right.
    pub offset: [i32; 2],
}

#[derive(Debug, Eq, PartialEq)]
pub enum InsertError<E> {
    InvalidBitmap,
    GlyphTooLarge,
    /// No room without invalidating glyphs referenced by this frame or unfinished work.
    Full,
    Upload(E),
}

pub struct GlyphAtlas {
    extent: [u16; 2],
    pages: Vec<Page>,
    entries: HashMap<GlyphKey, AtlasGlyph>,
    last_submission: u64,
}

/// Owns the renderer's texture slots for a glyph atlas. Slots are allocated lazily
/// and retain their texture IDs when the atlas recycles their contents.
pub struct RenderedGlyphAtlas {
    atlas: GlyphAtlas,
    pages: Vec<Option<Box<dyn GlyphAtlasPage>>>,
}

#[derive(Clone, Copy, Debug)]
pub struct RenderedGlyph {
    pub texture: GlyphAtlasTextureId,
    pub uv: [f32; 4],
    pub offset: [i32; 2],
    pub extent: [u16; 2],
}

#[derive(Debug)]
pub enum RenderGlyphError {
    Raster(RasterError),
    Insert(InsertError<Box<dyn Error>>),
}

impl RenderedGlyphAtlas {
    pub fn new(extent: [u16; 2], page_count: usize) -> Option<Self> {
        Some(Self {
            atlas: GlyphAtlas::new(extent, page_count)?,
            pages: (0..page_count).map(|_| None).collect(),
        })
    }

    pub(super) fn allocated_texel_bytes(&self) -> u64 {
        let [width, height] = self.atlas.extent.map(u64::from);
        width * height * self.pages.iter().flatten().count() as u64
    }

    pub fn begin_frame<'a>(
        &'a mut self,
        submission: NonZeroU64,
        completed: u64,
        factory: &'a dyn ComponentFactory,
    ) -> Option<RenderedGlyphFrame<'a>> {
        let extent = self.atlas.extent;
        Some(RenderedGlyphFrame {
            factory,
            extent,
            atlas: self.atlas.begin_frame(submission, completed)?,
            pages: &mut self.pages,
        })
    }

    /// For backends whose page uploads synchronously order writes after all
    /// previously submitted draws. Call only when older draw lists have been
    /// submitted or abandoned; they must not be submitted after this frame.
    pub(crate) fn begin_ordered_frame<'a>(
        &'a mut self,
        submission: NonZeroU64,
        factory: &'a dyn ComponentFactory,
    ) -> Option<RenderedGlyphFrame<'a>> {
        let serial = submission.get();
        if serial < self.atlas.last_submission {
            return None;
        }
        self.atlas.last_submission = serial;
        Some(RenderedGlyphFrame {
            factory,
            extent: self.atlas.extent,
            atlas: GlyphAtlasFrame {
                atlas: &mut self.atlas,
                submission: serial,
                completed: serial - 1,
            },
            pages: &mut self.pages,
        })
    }
}

pub struct RenderedGlyphFrame<'a> {
    factory: &'a dyn ComponentFactory,
    extent: [u16; 2],
    atlas: GlyphAtlasFrame<'a>,
    pages: &'a mut [Option<Box<dyn GlyphAtlasPage>>],
}

impl RenderedGlyphFrame<'_> {
    /// Check residency without protecting the page from eviction.
    pub fn contains(&self, key: GlyphKey) -> bool {
        self.atlas.contains(key)
    }

    pub(super) fn peek(&self, key: GlyphKey) -> Option<RenderedGlyph> {
        Some(self.rendered(*self.atlas.atlas.entries.get(&key)?))
    }

    /// Protect a resident glyph's page before admitting misses for this run.
    pub(super) fn pin(&mut self, key: GlyphKey) -> bool {
        self.atlas.get(key).is_some()
    }

    /// Resolve a visible glyph for this frame. Whitespace returns no quad. The
    /// result is only valid for this submission, not for retained layout.
    pub fn resolve(
        &mut self,
        key: GlyphKey,
        face: &GlyphFace,
    ) -> Result<Option<RenderedGlyph>, RenderGlyphError> {
        let cached = if let Some(glyph) = self.atlas.get(key) {
            glyph
        } else {
            let Some(glyph) = face
                .rasterize(key.glyph_id, key.size, self.atlas.max_glyph_extent())
                .map_err(RenderGlyphError::Raster)?
            else {
                return Ok(None);
            };
            self.atlas
                .insert(key, glyph, |region, coverage| {
                    let slot = &mut self.pages[region.page];
                    if slot.is_none() {
                        *slot = Some(self.factory.create_glyph_atlas_page(self.extent)?);
                    }
                    slot.as_mut()
                        .unwrap()
                        .upload(region.origin, region.extent, coverage)
                })
                .map_err(RenderGlyphError::Insert)?
        };
        Ok(Some(self.rendered(cached)))
    }

    fn rendered(&self, cached: AtlasGlyph) -> RenderedGlyph {
        let region = cached.region;
        let [x, y] = region.origin;
        let [w, h] = region.extent;
        let [page_w, page_h] = self.extent.map(f32::from);
        RenderedGlyph {
            texture: self.pages[region.page].as_ref().unwrap().texture_id(),
            uv: [
                f32::from(x) / page_w,
                f32::from(y) / page_h,
                f32::from(x + w) / page_w,
                f32::from(y + h) / page_h,
            ],
            offset: cached.offset,
            extent: region.extent,
        }
    }
}

#[derive(Default)]
struct Page {
    shelf: Shelf,
    last_use: u64,
    keys: Vec<GlyphKey>,
}

#[derive(Clone, Copy, Default)]
struct Shelf {
    x: u16,
    y: u16,
    height: u16,
}

impl Shelf {
    fn fit(mut self, [w, h]: [u16; 2], [width, height]: [u16; 2]) -> Option<([u16; 2], Self)> {
        if w > width.checked_sub(self.x)? {
            self.x = 0;
            self.y = self.y.checked_add(self.height)?;
            self.height = 0;
        }
        if h > height.checked_sub(self.y)? {
            return None;
        }
        let origin = [self.x, self.y];
        self.x += w;
        self.height = self.height.max(h);
        Some((origin, self))
    }
}

impl GlyphAtlas {
    /// `page_count` is the maximum number of physical texture slots, including in-flight pages.
    /// The backend must not create extra backing textures for a slot if enforcing a hard budget.
    pub fn new(extent: [u16; 2], page_count: usize) -> Option<Self> {
        if page_count == 0 || extent.into_iter().any(|dimension| dimension < 3) {
            return None;
        }
        Some(Self {
            extent,
            pages: (0..page_count).map(|_| Page::default()).collect(),
            entries: HashMap::new(),
            last_submission: 0,
        })
    }

    /// Reserve the next submission serial. `completed` is the highest serial for which the
    /// backend knows all earlier atlas uses are finished (or were never submitted).
    /// Returns `None` for an out-of-order or already completed submission.
    pub fn begin_frame(
        &mut self,
        submission: NonZeroU64,
        completed: u64,
    ) -> Option<GlyphAtlasFrame<'_>> {
        let submission = submission.get();
        if submission <= self.last_submission || submission <= completed {
            return None;
        }
        self.last_submission = submission;
        Some(GlyphAtlasFrame {
            atlas: self,
            submission,
            completed,
        })
    }
}

pub struct GlyphAtlasFrame<'a> {
    atlas: &'a mut GlyphAtlas,
    submission: u64,
    completed: u64,
}

impl GlyphAtlasFrame<'_> {
    /// Largest raster bitmap that can fit on an empty page, excluding padding.
    pub fn max_glyph_extent(&self) -> [u16; 2] {
        self.atlas.extent.map(|n| n - 2)
    }

    /// Check residency without protecting the page from eviction.
    pub fn contains(&self, key: GlyphKey) -> bool {
        self.atlas.entries.contains_key(&key)
    }

    /// Look up a glyph and protect its page until this frame finishes. Do not retain returned
    /// locations across frames without looking them up again.
    pub fn get(&mut self, key: GlyphKey) -> Option<AtlasGlyph> {
        let glyph = *self.atlas.entries.get(&key)?;
        self.atlas.pages[glyph.region.page].last_use = self.submission;
        Some(glyph)
    }

    /// Insert visible coverage and protect the page for this frame. The upload region includes a
    /// transparent one-pixel border; returned coordinates exclude it. The backend must order the
    /// upload before sampling it and synchronize writes even when appending to an existing page.
    pub fn insert<E>(
        &mut self,
        key: GlyphKey,
        glyph: RasterGlyph,
        upload: impl FnOnce(AtlasRegion, &[u8]) -> Result<(), E>,
    ) -> Result<AtlasGlyph, InsertError<E>> {
        if let Some(glyph) = self.get(key) {
            return Ok(glyph);
        }
        let RasterGlyph { offset, bitmap } = glyph;
        let [w, h] = bitmap.extent;
        if w == 0 || h == 0 || bitmap.coverage.len() != usize::from(w) * usize::from(h) {
            return Err(InsertError::InvalidBitmap);
        }
        let [max_w, max_h] = self.max_glyph_extent();
        if w > max_w || h > max_h {
            return Err(InsertError::GlyphTooLarge);
        }
        let extent = self.atlas.extent;
        let padded = [w + 2, h + 2];
        let placement = self
            .atlas
            .pages
            .iter()
            .enumerate()
            .find_map(|(index, page)| {
                let (origin, shelf) = page.shelf.fit(padded, extent)?;
                Some((index, origin, shelf, false))
            })
            .or_else(|| {
                let (index, _) = self
                    .atlas
                    .pages
                    .iter()
                    .enumerate()
                    .filter(|(_, page)| page.last_use <= self.completed)
                    .min_by_key(|(_, page)| page.last_use)?;
                let (origin, shelf) = Shelf::default().fit(padded, extent)?;
                Some((index, origin, shelf, true))
            })
            .ok_or(InsertError::Full)?;
        let (index, [x, y], shelf, recycle) = placement;
        let page = &mut self.atlas.pages[index];
        if recycle {
            crate::perf::count("ui.glyph_atlas_evicted_glyphs", page.keys.len() as u64);
            // An upload error may leave the old pixels partially overwritten.
            for key in page.keys.drain(..) {
                self.atlas.entries.remove(&key);
            }
            page.shelf = Shelf::default();
        }
        let stride = usize::from(padded[0]);
        let mut pixels = vec![0; stride * usize::from(padded[1])];
        for (row, src) in bitmap.coverage.chunks_exact(usize::from(w)).enumerate() {
            let offset = (row + 1) * stride + 1;
            pixels[offset..offset + src.len()].copy_from_slice(src);
        }
        upload(
            AtlasRegion {
                page: index,
                origin: [x, y],
                extent: padded,
            },
            &pixels,
        )
        .map_err(InsertError::Upload)?;
        let glyph = AtlasGlyph {
            region: AtlasRegion {
                page: index,
                origin: [x + 1, y + 1],
                extent: bitmap.extent,
            },
            offset,
        };
        page.shelf = shelf;
        page.last_use = self.submission;
        page.keys.push(key);
        self.atlas.entries.insert(key, glyph);
        Ok(glyph)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::glyph_rasterizer::GlyphBitmap;

    fn key(glyph_id: u16) -> GlyphKey {
        GlyphKey {
            font_instance: 1,
            glyph_id,
            size: RasterSize::from_pixels(1.).unwrap(),
        }
    }

    fn bitmap() -> RasterGlyph {
        RasterGlyph {
            offset: [1, -1],
            bitmap: GlyphBitmap {
                extent: [1, 1],
                coverage: vec![212],
            },
        }
    }

    fn frame(atlas: &mut GlyphAtlas, serial: u64, completed: u64) -> GlyphAtlasFrame<'_> {
        atlas
            .begin_frame(NonZeroU64::new(serial).unwrap(), completed)
            .unwrap()
    }

    #[test]
    fn uploads_padded_coverage_only_on_miss() {
        let mut atlas = GlyphAtlas::new([6, 3], 1).unwrap();
        let mut frame = frame(&mut atlas, 1, 0);
        let a = frame
            .insert::<()>(key(1), bitmap(), |region, coverage| {
                assert_eq!(region.origin, [0, 0]);
                assert_eq!(region.extent, [3, 3]);
                assert_eq!(coverage, [0, 0, 0, 0, 212, 0, 0, 0, 0]);
                Ok(())
            })
            .unwrap();
        let b = frame.insert::<()>(key(2), bitmap(), |_, _| Ok(())).unwrap();
        assert_eq!((a.region.origin, b.region.origin), ([1, 1], [4, 1]));
        assert_eq!(
            frame.insert::<()>(key(1), bitmap(), |_, _| panic!("cache hit uploaded")),
            Ok(a)
        );
    }

    #[test]
    fn recycles_only_the_least_recently_used_completed_page() {
        let mut atlas = GlyphAtlas::new([3, 3], 2).unwrap();
        let mut first = frame(&mut atlas, 1, 0);
        let a = first.insert::<()>(key(1), bitmap(), |_, _| Ok(())).unwrap();
        let b = first.insert::<()>(key(2), bitmap(), |_, _| Ok(())).unwrap();
        assert_eq!(
            first.insert::<()>(key(3), bitmap(), |_, _| Ok(())),
            Err(InsertError::Full)
        );
        let mut second = frame(&mut atlas, 2, 0);
        assert_eq!(second.get(key(1)), Some(a));
        assert_eq!(
            second.insert::<()>(key(3), bitmap(), |_, _| Ok(())),
            Err(InsertError::Full)
        );
        let mut third = frame(&mut atlas, 3, 2);
        assert_eq!(
            third
                .insert::<()>(key(3), bitmap(), |_, _| Ok(()))
                .unwrap()
                .region
                .page,
            b.region.page
        );
        assert_eq!(third.get(key(2)), None);
        assert_eq!(third.get(key(1)), Some(a));
    }

    #[test]
    fn failed_recycled_upload_leaves_neither_old_nor_new_glyph_resident() {
        let mut atlas = GlyphAtlas::new([3, 3], 1).unwrap();
        frame(&mut atlas, 1, 0)
            .insert::<()>(key(1), bitmap(), |_, _| Ok(()))
            .unwrap();
        let mut second = frame(&mut atlas, 2, 1);
        assert_eq!(
            second.insert(key(2), bitmap(), |_, _| Err("upload")),
            Err(InsertError::Upload("upload"))
        );
        assert_eq!(second.get(key(1)), None);
        assert_eq!(second.get(key(2)), None);
        assert!(second.insert::<()>(key(2), bitmap(), |_, _| Ok(())).is_ok());
    }
}
