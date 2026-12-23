#ifndef ASPF_METAL4_BRIDGE_H
#define ASPF_METAL4_BRIDGE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Opaque retained Objective-C / Metal object handle (0 == nil).
// Retained on return via CFBridgingRetain; release exactly once via
// aspf_mtl_release (or aspf_disp_sem_release for dispatch semaphores).
typedef uint64_t aspf_mtl_t;

// ---------------------------------------------------------------------------
// Lifetime & ARC autorelease pool
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl_retain(aspf_mtl_t obj);
void       aspf_mtl_release(aspf_mtl_t obj);
uint64_t   aspf_mtl_pool_push(void);
void       aspf_mtl_pool_pop(uint64_t token);

// ---------------------------------------------------------------------------
// Dispatch semaphore (libSystem)
// ---------------------------------------------------------------------------
uint64_t aspf_disp_sem_create(int64_t value);
int32_t  aspf_disp_sem_signal(uint64_t sem);
// timeout_ns == UINT64_MAX waits forever. Returns 0=ok, 1=timeout, -1=invalid.
int32_t  aspf_disp_sem_wait_ns(uint64_t sem, uint64_t timeout_ns);
void     aspf_disp_sem_release(uint64_t sem);

// ---------------------------------------------------------------------------
// Heap-allocated 8-byte-aligned _Atomic uint64_t slot for pure-C callbacks
// (MTLSharedEvent listener notifications & MTL4CommitFeedback in-flight count)
// without requiring callers to depend on port-guest-mem or re-enter Blood on
// libdispatch threads. Callers may equally pass any 8-byte-aligned address.
// ---------------------------------------------------------------------------
uint64_t aspf_mtl_atomic_new(uint64_t initial);
void     aspf_mtl_atomic_free(uint64_t addr);
uint64_t aspf_mtl_atomic_load(uint64_t addr);
void     aspf_mtl_atomic_store(uint64_t addr, uint64_t val);
uint64_t aspf_mtl_atomic_fetch_add(uint64_t addr, uint64_t delta);

// ---------------------------------------------------------------------------
// Darwin host telemetry & OS version
// ---------------------------------------------------------------------------
typedef struct {
    uint64_t phys_footprint;
    uint64_t internal;
    uint64_t compressed;
    uint64_t resident;
    uint64_t virtual_size;
    uint64_t device;
} aspf_darwin_vm_t;

typedef struct {
    uint32_t x;
    uint32_t y;
    uint32_t z;
} aspf_mtl_size3_t;

// Returns 0 on success, -1 on NULL out, or Mach kern_return_t on failure.
int32_t  aspf_darwin_vm_snapshot(aspf_darwin_vm_t *out);
// Remaining iOS Jetsam headroom in bytes; returns 0 on macOS / unavailable.
uint64_t aspf_darwin_available_headroom(void);
void     aspf_darwin_release_malloc_pressure(void);
// NSProcessInfoThermalState: 0=Nominal, 1=Fair, 2=Serious, 3=Critical, -1=err.
int32_t  aspf_darwin_thermal_state(void);
uint64_t aspf_darwin_physical_memory(void);
// IOKit AGXAccelerator "gpu-core-count" on macOS; 0 when unavailable / non-macOS.
uint32_t aspf_darwin_gpu_core_count(uint64_t registry_id);
void     aspf_darwin_os_version(aspf_mtl_size3_t *out_major_minor_patch);

// ---------------------------------------------------------------------------
// MTLDevice & MTLAllocation
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl_create_default_device(void);
// Writes NUL-terminated UTF-8 name when buf != NULL && cap > 0.
// Returns total UTF-8 byte length excluding NUL (0 if dev == 0).
uint32_t   aspf_mtl_device_name(aspf_mtl_t dev, char *buf, uint32_t cap);
uint64_t   aspf_mtl_device_registry_id(aspf_mtl_t dev);
int32_t    aspf_mtl_device_has_unified_memory(aspf_mtl_t dev);
uint64_t   aspf_mtl_device_recommended_working_set(aspf_mtl_t dev);
uint64_t   aspf_mtl_device_max_buffer_length(aspf_mtl_t dev);
uint64_t   aspf_mtl_device_max_threadgroup_memory_length(aspf_mtl_t dev);
void       aspf_mtl_device_max_threads_per_threadgroup(aspf_mtl_t dev, aspf_mtl_size3_t *out);
// family matches MTLGPUFamily raw values (e.g. 1006..1011, 2002=Mac2, 5002=Metal4).
int32_t    aspf_mtl_device_supports_family(aspf_mtl_t dev, uint32_t family);
int32_t    aspf_mtl_device_supports_metal4(aspf_mtl_t dev);
int32_t    aspf_mtl_device_supports_sample_count(aspf_mtl_t dev, uint32_t samples);
int32_t    aspf_mtl_device_supports_raster_order_groups(aspf_mtl_t dev);
int32_t    aspf_mtl_device_supports_prog_sample_pos(aspf_mtl_t dev);
int32_t    aspf_mtl_device_is_shader_validation_active(aspf_mtl_t dev);
uint64_t   aspf_mtl_allocation_size(aspf_mtl_t alloc);

