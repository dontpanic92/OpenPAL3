use imgui::TextureId;

use super::imgui::ImguiRenderer;
use super::shader_cache::VulkanShaderCache;
use super::texture::VulkanTextureStore;
use super::{
    adhoc_command_runner::AdhocCommandRunner, descriptor_managers::DescriptorManager,
    device::Device, material::VulkanMaterial, render_object::VulkanRenderObject,
    texture::VulkanTexture, uniform_buffers::DynamicUniformBufferManager,
};
use crate::rendering::VideoPlayer;
use crate::rendering::{
    MaterialDef, MaterialKey, MaterialParams, RenderObjectHandle, RenderingComponent, Texture,
    VertexBuffer, factory::ComponentFactory, texture::TextureDef,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Bit-pattern view of [`MaterialParams`] so it can be a `HashMap` key.
/// Two materials with identical floats hash equal; `+0.0`/`-0.0` and NaN
/// patterns are *not* normalized (this is the desired behavior — we only
/// care about exact equality).
#[derive(Hash, Eq, PartialEq, Clone, Copy)]
struct MaterialParamsBits {
    tint: [u32; 4],
    ambient: [u32; 4],
    emissive: [u32; 4],
    light_positions: [[u32; 4]; 2],
    light_colors: [[u32; 4]; 2],
    light_ambient: [[u32; 4]; 2],
    light_attenuation: [[u32; 4]; 2],
    alpha_ref: u32,
    uv_scale: [u32; 2],
    uv_offset: [u32; 2],
    fog_exempt: bool,
    render_last: bool,
}

impl From<&MaterialParams> for MaterialParamsBits {
    fn from(p: &MaterialParams) -> Self {
        Self {
            tint: [
                p.tint[0].to_bits(),
                p.tint[1].to_bits(),
                p.tint[2].to_bits(),
                p.tint[3].to_bits(),
            ],
            ambient: p.ambient.map(f32::to_bits),
            emissive: p.emissive.map(f32::to_bits),
            light_positions: p.light_positions.map(|p| p.map(f32::to_bits)),
            light_colors: p.light_colors.map(|c| c.map(f32::to_bits)),
            light_ambient: p.light_ambient.map(|c| c.map(f32::to_bits)),
            light_attenuation: p.light_attenuation.map(|a| a.map(f32::to_bits)),
            alpha_ref: p.alpha_ref.to_bits(),
            uv_scale: [p.uv_scale[0].to_bits(), p.uv_scale[1].to_bits()],
            uv_offset: [p.uv_offset[0].to_bits(), p.uv_offset[1].to_bits()],
            fog_exempt: p.fog_exempt,
            render_last: p.render_last,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effect_material_cache_separates_fog_and_render_last_states() {
        use crate::rendering::ShaderProgram;
        let identities: Vec<_> = [(false, false), (false, true), (true, false), (true, true)]
            .into_iter()
            .map(|(fog_exempt, render_last)| {
                MaterialIdentity::from(
                    &MaterialDef::builder(ShaderProgram::Pal4Effect)
                        .params(MaterialParams {
                            fog_exempt,
                            render_last,
                            ..Default::default()
                        })
                        .build(),
                )
            })
            .collect();
        for (index, identity) in identities.iter().enumerate() {
            assert!(identities[..index].iter().all(|other| other != identity));
        }
    }

    #[test]
    fn model_colors_require_verified_blend_semantics_without_changing_actor_alpha() {
        use crate::rendering::{BlendMode, MaterialParams, ShaderProgram};
        for program in [
            ShaderProgram::TexturedNoLight,
            ShaderProgram::TexturedLightmap,
            ShaderProgram::Pal3Actor,
            ShaderProgram::Pal4Effect,
        ] {
            for blend in [
                BlendMode::Opaque,
                BlendMode::AlphaTest,
                BlendMode::AlphaBlend,
                BlendMode::Additive,
                BlendMode::Multiply,
            ] {
                let material = MaterialDef::builder(program).blend(blend).build();
                assert_eq!(
                    VulkanMaterial::supports_color_override(&material.key(), material.params()),
                    matches!(
                        program,
                        ShaderProgram::TexturedNoLight | ShaderProgram::TexturedLightmap
                    ) && !matches!(blend, BlendMode::Additive | BlendMode::Multiply)
                );
            }
        }
        let material = MaterialDef::builder(ShaderProgram::TexturedNoLight)
            .params(MaterialParams {
                tint: [1., 1., 1., 0.5],
                ..Default::default()
            })
            .build();
        assert!(!VulkanMaterial::supports_color_override(
            &material.key(),
            material.params()
        ));
    }

    #[test]
    fn material_cache_separates_inherited_quad_sampler_states() {
        use crate::rendering::{MipmapMode, SamplerDef, ShaderProgram, TextureStore};
        let texture = TextureStore::get_or_update_straight("test::quad-sampler-cache", || {
            Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
        });
        let identity = |sampler| {
            MaterialIdentity::from(
                &MaterialDef::builder(ShaderProgram::Pal3Quad)
                    .textures_with_samplers(vec![texture.clone()], vec![sampler])
                    .build(),
            )
        };
        let baseline = identity(SamplerDef::DEFAULT);
        for sampler in [
            SamplerDef {
                anisotropy: false,
                ..SamplerDef::DEFAULT
            },
            SamplerDef {
                mipmap_mode: MipmapMode::Disabled,
                ..SamplerDef::DEFAULT
            },
            SamplerDef::UI,
        ] {
            assert!(identity(sampler) != baseline);
        }
        assert!(identity(SamplerDef::default()) == baseline);
    }

    #[test]
    fn material_cache_separates_straight_and_premultiplied_textures() {
        use crate::rendering::TextureStore;
        let name = "test::material-alpha-encoding";
        let image = || {
            Some(image::RgbaImage::from_pixel(
                1,
                1,
                image::Rgba([200, 150, 100, 128]),
            ))
        };
        let straight = TextureStore::get_or_update_straight(name, image);
        let premultiplied = TextureStore::get_or_update(name, image);
        let material = |texture| {
            MaterialDef::builder(crate::rendering::ShaderProgram::Pal3Prop)
                .textures_with_samplers(
                    vec![texture],
                    vec![crate::rendering::SamplerDef::default()],
                )
                .build()
        };
        assert!(
            MaterialIdentity::from(&material(straight))
                != MaterialIdentity::from(&material(premultiplied))
        );
    }

    #[test]
    fn cvd_material_preserves_straight_color_for_native_two_pass_shader() {
        let mut tga = vec![0u8; 18];
        tga[2] = 2;
        tga[12] = 1;
        tga[14] = 1;
        tga[16] = 32;
        tga[17] = 0x28;
        tga.extend([100, 150, 200, 128]);
        let material =
            crate::rendering::Pal3PropMaterialDef::create("test::cvd-material-straight", |_| {
                Some(std::io::Cursor::new(tga))
            });
        material.textures()[0].with_image(|image| {
            let rgba = image.unwrap().get_pixel(0, 0).0;
            assert_eq!(rgba, [200, 150, 100, 128]);
            let alpha = rgba[3] as f32 / 255.;
            let blended = [rgba[0], rgba[1], rgba[2]].map(|c| c as f32 * alpha);
            for (actual, expected) in blended.iter().zip([100.39216, 75.29412, 50.19608]) {
                assert!((actual - expected).abs() < 1e-5);
            }
        });
    }

    #[test]
    fn material_cache_separates_native_colors_emission_strength_and_selected_lights() {
        let base = MaterialParams::default();
        let variants = [
            MaterialParams {
                ambient: [0.1; 4],
                ..base
            },
            MaterialParams {
                emissive: [0.2, 0.3, 0.4, 0.7],
                ..base
            },
            MaterialParams {
                emissive: [0., 0., 0., 0.7],
                ..base
            },
            MaterialParams {
                light_positions: [[0.; 4], [50., 60., 70., 1.]],
                ..base
            },
            MaterialParams {
                light_colors: [[0.; 4], [0.2, 0.3, 0.4, 1.]],
                ..base
            },
            MaterialParams {
                light_ambient: [[0.; 4], [0.2, 0.3, 0.4, 1.]],
                ..base
            },
            MaterialParams {
                light_attenuation: [[1., 0., 0., 0.], [0.01, 0.01, 0., 0.]],
                ..base
            },
        ];
        let baseline = MaterialParamsBits::from(&base);
        for params in variants {
            assert!(baseline != MaterialParamsBits::from(&params));
        }
    }
}

#[derive(Hash, Eq, PartialEq, Clone)]
struct MaterialIdentity {
    key: MaterialKey,
    texture_names: Vec<String>,
    samplers: Vec<crate::rendering::SamplerDef>,
    params: MaterialParamsBits,
    /// When `Some`, this material was explicitly opted out of cache
    /// de-duplication via `MaterialDef::make_unique`. The nonce is part
    /// of the hash key so two `make_unique`'d materials always resolve
    /// to different `VulkanMaterial` instances even when their other
    /// fields are identical.
    unique_nonce: Option<u64>,
}

impl MaterialIdentity {
    fn from(def: &MaterialDef) -> Self {
        Self {
            key: def.key(),
            texture_names: def
                .textures()
                .iter()
                .map(|t| t.cache_key().to_string())
                .collect(),
            samplers: def.samplers().to_vec(),
            params: MaterialParamsBits::from(def.params()),
            unique_nonce: def.unique_nonce(),
        }
    }
}

pub struct VulkanComponentFactory {
    instance: Rc<super::instance::Instance>,
    physical_device: ash::vk::PhysicalDevice,
    device: Rc<Device>,
    allocator: Rc<vk_mem::Allocator>,
    descriptor_manager: Rc<DescriptorManager>,
    dub_manager: Arc<DynamicUniformBufferManager>,
    command_runner: Rc<AdhocCommandRunner>,
    texture_store: RefCell<VulkanTextureStore>,
    shader_cache: Rc<VulkanShaderCache>,
    material_cache: RefCell<HashMap<MaterialIdentity, Rc<VulkanMaterial>>>,
    imgui: Rc<RefCell<ImguiRenderer>>,
}

impl ComponentFactory for VulkanComponentFactory {
    fn supports_pal4_effects(&self) -> bool {
        true
    }

    fn supports_alpha_override(&self, material: &MaterialDef) -> bool {
        material.program() == crate::rendering::ShaderProgram::Pal3Actor
    }

    fn supports_color_override(&self, material: &MaterialDef) -> bool {
        VulkanMaterial::supports_color_override(&material.key(), material.params())
    }

    fn supports_camera_clip(&self) -> bool {
        true
    }

    fn create_texture(&self, texture_def: &TextureDef) -> Box<dyn Texture> {
        Box::new(
            VulkanTexture::new(
                texture_def,
                &self.device,
                &self.allocator,
                &self.command_runner,
            )
            .unwrap(),
        )
    }

    fn create_imgui_texture(
        &self,
        buffer: &[u8],
        row_length: u32,
        width: u32,
        height: u32,
        texture_id: Option<TextureId>,
    ) -> (Box<dyn Texture>, TextureId) {
        let texture = VulkanTexture::from_buffer(
            buffer,
            row_length,
            width,
            height,
            &self.device,
            &self.allocator,
            &self.command_runner,
        )
        .unwrap();

        let descriptor_set = self
            .descriptor_manager
            .create_texture_descriptor_set(&texture);

        let texture_id = self
            .imgui
            .borrow_mut()
            .upsert_texture(texture_id, descriptor_set);
        (Box::new(texture), texture_id)
    }

    fn remove_imgui_texture(&self, texture_id: Option<TextureId>) {
        self.imgui.borrow_mut().remove_texture(texture_id);
    }

    fn create_render_object(
        &self,
        vertices: VertexBuffer,
        indices: Vec<u32>,
        material_def: &MaterialDef,
        host_dynamic: bool,
    ) -> RenderObjectHandle {
        let material = self.get_or_create_material(material_def);
        let vro = Rc::new(
            VulkanRenderObject::new(
                vertices,
                indices,
                material,
                host_dynamic,
                &self.allocator,
                &self.command_runner,
                &self.dub_manager,
                &self.descriptor_manager,
            )
            .unwrap(),
        );
        RenderObjectHandle::from_vulkan(vro)
    }

    fn create_rendering_component(&self, objects: Vec<RenderObjectHandle>) -> RenderingComponent {
        let mut component = RenderingComponent::new();
        for o in objects {
            component.push_render_object(o);
        }

        component
    }

    fn create_video_player(&self) -> Box<VideoPlayer> {
        Box::new(VideoPlayer::new())
    }

    fn create_render_target(
        &self,
        width: u32,
        height: u32,
    ) -> Box<dyn crate::rendering::RenderTarget> {
        Box::new(
            super::render_target::VulkanRenderTarget::new(
                width,
                height,
                &self.instance,
                self.physical_device,
                self.device.clone(),
                self.allocator.clone(),
                self.descriptor_manager.clone(),
                self.dub_manager.clone(),
                self.command_runner.clone(),
                self.imgui.clone(),
            )
            .expect("failed to allocate VulkanRenderTarget"),
        )
    }
}

impl VulkanComponentFactory {
    pub fn new(
        instance: Rc<super::instance::Instance>,
        physical_device: ash::vk::PhysicalDevice,
        device: Rc<Device>,
        allocator: &Rc<vk_mem::Allocator>,
        descriptor_manager: &Rc<DescriptorManager>,
        dub_manager: &Arc<DynamicUniformBufferManager>,
        command_runner: &Rc<AdhocCommandRunner>,
        imgui: Rc<RefCell<ImguiRenderer>>,
    ) -> Self {
        let shader_cache = Rc::new(VulkanShaderCache::new(device.clone()));
        Self {
            instance,
            physical_device,
            device,
            allocator: allocator.clone(),
            descriptor_manager: descriptor_manager.clone(),
            dub_manager: dub_manager.clone(),
            command_runner: command_runner.clone(),
            texture_store: RefCell::new(VulkanTextureStore::new()),
            shader_cache,
            material_cache: RefCell::new(HashMap::new()),
            imgui,
        }
    }

    pub(super) fn get_or_create_material(&self, def: &MaterialDef) -> Rc<VulkanMaterial> {
        let identity = MaterialIdentity::from(def);
        if let Some(existing) = self.material_cache.borrow().get(&identity) {
            return existing.clone();
        }

        let material = {
            let mut texture_store = self.texture_store.borrow_mut();
            Rc::new(VulkanMaterial::new(
                def,
                &self.device,
                &self.allocator,
                &self.command_runner,
                &mut texture_store,
                &self.shader_cache,
                &self.descriptor_manager,
            ))
        };
        self.material_cache
            .borrow_mut()
            .insert(identity, material.clone());
        material
    }

    pub fn as_component_factory(self: &Rc<Self>) -> Rc<dyn ComponentFactory> {
        self.clone()
    }

    pub fn _create_vulkan_texture(&self, texture_def: &TextureDef) -> Rc<VulkanTexture> {
        self.texture_store
            .borrow_mut()
            .get_or_update(texture_def.cache_key(), || {
                VulkanTexture::new(
                    texture_def,
                    &self.device,
                    &self.allocator,
                    &self.command_runner,
                )
                .unwrap()
            })
    }
}
