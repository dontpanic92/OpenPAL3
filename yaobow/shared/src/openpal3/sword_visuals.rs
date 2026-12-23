use common::store_ext::StoreExt2;
use crosscom::ComRc;
use image::RgbaImage;
use radiance_scripting::{comdef::services::ISprite, services::sprite::SpriteUploader};

use super::asset_manager::AssetManager;

const PARTICLES: usize = 168;

struct Particle {
    x: i32,
    y: i32,
    size: i32,
    color: [i32; 3],
    alpha: i32,
    speed: i32,
    star: bool,
}

struct Region {
    x: u32,
    y: u32,
    end: u32,
    destination_y: u32,
}

pub(crate) struct SwordVisuals {
    uploader: SpriteUploader,
    source: RgbaImage,
    destination: RgbaImage,
    texture: Option<ComRc<ISprite>>,
    flare: ComRc<ISprite>,
    star: ComRc<ISprite>,
    particles: Vec<Particle>,
    regions: Vec<Region>,
    last: Option<i32>,
    mode: Option<bool>,
    running: bool,
    burst: bool,
    seed: u32,
    revision: u64,
    phase_start: Option<i32>,
    spawn_phase: bool,
}

impl SwordVisuals {
    pub fn load(assets: &AssetManager, uploader: SpriteUploader) -> anyhow::Result<Self> {
        let load = |name: &str| -> anyhow::Result<RgbaImage> {
            let path = format!("/basedata/basedata/ui/GameMainUI/{name}");
            let bytes = assets.vfs().read_to_end(&path)?;
            Ok(image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)?.to_rgba8())
        };
        let upload = |image: &RgbaImage| {
            uploader
                .upload(image.to_vec(), image.width(), image.height())
                .ok_or_else(|| anyhow::anyhow!("cannot upload PAL3 Sword visual"))
        };
        let source = load("Sword/Data/J131Src.tga")?;
        let destination = load("Sword/Data/J131Dst.tga")?;
        let flare = upload(&load("Par_Effect/flare.tga")?)?;
        let star = upload(&load("Par_Effect/star.tga")?)?;
        let texture = Some(upload(&source)?);
        Ok(Self {
            uploader,
            source,
            destination,
            texture,
            flare,
            star,
            particles: Vec::new(),
            regions: Vec::new(),
            last: None,
            mode: None,
            running: false,
            burst: false,
            seed: 1,
            revision: 1,
            phase_start: None,
            spawn_phase: true,
        })
    }

    pub fn start(&mut self, element: i32, positive: bool) {
        if !(0..5).contains(&element) {
            return;
        }
        let y0 = [102, 137, 162, 188, 213][element as usize];
        let y1 = [137, 162, 188, 213, 237][element as usize];
        let dy0 = [0, 35, 60, 86, 111][element as usize];
        let x = if positive { 326 } else { 69 };
        self.regions.push(Region {
            x,
            y: y0,
            end: y1,
            destination_y: dy0,
        });
        self.running = true;
        self.burst = true;
    }

    pub fn update(&mut self, active: bool, positive: bool, now: i32) -> i32 {
        if self.mode.is_some_and(|old| old != positive) {
            self.burst = true;
        }
        self.mode = Some(positive);
        let elapsed = self.last.map_or(0, |last| now.wrapping_sub(last).max(0));
        self.last = Some(now);
        if self.phase_start.is_none() {
            self.phase_start = Some(now);
        }
        if self
            .phase_start
            .is_some_and(|start| now.wrapping_sub(start) > 2000)
        {
            self.phase_start = Some(now);
            self.spawn_phase = !self.spawn_phase;
        }
        let mut changed = false;
        self.regions.retain_mut(|region| {
            let mut remaining = false;
            for y in region.y..region.end {
                for dx in 0..110 {
                    let sx = region.x + dx;
                    let dy = region.destination_y + y - region.y;
                    if sx < self.source.width()
                        && y < self.source.height()
                        && dx < self.destination.width()
                        && dy < self.destination.height()
                    {
                        let target = self.destination.get_pixel(dx, dy);
                        let current = self.source.get_pixel_mut(sx, y);
                        for channel in 0..4 {
                            if current[channel] != target[channel] {
                                current[channel] =
                                    Self::step_channel(current[channel], target[channel], 5);
                                changed = true;
                                remaining = true;
                            }
                        }
                    }
                }
            }
            remaining
        });
        if changed {
            self.revision += 1;
            self.texture = self.uploader.upload(
                self.source.to_vec(),
                self.source.width(),
                self.source.height(),
            );
        }
        if active || self.running {
            if self.burst || (self.spawn_phase && self.particles.len() < PARTICLES) {
                self.spawn(positive);
                self.burst = false;
            }
            for particle in &mut self.particles {
                particle.y += particle.speed * elapsed.max(1) / 16;
                let fade = if particle.star { 8 } else { 12 };
                particle.alpha = (particle.alpha - elapsed.max(1) * fade / 16).max(0);
            }
            self.particles.retain(|particle| particle.alpha > 0);
            if !active && self.particles.is_empty() && self.regions.is_empty() {
                self.running = false;
            }
        } else {
            self.particles.clear();
        }
        self.texture.as_ref().map_or(0, |sprite| sprite.com_id())
    }

    pub fn image(&self) -> &RgbaImage {
        &self.source
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn spawn(&mut self, positive: bool) {
        let mut random = || {
            self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
            self.seed
        };
        let x = 370 + (random() % 40) as i32;
        let color = if positive {
            [
                224 + (random() % 10) as i32,
                84 + (random() % 10) as i32,
                138 + (random() % 10) as i32,
            ]
        } else {
            [
                58 + (random() % 10) as i32,
                128 + (random() % 10) as i32,
                198 + (random() % 10) as i32,
            ]
        };
        self.particles.push(Particle {
            x,
            y: 62,
            size: 32,
            color,
            alpha: 230 + (random() % 25) as i32,
            speed: 4 + (random() % 2) as i32,
            star: random() % 2 == 0,
        });
    }

    fn step_channel(current: u8, target: u8, step: u8) -> u8 {
        if current > target {
            current.saturating_sub(step).max(target)
        } else {
            current.saturating_add(step).min(target)
        }
    }

    pub fn particle(&self, index: i32, field: i32) -> i32 {
        let Ok(index) = usize::try_from(index) else {
            return 0;
        };
        let Some(particle) = self.particles.get(index) else {
            return 0;
        };
        match field {
            0 => {
                if particle.star {
                    self.star.com_id()
                } else {
                    self.flare.com_id()
                }
            }
            1 => particle.x,
            2 => particle.y,
            3 => particle.size,
            4 => particle.color[0],
            5 => particle.color[1],
            6 => particle.color[2],
            7 => particle.alpha,
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance_scripting::services::texture_cache::ImguiTextureCache;
    use std::rc::Rc;

    #[test]
    fn sword_j131_channel_step_clamps_to_target() {
        assert_eq!(SwordVisuals::step_channel(10, 20, 5), 15);
        assert_eq!(SwordVisuals::step_channel(18, 20, 5), 20);
        assert_eq!(SwordVisuals::step_channel(2, 0, 5), 0);
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_pal3_sword_j131_transition_and_particles() {
        let assets = AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
            crate::GameType::PAL3,
        );
        let cache = ImguiTextureCache::new(super::super::scene::alpha_test_factory());
        let mut visuals = SwordVisuals::load(&assets, SpriteUploader::new(&cache)).unwrap();
        assert_eq!(
            (visuals.source.width(), visuals.source.height()),
            (512, 256)
        );
        assert_eq!(
            (visuals.destination.width(), visuals.destination.height()),
            (128, 256)
        );
        let (dx, dy) = (0..110)
            .flat_map(|x| (0..35).map(move |y| (x, y)))
            .find(|&(x, y)| {
                visuals.source.get_pixel(326 + x, 102 + y) != visuals.destination.get_pixel(x, y)
            })
            .unwrap();
        let before = *visuals.source.get_pixel(326 + dx, 102 + dy);
        let target = *visuals.destination.get_pixel(dx, dy);
        visuals.start(0, true);
        assert_ne!(visuals.update(false, true, 0), 0);
        assert_ne!(visuals.particle(0, 0), 0);
        assert!((370..410).contains(&visuals.particle(0, 1)));
        assert_eq!(visuals.particle(0, 3), 32);
        assert!((224..234).contains(&visuals.particle(0, 4)));
        for now in (16..=960).step_by(16) {
            visuals.update(false, true, now);
        }
        assert_eq!(*visuals.source.get_pixel(326 + dx, 102 + dy), target);
        assert_ne!(before, target);
    }
}