// ---------------------------------------------------------------------------
// MTLResidencySet
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl_residency_new(aspf_mtl_t dev, uint32_t initial_cap, const char *label, char *err, uint32_t err_cap);
void       aspf_mtl_residency_add(aspf_mtl_t set, aspf_mtl_t alloc);
void       aspf_mtl_residency_remove(aspf_mtl_t set, aspf_mtl_t alloc);
void       aspf_mtl_residency_add_batch(aspf_mtl_t set, const aspf_mtl_t *allocs, uint32_t count);
void       aspf_mtl_residency_remove_batch(aspf_mtl_t set, const aspf_mtl_t *allocs, uint32_t count);
void       aspf_mtl_residency_commit(aspf_mtl_t set);
void       aspf_mtl_residency_request(aspf_mtl_t set);
void       aspf_mtl_residency_end(aspf_mtl_t set);
int32_t    aspf_mtl_residency_contains(aspf_mtl_t set, aspf_mtl_t alloc);
uint64_t   aspf_mtl_residency_count(aspf_mtl_t set);

// ---------------------------------------------------------------------------
// MTL4CommandQueue / MTL4CommandAllocator / MTL4CommandBuffer
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl4_queue_new(aspf_mtl_t dev);
void       aspf_mtl4_queue_add_residency(aspf_mtl_t q, aspf_mtl_t set);
void       aspf_mtl4_queue_remove_residency(aspf_mtl_t q, aspf_mtl_t set);
void       aspf_mtl4_queue_signal_event(aspf_mtl_t q, aspf_mtl_t ev, uint64_t value);
void       aspf_mtl4_queue_wait_event(aspf_mtl_t q, aspf_mtl_t ev, uint64_t value);
void       aspf_mtl4_queue_signal_drawable(aspf_mtl_t q, aspf_mtl_t drawable);
void       aspf_mtl4_queue_wait_drawable(aspf_mtl_t q, aspf_mtl_t drawable);
// Commits command buffers. When optional_inflight_atomic_addr != 0 or
// optional_signal_sem != 0, attaches a pure-C MTL4CommitFeedback handler that
// atomically decrements *optional_inflight_atomic_addr (if non-zero) and
// signals optional_signal_sem (if non-zero, retained by the block).
void       aspf_mtl4_queue_commit(
    aspf_mtl_t q, const aspf_mtl_t *cbs, uint32_t count,
    uint64_t optional_inflight_atomic_addr,
    uint64_t optional_signal_sem
);
// Commits command buffers and blocks until MTL4CommitFeedback completes.
// Returns 0 on success, -1 on error (writing feedback/API error to err).
int32_t    aspf_mtl4_queue_commit_sync(
    aspf_mtl_t q, const aspf_mtl_t *cbs, uint32_t count,
    char *err, uint32_t err_cap
);
aspf_mtl_t aspf_mtl4_allocator_new(aspf_mtl_t dev);
void       aspf_mtl4_allocator_reset(aspf_mtl_t alloc);
uint64_t   aspf_mtl4_allocator_allocated_size(aspf_mtl_t alloc);
aspf_mtl_t aspf_mtl4_cb_new(aspf_mtl_t dev);
void       aspf_mtl4_cb_begin(aspf_mtl_t cb, aspf_mtl_t alloc);
void       aspf_mtl4_cb_end(aspf_mtl_t cb);
void       aspf_mtl4_cb_use_residency(aspf_mtl_t cb, aspf_mtl_t set);

