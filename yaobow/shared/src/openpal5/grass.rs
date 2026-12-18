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
const VARIATION_PATH: &str = "/Texture/shader/randommap.tga";
const DRAW_DISTANCE: f32 = 2200.0;
const CARDS_PER_PLACEMENT: usize = 3;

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
    variation: Vec<u8>,
    materials: HashMap<(i32, [u32; 2]), Option<MaterialDef>>,
}

impl GrassRenderer {
    pub(super) fn load(loader: &AssetLoader) -> anyhow::Result<Self> {
        let config = loader.read_file(CONFIG_PATH)?;
        let variation = loader
            .read_file(VARIATION_PATH)
            .and_then(|bytes| decode_variation(&bytes))
            .unwrap_or_else(|err| {
                log::warn!("PAL5 grass: cannot load {VARIATION_PATH}: {err:#}");
                Vec::new()
            });
        Ok(Self {
            atlases: parse_atlases(std::str::from_utf8(&config)?.trim_start_matches('\u{feff}'))?,
            variation,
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
            batches
                .entry(id)
                .or_default()
                .add_patch(patch, atlas, &self.variation);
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

fn decode_variation(bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Tga)?.to_rgb8();
    let len = PATCH_EDGE * PATCH_EDGE * 4;
    anyhow::ensure!(
        image.width() == image.height() && image.as_raw().len() / 3 >= len,
        "invalid grass variation raster dimensions"
    );
    // The retail BGRA copy advances the destination by one byte per pixel.
    // Each next pixel's blue overwrites the preceding pixel's other channels.
    Ok(image.pixels().take(len).map(|p| p[2]).collect())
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
    use fileformats::pal5::{
        mapinfo::MapInfoFile,
        mp::{MpFile, MpGrassInstance},
    };

    #[test]
    fn placement_emits_three_jittered_cards_with_authored_uvs() {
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
        let mut variation = vec![0; PATCH_EDGE * PATCH_EDGE * 4];
        variation[vertex * 4..vertex * 4 + 4].copy_from_slice(&[0, 255, 255, 64]);
        mesh.add_patch(&patch, &atlases[&42], &variation);
        assert_eq!(mesh.vertices.len(), 12);
        assert_eq!(mesh.indices.len(), 18);
        let [a, b, top, ..] = mesh.vertices.as_slice() else {
            unreachable!();
        };
        assert!(((a.x + b.x) * 0.5 - 385.0).abs() < 0.01);
        assert!(((a.z + b.z) * 0.5 - 675.0).abs() < 0.01);
        let direction = |i: usize| Vec3::sub(&mesh.vertices[i + 1], &mesh.vertices[i]);
        let first = direction(0);
        assert!(first.x.abs() < 1.0 && (first.z - 60.0).abs() < 0.01);
        assert!((Vec3::dot(&first, &direction(4)) / 3600.0 - 0.5).abs() < 0.001);
        assert!((Vec3::dot(&first, &direction(8)) / 3600.0 + 0.5).abs() < 0.001);
        assert_eq!((a.y, top.y), (73.0, 101.0));
        assert_eq!((mesh.uv[0].u, mesh.uv[0].v), (0.75, 0.5));
        assert_eq!((mesh.uv[3].u, mesh.uv[3].v), (0.25, 0.125));
        assert!(mesh.wind.iter().all(|uv| uv.u == 0.0));
        let slice = atlases[&42].slices[2].unwrap();
        let mut mesh = Mesh::default();
        mesh.add_cards(Vec3::new(0.0, 0.0, 0.0), slice, [0, 0, 0, 64], true);
        assert!(mesh.wind.iter().all(|uv| uv.u == 0.5));
    }

    #[test]
    fn variation_uses_consecutive_blue_samples_in_raster_order() {
        let edge = (PATCH_EDGE * 2) as u16;
        let mut tga = vec![0; 18 + usize::from(edge).pow(2) * 3];
        tga[2] = 2;
        tga[12..14].copy_from_slice(&edge.to_le_bytes());
        tga[14..16].copy_from_slice(&edge.to_le_bytes());
        tga[16] = 24;
        tga[17] = 0x20;
        tga[18..30].copy_from_slice(&[11, 99, 99, 22, 99, 99, 33, 99, 99, 44, 99, 99]);
        let next_row = 18 + usize::from(edge) * 3;
        tga[next_row] = 55;
        let decoded = decode_variation(&tga).unwrap();
        assert_eq!(&decoded[..4], &[11, 22, 33, 44]);
        assert_eq!(decoded[usize::from(edge)], 55);
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH with a local PAL5 installation"]
    fn installed_pal5_grass_uses_authored_placements_and_decodable_atlases() {
        let root = std::env::var("PAL5_ASSET_PATH").unwrap();
        let vfs = packfs::init_virtual_fs(&root, crate::GameType::PAL5.pkg_key());
        let config = vfs.read_to_end(CONFIG_PATH).unwrap();
        let atlases = parse_atlases(std::str::from_utf8(&config).unwrap()).unwrap();
        let variation = decode_variation(&vfs.read_to_end(VARIATION_PATH).unwrap()).unwrap();
        let map_info = vfs.read_to_end("/Config/Data/MapInfo.ini").unwrap();
        let maps = MapInfoFile::parse(&String::from_utf8_lossy(&map_info));
        assert_eq!(
            maps.sun("kuangfengzhai").unwrap().grass_shadow_ambient,
            0.65
        );
        assert_eq!(maps.sun("dianchi").unwrap().grass_shadow_ambient, 1.0);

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
                        .add_patch(patch, &atlases[&id], &variation);
                }
            }
            let counts: Vec<_> = meshes
                .iter()
                .map(|(&id, mesh)| (id, mesh.vertices.len() / (4 * CARDS_PER_PLACEMENT)))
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
    fn add_patch(&mut self, patch: &MpPatch, atlas: &Atlas, variation: &[u8]) {
        for placement in &patch.grass {
            let Some(Some(slice)) = atlas.slices.get(placement.slice) else {
                continue;
            };
            let col = placement.vertex % PATCH_EDGE;
            let row = placement.vertex / PATCH_EDGE;
            let x = patch.min_x + col as f32 * CELL_WORLD_SIZE;
            let z = patch.min_z + row as f32 * CELL_WORLD_SIZE;
            let anchor = Vec3::new(x, patch.heights[placement.vertex], z);
            let offset = placement.vertex * 4;
            let noise = variation
                .get(offset..offset + 4)
                .and_then(|bytes| bytes.try_into().ok())
                .unwrap_or_else(|| {
                    (placement.vertex as u32 + 1)
                        .wrapping_mul(0x9e37_79b9)
                        .to_le_bytes()
                });
            self.add_cards(anchor, *slice, noise, atlas.moves);
        }
    }

    fn add_cards(&mut self, anchor: Vec3, slice: Slice, noise: [u8; 4], moves: bool) {
        use std::f32::consts::{FRAC_PI_3, TAU};

        let [z, height, x, yaw] = noise.map(|channel| f32::from(channel) / 255.0);
        let x = anchor.x + (x - 0.5) * 10.0;
        let z = anchor.z + (z - 0.5) * 10.0;
        let bottom = anchor.y - 4.0;
        let top = bottom + slice.height + height * 10.0;
        let weight = if moves { yaw.max(0.5) } else { 0.0 };
        let [u0, v0, u1, v1] = slice.uv;
        for card in 0..CARDS_PER_PLACEMENT {
            let (sin, cos) = (yaw * TAU + card as f32 * FRAC_PI_3).sin_cos();
            let (dx, dz) = (cos * slice.width, sin * slice.width);
            let base = self.vertices.len() as u32;
            self.vertices.extend([
                Vec3::new(x - dx, bottom, z - dz),
                Vec3::new(x + dx, bottom, z + dz),
                Vec3::new(x - dx, top, z - dz),
                Vec3::new(x + dx, top, z + dz),
            ]);
            self.uv.extend([
                TexCoord::new(u1, v1),
                TexCoord::new(u0, v1),
                TexCoord::new(u1, v0),
                TexCoord::new(u0, v0),
            ]);
            self.wind.extend([TexCoord::new(weight, 1.0); 4]);
            self.indices
                .extend([base, base + 1, base + 2, base + 1, base + 3, base + 2]);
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
