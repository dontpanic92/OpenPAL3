use super::allocator::DeviceAllocator;
use super::descriptor_managers::DescriptorManager;
use super::sampler::Sampler;
#[cfg(test)]
use super::shader_cache::VulkanShaderCache;
use super::texture::VulkanTextureStore;
use super::{device::Device, shader::VulkanShader, texture::VulkanTexture};
use crate::rendering::vulkan::adhoc_command_runner::AdhocCommandRunner;
use crate::rendering::{
    AddressMode, BlendMode, ColorOverridePolicy, DepthMode, MaterialDef, MaterialKey,
    MaterialParams, ProgramHandle, ProgramSpec, SamplerDef, StageZeroAddressing,
};
use ash::vk;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone)]
pub struct VulkanMaterial {
    debug_name: String,
    uv_animation_binding: Option<String>,
    key: MaterialKey,
    program_spec: ProgramSpec,
    program_handle: ProgramHandle,
    shader: Rc<VulkanShader>,
    textures: Vec<Rc<VulkanTexture>>,
    texture_names: Vec<String>,
    samplers: Vec<Rc<Sampler>>,
    stage_zero: Option<SamplerDef>,
    stage_zero_addressing: StageZeroAddressing,
    inherited_sets: Option<Rc<InheritedAddressBindings>>,
    texture_animation: Option<Rc<TextureAnimationBindings>>,
    /// Current per-material parameters. The `tint` / `misc` fields are
    /// frozen at construction; `uv_scale` / `uv_offset` may be updated at
    /// runtime via [`update_uv_xform`] to drive UV animation (PAL4
    /// water).
    params: Cell<MaterialParams>,
    uv_draw_clock: Cell<Option<UvDrawClock>>,

    revision: Cell<u64>,
}

type AddressPair = (AddressMode, AddressMode);

pub(super) struct StageZeroAddressState(AddressPair);

impl Default for StageZeroAddressState {
    fn default() -> Self {
        Self((AddressMode::Repeat, AddressMode::Repeat))
    }
}

impl StageZeroAddressState {
    pub(super) fn clamp(&mut self) {
        self.0 = (AddressMode::Clamp, AddressMode::Clamp);
    }
}

struct InheritedAddressBindings {
    sets: RefCell<HashMap<AddressPair, vk::DescriptorSet>>,
    descriptors: Rc<DescriptorManager>,
}

impl Drop for InheritedAddressBindings {
    fn drop(&mut self) {
        for (_, set) in self.sets.get_mut().drain() {
            self.descriptors.free_per_object_descriptor_set(set);
        }
    }
}

#[derive(Clone, Copy, Default)]
struct UvDrawClock {
    elapsed: f32,
    drawn: bool,
}

impl UvDrawClock {
    fn advance(&mut self, delta: f32) -> Option<f32> {
        if !std::mem::take(&mut self.drawn) {
            return None;
        }
        self.elapsed += delta;
        Some(self.elapsed)
    }
}

#[cfg(test)]
mod tests {
    use super::UvDrawClock;

    #[test]
    fn uv_clock_only_consumes_the_delta_after_a_draw() {
        let mut clock = UvDrawClock::default();
        assert_eq!(clock.advance(0.125), None);
        assert_eq!(clock.advance(0.25), None);
        assert_eq!(clock.elapsed, 0.);

        clock.drawn = true;
        assert_eq!(clock.advance(0.0625), Some(0.0625));
        assert_eq!(clock.advance(0.5), None);
        clock.drawn = true;
        assert_eq!(clock.advance(0.125), Some(0.1875));

        clock = UvDrawClock::default();
        assert_eq!(clock.advance(0.25), None);
        assert_eq!(clock.elapsed, 0.);
    }
}

struct TextureAnimationBindings {
    frame_ms: std::num::NonZeroU32,
    frames: Vec<(vk::DescriptorSet, Rc<VulkanTexture>, Rc<Sampler>)>,
    descriptors: Rc<DescriptorManager>,
}

impl Drop for TextureAnimationBindings {
    fn drop(&mut self) {
        for (set, _, _) in &self.frames {
            self.descriptors.free_per_object_descriptor_set(*set);
        }
    }
}

impl std::fmt::Debug for VulkanMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_fmt(format_args!("VulkanMaterial: {}", &self.debug_name))
    }
}

