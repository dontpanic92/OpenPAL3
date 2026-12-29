//! PAL5/PAL5Q field alpha queue rules, independent of Vulkan draw preparation.

use std::{
    cell::Cell,
    collections::{HashMap, VecDeque},
    rc::Rc,
};

use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt},
    rendering::MainTransparentDraw,
    scene::CoreEntity,
};

use crate::loaders::dff::Pal5SkinAtomicSource;

const PRIORITY: u32 = 0x0002_0000;
const ALPHA_TEST: u32 = 0x0200_0000;
const BLENDED: u32 = 0x0400_0000;
const REPLAY_LEAD: u32 = 0x1000_0000;
const SECONDARY_MODEL_LIST: u32 = 0x0010_0000;
const ORDINARY_MODEL_EXCLUSIONS: u32 = 0xc00c_803f;
const FLAGGED_MODEL_ADMISSION: u32 = 0x8000_0000;
const BYPASS_SKIN_REBUILD: u32 = 0x0000_0800;
const REQUEST_SKIN_REBUILD: u32 = 0x0000_2000;
const SUPPRESSED_IN_ORDINARY_PACKET: u32 = 0x8000_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkinDrawPhase {
    Immediate,
    Replay,
}

/// Already selected native shader helper, not an inference from `x/X` or the queue phase.
#[derive(Clone, Copy)]
pub enum SkinAlphaPath {
    Unpaired,
    PlainMultiInfluence,
    OpacityGatedPlainMultiInfluence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkinAlphaTest {
    Disabled,
    GreaterEqual(u8),
    LessEqual(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkinAlphaSplit {
    /// The first draw writes depth, regardless of the test.
    pub first: SkinAlphaTest,
    /// The second draw does not write depth.
    pub second: SkinAlphaTest,
}

/// An atomic in an already constructed native packet draw list.
#[derive(Clone, Copy)]
pub struct PacketAtomic {
    pub source_index: usize,
    pub atomic: ModelAtomic,
    pub ready: bool,
}

/// Native packet lists, in their stored iteration order. These lists are
/// not interchangeable with the source clump or its collection order.
#[derive(Default)]
pub struct SkinPacketLists {
    rigid_companions: VecDeque<PacketAtomic>,
    ordinary_skin: [VecDeque<PacketAtomic>; 2],
    secondary_skin: Vec<PacketAtomic>,
}

pub struct PacketAtomicRouting {
    pub first_material_matfx: Option<u32>,
    pub has_particle_binding: bool,
    pub ready: bool,
}

impl SkinPacketLists {
    /// Construct the lanes after the ordinary skin rebuild has been admitted.
    /// The caller supplies the live particle binding and draw readiness.
    pub fn from_clump_atomics(
        atomics: &[ModelAtomic],
        order: ClumpOrder,
        mode: ModelListMode,
        routing: impl Fn(usize) -> PacketAtomicRouting,
    ) -> Self {
        let mut packet = Self::default();
        for i in collected_atomic_indices(atomics, order, mode, ModelAtomicList::Primary) {
            let atomic = atomics[i];
            let routing = routing(i);
            let entry = PacketAtomic {
                source_index: i,
                atomic,
                ready: routing.ready,
            };
            if atomic.skinned {
                if matches!(routing.first_material_matfx, Some(2 | 3)) {
                    packet.ordinary_skin[1].push_back(entry);
                } else if atomic.flags & (BLENDED | PRIORITY) != 0 {
                    packet.ordinary_skin[0].push_back(entry);
                } else {
                    packet.ordinary_skin[0].push_front(entry);
                }
            } else if atomic.flags & BLENDED != 0 || routing.has_particle_binding {
                packet.rigid_companions.push_back(entry);
            } else {
                packet.rigid_companions.push_front(entry);
            }
        }
        packet.secondary_skin.extend(
            collected_atomic_indices(atomics, order, mode, ModelAtomicList::Secondary)
                .filter(|&i| atomics[i].skinned)
                .map(|i| PacketAtomic {
                    source_index: i,
                    atomic: atomics[i],
                    ready: routing(i).ready,
                }),
        );
        packet
    }

    /// Draw callback candidates, before shader-specific restrictions.
    /// `select_secondary` is the live packet's +0x94 selector, read again
    /// at replay, rather than a property copied into the queue entry.
    pub fn draw_candidates(
        &self,
        select_secondary: bool,
        phase: SkinDrawPhase,
    ) -> impl Iterator<Item = usize> + '_ {
        let ordinary_ready = !select_secondary
            && self
                .ordinary_skin
                .iter()
                .flat_map(|list| list.iter())
                .all(|entry| entry.ready);
        let secondary_ready =
            select_secondary && self.secondary_skin.iter().all(|entry| entry.ready);
        self.rigid_companions
            .iter()
            .filter(move |entry| {
                !select_secondary && entry.atomic.draws_as_ordinary_rigid_companion()
            })
            .chain(
                self.ordinary_skin
                    .iter()
                    .flat_map(|list| list.iter())
                    .filter(move |entry| {
                        ordinary_ready && entry.atomic.ordinary_skin_phase() == Some(phase)
                    }),
            )
            .chain(self.secondary_skin.iter().filter(move |_| secondary_ready))
            .map(|entry| entry.source_index)
    }
}

#[derive(Clone, Copy)]
pub enum ClumpOrder {
    StreamRead,
    CloneOfStreamRead,
}

#[derive(Clone, Copy)]
pub enum ModelListMode {
    Ordinary,
    FlaggedOnly,
}

#[derive(Clone, Copy)]
pub enum ModelAtomicList {
    Primary,
    Secondary,
}

/// Serialized atomic indices in native model-list order. A stream read
/// inserts at the clump head; a single clone reverses that list again.
pub fn collected_atomic_indices(
    atomics: &[ModelAtomic],
    order: ClumpOrder,
    mode: ModelListMode,
    list: ModelAtomicList,
) -> impl Iterator<Item = usize> + Clone + '_ {
    (0..atomics.len())
        .map(move |i| match order {
            ClumpOrder::StreamRead => atomics.len() - 1 - i,
            ClumpOrder::CloneOfStreamRead => i,
        })
        .filter(move |&i| {
            let flags = atomics[i].flags;
            (flags & SECONDARY_MODEL_LIST != 0) == matches!(list, ModelAtomicList::Secondary)
                && match mode {
                    ModelListMode::Ordinary => flags & ORDINARY_MODEL_EXCLUSIONS == 0,
                    ModelListMode::FlaggedOnly => flags & FLAGGED_MODEL_ADMISSION != 0,
                }
        })
}

#[derive(Clone, Copy)]
pub struct ModelAtomic {
    /// Non-null runtime atomic skin binding, separate from the geometry plugin.
    pub has_skin_binding: bool,
    /// Non-null geometry skin plugin.
    pub skinned: bool,
    pub flags: u32,
    pub opacity: f32,
}

impl ModelAtomic {
    /// For an atomic already routed to an ordinary skin draw loop.
    /// Queue admission is still decided separately by the lead.
    pub fn ordinary_skin_phase(self) -> Option<SkinDrawPhase> {
        if self.flags & SUPPRESSED_IN_ORDINARY_PACKET != 0 || !(self.opacity >= 0.1) {
            return None;
        }
        Some(
            if self.flags & (BLENDED | PRIORITY) != 0 || self.opacity < 0.99 {
                SkinDrawPhase::Replay
            } else {
                SkinDrawPhase::Immediate
            },
        )
    }