// ---------------------------------------------------------------------------
// MTLSharedEvent & MTLSharedEventListener
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl_event_new(aspf_mtl_t dev);
uint64_t   aspf_mtl_event_signaled_value(aspf_mtl_t ev);
void       aspf_mtl_event_set_signaled_value(aspf_mtl_t ev, uint64_t val);
// timeout_ms == UINT64_MAX waits forever. Returns 1=signaled, 0=timeout, -1=invalid.
int32_t    aspf_mtl_event_wait_ms(aspf_mtl_t ev, uint64_t val, uint64_t timeout_ms);
aspf_mtl_t aspf_mtl_listener_new(const char *queue_label, int32_t qos_user_interactive);
// Pure-C atomic listener notification (never re-enters Blood on GCD threads):
//   actual = max(signaled_value, target)
//   if completed_addr: prev = fetch_max(*completed, actual)
//   if global_epoch_addr && actual > prev: fetch_add(*global_epoch, 1)
//   if armed_addr: CAS(*armed, target, 0)
//   if optional_signal_sem: dispatch_semaphore_signal(sem)
void       aspf_mtl_event_notify_atomic(
    aspf_mtl_t ev, aspf_mtl_t listener, uint64_t target,
    uint64_t completed_addr, uint64_t global_epoch_addr, uint64_t armed_addr
);
void       aspf_mtl_event_notify_atomic_sem(
    aspf_mtl_t ev, aspf_mtl_t listener, uint64_t target,
    uint64_t completed_addr, uint64_t global_epoch_addr, uint64_t armed_addr,
    uint64_t optional_signal_sem
);

// ---------------------------------------------------------------------------
// MTL4Compiler / Archive / Serializer / BinaryFunction / MTLLibrary / MTLFunction
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl4_compiler_new(aspf_mtl_t dev, char *err, uint32_t err_cap);
aspf_mtl_t aspf_mtl4_compiler_new_with_serializer(
    aspf_mtl_t dev, aspf_mtl_t serializer_opt, const char *label,
    char *err, uint32_t err_cap
);
aspf_mtl_t aspf_mtl4_archive_new_from_path(aspf_mtl_t dev, const char *path, char *err, uint32_t err_cap);
// config_flags matches MTL4PipelineDataSetSerializerConfiguration:
// bit 0 = CaptureDescriptors, bit 1 = CaptureBinaries.
// NOTE: newPipelineDataSetSerializerWithDescriptor: is a method on MTLDevice in SDK 27.3.
aspf_mtl_t aspf_mtl4_serializer_new(aspf_mtl_t dev, uint32_t config_flags, char *err, uint32_t err_cap);
int32_t    aspf_mtl4_serializer_write_path(aspf_mtl_t ser, const char *path, char *err, uint32_t err_cap);
// Compiles a linkable function (e.g. [[visible]] / [[intersection]]) into an MTL4BinaryFunction.
// Note: macOS 27.3 AGXG15XFamilyBinaryFunction may report functionType == 0; the
// bridge returns [bfn functionType] verbatim without fabricating a value.
aspf_mtl_t aspf_mtl4_binary_fn_new(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt,
    aspf_mtl_t lib, const char *fn_name, const char *out_name,
    uint32_t options, char *err, uint32_t err_cap
);
uint32_t   aspf_mtl4_binary_fn_type(aspf_mtl_t bfn);
aspf_mtl_t aspf_mtl_library_from_data(aspf_mtl_t dev, const uint8_t *data, uint64_t len, char *err, uint32_t err_cap);
// lang_version: 0=default, 0x40000=MSL 4.0, 0x40001=MSL 4.1.
// math_mode: 0=safe (+ precise FP fns), 1=relaxed, 2=fast.
// round_to_zero: non-zero sets MTLFloatingPointConversionRoundingModeTowardZero
//   (fails honestly with 0 + error when unsupported on the host runtime).
aspf_mtl_t aspf_mtl_library_from_source(
    aspf_mtl_t dev, const uint8_t *src, uint64_t len,
    uint32_t lang_version, int32_t math_mode, int32_t round_to_zero,
    char *err, uint32_t err_cap
);
aspf_mtl_t aspf_mtl4_compiler_library_from_source(
    aspf_mtl_t compiler, const char *name, const uint8_t *src, uint64_t len,
    uint32_t lang_version, int32_t math_mode, int32_t round_to_zero,
    char *err, uint32_t err_cap
);
aspf_mtl_t aspf_mtl_library_new_function(aspf_mtl_t lib, const char *name);
uint32_t   aspf_mtl_function_type(aspf_mtl_t fn);
int32_t    aspf_mtl_runtime_supports_msl41(void);
int32_t    aspf_mtl_supports_rtz_fp_conversion(void);

