mod adhoc_command_runner;
mod allocator;
mod bloom;
mod buffer;
mod color_visibility;
mod creation_helpers;
mod culling;
pub(super) mod descriptor_managers;
mod descriptor_pool;
mod descriptor_set_layout;
mod device;
mod draw_frame;
mod draw_trace;
mod error;
mod factory;
mod frame_history;
mod frame_plan_compiler;
mod frame_timestamps;
mod glyph_atlas;
mod headless;
mod helpers;
mod image;
mod image_view;
mod imgui;
mod instance;
mod light_scatter;
mod logical_target;
mod material;
mod producer_index;
pub(crate) mod rigid_group;
mod static_prop_index;
// The actor projector will wire this offscreen pass into the frame recorder.
#[cfg_attr(not(test), allow(dead_code))]
mod pal4_shadow_filter;
#[allow(dead_code)] // Not yet called by the gameplay renderer.
mod pal4_shadow_mask;
mod pal4_shadow_receiver;
mod pipeline;
mod pipeline_layout;
mod pipeline_manager;
mod readback;
mod render_object;
mod render_pass;
mod render_target;
mod sampler;
mod shader;
mod shader_cache;
mod shadow_map;
mod swapchain;
mod swapchain_record;
mod texture;
mod uniform_buffers;
mod vulkan_engine;
mod water_reflection;

pub use headless::{HeadlessSceneRenderer, HostSceneRenderer};
pub use vulkan_engine::VulkanRenderingEngine;

// Backend-typed handles surfaced to sibling rendering modules
// (rendering_component, render_object, render_target) so they can store
// concrete Vulkan references alongside the cross-backend trait objects
// without paying a per-frame downcast.
pub(super) use render_object::VulkanRenderObject;
pub(super) use render_target::VulkanRenderTarget;
