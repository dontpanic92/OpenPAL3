//! Grass instances authored in PAL5 terrain patches, batched by atlas.

use std::collections::{BTreeMap, HashMap};

use crosscom::ComRc;
use fileformats::pal5::mp::{CELL_WORLD_SIZE, MpPatch, PATCH_EDGE};
use ini::{Ini, Properties};
use radiance::comdef::{IComponent, IDistanceCullComponent, IEntity, IStaticMeshComponent};
use radiance::components::distance_cull::DistanceCullComponent;
use radiance::components::mesh::{Geometry, StaticMeshComponent, TexCoord};
use radiance::math::Vec3;
use radiance::rendering::{BlendMode, GrassMaterialDef, MaterialDef};
use radiance::scene::CoreEntity;

use super::asset_loader::{AssetLoader, MapBlock};

const CONFIG_PATH: &str = "/Config/Data/G_textureConfig.ini";
const DRAW_DISTANCE: f32 = 2200.0;

#[derive(Clone, Copy)]
struct Slice {
    uv: [f32; 4],
    width: f32,
    height: f32,
}

struct Atlas {
    name: String,
    moves: bool,
    slices: Vec<Option<Slice>>,
}

pub(super) struct GrassRenderer {
    atlases: HashMap<i32, Atlas>,
    materials: HashMap<(i32, [u32; 2]), Option<MaterialDef>>,
}

impl GrassRenderer {
    pub(super) fn load(loader: &AssetLoader) -> anyhow::Result<Self> {
        let config = loader.read_file(CONFIG_PATH)?;
        Ok(Self {
            atlases: parse_atlases(std::str::from_utf8(&config)?.trim_start_matches('\u{feff}'))?,
            materials: HashMap::new(),
        })
    }

    pub(super) fn build_block(
        &mut self,
        loader: &AssetLoader,
        map_name: &str,
        block: &MapBlock,
    ) -> Vec<ComRc<IEntity>> {
        let wind = block.mp.grass_wind.unwrap_or([1.4, 3.0]);
        let wind_key = wind.map(f32::to_bits);
        let mut batches = BTreeMap::<i32, Mesh>::new();
        for patch in &block.mp.patches {
            let Some(id) = patch.grass_texture_id else {
                continue;
            };
            let Some(atlas) = self.atlases.get(&id) else {
                self.materials.entry((id, wind_key)).or_insert_with(|| {
                    log::warn!("PAL5 grass: no atlas configured for TextureID {id}");
                    None
                });
                continue;
            };
            batches.entry(id).or_default().add_patch(patch, atlas);
        }

        batches
            .into_iter()
            .filter_map(|(id, mesh)| {
                if mesh.indices.is_empty() {
                    return None;
                }
                let atlas = &self.atlases[&id];
                let material = self.materials.entry((id, wind_key)).or_insert_with(|| {
                    match load_material(loader, atlas, wind) {
                        Ok(material) => Some(material),
                        Err(err) => {
                            log::warn!("PAL5 grass: atlas {} ({id}): {err:#}", atlas.name);
                            None
                        }
                    }
                });
                let (center, radius) = mesh.bounds();
                let geometry = Geometry::new(
                    &mesh.vertices,
                    None,
                    &[mesh.uv, mesh.wind],
                    mesh.indices,
                    material.as_ref()?.clone(),
                );
                let entity = CoreEntity::create(
                    format!("{map_name}_grass_{}_{}_{id}", block.row, block.col),
                    false,
                );
                let sm = StaticMeshComponent::new(
                    entity.clone(),
                    vec![geometry],
                    loader.component_factory(),
                );
                entity.add_component(IStaticMeshComponent::uuid(), ComRc::from_object(sm));
                let cull =
                    DistanceCullComponent::create(entity.clone(), center, DRAW_DISTANCE + radius);
                entity.add_component(
                    IDistanceCullComponent::uuid(),
                    cull.query_interface::<IComponent>().unwrap(),
                );
                Some(entity)
            })
            .collect()
    }
}

fn parse_atlases(config: &str) -> anyhow::Result<HashMap<i32, Atlas>> {
    let ini = Ini::load_from_str(config)?;
    Ok(ini
        .iter()
        .filter_map(|(name, props)| {
            let id = props.get("TextureID")?.parse().ok()?;
            let count: usize = props.get("UVCount")?.parse().ok()?;
            Some((
                id,
                Atlas {
                    name: name?.to_owned(),
                    moves: props.get("move") == Some("1"),
                    slices: (1..=count.min(props.len()))
                        .map(|index| parse_slice(props, index))
                        .collect(),
                },
            ))
        })
        .collect())
}