// ---------------------------------------------------------------------------
// MTLBuffer, MTLTexture & MTLFence
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl_buffer_new(aspf_mtl_t dev, uint64_t len, uint32_t options, const char *label);
aspf_mtl_t aspf_mtl_buffer_new_with_bytes(aspf_mtl_t dev, const uint8_t *bytes, uint64_t len, uint32_t options, const char *label);
uint64_t   aspf_mtl_buffer_contents(aspf_mtl_t buf);
uint64_t   aspf_mtl_buffer_gpu_address(aspf_mtl_t buf);
uint64_t   aspf_mtl_buffer_length(aspf_mtl_t buf);
// Bounds-checked CPU copy into/out of a shared/CPU-accessible MTLBuffer.
// Returns 0 on success, -1 on null handle/contents, overflow, or out-of-bounds.
int32_t    aspf_mtl_buffer_write(aspf_mtl_t buf, uint64_t offset, const uint8_t *src, uint64_t len);
int32_t    aspf_mtl_buffer_read(aspf_mtl_t buf, uint64_t offset, uint8_t *dst, uint64_t len);

typedef struct {
    uint32_t texture_type;
    uint32_t pixel_format;
    uint32_t width;
    uint32_t height;
    uint32_t depth;
    uint32_t mipmap_level_count;
    uint32_t sample_count;
    uint32_t array_length;
    uint32_t storage_mode;
    uint32_t usage;
    uint32_t hazard_tracking_mode;
    uint32_t swizzle_rgba_packed; // 4 x u8 (MTLTextureSwizzle) when has_swizzle != 0
    uint32_t has_swizzle;         // 0 => default (R, G, B, A)
} aspf_mtl_tex_desc_t;

aspf_mtl_t aspf_mtl_texture_new(aspf_mtl_t dev, const aspf_mtl_tex_desc_t *desc, const char *label);
uint64_t   aspf_mtl_texture_gpu_resource_id(aspf_mtl_t tex);
void       aspf_mtl_texture_replace_region(
    aspf_mtl_t tex, uint32_t x, uint32_t y, uint32_t z, uint32_t w, uint32_t h, uint32_t d,
    uint32_t mip, uint32_t slice, const uint8_t *bytes, uint64_t bpr, uint64_t bpi
);
void       aspf_mtl_texture_get_bytes(
    aspf_mtl_t tex, uint8_t *dst, uint64_t bpr, uint64_t bpi,
    uint32_t x, uint32_t y, uint32_t w, uint32_t h, uint32_t mip, uint32_t slice
);
int32_t    aspf_mtl_supports_tex_view_min_lod(void);
// Bitmask of Metal 4.1 MTL4ComputePipelineDescriptor scheduling selectors:
// bit 0 = forwardProgressUsage, bit 1 = contentionRelief, bit 2 = optimizeForPersistentKernel.
uint32_t   aspf_mtl_supports_compute_scheduling(void);
// swizzle_rgba_packed is 4 x u8 (r | g<<8 | b<<16 | a<<24) of MTLTextureSwizzle.
// min_lod < 0.0 omits MTLTextureViewDescriptor.setMinLOD:.
// min_lod >= 0.0 requires MTLTextureViewDescriptor + setMinLOD: (returns 0 if unavailable).
aspf_mtl_t aspf_mtl_texture_new_view(
    aspf_mtl_t tex, uint32_t pixel_format, uint32_t tex_type,
    uint32_t level_loc, uint32_t level_len, uint32_t slice_loc, uint32_t slice_len,
    uint32_t swizzle_rgba_packed, float min_lod
);
aspf_mtl_t aspf_mtl_fence_new(aspf_mtl_t dev);

// ---------------------------------------------------------------------------
// MTLSamplerState & MTL4ArgumentTable
// ---------------------------------------------------------------------------
typedef struct {
    uint32_t min_filter;
    uint32_t mag_filter;
    uint32_t mip_filter;
    uint32_t s_addr;
    uint32_t t_addr;
    uint32_t r_addr;
    int32_t  support_arg_buffers;
} aspf_mtl_sampler_desc_t;

aspf_mtl_t aspf_mtl_sampler_new(aspf_mtl_t dev, const aspf_mtl_sampler_desc_t *desc);
uint64_t   aspf_mtl_sampler_gpu_resource_id(aspf_mtl_t smp);

