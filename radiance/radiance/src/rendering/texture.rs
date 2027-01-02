use std::sync::{Arc, Mutex, RwLock};
use std::{cell::RefCell, num::NonZero};

use image::RgbaImage;
use lru::LruCache;

pub trait Texture {
    fn width(&self) -> u32;
    fn height(&self) -> u32;
}

/// Coarse description of a texture's alpha channel, used by loaders that
/// can't otherwise tell whether a material should be opaque, alpha-tested
/// (binary cutout), or alpha-blended (translucent). Computed once at
/// texture-load time and cached on `TextureDef`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AlphaKind {
    Opaque,
    Cutout,
    Blend,
}

/// How [`TextureStore::get_or_update_inner`] treats a texture's alpha.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum AlphaHandling {
    /// Detect transparency and premultiply RGB when present (default).
    Classify,
    /// Force alpha to 255 (opaque); never premultiply. For textures whose
    /// alpha is non-coverage detail data.
    ForceOpaque,
    /// Keep all channels verbatim; classify Opaque (never premultiply). For
    /// textures whose channels are arbitrary data (e.g. weight atlases).
    Raw,
    /// Classify coverage, but keep straight RGB for shaders that premultiply.
    Straight,
}

/// Minimum fraction of mid-range-alpha (`32..=223`) pixels for a texture
/// to *qualify* as truly translucent (`Blend`). A genuinely see-through
/// surface — water, fog, glass, ghosts — carries graded alpha across a
/// large share of its area (PAL4 `y02` water ≈ 0.43, `yun02` cloud ≈
/// 0.85). A solid surface that merely has anti-aliased / cutout edges
/// carries only a sliver of graded pixels (PAL4 lotus `zjtai*` ≈
/// 0.001–0.013) and must NOT be treated as translucent — it has to keep
/// depth-write on so it self-occludes correctly.
///
/// The previous threshold (0.001) was far too low: it swept binary-alpha
/// cutout atlases with merely soft edges into the depth-write-off `Blend`
/// bucket. That both reintroduced the "see through the table via the
/// cloth's alpha" symptom AND, once translucent draws stopped writing
/// depth, destroyed self-occlusion within concave solid meshes (the PAL4
/// start-menu lotus, whose brown bowl composited in the wrong order).
const BLEND_GRADED_FRACTION_MIN: f32 = 0.05;

/// A texture that is predominantly fully-opaque (alpha == 255) is a solid
/// surface, never a translucent one, regardless of a few graded edge
/// texels. Genuine translucent surfaces have almost no fully-opaque
/// pixels (PAL4 `y02`/`yun02` ≈ 0.0 opaque), whereas the lotus cutout
/// atlases are 0.66–0.88 opaque. Requiring the opaque fraction to be
/// below this ceiling — in addition to [`BLEND_GRADED_FRACTION_MIN`] —
/// guards the classification from both directions.
const BLEND_OPAQUE_FRACTION_MAX: f32 = 0.5;

pub struct TextureDef {
    name: String,
    cache_key: String,
    /// The decoded CPU-side image. Backends consume this exactly once,
    /// at GPU upload time, via [`TextureDef::take_image`]; afterwards
    /// the `RgbaImage` is dropped and the slot returns `None`. PAL3
    /// scenes routinely reference enough textures that keeping the CPU
    /// copy alive in `TEXTURE_STORE` indefinitely costs tens of MB of
    /// otherwise-dead memory.
    ///
    /// Backends that don't cache their GPU texture object per
    /// `TextureDef` (e.g. `vitagl`) should keep using [`with_image`]
    /// instead of [`take_image`] so subsequent material creations on
    /// the same `TextureDef` still find the bytes. The Vulkan backend
    /// is safe to drain because `VulkanTextureStore` already caches
    /// `Rc<VulkanTexture>` by asset name and alpha handling.
    image: Mutex<Option<RgbaImage>>,
    authored_mips: Mutex<Option<Vec<RgbaImage>>>,
    base_level_only: bool,
    alpha_kind: AlphaKind,
    loaded: bool,
}

