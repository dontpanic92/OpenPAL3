//! PAL5/PAL5Q-specific presentation helpers that pack into `radiance::scene::SceneLighting::custom_frame_params`.
//!
//! Slot mapping matches the std140 UBO layout expected by `yaobow/shared/shaders/openpal5/*.frag`:
//! - Slot 0 (`1024`): `pal5StaticGlossLift` — `[r, g, b, 1.0]` when active, `[0; 4]` otherwise
//! - Slot 1 (`1040`): `pal5SkinLighting` — `[mix, 1.0, 0.0, 0.0]` when active, `[0; 4]` otherwise
//! - Slot 2 (`1056`): `pal5PrelitAmbient` — `[r, g, b, 1.0]` when active, `[0; 4]` otherwise
//! - Slot 3 (`1072`): `pal5PrelitSun` — `[r, g, b, 0.0]` when active, `[0; 4]` otherwise
//! - Slot 4 (`1088`): `[gloss_specular, unshadowed_skin_ambient_scale, 0.0, unshadowed_override_enabled]`

use crosscom::ComRc;
use radiance::comdef::{IEntity, IEntityExt, IStaticMeshComponent};
use radiance::components::mesh::StaticMeshComponent;
use radiance::math::BoundingSphere;
use radiance::rendering::{
    ImmediatePacketMember, MainImmediateProbe, MainTransparentDraw, ReflectionImmediateProbe,
    ReflectionImmediateSectionsProbe, ReflectionPacketProbe, ReflectionSectionRaster,
    TransparentPacketMember, TransparentPacketNeighborProbe, TransparentPacketProbe,
};
use radiance::scene::{Camera, CoreEntity, CoreScene, Frustum, SceneLighting};
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
};

use super::alpha_queue::{AlphaQueue, LiveSortKey, MainAlphaStream, SortKey, rigid_sort_point};
use crate::loaders::dff::{Pal5ActorAdmissionSphere, Pal5SkinAtomicSource, Pal5SkinSectionSource};

/// Lighting overrides for PAL5 scenes without sun shadows (e.g. retail PAL5).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Pal5UnshadowedLighting {
    /// Specular intensity for static gloss materials (`MapInfo.ini` `Reflection`).
    pub gloss_specular: f32,
    /// Scale applied to skin material ambient.
    pub skin_ambient_scale: f32,
}

const SLOT_STATIC_GLOSS_LIFT: usize = 0;
const SLOT_SKIN_LIGHTING: usize = 1;
const SLOT_PRELIT_AMBIENT: usize = 2;
const SLOT_PRELIT_SUN: usize = 3;
const SLOT_GLOSS_AND_UNSHADOWED: usize = 4;

pub fn set_static_gloss_lift(lighting: &mut SceneLighting, lift: Option<[f32; 3]>) {
    lighting.custom_frame_params[SLOT_STATIC_GLOSS_LIFT] =
        lift.map_or([0.0; 4], |[r, g, b]| [r, g, b, 1.0]);
}

pub fn static_gloss_lift(lighting: &SceneLighting) -> Option<[f32; 3]> {
    let slot = lighting.custom_frame_params[SLOT_STATIC_GLOSS_LIFT];
    (slot[3] != 0.0).then_some([slot[0], slot[1], slot[2]])
}

pub fn set_skin_ambient_mix(lighting: &mut SceneLighting, mix: Option<f32>) {
    lighting.custom_frame_params[SLOT_SKIN_LIGHTING] = mix.map_or([0.0; 4], |m| [m, 1.0, 0.0, 0.0]);
}

pub fn skin_ambient_mix(lighting: &SceneLighting) -> Option<f32> {
    let slot = lighting.custom_frame_params[SLOT_SKIN_LIGHTING];
    (slot[1] != 0.0).then_some(slot[0])
}

pub fn set_prelit_colors(lighting: &mut SceneLighting, colors: Option<([f32; 3], [f32; 3])>) {
    let (ambient, sun) = colors.map_or(([0.0; 4], [0.0; 4]), |([ar, ag, ab], [sr, sg, sb])| {
        ([ar, ag, ab, 1.0], [sr, sg, sb, 0.0])
    });
    lighting.custom_frame_params[SLOT_PRELIT_AMBIENT] = ambient;
    lighting.custom_frame_params[SLOT_PRELIT_SUN] = sun;
}

pub fn prelit_colors(lighting: &SceneLighting) -> Option<([f32; 3], [f32; 3])> {
    let amb = lighting.custom_frame_params[SLOT_PRELIT_AMBIENT];
    let sun = lighting.custom_frame_params[SLOT_PRELIT_SUN];
    (amb[3] != 0.0).then_some(([amb[0], amb[1], amb[2]], [sun[0], sun[1], sun[2]]))
}

pub fn update_prelit_ambient(lighting: &mut SceneLighting, ambient: [f32; 3]) {
    if lighting.custom_frame_params[SLOT_PRELIT_AMBIENT][3] != 0.0 {
        lighting.custom_frame_params[SLOT_PRELIT_AMBIENT] =
            [ambient[0], ambient[1], ambient[2], 1.0];
    }
}

pub fn update_prelit_sun(lighting: &mut SceneLighting, sun: [f32; 3]) {
    if lighting.custom_frame_params[SLOT_PRELIT_AMBIENT][3] != 0.0 {
        lighting.custom_frame_params[SLOT_PRELIT_SUN] = [sun[0], sun[1], sun[2], 0.0];
    }
}

pub fn set_unshadowed_lighting(
    lighting: &mut SceneLighting,
    unshadowed: Option<Pal5UnshadowedLighting>,
) {
    lighting.custom_frame_params[SLOT_GLOSS_AND_UNSHADOWED] = unshadowed.map_or([0.0; 4], |u| {
        [u.gloss_specular, u.skin_ambient_scale, 0.0, 1.0]
    });
}

pub fn set_gloss_specular(lighting: &mut SceneLighting, specular: f32) {
    lighting.custom_frame_params[SLOT_GLOSS_AND_UNSHADOWED][0] = specular;
}

/// PAL5/PAL5Q [`ScenePreparer`] that owns harbor/planar water reflection policy
/// (sky extraction, `WaterReflectionScope` filtering, deferred blended-skin
/// classification, and harbor reflection camera settings) while delegating all
/// other view preparation to an inner preparer.
pub struct Pal5ScenePreparer {
    inner: std::rc::Rc<dyn radiance::rendering::ScenePreparer>,
    main_alpha_source: RefCell<Option<Rc<MainAlphaSource>>>,
    scan_free_exterior: bool,
    ordinary_field_npc_view: Cell<bool>,
    field_player_controller_eye: Cell<Option<[f32; 3]>>,
    prequel_player_mirror_enabled: bool,
    has_static_map_props: bool,
    half_size_planar_reflection: bool,
    reflect_before_shadows: bool,
    scoped_planar_reflection: bool,
    planar_skin_replay: bool,
    planar_refraction_snapshot: bool,
    shenjiang_replay_probe: bool,
    shenjiang_mirror_probe: bool,
    shenjiang_immediate_probe: bool,
    shenjiang_main_immediate_probe: bool,
    shushan_main_immediate_probe: bool,
    shushan_combined_immediate_probe: bool,
    harbor_hull_immediate_probe: bool,
    harbor_hull_probe_control: Option<std::ffi::OsString>,
    shushan_mixed_probe: Option<ShushanMixedKey>,
}

