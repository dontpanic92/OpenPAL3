use std::{cell::RefCell, path::Path, rc::Rc};

use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use fileformats::rwbs::clump::Clump;
use mini_fs::MiniFs;
use radiance::{
    comdef::{IEntity, IEntityExt, IScene, ISceneExt},
    math::{Vec3, transform_aabb},
    rendering::{RenderTarget, RenderTargetError, RenderingEngine},
    scene::{Camera, CoreScene},
    ui::{UiControlState, UiNodeInspection, UiPointer, UiRect, UiTree, UiTreeFrame},
};
use radiance_scripting::{
    comdef::services::IRenderTarget,
    services::{render_target::ScriptedRenderTarget, texture_cache::ImguiTextureCache},
};

use super::{
    asset_loader::{AssetLoader, CatalogTextureResolver, read_catalog_model},
    gameplay::GameplayCatalog,
    native_ui::{MenuFrameContext, Rect, hit_button},
};
use crate::loaders::dff::{DffLoaderConfig, create_entity_from_dff_chunks};

pub(super) struct PreviewGesture {
    tree: UiTree,
    item: Option<i32>,
    yaw: f32,
    started_at: f32,
    last_x: Option<f32>,
    viewport: ([f32; 2], f32),
}

pub(super) struct PreparedPreview {
    tree: UiTree,
    frame: UiTreeFrame,
    pub(super) texture: i32,
}

impl PreparedPreview {
    pub(super) fn gesture_state(&self) -> UiControlState {
        self.frame.root_control_state(&self.tree.roots()[0])
    }

    pub(super) fn paint(
        &self,
        ui: &ComRc<radiance::comdef::IUiHost>,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        let inspection = if self.texture != 0 { inspection } else { None };
        self.tree.present_frame(ui, &self.frame, None, inspection);
    }
}

impl Default for PreviewGesture {
    fn default() -> Self {
        Self {
            tree: UiTree::from_roots(vec![hit_button(0, "Preview", Rect::default())]),
            item: None,
            yaw: 0.,
            started_at: 0.,
            last_x: None,
            viewport: ([0.; 2], 0.),
        }
    }
}

impl PreviewGesture {
    pub(super) fn cancel(&mut self) {
        self.tree.reset_pointer();
        self.last_x = None;
    }

    pub(super) fn reset(&mut self) {
        self.cancel();
        self.item = None;
    }

    pub(super) fn prepare(
        &mut self,
        frame: MenuFrameContext<'_>,
        item: i32,
        area: Rect,
    ) -> Option<(UiTreeFrame, f32)> {
        if item <= 0 {
            self.reset();
            return None;
        }
        if area.w <= 0. || area.h <= 0. {
            self.cancel();
            return None;
        }
        let rect = UiRect::new(area.x, area.y, area.w, area.h);
        if self.item != Some(item) {
            self.reset();
            self.item = Some(item);
            self.yaw = -10_f32.to_radians();
            self.started_at = frame.clock;
        } else if self.tree.roots()[0].rect != rect || self.viewport != (frame.origin, frame.scale)
        {
            self.cancel();
        }
        self.viewport = (frame.origin, frame.scale);
        self.tree.roots_mut()[0].rect = rect;
        let (resolved, _) = self.tree.update_frame(
            frame.ui,
            frame.origin,
            [frame.scale; 2],
            frame.screen_pointer(),
            None,
        );
        let held = resolved.root_control_state(&self.tree.roots()[0]).pressed;
        let last = self.last_x.take();
        let UiPointer { x, y, released, .. } = frame.pointer;
        if x.is_finite() && y.is_finite() {
            if let Some(last) = last
                && (held || released)
            {
                self.yaw += (x - last) * frame.scale * 0.01;
            }
            self.last_x = held.then_some(x);
        }
        Some((
            resolved,
            self.yaw - (frame.clock - self.started_at) * 50_f32.to_radians(),
        ))
    }

    pub(super) fn prepare_artwork(&self, frame: UiTreeFrame, texture: i32) -> PreparedPreview {
        let mut tree = self.tree.clone();
        tree.set_texture(0, (texture != 0).then_some(texture));
        PreparedPreview {
            tree,
            frame,
            texture,
        }
    }

