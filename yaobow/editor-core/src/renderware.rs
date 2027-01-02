use std::{collections::HashMap, path::Path};

use anyhow::{Context, Result};
use fileformats::rwbs::{clump::Clump, material::Material, world::World};
use mini_fs::MiniFs;
use shared::loaders::{Pal4TextureResolver, TextureResolver};

use crate::preview::{extension, read_bsp, read_preview_dff};

pub enum RenderwareGeometry {
    Dff(Vec<Clump>),
    Bsp(Box<World>),
}

/// Owned source data that can be sent from an asset worker to the renderer.
pub struct RenderwarePreview {
    pub geometry: RenderwareGeometry,
    textures: HashMap<String, Option<Vec<u8>>>,
}

impl RenderwarePreview {
    pub fn load(vfs: &MiniFs, path: &str, namespace: &str) -> Result<Self> {
        let mut geometry = if extension(path).as_deref() == Some("bsp") {
            RenderwareGeometry::Bsp(Box::new(
                read_bsp(vfs, path)?
                    .into_iter()
                    .next()
                    .context("This BSP file contains no world geometry.")?,
            ))
        } else {
            RenderwareGeometry::Dff(read_preview_dff(vfs, path)?)
        };
        let materials: Box<dyn Iterator<Item = &mut Material>> = match &mut geometry {
            RenderwareGeometry::Dff(chunks) => Box::new(
                chunks
                    .iter_mut()
                    .flat_map(|chunk| &mut chunk.geometries)
                    .flat_map(|geometry| &mut geometry.materials),
            ),
            RenderwareGeometry::Bsp(world) => Box::new(world.materials.iter_mut()),
        };
        let mut textures = HashMap::new();
        for material in materials {
            for texture in [
                &mut material.texture,
                &mut material.bump_map,
                &mut material.dual_uv_texture,
            ]
            .into_iter()
            .flatten()
            {
                for name in [&mut texture.name, &mut texture.mask_name] {
                    if !name.is_empty() {
                        // Retail models can use the same name for unrelated textures.
                        let key = format!("{namespace}{name}");
                        textures.entry(key.clone()).or_insert_with(|| {
                            Pal4TextureResolver.resolve_texture(vfs, Path::new(path), name)
                        });
                        *name = key;
                    }
                }
            }
        }
        Ok(Self { geometry, textures })
    }

    pub fn texture(&self, name: &str) -> Option<&[u8]> {
        self.textures.get(name)?.as_deref()
    }
}