/// Supplies the complete producer stream for this view, or declines the whole
/// pass. Survivors label queue payloads; they must not drive producer arrival
/// order. The source must not retain its owning scene.
pub type MainAlphaSource = dyn Fn(&Camera, &[MainTransparentDraw<'_>]) -> Option<MainAlphaStream>;

struct AlphaReplayPlayer;
struct ShushanImmediateNpc;
struct ShushanMixedMarker([f32; 3]);

#[derive(Clone, Copy)]
enum ShushanMixedKey {
    Packet,
    ClosedPacket,
    Centroid,
}

const SHENJIANG_REPLAY: [usize; 9] = [4, 6, 8, 9, 11, 13, 15, 16, 25];
const SHENJIANG_IMMEDIATE: [usize; 10] = [17, 14, 12, 10, 7, 5, 3, 2, 1, 0];

fn shenjiang_probe_enabled() -> bool {
    std::env::var_os("YAOBOW_PAL5_SHENJIANG_REPLAY_PROBE").is_some_and(|v| v == "1")
}

fn shenjiang_mirror_probe_enabled() -> bool {
    std::env::var_os("YAOBOW_PAL5_SHENJIANG_MIRROR_PROBE").is_some_and(|v| v == "1")
}

fn shenjiang_immediate_probe_enabled() -> bool {
    std::env::var_os("YAOBOW_PAL5_SHENJIANG_IMMEDIATE_PROBE").is_some_and(|v| v == "1")
}

fn shenjiang_main_immediate_probe_enabled() -> bool {
    std::env::var_os("YAOBOW_PAL5_SHENJIANG_MAIN_IMMEDIATE_PROBE").is_some_and(|v| v == "1")
}

fn shushan_main_immediate_probe_enabled() -> bool {
    std::env::var_os("YAOBOW_PAL5_SHUSHAN_MAIN_IMMEDIATE_PROBE").is_some_and(|v| v == "1")
}

fn shushan_combined_immediate_probe_enabled() -> bool {
    std::env::var_os("YAOBOW_PAL5_SHUSHAN_COMBINED_IMMEDIATE_PROBE").is_some_and(|v| v == "1")
}

fn shushan_mixed_probe() -> Option<ShushanMixedKey> {
    let mode = std::env::var_os("YAOBOW_PAL5_SHUSHAN_MIXED_PROBE")?;
    if mode == "packet" {
        Some(ShushanMixedKey::Packet)
    } else if mode == "closed-packet" {
        Some(ShushanMixedKey::ClosedPacket)
    } else if mode == "centroid" {
        Some(ShushanMixedKey::Centroid)
    } else {
        None
    }
}

/// Mark the traced player clump before attachments are mounted.
pub fn mark_alpha_replay_player(player: &ComRc<IEntity>) {
    if (!shenjiang_probe_enabled()
        && !shenjiang_mirror_probe_enabled()
        && !shenjiang_immediate_probe_enabled()
        && !shenjiang_main_immediate_probe_enabled()
        && !shushan_main_immediate_probe_enabled()
        && !shushan_combined_immediate_probe_enabled()
        && shushan_mixed_probe().is_none())
        || !player
            .name()
            .eq_ignore_ascii_case("/Model/NpcP5/tangyoyo/tangyurou.dff")
    {
        return;
    }
    mark_immediate_clump(player, 27, AlphaReplayPlayer);
}

pub fn mark_shushan_immediate_npc(npc: &ComRc<IEntity>) {
    if shushan_combined_immediate_probe_enabled()
        && npc
            .name()
            .eq_ignore_ascii_case("/Model/NpcP5/shushan/092.dff")
    {
        mark_immediate_clump(npc, 5, ShushanImmediateNpc);
    }
}

struct FieldNpcBody {
    sphere: Rc<Pal5ActorAdmissionSphere>,
    zero_argument_exception: bool,
}

struct FieldPlayerBody {
    translated_root: bool,
}

struct PlacedPropReflectionVeto;

pub(super) fn register_placed_prop_reflection(model: &ComRc<IEntity>, veto: u32) {
    if veto != 0 {
        let marker = Rc::new(PlacedPropReflectionVeto);
        // This is the freshly loaded model tree, before mounting separate models or effects.
        let mut pending = vec![model.clone()];
        while let Some(node) = pending.pop() {
            pending.extend(node.children());
            node.inner::<CoreEntity>()
                .set_user_data(Some(marker.clone()));
        }
    }
}

fn placed_prop_reflection_admits(entity: &CoreEntity) -> bool {
    entity.user_data::<PlacedPropReflectionVeto>().is_none()
}

pub(super) fn register_placed_prop_inputs(
    model: &ComRc<IEntity>,
    inputs: super::placed_prop::PlacedPropInputs,
    partition: Option<(Rc<OnceCell<Vec<BoundingSphere>>>, usize)>,
) {
    log::trace!(
        "PAL5 placed prop '{}': cached sphere {:?}, packet sort point {:?}",
        model.name(),
        inputs.sphere,
        inputs.sort_point.translation()
    );
    model
        .inner::<CoreEntity>()
        .set_user_data(Some(Rc::new(inputs)));
    if let Some((tree, partition)) = partition {
        mark_owned_skin_clump(
            model,
            None,
            PlacedPropMain {
                tree,
                partition,
                inputs,
                placement_version: model.transform().borrow().version(),
            },
        );
    }
}

struct PlacedPropMain {
    tree: Rc<OnceCell<Vec<BoundingSphere>>>,
    partition: usize,
    inputs: super::placed_prop::PlacedPropInputs,
    placement_version: u64,
}

impl PlacedPropMain {
    fn for_draw(draw: &ComRc<IEntity>) -> Option<Rc<Self>> {
        let entity = draw.inner::<CoreEntity>();
        let route = entity.user_data::<Self>()?;
        route.tree.get()?;
        let source = entity.user_data::<Pal5SkinAtomicSource>()?;
        let placement = source.clump.placement.as_ref()?;
        let container = placement.container.upgrade()?;
        (container.try_borrow().ok()?.version() == route.placement_version).then_some(route)
    }

    fn admits(&self, frustum: &Frustum) -> Option<bool> {
        let nodes = self.tree.get()?;
        Some(
            super::prop_tree::path_admits(nodes, self.partition, frustum)
                && super::prop_tree::sphere_admits(self.inputs.sphere, frustum),
        )
    }
}

fn scan_free_exterior(game: crate::GameType, name: Option<&str>) -> bool {
    matches!(
        (game, name),
        (crate::GameType::PAL5, Some("shenjiangmijing4"))
            | (
                crate::GameType::PAL5Q,
                Some("mingzhou" | "shushan" | "shenjiangmijing3" | "shenjiangmijingxin")
            )
    )
}

pub fn register_pal5_field_player_body(player: &ComRc<IEntity>, game: crate::GameType) {
    mark_owned_skin_clump(
        player,
        None,
        FieldPlayerBody {
            translated_root: game == crate::GameType::PAL5Q,
        },
    );
}

fn field_player_packet_point(draw: &ComRc<IEntity>) -> Option<[f32; 3]> {
    let body = draw.inner::<CoreEntity>().user_data::<FieldPlayerBody>()?;
    if body.translated_root {
        Pal5SkinAtomicSource::live_field_player_point(draw)
    } else {
        Pal5SkinAtomicSource::live_packet_point(draw)
    }
}

fn field_player_body_admission(draw: &ComRc<IEntity>, eye: [f32; 3]) -> Option<bool> {
    let [x, y, z] = field_player_packet_point(draw)?;
    let [dx, dy, dz] = [x - eye[0], y + 30. - eye[1], z - eye[2]];
    let distance_sq = dx * dx + dy * dy + dz * dz;
    // Outside the near-camera veto range, neither controller mode needs a frustum test.
    (distance_sq.is_finite() && distance_sq >= 400.).then_some(true)
}

/// Register original skinned draws of a freshly loaded field NPC model.
pub fn register_field_npc_body(npc: &ComRc<IEntity>, game: crate::GameType, model_id: i32) {
    let Some(sphere) = npc
        .inner::<CoreEntity>()
        .user_data::<Pal5ActorAdmissionSphere>()
    else {
        return;
    };
    let zero_argument_exception =
        game == crate::GameType::PAL5Q && matches!(model_id, 1288 | 12181..=12183);
    mark_owned_skin_clump(
        npc,
        None,
        FieldNpcBody {
            sphere,
            zero_argument_exception,
        },
    );
}

#[cfg(test)]
fn field_npc_body_world_sphere(draw: &ComRc<IEntity>) -> Option<BoundingSphere> {
    let body = draw.inner::<CoreEntity>().user_data::<FieldNpcBody>()?;
    body.world_sphere(draw)
}

impl FieldNpcBody {
    fn world_sphere(&self, draw: &ComRc<IEntity>) -> Option<BoundingSphere> {
        let Pal5ActorAdmissionSphere(local) = *self.sphere;
        let origin = Pal5SkinAtomicSource::live_packet_point(draw)?;
        let center = std::array::from_fn(|i| origin[i] + local.center[i]);
        center
            .into_iter()
            .all(f32::is_finite)
            .then_some(BoundingSphere {
                center,
                radius: local.radius,
            })
    }
}

fn field_npc_ordinary_color_admits(draw: &ComRc<IEntity>, frustum: &Frustum) -> bool {
    field_npc_sphere_admission(draw, frustum).unwrap_or(true)
}

fn field_npc_sphere_admission(draw: &ComRc<IEntity>, frustum: &Frustum) -> Option<bool> {
    let sphere = draw
        .inner::<CoreEntity>()
        .user_data::<FieldNpcBody>()
        .filter(|body| !body.zero_argument_exception)
        .and_then(|body| body.world_sphere(draw))?;
    // Radiance planes point inward. Retail rejects strictly outside the
    // sphere; tangency survives. The independent water clip is not a sphere plane.
    Some(super::prop_tree::sphere_admits(sphere, frustum))
}

fn mark_immediate_clump<T: 'static>(actor: &ComRc<IEntity>, atomics: usize, marker: T) {
    mark_owned_skin_clump(actor, Some(atomics), marker);
}

fn mark_owned_skin_clump<T: 'static>(actor: &ComRc<IEntity>, atomics: Option<usize>, marker: T) {
    let container = actor.transform();
    let marker = std::rc::Rc::new(marker);
    let mut pending = actor.children();
    while let Some(node) = pending.pop() {
        pending.extend(node.children());
        let entity = node.inner::<CoreEntity>();
        if entity
            .user_data::<Pal5SkinAtomicSource>()
            .is_some_and(|source| {
                source.clump.clump_index == 0
                    && atomics.is_none_or(|count| source.clump.atomics.len() == count)
                    && source.clump.placement.as_ref().is_some_and(|placement| {
                        placement.container.as_ptr() == std::rc::Rc::as_ptr(&container)
                    })
            })
        {
            entity.set_user_data(Some(marker.clone()));
        }
    }
}

