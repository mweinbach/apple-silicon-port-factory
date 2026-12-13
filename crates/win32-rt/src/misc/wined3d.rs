//! Wine 12 private graphics ABI. Native CPU surfaces, no Wine renderer or
//! Vulkan device. The adapter advertises WINED3D_RENDERER_NO3D and feature
//! level 5, independent of the runtime's D3D11 and D3D12 Metal providers.
//! Contracts and algorithms adapted from include/wine/wined3d.h and
//! dlls/wined3d (Wine 12, LGPL-2.1-or-later). See the individual modules.

use crate::misc::d3d9::{D3DERR_INVALIDCALL as INVALID, D3DERR_NOTAVAILABLE as NOT_AVAILABLE};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, S_OK};

mod objects;
use objects::*;

macro_rules! ref_pair {
    ($ty:ty, $inc:ident, $dec:ident) => {
        pub unsafe extern "win64" fn $inc(object: usize) -> u32 {
            retain::<$ty>(object)
        }
        pub unsafe extern "win64" fn $dec(object: usize) -> u32 {
            release::<$ty>(object)
        }
    };
}

mod adapter;
pub use adapter::*;
// @exports wined3d_mutex_lock wined3d_mutex_unlock wined3d_get_renderer wined3d_create
// @exports wined3d_get_adapter wined3d_get_adapter_count wined3d_adapter_get_output
// @exports wined3d_adapter_get_output_count wined3d_output_get_adapter wined3d_get_device_caps
// @exports wined3d_register_software_device wined3d_adapter_get_identifier
// @exports wined3d_adapter_get_video_memory_info
// @exports wined3d_adapter_register_budget_change_notification
// @exports wined3d_adapter_unregister_budget_change_notification wined3d_output_get_desc
// @exports wined3d_output_get_display_mode wined3d_output_get_mode_count wined3d_output_get_mode
// @exports wined3d_output_find_closest_matching_mode wined3d_output_get_raster_status
// @exports wined3d_output_set_display_mode wined3d_restore_display_modes
// @exports wined3d_output_set_gamma_ramp wined3d_output_release_ownership
// @exports wined3d_output_take_ownership wined3d_incref wined3d_decref

mod formats;
pub use formats::*;
// @exports wined3d_calculate_format_pitch wined3d_check_depth_stencil_match
// @exports wined3d_check_device_format wined3d_check_device_format_conversion
// @exports wined3d_check_device_multisample_type wined3d_check_device_type

mod device;
pub use device::*;
// @exports wined3d_device_create wined3d_device_get_wined3d wined3d_device_get_immediate_context
// @exports wined3d_device_get_state wined3d_device_get_creation_parameters
// @exports wined3d_device_get_device_caps wined3d_device_set_multithreaded
// @exports wined3d_device_get_available_texture_mem wined3d_device_begin_scene
// @exports wined3d_device_end_scene wined3d_device_get_clip_status wined3d_device_set_clip_status
// @exports wined3d_device_set_software_vertex_processing
// @exports wined3d_device_get_software_vertex_processing wined3d_device_get_npatch_mode
// @exports wined3d_device_set_dialog_box_mode wined3d_device_get_swapchain_count
// @exports wined3d_device_get_swapchain wined3d_device_get_max_frame_latency
// @exports wined3d_device_set_max_frame_latency wined3d_device_set_cursor_position
// @exports wined3d_device_show_cursor wined3d_register_window wined3d_unregister_windows
// @exports wined3d_device_acquire_focus_window wined3d_device_release_focus_window
// @exports wined3d_state_create wined3d_state_get_feature_level wined3d_state_destroy
// @exports wined3d_device_context_set_state wined3d_deferred_context_create
// @exports wined3d_deferred_context_destroy wined3d_device_set_cursor_properties
// @exports wined3d_device_incref wined3d_device_decref

mod palette;
pub use palette::*;
// @exports wined3d_palette_create wined3d_palette_get_entries wined3d_palette_set_entries
// @exports wined3d_palette_apply_to_dc wined3d_palette_incref wined3d_palette_decref

mod resource;
pub use resource::*;
// @exports wined3d_buffer_create wined3d_texture_create wined3d_texture_from_resource
// @exports wined3d_resource_get_parent wined3d_resource_set_parent wined3d_resource_get_desc
// @exports wined3d_resource_set_priority wined3d_resource_get_priority
// @exports wined3d_resource_get_sub_resource_count wined3d_resource_get_sub_resource_desc
// @exports wined3d_texture_get_sub_resource_desc wined3d_texture_get_sub_resource_parent
// @exports wined3d_texture_set_sub_resource_parent wined3d_texture_get_level_count
// @exports wined3d_texture_get_lod wined3d_texture_set_lod wined3d_texture_get_swapchain
// @exports wined3d_texture_get_pitch wined3d_texture_update_desc wined3d_texture_add_dirty_region
// @exports wined3d_texture_set_color_key wined3d_buffer_incref wined3d_buffer_decref
// @exports wined3d_buffer_get_parent wined3d_buffer_get_resource wined3d_texture_incref
// @exports wined3d_texture_decref wined3d_texture_get_parent wined3d_texture_get_resource

