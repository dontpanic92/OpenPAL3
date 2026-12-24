use super::{
    effect_playback::PlaybackError,
    quad_geometry::{X87_TRIG_LIMIT, axis_angle_matrix},
    quad_primitives::{QuadDraw, QuadPrimitive},
};

pub(super) const IDENTITY: [[f32; 4]; 4] = [
    [1., 0., 0., 0.],
    [0., 1., 0., 0.],
    [0., 0., 1., 0.],
    [0., 0., 0., 1.],
];

/// CPU submission at the native RenderGeomQuad boundary, not a GPU draw.
pub struct QuadSubmission<'a> {
    /// Manager slots +8/+c/+10/+14. Material/blend definitions are not bound yet.
    pub material_slot: usize,
    /// Native row-major local-to-view matrix; identity for camera-space quads.
    pub transform: [[f32; 4]; 4],
    pub quads: &'a [QuadDraw],
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct QuadVertex {
    pub position: [f32; 3],
    pub argb: u32,
    pub uv: [f32; 2],
}

/// Whole world-space frame batch, in caller-supplied native manager order.
/// Preparing may refresh CPU draw caches but cannot publish partial GPU draws.
#[cfg(not(vita))]
pub struct QuadRenderBatch {
    draws: Vec<radiance::rendering::ClipSpaceQuadDraw>,
}

#[cfg(not(vita))]
impl QuadRenderBatch {
    pub(super) fn from_draws(draws: Vec<radiance::rendering::ClipSpaceQuadDraw>) -> Self {
        Self { draws }
    }

    pub fn prepare<'a>(
        objects: impl IntoIterator<
            Item = (
                &'a mut super::quad_primitives::QuadPrimitives,
                &'a super::quad_material::QuadTextureResource,
            ),
        >,
        camera: &radiance::scene::Camera,
        projection: &super::quad_projection::QuadProjection,
        context: super::quad_material::QuadRenderContext,
    ) -> Result<Self, PlaybackError> {
        let view = super::quad_projection::native_camera_view(camera)?;
        let mut draws = Vec::new();
        for (primitives, resource) in objects {
            if primitives.texture_name() != resource.authored_name {
                return Err(PlaybackError::InvalidParameters);
            }
            let mut prepared = Ok(());
            primitives.draw_with(view, |submission| {
                if prepared.is_err() {
                    return;
                }
                prepared = submission
                    .gpu_draw(projection, resource.texture.clone(), context)
                    .and_then(|draw| {
                        draws
                            .try_reserve(1)
                            .map_err(|_| PlaybackError::AllocationFailed)?;
                        draws.push(draw);
                        Ok(())
                    });
            })?;
            prepared?;
        }
        Ok(Self { draws })
    }

    pub fn len(&self) -> usize {
        self.draws.len()
    }

    pub fn is_empty(&self) -> bool {
        self.draws.is_empty()
    }

    /// One renderer call; unsupported backends return the owned batch for retry.
    pub fn submit(
        self,
        renderer: &mut dyn radiance::rendering::RenderingEngine,
    ) -> Result<(), Self> {
        renderer
            .submit_quads(self.draws)
            .map_err(|draws| Self { draws })
    }
}