    #[cfg(test)]
    fn update(&mut self, frame: MenuFrameContext<'_>, item: i32, area: Rect) -> Option<f32> {
        self.prepare(frame, item, area).map(|(_, yaw)| yaw)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PreviewSource {
    MenuTab(i32),
    ShopSmith,
}

#[derive(Clone, Copy)]
struct Request {
    source: PreviewSource,
    id: i32,
    size: (u32, u32),
    yaw: f32,
}

struct ActivePreview {
    // Drop the target (which waits for GPU completion) before releasing its scene.
    texture: ComRc<IRenderTarget>,
    target: Rc<RefCell<Box<dyn RenderTarget>>>,
    scene: ComRc<IScene>,
    key: (PreviewSource, i32),
    center: Vec3,
    radius: f32,
    ready: bool,
}

pub struct Pal4MenuPreview {
    loader: Rc<AssetLoader>,
    engine: Rc<RefCell<dyn RenderingEngine>>,
    cache: Rc<RefCell<ImguiTextureCache>>,
    catalog: Rc<GameplayCatalog>,
    request: Option<Request>,
    active: Option<ActivePreview>,
    retired: Vec<(u8, ActivePreview)>,
    failed: Option<(PreviewSource, i32)>,
}

impl Pal4MenuPreview {
    pub fn new(
        loader: Rc<AssetLoader>,
        engine: Rc<RefCell<dyn RenderingEngine>>,
        cache: Rc<RefCell<ImguiTextureCache>>,
        catalog: Rc<GameplayCatalog>,
    ) -> Self {
        Self {
            loader,
            engine,
            cache,
            catalog,
            request: None,
            active: None,
            retired: Vec::new(),
            failed: None,
        }
    }

    pub(super) fn request(
        &mut self,
        source: PreviewSource,
        id: i32,
        width: f32,
        height: f32,
        yaw: f32,
    ) -> i32 {
        let Some(size) = preview_extent(width, height) else {
            return 0;
        };
        if !yaw.is_finite() {
            return 0;
        }
        self.request = Some(Request {
            source,
            id,
            size,
            yaw,
        });
        self.active
            .as_ref()
            .filter(|active| active.ready && active.key == (source, id))
            .map_or(0, |active| active.texture.texture_id())
    }

    /// Runs during director update, never while the imgui texture cache is borrowed.
    pub(super) fn update(&mut self, source: Option<PreviewSource>) {
        for (frames, _) in &mut self.retired {
            *frames = frames.saturating_sub(1);
        }
        self.retired.retain(|(frames, _)| *frames > 0);
        let request = self
            .request
            .take()
            .filter(|request| Some(request.source) == source);
        let Some(request) = request else {
            self.retire_active();
            self.failed = None;
            return;
        };
        let key = (request.source, request.id);
        if self.failed == Some(key) {
            return;
        }
        if self.active.as_ref().map(|active| active.key) != Some(key) {
            self.retire_active();
            self.failed = None;
            match self.load(request) {
                Ok(active) => self.active = Some(active),
                Err(error) => {
                    log::warn!("PAL4 menu model {}: {error:#}", request.id);
                    self.failed = Some(key);
                    return;
                }
            }
        }
        let active = self.active.as_ref().unwrap();
        // This frame's UI can already reference the old target. Render a
        // replacement before publishing it instead of resizing that image.
        let replacement = if active.target.borrow().extent() != request.size {
            match self.with_target(active.scene.clone(), request, active.center, active.radius) {
                Ok(replacement) => Some(replacement),
                Err(error) => {
                    self.preview_failed(key, error);
                    return;
                }
            }
        } else {
            None
        };
        let active = replacement.as_ref().unwrap_or(active);
        let aspect = request.size.0 as f32 / request.size.1 as f32;
        {
            let mut camera = active.scene.camera_mut();
            camera.set_aspect(aspect);
            let distance = framing_distance(active.radius, &camera);
            let eye = Vec3::new(
                active.center.x + distance * request.yaw.sin() * 0.98,
                active.center.y + distance * 0.2,
                active.center.z + distance * request.yaw.cos() * 0.98,
            );
            camera
                .transform_mut()
                .set_position(&eye)
                .look_at(&active.center);
        }
        let result = self
            .engine
            .borrow_mut()
            .try_render_scene_to_target(active.scene.clone(), active.target.borrow_mut().as_mut());
        match result {
            Ok(()) => {
                if let Some(replacement) = replacement {
                    self.retire_active();
                    self.active = Some(replacement);
                }
                self.active.as_mut().unwrap().ready = true;
            }
            Err(RenderTargetError::SurfaceUnavailable) => {}
            Err(error) => self.preview_failed(key, error),
        }
    }

    fn preview_failed(&mut self, key: (PreviewSource, i32), error: RenderTargetError) {
        log::warn!("PAL4 menu model {}: {error}", key.1);
        self.retire_active();
        self.failed = Some(key);
    }

    fn retire_active(&mut self) {
        if let Some(active) = self.active.take() {
            // UI is painted before director update. Keep this frame's referenced
            // descriptor alive for MAX_FRAMES_IN_FLIGHT + one safety frame.
            self.retired.push((3, active));
        }
    }

    fn load(&self, request: Request) -> Result<ActivePreview> {
        let equipment = matches!(
            request.source,
            PreviewSource::MenuTab(2 | 4) | PreviewSource::ShopSmith
        );
        let (model, texture) = if request.source == PreviewSource::MenuTab(1) {
            let item = self
                .catalog
                .properties
                .get(&request.id)
                .context("unknown property")?;
            (&item.model, &item.texture)
        } else {
            ensure!(equipment, "unsupported preview source");
            let item = self
                .catalog
                .equipment
                .get(&request.id)
                .context("unknown equipment")?;
            (&item.model, &item.texture)
        };
        let (path, chunks) = read_preview_model(self.loader.vfs(), equipment, model, texture)?;
        let factory = self.loader.component_factory();
        let resolver = CatalogTextureResolver;
        let mut config = DffLoaderConfig::new(&resolver);
        config.ignore_root_frame_translation = true;
        config.fog_exempt = true;
        let entity = create_entity_from_dff_chunks(
            &factory,
            self.loader.vfs(),
            Path::new(&path),
            format!("menu-preview-{}", request.id),
            true,
            &config,
            chunks,
        );
        entity
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::EAST, 30.0_f32.to_radians());
        let scene = CoreScene::create();
        scene.add_entity(entity.clone());
        scene.load();
        scene.update(0.0);
        let (center, radius) =
            model_bounds(&entity).context("model has no finite renderable bounds")?;
        *scene.camera_mut() = Camera::new_with_params(
            45.0_f32.to_radians(),
            request.size.0 as f32 / request.size.1 as f32,
            0.01,
            (radius * 100.0).max(1000.0),
        );
        self.with_target(scene, request, center, radius)
            .map_err(|error| anyhow::anyhow!("{error}"))
    }

    fn with_target(
        &self,
        scene: ComRc<IScene>,
        request: Request,
        center: Vec3,
        radius: f32,
    ) -> Result<ActivePreview, RenderTargetError> {
        let mut target = self
            .loader
            .component_factory()
            .try_create_preview_target(request.size.0, request.size.1)?;
        target.set_clear_color([0.0; 4]);
        let (texture, target) = ScriptedRenderTarget::create(target, self.cache.clone());
        Ok(ActivePreview {
            texture,
            target,
            scene,
            key: (request.source, request.id),
            center,
            radius,
            ready: false,
        })
    }
}

fn preview_extent(width: f32, height: f32) -> Option<(u32, u32)> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let scale = (1024.0 / width.max(height)).min(1.0);
    Some((
        (width * scale).round().max(1.0) as u32,
        (height * scale).round().max(1.0) as u32,
    ))
}