mod commands;
pub use commands::*;
// @exports wined3d_device_context_get_primitive_type wined3d_device_context_set_primitive_type
// @exports wined3d_device_context_get_viewports wined3d_device_context_set_viewports
// @exports wined3d_device_context_get_scissor_rects wined3d_device_context_set_scissor_rects
// @exports wined3d_device_context_reset_state wined3d_deferred_context_record_command_list
// @exports wined3d_device_context_execute_command_list wined3d_device_context_flush
// @exports wined3d_device_context_flush_mapped_buffer wined3d_command_list_incref
// @exports wined3d_command_list_decref

mod mapping;
pub use mapping::*;
// @exports wined3d_resource_map wined3d_resource_unmap wined3d_device_context_map
// @exports wined3d_device_context_unmap wined3d_resource_preload wined3d_texture_get_dc
// @exports wined3d_texture_release_dc wined3d_streaming_buffer_map wined3d_streaming_buffer_unmap
// @exports wined3d_streaming_buffer_upload wined3d_texture_update_overlay
// @exports wined3d_texture_get_overlay_position wined3d_texture_set_overlay_position

mod fixed;
pub use fixed::*;
// @exports wined3d_blend_state_create wined3d_blend_state_incref wined3d_blend_state_decref
// @exports wined3d_blend_state_get_parent wined3d_depth_stencil_state_create
// @exports wined3d_depth_stencil_state_incref wined3d_depth_stencil_state_decref
// @exports wined3d_depth_stencil_state_get_parent wined3d_rasterizer_state_create
// @exports wined3d_rasterizer_state_incref wined3d_rasterizer_state_decref
// @exports wined3d_rasterizer_state_get_parent wined3d_sampler_create wined3d_sampler_incref
// @exports wined3d_sampler_decref wined3d_sampler_get_parent

mod query;
pub use query::*;
// @exports wined3d_query_create wined3d_query_get_parent wined3d_query_get_type
// @exports wined3d_query_get_data_size wined3d_query_issue wined3d_device_context_issue_query
// @exports wined3d_query_get_data wined3d_query_incref wined3d_query_decref

mod declaration;
pub use declaration::*;
// @exports wined3d_vertex_declaration_create wined3d_vertex_declaration_create_from_fvf
// @exports wined3d_vertex_declaration_get_parent wined3d_vertex_declaration_incref
// @exports wined3d_vertex_declaration_decref

mod shader;
pub use shader::*;
// @exports wined3d_shader_create_gs wined3d_shader_get_parent wined3d_shader_get_byte_code
// @exports wined3d_shader_set_local_constants_float wined3d_shader_create_ps
// @exports wined3d_shader_create_vs wined3d_shader_create_hs wined3d_shader_create_ds
// @exports wined3d_shader_create_cs wined3d_shader_incref wined3d_shader_decref

mod views;
pub use views::*;
// @exports wined3d_rendertarget_view_create_from_sub_resource
// @exports wined3d_rendertarget_view_get_resource wined3d_rendertarget_view_get_sub_resource_parent
// @exports wined3d_rendertarget_view_set_parent wined3d_rendertarget_view_get_parent
// @exports wined3d_unordered_access_view_get_parent wined3d_shader_resource_view_get_parent
// @exports wined3d_texture_acquire_identity_srv wined3d_shader_resource_view_incref
// @exports wined3d_shader_resource_view_decref wined3d_rendertarget_view_create
// @exports wined3d_shader_resource_view_create wined3d_unordered_access_view_create
// @exports wined3d_decoder_output_view_create wined3d_rendertarget_view_incref
// @exports wined3d_rendertarget_view_decref wined3d_unordered_access_view_incref
// @exports wined3d_unordered_access_view_decref wined3d_decoder_output_view_incref
// @exports wined3d_decoder_output_view_decref

