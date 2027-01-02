use byteorder::{LittleEndian, ReadBytesExt};
use fileformats::pal3::cvd as raw;
use mini_fs::{MiniFs, StoreExt};
use radiance::math::{Quaternion, Vec2, Vec3};
use serde::Serialize;
use std::error::Error;
use std::io::{BufReader, Read};
use std::path::Path;

// Byte-level parsing (counts, endianness, string decoding, ...) lives in
// `fileformats::pal3::cvd`, which stores fields exactly as encoded on disk.
// This module owns *only* the engine-facing interpretation of that raw
// data: coordinate axis swaps, quaternion handedness fixes, and which raw
// per-keyframe floats represent each quantity. The version-dependent offsets
// below match gbengine.dll's position/rotation/scale evaluators at 0x1000f390,
// 0x1000f570, and 0x1000f7c0; the remaining payload floats are not consulted
// by those routines.

#[derive(Debug, Serialize)]
pub struct CvdVertex {
    pub position: Vec3,
    pub normal: Vec3,
    pub tex_coord: Vec2,
}

#[derive(Debug, Serialize)]
pub struct CvdTriangle {
    pub indices: [u16; 3],
}

#[derive(Debug, Serialize)]
pub struct CvdMaterial {
    pub unknown_byte: u8,
    pub color1: u32,
    pub color2: u32,
    pub color3: u32,
    pub color4: u32,
    pub texture_name: String,
    pub triangle_count: u32,
    pub triangles: Option<Vec<CvdTriangle>>,
}

#[derive(Debug, Serialize)]
pub struct CvdMesh {
    pub frame_count: u32,
    pub vertex_count: u32,
    pub frames: Vec<Vec<CvdVertex>>,
    pub unknown_data: Vec<f32>,
    pub material_count: u32,
    pub materials: Vec<CvdMaterial>,
}

