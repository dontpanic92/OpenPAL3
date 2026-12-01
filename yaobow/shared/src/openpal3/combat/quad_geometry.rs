use fileformats::pal3::effect::{EffectKind, EffectTemplate};

use super::effect_playback::PlaybackError;

const ATLAS_CAPACITY: usize = 256;
pub(super) const X87_TRIG_LIMIT: f64 = (1u64 << 63) as f64;

/// Native quad initialization, not track playback or a registered renderer.
pub struct QuadTemplate {
    pub texture_name: String,
    pub atlas: [[f32; 4]; ATLAS_CAPACITY],
    pub frame_count: u8,
    pub capacity: u32,
    /// Template+d5/d6/d7: material selector, billboard flag, material selector.
    pub render_flags: [u8; 3],
    pub frame_rate: f32,
    /// Native +30/+34/+38: world Y/X/Z degrees; billboards use +30 only.
    pub rotation: [f32; 3],
    offset: [f32; 3],
    half_extent: f32,
    color: u32,
}

pub struct QuadSeed {
    pub center: [f32; 3],
    pub half_extents: [f32; 2],
    /// Native ARGB channel values in 0..255, not normalized shader values.
    pub color_channels: [f32; 4],
    pub color: u32,
    /// Native pre-draw coordinates. Local quads still need the draw transform.
    pub vertices: [[f32; 3]; 4],
    pub uv_rect: [f32; 4],
}

impl QuadTemplate {
    pub fn from_template(template: &EffectTemplate) -> Result<Self, PlaybackError> {
        if template.kind != EffectKind::Quad {
            return Err(PlaybackError::UnsupportedKind);
        }
        let texture_name = template
            .resource_name
            .as_ref()
            .filter(|name| !name.is_empty() && !name.contains('\0'))
            .ok_or(PlaybackError::InvalidParameters)?
            .clone();
        let properties = &template.properties;
        let columns = properties[0];
        let rows = properties[1];
        if columns == 0
            || rows == 0
            || columns
                .checked_mul(rows)
                .is_none_or(|cells| cells > ATLAS_CAPACITY as u32)
        {
            return Err(PlaybackError::InvalidParameters);
        }
        let offset = std::array::from_fn(|axis| f32::from_bits(properties[4 + axis]));
        let frame_rate = f32::from_bits(properties[3]);
        let rotation = [7, 12, 13].map(|index| f32::from_bits(properties[index]));
        let half_extent = f32::from_bits(properties[8]);
        if offset
            .iter()
            .chain([&frame_rate, &half_extent])
            .chain(&rotation)
            .any(|value| !value.is_finite())
        {
            return Err(PlaybackError::InvalidParameters);
        }
        let mut atlas = [[0.; 4]; ATLAS_CAPACITY];
        for row in 0..rows {
            // 0x4d1fd0 stores the row fraction to f32 before computing V,
            // while column division and addition stay in x87 precision.
            let row_fraction = (f64::from(row) / f64::from(rows)) as f32;
            for column in 0..columns {
                let u = f64::from(column) / f64::from(columns);
                atlas[(row * columns + column) as usize] = [
                    u as f32,
                    (1. - (f64::from(row_fraction) + 1. / f64::from(rows))) as f32,
                    (u + 1. / f64::from(columns)) as f32,
                    (1. - f64::from(row_fraction)) as f32,
                ];
            }
        }
        Ok(Self {
            texture_name,
            atlas,
            // Some shipped 1x1 atlases have frame counts beyond initialized cells.
            frame_count: properties[2] as u8,
            capacity: properties[10],
            render_flags: std::array::from_fn(|byte| (properties[11] >> (8 * (byte + 1))) as u8),
            frame_rate,
            rotation,
            offset,
            half_extent,
            color: properties[9],
        })
    }

    pub fn seed(&self, origin: [f32; 3]) -> Result<QuadSeed, PlaybackError> {
        let center = std::array::from_fn(|axis| {
            (f64::from(origin[axis]) + f64::from(self.offset[axis])) as f32
        });
        let half_extents = [self.half_extent; 2];
        Ok(QuadSeed {
            center,
            half_extents,
            color_channels: std::array::from_fn(|channel| {
                ((self.color >> (24 - 8 * channel)) & 255) as f32
            }),
            color: self.color,
            vertices: quad_vertices(center, half_extents, self.render_flags[1])?,
            // 0x4d1ca0 clears UVs. The frame updater assigns an atlas cell later.
            uv_rect: [0.; 4],
        })
    }
}

