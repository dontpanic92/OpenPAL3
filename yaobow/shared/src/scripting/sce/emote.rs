use std::collections::HashMap;

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt, IScene, ISceneExt, ISceneManager},
    math::{Mat44, Vec3},
    radiance::UiManager,
};
use radiance_scripting::{
    UiManagerImmediateExt, comdef::services::ISprite, services::sprite::SpriteUploader,
};

use crate::{
    GameType,
    openpal3::{
        asset_manager::AssetManager, directors::SceneManagerExtensions, scene::RoleController,
    },
};

use super::{SceCommand, SceState};

#[derive(Clone, Copy)]
struct MarkSpec {
    size: [i32; 2],
    frames: u8,
    cycles: u8,
}

impl MarkSpec {
    fn for_game(game: GameType, id: i32) -> Option<Self> {
        // Native tables at PAL3 0x44e69b and PAL3A 0x454d40 (not the asset readme).
        let (width, height, frames) = match id {
            1 => (38, 54, 6),
            2 => (25, 57, 10),
            3 => (31, 43, 10),
            4 => (82, 51, 3),
            5 => (54, 32, 2),
            6 => (31, 41, 4),
            7 => (16, 111, 7),
            8 => (64, 46, 3),
            9 => (54, 32, 2),
            10 => (49, 40, 8),
            11 => (70, 42, 6),
            12 if game == GameType::PAL3A => (64, 45, 4),
            _ => return None,
        };
        Some(Self {
            size: [width, height],
            frames,
            cycles: if matches!(id, 2 | 3 | 7 | 10) { 1 } else { 3 },
        })
    }

    fn uv(self, frame: u8, width: i32, height: i32) -> Option<[f32; 4]> {
        let [w, h] = self.size;
        if width < w * i32::from(self.frames) || height < h {
            return None;
        }
        let x = i32::from(frame) * w;
        // D3D samples the sheet's bottom strip; the image decoder returns top-down pixels.
        Some([
            x as f32 / width as f32,
            (height - h) as f32 / height as f32,
            (x + w) as f32 / width as f32,
            1.,
        ])
    }
}

#[derive(Default)]
struct MarkClock {
    frame: u8,
    cycles: u8,
    elapsed: f32,
}

impl MarkClock {
    fn advance(&mut self, spec: MarkSpec, dt: f32) -> bool {
        if self.cycles >= spec.cycles {
            return false;
        }
        self.elapsed += dt;
        // PAL3 0x43a424 advances one frame strictly after 1/5 second and drops excess time.
        if self.elapsed > 0.2 {
            self.elapsed = 0.;
            self.frame += 1;
            if self.frame == spec.frames {
                self.cycles += 1;
                self.frame = if self.cycles == spec.cycles {
                    spec.frames - 1
                } else {
                    0
                };
            }
        }
        true
    }
}

struct ActiveMark {
    id: i32,
    spec: MarkSpec,
    clock: MarkClock,
    scene: ComRc<IScene>,
    role: ComRc<IEntity>,
}

#[derive(Default)]
pub(super) struct EmotionMarks {
    active: Option<ActiveMark>,
    uploader: Option<SpriteUploader>,
    sprites: HashMap<i32, Option<ComRc<ISprite>>>,
}

impl EmotionMarks {
    pub(super) fn set_uploader(&mut self, uploader: SpriteUploader) {
        self.uploader = Some(uploader);
        self.sprites.clear();
    }

    fn start(&mut self, game: GameType, scene: ComRc<IScene>, role: ComRc<IEntity>, id: i32) {
        self.active = MarkSpec::for_game(game, id).map(|spec| ActiveMark {
            id,
            spec,
            clock: MarkClock::default(),
            scene,
            role,
        });
    }

    pub(super) fn advance(&mut self, scene: Option<ComRc<IScene>>, dt: f32) {
        if let Some(mark) = &mut self.active
            && (!scene.is_some_and(|scene| std::ptr::eq(&*mark.scene, &*scene))
                || !mark.clock.advance(mark.spec, dt))
        {
            self.active = None;
        }
    }

