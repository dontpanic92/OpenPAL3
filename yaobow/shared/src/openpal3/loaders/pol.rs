use crate::openpal3::presentation::{Pal3ActorMaterialDef, Pal3GeomMaterialDef};
use crate::openpal3::scene::{ScriptMeshBounds, ScriptPathBox};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pol::{PolFile, PolMaterialInfo, PolTriangle, PolVertex, read_pol};
use mini_fs::{MiniFs, StoreExt};
use radiance::comdef::{IEntity, IStaticMeshComponent};
use radiance::components::mesh::{Geometry, StaticMeshComponent, TexCoord};
use radiance::math::{Mat44, Vec3};
#[cfg(any(vulkan, vitagl, wgpu_web))]
use radiance::rendering::{AlphaKind, TextureAnimation};
use radiance::rendering::{
    BlendMode, ComponentFactory, LightMapMaterialDef, MaterialDef, SamplerDef, SimpleMaterialDef,
};
use radiance::scene::CoreEntity;
use std::io::BufReader;
use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

use super::texture::{TextureKind, TextureRequest, TextureSource};

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(vulkan)]
    #[test]
    fn animated_lightmap_reuses_dds_probes_and_falls_back_to_tga() {
        use mini_fs::{RamFile, RamFs, Store};
        use std::{cell::RefCell, io, sync::Arc};

        struct CountingTextures(RamFs, Rc<RefCell<Vec<PathBuf>>>);

        impl Store for CountingTextures {
            type File = RamFile;

            fn open_path(&self, path: &Path) -> io::Result<Self::File> {
                self.1.borrow_mut().push(path.into());
                self.0.open_path(path)
            }
        }

        let mut dds = vec![0; 144];
        for (offset, value) in [
            (4, 124u32),
            (8, 0x81007),
            (12, 4),
            (16, 4),
            (20, 16),
            (76, 32),
            (80, 4),
            (108, 0x1000),
        ] {
            dds[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        dds[..4].copy_from_slice(b"DDS ");
        dds[84..88].copy_from_slice(b"DXT3");
        dds[128..136].fill(0xff);
        dds[136..138].copy_from_slice(&0xf800u16.to_le_bytes());
        let tga = &[
            0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 24, 0, 0, 255, 0,
        ][..];
        let mut files = RamFs::new();
        files.touch("probe/atlas.dds", dds.clone());
        files.touch("probe/wave01.dds", dds.clone());
        files.touch("probe/wave02.dds", dds);
        files.touch("probe/wave03.tga", tga);
        files.touch("probe/wave_cfg.txt", &b"3 50"[..]);
        let opens = Rc::new(RefCell::new(Vec::new()));
        let vfs = MiniFs::new(false).mount("/", CountingTextures(files, opens.clone()));
        let subset = PolMaterialInfo {
            use_alpha: 3,
            unknown_68: vec![1.; 16],
            unknown_float: 0.,
            texture_count: 2,
            texture_names: vec!["atlas.bmp".into(), "wave01.tga".into()],
            unknown2: 0,
            unknown3: 0,
            unknown4: 0,
            triangle_count: 0,
            triangles: vec![],
        };

        let source = TextureSource::new(&vfs, Some(TextureSource::new_scope()));
        let material = load_material(&subset, false, source, "/probe/model.pol");
        let animation = material.texture_animation().unwrap();
        assert_eq!(material.blend(), BlendMode::AlphaTest);
        assert_eq!(animation.slot, 1);
        assert_eq!(animation.frames.len(), 2);
        assert!(animation.frames[0].name().ends_with("wave02.dds"));
        assert!(animation.frames[1].name().ends_with("wave03.tga"));
        material.textures()[1]
            .with_image(|image| assert_eq!(image.unwrap().get_pixel(0, 0).0, [255, 0, 0, 255]));
        assert_eq!(
            opens.take(),
            [
                "probe/wave_cfg.txt",
                "probe/wave01.dds",
                "probe/wave02.dds",
                "probe/wave03.dds",
                "probe/wave03.tga",
                "probe/atlas.dds",
            ]
            .map(PathBuf::from)
        );
        let second = load_material(&subset, false, source, "/probe/model.pol");
        assert!(Arc::ptr_eq(&material.textures()[0], &second.textures()[0]));
        assert!(Arc::ptr_eq(
            &animation.frames[1],
            &second.texture_animation().unwrap().frames[1]
        ));
        assert_eq!(
            opens.take(),
            ["probe/wave_cfg.txt", "probe/wave01.dds"].map(PathBuf::from)
        );
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_baked_pol_materials_route_to_native_coverage_and_blend() {
        use radiance::rendering::{AddressMode, DepthMode};

        for root in ["PAL3_ASSET_PATH", "PAL3A_ASSET_PATH"] {
            let vfs = packfs::init_virtual_fs(std::env::var(root).unwrap(), None);
            let path = Path::new("/scene/m01/2/2.pol");
            let (geometry, _, _, _) = load_pol_model(
                TextureSource::new(&vfs, None),
                path,
                vfs.open(path).unwrap(),
            )
            .unwrap();
            let mut passes = [0; 3];
            for g in &geometry {
                let material = &g.material;
                if material.program() != &crate::openpal3::presentation::PAL3_LIGHTMAP_PROGRAM {
                    continue;
                }
                assert_eq!(material.samplers()[0].address_u, AddressMode::Clamp);
                assert_eq!(material.samplers()[1].address_u, AddressMode::Repeat);
                match material.blend() {
                    BlendMode::Opaque => passes[0] += 1,
                    BlendMode::AlphaTest => {
                        assert_eq!(material.params().alpha_ref, 245. / 255.);
                        assert_eq!(material.depth(), DepthMode::TestWrite);
                        passes[1] += 1;
                    }
                    BlendMode::AlphaBlend => {
                        assert_eq!(material.params().alpha_ref, 0.);
                        assert_eq!(material.depth(), DepthMode::TestOnly);
                        passes[2] += 1;
                    }
                    BlendMode::Screen | BlendMode::Additive => {
                        assert_eq!(material.depth(), DepthMode::TestOnly);
                    }
                    _ => panic!("unexpected baked pass for {root}"),
                }
            }
            assert!(
                passes.into_iter().all(|count| count > 0),
                "{root}: {passes:?}"
            );
            assert!(passes[2] <= passes[1], "{root}: {passes:?}");
        }
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_baked_screen_material_is_not_a_cutout() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let path = Path::new("/scene/q01/dn01/dn01.pol");
        let (geometry, _, _, _) = load_pol_model(
            TextureSource::new(&vfs, None),
            path,
            vfs.open(path).unwrap(),
        )
        .unwrap();
        let screen = geometry
            .iter()
            .find(|g| g.material.blend() == BlendMode::Screen)
            .expect("DN01 has an authored screen-blended subset");
        assert_eq!(
            screen.material.program(),
            &crate::openpal3::presentation::PAL3_LIGHTMAP_PROGRAM
        );
        assert_eq!(
            screen.material.depth(),
            radiance::rendering::DepthMode::TestOnly
        );
        assert!(pol_alpha_blend_pass(screen).is_none());
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_unbaked_pol_preserves_authored_vertex_color_and_coverage() {
        use radiance::rendering::{DepthMode, VertexComponents};

        for (root, path) in [
            ("PAL3_ASSET_PATH", "/scene/m23/4/_a.pol"),
            ("PAL3A_ASSET_PATH", "/scene/m17/4/_j.pol"),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(root).unwrap(), None);
            let pol = read_pol(&mut BufReader::new(vfs.open(path).unwrap())).unwrap();
            let (mesh, subset) = pol
                .meshes
                .iter()
                .filter(|mesh| {
                    mesh.vertex_type
                        .has(fileformats::pol::PolVertexComponents::UNKNOWN4)
                })
                .find_map(|mesh| {
                    mesh.material_info
                        .iter()
                        .find(|m| m.use_alpha == 1 && !m.triangles.is_empty())
                        .map(|m| (mesh, m))
                })
                .unwrap();
            let vertex = &mesh.vertices[usize::from(subset.triangles[0].indices[0])];
            let expected = vertex.unknown4.unwrap().to_bits();
            let (geometry, _, _, _) = load_pol_model(
                TextureSource::new(&vfs, None),
                Path::new(path),
                vfs.open(path).unwrap(),
            )
            .unwrap();
            let passes = geometry
                .windows(2)
                .find(|passes| {
                    let (coverage, blended) = (&passes[0], &passes[1]);
                    let color = coverage
                        .vertices
                        .layout()
                        .get_offset(VertexComponents::DIFFUSE_ARGB);
                    coverage.material.program() == &crate::openpal3::presentation::PAL3_GEOM_PROGRAM
                        && coverage.material.params().uses_vertex_color
                        && coverage.material.blend() == BlendMode::AlphaTest
                        && blended.material.blend() == BlendMode::AlphaBlend
                        && color.is_some_and(|offset| {
                            coverage.vertices.data().get(offset..offset + 4)
                                == Some(expected.to_ne_bytes().as_slice())
                        })
                })
                .expect("authored color survived loading into both transparency passes");
            let coverage = &passes[0].material;
            assert_eq!(coverage.params().light_sample_point, Some([0.; 3]));
            assert_eq!(coverage.params().alpha_ref, 245. / 255.);
            assert_eq!(coverage.depth(), DepthMode::TestWrite);
            assert_eq!(passes[1].material.depth(), DepthMode::TestOnly);
        }
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_pol_animation_uses_numbered_diffuse_frames_and_native_interval() {
        for (root, path) in [
            ("PAL3_ASSET_PATH", "/scene/m01/2/2.pol"),
            ("PAL3A_ASSET_PATH", "/scene/m19/1/1.pol"),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(root).unwrap(), None);
            let (geometry, _, _, _) = load_pol_model(
                TextureSource::new(&vfs, None),
                Path::new(path),
                vfs.open(path).unwrap(),
            )
            .unwrap();
            let material = geometry
                .iter()
                .map(|g| &g.material)
                .find(|m| {
                    m.texture_animation().is_some_and(|animation| {
                        Path::new(m.textures()[animation.slot].name())
                            .file_name()
                            .is_some_and(|name| name.eq_ignore_ascii_case("w0001.dds"))
                    })
                })
                .unwrap_or_else(|| panic!("{path} has authored animated POL diffuse textures"));
            let animation = material.texture_animation().unwrap();
            assert_eq!(
                material.program(),
                &crate::openpal3::presentation::PAL3_LIGHTMAP_PROGRAM
            );
            assert_eq!(animation.slot, 1);
            assert_eq!(animation.frame_ms.get(), 50);
            assert_eq!(animation.frames.len(), 29);
            assert!(Path::new(animation.frames[0].name()).ends_with("w0002.dds"));
            assert!(Path::new(animation.frames[28].name()).ends_with("w0030.dds"));

            let mut pol = read_pol(&mut BufReader::new(vfs.open(path).unwrap())).unwrap();
            let subset = pol
                .meshes
                .iter_mut()
                .flat_map(|mesh| &mut mesh.material_info)
                .find(|subset| {
                    subset.texture_names.get(1).is_some_and(|name| {
                        name.as_str()
                            .unwrap()
                            .to_ascii_lowercase()
                            .starts_with("w0001.")
                    })
                })
                .unwrap();
            subset.use_alpha = 3;
            let material = load_material(subset, false, TextureSource::new(&vfs, None), path);
            assert!(material.texture_animation().is_some());
            assert_eq!(
                material.blend(),
                BlendMode::AlphaTest,
                "{root}: animated DXT3 overrides additive"
            );
        }
    }

    #[cfg(vulkan)]
    #[test]
    fn baked_additive_material_retains_authored_reflectance_and_uses_read_only_depth() {
        let material = PolMaterialInfo {
            use_alpha: 3,
            unknown_68: vec![
                0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 1., 1., 1., 1., 0.9, 0.8, 0.7, 0.6,
            ],
            unknown_float: 0.,
            texture_count: 2,
            texture_names: vec!["atlas.bmp".into(), "diffuse.bmp".into()],
            unknown2: 0,
            unknown3: 0,
            unknown4: 0,
            triangle_count: 0,
            triangles: vec![],
        };
        let vfs = MiniFs::new(false);
        let baked = load_material(
            &material,
            false,
            TextureSource::new(&vfs, None),
            "/test/pol/model.pol",
        );
        assert_eq!(
            baked.program(),
            &crate::openpal3::presentation::PAL3_LIGHTMAP_PROGRAM
        );
        assert_eq!(baked.blend(), BlendMode::Additive);
        assert_eq!(baked.depth(), radiance::rendering::DepthMode::TestOnly);
        assert_eq!(baked.params().tint, [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(baked.params().ambient, [0.5, 0.6, 0.7, 0.8]);
        assert_eq!(baked.params().emissive, [0.9, 0.8, 0.7, 0.6]);
    }

    #[test]
    #[ignore = "requires PAL3_POL_CACHE_ORACLE from local original POL loading"]
    fn model_boxes_match_original_pol_loading() {
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_POL_CACHE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let source: Vec<u8> = case["source"]
                .as_array()
                .unwrap()
                .iter()
                .map(|byte| byte.as_u64().unwrap() as u8)
                .collect();
            let pol = read_pol(&mut std::io::Cursor::new(source)).unwrap();
            let model = native_model_box(&pol).unwrap();
            for row in 0..4 {
                for col in 0..4 {
                    assert_eq!(
                        model.transform[row][col].to_bits(),
                        case["matrix"][col * 4 + row].as_u64().unwrap() as u32,
                        "version {} count {} [{row}][{col}]",
                        case["version"],
                        pol.mesh_count
                    );
                }
            }
            assert_eq!(
                [model.size.x, model.size.y, model.size.z].map(f32::to_bits),
                std::array::from_fn(|axis| case["size"][axis].as_u64().unwrap() as u32)
            );
        }
    }
}

pub fn create_entity_from_pol_model<P: AsRef<Path>>(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: P,
    name: String,
    visible: bool,
) -> ComRc<IEntity> {
    try_create_entity_from_pol_model(component_factory, vfs, path, name, visible).unwrap()
}

pub(crate) fn try_create_entity_from_pol_model<P: AsRef<Path>>(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: P,
    name: String,
    visible: bool,
) -> anyhow::Result<ComRc<IEntity>> {
    let path = path.as_ref();
    create_pol_entity_from_open_file(
        component_factory,
        TextureSource::new(vfs, None),
        path,
        vfs.open(path)?,
        name,
        visible,
    )
}

pub(in crate::openpal3) fn create_pol_entity_from_open_file(
    component_factory: &Rc<dyn ComponentFactory>,
    source: TextureSource<'_>,
    path: &Path,
    file: mini_fs::File,
    name: String,
    visible: bool,
) -> anyhow::Result<ComRc<IEntity>> {
    let (geometries, bounds, script_box, mesh_count) = load_pol_model(source, path, file)?;
    Ok(create_pol_entity(
        component_factory,
        name,
        visible,
        geometries,
        bounds,
        script_box,
        mesh_count,
    ))
}

pub fn create_entity_from_pol_file(
    component_factory: &Rc<dyn ComponentFactory>,
    vfs: &MiniFs,
    path: &Path,
    name: String,
    pol: &PolFile,
) -> ComRc<IEntity> {
    create_pol_entity(
        component_factory,
        name,
        true,
        pol_geometries(TextureSource::new(vfs, None), path, pol),
        model_bounds(pol),
        native_model_box(pol),
        pol.meshes.len(),
    )
}

fn create_pol_entity(
    component_factory: &Rc<dyn ComponentFactory>,
    name: String,
    visible: bool,
    geometries: Vec<Geometry>,
    bounds: Option<(Vec3, Vec3)>,
    script_box: Option<ScriptPathBox>,
    mesh_count: usize,
) -> ComRc<IEntity> {
    let entity = CoreEntity::create(name, visible);
    let mesh_component =
        StaticMeshComponent::new(entity.clone(), geometries, component_factory.clone());
    // The native multi-mesh POL root has no geometry. SetBlend (unlike
    // SetBlendRecursive) never changes its children.
    if mesh_count == 1 {
        crate::openpal3::presentation::Pal3NodeBlend::mark_target(&entity);
    }
    if let Some(bounds) = bounds {
        mesh_component.set_model_bounds(bounds);
    }
    if let Some(model) = script_box {
        mesh_component.set_model_oriented_bounds(model.transform, model.size);
    }
    entity.add_component(
        IStaticMeshComponent::uuid(),
        crosscom::ComRc::from_object(mesh_component),
    );
    entity
}

/// Returns the load-time native box, without applying the entity's scene pose.
pub fn script_model_box(entity: &ComRc<IEntity>) -> Option<ScriptPathBox> {
    let component = entity.get_component(IStaticMeshComponent::uuid())?;
    let (transform, size) = component
        .inner::<StaticMeshComponent>()
        .model_oriented_bounds()?;
    Some(ScriptPathBox { transform, size })
}

fn native_model_box(pol: &PolFile) -> Option<ScriptPathBox> {
    // POL uses its root for one mesh, identity-framed children for multiple meshes.
    let meshes: Vec<_> = pol
        .meshes
        .iter()
        .map(|mesh| ScriptMeshBounds {
            transform: Mat44::new_identity(),
            min: Vec3::new(mesh.aabb_min.x, mesh.aabb_min.y, mesh.aabb_min.z),
            max: Vec3::new(mesh.aabb_max.x, mesh.aabb_max.y, mesh.aabb_max.z),
        })
        .collect();
    ScriptPathBox::from_mesh_bounds(Mat44::new_identity(), &meshes).ok()
}

pub(in crate::openpal3) fn create_menu_preview(
    factory: &Rc<dyn ComponentFactory>,
    source: TextureSource<'_>,
    model: &str,
    texture_override: Option<&str>,
) -> anyhow::Result<ComRc<IEntity>> {
    let pol = read_pol(&mut BufReader::new(source.vfs.open(model)?))?;
    let mut geometries = Vec::new();
    for mesh in &pol.meshes {
        for info in &mesh.material_info {
            let texture = match texture_override {
                Some(path) => PathBuf::from(path),
                None => Path::new(model).parent().unwrap().join(
                    info.texture_names
                        .first()
                        .and_then(|n| n.as_str().ok())
                        .ok_or_else(|| {
                            anyhow::anyhow!("UI model has no primary texture: {model}")
                        })?,
                ),
            };
            let texture =
                TextureRequest::dds_first(texture).load(source, TextureKind::Menu, true)?;
            let material = SimpleMaterialDef::from_texture(texture);
            let blend = if info.use_alpha == 0 {
                BlendMode::Opaque
            } else {
                BlendMode::AlphaTest
            };
            geometries.push(create_geometry(
                &mesh.vertices,
                &info.triangles,
                material.with_blend(blend),
                false,
            ));
        }
    }
    let entity = CoreEntity::create(model.to_owned(), true);
    let mesh = StaticMeshComponent::new(entity.clone(), geometries, factory.clone());
    if let Some(bounds) = model_bounds(&pol) {
        mesh.set_model_bounds(bounds);
    }
    entity.add_component(IStaticMeshComponent::uuid(), ComRc::from_object(mesh));
    Ok(entity)
}

fn model_bounds(pol: &fileformats::pol::PolFile) -> Option<(Vec3, Vec3)> {
    pol.meshes
        .iter()
        .map(|mesh| {
            (
                Vec3::new(mesh.aabb_min.x, mesh.aabb_min.y, mesh.aabb_min.z),
                Vec3::new(mesh.aabb_max.x, mesh.aabb_max.y, mesh.aabb_max.z),
            )
        })
        .reduce(|(a, b), (c, d)| {
            (
                Vec3::new(a.x.min(c.x), a.y.min(c.y), a.z.min(c.z)),
                Vec3::new(b.x.max(d.x), b.y.max(d.y), b.z.max(d.z)),
            )
        })
}

fn load_pol_model(
    source: TextureSource<'_>,
    path: &Path,
    file: mini_fs::File,
) -> anyhow::Result<(
    Vec<Geometry>,
    Option<(Vec3, Vec3)>,
    Option<ScriptPathBox>,
    usize,
)> {
    let mut reader = BufReader::new(file);
    let pol = read_pol(&mut reader)?;
    let script_box = native_model_box(&pol);
    // Original 0x10015ed9 loads these bounds; 0x429c5d caches GetTotalOBBox.
    let bounds = model_bounds(&pol);
    Ok((
        pol_geometries(source, path, &pol),
        bounds,
        script_box,
        pol.meshes.len(),
    ))
}

fn pol_geometries(source: TextureSource<'_>, path: &Path, pol: &PolFile) -> Vec<Geometry> {
    let mut geometries = vec![];
    for mesh in &pol.meshes {
        for material in &mesh.material_info {
            let vertex_color = mesh
                .vertex_type
                .has(fileformats::pol::PolVertexComponents::UNKNOWN4);
            let material_def = load_material(material, vertex_color, source, path);
            let normals = material.texture_count == 1;
            #[cfg(any(vulkan, vitagl, wgpu_web))]
            let normals = normals
                || material_def.program() == &crate::openpal3::presentation::PAL3_LIGHTMAP_PROGRAM;
            let geometry =
                create_geometry(&mesh.vertices, &material.triangles, material_def, normals);

            #[cfg(any(vulkan, vitagl, wgpu_web))]
            let blended = pol_alpha_blend_pass(&geometry);
            geometries.push(geometry);
            #[cfg(any(vulkan, vitagl, wgpu_web))]
            geometries.extend(blended);
        }
    }

    geometries
}

#[cfg(any(vulkan, vitagl, wgpu_web))]
fn pol_alpha_blend_pass(coverage: &Geometry) -> Option<Geometry> {
    let material = &coverage.material;
    let params = material.params();
    let opaque_threshold = match material.program_spec() {
        spec if spec == &crate::openpal3::presentation::PAL3_LIGHTMAP_PROGRAM => 0.5,
        spec if spec == &crate::openpal3::presentation::PAL3_GEOM_PROGRAM => params.alpha_ref,
        _ => return None,
    };
    if material.blend() != BlendMode::AlphaTest
        || (!params.uses_vertex_color
            && material.texture_animation().is_none()
            && params.tint[3] >= opaque_threshold
            && coverage
                .material
                .textures()
                .iter()
                .all(|t| t.alpha_kind() == AlphaKind::Opaque))
    {
        return None;
    }
    let mut blended = coverage.clone();
    blended.material = blended.material.with_blend(BlendMode::AlphaBlend);
    Some(blended)
}

pub(in crate::openpal3) fn load_battle_weapon(
    source: TextureSource<'_>,
    model: &str,
    texture: &str,
) -> anyhow::Result<Vec<Geometry>> {
    let pol = read_pol(&mut BufReader::new(source.vfs.open(model)?))?;
    let texture =
        TextureRequest::dds_first(PathBuf::from(texture)).load(source, TextureKind::Geom, true)?;
    let material = Pal3ActorMaterialDef::from_texture(texture);
    let mut geometries = Vec::new();
    for mesh in &pol.meshes {
        for info in &mesh.material_info {
            anyhow::ensure!(
                info.texture_count == 1,
                "Unsupported battle weapon material"
            );
            let blend = if info.use_alpha == 0 {
                BlendMode::Opaque
            } else {
                BlendMode::AlphaTest
            };
            let mut params = *material.params();
            params.light_sample_point = Some([0.; 3]);
            params.custom_diffuse.copy_from_slice(&info.unknown_68[..4]);
            params.tint[3] = params.custom_diffuse[3];
            params.ambient.copy_from_slice(&info.unknown_68[4..8]);
            params.emissive.copy_from_slice(&info.unknown_68[12..16]);
            geometries.push(create_geometry(
                &mesh.vertices,
                &info.triangles,
                material.clone().with_params(params).with_blend(blend),
                true,
            ));
        }
    }
    anyhow::ensure!(!geometries.is_empty(), "Empty battle weapon model");
    Ok(geometries)
}

fn load_material<P: AsRef<Path>>(
    material: &PolMaterialInfo,
    vertex_color: bool,
    source: TextureSource<'_>,
    path: P,
) -> MaterialDef {
    let mut model_dir = path.as_ref().to_owned();
    model_dir.pop();
    let textures: Vec<_> = material
        .texture_names
        .iter()
        .map(|name| {
            TextureRequest::relative_dds_first(&model_dir, Path::new(&name.as_str().unwrap()))
        })
        .collect();

    #[cfg(any(vulkan, vitagl, wgpu_web))]
    let (animation, dxt3) = load_texture_animation(source, &textures)
        .map_or((None, false), |(animation, dxt3)| (Some(animation), dxt3));
    let alpha = material.use_alpha;
    #[cfg(any(vulkan, vitagl, wgpu_web))]
    let alpha = if dxt3 { 1 } else { alpha };

    #[cfg(any(vulkan, vitagl, wgpu_web))]
    if let [atlas, diffuse] = textures.as_slice()
        && alpha <= 3
    {
        let baked = crate::openpal3::presentation::from_pal3_lightmap_textures(
            [atlas, diffuse]
                .map(|texture| texture.load(source, TextureKind::Baked, false).unwrap()),
        );
        let mut params = *baked.params();
        params.light_sample_point = Some([0.; 3]);
        // The serialized D3DMATERIAL9 prefix is diffuse, ambient, specular, emissive.
        params.tint.copy_from_slice(&material.unknown_68[..4]);
        params.ambient.copy_from_slice(&material.unknown_68[4..8]);
        params
            .emissive
            .copy_from_slice(&material.unknown_68[12..16]);
        let baked = if let Some(animation) = animation {
            baked.with_texture_animation(animation)
        } else {
            baked
        };
        return match alpha {
            1 => {
                params.alpha_ref = 245. / 255.;
                baked.with_blend(BlendMode::AlphaTest).with_params(params)
            }
            2 => baked.with_blend(BlendMode::Screen).with_params(params),
            3 => baked.with_blend(BlendMode::Additive).with_params(params),
            _ => baked.with_params(params),
        };
    }

    let blend = if alpha == 0 {
        BlendMode::Opaque
    } else {
        BlendMode::AlphaTest
    };

    if let [texture] = textures.as_slice() {
        let geom = Pal3GeomMaterialDef::from_texture(
            texture.load(source, TextureKind::Geom, false).unwrap(),
        );
        #[cfg(not(any(vulkan, vitagl, wgpu_web)))]
        let _ = vertex_color;
        #[cfg(not(any(vulkan, vitagl, wgpu_web)))]
        return geom.with_blend(blend);
        #[cfg(any(vulkan, vitagl, wgpu_web))]
        {
            let geom = if let Some(animation) = animation {
                geom.with_texture_animation(animation)
            } else {
                geom
            };
            let mut params = *geom.params();
            // Standard POL subsets retain their initialized local origin (+0x9c).
            params.light_sample_point = Some([0.; 3]);
            params.uses_vertex_color = vertex_color;
            params.tint.copy_from_slice(&material.unknown_68[..4]);
            params.ambient.copy_from_slice(&material.unknown_68[4..8]);
            params
                .emissive
                .copy_from_slice(&material.unknown_68[12..16]);
            if blend == BlendMode::AlphaTest {
                params.alpha_ref = 245. / 255.;
            }
            geom.with_blend(blend).with_params(params)
        }
    } else {
        let textures: Vec<_> = textures
            .iter()
            .map(|texture| texture.load(source, TextureKind::Lightmap, false).unwrap())
            .collect();
        let samplers = vec![SamplerDef::default(); textures.len()];
        LightMapMaterialDef::from_textures(textures, samplers)
            .with_blend(blend)
            // PAL3's baked lightmaps are the primary scene lighting. Apply them
            // faithfully: gain ≈ 2.0 (intensity 1.333 × the shader's 1.5) with no
            // ambient floor, so shadowed areas stay dark and the warm baked tone
            // isn't washed toward grey. (The shared shader's 0.3 floor was tuned
            // for PAL4's dark caves; PAL3 opts out via ambient_floor = 0.0.)
            .with_lightmap_params(1.333, 0.0)
    }
}

#[cfg(any(vulkan, vitagl, wgpu_web))]
fn load_texture_animation(
    source: TextureSource<'_>,
    textures: &[TextureRequest],
) -> Option<(TextureAnimation, bool)> {
    let (slot, texture) = match textures {
        [texture] => (0, texture),
        [_, texture] => (1, texture),
        _ => return None,
    };
    let (prefix, cfg_path) = texture_animation_config(texture.authored())?;
    let cfg = source.vfs.read_to_end(cfg_path).ok()?;
    let (count, frame_ms) = parse_texture_animation_config(&cfg)?;
    let dxt3 = texture.is_dxt3(source.vfs).ok()?;
    let frames = (2..=count)
        .map(|index| {
            let tga = texture_animation_frame(texture.authored(), prefix, index);
            let frame = TextureRequest::dds_first(tga)
                .load(source, TextureKind::Geom, true)
                .ok()?;
            frame.is_loaded().then_some(frame)
        })
        .collect::<Option<Vec<_>>>()?;

    Some((
        TextureAnimation {
            slot,
            frame_ms,
            frames: frames.into(),
        },
        dxt3,
    ))
}

#[cfg(any(vulkan, vitagl))]
fn texture_animation_config(path: &Path) -> Option<(&str, PathBuf)> {
    let prefix = path.file_stem()?.to_str()?.strip_suffix("01")?;
    Some((prefix, path.with_file_name(format!("{prefix}_cfg.txt"))))
}

#[cfg(any(vulkan, vitagl))]
fn parse_texture_animation_config(bytes: &[u8]) -> Option<(u16, std::num::NonZeroU32)> {
    let mut fields = std::str::from_utf8(bytes).ok()?.split_ascii_whitespace();
    let count = fields.next()?.parse().ok()?;
    let frame_ms = fields.next()?.parse().ok()?;
    (count != 0).then_some((count, frame_ms))
}

#[cfg(any(vulkan, vitagl))]
fn texture_animation_frame(path: &Path, prefix: &str, index: u16) -> PathBuf {
    path.with_file_name(format!("{prefix}{index:02}.tga"))
}

/// Visit the texture paths a POL preview may open, including optional lightmap
/// animation sidecars. The callback can retain the files for later rendering.
#[cfg(any(vulkan, vitagl))]
pub fn visit_pol_texture_paths(
    pol: &PolFile,
    path: &Path,
    mut visit: impl FnMut(&Path) -> anyhow::Result<Option<std::sync::Arc<[u8]>>>,
) -> anyhow::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new(""));
    for material in pol.meshes.iter().flat_map(|mesh| &mesh.material_info) {
        let textures = material
            .texture_names
            .iter()
            .map(|name| name.as_str().map(|name| dir.join(name)))
            .collect::<Result<Vec<_>, _>>()?;
        for texture in &textures {
            if visit(&texture.with_extension("dds"))?.is_none() {
                visit(texture)?;
            }
        }
        if let [texture] | [_, texture] = textures.as_slice()
            && let Some((prefix, config)) = texture_animation_config(texture)
            && let Some(bytes) = visit(&config)?
            && let Some((count, _)) = parse_texture_animation_config(&bytes)
        {
            for index in 2..=count {
                let frame = texture_animation_frame(texture, prefix, index);
                if visit(&frame.with_extension("dds"))?.is_none() && visit(&frame)?.is_none() {
                    break;
                }
            }
        }
    }
    Ok(())
}

fn create_geometry(
    all_vertices: &[PolVertex],
    triangles: &[PolTriangle],
    material: MaterialDef,
    lit: bool,
) -> Geometry {
    let mut index_map = std::collections::HashMap::new();
    let mut reversed_index = vec![];
    let mut get_new_index = |index: u16| -> u32 {
        if index_map.contains_key(&index) {
            index_map[&index]
        } else {
            let new_index = reversed_index.len() as u32;
            reversed_index.push(index as usize);
            index_map.insert(index, new_index);
            new_index
        }
    };

    let mut indices: Vec<u32> = vec![];
    for t in triangles {
        indices.push(get_new_index(t.indices[0]));
        indices.push(get_new_index(t.indices[1]));
        indices.push(get_new_index(t.indices[2]));
    }

    let mut vertices = vec![];

    let mut texcoord1 = vec![];
    let mut texcoord2 = vec![];

    for i in 0..reversed_index.len() {
        let vert = &all_vertices[reversed_index[i]];
        let v = Vec3::new(vert.position.x, vert.position.y, vert.position.z);
        vertices.push(v);
        texcoord1.push(TexCoord::new(vert.tex_coord.u, vert.tex_coord.v));

        if let Some(texcoord) = &vert.tex_coord2 {
            texcoord2.push(TexCoord::new(texcoord.u, texcoord.v));
        }
    }

    #[cfg(any(vulkan, vitagl, wgpu_web))]
    if material.program() == &crate::openpal3::presentation::PAL3_GEOM_PROGRAM {
        let normals = build_normals(all_vertices, &reversed_index, &vertices, &indices, false);
        let colors: Vec<_> = reversed_index
            .iter()
            .map(|&i| all_vertices[i].unknown4.map_or(u32::MAX, f32::to_bits))
            .collect();
        return Geometry::new_with_colors(
            &vertices,
            Some(&normals),
            &colors,
            &[texcoord1],
            indices,
            material,
        );
    }

    let texcoords = if texcoord2.is_empty() {
        vec![texcoord1]
    } else {
        // PAL3 `.pol` 2-texture materials are stored as
        // `texture_names = [lightmap, diffuse]` (verified by the
        // `^L_*.bmp` lightmap-name prefix in scene archives), with
        // `vert.tex_coord` carrying the **lightmap** UV and
        // `vert.tex_coord2` carrying the **diffuse** UV. The
        // `lightmap_texture.frag` shader (since commit f2c083a
        // "Support bsp lightmap") expects the opposite convention —
        // primary UV (`fragTexCoord`) → diffuse, secondary UV
        // (`fragTexCoord2`) → lightmap atlas. We swap the channels
        // here so PAL3 conforms to the shared shader without forcing
        // a PAL3-specific shader variant. Single-texture materials
        // (no `tex_coord2`) are unaffected.
        vec![texcoord2, texcoord1]
    };

    // Dynamically-lit surfaces need per-vertex normals. Prefer the `.pol`'s
    // stored normals; fall back to smooth geometric normals when the mesh
    // omits them. Lightmapped surfaces stay normal-less (baked lighting).
    let normals = if lit {
        Some(build_normals(
            all_vertices,
            &reversed_index,
            &vertices,
            &indices,
            true,
        ))
    } else {
        None
    };

    Geometry::new(&vertices, normals.as_deref(), &texcoords, indices, material)
}

/// Build per-vertex normals (in the deduplicated `vertices` order) for a lit
/// POL surface. Uses the `.pol`'s stored vertex normals when present; otherwise
/// accumulates smooth geometric normals from the face winding.
fn build_normals(
    all_vertices: &[PolVertex],
    reversed_index: &[usize],
    vertices: &[Vec3],
    indices: &[u32],
    normalize_stored: bool,
) -> Vec<Vec3> {
    let has_stored = all_vertices
        .get(reversed_index.first().copied().unwrap_or(0))
        .map_or(false, |v| v.normal.is_some());

    if has_stored {
        return reversed_index
            .iter()
            .map(|&src| {
                all_vertices[src]
                    .normal
                    .as_ref()
                    .map(|n| {
                        let n = Vec3::new(n.x, n.y, n.z);
                        if normalize_stored { normalize(n) } else { n }
                    })
                    .unwrap_or_else(|| Vec3::new(0.0, 1.0, 0.0))
            })
            .collect();
    }

    let mut normals = vec![Vec3::new(0.0, 0.0, 0.0); vertices.len()];
    for tri in indices.chunks_exact(3) {
        let (a, b, c) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        let e1 = sub(vertices[b], vertices[a]);
        let e2 = sub(vertices[c], vertices[a]);
        let fn_ = cross(e1, e2);
        for &idx in &[a, b, c] {
            normals[idx] = add(normals[idx], fn_);
        }
    }
    for n in normals.iter_mut() {
        *n = normalize(*n);
        if n.x == 0.0 && n.y == 0.0 && n.z == 0.0 {
            *n = Vec3::new(0.0, 1.0, 0.0);
        }
    }
    normals
}

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x - b.x, a.y - b.y, a.z - b.z)
}

fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(
        a.y * b.z - a.z * b.y,
        a.z * b.x - a.x * b.z,
        a.x * b.y - a.y * b.x,
    )
}

fn normalize(v: Vec3) -> Vec3 {
    let len = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if len > 1e-6 {
        Vec3::new(v.x / len, v.y / len, v.z / len)
    } else {
        Vec3::new(0.0, 0.0, 0.0)
    }
}