fn framing_distance(radius: f32, camera: &Camera) -> f32 {
    let projection = camera.projection_matrix();
    let tight_axis = projection[0][0].abs().max(projection[1][1].abs());
    let half_angle = (1.0 / tight_axis).atan();
    radius.max(0.1) / half_angle.sin() * 1.12
}

fn model_bounds(entity: &ComRc<IEntity>) -> Option<(Vec3, f32)> {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    accumulate_bounds(entity, &mut min, &mut max);
    if !min.iter().chain(max.iter()).all(|value| value.is_finite()) {
        return None;
    }
    let center = Vec3::new(
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    );
    let radius =
        ((max[0] - min[0]).powi(2) + (max[1] - min[1]).powi(2) + (max[2] - min[2]).powi(2)).sqrt()
            * 0.5;
    if ![center.x, center.y, center.z, radius]
        .iter()
        .all(|value| value.is_finite())
    {
        return None;
    }
    Some((center, radius.max(0.1)))
}

fn accumulate_bounds(entity: &ComRc<IEntity>, min: &mut [f32; 3], max: &mut [f32; 3]) {
    if let Some(component) = entity.get_rendering_component() {
        let world = entity.world_transform();
        for object in component.render_objects() {
            if let Some((lo, hi)) = object.as_dyn().local_aabb() {
                let (lo, hi) = transform_aabb(lo, hi, world.matrix());
                for axis in 0..3 {
                    min[axis] = min[axis].min(lo[axis]);
                    max[axis] = max[axis].max(hi[axis]);
                }
            }
        }
    }
    for child in entity.children() {
        accumulate_bounds(&child, min, max);
    }
}