impl VulkanMaterial {
    pub(super) fn supports_color_override(
        program: ProgramSpec,
        blend: BlendMode,
        params: &MaterialParams,
    ) -> bool {
        if !matches!(
            blend,
            BlendMode::Opaque | BlendMode::AlphaTest | BlendMode::AlphaBlend | BlendMode::Additive
        ) {
            return false;
        }
        // An authored material alpha can itself determine the original blend key.
        match program.color_override_policy() {
            ColorOverridePolicy::PrelitMultiplyAlpha => true,
            ColorOverridePolicy::MaterialTint | ColorOverridePolicy::PrelitTintFlag => {
                params.tint[3] == 1.
            }
            ColorOverridePolicy::Unsupported => false,
        }
    }

    pub(super) fn alpha_blend_variant(&self) -> Self {
        let depth = match self.key.depth {
            DepthMode::TestOnlyLessEqual => DepthMode::TestOnlyLessEqual,
            _ => DepthMode::TestOnly,
        };
        self.pipeline_variant(BlendMode::AlphaBlend, depth)
    }

    pub(super) fn pipeline_variant(&self, blend: BlendMode, depth: DepthMode) -> Self {
        let mut key = self.key;
        key.blend = blend;
        key.depth = depth;
        Self {
            debug_name: self.debug_name.clone(),
            uv_animation_binding: self.uv_animation_binding.clone(),
            key,
            program_spec: self.program_spec,
            program_handle: self.program_handle,
            shader: self.shader.clone(),
            textures: self.textures.clone(),
            texture_names: self.texture_names.clone(),
            samplers: self.samplers.clone(),
            stage_zero: self.stage_zero,
            stage_zero_addressing: self.stage_zero_addressing,
            inherited_sets: self.inherited_sets.clone(),
            texture_animation: self.texture_animation.clone(),
            params: Cell::new(self.params()),
            uv_draw_clock: Cell::new(None),
            revision: Cell::new(0),
        }
    }

    pub(super) fn update_opacity(&self, mut params: MaterialParams, opacity: f32) {
        params.tint[3] *= opacity;
        self.update_params(params);
    }

    pub(super) fn update_actor_tint(
        &self,
        mut params: MaterialParams,
        tint: Option<[f32; 3]>,
        opacity: f32,
    ) {
        if let Some(rgb) = tint {
            params.tint[0] *= rgb[0];
            params.tint[1] *= rgb[1];
            params.tint[2] *= rgb[2];
        }
        params.tint[3] *= opacity;
        self.update_params(params);
    }

    pub(super) fn update_color(
        &self,
        mut params: MaterialParams,
        color: [u8; 4],
        fade: Option<u8>,
    ) {
        if self.program_spec.color_override_policy() == ColorOverridePolicy::PrelitMultiplyAlpha {
            let authored_alpha = (params.tint[3] * 255.).round() as u16;
            let alpha = authored_alpha * u16::from(color[3]) / 255;
            params.tint = color.map(|channel| f32::from(channel) / 255.);
            params.tint[3] = f32::from(alpha) / 255.;
            params.ambient[2] = 1.;
            self.update_params(params);
            return;
        }
        params.tint = color.map(|channel| channel as f32 / 255.);
        if self.program_spec.color_override_policy() == ColorOverridePolicy::PrelitTintFlag {
            // Legacy prelit draws ignore material tint unless an instance overrides it.
            params.ambient[2] = 1.;
        }
        if let Some(byte) = fade {
            let gain = f32::from(byte) / 255.;
            params.tint[..3].fill(gain);
            params.tint[3] *= gain;
        }
        self.update_params(params);
    }

    pub(super) fn update_params(&self, params: MaterialParams) {
        let previous = self.params.get();
        if params != previous {
            if params.visibility_background != previous.visibility_background {
                super::rigid_group::invalidate_membership();
            }
            self.params.set(params);
            self.revision.set(self.revision.get().wrapping_add(1));
        }
    }

    #[cfg(test)]
    pub(super) fn new(
        def: &MaterialDef,
        device: &Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        command_runner: &Rc<AdhocCommandRunner>,
        texture_store: &mut VulkanTextureStore,
        shader_cache: &VulkanShaderCache,
        descriptor_manager: &Rc<DescriptorManager>,
    ) -> Self {
        let program = shader_cache.try_get_or_create(def.program_spec()).unwrap();
        Self::try_new(
            def,
            device,
            allocator,
            command_runner,
            texture_store,
            program,
            descriptor_manager,
        )
        .unwrap()
    }