impl TextureDef {
    fn new(
        name: String,
        cache_key: String,
        mut image: Option<RgbaImage>,
        alpha: AlphaHandling,
    ) -> Self {
        let alpha_kind = match alpha {
            AlphaHandling::Raw => AlphaKind::Opaque,
            AlphaHandling::Straight => classify_alpha(image.as_ref()),
            AlphaHandling::ForceOpaque => {
                if let Some(img) = image.as_mut() {
                    for px in img.pixels_mut() {
                        px.0[3] = 255;
                    }
                }
                AlphaKind::Opaque
            }
            AlphaHandling::Classify => {
                let kind = classify_alpha(image.as_ref());
                if kind != AlphaKind::Opaque {
                    if let Some(img) = image.as_mut() {
                        premultiply_alpha(img);
                    }
                }
                kind
            }
        };
        let loaded = image.is_some();
        Self {
            name,
            cache_key,
            image: Mutex::new(image),
            authored_mips: Mutex::new(None),
            base_level_only: false,
            alpha_kind,
            loaded,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn cache_key(&self) -> &str {
        &self.cache_key
    }

    /// Run `f` with a borrowed reference to the cached CPU-side
    /// `RgbaImage`, or `None` if the slot has already been drained
    /// (see [`take_image`]) or was never populated.
    pub fn with_image<R>(&self, f: impl FnOnce(Option<&RgbaImage>) -> R) -> R {
        let guard = self.image.lock().unwrap();
        f(guard.as_ref())
    }

    /// Drain the cached `RgbaImage` out of the `TextureDef`, freeing
    /// its memory. Returns `None` on the second call (or if no image
    /// was ever set).
    pub fn take_image(&self) -> Option<RgbaImage> {
        self.image.lock().unwrap().take()
    }

    #[cfg(vulkan)]
    pub(crate) fn take_authored_mips(&self) -> Option<Vec<RgbaImage>> {
        self.authored_mips.lock().unwrap().take()
    }

    #[cfg(vulkan)]
    pub(crate) fn restore_failed_upload(&self, image: RgbaImage, mips: Option<Vec<RgbaImage>>) {
        *self.authored_mips.lock().unwrap() = mips;
        *self.image.lock().unwrap() = Some(image);
    }

    pub fn alpha_kind(&self) -> AlphaKind {
        self.alpha_kind
    }

    pub fn base_level_only(&self) -> bool {
        self.base_level_only
    }

    /// Whether pixels were supplied, even if a backend has since uploaded them.
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }
}

fn classify_alpha(image: Option<&RgbaImage>) -> AlphaKind {
    let Some(img) = image else {
        return AlphaKind::Opaque;
    };

    let mut graded_count: u64 = 0; // alpha in 32..=223
    let mut non_opaque_count: u64 = 0; // alpha < 255
    let mut total: u64 = 0;
    for px in img.pixels() {
        total += 1;
        let a = px.0[3];
        if a == 255 {
            continue;
        }
        non_opaque_count += 1;
        if (32..=223).contains(&a) {
            graded_count += 1;
        }
    }

    if total == 0 {
        return AlphaKind::Opaque;
    }

    let total_f = total as f32;
    let graded_fraction = graded_count as f32 / total_f;
    let opaque_fraction = (total - non_opaque_count) as f32 / total_f;

    // A surface is genuinely translucent (`Blend`, depth-write OFF) only
    // when graded alpha covers a substantial share of it AND it is not
    // predominantly solid. Solid surfaces with cutout holes or merely
    // soft anti-aliased edges fall through to `Cutout` (depth-write ON)
    // so they self-occlude; fully-opaque ones to `Opaque`.
    if graded_fraction >= BLEND_GRADED_FRACTION_MIN && opaque_fraction <= BLEND_OPAQUE_FRACTION_MAX
    {
        AlphaKind::Blend
    } else if non_opaque_count > 0 {
        AlphaKind::Cutout
    } else {
        AlphaKind::Opaque
    }
}

/// Premultiply `image`'s RGB by its alpha channel in place.
///
/// Most authoring tools leave the RGB at black (or some other dark value)
/// in fully-transparent pixels of an RGBA texture. When such a texture is
/// rendered with straight-alpha blending and bilinear filtering, those
/// dark RGB values bleed into the surrounding semi-transparent texels and
/// the result is a black halo around translucent edges. Storing the
/// texture *premultiplied* (`rgb' = rgb * a/255`) and switching the
/// `AlphaBlend` color factor to `ONE / ONE_MINUS_SRC_ALPHA` (handled in
/// `pipeline.rs`) restores correct filtering: an averaged texel still
/// satisfies the premultiplied invariant so blending is hue-correct.
///
/// We only premultiply when the texture actually carries transparency
/// (`AlphaKind::Cutout` / `AlphaKind::Blend`); fully opaque textures
/// (`alpha == 255` for every pixel — including lightmaps with a junk
/// alpha channel of 255) are skipped, so opaque draws and `LightMap`
/// materials are bit-identical to before.
fn premultiply_alpha(image: &mut RgbaImage) {
    for px in image.pixels_mut() {
        let a = px.0[3] as u16;
        if a == 255 {
            continue;
        }
        // Round-to-nearest integer divide by 255 (equivalent to
        // `(x * a + 127) / 255` to within 1 ulp without a division).
        px.0[0] = ((px.0[0] as u16 * a + 127) / 255) as u8;
        px.0[1] = ((px.0[1] as u16 * a + 127) / 255) as u8;
        px.0[2] = ((px.0[2] as u16 * a + 127) / 255) as u8;
    }
}

type Cache = Arc<RwLock<LruCache<String, Arc<TextureDef>>>>;

fn new_cache() -> Cache {
    Arc::new(RwLock::new(LruCache::new(NonZero::new(4096).unwrap())))
}

lazy_static::lazy_static! {
    static ref TEXTURE_STORE: Cache = new_cache();
}

thread_local! {
    static LOCAL_CACHE: RefCell<Option<Cache>> = const { RefCell::new(None) };
}

fn active_cache() -> Cache {
    LOCAL_CACHE.with(|cache| {
        cache
            .borrow()
            .clone()
            .unwrap_or_else(|| TEXTURE_STORE.clone())
    })
}

pub struct TextureStore;

pub enum ResolvedTexture {
    Asset {
        name: String,
        image: RgbaImage,
        cacheable: bool,
    },
    BaseLevel {
        name: String,
        image: RgbaImage,
    },
    Substitute {
        name: String,
        image: Option<RgbaImage>,
    },
}

impl TextureStore {
    /// Build resources for an independent renderer without sharing definitions
    /// whose CPU upload payload may have been consumed by another renderer.
    pub fn with_isolated_cache<T>(build: impl FnOnce() -> T) -> T {
        struct Restore(Option<Cache>);
        impl Drop for Restore {
            fn drop(&mut self) {
                LOCAL_CACHE.with(|cache| cache.replace(self.0.take()));
            }
        }
        let _restore = Restore(LOCAL_CACHE.with(|cache| cache.replace(Some(new_cache()))));
        build()
    }