    /// Draw expansion inside the ordinary plain multi-influence helper.
    /// `rw_alpha_active` is the live RenderWare alpha enable after stage-zero
    /// raster and vertex-alpha binding, not the mesh's Vulkan blend mode.
    /// A preceding paired mesh leaves the comparison set to greater-or-equal.
    pub fn ordinary_skin_alpha_split(
        self,
        path: SkinAlphaPath,
        rw_alpha_active: bool,
        follows_paired_mesh: bool,
    ) -> Option<SkinAlphaSplit> {
        let paired_helper = match path {
            SkinAlphaPath::Unpaired => false,
            SkinAlphaPath::PlainMultiInfluence => true,
            SkinAlphaPath::OpacityGatedPlainMultiInfluence => self.opacity > 0.99,
        };
        (paired_helper && self.flags & PRIORITY != 0).then_some(SkinAlphaSplit {
            first: if rw_alpha_active && (follows_paired_mesh || self.flags & ALPHA_TEST != 0) {
                SkinAlphaTest::GreaterEqual(250)
            } else {
                SkinAlphaTest::Disabled
            },
            second: if rw_alpha_active {
                SkinAlphaTest::LessEqual(250)
            } else {
                SkinAlphaTest::Disabled
            },
        })
    }

    /// The rigid companion list in an ordinary skin packet is visited
    /// in both calls, before the skin loops' replay-phase check.
    pub fn draws_as_ordinary_rigid_companion(self) -> bool {
        self.flags & SUPPRESSED_IN_ORDINARY_PACKET == 0
    }
}

pub struct SkinPacketLead {
    pub atomic_index: usize,
    flags: u32,
}

impl SkinPacketLead {
    pub fn flags(&self) -> u32 {
        self.flags
    }

    /// Collection calls the rebuild only for the model request or a
    /// request bit in a collected primary member's second flag word.
    pub fn after_clump_collection(
        atomics: &[ModelAtomic],
        order: ClumpOrder,
        mode: ModelListMode,
        model_requests_rebuild: bool,
        secondary_flags: impl Fn(usize) -> u32,
    ) -> Option<Self> {
        let primary = collected_atomic_indices(atomics, order, mode, ModelAtomicList::Primary);
        if !model_requests_rebuild
            && !primary
                .clone()
                .any(|i| secondary_flags(i) & REQUEST_SKIN_REBUILD != 0)
        {
            return None;
        }
        Self::from_ordered_atomics(primary.map(|i| (i, atomics[i])))
    }

    /// Classify the model's atomic stream in native rebuild order, before
    /// routing skin atomics to material-specific draw lists.
    pub fn from_model_atomics(atomics: &[ModelAtomic]) -> Option<Self> {
        Self::from_ordered_atomics(atomics.iter().copied().enumerate())
    }

    /// Like `from_model_atomics`, but retains a serialized source index
    /// after collecting a clump. The caller supplies the live binding state.
    pub fn from_clump_atomics(
        atomics: &[ModelAtomic],
        order: ClumpOrder,
        mode: ModelListMode,
    ) -> Option<Self> {
        Self::from_ordered_atomics(
            collected_atomic_indices(atomics, order, mode, ModelAtomicList::Primary)
                .map(|i| (i, atomics[i])),
        )
    }

    fn from_ordered_atomics(
        mut atomics: impl Iterator<Item = (usize, ModelAtomic)> + Clone,
    ) -> Option<Self> {
        if !atomics.clone().next()?.1.has_skin_binding
            || atomics.clone().any(|(_, atomic)| {
                atomic.has_skin_binding && atomic.flags & BYPASS_SKIN_REBUILD != 0
            })
        {
            return None;
        }
        let (atomic_index, lead) = atomics.find(|(_, atomic)| atomic.skinned)?;
        let mut flags = lead.flags;
        if flags & PRIORITY != 0 || atomics.any(|(_, atomic)| atomic.flags & PRIORITY != 0) {
            flags |= REPLAY_LEAD;
        }
        Some(Self {
            atomic_index,
            flags,
        })
    }

    /// The wrapper reads the lead's current opacity, not the opacity of
    /// whichever material draw happens to reach the renderer first.
    pub fn replay_key(
        &self,
        lead_opacity: f32,
        point: SkinPacketPoint,
        eye: [f32; 3],
    ) -> Option<SortKey> {
        (lead_opacity < 0.99 || self.flags & (BLENDED | REPLAY_LEAD) != 0)
            .then(|| SortKey::from_point(self.flags, point.translation(), eye))
    }
}

#[derive(Clone, Copy)]
pub struct SortKey {
    priority: bool,
    distance: f32,
}

/// Translation of the native packet matrix, not an atomic or posed AABB center.
#[derive(Clone, Copy, Default)]
pub struct SkinPacketPoint([f32; 3]);

impl SkinPacketPoint {
    pub fn from_translation(point: [f32; 3]) -> Self {
        Self(point)
    }