impl QuadSubmission<'_> {
    /// Copies borrowed native packets into a frame-owned renderer submission.
    #[cfg(not(vita))]
    pub fn gpu_draw(
        &self,
        projection: &super::quad_projection::QuadProjection,
        texture: std::sync::Arc<radiance::rendering::TextureDef>,
        context: super::quad_material::QuadRenderContext,
    ) -> Result<radiance::rendering::ClipSpaceQuadDraw, PlaybackError> {
        let transform = projection.clip_transform(self.transform)?;
        let material = super::quad_material::QuadMaterial::from_slot(self.material_slot)?
            .bind(texture, context)?;
        let eye_depth = std::array::from_fn(|row| -self.transform[row][2]);
        radiance::rendering::ClipSpaceQuadDraw::new(self.vertex_buffer()?, material, transform)
            .and_then(|draw| draw.with_eye_depth(eye_depth))
            .map_err(|_| PlaybackError::InvalidParameters)
    }

    pub fn vertex_buffer(&self) -> Result<radiance::rendering::VertexBuffer, PlaybackError> {
        self.vertex_buffer_with(Vec::try_reserve_exact)
    }

    fn vertex_buffer_with(
        &self,
        reserve: impl FnOnce(&mut Vec<u8>, usize) -> Result<(), std::collections::TryReserveError>,
    ) -> Result<radiance::rendering::VertexBuffer, PlaybackError> {
        use radiance::rendering::{VertexBuffer, VertexComponents};
        let size = self
            .quads
            .len()
            .checked_mul(6 * 24)
            .filter(|&size| size / 24 <= u32::MAX as usize)
            .ok_or(PlaybackError::AllocationFailed)?;
        let mut bytes = Vec::new();
        reserve(&mut bytes, size).map_err(|_| PlaybackError::AllocationFailed)?;
        for vertex in self.vertices() {
            for value in vertex.position {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            bytes.extend_from_slice(&vertex.argb.to_le_bytes());
            for value in vertex.uv {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        Ok(VertexBuffer::new_with_data_blob(
            VertexComponents::POSITION
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD,
            bytes,
        ))
    }

    /// Original RenderGeomQuad expands two triangles without changing ARGB,
    /// flipping UVs or applying the matrix a second time.
    pub fn vertices(&self) -> impl Iterator<Item = QuadVertex> + '_ {
        self.quads.iter().flat_map(|quad| {
            [0, 1, 3, 3, 1, 2]
                .into_iter()
                .map(move |corner| QuadVertex {
                    position: quad.vertices[corner],
                    argb: quad.color,
                    uv: [
                        quad.uv_rect[if corner == 0 || corner == 3 { 0 } else { 2 }],
                        quad.uv_rect[if corner < 2 { 1 } else { 3 }],
                    ],
                })
        })
    }
}

pub(super) struct DrawGeometry {
    pub vertices: [[f32; 3]; 4],
    pub transform: [[f32; 4]; 4],
}

pub(super) fn geometry(
    primitive: &QuadPrimitive,
    draw: &QuadDraw,
    view: [[f32; 4]; 4],
    billboard: bool,
) -> Result<DrawGeometry, PlaybackError> {
    let center = std::array::from_fn(|axis| {
        (f64::from(primitive.center[axis]) + f64::from(primitive.orbit_offset[axis])) as f32
    });
    if center.iter().any(|value: &f32| !value.is_finite()) {
        return Err(PlaybackError::InvalidParameters);
    }
    let result = if billboard {
        DrawGeometry {
            vertices: billboard_vertices(primitive, camera_point(center, view))?,
            transform: IDENTITY,
        }
    } else {
        let [width, height] = primitive.half_extents;
        // Native draw rewrites X/Z only, preserving cached Y, UVs and color.
        let mut vertices = draw.vertices;
        for (vertex, [x, z]) in vertices.iter_mut().zip([
            [-width, height],
            [width, height],
            [width, -height],
            [-width, -height],
        ]) {
            vertex[0] = x;
            vertex[2] = z;
        }
        DrawGeometry {
            vertices,
            transform: world_matrix(primitive, center, view)?,
        }
    };
    if result
        .vertices
        .iter()
        .flatten()
        .chain(result.transform.iter().flatten())
        .any(|value| !value.is_finite())
    {
        return Err(PlaybackError::InvalidParameters);
    }
    Ok(result)
}

fn camera_point(point: [f32; 3], matrix: [[f32; 4]; 4]) -> [f32; 3] {
    let [x, y, z] = point.map(f64::from);
    let m = matrix.map(|row| row.map(f64::from));
    [
        (((m[1][0] * y + m[0][0] * x) + m[2][0] * z) + m[3][0]) as f32,
        (((m[1][1] * y + m[2][1] * z) + m[0][1] * x) + m[3][1]) as f32,
        (((m[2][2] * z + m[1][2] * y) + m[0][2] * x) + m[3][2]) as f32,
    ]
}

fn billboard_vertices(
    primitive: &QuadPrimitive,
    center: [f32; 3],
) -> Result<[[f32; 3]; 4], PlaybackError> {
    let radians = f64::from(primitive.rotation[0]) * f64::from(f32::from_bits(0x3c8efa35));
    if !radians.is_finite() || radians.abs() >= X87_TRIG_LIMIT {
        return Err(PlaybackError::InvalidParameters);
    }
    let cosine = f64::from(radians.cos() as f32);
    let sine = f64::from(radians.sin() as f32);
    let [width, height] = primitive.half_extents.map(f64::from);
    let [x, y, z] = center.map(f64::from);
    let stored = |value: f64| f64::from(value as f32);
    let left_cosine = stored(-width * cosine);
    let bottom_sine = stored(-height * sine);
    let left_sine = stored(-width * sine);
    let bottom_cosine = -height * cosine;
    let right_cosine = width * cosine;
    let right_sine = width * sine;
    let top_sine = stored(height * sine);
    let top_cosine = height * cosine;
    Ok([
        [
            ((left_cosine - bottom_sine) + x) as f32,
            ((bottom_cosine + left_sine) + y) as f32,
            z as f32,
        ],
        [
            ((right_cosine - bottom_sine) + x) as f32,
            ((right_sine + stored(bottom_cosine)) + y) as f32,
            z as f32,
        ],
        [
            ((stored(right_cosine) - top_sine) + x) as f32,
            ((top_cosine + right_sine) + y) as f32,
            z as f32,
        ],
        [
            ((left_cosine - top_sine) + x) as f32,
            ((stored(top_cosine) + left_sine) + y) as f32,
            z as f32,
        ],
    ])
}

fn world_matrix(
    primitive: &QuadPrimitive,
    center: [f32; 3],
    mut matrix: [[f32; 4]; 4],
) -> Result<[[f32; 4]; 4], PlaybackError> {
    let [x, y, z] = center.map(f64::from);
    let m = matrix.map(|row| row.map(f64::from));
    matrix[3][0] = (((y * m[1][0] + z * m[2][0]) + x * m[0][0]) + m[3][0]) as f32;
    matrix[3][1] = (((x * m[0][1] + y * m[1][1]) + z * m[2][1]) + m[3][1]) as f32;
    matrix[3][2] = (((x * m[0][2] + y * m[1][2]) + z * m[2][2]) + m[3][2]) as f32;
    for (axis, angle) in [
        ([1., 0., 0.], primitive.rotation[1]),
        ([0., 1., 0.], primitive.rotation[0]),
        ([0., 0., 1.], primitive.rotation[2]),
    ] {
        let rotation = axis_angle_matrix(axis, angle)?;
        matrix = multiply_matrices(rotation, matrix);
    }
    Ok(matrix)
}

pub(super) fn multiply_matrices(left: [[f32; 4]; 4], right: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            let mut sum = 0.;
            for inner in 0..4 {
                // gbMatrixStack stores every multiply/add accumulation.
                sum = (f64::from(sum)
                    + f64::from(left[row][inner]) * f64::from(right[inner][column]))
                    as f32;
            }
            sum
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[cfg(not(vita))]
    #[test]
    fn gpu_bridge_owns_borrowed_packets_and_rejects_unsupported_or_invalid_state() {
        use super::super::{quad_material::QuadRenderContext, quad_projection::QuadProjection};
        use radiance::rendering::{SamplerDef, TextureStore};
        let projection = QuadProjection::perspective(90., 4, 4, 1., 2., 0).unwrap();
        let texture = TextureStore::get_or_update_straight("test::quad-submission-bridge", || {
            Some(image::RgbaImage::from_pixel(
                1,
                1,
                image::Rgba([120, 80, 40, 64]),
            ))
        });
        let context = |fog_enabled| QuadRenderContext {
            depth_test: true,
            fog_enabled,
            sampler: SamplerDef::DEFAULT,
        };
        let owned = {
            let quads = [QuadDraw {
                primitive_slot: 0,
                vertices: [
                    [-0.5, -0.5, -1.25],
                    [0.5, -0.5, -1.25],
                    [0.5, 0.5, -1.25],
                    [-0.5, 0.5, -1.25],
                ],
                uv_rect: [0., 0., 1., 1.],
                color: 0x80a040c0,
            }];
            let mut submission = QuadSubmission {
                material_slot: 3,
                transform: IDENTITY,
                quads: &quads,
            };
            assert!(
                !submission
                    .gpu_draw(&projection, texture.clone(), context(true))
                    .unwrap()
                    .material()
                    .params()
                    .fog_exempt
            );
            submission.material_slot = 4;
            assert!(matches!(
                submission.gpu_draw(&projection, texture.clone(), context(false)),
                Err(PlaybackError::InvalidParameters)
            ));
            submission.material_slot = 3;
            submission.transform[3][0] = f32::INFINITY;
            assert!(matches!(
                submission.gpu_draw(&projection, texture.clone(), context(false)),
                Err(PlaybackError::InvalidParameters)
            ));
            submission.transform = IDENTITY;
            submission.transform[0][2] = 2.;
            submission.transform[1][2] = 3.;
            submission.transform[2][2] = -4.;
            submission.transform[3][2] = -10.;
            let fogged = submission
                .gpu_draw(&projection, texture.clone(), context(true))
                .unwrap();
            assert_eq!(*fogged.eye_depth(), [-2., -3., 4., 10.]);
            submission.transform = IDENTITY;
            submission
                .gpu_draw(&projection, texture, context(false))
                .unwrap()
        };
        drop(owned);
    }

    fn stream(submission: &QuadSubmission<'_>) -> Vec<u32> {
        submission
            .vertex_buffer()
            .unwrap()
            .data()
            .chunks_exact(4)
            .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
            .collect()
    }

    #[test]
    fn triangle_expansion_keeps_native_winding_uv_corners_and_argb() {
        let quads = [QuadDraw {
            primitive_slot: 17,
            vertices: [[-1., 2., 3.], [4., 5., 6.], [7., 8., 9.], [10., 11., 12.]],
            uv_rect: [0.25, 0.5, 0.75, 1.],
            color: 0x1234abcd,
        }];
        let submission = QuadSubmission {
            material_slot: 3,
            transform: IDENTITY,
            quads: &quads,
        };
        let vertices: Vec<_> = submission.vertices().collect();
        assert_eq!(
            vertices
                .iter()
                .map(|vertex| vertex.position)
                .collect::<Vec<_>>(),
            [
                quads[0].vertices[0],
                quads[0].vertices[1],
                quads[0].vertices[3],
                quads[0].vertices[3],
                quads[0].vertices[1],
                quads[0].vertices[2]
            ]
        );
        assert_eq!(
            vertices.iter().map(|vertex| vertex.uv).collect::<Vec<_>>(),
            [
                [0.25, 0.5],
                [0.75, 0.5],
                [0.25, 1.],
                [0.25, 1.],
                [0.75, 0.5],
                [0.75, 1.]
            ]
        );
        assert!(vertices.iter().all(|vertex| vertex.argb == 0x1234abcd));
        let packed = submission.vertex_buffer().unwrap();
        assert_eq!(packed.count(), 6);
        assert_eq!(packed.tex_coord(0).unwrap().x, 0.25);
        assert_eq!(packed.tex_coord(0).unwrap().y, 0.5);
        assert_eq!(
            &packed.data()[..24],
            &[
                (-1f32).to_bits(),
                2f32.to_bits(),
                3f32.to_bits(),
                0x1234abcd,
                0.25f32.to_bits(),
                0.5f32.to_bits()
            ]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn vertex_storage_failure_returns_an_error_without_changing_quad_packets() {
        let quads = [QuadDraw {
            primitive_slot: 0,
            vertices: [[1., 2., 3.]; 4],
            uv_rect: [0., 0., 1., 1.],
            color: 0x1234abcd,
        }];
        let submission = QuadSubmission {
            material_slot: 0,
            transform: IDENTITY,
            quads: &quads,
        };
        assert!(matches!(
            submission.vertex_buffer_with(|bytes, _| bytes.try_reserve_exact(usize::MAX)),
            Err(PlaybackError::AllocationFailed)
        ));
        let retried = submission.vertex_buffer().unwrap();
        assert_eq!(retried.count(), 6);
        assert_eq!(
            retried.data().chunks_exact(24).next().unwrap(),
            [
                1f32.to_bits(),
                2f32.to_bits(),
                3f32.to_bits(),
                0x1234abcd,
                0f32.to_bits(),
                0f32.to_bits(),
            ]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>()
        );
    }

    #[test]
    #[ignore = "requires PAL3_QUAD_FAILURE_ORACLE"]
    fn original_dynamic_lock_failures_and_successful_vertex_writes_match() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_QUAD_FAILURE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["lock_cases"].as_array().unwrap() {
            let quads: Vec<_> = case["quads"]
                .as_array()
                .unwrap()
                .iter()
                .map(|quad| {
                    let value = |index: usize| f32::from_bits(quad[index].as_u64().unwrap() as u32);
                    QuadDraw {
                        primitive_slot: 0,
                        vertices: std::array::from_fn(|corner| {
                            std::array::from_fn(|axis| value(corner * 3 + axis))
                        }),
                        uv_rect: std::array::from_fn(|axis| value(12 + axis)),
                        color: quad[16].as_u64().unwrap() as u32,
                    }
                })
                .collect();
            let submission = QuadSubmission {
                material_slot: 0,
                transform: IDENTITY,
                quads: &quads,
            };
            let events = case["events"].as_array().unwrap();
            let hex = case["gpu_bytes"].as_str().unwrap();
            let bytes: Vec<_> = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            if events.iter().any(|event| event[0] == "draw") {
                let offset = events[0][1]["offset"].as_u64().unwrap() as usize;
                let packed = submission.vertex_buffer().unwrap();
                assert_eq!(&bytes[offset..offset + packed.data().len()], packed.data());
            } else {
                assert!(bytes.iter().all(|&byte| byte == 0xcc));
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_QUAD_MATERIAL_ORACLE"]
    fn original_dynamic_vertex_upload_bytes_match_all_native_packets() {
        let native: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_QUAD_MATERIAL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for (index, case) in native["wire"].as_array().unwrap().iter().enumerate() {
            let quads: Vec<_> = case["quads"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(slot, words)| {
                    let float = |i: usize| f32::from_bits(words[i].as_u64().unwrap() as u32);
                    QuadDraw {
                        primitive_slot: slot,
                        vertices: std::array::from_fn(|i| {
                            std::array::from_fn(|j| float(i * 3 + j))
                        }),
                        uv_rect: std::array::from_fn(|i| float(12 + i)),
                        color: words[16].as_u64().unwrap() as u32,
                    }
                })
                .collect();
            let submission = QuadSubmission {
                material_slot: 0,
                transform: IDENTITY,
                quads: &quads,
            };
            let vertices = stream(&submission);
            assert_eq!(vertices.len() as u64 / 6, case["requested"]);
            if case["fail"] == false {
                assert_eq!(
                    serde_json::json!(vertices),
                    case["vertices"],
                    "native upload {index}"
                );
            }
        }
    }

    #[cfg(not(vita))]
    mod batches {
        use super::*;
        use crate::openpal3::combat::{
            camera::CameraPose,
            quad_geometry::QuadTemplate,
            quad_material::{QuadRenderContext, QuadTextureResource},
            quad_primitives::QuadPrimitives,
            quad_projection::QuadProjection,
        };
        use fileformats::pal3::effect::{EffectCatalog, EffectKind, EffectTemplate};
        use radiance::{
            rendering::{BlendMode, ClipSpaceQuadDraw, DepthMode, MipmapMode},
            scene::Camera,
        };
        use std::{io, rc::Rc, sync::Arc};

        #[derive(Default)]
        struct Sink {
            reject: bool,
            batches: Vec<Vec<ClipSpaceQuadDraw>>,
        }

        impl radiance::rendering::RenderingEngine for Sink {
            fn submit_quads(
                &mut self,
                draws: Vec<ClipSpaceQuadDraw>,
            ) -> Result<(), Vec<ClipSpaceQuadDraw>> {
                if self.reject {
                    Err(draws)
                } else {
                    self.batches.push(draws);
                    Ok(())
                }
            }

            fn begin_frame(&mut self) {}
            fn end_frame(&mut self) {}
            fn render(
                &mut self,
                _: Option<crosscom::ComRc<radiance::comdef::IScene>>,
                _: radiance::scene::Viewport,
                _: radiance::imgui::ImguiFrame,
            ) {
                unreachable!()
            }
            fn view_extent(&self) -> (u32, u32) {
                unreachable!()
            }
            fn component_factory(&self) -> Rc<dyn radiance::rendering::ComponentFactory> {
                unreachable!()
            }
            fn render_scene_to_target(
                &mut self,
                _: crosscom::ComRc<radiance::comdef::IScene>,
                _: &mut dyn radiance::rendering::RenderTarget,
            ) {
                unreachable!()
            }
        }

        fn context() -> QuadRenderContext {
            QuadRenderContext::frame_baseline(MipmapMode::Disabled)
        }

        fn resource(name: &str) -> QuadTextureResource {
            QuadTextureResource::load_with(name, |path| {
                if path.ends_with(".dds") {
                    return Err(io::ErrorKind::NotFound.into());
                }
                let mut bytes = vec![0; 18];
                bytes[2] = 2;
                bytes[12] = 1;
                bytes[14] = 1;
                bytes[16] = 32;
                bytes.extend([10, 20, 30, 128]);
                Ok(bytes)
            })
            .unwrap()
        }

        fn object(name: &str, origin: [f32; 3], flags: u32) -> QuadPrimitives {
            let mut properties = [0; 28];
            properties[..3].copy_from_slice(&[1, 1, 1]);
            properties[8] = 2f32.to_bits();
            properties[9] = 0x80706050;
            properties[10] = 2;
            properties[11] = flags;
            let template = QuadTemplate::from_template(&EffectTemplate {
                id: 1,
                kind: EffectKind::Quad,
                name: String::new(),
                audio_prefix: None,
                resource_name: Some(name.into()),
                properties,
            })
            .unwrap();
            let mut pool = QuadPrimitives::new(Rc::new(template), origin).unwrap();
            pool.spawn().unwrap();
            pool
        }

        #[test]
        fn ordered_batches_own_resources_and_survive_backend_rejection_without_resorting() {
            let a = resource("test\\quad-batch\\a.tga");
            let b = resource("test\\quad-batch\\b.tga");
            let a_texture = Arc::downgrade(&a.texture);
            let b_texture = Arc::downgrade(&b.texture);
            let mut first = object(&a.authored_name, [10., 20., -30.], 0);
            first.spawn().unwrap();
            let mut billboard = object(&b.authored_name, [50., 60., -100.], 0x01010100);
            billboard.spawn().unwrap();
            let mut last = object(&a.authored_name, [-5., 10., -200.], 0);
            let mut empty = object(&a.authored_name, [0.; 3], 0);
            empty.clear();
            let mut camera = Camera::new();
            CameraPose {
                values: [5., 7., 9., 0., 0., 0.],
            }
            .apply(&mut camera)
            .unwrap();
            let projection = QuadProjection::perspective(50., 800, 600, 50., 6000., 0).unwrap();
            let batch = QuadRenderBatch::prepare(
                [
                    (&mut first, &a),
                    (&mut empty, &a),
                    (&mut billboard, &b),
                    (&mut last, &a),
                ],
                &camera,
                &projection,
                context(),
            )
            .unwrap();
            drop((first, billboard, last, empty, a, b, camera, projection));
            let mut sink = Sink {
                reject: true,
                ..Sink::default()
            };
            let batch = match batch.submit(&mut sink) {
                Err(batch) => batch,
                Ok(()) => panic!("unsupported renderer accepted a batch"),
            };
            assert!(sink.batches.is_empty());
            sink.reject = false;
            assert!(batch.submit(&mut sink).is_ok());
            assert_eq!(sink.batches.len(), 1);
            let draws = &sink.batches[0];
            assert_eq!(
                draws
                    .iter()
                    .map(|draw| draw.vertices().count())
                    .collect::<Vec<_>>(),
                [6, 6, 12, 6]
            );
            for (index, draw) in draws.iter().enumerate() {
                let material = draw.material();
                let billboard = index == 2;
                assert!(Arc::ptr_eq(
                    &material.textures()[0],
                    &if billboard {
                        b_texture.upgrade()
                    } else {
                        a_texture.upgrade()
                    }
                    .unwrap()
                ));
                assert_eq!(material.samplers(), &[context().sampler]);
                assert_eq!(
                    material.blend(),
                    if billboard {
                        BlendMode::Additive
                    } else {
                        BlendMode::AlphaBlend
                    }
                );
                assert_eq!(
                    material.depth(),
                    if billboard {
                        DepthMode::Disabled
                    } else {
                        DepthMode::TestOnly
                    }
                );
                material.textures()[0].with_image(|image| {
                    assert_eq!(image.unwrap().as_raw(), &[59, 39, 19, 128]);
                });
                assert_eq!(
                    &draw.vertices().data()[..16],
                    &if billboard {
                        [
                            43f32.to_bits(),
                            51f32.to_bits(),
                            (-109f32).to_bits(),
                            0x80706050,
                        ]
                    } else {
                        [(-2f32).to_bits(), 0, 2f32.to_bits(), 0x80706050]
                    }
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>()
                );
                assert_eq!(draw.local_to_clip()[3][3], [39., 39., 0., 209.][index]);
            }
        }

        #[test]
        fn late_packet_failure_or_resource_mismatch_cannot_return_a_partial_batch() {
            let resource = resource("test\\quad-batch\\failure.tga");
            let mut first = object(&resource.authored_name, [10., 20., -100.], 0);
            let mut overflow = object(&resource.authored_name, [3e38, 0., -100.], 0);
            let mut camera = Camera::new();
            CameraPose { values: [0.; 6] }.apply(&mut camera).unwrap();
            let projection = QuadProjection::perspective(50., 800, 600, 50., 6000., 0).unwrap();
            assert!(matches!(
                QuadRenderBatch::prepare(
                    [(&mut first, &resource), (&mut overflow, &resource)],
                    &camera,
                    &projection,
                    context(),
                ),
                Err(PlaybackError::InvalidParameters)
            ));
            let mut mismatch = object("test\\quad-batch\\wrong.tga", [0.; 3], 0);
            assert!(matches!(
                QuadRenderBatch::prepare(
                    [(&mut first, &resource), (&mut mismatch, &resource)],
                    &camera,
                    &projection,
                    context(),
                ),
                Err(PlaybackError::InvalidParameters)
            ));
            let mut fog = context();
            fog.fog_enabled = true;
            assert!(
                QuadRenderBatch::prepare([(&mut first, &resource)], &camera, &projection, fog)
                    .is_ok()
            );
            assert!(
                QuadRenderBatch::prepare(
                    [(&mut first, &resource)],
                    &camera,
                    &projection,
                    context()
                )
                .is_ok()
            );
        }

        #[test]
        #[ignore = "requires PAL3_ASSET_PATH"]
        fn shipped_quad_resources_and_templates_prepare_complete_owned_batches() {
            use common::store_ext::StoreExt2;
            use std::collections::BTreeMap;

            let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
            let catalog = EffectCatalog::read(
                &vfs.read_to_end("/basedata/basedata/cbdata/flexeff.data")
                    .unwrap(),
            )
            .unwrap();
            let mut camera = Camera::new();
            CameraPose {
                values: [37.25, -18.5, 120.75, 0.73, 0.4, -0.3],
            }
            .apply(&mut camera)
            .unwrap();
            let projection = QuadProjection::perspective(50., 800, 600, 50., 6000., 0).unwrap();
            let mut resources = BTreeMap::new();
            let mut objects = Vec::new();
            let mut expected = Vec::new();
            for template in catalog
                .templates()
                .filter(|template| template.kind == EffectKind::Quad)
            {
                let template = Rc::new(QuadTemplate::from_template(template).unwrap());
                let name = template.texture_name.clone();
                if !resources.contains_key(&name) {
                    resources.insert(
                        name.clone(),
                        QuadTextureResource::load(&vfs, &name).unwrap(),
                    );
                }
                let mut pool = QuadPrimitives::new(template, [0.; 3]).unwrap();
                pool.spawn().unwrap();
                pool.advance_frames(0., 256).unwrap();
                pool.draw_from_camera(&camera, |draw| {
                    expected.push((
                        draw.vertex_buffer().unwrap().data().to_vec(),
                        projection.clip_transform(draw.transform).unwrap(),
                        name.clone(),
                    ));
                })
                .unwrap();
                objects.push((pool, name));
            }
            let batch = QuadRenderBatch::prepare(
                objects
                    .iter_mut()
                    .map(|(pool, name)| (pool, &resources[name])),
                &camera,
                &projection,
                context(),
            )
            .unwrap();
            assert!(!batch.draws.is_empty());
            assert_eq!(batch.draws.len(), expected.len());
            for (draw, (vertices, clip, name)) in batch.draws.iter().zip(&expected) {
                assert_eq!(draw.vertices().data(), vertices);
                assert_eq!(draw.local_to_clip(), clip);
                assert!(Arc::ptr_eq(
                    &draw.material().textures()[0],
                    &resources[name].texture
                ));
            }
            eprintln!(
                "Prepared {} shipped quad templates, {} unique resources and {} ordered packets",
                objects.len(),
                resources.len(),
                batch.draws.len()
            );
            drop((objects, resources, camera, projection));
            let mut sink = Sink::default();
            assert!(batch.submit(&mut sink).is_ok());
            assert_eq!(sink.batches.len(), 1);
            for draw in &sink.batches[0] {
                draw.material().textures()[0].with_image(|image| assert!(image.is_some()));
            }
        }
    }
}
