#![cfg(feature = "pal5")]

//! Replays the matched and crossed views from original PAL5 Shushan capture
//! `65da1cda` without the game, agent, or retail assets.

use std::collections::{BTreeSet, HashMap};

use anyhow::{Context, ensure};
use serde::Deserialize;
use shared::openpal5::alpha_queue::{AlphaQueue, LiveSortKey, SortKey};

#[derive(Deserialize)]
struct ReplayInput {
    scene: String,
    actors: Vec<SkinActor>,
    map_rigids: Vec<RigidRoot>,
    skin_packets: Vec<SkinPacket>,
    recovery: Option<RecoveryRigids>,
    map_sprites: Vec<MapSprite>,
    recovery_particles: Vec<RecoveryParticle>,
}

#[derive(Deserialize)]
struct SkinActor {
    kind: String,
    id: i32,
    clump_count: usize,
    sections: Vec<SkinSection>,
}

#[derive(Deserialize)]
struct SkinSection {
    source: SkinSource,
    transparent_draws: Vec<usize>,
}

#[derive(Deserialize, PartialEq)]
struct SkinSource {
    clump_instance: usize,
    atomic_index: usize,
    frame_index: u32,
    geometry_index: u32,
}

#[derive(Deserialize)]
struct SkinPacket {
    actor_id: i32,
    role_id: i32,
    flags: u32,
    lead_atomic: usize,
    point: [f32; 3],
    immediate_atomics: Vec<usize>,
    replay_atomics: Vec<usize>,
}

#[derive(Deserialize)]
struct RigidRoot {
    node_id: u32,
    record_index: usize,
    role_id: u32,
    loaded: bool,
    meshes: Vec<RigidMesh>,
}

#[derive(Deserialize)]
struct RigidMesh {
    clump_index: usize,
    atomic_index: usize,
    frame_index: u32,
    geometry_index: u32,
    authored_flags: u32,
    world_center: [f32; 3],
    transparent_draws: Vec<usize>,
}

#[derive(Deserialize)]
struct RecoveryRigids {
    eye: [f32; 3],
    arrivals: Vec<RecoveryRigid>,
}

#[derive(Deserialize)]
struct RecoveryRigid {
    flags: u32,
    world_center: [f32; 3],
    transparent_draws: Vec<usize>,
}

#[derive(Deserialize)]
struct MapSprite {
    particle_id: u32,
    node_id: u32,
    record_index: usize,
    attachment_index: usize,
    appends: Option<bool>,
    emitter: Option<Emitter>,
}

#[derive(Deserialize)]
struct Emitter {
    origin: [f32; 3],
    visible: bool,
    live_particles: usize,
    transparent_draws: Vec<usize>,
}

#[derive(Deserialize)]
struct RecoveryParticle {
    particle_id: u16,
    #[serde(flatten)]
    emitter: Emitter,
}

#[derive(Debug, Deserialize, PartialEq)]
struct ShushanMixedReplay {
    eye: [f32; 3],
    replay: Vec<usize>,
    surviving_arrivals: Vec<usize>,
    projected_main_transparent: Vec<usize>,
    unclaimed_main_transparent: Vec<usize>,
}

// Original PAL5 Shushan slot-27 capture, in native leading-lane arrival order.
// (node, map record, role, atomic, frame, geometry, flags)
const LEADING_RIGIDS: [(u32, usize, u32, usize, u32, u32, u32); 9] = [
    (65, 67, 11809, 0, 1, 0, 0x2501_0080),
    (69, 68, 11809, 0, 1, 0, 0x2501_0080),
    (67, 69, 11809, 0, 1, 0, 0x2501_0080),
    (68, 70, 11809, 0, 1, 0, 0x2501_0080),
    (70, 71, 11834, 0, 1, 0, 0x2501_0080),
    (1, 2, 3324, 4, 6, 4, 0x0600_0000),
    (1, 2, 3324, 5, 7, 5, 0x0600_0000),
    (1, 2, 3324, 6, 8, 6, 0x0600_0000),
    (43, 46, 10132, 0, 2, 0, 0x2401_0800),
];

const MAP_SPRITES: &[(u32, &[u32])] = &[
    (98, &[2832]),
    (48, &[2594, 2595]),
    (49, &[2595, 2594]),
    (50, &[2594, 2595]),
    (55, &[1400]),
    (57, &[1400]),
    (56, &[1400]),
    (58, &[1400]),
    (59, &[1400]),
    (60, &[1400]),
    (64, &[2182]),
    (71, &[2504, 2505]),
    (72, &[2504, 2505]),
    (73, &[2504, 2505]),
    (74, &[2504, 2505]),
    (75, &[2159]),
    (76, &[1400]),
    (77, &[1400]),
    (80, &[1400]),
    (78, &[2902]),
    (79, &[2902]),
    (81, &[2902]),
    (83, &[2901]),
    (82, &[2901]),
    (84, &[2901]),
    (85, &[2900]),
    (86, &[2900]),
    (88, &[2900]),
    (87, &[2900]),
    (89, &[2903]),
    (91, &[2903]),
    (90, &[2903]),
    (92, &[2903]),
    (93, &[2829, 2830]),
    (94, &[2829, 2830]),
    (95, &[2900]),
    (96, &[2900]),
    (97, &[2900]),
    (99, &[2832]),
];