fn parse_slice(props: &Properties, index: usize) -> Option<Slice> {
    let read = |key| -> Option<f32> {
        let n: f32 = props.get(&format!("T{index}{key}"))?.parse().ok()?;
        n.is_finite().then_some(n)
    };
    let width = read("W")?;
    let height = read("H")?;
    (width > 0.0 && height > 0.0).then_some(Slice {
        uv: [read("U1")?, read("V1")?, read("U2")?, read("V2")?],
        width,
        height,
    })
}

fn load_material(
    loader: &AssetLoader,
    atlas: &Atlas,
    [speed, strength]: [f32; 2],
) -> anyhow::Result<MaterialDef> {
    let path = format!("/Texture/Grass/{}.dds", atlas.name);
    let bytes = loader.read_file(&path)?;
    let image = decode_atlas(&bytes)?;
    let mut material = GrassMaterialDef::create_with_image(
        &path,
        Some(image),
        BlendMode::AlphaTest,
        [1.0; 4],
        strength,
        speed,
    );
    let mut params = *material.params();
    params.uv_offset = [DRAW_DISTANCE * 0.7, DRAW_DISTANCE];
    material = material.with_params(params);
    Ok(material)
}

fn decode_atlas(bytes: &[u8]) -> image::ImageResult<image::RgbaImage> {
    Ok(image::load_from_memory_with_format(bytes, image::ImageFormat::Dds)?.to_rgba8())
}

#[derive(Default)]
struct Mesh {
    vertices: Vec<Vec3>,
    uv: Vec<TexCoord>,
    wind: Vec<TexCoord>,
    indices: Vec<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::store_ext::StoreExt2;
    use fileformats::pal5::mp::{MpFile, MpGrassInstance};

    #[test]
    fn card_uses_authored_anchor_size_uv_and_wind() {
        let atlases = parse_atlases(
            "[asymmetric]\nTextureID=42\nmove=0\nUVCount=3\n\
                     T3U1=0.25\nT3V1=0.125\nT3U2=0.75\nT3V2=0.5\nT3W=30\nT3H=18\n",
        )
        .unwrap();
        let mut heights = vec![0.0; PATCH_EDGE * PATCH_EDGE];
        let vertex = PATCH_EDGE * 2 + 3;
        heights[vertex] = 77.0;
        let patch = MpPatch {
            min_x: 320.0,
            min_z: 640.0,
            heights,
            normals: Vec::new(),
            colors: Vec::new(),
            tex_table: [0; 4],
            grass_texture_id: Some(42),
            grass: vec![
                MpGrassInstance { vertex, slice: 1 },
                MpGrassInstance { vertex, slice: 2 },
            ],
        };
        let mut mesh = Mesh::default();
        mesh.add_patch(&patch, &atlases[&42]);
        assert_eq!(mesh.vertices.len(), 8);
        let [a, b, top, ..] = mesh.vertices.as_slice() else {
            unreachable!();
        };
        assert!(((a.x + b.x) * 0.5 - 380.0).abs() < 0.01);
        assert!(((a.z + b.z) * 0.5 - 680.0).abs() < 0.01);
        assert!(((a.x - b.x).hypot(a.z - b.z) - 30.0).abs() < 0.01);
        assert_eq!((a.y, top.y), (77.0, 95.0));
        assert_eq!((mesh.uv[0].u, mesh.uv[0].v), (0.25, 0.5));
        assert_eq!((mesh.uv[3].u, mesh.uv[3].v), (0.75, 0.125));
        assert!(mesh.wind.iter().all(|uv| uv.u == 0.0));
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH with a local PAL5 installation"]
    fn installed_pal5_grass_uses_authored_placements_and_decodable_atlases() {
        let root = std::env::var("PAL5_ASSET_PATH").unwrap();
        let vfs = packfs::init_virtual_fs(&root, crate::GameType::PAL5.pkg_key());
        let config = vfs.read_to_end(CONFIG_PATH).unwrap();
        let atlases = parse_atlases(std::str::from_utf8(&config).unwrap()).unwrap();

        for (map, expected) in [
            ("kuangfengzhai", &[(51, 120), (52, 2144)][..]),
            (
                "kuangfengshanlu",
                &[(0, 18), (27, 12), (28, 506), (38, 1816)][..],
            ),
            ("qingmucun", &[][..]),
        ] {
            let raw = vfs.read_to_end(format!("/Map/{map}/{map}_0_0.mp")).unwrap();
            let mp = MpFile::read(&raw).unwrap();
            assert_eq!(mp.patches.len(), 256, "{map}");
            match map {
                "kuangfengzhai" => assert_eq!(mp.grass_wind, Some([0.7, 2.0])),
                "kuangfengshanlu" => {
                    use fileformats::pal5::env::EnvFile;
                    assert_eq!(mp.grass_wind, Some([0.9, 2.0]));
                    let raw = vfs.read_to_end(format!("/Map/{map}/envinfo.env")).unwrap();
                    let env = EnvFile::read(&raw).unwrap();
                    assert_eq!(env.grass_color, [244.0, 222.0, 227.0].map(|c| c / 255.0));
                }
                _ => {}
            }
            let mut meshes = BTreeMap::<i32, Mesh>::new();
            for patch in &mp.patches {
                if let Some(id) = patch.grass_texture_id {
                    meshes
                        .entry(id)
                        .or_default()
                        .add_patch(patch, &atlases[&id]);
                }
            }
            let counts: Vec<_> = meshes
                .iter()
                .map(|(&id, mesh)| (id, mesh.vertices.len() / 8))
                .collect();
            assert_eq!(counts, expected, "{map}");
            for (id, _) in counts {
                let path = format!("/Texture/Grass/{}.dds", atlases[&id].name);
                let image = decode_atlas(&vfs.read_to_end(&path).unwrap()).unwrap();
                assert!(image.pixels().any(|pixel| pixel[3] < 255), "{path}");
            }
        }
    }
}
impl Mesh {
    fn add_patch(&mut self, patch: &MpPatch, atlas: &Atlas) {
        for (index, placement) in patch.grass.iter().enumerate() {
            let Some(Some(slice)) = atlas.slices.get(placement.slice) else {
                continue;
            };
            let col = placement.vertex % PATCH_EDGE;
            let row = placement.vertex / PATCH_EDGE;
            let x = patch.min_x + col as f32 * CELL_WORLD_SIZE;
            let z = patch.min_z + row as f32 * CELL_WORLD_SIZE;
            let anchor = Vec3::new(x, patch.heights[placement.vertex], z);
            // Orient the existing crossed cards deterministically; the retail
            // card construction and jitter are separate from authored placement.
            let seed = x.to_bits() ^ z.to_bits().rotate_left(11) ^ index as u32;
            let angle =
                (seed.wrapping_mul(0x9e37_79b9) >> 16) as f32 * (std::f32::consts::PI / 65536.0);
            self.add_cards(anchor, *slice, angle, atlas.moves);
        }
    }

