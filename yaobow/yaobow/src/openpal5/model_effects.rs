use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use fileformats::pal5::special_effect::{ModelEffectChild, indexed_model_effect_record};
use radiance::{
    comdef::{IEntity, IEntityExt, IStaticMeshComponent, IUvAnimationComponent},
    components::{mesh::StaticMeshComponent, uv_anim::UvAnimationComponent},
    math::{Mat44, Transform, Vec3},
    rendering::{BlendMode, DepthMode, MaterialDef, ShaderProgram},
    scene::CoreEntity,
};
use shared::openpal5::asset_loader::AssetLoader;

use super::context::point_light::find_socket_anchor;

const PREQUEL_TITLE_SHIP: i32 = 13581;

struct Effect(Vec<Child>, f32);

impl Effect {
    fn load(
        loader: &AssetLoader,
        actor: &ComRc<IEntity>,
        actor_model: i32,
        defer_translucent: bool,
        table: &[u8],
        id: u32,
    ) -> Result<Self> {
        let record = indexed_model_effect_record(table, id)
            .context("unsupported or malformed effect (expected a model-only type-3 record)")?;
        ensure!(!record.children.is_empty(), "empty model effect");
        let children = record
            .children
            .into_iter()
            .map(|spec| Child::load(loader, actor, actor_model, defer_translucent, spec))
            .collect::<Result<_>>()?;
        Ok(Self(children, record.duration))
    }

    fn stop(&mut self) {
        for child in &mut self.0 {
            for instance in &mut child.instances {
                instance.hide();
            }
        }
    }

    fn update(&mut self, elapsed: f32) {
        for child in &mut self.0 {
            let elapsed = elapsed - child.spec.start_delay;
            if elapsed < 0. {
                continue;
            }
            let count = child.instances.len();
            let newest = if child.spec.repeat_interval > 0. {
                (elapsed / child.spec.repeat_interval).floor() as usize
            } else {
                0
            };
            for (slot, instance) in child.instances.iter_mut().enumerate() {
                let behind = (newest % count + count - slot) % count;
                let Some(spawn) = newest.checked_sub(behind) else {
                    continue;
                };
                let age = elapsed - spawn as f32 * child.spec.repeat_interval;
                if child.spec.duration > 0. && age >= child.spec.duration {
                    instance.hide();
                } else {
                    instance.show(&child.spec, spawn, age);
                }
            }
        }
    }
}

pub(super) struct MountedModelEffect {
    pub(super) id: u32,
    effect: Effect,
    mounts: Vec<(ComRc<IEntity>, ComRc<IEntity>)>,
    elapsed: f32,
}

impl MountedModelEffect {
    pub(super) fn load(
        loader: &AssetLoader,
        actor: &ComRc<IEntity>,
        actor_model: i32,
        defer_translucent: bool,
        table: &[u8],
        id: u32,
    ) -> Result<Self> {
        let mut effect = Effect::load(loader, actor, actor_model, defer_translucent, table, id)?;
        let mounts = effect
            .0
            .iter()
            .map(|child| {
                let mount = CoreEntity::create(String::new(), true);
                mount.set_name(&format!("pal5-npc-effect-{:p}", mount.ptr_value()));
                for instance in &child.instances {
                    mount.attach(instance.entity.clone());
                }
                child.anchor.attach(mount.clone());
                (child.anchor.clone(), mount)
            })
            .collect();
        effect.update(0.);
        Ok(Self {
            id,
            effect,
            mounts,
            elapsed: 0.,
        })
    }

    pub(super) fn advance(&mut self, dt: f32) -> bool {
        self.elapsed += dt.max(0.);
        if self.effect.1 > 0. && self.elapsed >= self.effect.1 {
            return false;
        }
        self.effect.update(self.elapsed);
        true
    }
}

impl Drop for MountedModelEffect {
    fn drop(&mut self) {
        self.effect.stop();
        for (anchor, mount) in &self.mounts {
            anchor.inner::<CoreEntity>().detach_first(&mount.name());
        }
    }
}

struct Child {
    spec: ModelEffectChild,
    anchor: ComRc<IEntity>,
    instances: Vec<Instance>,
}

impl Child {
    fn resolve_anchor(actor: &ComRc<IEntity>, socket: u8) -> Result<ComRc<IEntity>> {
        if matches!(socket, 0 | b'*') {
            return Ok(actor.clone());
        }
        find_socket_anchor(actor, socket)
            .with_context(|| format!("{} missing effect socket {socket}", actor.name()))
    }

