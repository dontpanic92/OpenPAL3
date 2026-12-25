//! PAL4 model material companion (`<model>_<base texture>.eff`), not an EFT.

use anyhow::{Context, Result, ensure};
use byteorder::{LittleEndian, ReadBytesExt};
use encoding_rs::GBK;

use crate::rwbs::{TexCoord, Vec3f, extension::Extension, geometry::Geometry};

#[derive(Debug, Clone, PartialEq)]
pub struct MaterialCompanion {
    pub dual_texture_enabled: bool,
    /// Word 1 is passed to the dual-texture setup.
    pub dual_texture_mode: u32,
    pub bump_reflection_enabled: bool,
    pub bump_only_enabled: bool,
    pub environment_enabled: bool,
    pub bump_reflection_gain: f32,
    pub environment_gain: f32,
    pub modulate_reflection_with_base: bool,
    pub normal_texture: Option<String>,
    pub reflection_texture: Option<String>,
    pub dual_texture: Option<String>,
}

impl MaterialCompanion {
    pub fn from_bytes(mut bytes: &[u8]) -> Result<Self> {
        let dual_texture_enabled = bytes.read_u32::<LittleEndian>()? != 0;
        let dual_texture_mode = bytes.read_u32::<LittleEndian>()?;
        let bump_reflection_enabled = bytes.read_u32::<LittleEndian>()? != 0;
        let bump_only_enabled = bytes.read_u32::<LittleEndian>()? != 0;
        let environment_enabled = bytes.read_u32::<LittleEndian>()? != 0;
        let bump_reflection_gain = bytes.read_f32::<LittleEndian>()?;
        let environment_gain = bytes.read_f32::<LittleEndian>()?;
        let modulate_reflection_with_base = bytes.read_u32::<LittleEndian>()? != 0;
        let normal_texture = texture_path(&mut bytes).context("EFF normal texture")?;
        let reflection_texture = texture_path(&mut bytes).context("EFF reflection texture")?;
        let dual_texture = texture_path(&mut bytes).context("EFF dual-stage texture")?;
        ensure!(bytes.is_empty(), "unexpected bytes after EFF texture paths");
        Ok(Self {
            dual_texture_enabled,
            dual_texture_mode,
            bump_reflection_enabled,
            bump_only_enabled,
            environment_enabled,
            bump_reflection_gain,
            environment_gain,
            modulate_reflection_with_base,
            normal_texture,
            reflection_texture,
            dual_texture,
        })
    }
}

fn texture_path(bytes: &mut &[u8]) -> Result<Option<String>> {
    let len = bytes.read_u32::<LittleEndian>()? as usize;
    if len == 0 {
        return Ok(None);
    }
    let (path, rest) = bytes.split_at_checked(len).context("truncated path")?;
    let path = path.strip_suffix(&[0]).context("unterminated path")?;
    ensure!(!path.contains(&0), "embedded NUL in path");
    let path = GBK
        .decode_without_bom_handling_and_without_replacement(path)
        .context("invalid GBK path")?;
    *bytes = rest;
    Ok(Some(path.into_owned()))
}

/// Generate one mip of the retail diffuse-derived normal image. The output
/// bytes are in native RwImage order, prior to upload to a device raster.
pub fn diffuse_normal_mip(
    width: usize,
    height: usize,
    pixels: &[[u8; 4]],
    strength: f32,
    clamp_edges: bool,
) -> Result<Vec<[u8; 4]>> {
    ensure!(
        width > 0 && height > 0 && width.checked_mul(height) == Some(pixels.len()),
        "invalid PAL4 diffuse normal dimensions"
    );
    ensure!(
        strength.is_finite() && (strength * 20.0).is_finite(),
        "invalid PAL4 diffuse normal strength"
    );
    let scale = f64::from(strength * 20.0) * f64::from(1.0_f32 / 3.0);
    let heights: Vec<_> = pixels
        .iter()
        .map(|&[r, g, b, _]| (f64::from(u16::from(r) + u16::from(g) + u16::from(b)) * scale) as f32)
        .collect();
    ensure!(
        heights.iter().all(|h| h.is_finite()),
        "PAL4 diffuse height overflow"
    );
    let neighbor = |i, size| {
        let last = size - 1;
        let before = if i > 0 {
            i - 1
        } else if clamp_edges {
            0
        } else {
            last
        };
        let after = if i < last {
            i + 1
        } else if clamp_edges {
            last
        } else {
            0
        };
        (before, after)
    };
    let mut result = Vec::with_capacity(pixels.len());
    for y in 0..height {
        let (up, down) = neighbor(y, height);
        for x in 0..width {
            let (left, right) = neighbor(x, width);
            let center = f64::from(heights[y * width + x]);
            let left = f64::from(heights[y * width + left]) - center;
            let right = center - f64::from(heights[y * width + right]);
            let up = f64::from(heights[up * width + x]) - center;
            let down = center - f64::from(heights[down * width + x]);
            // Each quadrant contributes a unit normal, not its raw gradient.
            let mut sum = [0.0; 3];
            for (dx, dy) in [(left, up), (right, up), (right, down), (left, down)] {
                let inv_length = (dx * dx + dy * dy + 255.0 * 255.0).sqrt().recip();
                sum[0] += dx * inv_length;
                sum[1] += dy * inv_length;
                sum[2] += 255.0 * inv_length;
            }
            let inv_length = dot64(sum, sum).sqrt().recip();
            let [x, y, z] = sum.map(|n| ((n * inv_length + 1.0) * 127.5).round_ties_even() as u8);
            result.push([x, y, z, 255]);
        }
    }
    Ok(result)
}