mod bindings;
pub use bindings::*;
// @exports wined3d_device_context_get_vertex_declaration
// @exports wined3d_device_context_set_vertex_declaration wined3d_device_context_get_shader
// @exports wined3d_device_context_set_shader wined3d_device_context_get_rasterizer_state
// @exports wined3d_device_context_set_rasterizer_state wined3d_device_context_get_blend_state
// @exports wined3d_device_context_set_blend_state wined3d_device_context_get_depth_stencil_state
// @exports wined3d_device_context_set_depth_stencil_state wined3d_device_context_get_predication
// @exports wined3d_device_context_set_predication wined3d_device_context_get_index_buffer
// @exports wined3d_device_context_set_index_buffer wined3d_device_context_get_stream_source
// @exports wined3d_device_context_set_stream_sources wined3d_device_context_get_stream_output
// @exports wined3d_device_context_set_stream_outputs wined3d_device_context_get_constant_buffer
// @exports wined3d_device_context_set_constant_buffers wined3d_device_context_get_sampler
// @exports wined3d_device_context_set_samplers wined3d_device_context_get_shader_resource_view
// @exports wined3d_device_context_set_shader_resource_views
// @exports wined3d_device_context_get_unordered_access_view
// @exports wined3d_device_context_set_unordered_access_views
// @exports wined3d_device_context_get_depth_stencil_view
// @exports wined3d_device_context_set_depth_stencil_view
// @exports wined3d_device_context_get_rendertarget_view
// @exports wined3d_device_context_set_rendertarget_views
// @exports wined3d_device_context_set_render_targets_and_unordered_access_views

mod transfer;
pub use transfer::*;
// @exports wined3d_device_context_update_sub_resource
// @exports wined3d_device_context_copy_sub_resource_region wined3d_device_context_copy_resource
// @exports wined3d_device_context_copy_uav_counter wined3d_device_context_discard_resource
// @exports wined3d_device_evict_managed_resources wined3d_device_update_texture

mod color;
use color::*;

mod blit;
pub use blit::*;
// @exports wined3d_device_context_blt wined3d_device_context_resolve_sub_resource
// @exports wined3d_device_context_generate_mipmaps

mod clear;
pub use clear::*;
// @exports wined3d_device_context_clear_sysmem_texture wined3d_device_context_clear_uav_float
// @exports wined3d_device_context_clear_uav_uint

mod stateblock;
pub use stateblock::*;
// @exports wined3d_stateblock_create wined3d_stateblock_get_state wined3d_stateblock_reset
// @exports wined3d_stateblock_init_contained_states wined3d_stateblock_primary_dirtify_all_states
// @exports wined3d_stateblock_capture wined3d_stateblock_apply wined3d_stateblock_set_render_state
// @exports wined3d_stateblock_set_sampler_state wined3d_stateblock_set_texture_stage_state
// @exports wined3d_stateblock_set_transform wined3d_stateblock_multiply_transform
// @exports wined3d_stateblock_set_clip_plane wined3d_stateblock_set_material
// @exports wined3d_stateblock_set_viewport wined3d_stateblock_set_scissor_rect
// @exports wined3d_stateblock_set_light wined3d_stateblock_set_light_enable
// @exports wined3d_stateblock_get_light wined3d_stateblock_set_vertex_shader
// @exports wined3d_stateblock_set_pixel_shader wined3d_stateblock_set_vertex_declaration
// @exports wined3d_stateblock_set_base_vertex_index wined3d_stateblock_set_index_buffer
// @exports wined3d_stateblock_set_stream_source wined3d_stateblock_set_stream_source_freq
// @exports wined3d_stateblock_set_texture wined3d_stateblock_texture_changed
// @exports wined3d_stateblock_set_texture_lod wined3d_stateblock_depth_buffer_changed
// @exports wined3d_stateblock_incref wined3d_stateblock_decref wined3d_stateblock_get_vs_consts_f
// @exports wined3d_stateblock_set_vs_consts_f wined3d_stateblock_get_vs_consts_i
// @exports wined3d_stateblock_set_vs_consts_i wined3d_stateblock_get_vs_consts_b
// @exports wined3d_stateblock_set_vs_consts_b wined3d_stateblock_get_ps_consts_f
// @exports wined3d_stateblock_set_ps_consts_f wined3d_stateblock_get_ps_consts_i
// @exports wined3d_stateblock_set_ps_consts_i wined3d_stateblock_get_ps_consts_b
// @exports wined3d_stateblock_set_ps_consts_b

mod state_apply;
pub use state_apply::*;
// @exports wined3d_device_validate_device wined3d_device_apply_stateblock
// @exports wined3d_stateblock_apply_clear_state

mod swap_state;
pub use swap_state::*;
// @exports wined3d_swapchain_state_create wined3d_swapchain_state_destroy
// @exports wined3d_swapchain_state_get_size wined3d_swapchain_state_is_windowed
// @exports wined3d_swapchain_state_resize_target wined3d_swapchain_state_set_fullscreen