fn read_preview_model(
    vfs: &MiniFs,
    equipment: bool,
    model: &str,
    texture: &str,
) -> Result<(String, Vec<Clump>)> {
    let (path, mut chunks) = read_catalog_model(vfs, equipment, model, texture)?;
    for chunk in &mut chunks {
        chunk.atomics.retain(|atomic| {
            let helper = chunk
                .frames
                .get(atomic.frame as usize)
                .and_then(|frame| frame.name())
                .is_some_and(|name| name.to_ascii_lowercase().starts_with("hook_"));
            let untextured =
                chunk
                    .geometries
                    .get(atomic.geometry as usize)
                    .is_some_and(|geometry| {
                        geometry
                            .materials
                            .iter()
                            .all(|material| material.texture.is_none())
                    });
            !(helper && untextured)
        });
    }
    Ok((path, chunks))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loaders::TextureResolver;
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    #[test]
    fn preview_texture_uses_the_captured_nodes_scaled_bounds() {
        let (recording, ui) = RecordingUiHost::create();
        let frame = MenuFrameContext {
            ui: &ui,
            origin: [100., 60.],
            scale: 2.,
            clock: 0.,
            pointer: UiPointer::new([20., 30.], true, true),
        };
        let mut gesture = PreviewGesture::default();
        let area = Rect {
            x: 10.,
            y: 20.,
            w: 60.,
            h: 40.,
        };
        let (resolved, _) = gesture.prepare(frame, 1, area).unwrap();
        assert!(gesture.tree.inspect_frame(&resolved)[0].captured);
        let mut nodes = Vec::new();
        gesture
            .prepare_artwork(resolved, 17)
            .paint(frame.ui, Some(&mut nodes));
        assert_eq!(nodes[0].bounds, UiRect::new(120., 100., 120., 80.));
        assert!(recording.calls.borrow().iter().any(|call| matches!(
            call, UiCall::ImageRect { x0, y0, x1, y1, .. }
                if [*x0, *y0, *x1, *y1] == [120., 100., 240., 180.]
        )));
        recording.calls.borrow_mut().clear();
        nodes.clear();
        let (resolved, _) = gesture.prepare(frame, 1, area).unwrap();
        gesture
            .prepare_artwork(resolved, 0)
            .paint(frame.ui, Some(&mut nodes));
        assert!(nodes.is_empty());
        assert!(
            !recording
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::ImageRect { .. }))
        );
    }

    #[test]
    fn preview_samples_explicit_release_but_not_cancellation_or_replacement() {
        let (_, ui) = RecordingUiHost::create();
        let area = Rect {
            x: 10.,
            y: 20.,
            w: 60.,
            h: 60.,
        };
        let frame = |pointer| MenuFrameContext {
            ui: &ui,
            origin: [0.; 2],
            scale: 1.5,
            clock: 0.,
            pointer,
        };
        let press = frame(UiPointer::new([20., 30.], true, true));
        let release = frame(UiPointer {
            x: 90.,
            y: 30.,
            released: true,
            ..UiPointer::default()
        });
        let mut gesture = PreviewGesture::default();
        let start = gesture.update(press, 1, area).unwrap();
        let rotated = gesture.update(release, 1, area).unwrap();
        assert!((rotated - start - 1.05).abs() < 0.00001);
        gesture.update(press, 1, area);
        assert_eq!(
            gesture.update(frame(UiPointer::disabled()), 1, area),
            Some(rotated)
        );
        assert_eq!(gesture.update(release, 1, area), Some(rotated));
        gesture.update(press, 1, area);
        assert_eq!(
            gesture.update(
                frame(UiPointer {
                    y: f32::NAN,
                    ..release.pointer
                }),
                1,
                area
            ),
            Some(rotated)
        );
        gesture.update(press, 1, area);
        assert_eq!(
            gesture.update(
                MenuFrameContext {
                    scale: 2.,
                    ..release
                },
                1,
                area
            ),
            Some(rotated)
        );
        gesture.update(press, 1, area);
        assert_eq!(gesture.update(release, 2, area), Some(start));
    }

    #[test]
    fn preview_rotation_uses_only_captured_routed_motion() {
        let (_, ui) = RecordingUiHost::create();
        let area = Rect {
            x: 10.,
            y: 20.,
            w: 60.,
            h: 60.,
        };
        let frame = |pointer| MenuFrameContext {
            ui: &ui,
            origin: [120., 60.],
            scale: 1.5,
            pointer,
            clock: 0.,
        };
        let at = |x, down, pressed| frame(UiPointer::new([x, 30.], down, pressed));
        let mut gesture = PreviewGesture::default();
        let initial = gesture.update(at(80., true, true), 1, area);
        assert_eq!(gesture.update(at(20., true, false), 1, area), initial);
        assert_eq!(gesture.update(at(20., false, false), 1, area), initial);
        assert_eq!(gesture.update(at(20., true, true), 1, area), initial);
        let dragged = gesture.update(at(90., true, false), 1, area).unwrap();
        assert!((dragged - initial.unwrap() - 1.05).abs() < 0.00001);
        assert_eq!(
            gesture.update(frame(UiPointer::disabled()), 1, area),
            Some(dragged)
        );
        assert_eq!(gesture.update(at(30., true, false), 1, area), Some(dragged));
        gesture.update(at(30., false, false), 1, area);
        gesture.update(at(30., true, true), 1, area);
        assert_eq!(gesture.update(at(40., true, false), 2, area), initial);
        assert_eq!(gesture.update(at(50., true, false), 2, area), initial);
    }

    #[test]
    fn extent_and_camera_framing_preserve_portrait_and_landscape_models() {
        assert_eq!(preview_extent(2000.0, 4000.0), Some((512, 1024)));
        assert_eq!(preview_extent(400.0, 200.0), Some((400, 200)));
        assert_eq!(preview_extent(0.0, 200.0), None);
        assert_eq!(preview_extent(f32::NAN, 200.0), None);
        for aspect in [0.5, 1.0, 2.0] {
            let camera = Camera::new_with_params(45.0_f32.to_radians(), aspect, 0.01, 1000.0);
            let distance = framing_distance(50.0, &camera);
            for axis in [0, 1] {
                let half_angle = (1.0 / camera.projection_matrix()[axis][axis].abs()).atan();
                assert!(distance * half_angle.sin() > 50.0);
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_models_resolve_catalog_skins_without_cache_aliasing() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let catalog = GameplayCatalog::load(&vfs).unwrap();
        let mut names = Vec::new();
        for id in [3000, 3004, 3006, 3501, 3503, 3558] {
            let (equipment, model, texture) = if let Some(item) = catalog.properties.get(&id) {
                (false, &item.model, &item.texture)
            } else {
                let item = &catalog.equipment[&id];
                (true, &item.model, &item.texture)
            };
            let (path, chunks) = read_preview_model(&vfs, equipment, model, texture).unwrap();
            for chunk in &chunks {
                for atomic in &chunk.atomics {
                    let name = chunk.frames[atomic.frame as usize]
                        .name()
                        .unwrap_or_default();
                    assert!(!name.to_ascii_lowercase().starts_with("hook_"));
                }
            }
            let textures: Vec<_> = chunks
                .iter()
                .flat_map(|chunk| &chunk.geometries)
                .flat_map(|geometry| &geometry.materials)
                .filter_map(|material| material.texture.as_ref())
                .collect();
            assert!(!textures.is_empty());
            for diffuse in &textures {
                assert!(
                    CatalogTextureResolver
                        .resolve_texture(&vfs, Path::new(&path), &diffuse.name)
                        .is_some()
                );
            }
            names.push(textures[0].name.clone());
        }
        assert_ne!(names[0], names[1]);
        assert_ne!(names[1], names[2]);
        assert_ne!(names[3], names[4]);
    }
}
