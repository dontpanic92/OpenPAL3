use std::{io::Read, path::Path, rc::Rc};

use anyhow::Context;
use crosscom::ComRc;
use fileformats::rwbs::{
    extension::{BinMesh, Extension},
    material::Material,
    read_bsp,
    sector::{AtomicSector, Sector},
    world::World,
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

#[cfg(feature = "pal4")]
pub(crate) struct BspDrawSectorBounds {
    pub(crate) ordinal: usize,
    #[cfg(vulkan)]
    pub(crate) min: [f32; 3],
    #[cfg(vulkan)]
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

pub fn create_entity_from_bsp_world_data(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    entity: ComRc<IEntity>,
    config: &DffLoaderConfig,
    world: &World,
) {
    create_geometries(
        entity,
        component_factory,
        &world.sector,
        &world.materials,
        vfs,
        path,
        config,
        &mut 0,
    );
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
        create_entity_from_bsp_world_data(
            component_factory,
            vfs,
            path.as_ref(),
            entity.clone(),
            config,
            world,
        );
    }
    Ok(entity)
}

fn visibility_tree(sector: &Sector, min: [f32; 3], max: [f32; 3]) -> anyhow::Result<BspVisibility> {
    visibility_node(sector, min, max, &mut 0)
}

fn visibility_node(
    sector: &Sector,
    min: [f32; 3],
    max: [f32; 3],
    next_leaf: &mut usize,
) -> anyhow::Result<BspVisibility> {
    match sector {
        Sector::AtomicSector(_) => {
            let ordinal = *next_leaf;
            *next_leaf += 1;
            Ok(BspVisibility::Leaf { ordinal, min, max })
        }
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
                left: Box::new(visibility_node(
                    &plane.left_child,
                    min,
                    left_max,
                    next_leaf,
                )?),
                right: Box::new(visibility_node(
                    &plane.right_child,
                    right_min,
                    max,
                    next_leaf,
                )?),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bsp_draw_packets_keep_repeated_material_rows_and_strip_winding() {
        let rows = [
            BinMesh {
                material: 2,
                indices: vec![0, 1, 2, 2, 3, 4],
            },
            BinMesh {
                material: 1,
                indices: vec![0, 1, 3],
            },
            BinMesh {
                material: 2,
                indices: vec![1, 2, 4],
            },
        ];
        assert_eq!(
            mesh_draw_packets(&rows, false, 5, 3).unwrap(),
            [
                (2, vec![0, 1, 2, 2, 3, 4]),
                (1, vec![0, 1, 3]),
                (2, vec![1, 2, 4]),
            ]
        );
        assert_eq!(
            mesh_draw_packets(&rows, true, 5, 3).unwrap()[0],
            (2, vec![0, 1, 2, 4, 3, 2])
        );
        assert!(mesh_draw_packets(&rows, true, 4, 3).is_err());
        assert!(mesh_draw_packets(&rows, false, 5, 2).is_err());
    }

    #[test]
    #[ignore = "requires original Q01 and M01/1 BSPs; set PAL4_ASSET_ROOT"]
    fn stock_bsp_draw_packets_preserve_faces_in_authored_material_order() {
        fn leaves<'a>(sector: &'a Sector, result: &mut Vec<&'a AtomicSector>) {
            match sector {
                Sector::AtomicSector(leaf) => result.push(leaf),
                Sector::PlaneSector(plane) => {
                    leaves(&plane.left_child, result);
                    leaves(&plane.right_child, result);
                }
            }
        }

        fn face(material: u16, [a, b, c]: [u32; 3]) -> (u16, [u32; 3]) {
            (material, [a, b, c].min([b, c, a]).min([c, a, b]))
        }

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        for (path, count) in [
            ("gamedata/Q01/q01/Q01/Q01.bsp", 31),
            ("gamedata/m01/m01/1/1.bsp", 21),
        ] {
            let worlds = read_bsp(&std::fs::read(root.join(path)).unwrap()).unwrap();
            let world = &worlds[0];
            let mut sectors = Vec::new();
            leaves(&world.sector, &mut sectors);
            let mut nonempty = 0;
            for (index, leaf) in sectors.into_iter().enumerate() {
                if leaf.triangles.is_empty() {
                    continue;
                }
                nonempty += 1;
                let packets = sector_draw_packets(leaf, world.materials.len())
                    .unwrap()
                    .unwrap();
                if count == 31 && index == 56 {
                    let materials: Vec<_> = packets.iter().map(|(material, _)| *material).collect();
                    assert_eq!(
                        materials,
                        [
                            6, 5, 7, 8, 9, 54, 55, 58, 68, 69, 105, 106, 110, 127, 129, 135
                        ]
                    );
                    assert_eq!(leaf.triangles[0].material, 5);
                }
                let mut source: Vec<_> = leaf
                    .triangles
                    .iter()
                    .map(|t| face(t.material, t.index.map(u32::from)))
                    .collect();
                let mut decoded: Vec<_> = packets
                    .iter()
                    .flat_map(|(material, indices)| {
                        indices
                            .chunks_exact(3)
                            .map(|indices| face(*material, [indices[0], indices[1], indices[2]]))
                    })
                    .collect();
                source.sort_unstable();
                decoded.sort_unstable();
                assert_eq!(source, decoded, "{path} leaf {index}");
            }
            assert_eq!(nonempty, count);
        }
    }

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
                BspVisibility::Leaf { ordinal, min, max } => {
                    assert_eq!(*ordinal, result.len());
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
    next_leaf: &mut usize,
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
                *next_leaf,
            );
            *next_leaf += 1;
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
                next_leaf,
            );
            create_geometries(
                entity.clone(),
                component_factory,
                &p.right_child,
                materials,
                vfs,
                path,
                config,
                next_leaf,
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
    #[cfg_attr(not(feature = "pal4"), allow(unused_variables))] ordinal: usize,
) {
    let vertices = sector.vertices.as_ref();
    let _normals = sector.normals.as_ref();
    let triangles = &sector.triangles;
    let packets = if cfg!(feature = "pal4") && config.bsp_material_mode.is_some() {
        match sector_draw_packets(sector, materials.len()) {
            Ok(packets) => packets,
            Err(error) => {
                log::warn!("BSP BinMesh rejected for {:?}: {error:#}", path.as_ref());
                None
            }
        }
    } else {
        None
    };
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
    #[cfg(feature = "pal4")]
    if config.bsp_material_mode.is_some() {
        child
            .inner::<CoreEntity>()
            .set_user_data(Some(Rc::new(BspDrawSectorBounds {
                ordinal,
                #[cfg(vulkan)]
                min: [sector.bbox_min.x, sector.bbox_min.y, sector.bbox_min.z],
                #[cfg(vulkan)]
                max: [sector.bbox_max.x, sector.bbox_max.y, sector.bbox_max.z],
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
        triangles,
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
        None,
        None,
        packets,
    );
}

fn sector_draw_packets(
    sector: &AtomicSector,
    materials: usize,
) -> anyhow::Result<Option<Vec<(u16, Vec<u32>)>>> {
    let Some(mesh) = sector
        .extensions
        .iter()
        .find_map(|extension| match extension {
            Extension::BinMeshPlugin(mesh) => Some(mesh),
            _ => None,
        })
    else {
        return Ok(None);
    };
    let (rows, strip) = if let Some(rows) = mesh.triangle_lists() {
        (rows, false)
    } else {
        (
            mesh.triangle_strips()
                .context("unsupported sector BinMesh topology")?,
            true,
        )
    };
    let packets = mesh_draw_packets(rows, strip, sector.vertices.len(), materials)?;
    anyhow::ensure!(
        !packets.is_empty() || sector.triangles.is_empty(),
        "nonempty sector has no drawable BinMesh packets"
    );
    Ok(Some(packets))
}

fn mesh_draw_packets(
    rows: &[BinMesh],
    strip: bool,
    vertices: usize,
    materials: usize,
) -> anyhow::Result<Vec<(u16, Vec<u32>)>> {
    let mut packets = Vec::new();
    for row in rows {
        let material = u16::try_from(row.material).context("oversized sector BinMesh material")?;
        anyhow::ensure!(
            usize::from(material) < materials,
            "invalid sector BinMesh material"
        );
        anyhow::ensure!(
            row.indices.iter().all(|&index| (index as usize) < vertices),
            "invalid sector BinMesh vertex index"
        );
        let indices = if strip {
            let mut triangles = Vec::new();
            for (i, face) in row.indices.windows(3).enumerate() {
                let [a, b, c] = [face[0], face[1], face[2]];
                if a != b && b != c && c != a {
                    triangles.extend(if i % 2 == 0 { [a, b, c] } else { [c, b, a] });
                }
            }
            triangles
        } else {
            anyhow::ensure!(
                row.indices.len() % 3 == 0,
                "incomplete sector BinMesh triangle"
            );
            row.indices.clone()
        };
        if !indices.is_empty() {
            packets.push((material, indices));
        }
    }
    Ok(packets)
}