pub(super) fn mark_shushan_mixed_marker(model: &ComRc<IEntity>) {
    if shushan_mixed_probe().is_some() {
        let mut tagged = false;
        let mut pending = vec![model.clone()];
        while let Some(node) = pending.pop() {
            pending.extend(node.children());
            let Some(mesh) = node.get_component(IStaticMeshComponent::uuid()) else {
                continue;
            };
            let Some(sphere) = mesh.inner::<StaticMeshComponent>().model_sphere() else {
                continue;
            };
            if !sphere.center.into_iter().all(f32::is_finite) {
                continue;
            }
            node.inner::<CoreEntity>()
                .set_user_data(Some(std::rc::Rc::new(ShushanMixedMarker(sphere.center))));
            tagged = true;
        }
        if !tagged {
            log::warn!("PAL5 Shushan mixed queue probe: marker has no valid rigid mesh sphere");
        }
    }
}

fn shenjiang_replay_member(
    entity: &ComRc<IEntity>,
    camera: &Camera,
) -> Option<TransparentPacketMember> {
    shenjiang_replay_member_for_view(entity, camera, None)
}

fn shenjiang_mirror_member(
    entity: &ComRc<IEntity>,
    camera: &Camera,
    water_y: Option<f32>,
) -> Option<TransparentPacketMember> {
    water_y.is_none_or(|y| y == 1.0).then_some(())?;
    shenjiang_replay_member_for_view(entity, camera, water_y)
}

fn shenjiang_replay_member_for_view(
    entity: &ComRc<IEntity>,
    camera: &Camera,
    mirror_y: Option<f32>,
) -> Option<TransparentPacketMember> {
    let (packet, atomic, point, eye) = shenjiang_packet_fixture(entity, camera)?;
    let distance = SortKey::from_point(
        0,
        point,
        mirror_y.map_or(eye, |y| [eye[0], 2.0 * y - eye[1], eye[2]]),
    )
    .distance();
    role2_replay_member(packet, atomic, distance)
}

fn role2_replay_member(
    packet: usize,
    atomic: usize,
    distance: f32,
) -> Option<TransparentPacketMember> {
    let rank = SHENJIANG_REPLAY.iter().position(|&i| i == atomic)?;
    Some(TransparentPacketMember {
        packet,
        count: SHENJIANG_REPLAY.len(),
        rank,
        distance,
        untested_alpha_head: matches!(atomic, 6 | 8 | 13),
    })
}

fn shenjiang_immediate_member(
    entity: &ComRc<IEntity>,
    camera: &Camera,
    water_y: Option<f32>,
) -> Option<ImmediatePacketMember> {
    water_y.is_none_or(|y| y == 1.0).then_some(())?;
    shenjiang_main_immediate_member(entity, camera)
}

fn shenjiang_main_immediate_member(
    entity: &ComRc<IEntity>,
    camera: &Camera,
) -> Option<ImmediatePacketMember> {
    let (packet, atomic, _, _) = shenjiang_packet_fixture(entity, camera)?;
    role2_immediate_member(packet, atomic)
}

fn role2_immediate_member(packet: usize, atomic: usize) -> Option<ImmediatePacketMember> {
    Some(ImmediatePacketMember {
        packet,
        count: SHENJIANG_IMMEDIATE.len(),
        rank: SHENJIANG_IMMEDIATE.iter().position(|&i| i == atomic)?,
        alpha_ref: (!matches!(atomic, 1 | 2 | 5 | 14)).then_some(200),
        opaque_source: false,
    })
}

fn harbor_hull_immediate_section(
    entity: &ComRc<IEntity>,
    camera: &Camera,
    water_y: Option<f32>,
) -> Option<ImmediatePacketMember> {
    let eye = camera.transform().position();
    if water_y.is_some_and(|y| y != 10.0)
        || !near([eye.x, eye.y, eye.z], [7754.7124, 258.57623, 2848.5762])
    {
        return None;
    }
    let entity = entity.inner::<CoreEntity>();
    let source = entity.user_data::<Pal5SkinAtomicSource>()?;
    let section = usize::from(entity.user_data::<Pal5SkinSectionSource>()?.0);
    let placement = source.clump.placement.as_ref()?;
    let point = placement.container.upgrade()?.borrow().position();
    if source.clump.clump_index != 0
        || source.clump.atomics.len() != 8
        || source.atomic_index as u32 != source.geometry_index
        || !near([point.x, point.y, point.z], [7180.0, -40.0, 4245.0])
    {
        return None;
    }
    let (first_rank, sections) = match source.atomic_index {
        1 => (0, 67),
        0 => (67, 5),
        _ => return None,
    };
    if section >= sections {
        return None;
    }
    Some(ImmediatePacketMember {
        packet: std::rc::Rc::as_ptr(&source.clump) as usize,
        count: 72,
        rank: first_rank + section,
        alpha_ref: None,
        opaque_source: false,
    })
}

type ShenjiangPacketFixture = (usize, usize, [f32; 3], [f32; 3]);

fn shenjiang_packet_fixture(
    entity: &ComRc<IEntity>,
    camera: &Camera,
) -> Option<ShenjiangPacketFixture> {
    let fixture @ (_, _, point, eye) = player_packet_fixture(entity, camera)?;
    if !near(point, [2218.5393, 0.14829, 4487.0225])
        || !near(eye, [2406.0056, 114.18489, 4577.5234])
    {
        return None;
    }
    Some(fixture)
}

fn near(point: [f32; 3], expected: [f32; 3]) -> bool {
    point
        .into_iter()
        .zip(expected)
        .all(|(a, b)| (a - b).abs() < 0.1)
}

fn player_packet_fixture(
    entity: &ComRc<IEntity>,
    camera: &Camera,
) -> Option<ShenjiangPacketFixture> {
    let entity = entity.inner::<CoreEntity>();
    let marker = entity.user_data::<AlphaReplayPlayer>()?;
    let source = entity.user_data::<Pal5SkinAtomicSource>()?;
    let placement = source.clump.placement.as_ref()?;
    let root = placement.root.as_ref()?;
    // The attributed control has zero saved/current root translation and a
    // top-level actor. Do not extrapolate its point to mounted or moved roots.
    let current_root = root.current_local.upgrade()?;
    let current_root = current_root.borrow();
    if (0..3)
        .any(|axis| root.authored_local[axis][3] != 0.0 || current_root.matrix()[axis][3] != 0.0)
    {
        return None;
    }
    let container = placement.container.upgrade()?;
    let point = container.borrow().position();
    let point = [point.x, point.y, point.z];
    let eye = camera.transform().matrix();
    let eye = [eye[0][3], eye[1][3], eye[2][3]];
    Some((
        std::rc::Rc::as_ptr(&marker) as usize,
        source.atomic_index,
        point,
        eye,
    ))
}