fn skin_draws(input: &ReplayInput, packet: &SkinPacket, kind: &str) -> anyhow::Result<Vec<usize>> {
    let actor = input
        .actors
        .iter()
        .find(|actor| actor.id == packet.actor_id && actor.kind == kind)
        .context("missing skin actor")?;
    ensure!(actor.clump_count == 1, "unsupported skin clump roster");
    let mut atomics = HashMap::new();
    let mut draws = Vec::new();
    // NPC atomic 2 has two captured Vulkan sections but is one native atomic.
    let section_count = |ordinal| {
        if packet.role_id == 592 && ordinal == 2 {
            2
        } else {
            1
        }
    };
    for section in &actor.sections {
        let source = &section.source;
        let ordinal = source.atomic_index;
        let (first, count) = atomics.entry(ordinal).or_insert((source, 0));
        *count += 1;
        ensure!(
            source.clump_instance == 0 && *first == source && *count <= section_count(ordinal),
            "ambiguous skin atomic {ordinal}"
        );
        if let Some(rank) = packet.replay_atomics.iter().position(|&i| i == ordinal) {
            draws.extend(section.transparent_draws.iter().map(|&index| (rank, index)));
        } else {
            ensure!(
                packet.immediate_atomics.contains(&ordinal) || section.transparent_draws.is_empty(),
                "unknown skin draw phase for atomic {ordinal}"
            );
        }
    }
    ensure!(
        packet.replay_atomics.iter().all(|i| {
            atomics
                .get(i)
                .is_some_and(|(_, count)| *count == section_count(*i))
        }),
        "missing replay skin atomic or section"
    );
    draws.sort_unstable();
    Ok(draws.into_iter().map(|(_, index)| index).collect())
}

