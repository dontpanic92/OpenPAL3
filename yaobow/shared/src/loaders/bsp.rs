use std::{io::Read, path::Path, rc::Rc};

use anyhow::Context;
use crosscom::ComRc;
use fileformats::rwbs::{
    material::Material,
    read_bsp,
    sector::{AtomicSector, Sector},
};
use mini_fs::{MiniFs, StoreExt};
use radiance::{
    comdef::IEntity,
    rendering::ComponentFactory,
    scene::{CoreEntity, CoreScene},
};

use super::dff::DffLoaderConfig;
use crate::compat::rw::{bsp_visibility::BspVisibility, deferred::RwDeferredSceneExt};
use radiance::comdef::IEntityExt;

#[cfg(all(vulkan, feature = "pal4"))]
pub(crate) struct BspDrawWorld;

#[cfg(all(vulkan, feature = "pal4"))]
pub(crate) struct BspDrawSectorBounds {
    pub(crate) min: [f32; 3],
    pub(crate) max: [f32; 3],
}

pub fn create_entity_from_bsp_model<P: AsRef<Path>>(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: P,
    name: String,
    config: &DffLoaderConfig,
) -> anyhow::Result<ComRc<IEntity>> {
    load_bsp_model(component_factory, vfs, path, name, config, None, |_, _| {})
}

pub fn create_entity_from_bsp_world<P: AsRef<Path>>(
    scene: &CoreScene,
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: P,
    name: String,
    config: &DffLoaderConfig,
) -> anyhow::Result<ComRc<IEntity>> {
    load_bsp_model(
        component_factory,
        vfs,
        path,
        name,
        config,
        Some(scene),
        |_, _| {},
    )
}

pub(crate) fn load_bsp_model<P: AsRef<Path>>(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: P,
    name: String,
    config: &DffLoaderConfig,
    scene: Option<&CoreScene>,
    visit: impl FnOnce(&Sector, &mut [Material]),
) -> anyhow::Result<ComRc<IEntity>> {
    let entity = CoreEntity::create(name, true);
    let mut data = vec![];
    vfs.open(&path)
        .with_context(|| format!("opening BSP {}", path.as_ref().display()))?
        .read_to_end(&mut data)
        .with_context(|| format!("reading BSP {}", path.as_ref().display()))?;
    let mut chunks =
        read_bsp(&data).with_context(|| format!("parsing BSP {}", path.as_ref().display()))?;
    if let Some(world) = chunks.first_mut() {
        visit(&world.sector, &mut world.materials);
        if let Some(scene) = scene {
            let min = &world.bbox_min;
            let max = &world.bbox_max;
            let tree = visibility_tree(&world.sector, [min.x, min.y, min.z], [max.x, max.y, max.z])
                .with_context(|| {
                    format!("building BSP visibility for {}", path.as_ref().display())
                })?;
            scene.set_bsp_visibility(tree);
            #[cfg(all(vulkan, feature = "pal4"))]
            entity
                .inner::<CoreEntity>()
                .set_user_data(Some(Rc::new(BspDrawWorld)));
        }
        create_geometries(
            entity.clone(),
            component_factory,
            &world.sector,
            &world.materials,
            vfs,
            path,
            config,
        );
    }
    Ok(entity)
}