mod swapchain;
pub use swapchain::*;
// @exports wined3d_swapchain_create wined3d_swapchain_get_device wined3d_swapchain_get_parent
// @exports wined3d_swapchain_get_state wined3d_swapchain_get_desc wined3d_swapchain_get_back_buffer
// @exports wined3d_swapchain_get_front_buffer wined3d_swapchain_set_palette
// @exports wined3d_swapchain_set_window wined3d_swapchain_get_display_mode
// @exports wined3d_swapchain_get_raster_status wined3d_swapchain_get_gamma_ramp
// @exports wined3d_swapchain_set_gamma_ramp wined3d_device_get_display_mode
// @exports wined3d_device_get_raster_status wined3d_device_get_gamma_ramp
// @exports wined3d_device_set_gamma_ramp wined3d_swapchain_get_frame_latency_waitable_object
// @exports wined3d_swapchain_get_max_frame_latency wined3d_swapchain_set_max_frame_latency
// @exports wined3d_swapchain_resize_buffers wined3d_device_reset wined3d_swapchain_incref
// @exports wined3d_swapchain_decref

mod present;
pub use present::*;
// @exports wined3d_swapchain_get_front_buffer_data wined3d_swapchain_present

mod decoder;
pub use decoder::*;
// @exports wined3d_adapter_get_decode_profile_count wined3d_adapter_get_decode_profile
// @exports wined3d_decoder_create wined3d_decoder_decref wined3d_decoder_get_buffer
// @exports wined3d_decoder_begin_frame wined3d_decoder_end_frame wined3d_decoder_decode
// @exports wined3d_decoder_extension

mod vk_d3d;
pub use vk_d3d::*;
// @exports vkd3d_D3DPreprocess vkd3d_D3DCompile2VKD3D vkd3d_D3DReflectVKD3D
// @exports vkd3d_serialize_root_signature vkd3d_serialize_versioned_root_signature
// @exports vkd3d_create_root_signature_deserializer
// @exports vkd3d_create_versioned_root_signature_deserializer

mod vk_formats;
pub use vk_formats::*;
// @exports vkd3d_get_vk_format vkd3d_get_dxgi_format

mod vk_dxbc;
pub use vk_dxbc::*;
// @exports vkd3d_shader_free_messages vkd3d_shader_free_shader_code vkd3d_shader_parse_dxbc
// @exports vkd3d_shader_free_dxbc vkd3d_shader_serialize_dxbc vkd3d_shader_get_version

mod vk_root;
pub use vk_root::*;
// @exports vkd3d_shader_free_root_signature vkd3d_shader_convert_root_signature
// @exports vkd3d_shader_parse_root_signature vkd3d_shader_serialize_root_signature

mod vk_compile;
pub use vk_compile::*;
// @exports vkd3d_shader_get_supported_source_types vkd3d_shader_get_supported_target_types
// @exports vkd3d_shader_preprocess vkd3d_shader_compile

mod vk_signature;
pub use vk_signature::*;
// @exports vkd3d_shader_parse_input_signature vkd3d_shader_find_signature_element
// @exports vkd3d_shader_free_shader_signature vkd3d_shader_free_scan_signature_info

mod vk_scan;
pub use vk_scan::*;
// @exports vkd3d_shader_free_scan_descriptor_info vkd3d_shader_scan

mod vk_instance;
pub use vk_instance::*;
// @exports vkd3d_create_instance vkd3d_instance_get_vk_instance vkd3d_instance_incref
// @exports vkd3d_instance_decref

mod vk_device;
pub use vk_device::*;
// @exports vkd3d_create_device vkd3d_get_device_parent vkd3d_instance_from_device
// @exports vkd3d_get_vk_device vkd3d_get_vk_physical_device vkd3d_create_image_resource
// @exports vkd3d_resource_incref vkd3d_resource_decref vkd3d_get_vk_queue_family_index
// @exports vkd3d_acquire_vk_queue vkd3d_release_vk_queue vkd3d_queue_signal_on_cpu

mod lighting;
use lighting::*;

mod vertices;
pub use vertices::*;
// @exports wined3d_device_process_vertices

mod fragments;
use fragments::*;

mod raster;

mod draw;
pub use draw::*;
// @exports wined3d_device_context_draw wined3d_device_context_draw_indexed
// @exports wined3d_device_context_draw_indirect

mod compute;
pub use compute::*;
// @exports wined3d_device_context_dispatch wined3d_device_context_dispatch_indirect

crate::win64_bridge!(fn set_npatch(usize,f32) -> i32);
crate::win64_bridge!(fn clear_target(usize,usize,usize,u32,usize,f32,u32) -> i32);
crate::win64_bridge!(fn clear_device(usize,u32,usize,u32,usize,f32,u32) -> i32);
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "wined3d_device_context_clear_rendertarget_view",
        ptr: crate::Ptr(crate::bridge_entry!(clear_target)),
    },
    crate::Export {
        name: "wined3d_device_clear",
        ptr: crate::Ptr(crate::bridge_entry!(clear_device)),
    },
    crate::Export {
        name: "wined3d_device_set_npatch_mode",
        ptr: crate::Ptr(crate::bridge_entry!(set_npatch)),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

#[cfg(test)]
mod tests;