fn shushan_packet_member(
    entity: &ComRc<IEntity>,
    camera: &Camera,
) -> Option<TransparentPacketMember> {
    let (packet, atomic, point, eye) = shushan_packet_fixture(entity, camera)?;
    let distance = SortKey::from_point(0, point, eye).distance();
    role2_replay_member(packet, atomic, distance)
}

fn shushan_main_immediate_member(
    entity: &ComRc<IEntity>,
    camera: &Camera,
) -> Option<ImmediatePacketMember> {
    let (packet, atomic, _, _) = shushan_packet_fixture(entity, camera)?;
    role2_immediate_member(packet, atomic)
}

fn shushan_combined_immediate_member(
    entity: &ComRc<IEntity>,
    camera: &Camera,
) -> Option<ImmediatePacketMember> {
    const NPC_COUNT: usize = 2;
    const COUNT: usize = NPC_COUNT + SHENJIANG_IMMEDIATE.len();
    if let Some(player) = shushan_main_immediate_member(entity, camera) {
        // Rank uniqueness is checked across both actors before either is moved.
        return Some(ImmediatePacketMember {
            packet: 0,
            count: COUNT,
            rank: NPC_COUNT + player.rank,
            ..player
        });
    }
    let core = entity.inner::<CoreEntity>();
    core.user_data::<ShushanImmediateNpc>()?;
    let source = core.user_data::<Pal5SkinAtomicSource>()?;
    let placement = source.clump.placement.as_ref()?.container.upgrade()?;
    let point = placement.borrow().position();
    let eye = camera.transform().position();
    if !near([point.x, point.y, point.z], [4531.0, 5.2089844, 2492.0])
        || !near([eye.x, eye.y, eye.z], [4403.0, 86.0, 2654.0])
    {
        return None;
    }
    let (rank, alpha_ref, opaque_source) = match source.atomic_index {
        3 => (0, None, true),
        1 => (1, Some(200), false),
        _ => return None,
    };
    Some(ImmediatePacketMember {
        packet: 0,
        count: COUNT,
        rank,
        alpha_ref,
        opaque_source,
    })
}

fn shushan_packet_fixture(
    entity: &ComRc<IEntity>,
    camera: &Camera,
) -> Option<ShenjiangPacketFixture> {
    let fixture @ (_, _, point, eye) = player_packet_fixture(entity, camera)?;
    if !near(point, [4527.2524, 0.0, 2541.656]) || !near(eye, [4403.0, 86.0, 2654.0]) {
        return None;
    }
    Some(fixture)
}

fn shushan_marker_distance(entity: &ComRc<IEntity>, camera: &Camera) -> Option<f32> {
    let marker = entity
        .inner::<CoreEntity>()
        .user_data::<ShushanMixedMarker>()?;
    let transform = entity.world_transform();
    let mat = transform.matrix();
    let columns = std::array::from_fn(|i| [mat[0][i], mat[1][i], mat[2][i]]);
    let point = rigid_sort_point(marker.0, columns);
    let eye = camera.transform().position();
    Some(SortKey::from_point(0, point, [eye.x, eye.y, eye.z]).distance())
}

fn shushan_packet_precedes_marker(packet_distance: f32, neighbor_distance: f32) -> bool {
    #[derive(PartialEq)]
    enum Producer {
        Rigid,
        Skin,
    }

    let rigid_key = SortKey::new(0, neighbor_distance);
    let packet_key = SortKey::new(0, packet_distance);
    let mut queue = AlphaQueue::default();
    // The attributed rigid marker arrived before the admitted skin packet.
    queue.submit_sorted(&LiveSortKey::new(rigid_key), rigid_key, Producer::Rigid);
    queue.submit_sorted(&LiveSortKey::new(packet_key), packet_key, Producer::Skin);
    queue.drain().next() == Some(Producer::Skin)
}

// Only the map loader assigns this tag; install records whether any were assigned.
pub(super) const STATIC_MAP_PROP_TAG: &str = "pal5.static_map_prop";

impl Pal5ScenePreparer {
    /// Wrap the current preparer with PAL5 reflection and static prop policy.
    pub(super) fn install(
        scene: &crosscom::ComRc<radiance::comdef::IScene>,
        has_static_map_props: bool,
        game: crate::GameType,
        exterior_name: Option<&str>,
    ) {
        let core = scene.inner::<CoreScene>();
        let inner = core.scene_preparer();
        let preparer = Rc::new(Self {
            inner,
            main_alpha_source: RefCell::new(None),
            scan_free_exterior: scan_free_exterior(game, exterior_name),
            ordinary_field_npc_view: Cell::new(false),
            field_player_controller_eye: Cell::new(None),
            prequel_player_mirror_enabled: game == crate::GameType::PAL5Q,
            has_static_map_props,
            half_size_planar_reflection: game == crate::GameType::PAL5
                && std::env::var_os("YAOBOW_PAL5_HALF_REFLECTION").is_some_and(|v| v == "1"),
            reflect_before_shadows: game == crate::GameType::PAL5
                && std::env::var_os("YAOBOW_PAL5_REFLECT_BEFORE_SHADOWS").is_some_and(|v| v == "1"),
            scoped_planar_reflection: game == crate::GameType::PAL5
                && std::env::var_os("YAOBOW_PAL5_REFLECTION_SCOPE").is_some_and(|v| v == "1"),
            planar_skin_replay: game == crate::GameType::PAL5
                && std::env::var_os("YAOBOW_PAL5_PLANAR_SKIN_REPLAY").is_some_and(|v| v == "1"),
            planar_refraction_snapshot: game == crate::GameType::PAL5
                && std::env::var_os("YAOBOW_PAL5_REFRACTION_SNAPSHOT").is_some_and(|v| v == "1"),
            shenjiang_replay_probe: game == crate::GameType::PAL5
                && exterior_name == Some("shenjiangmijing4")
                && shenjiang_probe_enabled(),
            shenjiang_mirror_probe: game == crate::GameType::PAL5
                && exterior_name == Some("shenjiangmijing4")
                && shenjiang_mirror_probe_enabled(),
            shenjiang_immediate_probe: game == crate::GameType::PAL5
                && exterior_name == Some("shenjiangmijing4")
                && shenjiang_immediate_probe_enabled(),
            shenjiang_main_immediate_probe: game == crate::GameType::PAL5
                && exterior_name == Some("shenjiangmijing4")
                && shenjiang_main_immediate_probe_enabled(),
            shushan_main_immediate_probe: game == crate::GameType::PAL5
                && exterior_name == Some("sn_shushan")
                && shushan_main_immediate_probe_enabled(),
            shushan_combined_immediate_probe: game == crate::GameType::PAL5
                && exterior_name == Some("sn_shushan")
                && shushan_combined_immediate_probe_enabled(),
            harbor_hull_immediate_probe: game == crate::GameType::PAL5Q
                && exterior_name == Some("jiemian")
                && std::env::var_os("YAOBOW_PAL5Q_HARBOR_HULL_CAPTURE").is_some_and(|v| v == "1")
                && std::env::var_os("YAOBOW_PAL5Q_HARBOR_HULL_IMMEDIATE_PROBE")
                    .is_some_and(|v| v == "1"),
            harbor_hull_probe_control: std::env::var_os("YAOBOW_PAL5Q_HARBOR_HULL_PROBE_CONTROL"),
            shushan_mixed_probe: (game == crate::GameType::PAL5
                && exterior_name == Some("sn_shushan"))
            .then(shushan_mixed_probe)
            .flatten(),
        });
        core.set_user_data(Some(Rc::new(Rc::downgrade(&preparer))));
        core.set_scene_preparer(preparer);
    }

    pub fn set_main_alpha_source(
        scene: &CoreScene,
        source: Option<Rc<MainAlphaSource>>,
    ) -> anyhow::Result<()> {
        let preparer = scene
            .user_data::<std::rc::Weak<Self>>()
            .and_then(|preparer| preparer.upgrade())
            .ok_or_else(|| anyhow::anyhow!("scene has no PAL5 presentation policy"))?;
        preparer.main_alpha_source.replace(source);
        Ok(())
    }

