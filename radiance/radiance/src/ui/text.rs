//! Unified text layout, explicit font fallback, and batched glyph residency.
//!
//! Measurement and rendering share [`TextLayout`] directly so glyph atlas
//! residency, eviction, or upload errors never change line breaks, alignment,
//! or pagination.

use std::{
    collections::{HashMap, hash_map::Entry},
    error::Error,
    num::NonZeroU64,
    rc::Rc,
};

use crate::{
    rendering::{ComponentFactory, GlyphAtlasPage, GlyphAtlasTextureId, UploadBatchGuard},
    ui::{
        glyph_atlas::{GlyphKey, InsertError, RenderGlyphError, RenderedGlyph, RenderedGlyphAtlas},
        glyph_rasterizer::{GlyphFace, RasterSize},
    },
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct UiTextFaceId(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextConstraints {
    pub wrap_width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PositionedGlyph {
    pub face_id: UiTextFaceId,
    pub glyph_id: u16,
    pub x: f32,
    pub has_ink: bool,
    pub uses_replacement: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextLine {
    pub glyphs: Vec<PositionedGlyph>,
    pub width: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextLayout {
    pub lines: Vec<TextLine>,
    pub bounds: [f32; 2],
    pub ascent: f32,
    pub line_height: f32,
    pub size: RasterSize,
}

impl TextLayout {
    pub fn bounds(&self) -> [f32; 2] {
        self.bounds
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiGlyphQuad {
    pub texture: GlyphAtlasTextureId,
    pub uv: [f32; 4],
    pub min: [f32; 2],
    pub max: [f32; 2],
}

#[derive(Debug)]
pub enum TextResolveError {
    FrameNotBegun,
    Upload(Box<dyn Error>),
}

type GlyphBounds = ([f32; 2], [f32; 2]);

fn ink_bounds(glyph: RenderedGlyph) -> GlyphBounds {
    let [x, y] = glyph.offset.map(|v| v as f32);
    let [w, h] = glyph.extent.map(f32::from);
    ([x, y], [x + w, y + h])
}

fn translate_bounds((min, max): GlyphBounds, [x, y]: [f32; 2]) -> GlyphBounds {
    ([min[0] + x, min[1] + y], [max[0] + x, max[1] + y])
}

fn overlaps((min, max): GlyphBounds, (clip_min, clip_max): GlyphBounds) -> bool {
    max[0] > clip_min[0] && min[0] < clip_max[0] && max[1] > clip_min[1] && min[1] < clip_max[1]
}

// A padded question mark independent of font size and of the evictable pages.
const REPLACEMENT_EXTENT: [u16; 2] = [8, 9];
const REPLACEMENT_UV: [f32; 4] = [1. / 8., 1. / 9., 6. / 8., 8. / 9.];

fn create_replacement(
    factory: &dyn ComponentFactory,
) -> Result<Box<dyn GlyphAtlasPage>, Box<dyn Error>> {
    let mut page = factory.create_glyph_atlas_page(REPLACEMENT_EXTENT)?;
    let coverage = b"........\
                     ..###...\
                     .#...#..\
                     ....#...\
                     ...#....\
                     ...#....\
                     ........\
                     ...#....\
                     ........"
        .map(|pixel| if pixel == b'#' { 255 } else { 0 });
    page.upload([0, 0], REPLACEMENT_EXTENT, &coverage)?;
    Ok(page)
}

/// Radiance-owned text layout and glyph residency service.
pub struct UiTextService {
    faces: Vec<GlyphFace>,
    fallback_chain: Vec<UiTextFaceId>,
    atlas: RenderedGlyphAtlas,
    replacement: Option<Box<dyn GlyphAtlasPage>>,
    factory: Rc<dyn ComponentFactory>,
    serial: u64,
    frame_uploads: FrameUploads,
}

#[derive(Default)]
enum FrameUploads {
    #[default]
    Immediate,
    Pending,
    Open(UploadBatchGuard),
    Unavailable,
}

impl UiTextService {
    pub fn new(factory: Rc<dyn ComponentFactory>) -> Self {
        Self::with_atlas_budget(factory, [512, 512], 4).expect("valid glyph atlas budget")
    }

    pub fn with_atlas_budget(
        factory: Rc<dyn ComponentFactory>,
        extent: [u16; 2],
        page_count: usize,
    ) -> Option<Self> {
        Some(Self {
            faces: Vec::new(),
            fallback_chain: Vec::new(),
            atlas: RenderedGlyphAtlas::new(extent, page_count)?,
            replacement: None,
            factory,
            serial: 0,
            frame_uploads: FrameUploads::Immediate,
        })
    }

    pub fn register_face(&mut self, bytes: &[u8]) -> Option<UiTextFaceId> {
        match GlyphFace::new(bytes.to_vec(), 0) {
            Ok(outline) => {
                let id = UiTextFaceId(self.faces.len() as u32);
                self.faces.push(outline);
                Some(id)
            }
            Err(error) => {
                log::warn!("register UI text face: {error}");
                None
            }
        }
    }

    /// Append a face to the explicit fallback chain if not already present.
    pub fn push_fallback(&mut self, face_id: UiTextFaceId) {
        if (face_id.0 as usize) < self.faces.len() && !self.fallback_chain.contains(&face_id) {
            self.fallback_chain.push(face_id);
        }
    }

    pub fn set_fallback_chain(&mut self, chain: Vec<UiTextFaceId>) {
        self.fallback_chain = chain
            .into_iter()
            .filter(|id| (id.0 as usize) < self.faces.len())
            .collect();
    }

    pub fn begin_frame(&mut self) {
        self.serial += 1;
    }

    pub(crate) fn begin_deferred_frame(&mut self) {
        self.begin_frame();
        self.frame_uploads = FrameUploads::Pending;
    }

    pub(crate) fn finish_deferred_frame(&mut self) {
        if let FrameUploads::Open(batch) = std::mem::take(&mut self.frame_uploads)
            && let Err(error) = batch.finish()
        {
            log::error!("finish frame glyph uploads: {error}");
        }
        if crate::perf::enabled() {
            let replacement_bytes = if self.replacement.is_some() {
                REPLACEMENT_EXTENT.map(u64::from).into_iter().product()
            } else {
                0
            };
            crate::perf::gauge(
                "ui.glyph_atlas_texel_bytes",
                self.atlas.allocated_texel_bytes() + replacement_bytes,
            );
        }
    }

    fn face(&self, id: UiTextFaceId) -> Option<&GlyphFace> {
        self.faces.get(id.0 as usize)
    }

    /// Resolve a character through `primary`, then the explicit fallback chain,
    /// then a guaranteed replacement glyph (`U+FFFD`, `'?'`, or `.notdef` 0).
    fn resolve_char(&self, primary: UiTextFaceId, ch: char) -> (UiTextFaceId, u16, bool) {
        let lookup = if ch == '\t' { ' ' } else { ch };
        if let Some(id) = self.face(primary).and_then(|f| f.glyph_id(lookup)) {
            return (primary, id, false);
        }
        for &fallback in &self.fallback_chain {
            if fallback != primary
                && let Some(id) = self.face(fallback).and_then(|f| f.glyph_id(lookup))
            {
                return (fallback, id, false);
            }
        }
        for replacement in ['\u{FFFD}', '?'] {
            if let Some(id) = self.face(primary).and_then(|f| f.glyph_id(replacement)) {
                return (primary, id, true);
            }
            for &fallback in &self.fallback_chain {
                if fallback != primary
                    && let Some(id) = self.face(fallback).and_then(|f| f.glyph_id(replacement))
                {
                    return (fallback, id, true);
                }
            }
        }
        (primary, 0, true)
    }

    fn glyph_step(
        &self,
        primary: UiTextFaceId,
        size: RasterSize,
        ch: char,
    ) -> (UiTextFaceId, u16, f32, bool) {
        let (face_id, glyph_id, uses_replacement) = self.resolve_char(primary, ch);
        let advance = self.face(face_id).map_or(0., |f| f.advance(glyph_id, size))
            * if ch == '\t' { 4. } else { 1. };
        (face_id, glyph_id, advance, uses_replacement)
    }

    /// Compute a backend-independent [`TextLayout`] used by both measurement
    /// and rendering.
    pub fn layout(
        &self,
        primary: UiTextFaceId,
        size: f32,
        constraints: TextConstraints,
        text: &str,
    ) -> Option<TextLayout> {
        if !size.is_finite() || size <= 0. || !constraints.wrap_width.is_finite() {
            return None;
        }
        let primary_face = self.face(primary)?;
        let size_key = RasterSize::from_pixels(size)?;
        let wrap = constraints.wrap_width;
        let ascent = primary_face.line_metrics(size_key).ascent;

        let mut lines = Vec::new();
        for paragraph in text.strip_suffix('\n').unwrap_or(text).split('\n') {
            let mut line = TextLine::default();
            let mut wrap_at = None;
            for ch in paragraph.chars().filter(|&ch| ch != '\r') {
                let (face_id, glyph_id, advance, uses_replacement) =
                    self.glyph_step(primary, size_key, ch);
                let blank = ch == ' ' || ch == '\t';
                if wrap > 0. && !line.glyphs.is_empty() && line.width + advance > wrap {
                    if let Some((split, before, after)) = wrap_at.take() {
                        let mut tail = line.glyphs.split_off(split);
                        for glyph in &mut tail {
                            glyph.x -= after;
                        }
                        let next = TextLine {
                            glyphs: tail,
                            width: line.width - after,
                        };
                        line.width = before;
                        lines.push(std::mem::replace(&mut line, next));
                    }
                    if !line.glyphs.is_empty() && line.width + advance > wrap {
                        lines.push(std::mem::take(&mut line));
                    }
                    if blank && line.glyphs.is_empty() {
                        continue;
                    }
                }
                if blank {
                    let before = wrap_at
                        .filter(|(split, _, _)| *split == line.glyphs.len())
                        .map_or(line.width, |(_, before, _)| before);
                    wrap_at = Some((line.glyphs.len() + 1, before, line.width + advance));
                }
                line.glyphs.push(PositionedGlyph {
                    face_id,
                    glyph_id,
                    x: line.width,
                    has_ink: !ch.is_whitespace(),
                    uses_replacement,
                });
                line.width += advance;
            }
            lines.push(line);
        }

        let width = lines.iter().map(|line| line.width).fold(0., f32::max);
        let height = lines.len() as f32 * size;
        Some(TextLayout {
            lines,
            bounds: [width, height],
            ascent,
            line_height: size,
            size: size_key,
        })
    }

    /// Measure text using the exact same glyph fallback and wrapping rules as
    /// [`layout`](Self::layout).
    pub fn measure(
        &self,
        primary: UiTextFaceId,
        size: f32,
        wrap_width: f32,
        text: &str,
    ) -> Option<[f32; 2]> {
        if !size.is_finite() || size <= 0. || !wrap_width.is_finite() {
            return None;
        }
        self.face(primary)?;
        let size_key = RasterSize::from_pixels(size)?;
        if wrap_width <= 0. && !text.contains('\n') {
            let width = text.chars().filter(|&ch| ch != '\r').fold(0., |width, ch| {
                width + self.glyph_step(primary, size_key, ch).2
            });
            return Some([width, size]);
        }
        Some(
            self.layout(primary, size, TextConstraints { wrap_width }, text)?
                .bounds,
        )
    }

    /// Resolve a [`TextLayout`] into textured quads, collecting all unseen
    /// glyphs first and uploading them in a single batched submission.
    ///
    /// Under atlas pressure, draw a permanent replacement mark in the
    /// affected glyph's ink bounds without changing the layout or advance.
    pub fn resolve_quads(
        &mut self,
        layout: &TextLayout,
        [x, y]: [f32; 2],
        clip: Option<GlyphBounds>,
    ) -> Result<Vec<UiGlyphQuad>, TextResolveError> {
        let Some(serial) = NonZeroU64::new(self.serial) else {
            return Err(TextResolveError::FrameNotBegun);
        };
        let (x, y) = (x.floor(), y.floor());
        let mut frame = self
            .atlas
            .begin_ordered_frame(serial, self.factory.as_ref())
            .expect("current UI frame serial");
        let replacement_bounds = ([0., -layout.ascent], [layout.line_height * 0.5, 0.]);
        // Reject clipped glyphs and pin every visible hit before admitting any misses.
        let mut visible = Vec::new();
        let mut misses = Vec::new();
        let mut pending = HashMap::new();
        for (index, line) in layout.lines.iter().enumerate() {
            let baseline = y + index as f32 * layout.line_height + layout.ascent;
            for glyph in &line.glyphs {
                if !glyph.has_ink {
                    continue;
                }
                let key = GlyphKey {
                    font_instance: glyph.face_id.0,
                    glyph_id: glyph.glyph_id,
                    size: layout.size,
                };
                let pen = [x + glyph.x, baseline];
                if let Some(clip) = clip {
                    let face = self.faces.get(key.font_instance as usize);
                    let bounds = frame
                        .peek(key)
                        .map(ink_bounds)
                        .or_else(|| face?.ink_bounds(key.glyph_id, key.size));
                    let Some(bounds) = bounds.or_else(|| {
                        (key.glyph_id == 0 || face.is_none()).then_some(replacement_bounds)
                    }) else {
                        continue;
                    };
                    if !overlaps(translate_bounds(bounds, pen), clip) {
                        continue;
                    }
                }
                if !frame.pin(key)
                    && let Entry::Vacant(entry) = pending.entry(key)
                {
                    entry.insert(None);
                    misses.push(key);
                }
                visible.push((key, pen, glyph.uses_replacement));
            }
        }
        if visible.is_empty() {
            return Ok(Vec::new());
        }

        if !misses.is_empty() {
            let begin_batch = || match UploadBatchGuard::try_new_glyphs(&self.factory) {
                Ok(batch) => Some(batch),
                Err(error) => {
                    log::warn!("begin glyph upload batch: {error}");
                    None
                }
            };
            let run_batch = match self.frame_uploads {
                FrameUploads::Immediate => begin_batch(),
                FrameUploads::Pending => {
                    self.frame_uploads =
                        begin_batch().map_or(FrameUploads::Unavailable, FrameUploads::Open);
                    None
                }
                _ => None,
            };
            let mut upload_err: Option<Box<dyn Error>> = None;
            for key in misses {
                let face = self.faces.get(key.font_instance as usize);
                let pressure = if let Some(face) = face {
                    match frame.resolve(key, face) {
                        Ok(Some(_)) => continue,
                        Ok(None) if key.glyph_id != 0 => continue,
                        Err(RenderGlyphError::Insert(InsertError::Upload(error))) => {
                            upload_err = Some(error);
                            break;
                        }
                        Err(RenderGlyphError::Insert(InsertError::Full)) => true,
                        Ok(None) => false,
                        Err(error) => {
                            log::debug!("replacing UI glyph {key:?}: {error:?}");
                            false
                        }
                    }
                } else {
                    log::warn!("replacing UI glyph with unknown face {key:?}");
                    false
                };
                if self.replacement.is_none() {
                    match create_replacement(self.factory.as_ref()) {
                        Ok(page) => self.replacement = Some(page),
                        Err(error) => {
                            upload_err = Some(error);
                            break;
                        }
                    }
                }
                let bounds = face
                    .and_then(|face| face.ink_bounds(key.glyph_id, key.size))
                    .unwrap_or(replacement_bounds);
                pending.insert(key, Some((bounds, pressure)));
            }
            if let Some(batch) = run_batch
                && let Err(error) = batch.finish()
            {
                if upload_err.is_none() {
                    upload_err = Some(Box::new(error));
                }
            }
            if let Some(error) = upload_err {
                return Err(TextResolveError::Upload(error));
            }
        }

        let mut quads = Vec::with_capacity(visible.len());
        let mut pressure_replacements = 0;
        let mut unavailable_replacements = 0;
        for (key, pen, uses_replacement) in visible {
            let (texture, uv, bounds, pressure, unavailable) = if let Some(glyph) = frame.peek(key)
            {
                (
                    glyph.texture,
                    glyph.uv,
                    ink_bounds(glyph),
                    false,
                    uses_replacement,
                )
            } else if let Some(Some((bounds, pressure))) = pending.get(&key) {
                (
                    self.replacement.as_ref().unwrap().texture_id(),
                    REPLACEMENT_UV,
                    *bounds,
                    *pressure,
                    uses_replacement || !*pressure,
                )
            } else {
                continue;
            };
            let (min, max) = translate_bounds(bounds, pen);
            if clip.is_some_and(|clip| !overlaps((min, max), clip)) {
                continue;
            }
            pressure_replacements += u64::from(pressure);
            unavailable_replacements += u64::from(unavailable);
            quads.push(UiGlyphQuad {
                texture,
                uv,
                min,
                max,
            });
        }
        if pressure_replacements > 0 {
            crate::perf::count(
                "ui.glyph_atlas_pressure_replacements",
                pressure_replacements,
            );
        }
        if unavailable_replacements > 0 {
            crate::perf::count(
                "ui.glyph_unavailable_replacements",
                unavailable_replacements,
            );
        }
        Ok(quads)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendering::{
        GlyphAtlasPage, MaterialDef, RenderObjectHandle, RenderingComponent, Texture, TextureDef,
        UploadBatchError, VertexBuffer, VideoPlayer,
    };
    use std::cell::Cell;

    struct MockPage {
        id: GlyphAtlasTextureId,
        uploads: Rc<Cell<usize>>,
        active_batch: Rc<Cell<usize>>,
        batched_uploads: Rc<Cell<usize>>,
    }

    impl GlyphAtlasPage for MockPage {
        fn texture_id(&self) -> GlyphAtlasTextureId {
            self.id
        }

        fn upload(
            &mut self,
            _origin: [u16; 2],
            _extent: [u16; 2],
            _coverage: &[u8],
        ) -> Result<(), Box<dyn Error>> {
            self.uploads.set(self.uploads.get() + 1);
            if self.active_batch.get() > 0 {
                self.batched_uploads.set(self.batched_uploads.get() + 1);
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct BatchTrackingFactory {
        next_tex: Cell<usize>,
        batch_begins: Cell<usize>,
        batch_ends: Cell<usize>,
        active_batch: Rc<Cell<usize>>,
        uploads: Rc<Cell<usize>>,
        batched_uploads: Rc<Cell<usize>>,
    }

    impl ComponentFactory for BatchTrackingFactory {
        fn create_glyph_atlas_page(
            &self,
            _extent: [u16; 2],
        ) -> Result<Box<dyn GlyphAtlasPage>, Box<dyn Error>> {
            let id = self.next_tex.get() + 1;
            self.next_tex.set(id);
            Ok(Box::new(MockPage {
                id: GlyphAtlasTextureId::from_raw(id),
                uploads: self.uploads.clone(),
                active_batch: self.active_batch.clone(),
                batched_uploads: self.batched_uploads.clone(),
            }))
        }

        fn try_begin_upload_batch(&self) -> Result<(), UploadBatchError> {
            self.batch_begins.set(self.batch_begins.get() + 1);
            self.active_batch.set(self.active_batch.get() + 1);
            Ok(())
        }

        fn try_end_upload_batch(&self) -> Result<(), UploadBatchError> {
            self.batch_ends.set(self.batch_ends.get() + 1);
            self.active_batch
                .set(self.active_batch.get().saturating_sub(1));
            Ok(())
        }

        fn create_rendering_component(&self, _: Vec<RenderObjectHandle>) -> RenderingComponent {
            unimplemented!()
        }
        fn create_render_object(
            &self,
            _: VertexBuffer,
            _: Vec<u32>,
            _: &MaterialDef,
            _: bool,
        ) -> RenderObjectHandle {
            unimplemented!()
        }
        fn create_texture(&self, _: &TextureDef) -> Box<dyn Texture> {
            unimplemented!()
        }
        fn create_imgui_texture(
            &self,
            _: &[u8],
            _: u32,
            _: u32,
            _: u32,
            _: Option<imgui::TextureId>,
        ) -> (Box<dyn Texture>, imgui::TextureId) {
            unimplemented!()
        }
        fn remove_imgui_texture(&self, _: Option<imgui::TextureId>) {}
        fn create_video_player(&self) -> Box<VideoPlayer> {
            unimplemented!()
        }
    }

    #[test]
    fn unified_layout_matches_measurement_and_handles_fallback_and_replacement() {
        let factory = Rc::new(BatchTrackingFactory::default());
        let mut service = UiTextService::new(factory.clone());
        let primary = service
            .register_face(radiance_assets::FONT_SOURCE_HAN_SERIF)
            .unwrap();
        let lucide = service.register_face(radiance_assets::FONT_LUCIDE).unwrap();
        service.push_fallback(lucide);

        // Mixed Latin + CJK + unmapped codepoint (triggers guaranteed replacement glyph).
        let text = "HP 100 永国\u{10FFFF}\n第二行";
        let layout = service
            .layout(primary, 18., TextConstraints { wrap_width: 0. }, text)
            .unwrap();
        let measured = service.measure(primary, 18., 0., text).unwrap();
        assert_eq!(layout.bounds(), measured);
        assert_eq!(layout.lines.len(), 2);
        // Every non-newline character in line 0 produced a positioned glyph without rejecting the run.
        assert_eq!(
            layout.lines[0].glyphs.len(),
            "HP 100 永国\u{10FFFF}".chars().count()
        );

        service.begin_frame();
        let quads = service.resolve_quads(&layout, [10., 20.], None).unwrap();
        assert!(!quads.is_empty());
        // All cold misses uploaded inside a single batch scope!
        assert_eq!(factory.batch_begins.get(), 1);
        assert_eq!(factory.batch_ends.get(), 1);
        assert_eq!(factory.uploads.get(), factory.batched_uploads.get());
        assert!(factory.uploads.get() >= 8);

        // Warm replay performs zero uploads and zero upload batches.
        service.begin_frame();
        let warm_quads = service.resolve_quads(&layout, [10., 20.], None).unwrap();
        assert_eq!(warm_quads.len(), quads.len());
        assert_eq!(factory.batch_begins.get(), 1);
        assert_eq!(factory.batch_ends.get(), 1);
    }

    #[test]
    fn atlas_pressure_replaces_each_visible_glyph_without_shifting_its_bounds() {
        let factory = Rc::new(BatchTrackingFactory::default());
        let mut service = UiTextService::with_atlas_budget(factory.clone(), [24, 24], 1).unwrap();
        let primary = service
            .register_face(radiance_assets::FONT_SOURCE_HAN_SERIF)
            .unwrap();
        let text = "永国天地玄黄宇宙洪荒";
        let layout = service
            .layout(primary, 18., TextConstraints::default(), text)
            .unwrap();
        service.begin_frame();
        let quads = service.resolve_quads(&layout, [0., 0.], None).unwrap();
        assert_eq!(quads.len(), text.chars().count());
        assert_ne!(quads[0].texture, quads[1].texture);
        assert!(
            quads[1..]
                .iter()
                .all(|quad| quad.texture == quads[1].texture)
        );
        assert_eq!(factory.uploads.get(), 2);
        assert_eq!(factory.uploads.get(), factory.batched_uploads.get());

        let mut roomy = UiTextService::new(Rc::new(BatchTrackingFactory::default()));
        roomy
            .register_face(radiance_assets::FONT_SOURCE_HAN_SERIF)
            .unwrap();
        roomy.begin_frame();
        let reference = roomy.resolve_quads(&layout, [0., 0.], None).unwrap();
        for (actual, full) in quads.iter().zip(reference) {
            assert_eq!((actual.min, actual.max), (full.min, full.max));
        }
        service.begin_frame();
        assert_eq!(
            service.resolve_quads(&layout, [0., 0.], None).unwrap(),
            quads
        );
        assert_eq!(
            factory.uploads.get(),
            2,
            "replacement must not need reupload"
        );
    }

    #[test]
    fn cold_admission_preserves_the_oldest_page_when_it_is_visible() {
        let factory = Rc::new(BatchTrackingFactory::default());
        let mut service = UiTextService::with_atlas_budget(factory.clone(), [24, 24], 2).unwrap();
        let primary = service
            .register_face(radiance_assets::FONT_SOURCE_HAN_SERIF)
            .unwrap();
        let layout = |service: &UiTextService, text| {
            service
                .layout(primary, 18., TextConstraints::default(), text)
                .unwrap()
        };
        service.begin_frame();
        let oldest = service
            .resolve_quads(&layout(&service, "永"), [0.; 2], None)
            .unwrap()[0];
        service.begin_frame();
        let newer = service
            .resolve_quads(&layout(&service, "国"), [0.; 2], None)
            .unwrap()[0];
        assert_ne!(oldest.texture, newer.texture);
        service.begin_frame();
        // The cold glyph comes first, but the later resident glyph must pin its page first.
        let quads = service
            .resolve_quads(&layout(&service, "天永"), [0.; 2], None)
            .unwrap();
        assert_eq!(
            quads.iter().map(|q| q.texture).collect::<Vec<_>>(),
            [newer.texture, oldest.texture]
        );
        assert_eq!(factory.uploads.get(), 3);
    }

    #[test]
    fn horizontal_clip_does_not_admit_offscreen_glyphs_but_keeps_partial_ink() {
        let factory = Rc::new(BatchTrackingFactory::default());
        let mut service = UiTextService::with_atlas_budget(factory.clone(), [24, 24], 1).unwrap();
        let primary = service
            .register_face(radiance_assets::FONT_SOURCE_HAN_SERIF)
            .unwrap();
        let layout = service
            .layout(primary, 18., TextConstraints::default(), "永国天地")
            .unwrap();
        let pen = layout.lines[0].glyphs[2].x;
        service.begin_frame();
        let painted = service
            .resolve_quads(&layout, [0.; 2], Some(([pen + 8., -20.], [pen + 9., 40.])))
            .unwrap();
        assert_eq!(painted.len(), 1);
        assert!(painted[0].min[0] < pen + 8. && painted[0].max[0] > pen + 9.);
        assert_eq!(factory.uploads.get(), 1);
    }
}