fn replay(input: &ReplayInput) -> anyhow::Result<ShushanMixedReplay> {
    ensure!(input.scene == "sn_shushan", "not a Shushan capture");
    let recovery = input
        .recovery
        .as_ref()
        .context("missing scoped SE 2259 rigid sources")?;
    let eye = recovery.eye;
    let mut queue = AlphaQueue::default();
    let mut draws = Vec::<Vec<usize>>::with_capacity(70);
    let mut submit = |key: Option<SortKey>, indices| -> anyhow::Result<()> {
        let arrival = draws.len();
        let initial = LiveSortKey::new(SortKey::new(0, 0.0));
        // The qualified fixture uses distinct atomic/lead keys; no append
        // carries a published key. Never reuse this assumption for another scene.
        if let Some(key) = key {
            ensure!(
                key.distance().is_finite(),
                "invalid key at arrival {arrival}"
            );
            queue.submit_sorted(&initial, key, arrival);
        } else {
            queue.append(&initial, arrival);
        }
        draws.push(indices);
        Ok(())
    };
    for (node, record, role, atomic, frame, geometry, flags) in LEADING_RIGIDS {
        let root = input
            .map_rigids
            .iter()
            .find(|r| r.loaded && (r.node_id, r.record_index, r.role_id) == (node, record, role))
            .with_context(|| format!("missing leading rigid node {node}"))?;
        let mut meshes = root.meshes.iter().filter(|m| {
            m.clump_index == 0
                && (
                    m.atomic_index,
                    m.frame_index,
                    m.geometry_index,
                    m.authored_flags,
                ) == (atomic, frame, geometry, flags)
        });
        let mesh = meshes
            .next()
            .with_context(|| format!("missing leading rigid node {node} atomic {atomic}"))?;
        ensure!(
            meshes.next().is_none(),
            "ambiguous rigid node {node} atomic {atomic}"
        );
        submit(
            Some(SortKey::from_point(flags, mesh.world_center, eye)),
            mesh.transparent_draws.clone(),
        )?;
    }
    ensure!(input.skin_packets.len() == 2, "missing scoped skin packets");
    let packets: [(_, _, _, _, &[usize], &[usize]); 2] = [
        ("npc", 201, 592, 0x1602_0000, &[3, 1], &[0, 2]),
        (
            "player",
            2,
            2,
            0x3200_0000,
            &[17, 14, 12, 10, 7, 5, 3, 2, 1, 0],
            &[4, 6, 8, 9, 11, 13, 15, 16, 25],
        ),
    ];
    for (packet, (kind, actor, role, flags, immediate, replay)) in
        input.skin_packets.iter().zip(packets)
    {
        ensure!(
            (
                packet.actor_id,
                packet.role_id,
                packet.flags,
                packet.lead_atomic
            ) == (actor, role, flags, 0)
                && packet.immediate_atomics == immediate
                && packet.replay_atomics == replay,
            "unexpected skin lead or callback roster for role {role}"
        );
        submit(
            Some(SortKey::from_point(flags, packet.point, eye)),
            skin_draws(input, packet, kind)?,
        )?;
    }
    ensure!(
        recovery.arrivals.len() == 7,
        "unexpected SE 2259 rigid count"
    );
    for arrival in &recovery.arrivals {
        submit(
            Some(SortKey::from_point(
                arrival.flags,
                arrival.world_center,
                eye,
            )),
            arrival.transparent_draws.clone(),
        )?;
    }
    let expected_map = MAP_SPRITES
        .iter()
        .flat_map(|&(node, ids)| ids.iter().map(move |&id| (node, id)));
    ensure!(
        input
            .map_sprites
            .iter()
            .map(|s| (s.node_id, s.particle_id))
            .eq(expected_map)
            && input.map_sprites.windows(2).all(|pair| {
                (pair[0].record_index, pair[0].attachment_index)
                    < (pair[1].record_index, pair[1].attachment_index)
            }),
        "unsupported map sprite roster or arrival order"
    );
    for source in &input.map_sprites {
        let id = source.particle_id;
        let emitter = source
            .emitter
            .as_ref()
            .filter(|e| {
                e.live_particles > 0 && e.visible && e.origin.into_iter().all(f32::is_finite)
            })
            .with_context(|| format!("missing live map node {} particle {id}", source.node_id))?;
        let append = matches!(id, 2832 | 2594 | 2595 | 2159 | 2901);
        ensure!(
            source.appends == Some(append),
            "unsupported selector for particle {id}"
        );
        submit(
            (!append).then(|| SortKey::from_point(0, emitter.origin, eye)),
            emitter.transparent_draws.clone(),
        )?;
    }
    ensure!(
        input
            .recovery_particles
            .iter()
            .map(|p| p.particle_id)
            .eq([2174, 2175, 2218, 2219]),
        "unsupported SE 2259 particle roster or arrival order"
    );
    for particle in &input.recovery_particles {
        let emitter = &particle.emitter;
        ensure!(
            emitter.visible
                && emitter.live_particles > 0
                && emitter.origin.into_iter().all(f32::is_finite),
            "missing live SE 2259 particle {}",
            particle.particle_id
        );
        submit(None, emitter.transparent_draws.clone())?;
    }
    ensure!(draws.len() == 70, "unsupported mixed producer count");
    let replay: Vec<_> = queue.drain().collect();
    let surviving_arrivals = replay
        .iter()
        .copied()
        .filter(|&i| !draws[i].is_empty())
        .collect();
    let projected_main_transparent: Vec<_> = replay
        .iter()
        .flat_map(|&i| draws[i].iter().copied())
        .collect();
    let claimed: BTreeSet<_> = projected_main_transparent.iter().copied().collect();
    ensure!(
        claimed.len() == projected_main_transparent.len(),
        "duplicate main draw ownership"
    );
    let unclaimed_main_transparent = claimed
        .first()
        .zip(claimed.last())
        .map_or_else(Vec::new, |(&lo, &hi)| {
            (lo..hi).filter(|i| !claimed.contains(i)).collect()
        });
    Ok(ShushanMixedReplay {
        eye,
        replay,
        surviving_arrivals,
        projected_main_transparent,
        unclaimed_main_transparent,
    })
}

#[derive(Deserialize)]
struct Fixture {
    input: ReplayInput,
    expected: ShushanMixedReplay,
}

#[test]
fn shushan_mixed_queue_matches_saved_camera_views() -> anyhow::Result<()> {
    for (view, json) in [
        ("matched", include_str!("fixtures/shushan/matched.json")),
        ("crossed", include_str!("fixtures/shushan/crossed.json")),
    ] {
        let fixture: Fixture = serde_json::from_str(json).with_context(|| view.to_owned())?;
        assert_eq!(
            replay(&fixture.input).with_context(|| view.to_owned())?,
            fixture.expected,
            "{view} camera"
        );
    }
    Ok(())
}

#[test]
fn shushan_mixed_queue_rejects_missing_live_source() -> anyhow::Result<()> {
    let mut fixture: Fixture = serde_json::from_str(include_str!("fixtures/shushan/matched.json"))?;
    fixture
        .input
        .map_sprites
        .iter_mut()
        .find(|source| (source.node_id, source.particle_id) == (64, 2182))
        .context("missing particle regression input")?
        .emitter = None;
    let error = replay(&fixture.input).unwrap_err();
    assert_eq!(error.to_string(), "missing live map node 64 particle 2182");
    Ok(())
}