    /// First-placement write. In column-vector notation the packet matrix
    /// is `current_modelling * inverse_saved_root`. The caller supplies the
    /// inverse translation; an existing-lead rebuild retains the point.
    pub fn from_first_placement(
        inverse_saved_root_translation: [f32; 3],
        current_modelling_rows: [[f32; 4]; 3],
    ) -> Self {
        let [x, y, z] = inverse_saved_root_translation.map(f64::from);
        Self(current_modelling_rows.map(|[a, b, c, offset]| {
            (x * f64::from(a) + y * f64::from(b) + z * f64::from(c) + f64::from(offset)) as f32
        }))
    }

    pub fn translation(self) -> [f32; 3] {
        self.0
    }

    /// The native field setter rounds the delta before post-translating.
    pub fn set_field_position(&mut self, requested: [f32; 3]) {
        for (current, target) in self.0.iter_mut().zip(requested) {
            let delta = target - *current;
            *current += delta;
        }
    }
}

/// RenderWare's SSE point transform used for the rigid atomic's sort sphere.
pub fn rigid_sort_point([x, y, z]: [f32; 3], [right, up, at, origin]: [[f32; 3]; 4]) -> [f32; 3] {
    std::array::from_fn(|i| (z * at[i] + y * up[i]) + (x * right[i] + origin[i]))
}

impl SortKey {
    pub fn distance(&self) -> f32 {
        self.distance
    }

    pub fn new(flags: u32, stored_distance: f32) -> Self {
        Self {
            priority: flags & PRIORITY != 0,
            distance: stored_distance,
        }
    }

    pub fn from_point(flags: u32, [x, y, z]: [f32; 3], [ex, ey, ez]: [f32; 3]) -> Self {
        let (x, y, z) = (x - ex, y - ey, z - ez);
        let (x, y, z) = (f64::from(x), f64::from(y), f64::from(z));
        let squared = (x * x + y * y + z * z) as f32;
        // RenderWare rounds the input mantissa before indexing its
        // square-root table. Evaluate that rounded input directly.
        let distance = if squared.is_normal() {
            f32::from_bits((squared.to_bits() + 0x800) & !0xfff).sqrt()
        } else {
            squared.sqrt()
        };
        Self::new(flags, distance)
    }

    fn precedes(self, other: Self) -> bool {
        (self.priority && !other.priority)
            || (self.priority == other.priority && self.distance > other.distance)
    }
}

/// Comparison state shared by queue entries that resolve to the same live
/// atomic. A skin entry uses its lead's state, not the packet's draw order.
#[derive(Clone)]
pub struct LiveSortKey(Rc<Cell<SortKey>>);

impl LiveSortKey {
    pub fn new(key: SortKey) -> Self {
        Self(Rc::new(Cell::new(key)))
    }

    fn set(&self, key: SortKey) {
        self.0.set(key);
    }
}

pub struct AlphaQueue<T> {
    entries: Vec<(LiveSortKey, T)>,
}

impl<T> Default for AlphaQueue<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<T> AlphaQueue<T> {
    /// The native wrapper runs the immediate callback first, then reads
    /// the lead and decides whether the same packet also enters replay.
    pub fn submit_skin(
        &mut self,
        packet: T,
        draw_immediate: impl FnOnce(&T),
        replay_admission: impl FnOnce(&T) -> Option<(LiveSortKey, SortKey)>,
    ) {
        draw_immediate(&packet);
        if let Some((lead_key, current)) = replay_admission(&packet) {
            self.submit_sorted(&lead_key, current, packet);
        }
    }

    /// Publish before comparing: older slots may already share this key.
    pub fn submit_sorted(&mut self, atomic_key: &LiveSortKey, incoming: SortKey, entry: T) {
        atomic_key.set(incoming);
        let index = self
            .entries
            .iter()
            .position(|(queued, _)| incoming.precedes(queued.0.get()))
            .unwrap_or(self.entries.len());
        self.entries.insert(index, (atomic_key.clone(), entry));
    }

    /// Direct rigid append preserves the atomic's existing comparison key:
    /// later sorted submissions still inspect it.
    pub fn append(&mut self, atomic_key: &LiveSortKey, entry: T) {
        self.entries.push((atomic_key.clone(), entry));
    }

    pub fn drain(&mut self) -> impl Iterator<Item = T> + '_ {
        self.entries.drain(..).map(|(_, entry)| entry)
    }
}

/// One surviving Vulkan draw group identified by its live render instance.
#[derive(Clone)]
pub struct MainAlphaDraw {
    pub entity: ComRc<IEntity>,
    /// `None` represents an entire backend atomic group.
    pub object_index: Option<usize>,
}

/// One main-view replay submission in producer order. The producer owns
/// admission, packet membership, and payload selection, including empty
/// payloads for admitted submissions that did not produce visible draws.
pub struct MainAlphaSubmission {
    /// Index into the stream's initial keys, shared by submissions that
    /// reference the same live atomic or packet lead.
    pub key_index: usize,
    pub kind: MainAlphaSubmissionKind,
    pub draws: Vec<MainAlphaDraw>,
}

pub enum MainAlphaSubmissionKind {
    SortedRigid {
        atomic: ComRc<IEntity>,
        local_sphere_center: [f32; 3],
        live_flags: u32,
    },
    SortedSkin {
        lead_atomic: ComRc<IEntity>,
        lead: SkinPacketLead,
        opacity: f32,
    },
    Append,
}

/// All submissions for one view, including key values before its first
/// submission. In particular, append must not assume a zero initial key.
pub struct MainAlphaStream {
    pub initial_keys: Vec<SortKey>,
    pub submissions: Vec<MainAlphaSubmission>,
}