    pub(super) fn try_new(
        def: &MaterialDef,
        device: &Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        command_runner: &Rc<AdhocCommandRunner>,
        texture_store: &mut VulkanTextureStore,
        (program_handle, shader): (ProgramHandle, Rc<VulkanShader>),
        descriptor_manager: &Rc<DescriptorManager>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let program_spec = def.program_spec();
        let stage_zero_addressing = def.stage_zero_addressing();
        if stage_zero_addressing == StageZeroAddressing::Inherited
            && (def.textures().is_empty() || def.texture_animation().is_some())
        {
            return Err("inherited stage-zero addressing requires a static texture binding".into());
        }
        let mut load_texture = |texture: &crate::rendering::texture::TextureDef| {
            texture_store
                .try_get_or_update(texture.cache_key(), || {
                    VulkanTexture::new(texture, device, allocator, command_runner)
                })
                .map_err(|error| format!("upload texture '{}': {error}", texture.name()))
        };
        let texture_names: Vec<String> = def
            .textures()
            .iter()
            .map(|t| t.name().to_string())
            .collect();
        let textures: Vec<Rc<VulkanTexture>> = def
            .textures()
            .iter()
            .map(|t| load_texture(t))
            .collect::<Result<_, _>>()?;
        // Pair each sampler with its bound texture's mip count so
        // `max_lod = mip_levels - 1` covers the chain generated in
        // `VulkanTexture::from_buffer`. Falls back to `mip_levels = 1`
        // when textures/samplers are mismatched in length (legacy
        // callers occasionally set fewer samplers than textures).
        let samplers = def
            .samplers()
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let mips = textures.get(i).map(|t| t.mip_levels()).unwrap_or(1);
                descriptor_manager
                    .sampler_cache()
                    .try_get_or_create_for(s, mips)
                    .map_err(|error| format!("create sampler for texture slot {i}: {error}"))
            })
            .collect::<Result<_, _>>()?;

        let inherited_sets = (stage_zero_addressing == StageZeroAddressing::Inherited).then(|| {
            Rc::new(InheritedAddressBindings {
                sets: RefCell::new(HashMap::new()),
                descriptors: descriptor_manager.clone(),
            })
        });
        let mut material = Self {
            debug_name: def.debug_name().to_string(),
            uv_animation_binding: def.uv_animation_binding().map(str::to_owned),
            key: def.key(),
            program_spec,
            program_handle,
            shader,
            textures,
            texture_names,
            samplers,
            stage_zero: def.samplers().first().copied(),
            stage_zero_addressing,
            inherited_sets,
            texture_animation: None,
            params: Cell::new(*def.params()),
            uv_draw_clock: Cell::new(None),
            revision: Cell::new(0),
        };
        if let Some(animation) = def.texture_animation() {
            let mut bindings = TextureAnimationBindings {
                frame_ms: animation.frame_ms,
                frames: Vec::with_capacity(animation.frames.len()),
                descriptors: descriptor_manager.clone(),
            };
            let mut binding_material = material.clone();
            for frame in animation.frames.iter() {
                let texture = load_texture(frame)?;
                let sampler = descriptor_manager
                    .sampler_cache()
                    .try_get_or_create_for(&def.samplers()[animation.slot], texture.mip_levels())
                    .map_err(|error| format!("create animated texture sampler: {error}"))?;
                binding_material.textures[animation.slot] = texture.clone();
                binding_material.samplers[animation.slot] = sampler.clone();
                let set = descriptor_manager
                    .allocate_per_object_descriptor_set(&binding_material)
                    .map_err(|error| format!("bind animated texture frame: {error}"))?;
                bindings.frames.push((set, texture, sampler));
            }
            material.texture_animation = Some(Rc::new(bindings));
        }
        Ok(material)
    }

    pub(super) fn resolve_stage_zero_set(
        &self,
        state: &mut StageZeroAddressState,
        authored_set: vk::DescriptorSet,
    ) -> vk::DescriptorSet {
        let Some(mut sampler) = self.stage_zero else {
            return authored_set;
        };
        let authored = (sampler.address_u, sampler.address_v);
        match self.stage_zero_addressing {
            StageZeroAddressing::Authored => state.0 = authored,
            StageZeroAddressing::Unbound => (),
            StageZeroAddressing::Inherited if state.0 != authored => {
                let bindings = self.inherited_sets.as_ref().unwrap();
                let mut sets = bindings.sets.borrow_mut();
                if let Some(set) = sets.get(&state.0) {
                    return *set;
                }
                (sampler.address_u, sampler.address_v) = state.0;
                let sampler = bindings
                    .descriptors
                    .sampler_cache()
                    .try_get_or_create_for(&sampler, self.textures[0].mip_levels());
                let sampler = match sampler {
                    Ok(sampler) => sampler,
                    Err(error) => {
                        log::error!(
                            "Could not create inherited sampler for {}: {error}",
                            self.debug_name
                        );
                        return authored_set;
                    }
                };
                match bindings
                    .descriptors
                    .allocate_object_set_with_stage_zero(self, Some(&sampler))
                {
                    Ok(set) => {
                        sets.insert(state.0, set);
                        return set;
                    }
                    Err(error) => log::error!(
                        "Could not bind inherited addressing for {}: {error}",
                        self.debug_name
                    ),
                }
            }
            StageZeroAddressing::Inherited => (),
        }
        authored_set
    }

    pub(super) fn animated_texture_set(&self, elapsed_ms: u64) -> Option<vk::DescriptorSet> {
        let animation = self.texture_animation.as_ref()?;
        let frame = (elapsed_ms / u64::from(animation.frame_ms.get()))
            % (animation.frames.len() as u64 + 1);
        animation
            .frames
            .get(frame.checked_sub(1)? as usize)
            .map(|(set, _, _)| *set)
    }

    pub fn debug_name(&self) -> &str {
        &self.debug_name
    }

    pub fn uv_animation_binding(&self) -> Option<&str> {
        self.uv_animation_binding.as_deref()
    }

    pub(super) fn shadow_samples_alpha(&self) -> bool {
        self.key().blend == crate::rendering::BlendMode::AlphaTest || self.params().casts_shadow
    }

    pub fn key(&self) -> &MaterialKey {
        &self.key
    }

    pub fn program_spec(&self) -> ProgramSpec {
        self.program_spec
    }

    pub fn program_handle(&self) -> ProgramHandle {
        self.program_handle
    }

    pub fn shader(&self) -> &VulkanShader {
        &self.shader
    }

    pub fn textures(&self) -> &[Rc<VulkanTexture>] {
        &self.textures
    }

    /// Per-binding texture names captured from the source `MaterialDef`
    /// at construction time. Exposed so callers (e.g. the PAL4
    /// `UvAnimationComponent` inventory dump) can answer "what texture does
    /// material X use?" without needing the original `MaterialDef`.
    pub fn texture_names(&self) -> &[String] {
        &self.texture_names
    }

    pub fn samplers(&self) -> &[Rc<Sampler>] {
        &self.samplers
    }

    pub fn params(&self) -> MaterialParams {
        self.params.get()
    }

    pub fn revision(&self) -> u64 {
        self.revision.get()
    }

    /// Stage a new UV affine for the next frame-owned material snapshot.
    /// (`scale = xy`, `offset = zw`). Used by the runtime
    /// `UvAnimComponent` to drive PAL4 water animation each tick.
    ///
    /// `tint` and `misc` are preserved from the immutable `MaterialDef`
    /// captured at construction; only the `uv_xform` slot is rewritten.
    /// Uses interior mutability so the existing `Rc<VulkanMaterial>`
    /// sharing pattern keeps working.
    pub fn update_uv_xform(&self, scale: [f32; 2], offset: [f32; 2]) {
        let mut p = self.params.get();
        p.uv_scale = scale;
        p.uv_offset = offset;
        self.params.set(p);
        self.revision.set(self.revision.get().wrapping_add(1));
    }

    pub(super) fn reset_uv_draw_clock(&self) {
        self.uv_draw_clock.set(Some(UvDrawClock::default()));
    }

    pub(super) fn advance_uv_draw_clock(&self, delta: f32) -> Option<f32> {
        let Some(mut clock) = self.uv_draw_clock.get() else {
            // A mesh can finish loading after the owning effect restarts.
            self.reset_uv_draw_clock();
            return Some(0.);
        };
        let elapsed = clock.advance(delta);
        self.uv_draw_clock.set(Some(clock));
        elapsed
    }

    pub(super) fn has_uv_draw_clock(&self) -> bool {
        self.uv_draw_clock.get().is_some()
    }

    pub(super) fn mark_uv_drawn(&self) {
        if let Some(mut clock) = self.uv_draw_clock.get() {
            clock.drawn = true;
            self.uv_draw_clock.set(Some(clock));
        }
    }
}