    /// Evict definitions in a caller-owned texture namespace. Existing materials
    /// keep their definitions, but future lookups load fresh pixels for upload.
    pub fn evict_named_prefix(prefix: &str) {
        assert!(!prefix.is_empty(), "texture namespace must not be empty");
        let cache = active_cache();
        let mut store = cache.write().unwrap();
        let keys: Vec<_> = store
            .iter()
            .filter(|(_, texture)| texture.name().starts_with(prefix))
            .map(|(key, _)| key.clone())
            .collect();
        for key in keys {
            store.pop(&key);
        }
    }

    pub fn contains(name: &str) -> bool {
        Self::contains_inner(name, AlphaHandling::Classify)
    }

    pub fn contains_straight(name: &str) -> bool {
        Self::contains_inner(name, AlphaHandling::Straight)
    }

    pub fn contains_opaque(name: &str) -> bool {
        Self::contains_inner(name, AlphaHandling::ForceOpaque)
    }

    pub fn contains_raw(name: &str) -> bool {
        Self::contains_inner(name, AlphaHandling::Raw)
    }

    fn contains_inner(name: &str, alpha: AlphaHandling) -> bool {
        let cache = active_cache();
        let store = cache.read().unwrap();
        let cache_key = format!("{}:{name}", alpha as u8);
        store.contains(&cache_key)
    }