    fn load(
        loader: &AssetLoader,
        actor: &ComRc<IEntity>,
        actor_model: i32,
        defer_translucent: bool,
        spec: ModelEffectChild,
    ) -> Result<Self> {
        let anchor = Self::resolve_anchor(actor, spec.socket)?;
        let wake_shading = actor_model == PREQUEL_TITLE_SHIP && spec.socket == b'1';
        ensure!(
            [spec.start_delay, spec.repeat_interval, spec.duration]
                .into_iter()
                .all(|time| time.is_finite() && time >= 0.),
            "invalid timing"
        );
        let count = if spec.repeat_interval > 0. {
            (spec.duration / spec.repeat_interval).ceil() as usize
        } else {
            1
        };
        ensure!(
            (1..=4).contains(&count),
            "unsupported model effect overlap: {count}"
        );
        let instances = (0..count)
            .map(|_| Instance::load(loader, &spec, wake_shading, defer_translucent))
            .collect::<Result<_>>()?;
        Ok(Self {
            spec,
            anchor,
            instances,
        })
    }
}

struct Instance {
    entity: ComRc<IEntity>,
    base_basis: Transform,
    colored_meshes: Vec<ComRc<IStaticMeshComponent>>,
    spawn: Option<usize>,
    color: Option<[u8; 4]>,
}

impl Instance {
    fn load(
        loader: &AssetLoader,
        spec: &ModelEffectChild,
        wake_shading: bool,
        defer_translucent: bool,
    ) -> Result<Self> {
        let entity = loader.load_socket_effect_model(spec.model_id.into(), wake_shading)?;
        let roots = entity.children();
        let [clump] = roots.as_slice() else {
            anyhow::bail!("expected one clump in effect model {}", spec.model_id);
        };
        let root_transform = clump.transform();
        let mut root_transform = root_transform.borrow_mut();
        // The socket sets the origin, while the keyed pose starts from the DFF basis.
        let mut base_basis = root_transform.clone();
        base_basis.set_position(&Vec3::new(0., 0., 0.));
        root_transform.set_matrix(Mat44::new_identity());
        drop(root_transform);
        if spec.offset != [0.; 3] {
            let [x, y, z] = spec.offset;
            entity
                .inner::<CoreEntity>()
                .set_world_translation_offset(Some(Vec3::new(x, y, z)));
        }
        entity.set_visible(false);
        entity.set_enabled(false);
        let mut meshes = Vec::new();
        let keyed_color = spec.keys().any(|key| key.argb != u32::MAX);
        if keyed_color || defer_translucent {
            collect_static_meshes(&entity, &mut meshes);
        }
        if defer_translucent {
            for mesh in &meshes {
                let mesh = mesh.inner::<StaticMeshComponent>();
                for index in 0..mesh.geometry_count() {
                    let material = mesh.get_geometries()[index].material.clone();
                    if let Some(material) = deferred_effect_material(material, spec.additive_blend)
                    {
                        mesh.replace_material(index, material);
                    }
                }
            }
        }
        if keyed_color {
            ensure!(
                !meshes.is_empty()
                    && meshes.iter().all(|mesh| mesh
                        .inner::<StaticMeshComponent>()
                        .supports_color_override()),
                "no tintable meshes for model {}",
                spec.model_id
            );
        }
        Ok(Self {
            entity,
            base_basis,
            colored_meshes: if keyed_color { meshes } else { Vec::new() },
            spawn: None,
            color: None,
        })
    }

    fn hide(&mut self) {
        if self.spawn.take().is_some() {
            self.entity.set_visible(false);
            self.entity.set_enabled(false);
        }
    }

    fn show(&mut self, spec: &ModelEffectChild, spawn: usize, age: f32) {
        let spawning = self.spawn != Some(spawn);
        if spawning {
            if let Some(uv) = self
                .entity
                .get_component(IUvAnimationComponent::uuid())
                .and_then(|component| component.query_interface::<IUvAnimationComponent>())
            {
                uv.inner::<UvAnimationComponent>().restart();
            }
            self.entity.set_enabled(true);
            self.entity.set_visible(true);
            self.spawn = Some(spawn);
        }
        let (from, to, t) = spec.key_segment(age);
        let [z, x, y] = lerp(from.rotation, to.rotation, t).map(f32::to_radians);
        let [sx, sy, sz] = if spec.hold_scale {
            spec.start.scale
        } else {
            lerp(from.scale, to.scale, t)
        };
        let [tx, ty, tz] = if spec.hold_translation {
            spec.start.translation
        } else {
            lerp(from.translation, to.translation, t)
        };
        let mut pose = self.base_basis.clone();
        let translation = Vec3::new(tx, ty, tz);
        // Socket updates reapply translation on the restored clump basis before
        // the keyed rotation and scale. The spawn path applies it last.
        if !spawning {
            pose.translate_local(&translation);
        }
        // Retail takes each rotation axis from the already-rotated model basis.
        pose.rotate_axis_angle_local(&Vec3::BACK, z)
            .rotate_axis_angle_local(&Vec3::EAST, x)
            .rotate_axis_angle_local(&Vec3::UP, y)
            .scale_local(&Vec3::new(sx, sy, sz));
        if spawning {
            pose.translate_local(&translation);
        }
        self.entity
            .transform()
            .borrow_mut()
            .set_matrix(*pose.matrix());

        if !self.colored_meshes.is_empty() {
            let color = spec.color_at(age);
            if self.color != Some(color) {
                for mesh in &self.colored_meshes {
                    if !mesh
                        .inner::<StaticMeshComponent>()
                        .set_color_override(Some(color))
                    {
                        log::warn!("PAL5: cannot tint effect model {}", spec.model_id);
                    }
                }
                self.color = Some(color);
            }
        }
    }
}

