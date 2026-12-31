use anyhow::{Context, ensure};
use fileformats::{nod::Node, rwbs::clump::Clump};
use radiance::math::{BoundingSphere, Mat44, Transform, Vec3};

use super::alpha_queue::{SkinPacketPoint, rw_vector_length};
use crate::{
    compat::rw::math::{renderware_sqrt, transform_renderware_point},
    loaders::dff::frame_transform,
};

#[derive(Clone, Copy)]
pub(super) struct PlacedPropInputs {
    pub sphere: BoundingSphere,
    pub sort_point: SkinPacketPoint,
}

impl PlacedPropInputs {
    // The qualified cold lotus route has no skin lead at sphere construction.
    // The later packet write uses a different transform from this cached sphere.
    pub fn from_cold_clump(clump: &Clump, node: &Node) -> anyhow::Result<Self> {
        let mut roots = clump
            .frames
            .iter()
            .enumerate()
            .filter(|(_, f)| f.parent < 0);
        let (root_index, root) = roots.next().context("missing placed clump root")?;
        ensure!(roots.next().is_none(), "multiple placed clump roots");
        let authored_root = frame_transform(root);
        ensure!(
            (0..3).all(|i| (0..3).all(|j| authored_root[i][j] == f32::from(i == j))),
            "expected the traced translated identity root"
        );
        ensure!(
            node.position
                .into_iter()
                .chain(node.rotation)
                .all(f32::is_finite)
                && node.scale.into_iter().all(|v| v.is_finite() && v > 0.),
            "invalid placed clump transform"
        );
        let placed_root = placed_root(authored_root, node.position, node.scale, node.rotation);
        let sort_point = SkinPacketPoint::from_first_placement(
            [0, 1, 2].map(|i| -authored_root[i][3]),
            [0, 1, 2].map(|i| placed_root[i]),
        );

        let mut sphere = None;
        let mut chain = Vec::new();
        // A single cached clone reverses the fresh stream's intrusive list again.
        for atomic in clump.atomics.iter().take(256) {
            let geometry = clump
                .geometries
                .get(atomic.geometry as usize)
                .context("missing placed atomic geometry")?;
            let [morph] = geometry.morph_targets.as_slice() else {
                anyhow::bail!("placed atomic does not have one authored morph sphere");
            };
            let mut index = atomic.frame as usize;
            chain.clear();
            while index != root_index {
                ensure!(
                    chain.len() < clump.frames.len(),
                    "cyclic placed frame chain"
                );
                let frame = clump
                    .frames
                    .get(index)
                    .context("missing placed atomic frame")?;
                chain.push(frame);
                index = usize::try_from(frame.parent).context("invalid placed frame parent")?;
            }
            let ltm = chain.iter().rev().fold(placed_root, |parent, frame| {
                Mat44::multiplied(&parent, &frame_transform(frame))
            });
            let center = transform_renderware_point(
                &ltm,
                [
                    morph.bounding_sphere_x,
                    morph.bounding_sphere_y,
                    morph.bounding_sphere_z,
                ],
            );
            let max_basis_sq = (0..3)
                .map(|column| {
                    (0..3)
                        .map(|axis| f64::from(ltm[axis][column]).powi(2))
                        .sum::<f64>() as f32
                })
                .fold(0., f32::max);
            let radius = morph.radius * renderware_sqrt(max_basis_sq);
            ensure!(
                center.into_iter().all(f32::is_finite) && morph.radius >= 0. && radius.is_finite(),
                "invalid placed atomic sphere"
            );
            let current = BoundingSphere { center, radius };
            sphere = Some(sphere.map_or(current, |previous| merge_spheres(previous, current)));
        }
        let sphere = sphere.context("placed clump has no atomics")?;
        ensure!(
            sphere.radius.is_finite()
                && sphere.radius >= 1.
                && sphere.center.into_iter().all(f32::is_finite)
                && sort_point.translation().into_iter().all(f32::is_finite),
            "placed clump is outside the traced cold sphere path"
        );
        Ok(Self { sphere, sort_point })
    }
}