fn visibility_tree(sector: &Sector, min: [f32; 3], max: [f32; 3]) -> anyhow::Result<BspVisibility> {
    match sector {
        Sector::AtomicSector(_) => Ok(BspVisibility::Leaf { min, max }),
        Sector::PlaneSector(plane) => {
            let axis = match plane.sector_type {
                0 => 0,
                4 => 1,
                8 => 2,
                ty => anyhow::bail!("invalid BSP split axis byte offset {ty}"),
            };
            let mut left_max = max;
            let mut right_min = min;
            left_max[axis] = plane.left_value;
            right_min[axis] = plane.right_value;
            Ok(BspVisibility::Split {
                axis,
                split: plane.value,
                left_max: plane.left_value,
                right_min: plane.right_value,
                left: Box::new(visibility_tree(&plane.left_child, min, left_max)?),
                right: Box::new(visibility_tree(&plane.right_child, right_min, max)?),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires original Q01.bsp; set PAL4_ASSET_ROOT"]
    fn stock_q01_bsp_reads_prelight_after_normals() {
        fn count_shaded_vertices(sector: &Sector) -> usize {
            match sector {
                Sector::PlaneSector(plane) => {
                    count_shaded_vertices(&plane.left_child)
                        + count_shaded_vertices(&plane.right_child)
                }
                Sector::AtomicSector(leaf) => leaf
                    .prelit_colors
                    .iter()
                    .flatten()
                    .filter(|color| [color.r, color.g, color.b] != [255; 3])
                    .count(),
            }
        }

        let path = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/Q01/q01/Q01/Q01.bsp");
        let worlds = read_bsp(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(count_shaded_vertices(&worlds[0].sector), 241);
    }

    #[test]
    #[ignore = "requires original Q01.bsp; set PAL4_ASSET_ROOT"]
    fn stock_q01_bsp_preserves_native_loose_leaf_bounds() {
        fn leaves(node: &BspVisibility, result: &mut Vec<([u32; 3], [u32; 3])>) {
            match node {
                BspVisibility::Leaf { min, max } => {
                    result.push((min.map(f32::to_bits), max.map(f32::to_bits)));
                }
                BspVisibility::Split { left, right, .. } => {
                    leaves(left, result);
                    leaves(right, result);
                }
            }
        }

        let path = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/Q01/q01/Q01/Q01.bsp");
        let worlds = read_bsp(&std::fs::read(path).unwrap()).unwrap();
        let world = &worlds[0];
        let min = &world.bbox_min;
        let max = &world.bbox_max;
        let result =
            visibility_tree(&world.sector, [min.x, min.y, min.z], [max.x, max.y, max.z]).unwrap();
        let BspVisibility::Split {
            split,
            left_max,
            right_min,
            ..
        } = &result
        else {
            panic!("Q01 should have a split root");
        };
        assert_eq!(
            (*split, *left_max, *right_min),
            (-492.169_3, -96.373_05, -890.510_25)
        );
        let mut boxes = Vec::new();
        leaves(&result, &mut boxes);
        assert_eq!(boxes.len(), 84);
        assert_eq!(
            boxes[0],
            (
                [0xc6524078, 0xc5d51e02, 0xc5a3685e],
                [0xc500b7de, 0xc516516e, 0xc35e7a40]
            )
        );
        assert_eq!(
            boxes[83],
            (
                [0x452c7263, 0x44086fd0, 0xc5a3685e],
                [0x46206d67, 0x452ce992, 0x44f55523]
            )
        );
    }
}

fn create_geometries<P: AsRef<Path>>(
    entity: ComRc<IEntity>,
    component_factory: &Rc<dyn ComponentFactory>,
    sector: &Sector,
    materials: &[Material],
    vfs: &MiniFs,
    path: P,
    config: &DffLoaderConfig,
) {
    match sector {
        Sector::AtomicSector(a) => {
            create_geometry_from_atomic_sector(
                entity.clone(),
                component_factory,
                a,
                materials,
                vfs,
                path,
                config,
            );
        }
        Sector::PlaneSector(p) => {
            create_geometries(
                entity.clone(),
                component_factory,
                &p.left_child,
                materials,
                vfs,
                path.as_ref(),
                config,
            );
            create_geometries(
                entity.clone(),
                component_factory,
                &p.right_child,
                materials,
                vfs,
                path,
                config,
            );
        }
    }
}

fn create_geometry_from_atomic_sector<P: AsRef<Path>>(
    entity: ComRc<IEntity>,
    component_factory: &Rc<dyn ComponentFactory>,
    sector: &AtomicSector,
    materials: &[Material],
    vfs: &MiniFs,
    path: P,
    config: &DffLoaderConfig,
) {
    let vertices = sector.vertices.as_ref();
    let _normals = sector.normals.as_ref();
    let triangles = &sector.triangles;
    let prelit: Option<Vec<_>> = config
        .bsp_material_mode
        .and(sector.prelit_colors.as_ref())
        .map(|colors| {
            colors
                .iter()
                .map(|c| u32::from_le_bytes([c.r, c.g, c.b, c.a]))
                .collect()
        });

    let mut texcoord_sets = vec![];
    if let Some(t) = &sector.texcoords {
        texcoord_sets.push(t.clone());
    }

    if let Some(t) = &sector.texcoords2
        && (config.bsp_material_mode.is_none() || sector.texcoords.is_some())
    {
        texcoord_sets.push(t.clone());
    }

    let child = CoreEntity::create(format!("{}_sub", entity.name()), true);
    #[cfg(all(vulkan, feature = "pal4"))]
    if config.bsp_material_mode.is_some() {
        let min = &sector.bbox_min;
        let max = &sector.bbox_max;
        child
            .inner::<CoreEntity>()
            .set_user_data(Some(Rc::new(BspDrawSectorBounds {
                min: [min.x, min.y, min.z],
                max: [max.x, max.y, max.z],
            })));
    }
    entity.attach(child.clone());

    super::dff::create_geometry_internal(
        child,
        component_factory,
        vertices,
        None,
        prelit
            .as_deref()
            .map(|colors| (colors, fileformats::rwbs::FormatFlag::PRELIT)),
        &triangles,
        &texcoord_sets,
        materials,
        None,
        vfs,
        path.as_ref(),
        config.texture_resolver,
        config.bsp_material_mode,
        None,
        false,
        false,
        config.fog_exempt,
        None,
        false,
        false,
        None,
        None,
        false,
        None,
    );
}