impl MainAlphaStream {
    pub(super) fn evaluate(self, eye: [f32; 3]) -> Option<AlphaQueue<Vec<MainAlphaDraw>>> {
        use MainAlphaSubmissionKind::*;

        if !eye.iter().all(|v| v.is_finite())
            || self
                .initial_keys
                .iter()
                .any(|key| !key.distance.is_finite())
        {
            return None;
        }
        let keys: Vec<_> = self
            .initial_keys
            .into_iter()
            .map(LiveSortKey::new)
            .collect();
        let mut queue = AlphaQueue::default();
        for submission in self.submissions {
            let key = keys.get(submission.key_index)?;
            let incoming = match submission.kind {
                SortedRigid {
                    atomic,
                    local_sphere_center,
                    live_flags,
                } => {
                    let world = atomic.world_transform();
                    let mat = world.matrix();
                    let basis = std::array::from_fn(|i| [mat[0][i], mat[1][i], mat[2][i]]);
                    SortKey::from_point(
                        live_flags,
                        rigid_sort_point(local_sphere_center, basis),
                        eye,
                    )
                }
                SortedSkin {
                    lead_atomic,
                    lead,
                    opacity,
                } => {
                    let source = lead_atomic
                        .inner::<CoreEntity>()
                        .user_data::<Pal5SkinAtomicSource>()?;
                    if source.atomic_index != lead.atomic_index || !opacity.is_finite() {
                        return None;
                    }
                    let point = Pal5SkinAtomicSource::live_packet_point(&lead_atomic)?;
                    lead.replay_key(opacity, SkinPacketPoint::from_translation(point), eye)?
                }
                Append => {
                    queue.append(key, submission.draws);
                    continue;
                }
            };
            if !incoming.distance.is_finite() {
                return None;
            }
            queue.submit_sorted(key, incoming, submission.draws);
        }
        Some(queue)
    }
}

impl AlphaQueue<Vec<MainAlphaDraw>> {
    /// Project a complete producer stream onto the backend's fallback
    /// candidates. A submission with no surviving draws still enters the
    /// queue with an empty payload, so it can mutate keys and insertion order.
    pub fn project_main(
        mut self,
        candidates: &mut dyn ExactSizeIterator<Item = MainTransparentDraw<'_>>,
    ) -> Option<Vec<usize>> {
        let count = candidates.len();
        let mut pending = HashMap::with_capacity(count);
        for (index, candidate) in candidates.enumerate() {
            let id = (candidate.entity?.ptr_value(), candidate.object_index);
            if pending.insert(id, index).is_some() {
                return None;
            }
        }
        let mut order = Vec::with_capacity(count);
        for draw in self.drain().flatten() {
            order.push(pending.remove(&(draw.entity.ptr_value(), draw.object_index))?);
        }
        pending.is_empty().then_some(order)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn submit_unique<T>(queue: &mut AlphaQueue<T>, key: SortKey, entry: T) {
        queue.submit_sorted(&LiveSortKey::new(key), key, entry);
    }

    #[test]
    fn live_skin_submission_uses_the_matching_leads_modelling_transform() {
        use crate::loaders::dff::{
            Pal5ClumpPlacementSource, Pal5ClumpRootSource, Pal5SkinClumpSource,
        };
        use radiance::math::{Mat44, Transform, Vec3};

        let container = CoreEntity::create("model".into(), true);
        let root = CoreEntity::create("root".into(), true);
        let draw = CoreEntity::create("skin".into(), true);
        let rigid = CoreEntity::create("rigid".into(), true);
        root.attach(draw.clone());
        container.attach(root.clone());
        let move_model = |x| {
            container
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(x, 0., 0.));
            container.update_world_transform(&Transform::new());
        };
        draw.inner::<CoreEntity>()
            .set_user_data(Some(Rc::new(Pal5SkinAtomicSource {
                clump: Rc::new(Pal5SkinClumpSource {
                    clump_index: 0,
                    atomics: Box::new([]),
                    placement: Some(Pal5ClumpPlacementSource {
                        container: Rc::downgrade(&container.transform()),
                        root: Some(Pal5ClumpRootSource {
                            frame_index: 3,
                            authored_local: Mat44::new_identity(),
                            current_local: Rc::downgrade(&root.transform()),
                        }),
                        skin_in_modelling_space: true,
                    }),
                }),
                atomic_index: 0,
                frame_index: 3,
                geometry_index: 0,
            })));
        let payload = |entity: &ComRc<IEntity>| {
            vec![MainAlphaDraw {
                entity: entity.clone(),
                object_index: Some(0),
            }]
        };
        let order = |atomic_index| {
            MainAlphaStream {
                initial_keys: vec![SortKey::new(0, 0.); 2],
                submissions: vec![
                    MainAlphaSubmission {
                        key_index: 0,
                        kind: MainAlphaSubmissionKind::SortedRigid {
                            atomic: rigid.clone(),
                            local_sphere_center: [4., 0., 0.],
                            live_flags: 0,
                        },
                        draws: payload(&rigid),
                    },
                    MainAlphaSubmission {
                        key_index: 1,
                        kind: MainAlphaSubmissionKind::SortedSkin {
                            lead_atomic: draw.clone(),
                            lead: SkinPacketLead {
                                atomic_index,
                                flags: 0,
                            },
                            opacity: 0.5,
                        },
                        draws: payload(&draw),
                    },
                ],
            }
            .evaluate([0.; 3])
            .map(|mut queue| {
                queue
                    .drain()
                    .flatten()
                    .map(|d| d.entity.ptr_value())
                    .collect::<Vec<_>>()
            })
        };
        move_model(6.);
        assert_eq!(order(0), Some(vec![draw.ptr_value(), rigid.ptr_value()]));
        move_model(4.);
        assert_eq!(order(0), Some(vec![rigid.ptr_value(), draw.ptr_value()]));
        assert_eq!(order(1), None);
    }

    #[test]
    fn rigid_sort_point_preserves_native_pairwise_rounding() {
        let basis = [[1., 0., 0.], [1e8, 1., 0.], [-1e8, 0., 0.5], [1., 2., 3.]];
        assert_eq!(rigid_sort_point([1., 1., 1.], basis), [2., 3., 3.5]);
    }

    #[test]
    fn mingzhou_rigid_sphere_sorts_ahead_of_neighbor_but_frame_origin_does_not() {
        let basis = [
            [0.43251032, 0., -0.55041504],
            [0., 0.7, 0.],
            [0.55041504, 0., 0.43251032],
            [10223.881, -19.832314, 8782.759],
        ];
        let point = rigid_sort_point([-1217.1775, 0.00026466468, -303.54874], basis);
        let eye = [6396., 346., 4310.];
        let sphere = SortKey::from_point(0x25000800, point, eye);
        let origin = SortKey::from_point(0x25000800, basis[3], eye);
        let neighbor = SortKey::from_point(0, [10084.388, -16.332314, 8913.864], eye);
        assert_eq!(sphere.distance(), 5922.6807);
        assert_eq!(neighbor.distance(), 5910.21875);

        let replay = |key| {
            let mut queue = AlphaQueue::default();
            submit_unique(&mut queue, key, "offset sphere");
            submit_unique(&mut queue, neighbor, "neighbor");
            queue.drain().collect::<Vec<_>>()
        };
        assert_eq!(replay(sphere), ["offset sphere", "neighbor"]);
        assert_eq!(replay(origin), ["neighbor", "offset sphere"]);
    }