    pub fn get_or_update_straight(
        name: &str,
        update: impl FnOnce() -> Option<RgbaImage>,
    ) -> Arc<TextureDef> {
        Self::get_or_update_inner(name, update, AlphaHandling::Straight)
    }

    pub fn get_or_update(
        name: &str,
        update: impl FnOnce() -> Option<RgbaImage>,
    ) -> Arc<TextureDef> {
        Self::get_or_update_inner(name, update, AlphaHandling::Classify)
    }

    /// Like [`TextureStore::get_or_update`], but treats the texture as
    /// fully opaque regardless of its alpha channel: every texel's alpha
    /// is forced to 255 before classification, so the texture is always
    /// `AlphaKind::Opaque` and its RGB is **never** premultiplied.
    ///
    /// Used for textures whose alpha channel is *not* coverage but carries
    /// unrelated data — e.g. PAL5 terrain `.dds`, whose DXT5 alpha holds
    /// detail/overlay information. Without this, `classify_alpha` would
    /// tag them `Blend`/`Cutout` and `premultiply_alpha` would darken
    /// their RGB (often to near-black), even though the material renders
    /// opaque.
    pub fn get_or_update_opaque(
        name: &str,
        update: impl FnOnce() -> Option<RgbaImage>,
    ) -> Arc<TextureDef> {
        Self::get_or_update_inner(name, update, AlphaHandling::ForceOpaque)
    }

    /// Like [`TextureStore::get_or_update`], but keeps the RGBA bytes
    /// **verbatim**: the texture is classified `AlphaKind::Opaque`, its
    /// alpha is left unchanged, and its RGB is never premultiplied.
    ///
    /// Used for textures whose channels are arbitrary *data* rather than a
    /// color + coverage — e.g. a PAL5 terrain splat **weight atlas** where
    /// R/G/B/A each hold a layer's blend weight. Both `get_or_update`
    /// (premultiply) and `get_or_update_opaque` (force alpha = 255) would
    /// corrupt such data; this path preserves every channel.
    pub fn get_or_update_raw(
        name: &str,
        update: impl FnOnce() -> Option<RgbaImage>,
    ) -> Arc<TextureDef> {
        Self::get_or_update_inner(name, update, AlphaHandling::Raw)
    }

    /// Cache raw texture data with authored mip levels, including level zero.
    /// The backend uploads these levels verbatim instead of blitting level zero.
    pub fn get_or_create_raw_mip_chain(
        name: &str,
        load: impl FnOnce() -> anyhow::Result<Vec<RgbaImage>>,
    ) -> anyhow::Result<Arc<TextureDef>> {
        let cache_key = format!("raw-mip-chain:{name}");
        let cache = active_cache();
        let mut store = cache.write().unwrap();
        if let Some(texture) = store.get(&cache_key) {
            return Ok(texture.clone());
        }

        let mut levels = load()?.into_iter();
        let base = levels
            .next()
            .ok_or_else(|| anyhow::anyhow!("empty mip chain for {name}"))?;
        let mut size = base.dimensions();
        anyhow::ensure!(size.0 > 0 && size.1 > 0, "empty base image for {name}");
        let mut mips = Vec::new();
        for image in levels {
            anyhow::ensure!(size != (1, 1), "excess mip levels for {name}");
            size = ((size.0 / 2).max(1), (size.1 / 2).max(1));
            anyhow::ensure!(image.dimensions() == size, "invalid mip size for {name}");
            mips.push(image);
        }
        let mut texture = TextureDef::new(
            name.to_owned(),
            cache_key.clone(),
            Some(base),
            AlphaHandling::Raw,
        );
        texture.authored_mips = Mutex::new(Some(mips));
        let texture = Arc::new(texture);
        store.put(cache_key, texture.clone());
        Ok(texture)
    }