    /// Publish the live gameplay mode to the map's presentation policy.
    pub fn set_ordinary_field_npc_view(scene: &CoreScene, ordinary: bool) {
        if let Some(preparer) = scene
            .user_data::<std::rc::Weak<Self>>()
            .and_then(|preparer| preparer.upgrade())
        {
            preparer.ordinary_field_npc_view.set(ordinary);
        }
    }

    /// Publish the gameplay eye, not the reflected or debug render eye.
    pub fn set_field_player_controller_eye(scene: &CoreScene, eye: [f32; 3]) {
        if let Some(preparer) = scene
            .user_data::<std::rc::Weak<Self>>()
            .and_then(|preparer| preparer.upgrade())
            && preparer.scan_free_exterior
        {
            preparer.field_player_controller_eye.set(Some(eye));
        }
    }
}

impl radiance::rendering::ScenePreparer for Pal5ScenePreparer {
    fn main_immediate_probe(&self) -> Option<MainImmediateProbe> {
        if self.shushan_combined_immediate_probe {
            Some(shushan_combined_immediate_member)
        } else if self.shushan_main_immediate_probe {
            Some(shushan_main_immediate_member)
        } else {
            self.shenjiang_main_immediate_probe
                .then_some(shenjiang_main_immediate_member)
        }
    }

    fn reflection_immediate_probe(&self) -> Option<ReflectionImmediateProbe> {
        self.shenjiang_immediate_probe
            .then_some(shenjiang_immediate_member)
    }

    fn reflection_immediate_sections_probe(&self) -> Option<ReflectionImmediateSectionsProbe> {
        if !self.harbor_hull_immediate_probe {
            return None;
        }
        let raster = if let Some(path) = &self.harbor_hull_probe_control {
            let mode = std::fs::read_to_string(std::path::Path::new(path));
            match mode.as_deref().map(str::trim) {
                Ok("off") => return None,
                Ok("order") => ReflectionSectionRaster::Legacy,
                Ok("depth") => ReflectionSectionRaster::LessEqual,
                Ok("untested") => ReflectionSectionRaster::Untested,
                Ok("full") => ReflectionSectionRaster::Immediate,
                invalid => {
                    static WARN: std::sync::Once = std::sync::Once::new();
                    WARN.call_once(|| log::warn!("Invalid harbor hull probe control: {invalid:?}"));
                    return None;
                }
            }
        } else {
            ReflectionSectionRaster::Immediate
        };
        Some(ReflectionImmediateSectionsProbe {
            section: harbor_hull_immediate_section,
            raster,
        })
    }

    fn reflection_packet_probe(&self) -> Option<ReflectionPacketProbe> {
        self.shenjiang_mirror_probe
            .then_some(shenjiang_mirror_member)
    }

    fn transparent_packet_probe(&self) -> Option<TransparentPacketProbe> {
        if self.shushan_mixed_probe.is_some() {
            return Some(shushan_packet_member);
        }
        self.shenjiang_replay_probe
            .then_some(shenjiang_replay_member)
    }

    fn transparent_packet_neighbor_probe(&self) -> Option<TransparentPacketNeighborProbe> {
        let mode = self.shushan_mixed_probe?;
        let centroid_rank = match mode {
            ShushanMixedKey::Packet | ShushanMixedKey::ClosedPacket => None,
            ShushanMixedKey::Centroid => Some(SHENJIANG_REPLAY.iter().position(|&i| i == 16)?),
        };
        Some(TransparentPacketNeighborProbe {
            neighbor_distance: shushan_marker_distance,
            centroid_rank,
            packet_precedes_neighbor: shushan_packet_precedes_marker,
            require_closed_span: matches!(mode, ShushanMixedKey::ClosedPacket),
        })
    }

    fn wants_planar_refraction_snapshot(&self) -> bool {
        self.planar_refraction_snapshot
    }

    fn use_half_size_planar_reflection(&self) -> bool {
        self.half_size_planar_reflection
    }

    fn planar_reflection_height(&self, surface_y: f32) -> f32 {
        if self.scoped_planar_reflection {
            surface_y.trunc()
        } else {
            self.inner.planar_reflection_height(surface_y)
        }
    }

    fn reuse_visible_render_roster(&self) -> bool {
        true
    }