fn dot64(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.into_iter().zip(b).map(|(a, b)| a * b).sum()
}

/// Prepare the rigid bump pipeline's tangent stream from the first morph target
/// and UV0. `None` means the geometry lacks one of these vertex streams.
pub fn rigid_bump_tangents(geometry: &Geometry) -> Result<Option<Vec<Vec3f>>> {
    let Some(((positions, normals), uv)) = geometry
        .morph_targets
        .first()
        .and_then(|target| target.vertices.as_deref().zip(target.normals.as_deref()))
        .zip(geometry.texcoord_sets.first())
    else {
        return Ok(None);
    };
    let mut builder = TangentBuilder::new(positions, normals, uv)?;
    let bin_mesh = geometry
        .extensions
        .iter()
        .find_map(|extension| match extension {
            Extension::BinMeshPlugin(mesh) => Some(mesh),
            _ => None,
        });
    if let Some(strips) = bin_mesh.and_then(|mesh| mesh.triangle_strips()) {
        for mesh in strips {
            builder.add_strip(&mesh.indices)?;
        }
    } else if let Some(lists) = bin_mesh.and_then(|mesh| mesh.triangle_lists()) {
        for mesh in lists {
            let triangles = mesh.indices.as_chunks::<3>();
            ensure!(triangles.1.is_empty(), "incomplete PAL4 bump triangle list");
            for triangle in triangles.0 {
                builder.add_triangle(*triangle)?;
            }
        }
    } else {
        ensure!(bin_mesh.is_none(), "unsupported PAL4 bump BinMesh topology");
        for triangle in &geometry.triangles {
            builder.add_triangle(triangle.index.map(u32::from))?;
        }
    }
    Ok(Some(builder.finish()))
}

struct TangentBuilder<'a> {
    positions: &'a [Vec3f],
    normals: &'a [Vec3f],
    uv: &'a [TexCoord],
    sums: Vec<[f32; 3]>,
}