    pub(super) fn draw(&mut self, scene: &ComRc<IScene>, ui: &UiManager, assets: &AssetManager) {
        let Some(mark) = &self.active else { return };
        if !std::ptr::eq(&*mark.scene, &**scene) || !mark.role.visible() {
            return;
        }
        let Some(uploader) = &self.uploader else {
            return;
        };
        let Some(anchor) = mark.anchor(assets.game()) else {
            return;
        };
        let camera = scene.camera();
        let view_projection = Mat44::multiplied(
            camera.projection_matrix(),
            &Mat44::inversed(camera.transform().matrix()),
        );
        let Some([x, y]) = project_mark(&view_projection, anchor) else {
            return;
        };
        let sprite = self.sprites.entry(mark.id).or_insert_with(|| {
            let path = format!("/basedata/basedata/ui/emote/em_{:02}.tga", mark.id);
            let bytes = assets.vfs().read_to_end(path).ok()?;
            let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)
                .ok()?
                .to_rgba8();
            let (w, h) = image.dimensions();
            uploader.upload(image.into_raw(), w, h)
        });
        let Some(sprite) = sprite else { return };
        let Some([u0, v0, u1, v1]) =
            mark.spec
                .uv(mark.clock.frame, sprite.width(), sprite.height())
        else {
            return;
        };
        let [w, h] = mark.spec.size;
        ui.with_ui_host(|host| {
            let x = (x * host.display_size_x() as f32).trunc() - (w / 2) as f32;
            let y = (y * host.display_size_y() as f32).trunc() - h as f32;
            host.image_rect(
                sprite.com_id(),
                x,
                y,
                x + w as f32,
                y + h as f32,
                u0,
                v0,
                u1,
                v1,
            );
        });
    }
}

impl ActiveMark {
    fn anchor(&self, game: GameType) -> Option<Vec3> {
        let controller = RoleController::get_role_controller(self.role.clone())?;
        let controller = controller.inner::<RoleController>();
        let transform = self.role.world_transform();
        let mut anchor = transform.position();
        if game == GameType::PAL3A
            && let Some(tag) = controller.attachment_transform("tag_headpos")
        {
            // PAL3A 0x4106e3 samples the head tag, falling back to the PAL3 bounds calculation.
            let world = Mat44::multiplied(transform.matrix(), &tag);
            anchor = Vec3::new(world[0][3], world[1][3], world[2][3]);
        } else {
            let (min, max) = controller.collision_bounds()?;
            anchor.y += max.y - min.y;
        }
        if game == GameType::PAL3A {
            anchor.y += 1.;
        }
        if self.id == 7 {
            anchor.y -= 20.;
        }
        Some(anchor)
    }
}

fn project_mark(m: &Mat44, p: Vec3) -> Option<[f32; 2]> {
    let clip = |r: usize| m[r][0] * p.x + m[r][1] * p.y + m[r][2] * p.z + m[r][3];
    let w = clip(3);
    let x = clip(0) / w;
    let y = clip(1) / w;
    (w.is_finite() && w > 0. && x.is_finite() && y.is_finite())
        .then_some([(1. + x) * 0.5, (1. - y) * 0.5])
}

#[derive(Clone, Debug)]
pub(super) struct SceCommandRoleEmote {
    role: i32,
    id: i32,
    waiting: bool,
}

impl SceCommandRoleEmote {
    pub(super) fn new(role: i32, id: i32, waiting: bool) -> Self {
        Self { role, id, waiting }
    }
}

impl SceCommand for SceCommandRoleEmote {
    fn initialize(&mut self, scenes: ComRc<ISceneManager>, state: &mut SceState) {
        let wait_for_mark = std::mem::take(&mut self.waiting);
        let game = state.asset_mgr().game();
        if game.is_pal3_family()
            && let Some(scene) = scenes.scene()
            && let Some(role) = scenes.get_resolved_role(state, self.role)
        {
            state.emotion_marks.start(game, scene, role, self.id);
            self.waiting = wait_for_mark && state.emotion_marks.active.is_some();
            let sound = match self.id {
                1 => Some("we06"),
                11 => Some("we05"),
                _ => None,
            };
            if let Some(sound) = sound
                && let Err(err) = state.global_state_mut().play_sound_with_count(sound, 1)
            {
                log::warn!("Cannot play emotion mark sound {sound}: {err}");
            }
        }
    }

    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        // Native scripts all track the same overlay, even if another script replaces its mark.
        !self.waiting || state.emotion_marks.active.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::scene::{CoreEntity, CoreScene};