aspf_mtl_t aspf_mtl4_arg_table_new(
    aspf_mtl_t dev, uint32_t max_bufs, uint32_t max_texs, uint32_t max_smps,
    int32_t init_bindings, char *err, uint32_t err_cap
);
void       aspf_mtl4_arg_table_set_address(aspf_mtl_t tbl, uint64_t gpu_addr, uint32_t idx);
void       aspf_mtl4_arg_table_set_texture(aspf_mtl_t tbl, uint64_t res_id, uint32_t idx);
void       aspf_mtl4_arg_table_set_sampler(aspf_mtl_t tbl, uint64_t res_id, uint32_t idx);

// ---------------------------------------------------------------------------
// MTL4 Render / Compute Pipelines & Encoders
// ---------------------------------------------------------------------------
typedef struct {
    uint32_t pixel_format;
    uint8_t  write_mask;
    uint8_t  blend_enable;
    uint8_t  rgb_op;
    uint8_t  alpha_op;
    uint8_t  src_rgb;
    uint8_t  dst_rgb;
    uint8_t  src_alpha;
    uint8_t  dst_alpha;
} aspf_mtl4_color_att_t;

typedef struct {
    uint32_t index;
    uint32_t format;
    uint32_t offset;
    uint32_t buffer_index;
} aspf_mtl_vtx_attr_t;

typedef struct {
    uint32_t buffer_index;
    uint32_t stride;
} aspf_mtl_vtx_layout_t;

// Pass compiler_opt == 0 with archive_opt != 0 for archive-only lookup.
// In Metal 4 SDK 27.3, pipeline serializers attach to MTL4CompilerDescriptor at
// compiler creation (aspf_mtl4_compiler_new_with_serializer); passing a non-zero
// serializer_opt that differs from compiler's serializer returns an error.
// depth_format is reserved for Metal 4 API compatibility (depth pixel format is
// dynamic on MTL4RenderPassDescriptor in Metal 4).
aspf_mtl_t aspf_mtl4_render_pso_new(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t vs_lib, const char *vs_name, aspf_mtl_t fs_lib_opt, const char *fs_name_opt,
    const aspf_mtl_vtx_attr_t *attrs, uint32_t attr_count,
    const aspf_mtl_vtx_layout_t *layouts, uint32_t layout_count,
    const aspf_mtl4_color_att_t *colors, uint32_t color_count,
    uint32_t depth_format, uint32_t topology_class, uint32_t sample_count,
    const char *label, char *err, uint32_t err_cap
);

// contention_relief / forward_progress: < 0 means unset (driver default).
// persistent_kernel: 0 = false, non-zero = true.
// Returns 0 + error if a Metal 4.1 scheduling option is requested on an OS
// lacking the selector, or if persistent_kernel is combined with forward_progress=Weak (1).
aspf_mtl_t aspf_mtl4_compute_pso_new(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t lib, const char *fn_name,
    int32_t contention_relief, int32_t forward_progress, int32_t persistent_kernel,
    const char *label, char *err, uint32_t err_cap
);

uint64_t   aspf_mtl_compute_pso_max_threads_per_tg(aspf_mtl_t pso);
uint64_t   aspf_mtl_compute_pso_thread_execution_width(aspf_mtl_t pso);
uint64_t   aspf_mtl_compute_pso_static_tg_mem_len(aspf_mtl_t pso);

typedef struct {
    aspf_mtl_t texture;
    uint32_t   load_action;
    uint32_t   store_action;
    uint32_t   level;
    uint32_t   slice;
    double     clear_r;
    double     clear_g;
    double     clear_b;
    double     clear_a;
} aspf_mtl4_rp_color_t;

aspf_mtl_t aspf_mtl4_render_enc_begin(aspf_mtl_t cb, const aspf_mtl4_rp_color_t *colors, uint32_t count);
void       aspf_mtl4_render_enc_set_pso(aspf_mtl_t enc, aspf_mtl_t pso);
void       aspf_mtl4_render_enc_set_arg_table(aspf_mtl_t enc, aspf_mtl_t tbl, uint32_t stages);
void       aspf_mtl4_render_enc_set_viewport(aspf_mtl_t enc, double x, double y, double w, double h, double znear, double zfar);
void       aspf_mtl4_render_enc_set_scissor(aspf_mtl_t enc, uint32_t x, uint32_t y, uint32_t w, uint32_t h);
void       aspf_mtl4_render_enc_set_cull_winding(aspf_mtl_t enc, uint32_t cull_mode, uint32_t winding);
void       aspf_mtl4_render_enc_draw(aspf_mtl_t enc, uint32_t prim_type, uint32_t vstart, uint32_t vcount);
void       aspf_mtl4_render_enc_draw_indexed(aspf_mtl_t enc, uint32_t prim_type, uint32_t idx_count, uint32_t idx_type, uint64_t idx_gpu_addr, uint64_t idx_len);