/// Native 0x4d1ca0. A nonzero plane flag includes the center; zero produces
/// a local X/Z rectangle, not a finished world-space billboard.
pub fn quad_vertices(
    center: [f32; 3],
    half_extents: [f32; 2],
    plane_flag: u8,
) -> Result<[[f32; 3]; 4], PlaybackError> {
    if center
        .iter()
        .chain(&half_extents)
        .any(|value| !value.is_finite())
    {
        return Err(PlaybackError::InvalidParameters);
    }
    let [width, height] = half_extents;
    if plane_flag == 0 {
        return Ok([
            [-width, 0., height],
            [width, 0., height],
            [width, 0., -height],
            [-width, 0., -height],
        ]);
    }
    let [x, y, z] = center;
    let left = (f64::from(x) - f64::from(width)) as f32;
    let right = (f64::from(x) + f64::from(width)) as f32;
    let top = (f64::from(z) + f64::from(height)) as f32;
    let bottom = (f64::from(z) - f64::from(height)) as f32;
    let vertices = [
        [left, y, top],
        [right, y, top],
        [right, y, bottom],
        [left, y, bottom],
    ];
    if vertices.iter().flatten().any(|value| !value.is_finite()) {
        return Err(PlaybackError::InvalidParameters);
    }
    Ok(vertices)
}