fn components(v: &Vec3f) -> [f32; 3] {
    [v.x, v.y, v.z]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f64 {
    dot64(a.map(f64::from), b.map(f64::from))
}

impl<'a> TangentBuilder<'a> {
    fn new(positions: &'a [Vec3f], normals: &'a [Vec3f], uv: &'a [TexCoord]) -> Result<Self> {
        ensure!(
            positions.len() == normals.len() && positions.len() == uv.len(),
            "inconsistent PAL4 bump vertex streams"
        );
        ensure!(
            positions
                .iter()
                .chain(normals)
                .all(|p| components(p).into_iter().all(f32::is_finite))
                && uv.iter().all(|tex| tex.u.is_finite() && tex.v.is_finite()),
            "non-finite PAL4 bump vertex data"
        );
        Ok(Self {
            positions,
            normals,
            uv,
            sums: vec![[0.0; 3]; positions.len()],
        })
    }

    fn add_strip(&mut self, indices: &[u32]) -> Result<()> {
        for (i, window) in indices.windows(3).enumerate() {
            let mut triangle = [window[0], window[1], window[2]];
            if i % 2 != 0 {
                triangle.swap(0, 2);
            }
            self.add_triangle(triangle)?;
        }
        Ok(())
    }

    fn add_triangle(&mut self, indices: [u32; 3]) -> Result<()> {
        let [a, b, c] = indices.map(|index| index as usize);
        ensure!(
            [a, b, c].into_iter().all(|i| i < self.sums.len()),
            "PAL4 bump vertex index out of bounds"
        );
        if a == b || a == c || b == c {
            return Ok(());
        }
        let du1 = self.uv[b].u - self.uv[a].u;
        let dv1 = self.uv[b].v - self.uv[a].v;
        let du2 = self.uv[c].u - self.uv[a].u;
        let dv2 = self.uv[c].v - self.uv[a].v;
        let det = f64::from(du1) * f64::from(dv2) - f64::from(du2) * f64::from(dv1);
        if det.abs() <= f64::from(1e-12_f32) {
            return Ok(());
        }
        let p0 = components(&self.positions[a]);
        let p1 = components(&self.positions[b]);
        let p2 = components(&self.positions[c]);
        for axis in 0..3 {
            let edge1 = f64::from(p1[axis] - p0[axis]);
            let edge2 = f64::from(p2[axis] - p0[axis]);
            let contribution = (edge1 * f64::from(dv2) - edge2 * f64::from(dv1)) as f32;
            let tangent = f64::from(contribution) / det;
            for i in [a, b, c] {
                self.sums[i][axis] = (f64::from(self.sums[i][axis]) + tangent) as f32;
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Vec<Vec3f> {
        const POSITION_EPSILON: f64 = 1e-6_f32 as f64;
        let mut representatives: Vec<_> = (0..self.sums.len()).collect();
        let mut by_x = representatives.clone();
        by_x.sort_unstable_by(|&a, &b| self.positions[a].x.total_cmp(&self.positions[b].x));
        let mut nearby = Vec::new();
        for i in 0..self.sums.len() {
            if representatives[i] != i || dot(self.sums[i], self.sums[i]) == 0.0 {
                continue;
            }
            let p = components(&self.positions[i]);
            let delta_x = |j: usize| f64::from(self.positions[j].x) - f64::from(p[0]);
            let start = by_x.partition_point(|&j| delta_x(j) <= -POSITION_EPSILON);
            let end = by_x.partition_point(|&j| delta_x(j) < POSITION_EPSILON);
            nearby.clear();
            nearby.extend(by_x[start..end].iter().copied().filter(|&j| j > i));
            nearby.sort_unstable();
            // Each accepted seam changes the representative used by the next comparison.
            for &j in &nearby {
                if representatives[j] != j
                    || !p
                        .into_iter()
                        .zip(components(&self.positions[j]))
                        .all(|(a, b)| (f64::from(a) - f64::from(b)).abs() < POSITION_EPSILON)
                    || dot(components(&self.normals[i]), components(&self.normals[j]))
                        < f64::from(0.9999_f32)
                {
                    continue;
                }
                let a = self.sums[i];
                let b = self.sums[j];
                let lengths = (dot(a, a) as f32).sqrt() * (dot(b, b) as f32).sqrt();
                if lengths > 0.0 && dot(a, b) as f32 / lengths > 0.7 {
                    self.sums[i] = std::array::from_fn(|axis| a[axis] + b[axis]);
                    representatives[j] = i;
                }
            }
        }
        for (i, &representative) in representatives.iter().enumerate() {
            if representative == i {
                let length = (dot(self.sums[i], self.sums[i]) as f32).sqrt();
                if length > 0.0 {
                    self.sums[i] = self.sums[i].map(|v| v / length);
                }
            } else {
                self.sums[i] = self.sums[representative];
            }
        }
        self.sums
            .into_iter()
            .map(|[x, y, z]| Vec3f { x, y, z })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker_companion() -> Vec<u8> {
        let mut bytes = [0, 3, 1, 0, 0, 0.5_f32.to_bits(), 0, 1]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        for path in [
            r"gamedata\MatFX\NorTexture\创建自身NormalMap",
            r"gamedata\MatFX\ReflectionTexture\008.png",
        ] {
            let (encoded, _, errors) = GBK.encode(path);
            assert!(!errors);
            bytes.extend(((encoded.len() + 1) as u32).to_le_bytes());
            bytes.extend_from_slice(&encoded);
            bytes.push(0);
        }
        bytes.extend(0_u32.to_le_bytes());
        bytes
    }

    #[test]
    fn decodes_marker_reflection_without_enabling_the_environment_stage() {
        let companion = MaterialCompanion::from_bytes(&marker_companion()).unwrap();
        assert!(companion.bump_reflection_enabled);
        assert!(companion.modulate_reflection_with_base);
        assert_eq!(companion.bump_reflection_gain, 0.5);
        assert!(!companion.environment_enabled);
        assert!(!companion.dual_texture_enabled);
        assert_eq!(companion.dual_texture, None);
        assert_eq!(
            companion.normal_texture.as_deref(),
            Some(r"gamedata\MatFX\NorTexture\创建自身NormalMap")
        );
        assert_eq!(
            companion.reflection_texture.as_deref(),
            Some(r"gamedata\MatFX\ReflectionTexture\008.png")
        );
    }

    #[test]
    fn rejects_truncated_or_unterminated_texture_path() {
        let mut bytes = marker_companion();
        let terminator = 36 + u32::from_le_bytes(bytes[32..36].try_into().unwrap()) as usize - 1;
        assert!(MaterialCompanion::from_bytes(&bytes[..terminator]).is_err());
        bytes[terminator] = b'x';
        assert!(MaterialCompanion::from_bytes(&bytes).is_err());
    }

    #[test]
    fn diffuse_normal_mip_matches_retail_channel_order_strength_and_edges() {
        let pixels: Vec<_> = (0..16)
            .map(|i| {
                [
                    ((i * 71) % 256) as u8,
                    ((i * 57 + 3) % 256) as u8,
                    ((i * i * 11) % 256) as u8,
                    i as u8,
                ]
            })
            .collect();
        for (clamp, strength, expected) in [
            (
                false,
                1.0,
                [
                    [245, 103, 171, 255],
                    [177, 40, 206, 255],
                    [130, 23, 201, 255],
                ],
            ),
            (
                true,
                1.0,
                [[68, 37, 195, 255], [45, 182, 209, 255], [130, 23, 201, 255]],
            ),
            (
                false,
                0.5,
                [
                    [229, 106, 202, 255],
                    [167, 67, 232, 255],
                    [131, 54, 231, 255],
                ],
            ),
            (
                true,
                0.5,
                [[76, 43, 208, 255], [57, 168, 225, 255], [131, 54, 231, 255]],
            ),
        ] {
            let result = diffuse_normal_mip(4, 4, &pixels, strength, clamp).unwrap();
            assert_eq!([result[0], result[3], result[5]], expected);
        }
        assert_eq!(
            diffuse_normal_mip(1, 1, &[[31, 89, 143, 0]], 1.0, false).unwrap(),
            [[128, 128, 255, 255]]
        );
    }

    fn vectors(rows: &[[f32; 3]]) -> Vec<Vec3f> {
        rows.iter().map(|&[x, y, z]| Vec3f { x, y, z }).collect()
    }

    fn texcoords(rows: &[[f32; 2]]) -> Vec<TexCoord> {
        rows.iter().map(|&[u, v]| TexCoord { u, v }).collect()
    }

    fn assert_tangents(actual: &[Vec3f], expected: &[[f32; 3]]) {
        assert_eq!(actual.len(), expected.len());
        for (actual, expected) in actual.iter().zip(expected) {
            for (a, b) in components(actual).into_iter().zip(expected) {
                assert!((a - b).abs() < 1e-6, "expected {b}, got {a}");
            }
        }
    }

    #[test]
    fn rigid_bump_tangent_matches_retail_mirror_skew_and_degenerate_fixtures() {
        let positions = vectors(&[[0., 0., 0.], [2., 0., 0.], [0., 1., 1.], [9., 9., 9.]]);
        let normals = vectors(&[[0., 0., 1.]; 4]);
        for (uv, tangent) in [
            ([[0., 0.], [1., 0.], [0., 1.]], [1., 0., 0.]),
            ([[0., 0.], [-1., 0.], [0., 1.]], [-1., 0., 0.]),
            ([[0., 0.], [0., 1.], [1., 0.]], [0., 0.707107, 0.707107]),
            ([[0., 0.]; 3], [0., 0., 0.]),
        ] {
            let uv = texcoords(&[uv[0], uv[1], uv[2], [0., 0.]]);
            let mut builder = TangentBuilder::new(&positions, &normals, &uv).unwrap();
            builder.add_triangle([0, 1, 2]).unwrap();
            assert_tangents(&builder.finish(), &[tangent, tangent, tangent, [0.; 3]]);
        }
    }

    #[test]
    fn rigid_bump_tangent_welds_retail_seams_across_uv_islands() {
        let positions = vectors(&[
            [0., 0., 0.],
            [2., 0., 0.],
            [0., 1., 0.],
            [0., 0., 0.],
            [2., 1., 0.],
            [0., 1., 0.],
        ]);
        let normals = vectors(&[[0., 0., 1.]; 6]);
        let uv = texcoords(&[[0., 0.], [1., 0.], [0., 1.], [5., 7.], [6., 7.], [5., 8.]]);
        let mut builder = TangentBuilder::new(&positions, &normals, &uv).unwrap();
        builder.add_strip(&[0, 1, 2, 2, 3, 3, 4, 5]).unwrap();
        let welded = [0.970142, 0.242536, 0.];
        assert_tangents(
            &builder.finish(),
            &[
                welded,
                [1., 0., 0.],
                welded,
                welded,
                [0.894427, 0.447214, 0.],
                welded,
            ],
        );
    }
}
