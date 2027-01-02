use std::{collections::HashMap, io::Read, path::Path};

#[cfg(feature = "pal4")]
use fileformats::binrw::BinRead;
use fileformats::rwbs::{anm::AnmAction, read_anm};
use mini_fs::{MiniFs, StoreExt};
#[cfg(feature = "pal4")]
use radiance::components::mesh::event::AnimationEvent;
use radiance::{
    components::mesh::skinned_mesh::AnimKeyFrame,
    math::{Quaternion, Vec3},
};
#[cfg(feature = "pal4")]
use std::io::Cursor;

pub fn load_anm<P: AsRef<Path>>(vfs: &MiniFs, path: P) -> anyhow::Result<Vec<Vec<AnimKeyFrame>>> {
    let mut data = vec![];
    let _ = vfs.open(&path)?.read_to_end(&mut data)?;

    let anm = read_anm(&data)?;
    if anm.len() > 0 {
        Ok(load_anm_action(&anm[0]))
    } else {
        Ok(vec![])
    }
}

#[cfg(feature = "pal4")]
pub fn load_amf<P: AsRef<Path>>(vfs: &MiniFs, path: P) -> anyhow::Result<Vec<AnimationEvent>> {
    use fileformats::pal4::amf::AmfFile;
    let mut data = vec![];
    let _ = vfs.open(&path)?.read_to_end(&mut data)?;

    let amf = AmfFile::read(&mut Cursor::new(data))?;
    Ok(amf
        .events()
        .iter()
        .map(|e| AnimationEvent::new(e.get_name(), e.get_tick()))
        .collect())
}

pub fn load_anm_action(action: &AnmAction) -> Vec<Vec<AnimKeyFrame>> {
    let mut frames = vec![];
    let mut bone_id_map = HashMap::new();
    let mut bone_id: i32 = -1;

    for i in 0..action.keyframes.len() {
        let current_bone_id = if action.keyframes[i].ts == 0.0 {
            frames.push(vec![]);
            bone_id += 1;
            bone_id
        } else {
            *bone_id_map
                .get(&(action.keyframes[i].pref_frame_off as usize))
                .unwrap_or(&0)
        };

        if action.kf_type == 1 {
            bone_id_map.insert(i * 36, current_bone_id);
        } else {
            bone_id_map.insert(i * 24, current_bone_id);
        }

        let bone_frame = &mut frames[current_bone_id as usize];
        bone_frame.push(AnimKeyFrame {
            rotation: Quaternion::new(
                action.keyframes[i].rot.x,
                action.keyframes[i].rot.y,
                action.keyframes[i].rot.z,
                action.keyframes[i].rot.w,
            ),
            position: Vec3::new(
                action.keyframes[i].pos.x,
                action.keyframes[i].pos.y,
                action.keyframes[i].pos.z,
            ),
            timestamp: action.keyframes[i].ts,
        })
    }

    frames
}

/// Validate key links before reconstructing tracks for an inspected asset.
pub fn try_load_anm_action(action: &AnmAction) -> anyhow::Result<Vec<Vec<AnimKeyFrame>>> {
    let stride = match action.kf_type {
        1 => 36,
        2 => 24,
        kind => anyhow::bail!("Unsupported animation keyframe type {kind}."),
    };
    for (index, key) in action.keyframes.iter().enumerate() {
        anyhow::ensure!(
            [
                key.ts, key.rot.x, key.rot.y, key.rot.z, key.rot.w, key.pos.x, key.pos.y, key.pos.z
            ]
            .into_iter()
            .all(f32::is_finite),
            "Animation keyframe {index} contains non-finite values."
        );
        if key.ts != 0. {
            let offset = key.pref_frame_off as usize;
            let previous = offset / stride;
            anyhow::ensure!(
                offset % stride == 0 && previous < index && action.keyframes[previous].ts < key.ts,
                "Animation keyframe {index} has an invalid predecessor."
            );
        }
    }
    let tracks = load_anm_action(action);
    anyhow::ensure!(
        tracks.iter().all(|track| track
            .windows(2)
            .all(|pair| pair[0].timestamp < pair[1].timestamp)),
        "Animation tracks contain keys out of order."
    );
    Ok(tracks)
}