    fn add_cards(&mut self, anchor: Vec3, slice: Slice, angle: f32, moves: bool) {
        let (sin, cos) = angle.sin_cos();
        let half_width = slice.width * 0.5;
        let [u0, v0, u1, v1] = slice.uv;
        for (dx, dz) in [(cos, sin), (-sin, cos)] {
            let (dx, dz) = (dx * half_width, dz * half_width);
            let base = self.vertices.len() as u32;
            self.vertices.extend([
                Vec3::new(anchor.x - dx, anchor.y, anchor.z - dz),
                Vec3::new(anchor.x + dx, anchor.y, anchor.z + dz),
                Vec3::new(anchor.x - dx, anchor.y + slice.height, anchor.z - dz),
                Vec3::new(anchor.x + dx, anchor.y + slice.height, anchor.z + dz),
            ]);
            self.uv.extend([
                TexCoord::new(u0, v1),
                TexCoord::new(u1, v1),
                TexCoord::new(u0, v0),
                TexCoord::new(u1, v0),
            ]);
            let tip = if moves { 1.0 } else { 0.0 };
            self.wind.extend([
                TexCoord::new(0.0, 1.0),
                TexCoord::new(0.0, 1.0),
                TexCoord::new(tip, 1.0),
                TexCoord::new(tip, 1.0),
            ]);
            self.indices
                .extend([base, base + 1, base + 2, base + 2, base + 1, base + 3]);
        }
    }

    fn bounds(&self) -> (Vec3, f32) {
        let mut min = self.vertices[0];
        let mut max = min;
        for v in &self.vertices[1..] {
            min = Vec3::new(min.x.min(v.x), min.y.min(v.y), min.z.min(v.z));
            max = Vec3::new(max.x.max(v.x), max.y.max(v.y), max.z.max(v.z));
        }
        let center = Vec3::new(
            (min.x + max.x) * 0.5,
            (min.y + max.y) * 0.5,
            (min.z + max.z) * 0.5,
        );
        let radius =
            ((max.x - center.x).powi(2) + (max.y - center.y).powi(2) + (max.z - center.z).powi(2))
                .sqrt();
        (center, radius)
    }
}