/// Original GBENGINE SetAxisAngle/quaternion-matrix store boundaries.
/// The caller supplies an already normalized axis where required.
pub(super) fn axis_angle_matrix(
    axis: [f32; 3],
    angle: f32,
) -> Result<[[f32; 4]; 4], PlaybackError> {
    if !angle.is_finite() || axis.iter().any(|value| !value.is_finite()) {
        return Err(PlaybackError::InvalidParameters);
    }
    let half_angle = f64::from(angle) * 0.5 * f64::from(f32::from_bits(0x3c8efa35));
    if half_angle.abs() >= X87_TRIG_LIMIT {
        return Err(PlaybackError::InvalidParameters);
    }
    let sine = half_angle.sin();
    let [x, y, z] = axis.map(|component| f64::from((sine * f64::from(component)) as f32));
    let w = f64::from(half_angle.cos() as f32);
    let stored = |value: f64| f64::from(value as f32);
    let xx = stored((x + x) * x);
    let xy = stored((x + x) * y);
    let xz = stored((x + x) * z);
    let yy = stored((y + y) * y);
    let yz = stored((y + y) * z);
    let zz = stored((z + z) * z);
    let xw = (x + x) * w;
    let yw = (y + y) * w;
    let zw = (z + z) * w;
    let matrix = [
        [
            ((1. - yy) - zz) as f32,
            (zw + xy) as f32,
            (xz - yw) as f32,
            0.,
        ],
        [
            (xy - zw) as f32,
            ((1. - xx) - zz) as f32,
            (yz + xw) as f32,
            0.,
        ],
        // The native final diagonal reloads a rounded (1-xx) temporary.
        [
            (yw + xz) as f32,
            (yz - xw) as f32,
            (stored(1. - xx) - yy) as f32,
            0.,
        ],
        [0., 0., 0., 1.],
    ];
    if matrix.iter().flatten().any(|value| !value.is_finite()) {
        return Err(PlaybackError::InvalidParameters);
    }
    Ok(matrix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fileformats::pal3::effect::EffectCatalog;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    fn normalize_native_floats(value: &mut Value) {
        // Compare native f32 payloads, not the JSON parser's f64 rounding.
        match value {
            Value::Number(number) if number.is_f64() => {
                *value = json!(number.as_f64().unwrap() as f32);
            }
            Value::Array(values) => values.iter_mut().for_each(normalize_native_floats),
            Value::Object(values) => values.values_mut().for_each(normalize_native_floats),
            _ => {}
        }
    }

    fn template() -> EffectTemplate {
        let mut properties = [0; 28];
        properties[..3].copy_from_slice(&[1, 1, 81]);
        properties[8] = 150.0f32.to_bits();
        properties[9] = 0x1234abcd;
        properties[10] = 1;
        EffectTemplate {
            id: 1,
            kind: EffectKind::Quad,
            name: String::new(),
            audio_prefix: None,
            resource_name: Some("effect\\test.tga".into()),
            properties,
        }
    }

    #[test]
    fn padded_frames_and_nonboolean_plane_flags_keep_native_seed_geometry() {
        let mut template = template();
        let quad = QuadTemplate::from_template(&template).unwrap();
        assert_eq!(quad.frame_count, 81);
        assert_eq!(quad.atlas[0], [0., 0., 1., 1.]);
        assert!(quad.atlas[1..].iter().all(|cell| *cell == [0.; 4]));
        let local = quad.seed([10., 20., -30.]).unwrap();
        assert_eq!(
            local.vertices,
            [
                [-150., 0., 150.],
                [150., 0., 150.],
                [150., 0., -150.],
                [-150., 0., -150.],
            ]
        );
        assert_eq!(local.color_channels, [18., 52., 171., 205.]);
        assert_eq!(local.uv_rect, [0.; 4]);
        template.properties[11] = 2 << 16;
        let plane = QuadTemplate::from_template(&template)
            .unwrap()
            .seed([10., 20., -30.])
            .unwrap();
        assert_eq!(
            plane.vertices,
            [
                [-140., 20., 120.],
                [160., 20., 120.],
                [160., 20., -180.],
                [-140., 20., -180.],
            ]
        );
    }

    #[test]
    fn malformed_atlases_resources_and_nonfinite_geometry_reject_before_allocation() {
        let base = template();
        for (columns, rows) in [(0, 1), (1, 0), (u32::MAX, 2), (257, 1)] {
            let mut template = base.clone();
            template.properties[..2].copy_from_slice(&[columns, rows]);
            assert!(matches!(
                QuadTemplate::from_template(&template),
                Err(PlaybackError::InvalidParameters)
            ));
        }
        let mut template = base.clone();
        template.resource_name = None;
        assert!(matches!(
            QuadTemplate::from_template(&template),
            Err(PlaybackError::InvalidParameters)
        ));
        for property in [3, 4, 5, 6, 7, 8, 12, 13] {
            template = base.clone();
            template.properties[property] = f32::NAN.to_bits();
            assert!(matches!(
                QuadTemplate::from_template(&template),
                Err(PlaybackError::InvalidParameters)
            ));
        }
        assert_eq!(
            quad_vertices([f32::MAX; 3], [f32::MAX; 2], 1),
            Err(PlaybackError::InvalidParameters)
        );
    }

    #[test]
    #[ignore = "requires PAL3_QUAD_GEOMETRY_ORACLE and PAL3_ASSET_PATH"]
    fn original_quad_templates_atlases_reset_and_seed_vertices_match() {
        use common::store_ext::StoreExt2;
        let path = std::env::var("PAL3_QUAD_GEOMETRY_ORACLE").expect("PAL3_QUAD_GEOMETRY_ORACLE");
        let fixtures: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let bytes = vfs
            .read_to_end("/basedata/basedata/cbdata/flexeff.data")
            .unwrap();
        let catalog = EffectCatalog::read(&bytes).unwrap();
        let base_cases: Vec<&Value> = fixtures["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| case["half_extents_override"].is_null())
            .step_by(2)
            .collect();
        let quads: Vec<_> = catalog
            .templates()
            .filter(|template| template.kind == EffectKind::Quad)
            .collect();
        assert_eq!(quads.len(), base_cases.len());
        let templates: BTreeMap<u64, EffectTemplate> = quads
            .iter()
            .zip(base_cases)
            .map(|(template, native)| {
                assert_eq!(json!(template.id), native["template_id"]);
                assert_eq!(json!(template.properties), native["properties"]);
                assert_eq!(json!(template.resource_name), native["resource_name"]);
                (native["index"].as_u64().unwrap(), (*template).clone())
            })
            .collect();
        for (index, expected) in fixtures["cases"].as_array().unwrap().iter().enumerate() {
            let mut expected = expected.clone();
            normalize_native_floats(&mut expected);
            let mut template = templates[&expected["index"].as_u64().unwrap()].clone();
            template.properties =
                std::array::from_fn(|word| expected["properties"][word].as_u64().unwrap() as u32);
            let quad = QuadTemplate::from_template(&template).unwrap();
            let origin =
                std::array::from_fn(|axis| expected["origin"][axis].as_f64().unwrap() as f32);
            let mut seed = quad.seed(origin).unwrap();
            if expected["half_extents_override"].is_array() {
                seed.half_extents = std::array::from_fn(|axis| {
                    expected["half_extents_override"][axis].as_f64().unwrap() as f32
                });
                seed.vertices =
                    quad_vertices(seed.center, seed.half_extents, quad.render_flags[1]).unwrap();
            }
            let count = expected["atlas"].as_array().unwrap().len();
            assert!(quad.atlas[count..].iter().all(|cell| *cell == [0.; 4]));
            assert_eq!(
                json!({
                    "index": expected["index"], "template_id": template.id, "origin": origin,
                    "properties": template.properties, "half_extents_override": expected["half_extents_override"],
                    "resource_name": quad.texture_name, "flags": quad.render_flags,
                    "frame_count": quad.frame_count, "capacity": quad.capacity,
                    "atlas": quad.atlas[..count], "center": seed.center, "half_extents": seed.half_extents,
                    "frame_rate": quad.frame_rate, "rotation": quad.rotation,
                    "color_channels": seed.color_channels,
                    "color": seed.color, "vertices": seed.vertices, "uv_rect": seed.uv_rect,
                }),
                expected,
                "native quad case {index}"
            );
        }
        for id in [937664863, 937664862] {
            let resource = catalog
                .template(id)
                .unwrap()
                .resource_name
                .as_ref()
                .unwrap();
            let path = format!("/basedata/basedata/{}", resource.replace('\\', "/"));
            let bytes = vfs
                .read_to_end(&path)
                .unwrap_or_else(|error| panic!("{path}: {error}"));
            assert!(!bytes.is_empty(), "{resource}");
        }
        let resource = catalog
            .template(3434733320)
            .unwrap()
            .resource_name
            .as_ref()
            .unwrap();
        // The referenced TGA is shipped as DDS. Upload/selection policy is
        // deliberately separate from this native geometry prerequisite.
        let path = std::path::PathBuf::from(format!(
            "/basedata/basedata/{}",
            resource.replace('\\', "/")
        ))
        .with_extension("dds");
        let texture = vfs.read_to_end(path).unwrap();
        assert_eq!(&texture[..4], b"DDS ");
    }
}