impl CvdMesh {
    pub(crate) fn source_bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        let mut positions = self
            .frames
            .iter()
            .flatten()
            .map(|vertex| [vertex.position.x, vertex.position.y, vertex.position.z]);
        let first = positions.next()?;
        Some(positions.fold((first, first), |(min, max), point| {
            (
                std::array::from_fn(|axis| min[axis].min(point[axis])),
                std::array::from_fn(|axis| max[axis].max(point[axis])),
            )
        }))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CvdPositionKeyFrame {
    pub timestamp: f32,
    pub position: Vec3,
    pub unknown1: f32,
    pub unknown2: f32,
    pub unknown3: f32,
    pub unknown4: f32,
    pub unknown5: f32,
    pub unknown6: f32,
    pub unknown7: f32,
    pub unknown8: f32,
    pub unknown9: f32,
    pub unknown10: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct CvdPositionKeyFrames {
    pub version: u8,
    pub frames: Vec<CvdPositionKeyFrame>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CvdRotationKeyFrame {
    pub timestamp: f32,
    pub quaternion: Quaternion,
    pub unknown1: f32,
    pub unknown2: f32,
    pub unknown3: f32,
    pub unknown4: f32,
    pub unknown5: f32,
    pub unknown6: f32,
    pub unknown7: f32,
    pub unknown8: f32,
    pub unknown9: f32,
    pub unknown10: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct CvdRotationKeyFrames {
    pub version: u8,
    pub frames: Vec<CvdRotationKeyFrame>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CvdScaleKeyFrame {
    pub timestamp: f32,
    pub quaternion: Quaternion,
    pub scale: Vec3,
    pub unknown: [f32; 14],
}

#[derive(Debug, Clone, Serialize)]
pub struct CvdScaleKeyFrames {
    pub version: u8,
    pub frames: Vec<CvdScaleKeyFrame>,
}

#[derive(Debug, Serialize)]
pub struct CvdModel {
    pub unknown_byte: u8,
    pub scale_factor: f32,
    pub position_keyframes: Option<CvdPositionKeyFrames>,
    pub rotation_keyframes: Option<CvdRotationKeyFrames>,
    pub scale_keyframes: Option<CvdScaleKeyFrames>,
    pub mesh: CvdMesh,
}

#[derive(Debug, Serialize)]
pub struct CvdModelNode {
    pub model: Option<CvdModel>,
    pub children: Option<Vec<CvdModelNode>>,
}

#[derive(Debug, Serialize)]
pub struct CvdFile {
    pub magic: [u8; 4],
    pub model_count: u32,
    pub models: Vec<CvdModelNode>,
    #[serde(skip)]
    pub(crate) script_box: Option<crate::openpal3::scene::ScriptPathBox>,
}

/// Visit the textures the CVD loader can open, preferring DDS as in game.
pub fn visit_cvd_texture_paths(
    file: &CvdFile,
    path: &Path,
    mut capture: impl FnMut(&Path) -> anyhow::Result<bool>,
) -> anyhow::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new(""));
    let mut pending = file.models.iter().rev().collect::<Vec<_>>();
    while let Some(node) = pending.pop() {
        pending.extend(node.children.iter().flatten().rev());
        if let Some(model) = &node.model
            && !model.mesh.frames.is_empty()
        {
            for material in &model.mesh.materials {
                if material.triangles.is_some() {
                    let request = super::texture::TextureRequest::relative_dds_first(
                        dir,
                        Path::new(&material.texture_name),
                    );
                    let [dds, authored] = request.candidates();
                    if !capture(dds)? {
                        capture(authored)?;
                    }
                }
            }
        }
    }
    Ok(())
}

pub fn cvd_load_from_file<P: AsRef<Path>>(
    vfs: &MiniFs,
    path: P,
) -> Result<CvdFile, Box<dyn Error>> {
    let path = path.as_ref();
    cvd_load_from_open_file(vfs, path, vfs.open(path)?)
}

pub(crate) fn cvd_load_from_open_file(
    vfs: &MiniFs,
    path: &Path,
    file: mini_fs::File,
) -> Result<CvdFile, Box<dyn Error>> {
    cvd_load_from_asset_reader(vfs, path, &mut BufReader::new(file))
}

pub fn cvd_load_from_asset_reader(
    vfs: &MiniFs,
    path: &Path,
    reader: &mut dyn Read,
) -> Result<CvdFile, Box<dyn Error>> {
    let ani_path = path.with_extension("ani");
    let has_ani = ani_path.exists() || vfs.open(&ani_path).is_ok();
    if has_ani {
        println!("Found ani file {:?} which isn't supported yet", ani_path);
    }
    cvd_load_from_reader(reader, has_ani)
}

pub fn cvd_load_from_reader(
    reader: &mut dyn Read,
    has_ani: bool,
) -> Result<CvdFile, Box<dyn Error>> {
    let mut magic = [0u8; 4];
    reader.read_exact(&mut magic)?;

    let version = raw::CvdVersion::from_magic(magic)?;
    let model_count = reader.read_u32::<LittleEndian>()?;

    let mut models = vec![];
    for _i in 0..model_count {
        models.push(raw::read_model_node(reader, version)?);
    }
    let script_box = if has_ani {
        None
    } else {
        super::cvd_model_box::cached_box(&models).ok()
    };

    Ok(CvdFile {
        magic,
        model_count,
        models: models.into_iter().map(convert_model_node).collect(),
        script_box,
    })
}

pub fn cvd_load_model(
    reader: &mut dyn Read,
    unknown_float: f32,
) -> Result<Option<CvdModelNode>, Box<dyn Error>> {
    let version = raw::CvdVersion::from_legacy_float(unknown_float);
    let node = raw::read_model_node(reader, version)?;
    Ok(Some(convert_model_node(node)))
}

pub fn cvd_load_mesh(reader: &mut dyn Read, unknown_float: f32) -> Result<CvdMesh, Box<dyn Error>> {
    let version = raw::CvdVersion::from_legacy_float(unknown_float);
    let mesh = raw::read_mesh(reader, version)?;
    Ok(convert_mesh(mesh))
}

fn convert_model_node(node: raw::CvdModelNode) -> CvdModelNode {
    let model = node.model.map(convert_model);
    let children = if node.children.is_empty() {
        None
    } else {
        Some(node.children.into_iter().map(convert_model_node).collect())
    };

    CvdModelNode { model, children }
}

fn convert_model(model: raw::CvdModel) -> CvdModel {
    CvdModel {
        // The neutral parser only distinguishes "model present"/"absent" on
        // disk (any non-zero byte means "present"); `1` matches what every
        // observed file uses.
        unknown_byte: 1,
        scale_factor: model.scale_factor,
        position_keyframes: model.position_keyframes.map(convert_position_keyframes),
        rotation_keyframes: model.rotation_keyframes.map(convert_rotation_keyframes),
        scale_keyframes: model.scale_keyframes.map(convert_scale_keyframes),
        mesh: convert_mesh(model.mesh),
    }
}

fn convert_mesh(mesh: raw::CvdMesh) -> CvdMesh {
    let mut timestamps = mesh.frame_extra;
    // Native 0x1001205a zeroes the first entry in-place; later entries
    // subtract that now-zero value. Static meshes commonly store 10 here.
    if let Some(first) = timestamps.first_mut() {
        *first = 0.;
    }
    let frames = mesh
        .frames
        .into_iter()
        .map(|frame| frame.into_iter().map(convert_vertex).collect())
        .collect();

    let materials = mesh.materials.into_iter().map(convert_material).collect();

    CvdMesh {
        frame_count: mesh.frame_count,
        vertex_count: mesh.vertex_count,
        frames,
        unknown_data: timestamps,
        material_count: mesh.material_count,
        materials,
    }
}

fn convert_vertex(v: raw::CvdVertex) -> CvdVertex {
    let [px, py, pz] = v.position;
    let [nx, ny, nz] = v.normal;
    CvdVertex {
        position: Vec3::new(px, pz, -py),
        normal: Vec3::new(nx, nz, -ny),
        tex_coord: Vec2::new(v.tex_coord.u, v.tex_coord.v),
    }
}

fn convert_material(m: raw::CvdMaterial) -> CvdMaterial {
    let triangles = if m.triangle_count > 0 {
        Some(
            m.triangles
                .into_iter()
                .map(|t| CvdTriangle { indices: t.indices })
                .collect(),
        )
    } else {
        None
    };

    CvdMaterial {
        unknown_byte: m.unknown_byte,
        color1: m.color1,
        color2: m.color2,
        color3: m.color3,
        color4: m.color4,
        texture_name: m.texture_name,
        triangle_count: m.triangle_count,
        triangles,
    }
}

fn convert_position_keyframes(kf: raw::CvdPositionKeyFrames) -> CvdPositionKeyFrames {
    let version = kf.version;
    let frames = kf
        .frames
        .into_iter()
        .map(|f| {
            let u = f.unknown;
            let mut position = match version {
                1 => Vec3::new(u[6], u[7], u[8]),
                2 => Vec3::new(u[7], u[8], u[9]),
                3 => Vec3::new(u[1], u[2], u[3]),
                _ => panic!("Unsupported position key frames version: {}", version),
            };

            std::mem::swap(&mut position.y, &mut position.z);
            position.z = -position.z;

            CvdPositionKeyFrame {
                timestamp: f.timestamp,
                position,
                unknown1: u[0],
                unknown2: u[1],
                unknown3: u[2],
                unknown4: u[3],
                unknown5: u[4],
                unknown6: u[5],
                unknown7: u[6],
                unknown8: u[7],
                unknown9: u[8],
                unknown10: u[9],
            }
        })
        .collect();

    CvdPositionKeyFrames { version, frames }
}

fn convert_rotation_keyframes(kf: raw::CvdRotationKeyFrames) -> CvdRotationKeyFrames {
    let version = kf.version;
    let frames = kf
        .frames
        .into_iter()
        .map(|f| {
            let u = f.unknown;
            let mut quaternion = match version {
                1 => Quaternion::from_axis_angle(&Vec3::new(u[6], u[7], u[8]), u[9]),
                2 | 3 => Quaternion::new(u[1], u[2], u[3], u[4]),
                _ => panic!("Unsupported position key frames version: {}", version),
            };

            std::mem::swap(&mut quaternion.y, &mut quaternion.z);
            quaternion.z = -quaternion.z;
            // CVD stores node rotations in the opposite handedness from radiance's
            // quaternion convention, so the basis-changed quaternion must be
            // inverted to rotate meshes the correct way. Without this, any node
            // whose rotation is not a 180° turn (which is inversion-invariant) is
            // mis-oriented — e.g. the Q01/Y back-door leaves end up rotated so
            // their bottom edge floats ~30 units above the threshold instead of
            // resting on it.
            quaternion.inverse();

            CvdRotationKeyFrame {
                timestamp: f.timestamp,
                quaternion,
                unknown1: u[0],
                unknown2: u[1],
                unknown3: u[2],
                unknown4: u[3],
                unknown5: u[4],
                unknown6: u[5],
                unknown7: u[6],
                unknown8: u[7],
                unknown9: u[8],
                unknown10: u[9],
            }
        })
        .collect();

    CvdRotationKeyFrames { version, frames }
}

fn convert_scale_keyframes(kf: raw::CvdScaleKeyFrames) -> CvdScaleKeyFrames {
    let version = kf.version;
    let frames = kf
        .frames
        .into_iter()
        .map(|f| {
            let unknown = f.unknown;
            let (mut quaternion, mut scale) = match version {
                1 => (
                    Quaternion::new(unknown[9], unknown[10], unknown[11], unknown[12]),
                    Vec3::new(unknown[6], unknown[7], unknown[8]),
                ),
                2 => (
                    Quaternion::new(unknown[10], unknown[11], unknown[12], unknown[13]),
                    Vec3::new(unknown[7], unknown[8], unknown[9]),
                ),
                3 => (
                    Quaternion::new(unknown[4], unknown[5], unknown[6], unknown[7]),
                    Vec3::new(unknown[1], unknown[2], unknown[3]),
                ),
                _ => panic!("Unsupported position key frames version: {}", version),
            };

            std::mem::swap(&mut quaternion.y, &mut quaternion.z);
            quaternion.z = -quaternion.z;
            // Update negates W before both rotation and oriented-scale matrices
            // (10011069/1001109e), equivalent to conjugating the XYZ components.
            quaternion.inverse();
            std::mem::swap(&mut scale.y, &mut scale.z);
            // scale.z = -scale.z;

            CvdScaleKeyFrame {
                timestamp: f.timestamp,
                quaternion,
                scale,
                unknown,
            }
        })
        .collect();

    CvdScaleKeyFrames { version, frames }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesh_timestamps_match_native_in_place_first_entry_reset() {
        for times in [vec![10.], vec![2., 3., 5.]] {
            let mesh = raw::CvdMesh {
                frame_count: times.len() as u32,
                vertex_count: 0,
                frames: vec![vec![]; times.len()],
                frame_extra: times.clone(),
                material_count: 0,
                materials: vec![],
            };
            let converted = convert_mesh(mesh);
            assert_eq!(converted.unknown_data[0], 0.);
            assert_eq!(converted.unknown_data[1..], times[1..]);
        }
    }

    #[test]
    #[ignore = "requires PAL3_CVD_BOUNDS_ORACLE from local original mesh loader"]
    fn source_mesh_bounds_match_original_vertex_scan() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CVD_BOUNDS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let frames: Vec<Vec<_>> = case["frames"]
                .as_array()
                .unwrap()
                .iter()
                .map(|frame| {
                    frame
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|point| raw::CvdVertex {
                            tex_coord: fileformats::rwbs::TexCoord { u: 0., v: 0. },
                            normal: [0., 0., 1.],
                            position: std::array::from_fn(|axis| {
                                point[axis].as_f64().unwrap() as f32
                            }),
                        })
                        .collect()
                })
                .collect();
            let mesh = convert_mesh(raw::CvdMesh {
                frame_count: frames.len() as u32,
                vertex_count: frames[0].len() as u32,
                frame_extra: vec![0.; frames.len()],
                frames,
                material_count: 0,
                materials: vec![],
            });
            let bounds: Vec<_> = case["bounds"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap() as f32)
                .collect();
            assert_eq!(
                mesh.source_bounds(),
                Some((
                    [bounds[0], bounds[2], -bounds[4]],
                    [bounds[3], bounds[5], -bounds[1]]
                )),
                "asset {} node {}",
                case["asset"],
                case["node"]
            );
        }
    }
}