    #[test]
    fn mark_animates_at_strict_frame_boundary_and_expires_after_authored_cycles() {
        let once = MarkSpec::for_game(GameType::PAL3, 10).unwrap();
        let mut clock = MarkClock::default();
        assert!(clock.advance(once, 0.2));
        assert_eq!(clock.frame, 0);
        assert!(clock.advance(once, 0.001));
        assert_eq!(clock.frame, 1);
        assert!(clock.advance(once, 1.));
        assert_eq!(clock.frame, 2, "large ticks still advance only one frame");
        for _ in 2..8 {
            assert!(clock.advance(once, 0.21));
        }
        assert_eq!(clock.frame, 7);
        assert!(!clock.advance(once, 0.));

        let repeat = MarkSpec::for_game(GameType::PAL3, 5).unwrap();
        let mut clock = MarkClock::default();
        for frame in [1, 0, 1, 0, 1, 1] {
            assert!(clock.advance(repeat, 0.21));
            assert_eq!(clock.frame, frame);
        }
        assert!(!clock.advance(repeat, 0.));
    }

    #[test]
    fn replacing_a_mark_restarts_the_shared_overlay_until_clear_or_scene_exit() {
        let scene = CoreScene::create();
        let role = CoreEntity::create("role".into(), true);
        let mut marks = EmotionMarks::default();
        marks.start(GameType::PAL3, scene.clone(), role.clone(), 1);
        marks.advance(Some(scene.clone()), 0.21);
        assert_eq!(marks.active.as_ref().unwrap().clock.frame, 1);
        marks.start(GameType::PAL3, scene.clone(), role.clone(), 2);
        let replacement = marks.active.as_ref().unwrap();
        assert_eq!((replacement.id, replacement.clock.frame), (2, 0));
        marks.start(GameType::PAL3, scene.clone(), role.clone(), 0);
        assert!(marks.active.is_none());
        marks.start(GameType::PAL3, scene, role, 1);
        marks.advance(Some(CoreScene::create()), 0.);
        assert!(marks.active.is_none());
    }

    #[test]
    fn projection_keeps_marks_above_the_anchor_and_rejects_points_behind_camera() {
        let mut matrix = Mat44::new_identity();
        matrix[3][2] = -1.;
        matrix[3][3] = 0.;
        assert_eq!(
            project_mark(&matrix, Vec3::new(0.5, 0.5, -1.)),
            Some([0.75, 0.25])
        );
        assert!(project_mark(&matrix, Vec3::new(0., 0., 1.)).is_none());
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_mark_sheets_fit_native_frames_in_the_bottom_strip() {
        for (game, path, last) in [
            (GameType::PAL3, "PAL3_ASSET_PATH", 11),
            (GameType::PAL3A, "PAL3A_ASSET_PATH", 12),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(path).unwrap(), None);
            for id in 1..=last {
                let spec = MarkSpec::for_game(game, id).unwrap();
                let bytes = vfs
                    .read_to_end(format!("/basedata/basedata/ui/emote/em_{id:02}.tga"))
                    .unwrap();
                let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)
                    .unwrap()
                    .to_rgba8();
                let (w, h) = image.dimensions();
                let uv = spec.uv(spec.frames - 1, w as i32, h as i32).unwrap();
                assert!(uv[2] <= 1.);
                let top = h - spec.size[1] as u32;
                let alpha = |y0, y1| {
                    (y0..y1)
                        .flat_map(|y| (0..w).map(move |x| (x, y)))
                        .map(|p| u32::from(image[p][3]))
                        .sum::<u32>()
                };
                assert!(
                    alpha(top, h) > alpha(0, top),
                    "mark {id} in {path} is not bottom-packed"
                );
            }
            assert!(MarkSpec::for_game(game, last + 1).is_none());
        }
    }
}