pub(super) fn placed_root(
    authored: Mat44,
    position: [f32; 3],
    scale: [f32; 3],
    rotation: [f32; 3],
) -> Mat44 {
    let mut transform = Transform::new();
    transform
        .set_matrix(authored)
        .scale_local(&scale.into())
        .rotate_axis_angle(&Vec3::UP, rotation[1].to_radians())
        .rotate_axis_angle(&Vec3::EAST, rotation[0].to_radians())
        .rotate_axis_angle(&Vec3::BACK, rotation[2].to_radians())
        .translate(&position.into());
    *transform.matrix()
}

fn merge_spheres(a: BoundingSphere, b: BoundingSphere) -> BoundingSphere {
    let delta = [0, 1, 2].map(|i| b.center[i] - a.center[i]);
    let distance = rw_vector_length(delta);
    if b.radius > a.radius && b.radius > distance + a.radius {
        b
    } else if (a.radius > b.radius && a.radius > distance + b.radius)
        || (distance < 0.1 && (a.radius - b.radius).abs() < 0.1)
    {
        a
    } else {
        let shift = (f64::from(b.radius + distance - a.radius) * 0.5 / f64::from(distance)) as f32;
        BoundingSphere {
            center: [0, 1, 2].map(|i| a.center[i] + delta[i] * shift),
            radius: (a.radius + distance + b.radius) * 0.5,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fileformats::rwbs::{
        ChunkHeader, ChunkType, FormatFlag, Vec3f,
        atomic::Atomic,
        frame::Frame,
        geometry::{Geometry, GeometryMorphTarget},
    };

    #[test]
    fn placed_prop_folds_cold_spheres_but_sorts_at_the_packet_origin() {
        let frame = |parent, x, z| Frame {
            right: Vec3f {
                x: 1.,
                y: 0.,
                z: 0.,
            },
            up: Vec3f {
                x: 0.,
                y: 1.,
                z: 0.,
            },
            at: Vec3f {
                x: 0.,
                y: 0.,
                z: 1.,
            },
            pos: Vec3f { x, y: 0., z },
            parent,
            matrix_flags: 0,
            extensions: vec![],
        };
        let geometry = |radius| Geometry {
            flags: FormatFlag(0),
            vertices_count: 0,
            prelit: None,
            texcoord_sets: vec![],
            triangles: vec![],
            materials: vec![],
            morph_targets: vec![GeometryMorphTarget {
                bounding_sphere_x: 0.,
                bounding_sphere_y: 0.,
                bounding_sphere_z: 0.,
                radius,
                vertices: None,
                normals: None,
            }],
            extensions: vec![],
        };
        let mut clump = Clump {
            header: ChunkHeader {
                ty: ChunkType::CLUMP,
                length: 0,
                build_number: 0,
                version: 0,
            },
            light_count: 0,
            camera_count: 0,
            camera_frames: vec![],
            frames: vec![frame(-1, 10., 0.), frame(0, 0., 4.)],
            geometries: vec![geometry(1.), geometry(2.)],
            atomics: (0..2)
                .map(|index| Atomic {
                    frame: index,
                    geometry: index,
                    unknown: 0,
                    unknown2: 0,
                    extensions: vec![],
                })
                .collect(),
            extensions: vec![],
        };
        let node = Node {
            name: "".into(),
            position: [100., 20., 30.],
            scale: [2.; 3],
            rotation: [0., 90., 0.],
            unknown_f32: [0.; 3],
            id: 330,
            asset_id: 3650,
            reflection_veto: 1,
            aabb: [0.; 6],
            unknown3: [0; 7],
        };
        let inputs = PlacedPropInputs::from_cold_clump(&clump, &node).unwrap();
        for (actual, expected) in inputs.sphere.center.into_iter().zip([105., 20., 20.]) {
            assert!((actual - expected).abs() < 0.0001);
        }
        assert!((inputs.sphere.radius - 7.).abs() < 0.0001);
        for (actual, expected) in inputs
            .sort_point
            .translation()
            .into_iter()
            .zip([100., 20., 40.])
        {
            assert!((actual - expected).abs() < 0.0001);
        }

        clump.frames[1].parent = 1;
        assert!(PlacedPropInputs::from_cold_clump(&clump, &node).is_err());
    }
}