    #[test]
    fn shushan_recovery_replay_changes_with_refreshed_spheres_at_fixed_eye() {
        let eye = [4403., 86., 2654.];
        let live: [_; 3] = std::array::from_fn(|_| LiveSortKey::new(SortKey::new(0, 0.)));
        let mut queue = AlphaQueue::default();
        let mut replay = |centers: [[f32; 2]; 3]| {
            for (arrival, ([x, z], live)) in centers.into_iter().zip(&live).enumerate() {
                let key = SortKey::from_point(0x25000000, [x, 42.785645, z], eye);
                queue.submit_sorted(live, key, arrival);
            }
            queue.drain().collect::<Vec<_>>()
        };
        // The three collocated atomics arrive in the same order in both
        // captures; the second capture ties the first and last arrivals.
        assert_eq!(
            replay([
                [547.0465, 2231.8613],
                [545.6062, 2232.9705],
                [545.35675, 2231.163]
            ]),
            [2, 1, 0]
        );
        assert_eq!(
            replay([
                [546.3998, 2232.9768],
                [544.9613, 2231.8655],
                [546.6462, 2231.1653]
            ]),
            [1, 0, 2]
        );
    }

    #[test]
    fn immediate_skin_dispatch_precedes_admission_and_may_also_replay() {
        let atomics = [ModelAtomic {
            has_skin_binding: true,
            skinned: true,
            flags: 0,
            opacity: 1.,
        }];
        let lead = SkinPacketLead::from_model_atomics(&atomics).unwrap();
        let point = SkinPacketPoint::from_translation([3., 4., 0.]);
        let live = LiveSortKey::new(SortKey::new(0, 0.));
        let opacity = Cell::new(1.);
        let mut immediate = Vec::new();
        let mut queue = AlphaQueue::default();
        queue.submit_skin(
            "retained packet",
            |packet| {
                immediate.push(*packet);
                opacity.set(0.95);
            },
            |_| {
                lead.replay_key(opacity.get(), point, [0.; 3])
                    .map(|key| (live.clone(), key))
            },
        );
        queue.submit_skin(
            "immediate only",
            |packet| {
                immediate.push(*packet);
                opacity.set(1.);
            },
            |_| {
                lead.replay_key(opacity.get(), point, [0.; 3])
                    .map(|key| (live.clone(), key))
            },
        );
        assert_eq!(immediate, ["retained packet", "immediate only"]);
        assert_eq!(queue.drain().collect::<Vec<_>>(), ["retained packet"]);
    }

    #[test]
    fn sorted_insert_reads_current_atomic_key_without_reordering_existing_slots() {
        let shared = LiveSortKey::new(SortKey::new(0, 2.));
        let mut queue = AlphaQueue::default();
        queue.append(&shared, "first shared submission");
        queue.append(&LiveSortKey::new(SortKey::new(0, 20.)), "direct far append");
        queue.submit_sorted(&shared, SortKey::new(0, 30.), "second shared submission");
        shared.set(SortKey::new(PRIORITY, 30.));
        submit_unique(&mut queue, SortKey::new(PRIORITY, 2.), "priority");
        assert_eq!(
            queue.drain().collect::<Vec<_>>(),
            [
                "first shared submission",
                "second shared submission",
                "priority",
                "direct far append"
            ],
        );
    }

    #[test]
    fn draw_admission_must_not_remove_a_sort_key_publication() {
        let replay = |publish_hidden| {
            let lead = LiveSortKey::new(SortKey::new(0, 2.));
            let mut queue = AlphaQueue::default();
            queue.append(&lead, Some("visible append"));
            if publish_hidden {
                queue.submit_skin(None, |_| {}, |_| Some((lead.clone(), SortKey::new(0, 30.))));
            }
            submit_unique(&mut queue, SortKey::new(0, 20.), Some("visible rigid"));
            queue.drain().flatten().collect::<Vec<_>>()
        };
        assert_eq!(replay(true), ["visible append", "visible rigid"]);
        assert_eq!(replay(false), ["visible rigid", "visible append"]);
    }

    #[test]
    fn main_projection_uses_instance_identity_after_hidden_publications() {
        use radiance::scene::CoreEntity;

        let left = CoreEntity::create("same mesh".into(), true);
        let right = CoreEntity::create("same mesh".into(), true);
        let candidate = |entity, entity_index, object_index| MainTransparentDraw {
            entity: Some(entity),
            entity_index,
            object_index,
        };
        let fallback = [
            candidate(&right, 4, None),
            candidate(&left, 9, Some(0)),
            candidate(&left, 9, Some(1)),
        ];
        let left_draws = [
            MainAlphaDraw {
                entity: left.clone(),
                object_index: Some(0),
            },
            MainAlphaDraw {
                entity: left.clone(),
                object_index: Some(1),
            },
        ];
        let right_draw = MainAlphaDraw {
            entity: right.clone(),
            object_index: None,
        };
        let build_queue = |left_draws: Vec<_>| {
            let lead = LiveSortKey::new(SortKey::new(0, 2.));
            let mut queue = AlphaQueue::default();
            queue.append(&lead, left_draws);
            queue.submit_sorted(&lead, SortKey::new(0, 30.), vec![]);
            submit_unique(&mut queue, SortKey::new(0, 20.), vec![right_draw.clone()]);
            queue
        };
        assert_eq!(
            build_queue(left_draws.to_vec()).project_main(&mut fallback.into_iter()),
            Some(vec![1, 2, 0]),
        );
        assert_eq!(
            build_queue(vec![left_draws[0].clone()]).project_main(&mut fallback.into_iter()),
            None
        );
        assert_eq!(
            build_queue(vec![
                left_draws[0].clone(),
                left_draws[0].clone(),
                left_draws[1].clone()
            ])
            .project_main(&mut fallback.into_iter()),
            None,
        );
    }