    /// Cache a resolved texture under a source-scoped request key, while
    /// retaining the actual filename for callers. Substitutes and failed
    /// loads must not occupy the logical key.
    pub fn get_or_try_resolve<E>(
        request_key: &str,
        straight_alpha: bool,
        resolve: impl FnOnce() -> Result<ResolvedTexture, E>,
    ) -> Result<Arc<TextureDef>, E> {
        let alpha = if straight_alpha {
            AlphaHandling::Straight
        } else {
            AlphaHandling::Classify
        };
        let cache_key = format!("resolved:{}:{request_key}", alpha as u8);
        let cache = active_cache();
        let mut store = cache.write().unwrap();
        if let Some(texture) = store.get(&cache_key) {
            return Ok(texture.clone());
        }

        let (name, image, cacheable, kind, base_level_only) = match resolve()? {
            ResolvedTexture::Asset {
                name,
                image,
                cacheable,
            } => (name, Some(image), cacheable, "file", false),
            ResolvedTexture::BaseLevel { name, image } => (name, Some(image), true, "base", true),
            ResolvedTexture::Substitute { name, image } => {
                let kind = if image.is_some() {
                    "substitute"
                } else {
                    "missing"
                };
                (name, image, false, kind, false)
            }
        };
        let render_key = format!("{cache_key}:{kind}:{name}");
        let mut texture = TextureDef::new(name, render_key, image, alpha);
        texture.base_level_only = base_level_only;
        let texture = Arc::new(texture);
        if cacheable {
            store.put(cache_key, texture.clone());
        }
        Ok(texture)
    }