void       aspf_mtl4_enc_end(aspf_mtl_t enc);
void       aspf_mtl4_enc_barrier_after_queue_stages(aspf_mtl_t enc, uint64_t after_stages, uint64_t before_stages, uint32_t visibility);
void       aspf_mtl4_enc_barrier_after_stages(aspf_mtl_t enc, uint64_t after_stages, uint64_t before_queue_stages, uint32_t visibility);
void       aspf_mtl4_enc_barrier_after_encoder_stages(aspf_mtl_t enc, uint64_t after_stages, uint64_t before_stages, uint32_t visibility);
void       aspf_mtl4_enc_update_fence(aspf_mtl_t enc, aspf_mtl_t fence, uint64_t after_stages);
void       aspf_mtl4_enc_wait_fence(aspf_mtl_t enc, aspf_mtl_t fence, uint64_t before_stages);

aspf_mtl_t aspf_mtl4_compute_enc_begin(aspf_mtl_t cb);
void       aspf_mtl4_compute_enc_set_pso(aspf_mtl_t enc, aspf_mtl_t pso);
void       aspf_mtl4_compute_enc_set_arg_table(aspf_mtl_t enc, aspf_mtl_t tbl);
void       aspf_mtl4_compute_enc_set_tg_mem(aspf_mtl_t enc, uint32_t len, uint32_t idx);
void       aspf_mtl4_compute_enc_dispatch(aspf_mtl_t enc, uint32_t gx, uint32_t gy, uint32_t gz, uint32_t tx, uint32_t ty, uint32_t tz);
void       aspf_mtl4_compute_enc_dispatch_threads(aspf_mtl_t enc, uint32_t gx, uint32_t gy, uint32_t gz, uint32_t tx, uint32_t ty, uint32_t tz);

// ---------------------------------------------------------------------------
// CAMetalLayer & MTLCaptureManager
// ---------------------------------------------------------------------------
aspf_mtl_t aspf_mtl_layer_new(void);
// Attaches CAMetalLayer to an NSView (macOS only, via runtime selectors, no AppKit link).
int32_t    aspf_mtl_layer_attach_view(aspf_mtl_t layer, aspf_mtl_t view);
// display_sync: < 0 leaves unchanged, 0 = false, > 0 = true (macOS only).
// max_drawables: 0 leaves unchanged; width/height > 0 sets drawableSize.
int32_t    aspf_mtl_layer_configure(
    aspf_mtl_t layer, aspf_mtl_t dev, uint32_t pixel_format,
    double width, double height, int32_t framebuffer_only,
    uint32_t max_drawables, int32_t display_sync
);
aspf_mtl_t aspf_mtl_layer_next_drawable(aspf_mtl_t layer);
aspf_mtl_t aspf_mtl_layer_residency_set(aspf_mtl_t layer);
aspf_mtl_t aspf_mtl_drawable_texture(aspf_mtl_t drawable);
void       aspf_mtl_drawable_present(aspf_mtl_t drawable);

int32_t    aspf_mtl_capture_supports_trace(void);
int32_t    aspf_mtl_capture_start(aspf_mtl_t dev, const char *gputrace_path, char *err, uint32_t err_cap);
void       aspf_mtl_capture_stop(void);
int32_t    aspf_mtl_capture_is_capturing(void);

// ---------------------------------------------------------------------------
// MTL4FXSpatialScaler
// ---------------------------------------------------------------------------
int32_t    aspf_mtl4fx_supports_spatial(aspf_mtl_t dev);
aspf_mtl_t aspf_mtl4fx_spatial_new(
    aspf_mtl_t dev, aspf_mtl_t compiler,
    uint32_t in_w, uint32_t in_h, uint32_t out_w, uint32_t out_h,
    uint32_t color_fmt, uint32_t out_fmt, uint32_t color_mode
);
void       aspf_mtl4fx_spatial_encode(
    aspf_mtl_t scaler, aspf_mtl_t cb, aspf_mtl_t color_tex, aspf_mtl_t out_tex,
    uint32_t content_w, uint32_t content_h, aspf_mtl_t fence_opt
);

#ifdef __cplusplus
}
#endif
#endif // ASPF_METAL4_BRIDGE_H