    #[test]
    fn draining_a_view_preserves_the_atomic_key_for_a_later_append() {
        let atomic_key = LiveSortKey::new(SortKey::new(0, 0.));
        let mut queue = AlphaQueue::default();
        queue.submit_sorted(&atomic_key, SortKey::new(0, 12.), "main");
        assert_eq!(queue.drain().collect::<Vec<_>>(), ["main"]);

        queue.append(&atomic_key, "mirror append");
        submit_unique(&mut queue, SortKey::new(0, 4.), "near");
        submit_unique(&mut queue, SortKey::new(0, 20.), "far");
        assert_eq!(
            queue.drain().collect::<Vec<_>>(),
            ["far", "mirror append", "near"]
        );
    }

    #[test]
    fn shenjiang_republishes_identical_sort_points_from_each_view_eye() {
        let mirror = [2406.0056, -112.18489, 4577.5234];
        let main = [2406.0056, 114.18489, 4577.5234];
        let rigid = [1944.7417, 2.0665083, 4640.2583];
        let skin = [2218.5393, 0.14829063, 4487.0225];
        let rigid_keys = [mirror, main].map(|eye| SortKey::from_point(0, rigid, eye));
        let skin_keys = [mirror, main].map(|eye| SortKey::from_point(0, skin, eye));
        assert_eq!(rigid_keys.map(|key| key.distance()), [479.33286, 478.7985]);
        assert_eq!(skin_keys.map(|key| key.distance()), [236.54175, 237.35207]);

        let shared = LiveSortKey::new(SortKey::new(0, 0.));
        let mut queue = AlphaQueue::default();
        let between = SortKey::new(0, 479.1);
        for (key, expected) in rigid_keys.into_iter().zip([
            ["shared rigid", "synthetic competitor"],
            ["synthetic competitor", "shared rigid"],
        ]) {
            queue.submit_sorted(&shared, key, "shared rigid");
            submit_unique(&mut queue, between, "synthetic competitor");
            assert_eq!(queue.drain().collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn packet_placement_applies_modelling_basis_then_adds_modelling_origin() {
        let mut point = SkinPacketPoint::from_first_placement(
            [-2., -3., -4.],
            [[0., 0., 2., 10.], [0., 1., 0., 20.], [-2., 0., 0., 30.]],
        );
        assert_eq!(point.translation(), [2., 17., 34.]);
        point.set_field_position([30., -12., 10.]);
        assert_eq!(point.translation(), [30., -12., 10.]);
        point.set_field_position([0.000_000_01, 0., 0.]);
        assert_eq!(point.translation(), [0.; 3]);
    }

    #[test]
    fn rebuild_places_opaque_skin_first_and_keeps_matfx_and_companions_separate() {
        let skin = ModelAtomic {
            has_skin_binding: true,
            skinned: true,
            flags: 0,
            opacity: 1.,
        };
        let rigid = ModelAtomic {
            skinned: false,
            ..skin
        };
        let atomics = [
            skin,
            ModelAtomic {
                flags: BLENDED,
                ..skin
            },
            skin,
            ModelAtomic {
                flags: BLENDED,
                ..skin
            },
            rigid,
            rigid,
            rigid,
            ModelAtomic {
                flags: SECONDARY_MODEL_LIST,
                ..skin
            },
        ];
        let packet = SkinPacketLists::from_clump_atomics(
            &atomics,
            ClumpOrder::CloneOfStreamRead,
            ModelListMode::Ordinary,
            |i| PacketAtomicRouting {
                first_material_matfx: (i == 1).then_some(3),
                has_particle_binding: i == 5,
                ready: true,
            },
        );
        assert_eq!(
            packet
                .draw_candidates(false, SkinDrawPhase::Immediate)
                .collect::<Vec<_>>(),
            [6, 4, 5, 2, 0]
        );
        assert_eq!(
            packet
                .draw_candidates(false, SkinDrawPhase::Replay)
                .collect::<Vec<_>>(),
            [6, 4, 5, 3, 1]
        );
        assert_eq!(
            packet
                .draw_candidates(true, SkinDrawPhase::Replay)
                .collect::<Vec<_>>(),
            [7]
        );
    }

    #[test]
    fn native_distance_rounding_keeps_arrival_order_for_distinct_points() {
        let mut queue = AlphaQueue::default();
        submit_unique(
            &mut queue,
            SortKey::from_point(0, [1., 0., 0.], [0.; 3]),
            "first",
        );
        submit_unique(
            &mut queue,
            SortKey::from_point(0, [1.00001, 0., 0.], [0.; 3]),
            "second",
        );
        assert_eq!(queue.drain().collect::<Vec<_>>(), ["first", "second"]);
        let captured = SortKey::from_point(0, [4531., 5.208984375, 2492.], [4403., 86., 2654.]);
        assert_eq!(captured.distance, 221.70249938964844_f32);
    }

    #[test]
    fn mingzhou_mixed_tie_preserves_rigid_before_skin_arrival() {
        let sphere = [6123.122, 311.91708, 4372.];
        let packet = [5845., 300.00098, 4080.];
        let replay = |eye, skin_first| {
            let rigid = SortKey::from_point(0, sphere, eye);
            let skin = SortKey::from_point(0, packet, eye);
            let mut queue = AlphaQueue::default();
            let submit_skin = |queue: &mut AlphaQueue<_>| {
                queue.submit_skin("skin", |_| {}, |_| Some((LiveSortKey::new(skin), skin)));
            };
            if skin_first {
                submit_skin(&mut queue);
            }
            submit_unique(&mut queue, rigid, "rigid");
            if !skin_first {
                submit_skin(&mut queue);
            }
            (
                rigid.distance(),
                skin.distance(),
                queue.drain().collect::<Vec<_>>(),
            )
        };
        let above = [6158.8726, 335.8403, 4061.0405];
        let tie = [6157.494, 335.78125, 4059.5928];
        let below = [6156.115, 335.72217, 4058.1453];
        assert_eq!(replay(above, false).2, ["skin", "rigid"]);
        assert_eq!(replay(below, false).2, ["rigid", "skin"]);
        assert_eq!(
            replay(tie, false),
            (315.2142, 315.2142, vec!["rigid", "skin"])
        );
        assert_eq!(replay(tie, true).2, ["skin", "rigid"]);
    }

    #[test]
    fn selected_secondary_list_replaces_the_ordinary_lists_in_both_calls() {
        let entry = |source_index, flags, ready| PacketAtomic {
            source_index,
            ready,
            atomic: ModelAtomic {
                has_skin_binding: true,
                skinned: true,
                flags,
                opacity: 1.,
            },
        };
        let mut packet = SkinPacketLists {
            rigid_companions: [entry(1, 0, true)].into(),
            ordinary_skin: [[entry(2, 0, true)].into(), [entry(3, BLENDED, true)].into()],
            secondary_skin: vec![entry(4, 0, true), entry(5, BLENDED, true)],
        };
        for (phase, expected) in [
            (SkinDrawPhase::Immediate, [1, 2]),
            (SkinDrawPhase::Replay, [1, 3]),
        ] {
            assert_eq!(
                packet.draw_candidates(false, phase).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(
                packet.draw_candidates(true, phase).collect::<Vec<_>>(),
                [4, 5]
            );
        }
        packet.ordinary_skin[1] = [entry(6, 0, false)].into();
        assert_eq!(
            packet
                .draw_candidates(false, SkinDrawPhase::Immediate)
                .collect::<Vec<_>>(),
            [1]
        );
        packet.secondary_skin = vec![entry(6, 0, false)];
        assert!(
            packet
                .draw_candidates(true, SkinDrawPhase::Replay)
                .next()
                .is_none()
        );
    }

    #[test]
    fn clump_collection_filters_before_selecting_a_lead_in_native_order() {
        let skin = ModelAtomic {
            has_skin_binding: true,
            skinned: true,
            flags: 0,
            opacity: 1.,
        };
        let atomics = [
            skin,
            ModelAtomic {
                skinned: false,
                flags: PRIORITY,
                ..skin
            },
            ModelAtomic {
                flags: SECONDARY_MODEL_LIST | PRIORITY,
                ..skin
            },
            skin,
            ModelAtomic { flags: 7, ..skin },
            ModelAtomic {
                flags: FLAGGED_MODEL_ADMISSION,
                ..skin
            },
            ModelAtomic {
                flags: FLAGGED_MODEL_ADMISSION | SECONDARY_MODEL_LIST,
                ..skin
            },
        ];
        for (order, expected) in [
            (ClumpOrder::StreamRead, [3, 1, 0]),
            (ClumpOrder::CloneOfStreamRead, [0, 1, 3]),
        ] {
            let indices = collected_atomic_indices(
                &atomics,
                order,
                ModelListMode::Ordinary,
                ModelAtomicList::Primary,
            );
            assert_eq!(indices.collect::<Vec<_>>(), expected);
            let lead = SkinPacketLead::from_clump_atomics(&atomics, order, ModelListMode::Ordinary)
                .unwrap();
            assert_eq!(lead.atomic_index, expected[0]);
            assert!(
                lead.replay_key(1., SkinPacketPoint::default(), [0.; 3])
                    .is_some()
            );
        }
        assert_eq!(
            collected_atomic_indices(
                &atomics,
                ClumpOrder::StreamRead,
                ModelListMode::FlaggedOnly,
                ModelAtomicList::Primary
            )
            .collect::<Vec<_>>(),
            [5],
        );
        assert_eq!(
            collected_atomic_indices(
                &atomics,
                ClumpOrder::StreamRead,
                ModelListMode::FlaggedOnly,
                ModelAtomicList::Secondary
            )
            .collect::<Vec<_>>(),
            [6],
        );
    }

    #[test]
    fn secondary_members_do_not_choose_or_promote_the_primary_skin_lead() {
        let skin = ModelAtomic {
            has_skin_binding: true,
            skinned: true,
            flags: 0,
            opacity: 1.,
        };
        let atomics = [
            ModelAtomic {
                flags: SECONDARY_MODEL_LIST | 4,
                ..skin
            },
            ModelAtomic {
                flags: SECONDARY_MODEL_LIST | PRIORITY,
                ..skin
            },
            skin,
        ];
        let order = ClumpOrder::CloneOfStreamRead;
        let mode = ModelListMode::Ordinary;
        assert_eq!(
            collected_atomic_indices(&atomics, order, mode, ModelAtomicList::Secondary)
                .collect::<Vec<_>>(),
            [1],
        );
        let lead = SkinPacketLead::from_clump_atomics(&atomics, order, mode).unwrap();
        assert_eq!(lead.atomic_index, 2);
        assert!(
            lead.replay_key(1., SkinPacketPoint::default(), [0.; 3])
                .is_none()
        );
    }

    #[test]
    fn collection_rebuild_gate_reads_secondary_flags_of_primary_members_only() {
        let skin = ModelAtomic {
            has_skin_binding: true,
            skinned: true,
            flags: REQUEST_SKIN_REBUILD,
            opacity: 1.,
        };
        let atomics = [
            skin,
            ModelAtomic {
                flags: SECONDARY_MODEL_LIST,
                ..skin
            },
        ];
        let lead = |model, saved: [u32; 2]| {
            SkinPacketLead::after_clump_collection(
                &atomics,
                ClumpOrder::StreamRead,
                ModelListMode::Ordinary,
                model,
                |i| saved[i],
            )
        };
        assert!(lead(false, [0, REQUEST_SKIN_REBUILD]).is_none());
        assert_eq!(
            lead(false, [REQUEST_SKIN_REBUILD, 0]).unwrap().atomic_index,
            0
        );
        assert_eq!(lead(true, [0; 2]).unwrap().atomic_index, 0);
    }

    #[test]
    fn mixed_queue_preserves_append_and_passes_equal_keys() {
        let mut queue = AlphaQueue::default();
        submit_unique(&mut queue, SortKey::new(0, 2.), 'a');
        queue.append(&LiveSortKey::new(SortKey::new(0, 9.)), 'b');
        submit_unique(&mut queue, SortKey::new(0, 5.), 'c');
        submit_unique(&mut queue, SortKey::new(0, 5.), 'd');
        submit_unique(&mut queue, SortKey::new(PRIORITY, 1.), 'e');
        assert_eq!(queue.drain().collect::<String>(), "ecdab");
        assert_eq!(queue.drain().next(), None);
    }

    #[test]
    fn later_rigid_split_promotes_replay_without_promoting_lead_priority() {
        let opaque = ModelAtomic {
            has_skin_binding: true,
            skinned: true,
            flags: 0,
            opacity: 1.,
        };
        let rigid_split = ModelAtomic {
            has_skin_binding: true,
            skinned: false,
            flags: PRIORITY,
            opacity: 1.,
        };
        let tinted = ModelAtomic {
            opacity: 0.98,
            ..opaque
        };
        let eye = [0.; 3];
        let point = SkinPacketPoint::from_translation([3., 4., 0.]);
        assert!(SkinPacketLead::from_model_atomics(&[rigid_split]).is_none());
        let lead = SkinPacketLead::from_model_atomics(&[rigid_split, opaque, tinted]).unwrap();
        assert_eq!(lead.atomic_index, 1);
        assert!(lead.replay_key(opaque.opacity, point, eye).is_none());
        assert!(lead.replay_key(tinted.opacity, point, eye).is_some());

        let lead = SkinPacketLead::from_model_atomics(&[opaque, rigid_split]).unwrap();
        let key = lead.replay_key(opaque.opacity, point, eye).unwrap();
        let mut queue = AlphaQueue::default();
        submit_unique(&mut queue, SortKey::new(PRIORITY, 1.), "priority");
        submit_unique(&mut queue, SortKey::new(0, 4.), "near");
        submit_unique(&mut queue, key, "packet");
        assert_eq!(
            queue.drain().collect::<Vec<_>>(),
            ["priority", "packet", "near"]
        );
        assert_eq!(opaque.ordinary_skin_phase(), Some(SkinDrawPhase::Immediate));
        assert_eq!(tinted.ordinary_skin_phase(), Some(SkinDrawPhase::Replay));
    }

    #[test]
    fn ordinary_skin_phase_respects_both_opacity_boundaries() {
        let original = ModelAtomic {
            has_skin_binding: true,
            skinned: true,
            flags: 0,
            opacity: 1.,
        };
        for (flags, opacity, phase) in [
            (BLENDED, 0.1_f32.next_down(), None),
            (0, 0.1, Some(SkinDrawPhase::Replay)),
            (0, 0.99_f32.next_down(), Some(SkinDrawPhase::Replay)),
            (0, 0.99, Some(SkinDrawPhase::Immediate)),
            (PRIORITY, 0.99, Some(SkinDrawPhase::Replay)),
            (SUPPRESSED_IN_ORDINARY_PACKET | BLENDED, 1., None),
        ] {
            assert_eq!(
                ModelAtomic {
                    flags,
                    opacity,
                    ..original
                }
                .ordinary_skin_phase(),
                phase
            );
        }
        let companion = ModelAtomic {
            skinned: false,
            opacity: 0.,
            ..original
        };
        assert!(companion.draws_as_ordinary_rigid_companion());
        assert!(
            !ModelAtomic {
                flags: SUPPRESSED_IN_ORDINARY_PACKET,
                ..companion
            }
            .draws_as_ordinary_rigid_companion()
        );
    }

    #[test]
    fn plain_pair_inherits_first_alpha_function_then_leaves_greater_equal() {
        let atomic = ModelAtomic {
            has_skin_binding: true,
            skinned: true,
            flags: PRIORITY | BLENDED,
            opacity: 1.,
        };
        let path = SkinAlphaPath::PlainMultiInfluence;
        assert_eq!(
            atomic.ordinary_skin_alpha_split(path, true, false),
            Some(SkinAlphaSplit {
                first: SkinAlphaTest::Disabled,
                second: SkinAlphaTest::LessEqual(250),
            })
        );
        let tested = Some(SkinAlphaSplit {
            first: SkinAlphaTest::GreaterEqual(250),
            second: SkinAlphaTest::LessEqual(250),
        });
        assert_eq!(atomic.ordinary_skin_alpha_split(path, true, true), tested);
        let tagged = ModelAtomic {
            flags: atomic.flags | ALPHA_TEST,
            ..atomic
        };
        assert_eq!(tagged.ordinary_skin_alpha_split(path, true, false), tested);
        assert_eq!(
            tagged.ordinary_skin_alpha_split(path, false, false),
            Some(SkinAlphaSplit {
                first: SkinAlphaTest::Disabled,
                second: SkinAlphaTest::Disabled,
            })
        );
    }

    #[test]
    fn replay_admission_does_not_imply_paired_draws() {
        let atomic = ModelAtomic {
            has_skin_binding: true,
            skinned: true,
            flags: PRIORITY,
            opacity: 0.99,
        };
        let gated = SkinAlphaPath::OpacityGatedPlainMultiInfluence;
        assert_eq!(atomic.ordinary_skin_phase(), Some(SkinDrawPhase::Replay));
        assert_eq!(atomic.ordinary_skin_alpha_split(gated, true, false), None);
        assert!(
            atomic
                .ordinary_skin_alpha_split(SkinAlphaPath::PlainMultiInfluence, true, false)
                .is_some()
        );
        let above = ModelAtomic {
            opacity: atomic.opacity.next_up(),
            ..atomic
        };
        assert!(
            above
                .ordinary_skin_alpha_split(gated, true, false)
                .is_some()
        );
        assert_eq!(
            above.ordinary_skin_alpha_split(SkinAlphaPath::Unpaired, true, false),
            None
        );
        assert_eq!(
            ModelAtomic {
                flags: BLENDED,
                ..above
            }
            .ordinary_skin_alpha_split(gated, true, false),
            None
        );
    }

    #[test]
    fn rebuild_requires_a_bound_first_atomic_and_no_bound_bypass() {
        let skin = ModelAtomic {
            has_skin_binding: true,
            skinned: true,
            flags: 0,
            opacity: 1.,
        };
        let unbound = ModelAtomic {
            has_skin_binding: false,
            ..skin
        };
        let bypass = ModelAtomic {
            flags: BYPASS_SKIN_REBUILD,
            ..skin
        };
        assert!(SkinPacketLead::from_model_atomics(&[unbound, skin]).is_none());
        assert!(SkinPacketLead::from_model_atomics(&[skin, bypass]).is_none());
        let unbound_bypass = ModelAtomic {
            has_skin_binding: false,
            ..bypass
        };
        let lead = SkinPacketLead::from_model_atomics(&[skin, unbound_bypass]).unwrap();
        assert_eq!(lead.atomic_index, 0);
    }
}