fn deferred_effect_material(material: MaterialDef, additive: bool) -> Option<MaterialDef> {
    // Map the retail regular queue onto Vulkan's post-water translucent pass.
    let depth = material.depth();
    if !matches!(
        material.program(),
        ShaderProgram::Pal4Effect | ShaderProgram::Pal5PrelitLit
    ) || !matches!(
        material.blend(),
        BlendMode::AlphaBlend | BlendMode::Additive
    ) || depth != DepthMode::TestOnlyLessEqual
    {
        return None;
    }

    let mut params = *material.params();
    params.after_water = true;
    let blend = if additive {
        BlendMode::Additive
    } else {
        BlendMode::AlphaBlend
    };
    Some(
        material
            .with_blend(blend)
            .with_depth(depth)
            .with_params(params),
    )
}

fn collect_static_meshes(entity: &ComRc<IEntity>, meshes: &mut Vec<ComRc<IStaticMeshComponent>>) {
    if let Some(mesh) = entity
        .get_component(IStaticMeshComponent::uuid())
        .and_then(|component| component.query_interface::<IStaticMeshComponent>())
    {
        meshes.push(mesh);
    }
    for child in entity.children() {
        collect_static_meshes(&child, meshes);
    }
}

fn lerp<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_regular_effect_uses_record_blend_and_authored_read_only_depth() {
        for (program, authored, additive, expected) in [
            (
                ShaderProgram::Pal5PrelitLit,
                BlendMode::Additive,
                false,
                BlendMode::AlphaBlend,
            ),
            (
                ShaderProgram::Pal4Effect,
                BlendMode::AlphaBlend,
                true,
                BlendMode::Additive,
            ),
        ] {
            let material = MaterialDef::builder(program)
                .blend(authored)
                .depth(DepthMode::TestOnlyLessEqual)
                .build();
            let deferred = deferred_effect_material(material, additive).unwrap();
            assert!(deferred.params().after_water);
            assert_eq!(deferred.blend(), expected);
            assert_eq!(deferred.depth(), DepthMode::TestOnlyLessEqual);
        }
    }

    #[test]
    fn deferred_pass_leaves_cutouts_and_depth_writing_effects_in_place() {
        for (blend, depth) in [
            (BlendMode::AlphaTest, DepthMode::TestOnlyLessEqual),
            (BlendMode::AlphaBlend, DepthMode::TestWriteLessEqual),
        ] {
            let material = MaterialDef::builder(ShaderProgram::Pal4Effect)
                .blend(blend)
                .depth(depth)
                .build();
            assert!(deferred_effect_material(material, false).is_none());
        }
    }

    #[test]
    fn mounted_effect_resolves_tagged_frames_without_known_bone_ids() {
        let actor = CoreEntity::create("actor".into(), true);
        let clump = CoreEntity::create("clump".into(), true);
        actor.attach(clump.clone());
        let wake = CoreEntity::create("wake frame".into(), true);
        wake.add_tag("[@1]suffix");
        clump.attach(wake.clone());
        let passenger = CoreEntity::create("passenger frame".into(), true);
        passenger.add_tag("[@3]");
        clump.attach(passenger.clone());

        assert_eq!(
            Child::resolve_anchor(&actor, b'1').unwrap().ptr_value(),
            wake.ptr_value()
        );
        assert_eq!(
            Child::resolve_anchor(&actor, b'3').unwrap().ptr_value(),
            passenger.ptr_value()
        );
        assert_eq!(
            Child::resolve_anchor(&actor, b'*').unwrap().ptr_value(),
            actor.ptr_value()
        );
        assert!(Child::resolve_anchor(&actor, b'2').is_err());
    }
}