    fn static_world_tag(&self) -> Option<&'static str> {
        self.has_static_map_props.then_some(STATIC_MAP_PROP_TAG)
    }

    fn rigid_producer_filter(&self) -> Option<fn(&radiance::scene::CoreEntity) -> bool> {
        use crate::compat::rw::deferred::RwDeferredEntityExt;
        Some(|entity| entity.deferred_atomic().is_none())
    }

    fn prepare_view(
        &self,
        ctx: &radiance::rendering::ScenePrepareContext<'_>,
    ) -> radiance::rendering::PreparedView {
        let mut view = self.inner.prepare_view(ctx);
        if self.reflect_before_shadows {
            view.plan.move_unshadowed_reflection_before_shadows();
        }
        view
    }

    fn begin_view_culling(
        &self,
        camera: &radiance::scene::Camera,
        frustum: &radiance::scene::Frustum,
    ) {
        self.inner.begin_view_culling(camera, frustum)
    }

    fn evaluate_deferred_entity(
        &self,
        entity: &crosscom::ComRc<radiance::comdef::IEntity>,
        world: &radiance::math::Mat44,
        camera: &radiance::scene::Camera,
        frustum: &radiance::scene::Frustum,
    ) -> Option<radiance::rendering::DeferredEntityDecision> {
        self.inner
            .evaluate_deferred_entity(entity, world, camera, frustum)
    }

    fn reorder_deferred_pass(&self, pass: u8, entries: &mut [(f32, u64, usize)]) -> bool {
        self.inner.reorder_deferred_pass(pass, entries)
    }

    fn main_transparent_sort_point(&self, entity: &ComRc<IEntity>) -> Option<[f32; 3]> {
        if matches!(self.shushan_mixed_probe, Some(ShushanMixedKey::Centroid)) {
            return self.inner.main_transparent_sort_point(entity);
        }
        if self.allows_deferred_transparent_bounds()
            && self.main_immediate_probe().is_none()
            && self.transparent_packet_probe().is_none()
            && self.main_alpha_source.borrow().is_none()
        {
            if let Some(prop) = PlacedPropMain::for_draw(entity) {
                return Some(prop.inputs.sort_point.translation());
            }
            if let Some(point) = field_player_packet_point(entity) {
                return Some(point);
            }
        }
        Pal5SkinAtomicSource::live_packet_point(entity)
            .or_else(|| self.inner.main_transparent_sort_point(entity))
    }

    fn allows_deferred_transparent_bounds(&self) -> bool {
        self.scan_free_exterior && self.ordinary_field_npc_view.get()
    }

    fn main_entity_gate(&self) -> Option<fn(&ComRc<IEntity>, &Frustum) -> bool> {
        if self.allows_deferred_transparent_bounds()
            && self.main_immediate_probe().is_none()
            && self.transparent_packet_probe().is_none()
            && self.main_alpha_source.borrow().is_none()
        {
            Some(field_npc_ordinary_color_admits)
        } else {
            self.inner.main_entity_gate()
        }
    }

    fn deferred_skin_main_admission(
        &self,
        entity: &ComRc<IEntity>,
        frustum: &Frustum,
    ) -> Option<bool> {
        if !self.allows_deferred_transparent_bounds()
            || self.main_immediate_probe().is_some()
            || self.transparent_packet_probe().is_some()
            || self.main_alpha_source.borrow().is_some()
        {
            return None;
        }
        if let Some(prop) = PlacedPropMain::for_draw(entity) {
            let result = prop.admits(frustum);
            radiance::perf::count("mesh.skin_alpha_main_placed_prop_gate", 1);
            return result;
        }
        if let Some(admits) = self
            .field_player_controller_eye
            .get()
            .and_then(|eye| field_player_body_admission(entity, eye))
        {
            return Some(admits);
        }
        field_npc_sphere_admission(entity, frustum)
    }

    fn main_transparent_order(
        &self,
        camera: &Camera,
        draws: &mut dyn ExactSizeIterator<Item = MainTransparentDraw<'_>>,
    ) -> Option<Vec<usize>> {
        let Some(source) = self.main_alpha_source.borrow().clone() else {
            return self.inner.main_transparent_order(camera, draws);
        };
        let candidates: Vec<_> = draws.collect();
        let eye = camera.transform().position();
        source(camera, &candidates)?
            .evaluate([eye.x, eye.y, eye.z])?
            .project_main(&mut candidates.into_iter())
    }

    fn select_instance_lights(
        &self,
        program: radiance::rendering::ProgramKey,
        blend: radiance::rendering::BlendMode,
        world_point: radiance::math::Vec3,
        lights: &[radiance::scene::SceneLightShading],
        custom_flags: [f32; 4],
    ) -> [Option<radiance::scene::SceneLightShading>; 2] {
        self.inner
            .select_instance_lights(program, blend, world_point, lights, custom_flags)
    }

    fn classify_reflection_object(
        &self,
        surface_role: radiance::rendering::SurfaceRole,
        blend: radiance::rendering::BlendMode,
        depth: radiance::rendering::DepthMode,
        harbor: bool,
        scope: radiance::scene::WaterReflectionScope,
    ) -> radiance::rendering::ReflectionRole {
        use radiance::rendering::{BlendMode, DepthMode, ReflectionRole, SurfaceRole};
        use radiance::scene::WaterReflectionScope;

        if !harbor && !self.scoped_planar_reflection {
            return self
                .inner
                .classify_reflection_object(surface_role, blend, depth, false, scope);
        }
        if depth == DepthMode::Skybox && (!harbor || blend == BlendMode::Opaque) {
            return ReflectionRole::Sky;
        }
        match scope {
            WaterReflectionScope::SkyOnly => ReflectionRole::Exclude,
            WaterReflectionScope::TerrainOnly => {
                if surface_role == SurfaceRole::Terrain && blend == BlendMode::Opaque {
                    ReflectionRole::World
                } else {
                    ReflectionRole::Exclude
                }
            }
            WaterReflectionScope::Full => {
                if (harbor || self.planar_skin_replay)
                    && surface_role == SurfaceRole::DeferredSkin
                    && blend == BlendMode::AlphaBlend
                {
                    ReflectionRole::DeferredAfterSun
                } else if matches!(blend, BlendMode::Opaque | BlendMode::AlphaTest) {
                    ReflectionRole::World
                } else {
                    ReflectionRole::Exclude
                }
            }
        }
    }

    fn reflection_clips_program(&self, program: radiance::rendering::ProgramKey) -> bool {
        use crate::programs::{
            PAL5_NORMAL_LIT_PROGRAM, PAL5_PRELIT_GLOSS_PROGRAM, PAL5_RIGID_NORMAL_LIT_PROGRAM,
            PAL5_SKIN_LIT_PROGRAM, STATIC_VERTEX_GLOSS_PROGRAM, TERRAIN_SPLAT_PROGRAM,
            is_pal5_skin_normal_lit,
        };

        program == radiance::rendering::TEXTURED_DYNAMIC_LIT_PROGRAM.key()
            || program == TERRAIN_SPLAT_PROGRAM.key()
            || program == PAL5_PRELIT_GLOSS_PROGRAM.key()
            || program == STATIC_VERTEX_GLOSS_PROGRAM.key()
            || program == PAL5_NORMAL_LIT_PROGRAM.key()
            || program == PAL5_RIGID_NORMAL_LIT_PROGRAM.key()
            || program == PAL5_SKIN_LIT_PROGRAM.key()
            || is_pal5_skin_normal_lit(program)
            || self.inner.reflection_clips_program(program)
    }

    fn planar_reflection_source_gate(&self) -> Option<fn(&CoreEntity) -> bool> {
        Some(placed_prop_reflection_admits)
    }

    fn reflection_entity_gate(&self) -> Option<fn(&ComRc<IEntity>, &Frustum) -> bool> {
        if self.allows_deferred_transparent_bounds() {
            Some(field_npc_ordinary_color_admits)
        } else {
            self.inner.reflection_entity_gate()
        }
    }

    fn deferred_skin_reflection_admission(
        &self,
        harbor: bool,
        entity: &ComRc<IEntity>,
        frustum: &Frustum,
    ) -> Option<bool> {
        let planar_replay = self.scoped_planar_reflection && self.planar_skin_replay;
        if !self.allows_deferred_transparent_bounds() || (!harbor && !planar_replay) {
            return None;
        }
        let player_replay = if harbor {
            self.prequel_player_mirror_enabled
        } else {
            planar_replay
        };
        if player_replay
            && let Some(admits) = self
                .field_player_controller_eye
                .get()
                .and_then(|eye| field_player_body_admission(entity, eye))
        {
            return Some(admits);
        }
        field_npc_sphere_admission(entity, frustum)
    }

    fn water_reflection_camera_policy(
        &self,
        water_y: f32,
        harbor: bool,
        far_scale: f32,
        scope: radiance::scene::WaterReflectionScope,
    ) -> radiance::rendering::WaterReflectionCameraPolicy {
        use radiance::scene::WaterReflectionScope;

        if !harbor {
            let mut policy = self
                .inner
                .water_reflection_camera_policy(water_y, false, far_scale, scope);
            if self.reflect_before_shadows {
                policy.sample_shadows = false;
            }
            if self.scoped_planar_reflection {
                policy.far_scale = far_scale;
                policy.use_sky_camera = true;
                policy.use_sun_camera = scope == WaterReflectionScope::Full;
                policy.cull_reflection_only = scope != WaterReflectionScope::SkyOnly;
                policy.world_clip_y = policy.cull_reflection_only.then_some(water_y);
            }
            return policy;
        }
        radiance::rendering::WaterReflectionCameraPolicy {
            far_scale,
            sample_shadows: false,
            use_secondary_world_fog: scope != WaterReflectionScope::SkyOnly,
            world_clip_y: Some(water_y),
            use_sky_camera: true,
            use_sun_camera: scope == WaterReflectionScope::Full,
            use_harbor_target: true,
            cull_reflection_only: scope != WaterReflectionScope::SkyOnly,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::rendering::{
        BlendMode, DefaultScenePreparer, DepthMode, ReflectionRole, ScenePreparer, SurfaceRole,
    };
    use radiance::scene::WaterReflectionScope;
    use std::rc::Rc;

    #[test]
    fn field_npc_sphere_follows_owned_draws_but_not_attachments() {
        use crate::loaders::dff::{
            Pal5ClumpPlacementSource, Pal5ClumpRootSource, Pal5SkinClumpSource,
        };
        use radiance::math::{Mat44, Transform, Vec3};

        let make_model = |name: &str| {
            let model = CoreEntity::create(name.into(), true);
            let root = CoreEntity::create("clump root".into(), true);
            let draw = CoreEntity::create("skin draw".into(), true);
            model.attach(root.clone());
            root.attach(draw.clone());
            draw.inner::<CoreEntity>()
                .set_user_data(Some(Rc::new(Pal5SkinAtomicSource {
                    clump: Rc::new(Pal5SkinClumpSource {
                        clump_index: 0,
                        atomics: Box::new([]),
                        placement: Some(Pal5ClumpPlacementSource {
                            container: Rc::downgrade(&model.transform()),
                            root: Some(Pal5ClumpRootSource {
                                frame_index: 0,
                                authored_local: Mat44::new_identity(),
                                current_local: Rc::downgrade(&root.transform()),
                            }),
                            skin_in_modelling_space: true,
                        }),
                    }),
                    atomic_index: 0,
                    frame_index: 0,
                    geometry_index: 0,
                })));
            model
                .inner::<CoreEntity>()
                .set_user_data(Some(Rc::new(Pal5ActorAdmissionSphere(BoundingSphere {
                    center: [2., 3., 4.],
                    radius: 5.,
                }))));
            (model, draw)
        };

        let (npc, body) = make_model("NPC");
        let (attachment, attached_draw) = make_model("attachment");
        let (player, player_draw) = make_model("player");
        npc.attach(attachment);
        {
            let transform = npc.transform();
            let mut transform = transform.borrow_mut();
            transform.set_position(&Vec3::new(10., 20., 30.));
            transform.scale_local(&Vec3::new(2., 3., 4.));
        }
        npc.update_world_transform(&Transform::new());
        player.update_world_transform(&Transform::new());
        assert_eq!(field_npc_body_world_sphere(&body), None);
        register_field_npc_body(&npc, crate::GameType::PAL5, 1288);
        assert_eq!(
            field_npc_body_world_sphere(&body),
            Some(BoundingSphere {
                center: [12., 23., 34.],
                radius: 5.,
            })
        );
        assert_eq!(field_npc_body_world_sphere(&attached_draw), None);
        assert_eq!(field_npc_body_world_sphere(&player_draw), None);
        mark_owned_skin_clump(
            &player,
            None,
            FieldPlayerBody {
                translated_root: false,
            },
        );
        assert_eq!(
            field_player_body_admission(&player_draw, [20., 30., 0.]),
            Some(true)
        );
        assert_eq!(
            field_player_body_admission(&player_draw, [19., 30., 0.]),
            None
        );
        assert_eq!(
            field_player_body_admission(&attached_draw, [50., 30., 0.]),
            None
        );
        let tangent = Frustum {
            planes: [[1., 0., 0., -17.]; 6],
        };
        let outside = Frustum {
            planes: [[1., 0., 0., -17.25]; 6],
        };
        let mut reflection = preparer();
        reflection.scan_free_exterior = true;
        reflection.ordinary_field_npc_view.set(true);
        reflection
            .field_player_controller_eye
            .set(Some([20., 30., 0.]));
        assert_eq!(
            reflection.deferred_skin_reflection_admission(true, &player_draw, &outside),
            None
        );
        reflection.prequel_player_mirror_enabled = true;
        assert_eq!(
            reflection.deferred_skin_reflection_admission(true, &player_draw, &outside),
            Some(true)
        );
        assert_eq!(
            reflection.deferred_skin_reflection_admission(false, &player_draw, &outside),
            None
        );
        assert_eq!(
            reflection.deferred_skin_reflection_admission(true, &attached_draw, &outside),
            None
        );
        reflection.ordinary_field_npc_view.set(false);
        assert_eq!(
            reflection.deferred_skin_reflection_admission(true, &player_draw, &outside),
            None
        );
        reflection.ordinary_field_npc_view.set(true);
        reflection
            .field_player_controller_eye
            .set(Some([19., 30., 0.]));
        assert_eq!(
            reflection.deferred_skin_reflection_admission(true, &player_draw, &outside),
            None
        );
        assert_eq!(field_npc_sphere_admission(&body, &tangent), Some(true));
        assert_eq!(field_npc_sphere_admission(&body, &outside), Some(false));
        assert_eq!(field_npc_sphere_admission(&attached_draw, &outside), None);
        assert!(field_npc_ordinary_color_admits(&attached_draw, &outside));
        register_field_npc_body(&npc, crate::GameType::PAL5Q, 1288);
        assert_eq!(field_npc_sphere_admission(&body, &outside), None);
        assert!(field_npc_ordinary_color_admits(&body, &outside));

        body.transform()
            .borrow_mut()
            .set_position(&Vec3::new(1., 0., 0.));
        npc.update_world_transform(&Transform::new());
        assert_eq!(field_npc_body_world_sphere(&body), None);
    }

    fn preparer() -> Pal5ScenePreparer {
        Pal5ScenePreparer {
            inner: Rc::new(DefaultScenePreparer),
            main_alpha_source: RefCell::new(None),
            scan_free_exterior: false,
            ordinary_field_npc_view: Cell::new(false),
            field_player_controller_eye: Cell::new(None),
            prequel_player_mirror_enabled: false,
            has_static_map_props: false,
            half_size_planar_reflection: false,
            reflect_before_shadows: false,
            scoped_planar_reflection: false,
            planar_skin_replay: false,
            planar_refraction_snapshot: false,
            shenjiang_replay_probe: false,
            shenjiang_mirror_probe: false,
            shenjiang_immediate_probe: false,
            shenjiang_main_immediate_probe: false,
            shushan_main_immediate_probe: false,
            shushan_combined_immediate_probe: false,
            harbor_hull_immediate_probe: false,
            harbor_hull_probe_control: None,
            shushan_mixed_probe: None,
        }
    }

    #[test]
    fn scan_free_gates_follow_the_map_and_field_mode() {
        use crate::GameType::{PAL5, PAL5Q};

        for (game, map, qualified) in [
            (PAL5Q, Some("mingzhou"), true),
            (PAL5Q, Some("shenjiangmijing3"), true),
            (PAL5, Some("shenjiangmijing4"), true),
            (PAL5, Some("mingzhou"), false),
            (PAL5Q, None, false),
        ] {
            let scene = CoreScene::create();
            Pal5ScenePreparer::install(&scene, false, game, map);
            let core = scene.inner::<CoreScene>();
            let policy = core.scene_preparer();
            for field in [false, true, false, true] {
                Pal5ScenePreparer::set_ordinary_field_npc_view(core, field);
                let expected = qualified && field;
                assert_eq!(policy.allows_deferred_transparent_bounds(), expected);
                assert_eq!(policy.reflection_entity_gate().is_some(), expected);
                assert_eq!(policy.main_entity_gate().is_some(), expected);
            }
        }
    }

    #[test]
    fn live_alpha_source_rebuilds_for_the_view_and_declines_incomplete_streams() {
        use super::super::alpha_queue::{
            MainAlphaDraw, MainAlphaSubmission, MainAlphaSubmissionKind,
        };
        use radiance::math::Vec3;

        let scene = CoreScene::create();
        Pal5ScenePreparer::install(&scene, false, crate::GameType::PAL5Q, None);
        let scene = scene.inner::<CoreScene>();
        let policy = scene.scene_preparer();
        let camera = Camera::new();
        let near = CoreEntity::create("a".into(), true);
        let far = CoreEntity::create("b".into(), true);
        let candidates = [
            MainTransparentDraw {
                entity: Some(&near),
                entity_index: 0,
                object_index: Some(0),
            },
            MainTransparentDraw {
                entity: Some(&far),
                entity_index: 1,
                object_index: Some(0),
            },
        ];
        let order =
            |camera: &Camera| policy.main_transparent_order(camera, &mut candidates.into_iter());
        assert_eq!(order(&camera), None);

        let [near, far] = [near.clone(), far.clone()];
        Pal5ScenePreparer::set_main_alpha_source(
            scene,
            Some(Rc::new(move |camera, _| {
                let mut submissions = vec![
                    MainAlphaSubmission {
                        key_index: 0,
                        kind: MainAlphaSubmissionKind::Append,
                        draws: vec![MainAlphaDraw {
                            entity: near.clone(),
                            object_index: Some(0),
                        }],
                    },
                    MainAlphaSubmission {
                        key_index: 0,
                        kind: MainAlphaSubmissionKind::SortedRigid {
                            atomic: near.clone(),
                            local_sphere_center: [6., 0., 0.],
                            live_flags: 0,
                        },
                        draws: vec![],
                    },
                ];
                if camera.transform().position().x != 10. {
                    submissions.push(MainAlphaSubmission {
                        key_index: 1,
                        kind: MainAlphaSubmissionKind::SortedRigid {
                            atomic: far.clone(),
                            local_sphere_center: [4., 0., 0.],
                            live_flags: 0,
                        },
                        draws: vec![MainAlphaDraw {
                            entity: far.clone(),
                            object_index: Some(0),
                        }],
                    });
                }
                Some(MainAlphaStream {
                    initial_keys: vec![SortKey::new(0, 0.); 2],
                    submissions,
                })
            })),
        )
        .unwrap();
        assert_eq!(order(&camera), Some(vec![0, 1]));
        let mut camera = camera;
        camera.transform_mut().set_position(&Vec3::new(8., 0., 0.));
        assert_eq!(order(&camera), Some(vec![1, 0]));
        camera.transform_mut().set_position(&Vec3::new(10., 0., 0.));
        assert_eq!(order(&camera), None);
        Pal5ScenePreparer::set_main_alpha_source(scene, None).unwrap();
        assert_eq!(order(&camera), None);
    }

    #[test]
    fn pal5_reflection_clip_policy_matches_static_prop_shaders() {
        use crate::programs::{PAL5_PRELIT_LIT_PROGRAM, STATIC_VERTEX_GLOSS_PROGRAM};

        let p = preparer();
        assert!(p.reflection_clips_program(STATIC_VERTEX_GLOSS_PROGRAM.key()));
        assert!(!p.reflection_clips_program(PAL5_PRELIT_LIT_PROGRAM.key()));
    }

    #[test]
    fn original_scope_limits_planar_buckets_without_enabling_harbor() {
        use WaterReflectionScope::{Full, SkyOnly, TerrainOnly};
        let mut p = preparer();
        assert_eq!(p.planar_reflection_height(1.26), 1.26);
        let role = |p: &Pal5ScenePreparer, scope, surface, blend, depth| {
            p.classify_reflection_object(surface, blend, depth, false, scope)
        };
        assert_eq!(
            role(
                &p,
                SkyOnly,
                SurfaceRole::Terrain,
                BlendMode::Opaque,
                DepthMode::TestWrite
            ),
            ReflectionRole::World
        );
        p.scoped_planar_reflection = true;
        assert_eq!(p.planar_reflection_height(1.26), 1.0);
        assert_eq!(p.planar_reflection_height(-1.26), -1.0);
        assert_eq!(
            role(
                &p,
                SkyOnly,
                SurfaceRole::Terrain,
                BlendMode::Opaque,
                DepthMode::TestWrite
            ),
            ReflectionRole::Exclude
        );
        assert_eq!(
            role(
                &p,
                SkyOnly,
                SurfaceRole::Terrain,
                BlendMode::AlphaBlend,
                DepthMode::Skybox
            ),
            ReflectionRole::Sky
        );
        assert_eq!(
            role(
                &p,
                TerrainOnly,
                SurfaceRole::Terrain,
                BlendMode::Opaque,
                DepthMode::TestWrite
            ),
            ReflectionRole::World
        );
        assert_eq!(
            role(
                &p,
                TerrainOnly,
                SurfaceRole::DeferredSkin,
                BlendMode::Opaque,
                DepthMode::TestWrite
            ),
            ReflectionRole::Exclude
        );
        assert_eq!(
            role(
                &p,
                Full,
                SurfaceRole::DeferredSkin,
                BlendMode::AlphaBlend,
                DepthMode::TestOnly
            ),
            ReflectionRole::Exclude
        );
        p.planar_skin_replay = true;
        assert_eq!(
            role(
                &p,
                Full,
                SurfaceRole::DeferredSkin,
                BlendMode::AlphaBlend,
                DepthMode::TestOnly
            ),
            ReflectionRole::DeferredAfterSun
        );
        for scope in [SkyOnly, TerrainOnly] {
            assert_eq!(
                role(
                    &p,
                    scope,
                    SurfaceRole::DeferredSkin,
                    BlendMode::AlphaBlend,
                    DepthMode::TestOnly
                ),
                ReflectionRole::Exclude
            );
        }
        let policy = p.water_reflection_camera_policy(1., false, 0.5, TerrainOnly);
        assert_eq!(policy.far_scale, 0.5);
        assert!(policy.use_sky_camera);
        assert!(policy.cull_reflection_only);
        assert_eq!(policy.world_clip_y, Some(1.));
        assert!(!policy.use_sun_camera);
        assert!(
            p.water_reflection_camera_policy(1., false, 1., Full)
                .use_sun_camera
        );
        let sky = p.water_reflection_camera_policy(1., false, 1., SkyOnly);
        assert!(!sky.cull_reflection_only);
        assert_eq!(sky.world_clip_y, None);
        assert!(!policy.use_harbor_target);
    }

    #[test]
    fn harbor_reflection_classifies_sky_terrain_and_deferred_skin() {
        let p = preparer();
        // Skybox opaque always goes to Sky regardless of harbor scope.
        for scope in [
            WaterReflectionScope::SkyOnly,
            WaterReflectionScope::TerrainOnly,
            WaterReflectionScope::Full,
        ] {
            assert_eq!(
                p.classify_reflection_object(
                    SurfaceRole::Standard,
                    BlendMode::Opaque,
                    DepthMode::Skybox,
                    true,
                    scope,
                ),
                ReflectionRole::Sky,
            );
        }

        // SkyOnly excludes terrain and deferred skin.
        assert_eq!(
            p.classify_reflection_object(
                SurfaceRole::Terrain,
                BlendMode::Opaque,
                DepthMode::TestWriteLessEqual,
                true,
                WaterReflectionScope::SkyOnly,
            ),
            ReflectionRole::Exclude,
        );

        // TerrainOnly admits opaque terrain and excludes non-terrain + cutouts.
        assert_eq!(
            p.classify_reflection_object(
                SurfaceRole::Terrain,
                BlendMode::Opaque,
                DepthMode::TestWriteLessEqual,
                true,
                WaterReflectionScope::TerrainOnly,
            ),
            ReflectionRole::World,
        );
        assert_eq!(
            p.classify_reflection_object(
                SurfaceRole::Standard,
                BlendMode::Opaque,
                DepthMode::TestWriteLessEqual,
                true,
                WaterReflectionScope::TerrainOnly,
            ),
            ReflectionRole::Exclude,
        );

        // Full admits opaque/cutout world and routes AlphaBlend DeferredSkin to DeferredAfterSun.
        assert_eq!(
            p.classify_reflection_object(
                SurfaceRole::DeferredSkin,
                BlendMode::AlphaBlend,
                DepthMode::TestWriteLessEqual,
                true,
                WaterReflectionScope::Full,
            ),
            ReflectionRole::DeferredAfterSun,
        );
        assert_eq!(
            p.classify_reflection_object(
                SurfaceRole::Standard,
                BlendMode::AlphaTest,
                DepthMode::TestWriteLessEqual,
                true,
                WaterReflectionScope::Full,
            ),
            ReflectionRole::World,
        );
        assert_eq!(
            p.classify_reflection_object(
                SurfaceRole::Standard,
                BlendMode::AlphaBlend,
                DepthMode::TestOnlyLessEqual,
                true,
                WaterReflectionScope::Full,
            ),
            ReflectionRole::Exclude,
        );
    }

    #[test]
    fn harbor_camera_policy_differs_from_standard_water() {
        let p = preparer();
        let harbor_full =
            p.water_reflection_camera_policy(12.5, true, 0.75, WaterReflectionScope::Full);
        assert!((harbor_full.far_scale - 0.75).abs() < 1e-6);
        assert!(!harbor_full.sample_shadows);
        assert!(harbor_full.use_secondary_world_fog);
        assert_eq!(harbor_full.world_clip_y, Some(12.5));
        assert!(harbor_full.use_sky_camera);
        assert!(harbor_full.use_sun_camera);
        assert!(harbor_full.use_harbor_target);
        assert!(harbor_full.cull_reflection_only);

        let harbor_sky =
            p.water_reflection_camera_policy(12.5, true, 0.75, WaterReflectionScope::SkyOnly);
        assert!(!harbor_sky.use_sun_camera);
        assert!(!harbor_sky.use_secondary_world_fog);
        assert!(!harbor_sky.cull_reflection_only);

        let harbor_terrain =
            p.water_reflection_camera_policy(12.5, true, 0.75, WaterReflectionScope::TerrainOnly);
        assert!(harbor_terrain.use_secondary_world_fog);

        let non_harbor =
            p.water_reflection_camera_policy(12.5, false, 0.75, WaterReflectionScope::SkyOnly);
        assert!((non_harbor.far_scale - 1.0).abs() < 1e-6);
        assert!(non_harbor.sample_shadows);
        assert!(!non_harbor.use_secondary_world_fog);
        assert_eq!(non_harbor.world_clip_y, None);
        assert!(!non_harbor.use_sky_camera);
        assert!(!non_harbor.use_sun_camera);
        assert!(!non_harbor.use_harbor_target);
        assert!(!non_harbor.cull_reflection_only);
    }

    #[test]
    fn placed_prop_veto_stays_with_its_loaded_model() {
        let prop = CoreEntity::create("placed prop".into(), true);
        let original = CoreEntity::create("original draw".into(), true);
        let mounted = CoreEntity::create("mounted model".into(), true);
        prop.attach(original.clone());

        register_placed_prop_reflection(&prop, 0);
        assert!(placed_prop_reflection_admits(
            original.inner::<CoreEntity>()
        ));

        register_placed_prop_reflection(&prop, 2);
        original.attach(mounted.clone());
        assert!(!placed_prop_reflection_admits(
            original.inner::<CoreEntity>()
        ));
        assert!(placed_prop_reflection_admits(mounted.inner::<CoreEntity>()));
    }
}