    fn get_or_update_inner(
        name: &str,
        update: impl FnOnce() -> Option<RgbaImage>,
        alpha: AlphaHandling,
    ) -> Arc<TextureDef> {
        let cache = active_cache();
        let mut store = cache.write().unwrap();
        let cache_key = format!("{}:{name}", alpha as u8);

        if let Some(t) = store.get(&cache_key) {
            t.clone()
        } else {
            let t = Arc::new(TextureDef::new(
                name.to_string(),
                cache_key.clone(),
                update(),
                alpha,
            ));
            store.put(cache_key, t.clone());
            t
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn isolated_builds_do_not_reuse_or_replace_another_renderers_textures() {
        let name = "test::isolated-texture-build";
        let outer = TextureStore::get_or_update(name, || Some(RgbaImage::new(1, 1)));
        let inner = TextureStore::with_isolated_cache(|| {
            assert!(!TextureStore::contains(name));
            let first = TextureStore::get_or_update(name, || Some(RgbaImage::new(2, 2)));
            assert!(Arc::ptr_eq(
                &first,
                &TextureStore::get_or_update(name, || None)
            ));
            first
        });
        assert!(!Arc::ptr_eq(&outer, &inner));
        assert!(Arc::ptr_eq(
            &outer,
            &TextureStore::get_or_update(name, || None)
        ));
    }

    #[test]
    fn alpha_encodings_do_not_alias_in_either_loading_order() {
        for (name, straight_first) in [
            ("test::alpha-order-a", true),
            ("test::alpha-order-b", false),
        ] {
            let image = || Some(RgbaImage::from_pixel(1, 1, Rgba([200, 150, 100, 128])));
            let (straight, premultiplied) = if straight_first {
                (
                    TextureStore::get_or_update_straight(name, image),
                    TextureStore::get_or_update(name, image),
                )
            } else {
                let premultiplied = TextureStore::get_or_update(name, image);
                (
                    TextureStore::get_or_update_straight(name, image),
                    premultiplied,
                )
            };
            assert_eq!(straight.name(), premultiplied.name());
            assert_ne!(straight.cache_key(), premultiplied.cache_key());
            straight
                .with_image(|img| assert_eq!(img.unwrap().get_pixel(0, 0).0, [200, 150, 100, 128]));
            premultiplied
                .with_image(|img| assert_eq!(img.unwrap().get_pixel(0, 0).0, [100, 75, 50, 128]));
            assert_eq!(straight.alpha_kind(), AlphaKind::Blend);
            let raw = TextureStore::get_or_update_raw(name, image);
            let opaque = TextureStore::get_or_update_opaque(name, image);
            assert_ne!(raw.cache_key(), straight.cache_key());
            assert_ne!(opaque.cache_key(), straight.cache_key());
            opaque
                .with_image(|img| assert_eq!(img.unwrap().get_pixel(0, 0).0, [200, 150, 100, 255]));
        }
    }

    /// Build a 64x64 RGBA image whose alpha channel matches the requested
    /// pixel fractions: `opaque` pixels at alpha 255, `transparent` at 0,
    /// and the remainder at a mid-range "graded" value (128).
    fn image_with_alpha(opaque: f32, transparent: f32) -> RgbaImage {
        let (w, h) = (64u32, 64u32);
        let total = (w * h) as f32;
        let n_opaque = (opaque * total).round() as u32;
        let n_transparent = (transparent * total).round() as u32;
        let mut img = RgbaImage::new(w, h);
        let mut i = 0u32;
        for px in img.pixels_mut() {
            let a = if i < n_opaque {
                255
            } else if i < n_opaque + n_transparent {
                0
            } else {
                128
            };
            *px = Rgba([200, 180, 120, a]);
            i += 1;
        }
        img
    }

    #[test]
    fn fully_opaque_is_opaque() {
        let img = image_with_alpha(1.0, 0.0);
        assert_eq!(classify_alpha(Some(&img)), AlphaKind::Opaque);
    }

    #[test]
    fn solid_surface_with_cutout_holes_is_cutout() {
        // Mirrors PAL4 lotus `zjtai3-1`: ~66% opaque, ~31% transparent,
        // ~1% graded edges. Must NOT be Blend — it has to keep depth-write
        // on so the concave bowl self-occludes.
        let img = image_with_alpha(0.665, 0.32);
        assert_eq!(classify_alpha(Some(&img)), AlphaKind::Cutout);
    }

    #[test]
    fn mostly_opaque_soft_edged_surface_is_cutout() {
        // Mirrors PAL4 lotus `zjtai4-4`: ~88% opaque, no fully-transparent
        // texels, a sliver of graded edges.
        let img = image_with_alpha(0.883, 0.0);
        assert_eq!(classify_alpha(Some(&img)), AlphaKind::Cutout);
    }

    #[test]
    fn genuinely_translucent_surface_is_blend() {
        // Mirrors PAL4 water `y02` / cloud `yun02`: ~0% opaque, large
        // graded fraction. Must stay Blend (depth-write off).
        let img = image_with_alpha(0.0, 0.045);
        assert_eq!(classify_alpha(Some(&img)), AlphaKind::Blend);
    }

    #[test]
    fn force_opaque_keeps_rgb_and_classifies_opaque() {
        // A texture that would normally be Blend (graded alpha) and have
        // its RGB premultiplied (darkened). The opaque path must force
        // alpha to 255, classify it Opaque, and leave RGB untouched.
        // Mirrors PAL5 terrain `.dds` (non-coverage alpha).
        let name = "test::force_opaque_terrain";
        let def = TextureStore::get_or_update_opaque(name, || {
            let mut img = RgbaImage::new(64, 64);
            for px in img.pixels_mut() {
                *px = Rgba([200, 180, 120, 42]); // dark-if-premultiplied
            }
            Some(img)
        });
        assert_eq!(def.alpha_kind(), AlphaKind::Opaque);
        let img = def.image.lock().unwrap();
        let img = img.as_ref().expect("image present");
        let px = img.get_pixel(0, 0);
        // RGB preserved (not premultiplied down toward black), alpha forced.
        assert_eq!(px.0, [200, 180, 120, 255]);
    }

    #[test]
    fn contains_tracks_alpha_lane() {
        let name = "test::contains_lane_isolation";
        assert!(!TextureStore::contains(name));
        assert!(!TextureStore::contains_straight(name));
        assert!(!TextureStore::contains_opaque(name));
        assert!(!TextureStore::contains_raw(name));

        let _ = TextureStore::get_or_update_straight(name, || Some(RgbaImage::new(2, 2)));
        assert!(TextureStore::contains_straight(name));
        assert!(!TextureStore::contains(name));
        assert!(!TextureStore::contains_opaque(name));
        assert!(!TextureStore::contains_raw(name));
    }
}
