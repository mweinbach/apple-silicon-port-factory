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
// ARC-managed 8-byte-aligned _Atomic uint64_t slot for pure-C callbacks
// (MTLSharedEvent listener notifications & MTL4CommitFeedback in-flight count)
// without requiring callers to depend on port-guest-mem or re-enter Blood on
// libdispatch threads. All slots MUST be allocated by aspf_mtl_atomic_new and
// released once via aspf_mtl_atomic_free; armed callbacks retain the underlying
// ARC box so freeing after a timeout never causes UAF and canceled callbacks
// never leak.
// ---------------------------------------------------------------------------
uint64_t aspf_mtl_atomic_new(uint64_t initial);
void     aspf_mtl_atomic_free(uint64_t addr);
uint64_t aspf_mtl_atomic_load(uint64_t addr);
void     aspf_mtl_atomic_store(uint64_t addr, uint64_t val);
uint64_t aspf_mtl_atomic_fetch_add(uint64_t addr, uint64_t delta);
uint64_t aspf_mtl_atomic_fetch_sub(uint64_t addr, uint64_t delta);
uint64_t aspf_mtl_atomic_fetch_max(uint64_t addr, uint64_t val);
// Atomically compares *slot with expected; if equal stores desired and returns 1, else 0.
int32_t  aspf_mtl_atomic_cas(uint64_t addr, uint64_t expected, uint64_t desired);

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

// Thread-safe global memory-pressure callback invoked on `aspf_darwin_memory_warning`.
typedef void (*aspf_darwin_memory_warning_cb_t)(uint64_t count, uint64_t available_headroom_bytes, uint64_t ctx);
// Record a memory-pressure warning, purge libmalloc magazines (debounced when
// headroom >= 1 GiB within 2 s), invoke any registered callback, and return the new count.
uint64_t aspf_darwin_memory_warning(void);
uint64_t aspf_darwin_memory_warning_count(void);
void     aspf_darwin_set_memory_warning_callback(aspf_darwin_memory_warning_cb_t cb, uint64_t ctx);
// NSProcessInfoThermalState: 0=Nominal, 1=Fair, 2=Serious, 3=Critical, -1=err.
int32_t  aspf_darwin_thermal_state(void);
uint64_t aspf_darwin_physical_memory(void);
// IOKit AGXAccelerator "gpu-core-count" on macOS; 0 when unavailable / non-macOS.
uint32_t aspf_darwin_gpu_core_count(uint64_t registry_id);
void     aspf_darwin_os_version(aspf_mtl_size3_t *out_major_minor_patch);
// Writes NUL-terminated, UTF-8-safe truncated NSProcessInfo.operatingSystemVersionString
// when buf != NULL && cap > 0. Returns total UTF-8 byte length excluding NUL (0 on error).
uint32_t aspf_darwin_os_version_string(char *buf, uint32_t cap);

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
// Returns 1 if the host OS satisfies the Metal 4 deployment version (macOS/iOS 26.0+),
// cached once via dispatch_once; 0 otherwise.
int32_t    aspf_mtl4_has_os_support(void);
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
// retains the ARC atomic box / semaphore, atomically decrements the box's
// counter (if non-zero), and signals optional_signal_sem (if non-zero).
// Returns 0 on successful submission, -1 on invalid/null args, misaligned slot,
// allocation failure, unavailability, or Objective-C exception (on -1 the
// feedback handler will not run and the caller owns any inflight decrement).
int32_t    aspf_mtl4_queue_commit(
    aspf_mtl_t q, const aspf_mtl_t *cbs, uint32_t count,
    uint64_t optional_inflight_atomic_addr,
    uint64_t optional_signal_sem
);
// Commit command buffers with optional selective async offload (when prefer_async
// != 0 and PORT_ASYNC_ML_COMMIT is enabled, or PORT_ASYNC_COMMIT=1), optional
// small-batch coalescing (PORT_CB_COALESCE, default off), and fused optional
// progress MTLSharedEvent signal (signaled at the highest coalesced ticket).
int32_t    aspf_mtl4_queue_commit_ex(
    aspf_mtl_t q, const aspf_mtl_t *cbs, uint32_t count,
    aspf_mtl_t progress_ev, uint64_t progress_val, int32_t prefer_async
);
// Flush any command buffers currently buffered for coalescing on `q`.
void       aspf_mtl4_queue_flush(aspf_mtl_t q);
// Dedicated 3-slot staging-mailbox present worker (PORT_PRESENT_MAILBOX, default on).
int32_t    aspf_mtl4_present_mb_enabled(void);
aspf_mtl_t aspf_mtl4_present_mb_new(aspf_mtl_t dev);
int32_t    aspf_mtl4_present_mb_acquire(
    aspf_mtl_t mb, aspf_mtl_t dev, uint32_t width, uint32_t height, uint32_t mtl_fmt,
    uint32_t *out_slot, aspf_mtl_t *out_tex, aspf_mtl_t *out_res_set
);
void       aspf_mtl4_present_mb_submit(
    aspf_mtl_t mb, uint32_t slot, aspf_mtl_t src_ev, uint64_t src_val,
    aspf_mtl_t layer, aspf_mtl_t layer_res, aspf_mtl_t pso, uint32_t pso_fmt,
    double ox, double oy, double vw, double vh
);
void       aspf_mtl4_present_mb_drain(aspf_mtl_t mb, int32_t destroy);
// Opt-in encoder/queue/mailbox diagnostics (PORT_ENC_STATS / AW2_ENC_STATS).
int32_t    aspf_mtl_enc_stats_enabled(void);
void       aspf_mtl_enc_stats_print(const uint64_t *vals, uint32_t count);
void       aspf_mtl_enc_stats_note_uav_break(
    uint32_t is_trans, uint32_t before, uint32_t after, uint32_t is_buf, uint32_t ruav_bits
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
// Pure-C atomic listener notification (never re-enters Blood on GCD threads).
// Metal passes the registered atValue (or signaled value) as `value`; the block
// retains any non-zero AtomicSlot boxes and optional_signal_sem under ARC:
//   actual = max(value, target)
//   if completed_addr: prev = fetch_max(*completed, actual); bumped = (actual > prev)
//   else: bumped = true
//   if global_epoch_addr && bumped: fetch_add(*global_epoch, 1)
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
// Returns 0 on success, -1 on null handle/contents or Private/Memoryless mode,
// or -2 on offset/length overflow or out-of-bounds.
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
// Bounds-checked CPU upload/readback for MTLStorageModeShared textures.
// Returns 0 on success, -1 on invalid args, non-shared/multisample texture,
// unsupported format geometry, invalid stride/alignment, or ObjC exception,
// and -2 on mip/slice/region/buffer-length out-of-bounds or overflow.
int32_t    aspf_mtl_texture_replace_region(
    aspf_mtl_t tex, uint32_t x, uint32_t y, uint32_t z, uint32_t w, uint32_t h, uint32_t d,
    uint32_t mip, uint32_t slice, const uint8_t *bytes, uint64_t bytes_len, uint64_t bpr, uint64_t bpi
);
int32_t    aspf_mtl_texture_get_bytes(
    aspf_mtl_t tex, uint8_t *dst, uint64_t dst_len, uint64_t bpr, uint64_t bpi,
    uint32_t x, uint32_t y, uint32_t z, uint32_t w, uint32_t h, uint32_t d,
    uint32_t mip, uint32_t slice
);
int32_t    aspf_mtl_supports_tex_view_min_lod(void);
// Bitmask of Metal 4.1 MTL4ComputePipelineDescriptor scheduling selectors:
// bit 0 = forwardProgressUsage, bit 1 = contentionRelief, bit 2 = optimizeForPersistentKernel.
uint32_t   aspf_mtl_supports_compute_scheduling(void);
// swizzle_rgba_packed is 4 x u8 (r | g<<8 | b<<16 | a<<24) of MTLTextureSwizzle.
// min_lod < 0.0 omits MTLTextureViewDescriptor.setMinLOD:.
// min_lod >= 0.0 requires finite value and MTLTextureViewDescriptor + setMinLOD: (0 if unavailable).
// NaN (or +inf) min_lod is rejected and returns 0.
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

// ---------------------------------------------------------------------------
// v2 Additive Surface — Zero-pad structs (17)
// ---------------------------------------------------------------------------

// 16 B, align 8 — mirrors MTLSizeAndAlign
typedef struct {
    uint64_t size;
    uint64_t align;
} aspf_mtl_size_align_t;

// 48 B, align 4 — bulk MTLTexture introspection
typedef struct {
    uint32_t texture_type;
    uint32_t pixel_format;
    uint32_t width;
    uint32_t height;
    uint32_t depth;
    uint32_t mipmap_level_count;
    uint32_t sample_count;
    uint32_t array_length;
    uint32_t usage;
    uint32_t storage_mode;
    uint32_t framebuffer_only; // 0 or 1
    uint32_t _pad;
} aspf_mtl_tex_info_t;

// 24 B, align 8 — mirrors MTLHeapDescriptor
typedef struct {
    uint64_t size;
    uint32_t heap_type;            // MTLHeapType: 0=Automatic, 1=Placement, 2=Sparse
    uint32_t resource_options;     // MTLResourceOptions bitmask
    uint32_t max_sparse_page_size; // MTLSparsePageSize (0 = unset)
    uint32_t _pad;
} aspf_mtl_heap_desc_t;

// 24 B, align 4 — mirrors MTLStencilDescriptor
typedef struct {
    uint32_t compare_fn;            // MTLCompareFunction (0..7)
    uint32_t stencil_fail_op;       // MTLStencilOperation (0..7)
    uint32_t depth_fail_op;         // MTLStencilOperation (0..7)
    uint32_t depth_stencil_pass_op; // MTLStencilOperation (0..7)
    uint32_t read_mask;
    uint32_t write_mask;
} aspf_mtl_stencil_desc_t;

// 64 B, align 4 — mirrors MTLDepthStencilDescriptor
typedef struct {
    uint32_t                depth_compare_fn;   // MTLCompareFunction (0..7)
    uint32_t                depth_write_enable; // 0 or 1
    uint32_t                has_front_stencil;  // 0 => omit frontFaceStencil
    uint32_t                has_back_stencil;   // 0 => omit backFaceStencil
    aspf_mtl_stencil_desc_t front;
    aspf_mtl_stencil_desc_t back;
} aspf_mtl_depth_stencil_desc_t;

// 64 B, align 4 — full MTLSamplerDescriptor
// reduction_mode != 0 and lod_bias != 0.0f require macOS/iOS 26.0+ (fail pre-26).
typedef struct {
    uint32_t min_filter;
    uint32_t mag_filter;
    uint32_t mip_filter;
    uint32_t max_anisotropy;      // 0 => omit (default 1); otherwise 1..16
    uint32_t s_addr;              // MTLSamplerAddressMode (0..5)
    uint32_t t_addr;
    uint32_t r_addr;
    uint32_t border_color;        // MTLSamplerBorderColor (0..2)
    uint32_t reduction_mode;      // MTLSamplerReductionMode (0=WeightedAvg, 1=Min, 2=Max)
    uint32_t compare_fn;          // MTLCompareFunction (0..7)
    float    lod_min_clamp;       // default 0.0f (must be non-NaN)
    float    lod_max_clamp;       // default FLT_MAX (must be non-NaN)
    float    lod_bias;            // default 0.0f (must be finite)
    int32_t  normalized_coords;   // 0=NO, non-zero=YES
    int32_t  support_arg_buffers; // 0=NO, non-zero=YES
    uint32_t _pad;
} aspf_mtl_sampler_desc_v2_t;

// 16 B, align 4 — MTLVertexBufferLayoutDescriptor with instancing
typedef struct {
    uint32_t buffer_index;  // < 31
    uint32_t stride;
    uint32_t step_function; // MTLVertexStepFunction: 0=Constant, 1=PerVertex, 2=PerInstance
    uint32_t step_rate;     // 0 when Constant, >= 1 otherwise
} aspf_mtl_vtx_layout_v2_t;

// 40 B, align 4 — extended MTL4RenderPipelineDescriptor options
typedef struct {
    uint32_t topology_class;         // MTLPrimitiveTopologyClass (0..3)
    uint32_t sample_count;           // 0 => 1
    uint32_t alpha_to_coverage;      // MTL4AlphaToCoverageState (0=Disabled, 1=Enabled)
    uint32_t alpha_to_one;           // MTL4AlphaToOneState (0=Disabled, 1=Enabled)
    uint32_t rasterization_enabled;  // 0=NO, 1=YES
    uint32_t max_vertex_amp;         // 0 => 1
    uint32_t color_mapping_state;    // MTL4LogicalToPhysicalColorAttachmentMappingState (0=Identity, 1=Inherited)
    uint32_t support_icb;            // MTL4IndirectCommandBufferSupportState (0=Disabled, 1=Enabled)
    uint32_t support_vs_binary_link; // 0 or 1
    uint32_t support_fs_binary_link; // 0 or 1
} aspf_mtl4_render_pso_opts_t;

// 40 B, align 4 — extended MTL4ComputePipelineDescriptor options
typedef struct {
    uint32_t max_total_threads_per_tg; // 0 => leave driver default
    uint32_t req_tg_x;                 // all three 0 => leave unset
    uint32_t req_tg_y;
    uint32_t req_tg_z;
    uint32_t tg_size_mult_exec_width;  // 0 or 1
    uint32_t support_binary_link;      // 0 or 1
    uint32_t support_icb;              // MTL4IndirectCommandBufferSupportState (0..1)
    int32_t  contention_relief;        // < 0 unset, else MTLContentionRelief (macOS/iOS 27.0+)
    int32_t  forward_progress;         // < 0 unset, else MTLForwardProgressUsage (macOS/iOS 27.0+)
    int32_t  persistent_kernel;        // 0 or 1 (macOS/iOS 27.0+; rejects forward_progress==1)
} aspf_mtl4_compute_pso_opts_t;

// 88 B, align 8 — MTLRenderPassColorAttachmentDescriptor with depthPlane & MSAA resolve
typedef struct {
    aspf_mtl_t texture;
    uint32_t   level;
    uint32_t   slice;
    uint32_t   depth_plane;
    uint32_t   load_action;
    uint32_t   store_action;
    uint32_t   _pad;
    aspf_mtl_t resolve_texture; // 0 => none
    uint32_t   resolve_level;
    uint32_t   resolve_slice;
    uint32_t   resolve_depth_plane;
    uint32_t   _pad2;
    double     clear_r;
    double     clear_g;
    double     clear_b;
    double     clear_a;
} aspf_mtl4_rp_color_v2_t;

// 64 B, align 8 — MTLRenderPassDepthAttachmentDescriptor
typedef struct {
    aspf_mtl_t texture;
    uint32_t   level;
    uint32_t   slice;
    uint32_t   depth_plane;
    uint32_t   load_action;
    uint32_t   store_action;
    uint32_t   resolve_filter; // MTLMultisampleDepthResolveFilter (0=Sample0, 1=Min, 2=Max)
    aspf_mtl_t resolve_texture;
    uint32_t   resolve_level;
    uint32_t   resolve_slice;
    uint32_t   resolve_depth_plane;
    uint32_t   _pad;
    double     clear_depth;
} aspf_mtl4_rp_depth_t;

// 56 B, align 8 — MTLRenderPassStencilAttachmentDescriptor
typedef struct {
    aspf_mtl_t texture;
    uint32_t   level;
    uint32_t   slice;
    uint32_t   depth_plane;
    uint32_t   load_action;
    uint32_t   store_action;
    uint32_t   resolve_filter; // MTLMultisampleStencilResolveFilter (0=Sample0, 1=DepthResolved)
    aspf_mtl_t resolve_texture;
    uint32_t   resolve_level;
    uint32_t   resolve_slice;
    uint32_t   resolve_depth_plane;
    uint32_t   clear_stencil;
} aspf_mtl4_rp_stencil_t;

// 8 B, align 4 — mirrors MTLSamplePosition
typedef struct {
    float x;
    float y;
} aspf_mtl_sample_pos_t;

// 40 B, align 8 — pass-level MTL4RenderPassDescriptor fields
typedef struct {
    uint32_t   render_target_width;         // 0 => default
    uint32_t   render_target_height;        // 0 => default
    uint32_t   render_target_array_length;  // 0 => default
    uint32_t   default_raster_sample_count; // 0 => default
    uint32_t   support_color_mapping;       // 0 or 1
    uint32_t   encoder_options;             // MTL4RenderEncoderOptions (bit 0=Suspending, bit 1=Resuming)
    aspf_mtl_t visibility_result_buf;       // 0 => nil
    uint32_t   visibility_result_type;      // MTLVisibilityResultType (0=Reset, 1=Accumulate)
    uint32_t   _pad;
} aspf_mtl4_rp_desc_t;

// 48 B, align 8 — mirrors MTLViewport
typedef struct {
    double x, y, w, h, znear, zfar;
} aspf_mtl_viewport_t;

// 16 B, align 4 — mirrors MTLScissorRect (widened to NSUInteger in bridge)
typedef struct {
    uint32_t x, y, w, h;
} aspf_mtl_scissor_t;

// 40 B, align 8 — CAMetalLayer backing metrics
typedef struct {
    double drawable_w;
    double drawable_h;
    double bounds_w;
    double bounds_h;
    double contents_scale;
} aspf_mtl_layer_metrics_t;

// ---------------------------------------------------------------------------
// v2 Additive Surface — Functions (66)
// ---------------------------------------------------------------------------

// --- Device capability & alignment queries (7) ---
int32_t  aspf_mtl_device_supports_float32_filtering(aspf_mtl_t dev);
int32_t  aspf_mtl_device_supports_bc_compression(aspf_mtl_t dev);
uint64_t aspf_mtl_device_min_linear_tex_align(aspf_mtl_t dev, uint32_t pixel_format);
uint64_t aspf_mtl_device_min_tex_buf_align(aspf_mtl_t dev, uint32_t pixel_format);
int32_t  aspf_mtl_device_heap_buffer_size_align(aspf_mtl_t dev, uint64_t len, uint32_t options, aspf_mtl_size_align_t *out);
int32_t  aspf_mtl_device_heap_texture_size_align(aspf_mtl_t dev, const aspf_mtl_tex_desc_t *desc, aspf_mtl_size_align_t *out);
uint64_t aspf_mtl_device_timestamp_frequency(aspf_mtl_t dev);

// --- Resource / object labels, introspection & buffer-backed textures (5) ---
void       aspf_mtl_object_set_label(aspf_mtl_t obj, const char *label);
uint32_t   aspf_mtl_resource_storage_mode(aspf_mtl_t res);
uint32_t   aspf_mtl_resource_options(aspf_mtl_t res);
int32_t    aspf_mtl_texture_get_info(aspf_mtl_t tex, aspf_mtl_tex_info_t *out);
aspf_mtl_t aspf_mtl_buffer_new_texture(
    aspf_mtl_t buf, const aspf_mtl_tex_desc_t *desc,
    uint64_t offset, uint64_t bytes_per_row, const char *label
);

// --- MTLHeap & placed allocation (8) ---
aspf_mtl_t aspf_mtl_heap_new(aspf_mtl_t dev, const aspf_mtl_heap_desc_t *desc, const char *label, char *err, uint32_t err_cap);
uint64_t   aspf_mtl_heap_size(aspf_mtl_t heap);
uint64_t   aspf_mtl_heap_used_size(aspf_mtl_t heap);
uint64_t   aspf_mtl_heap_current_allocated_size(aspf_mtl_t heap);
aspf_mtl_t aspf_mtl_heap_new_buffer(aspf_mtl_t heap, uint64_t len, uint32_t options, const char *label);
aspf_mtl_t aspf_mtl_heap_new_buffer_at(aspf_mtl_t heap, uint64_t len, uint32_t options, uint64_t offset, const char *label);
aspf_mtl_t aspf_mtl_heap_new_texture(aspf_mtl_t heap, const aspf_mtl_tex_desc_t *desc, const char *label);
aspf_mtl_t aspf_mtl_heap_new_texture_at(aspf_mtl_t heap, const aspf_mtl_tex_desc_t *desc, uint64_t offset, const char *label);

// --- MTLTextureViewPool (macOS/iOS 26.0+) (5) ---
int32_t    aspf_mtl_device_supports_tex_view_pool(aspf_mtl_t dev);
aspf_mtl_t aspf_mtl_tex_view_pool_new(aspf_mtl_t dev, uint32_t view_count, const char *label, char *err, uint32_t err_cap);
uint64_t   aspf_mtl_tex_view_pool_set(aspf_mtl_t pool, aspf_mtl_t tex, uint32_t index);
uint64_t   aspf_mtl_tex_view_pool_set_desc(
    aspf_mtl_t pool, aspf_mtl_t tex, uint32_t pixel_format, uint32_t tex_type,
    uint32_t level_loc, uint32_t level_len, uint32_t slice_loc, uint32_t slice_len,
    uint32_t swizzle_rgba_packed, float min_lod, uint32_t index
);
uint64_t   aspf_mtl_tex_view_pool_set_buffer(
    aspf_mtl_t pool, aspf_mtl_t buf, const aspf_mtl_tex_desc_t *desc,
    uint64_t offset, uint64_t bytes_per_row, uint32_t index
);

// --- Depth/stencil state, Sampler v2, ArgumentTable v2 (4) ---
aspf_mtl_t aspf_mtl_depth_stencil_new(aspf_mtl_t dev, const aspf_mtl_depth_stencil_desc_t *desc, const char *label);
aspf_mtl_t aspf_mtl_sampler_new_v2(aspf_mtl_t dev, const aspf_mtl_sampler_desc_v2_t *desc, const char *label, char *err, uint32_t err_cap);
aspf_mtl_t aspf_mtl4_arg_table_new_v2(
    aspf_mtl_t dev, uint32_t max_bufs, uint32_t max_texs, uint32_t max_smps,
    int32_t init_bindings, int32_t support_attr_strides, const char *label,
    char *err, uint32_t err_cap
);
void       aspf_mtl4_arg_table_set_address_stride(aspf_mtl_t tbl, uint64_t gpu_addr, uint64_t stride, uint32_t idx);

// --- Queue, CommandBuffer & Encoder batch residency / debug markers (9) ---
aspf_mtl_t aspf_mtl4_queue_new_labeled(aspf_mtl_t dev, const char *label, char *err, uint32_t err_cap);
void       aspf_mtl4_queue_add_residency_batch(aspf_mtl_t q, const aspf_mtl_t *sets, uint32_t count);
void       aspf_mtl4_queue_remove_residency_batch(aspf_mtl_t q, const aspf_mtl_t *sets, uint32_t count);
void       aspf_mtl4_cb_use_residency_batch(aspf_mtl_t cb, const aspf_mtl_t *sets, uint32_t count);
void       aspf_mtl4_cb_push_debug_group(aspf_mtl_t cb, const char *label);
void       aspf_mtl4_cb_pop_debug_group(aspf_mtl_t cb);
void       aspf_mtl4_enc_push_debug_group(aspf_mtl_t enc, const char *label);
void       aspf_mtl4_enc_pop_debug_group(aspf_mtl_t enc);
void       aspf_mtl4_enc_insert_debug_signpost(aspf_mtl_t enc, const char *label);

// --- Render & Compute PSO v2 (2) ---
// In render_pso_new_v2, colors[i].blend_enable maps:
//   0=MTL4BlendStateDisabled, 1=MTL4BlendStateEnabled, 2=MTL4BlendStateUnspecialized (>2 fails).
aspf_mtl_t aspf_mtl4_render_pso_new_v2(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t vs_lib, const char *vs_name, aspf_mtl_t fs_lib_opt, const char *fs_name_opt,
    const aspf_mtl_vtx_attr_t *attrs, uint32_t attr_count,
    const aspf_mtl_vtx_layout_v2_t *layouts, uint32_t layout_count,
    const aspf_mtl4_color_att_t *colors, uint32_t color_count,
    const aspf_mtl4_render_pso_opts_t *opts,
    const char *label, char *err, uint32_t err_cap
);
aspf_mtl_t aspf_mtl4_compute_pso_new_v2(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t lib, const char *fn_name,
    const aspf_mtl4_compute_pso_opts_t *opts,
    const char *label, char *err, uint32_t err_cap
);

// --- RenderPass v2 & RenderCommandEncoder state / instanced draws (14) ---
aspf_mtl_t aspf_mtl4_render_enc_begin_v2(
    aspf_mtl_t cb,
    const aspf_mtl4_rp_color_v2_t *colors, uint32_t color_count,
    const aspf_mtl4_rp_depth_t *depth_opt,
    const aspf_mtl4_rp_stencil_t *stencil_opt,
    const aspf_mtl4_rp_desc_t *rp_opt,
    const aspf_mtl_sample_pos_t *sample_pos_opt, uint32_t sample_pos_count,
    const char *label, char *err, uint32_t err_cap
);
void aspf_mtl4_render_enc_set_viewports(aspf_mtl_t enc, const aspf_mtl_viewport_t *vps, uint32_t count);
void aspf_mtl4_render_enc_set_scissors(aspf_mtl_t enc, const aspf_mtl_scissor_t *rects, uint32_t count);
void aspf_mtl4_render_enc_set_depth_stencil(aspf_mtl_t enc, aspf_mtl_t dss_opt);
void aspf_mtl4_render_enc_set_blend_color(aspf_mtl_t enc, float r, float g, float b, float a);
void aspf_mtl4_render_enc_set_stencil_ref(aspf_mtl_t enc, uint32_t ref_val);
void aspf_mtl4_render_enc_set_stencil_ref_sep(aspf_mtl_t enc, uint32_t front_ref, uint32_t back_ref);
void aspf_mtl4_render_enc_set_triangle_fill_mode(aspf_mtl_t enc, uint32_t fill_mode);
void aspf_mtl4_render_enc_set_depth_bias(aspf_mtl_t enc, float bias, float slope_scale, float clamp);
void aspf_mtl4_render_enc_set_depth_clip_mode(aspf_mtl_t enc, uint32_t clip_mode);
// WARNING: Apple AGX G15 drivers trap on setDepthTestMinBound:maxBound: (see
// crates/d3d12-metal/src/metal/cmdlist/draw.rs:1286-1287); D3D12 leaves depth bounds
// unsupported and only Vulkan exposes it when gated.
void aspf_mtl4_render_enc_set_depth_bounds(aspf_mtl_t enc, float min_bound, float max_bound);
void aspf_mtl4_render_enc_set_visibility_mode(aspf_mtl_t enc, uint32_t mode, uint64_t offset);
void aspf_mtl4_render_enc_draw_instanced(
    aspf_mtl_t enc, uint32_t prim_type,
    uint32_t vstart, uint32_t vcount, uint32_t inst_count, uint32_t base_inst
);
void aspf_mtl4_render_enc_draw_indexed_instanced(
    aspf_mtl_t enc, uint32_t prim_type,
    uint32_t idx_count, uint32_t idx_type, uint64_t idx_gpu_addr, uint64_t idx_len,
    uint32_t inst_count, int32_t base_vertex, uint32_t base_inst
);

// --- ComputeCommandEncoder blit / copy / fill / mipmap / optimize (9) ---
// Return 0 on success, -1 on invalid args / bounds error / exception.
int32_t aspf_mtl4_compute_enc_copy_buf(
    aspf_mtl_t enc, aspf_mtl_t src, uint64_t src_off,
    aspf_mtl_t dst, uint64_t dst_off, uint64_t size
);
// Per Metal spec, offset and len must be 4-byte aligned and len > 0.
int32_t aspf_mtl4_compute_enc_fill_buf(
    aspf_mtl_t enc, aspf_mtl_t buf, uint64_t offset, uint64_t len, uint8_t value
);
int32_t aspf_mtl4_compute_enc_copy_buf_to_tex(
    aspf_mtl_t enc, aspf_mtl_t src, uint64_t src_off, uint64_t src_bpr, uint64_t src_bpi,
    uint32_t w, uint32_t h, uint32_t d,
    aspf_mtl_t dst, uint32_t dst_slice, uint32_t dst_level,
    uint32_t dst_x, uint32_t dst_y, uint32_t dst_z, uint32_t blit_options
);
int32_t aspf_mtl4_compute_enc_copy_tex_to_buf(
    aspf_mtl_t enc, aspf_mtl_t src, uint32_t src_slice, uint32_t src_level,
    uint32_t src_x, uint32_t src_y, uint32_t src_z,
    uint32_t w, uint32_t h, uint32_t d,
    aspf_mtl_t dst, uint64_t dst_off, uint64_t dst_bpr, uint64_t dst_bpi, uint32_t blit_options
);
int32_t aspf_mtl4_compute_enc_copy_tex(
    aspf_mtl_t enc,
    aspf_mtl_t src, uint32_t src_slice, uint32_t src_level, uint32_t src_x, uint32_t src_y, uint32_t src_z,
    uint32_t w, uint32_t h, uint32_t d,
    aspf_mtl_t dst, uint32_t dst_slice, uint32_t dst_level, uint32_t dst_x, uint32_t dst_y, uint32_t dst_z
);
int32_t aspf_mtl4_compute_enc_copy_tex_whole(aspf_mtl_t enc, aspf_mtl_t src, aspf_mtl_t dst);
int32_t aspf_mtl4_compute_enc_copy_tex_slices(
    aspf_mtl_t enc, aspf_mtl_t src, uint32_t src_slice, uint32_t src_level,
    aspf_mtl_t dst, uint32_t dst_slice, uint32_t dst_level,
    uint32_t slice_count, uint32_t level_count
);
int32_t aspf_mtl4_compute_enc_gen_mipmaps(aspf_mtl_t enc, aspf_mtl_t tex);
int32_t aspf_mtl4_compute_enc_optimize_tex_gpu(aspf_mtl_t enc, aspf_mtl_t tex);

// --- CAMetalLayer & CAMetalDrawable (3) ---
int32_t aspf_mtl_layer_get_metrics(aspf_mtl_t layer, aspf_mtl_layer_metrics_t *out);
// colorspace_id: 0=nil (disable matching), 1=sRGB, 2=ExtendedLinearSRGB,
//                3=ITUR_2020, 4=ITUR_2100_PQ, 5=ITUR_2100_HLG.
// wants_edr: < 0 leaves unchanged, 0=NO, > 0=YES.
int32_t aspf_mtl_layer_set_colorspace(aspf_mtl_t layer, uint32_t colorspace_id, int32_t wants_edr);
// Calls presentAfterMinimumDuration: when finite && > 0.0, else [drawable present].
void    aspf_mtl_drawable_present_min_dur(aspf_mtl_t drawable, double min_duration_secs);

// ---------------------------------------------------------------------------
// v3 Additive Surface — Status codes
// ---------------------------------------------------------------------------
#define ASPF_M4_ERR_OK             0
#define ASPF_M4_ERR_FAILED        (-1)
#define ASPF_M4_ERR_OUT_OF_BOUNDS (-2)
#define ASPF_M4_ERR_UNSUPPORTED   (-3)
#define ASPF_M4_ERR_INVALID_ARG   (-4)

// ---------------------------------------------------------------------------
// v3 Additive Surface — Zero-pad structs (16)
// ---------------------------------------------------------------------------

// 24 B, align 8 — MTLVertexBufferLayoutDescriptor with 64-bit stride
// (supports MTLBufferLayoutStrideDynamic == UINT64_MAX).
typedef struct {
    uint64_t stride;
    uint32_t buffer_index;  // < 31
    uint32_t step_function; // MTLVertexStepFunction: 0=Constant, 1=PerVertex, 2=PerInstance
    uint32_t step_rate;     // 0 when Constant, >= 1 otherwise
    uint32_t _pad;
} aspf_mtl_vtx_layout_v3_t;

// 40 B, align 4 — mirrors MTLIndirectCommandBufferDescriptor.
// command_types: MTLIndirectCommandType bitmask (valid mask 0x1EF, must be non-zero).
// flags (valid mask 0x7FF):
//   bit 0: inheritPipelineState       bit 6:  inheritFrontFacingWinding (26+)
//   bit 1: inheritBuffers             bit 7:  inheritTriangleFillMode (26+)
//   bit 2: inheritDepthStencilState   bit 8:  supportRayTracing
//   bit 3: inheritDepthBias (26+)     bit 9:  supportDynamicAttributeStride
//   bit 4: inheritDepthClipMode (26+) bit 10: supportColorAttachmentMapping (26+)
//   bit 5: inheritCullMode (26+)
typedef struct {
    uint32_t command_types;
    uint32_t flags;
    uint32_t max_vertex_buf_binds;
    uint32_t max_fragment_buf_binds;
    uint32_t max_kernel_buf_binds;
    uint32_t max_kernel_tg_mem_binds;
    uint32_t max_object_buf_binds;
    uint32_t max_mesh_buf_binds;
    uint32_t max_object_tg_mem_binds;
    uint32_t _pad;
} aspf_mtl_icb_desc_t;

// 24 B, align 8 — mirrors MTLAccelerationStructureSizes.
typedef struct {
    uint64_t acceleration_structure_size;
    uint64_t build_scratch_size;
    uint64_t refit_scratch_size;
} aspf_mtl_as_sizes_t;

// 112 B, align 8 — mirrors MTL4AccelerationStructureTriangleGeometryDescriptor (kind=0)
// and MTL4AccelerationStructureBoundingBoxGeometryDescriptor (kind=1).
// flags: bit 0 = opaque, bit 1 = allowDuplicateIntersectionFunctionInvocation.
typedef struct {
    uint32_t kind;                // 0 = triangles, 1 = bounding boxes
    uint32_t flags;               // valid mask 0x3
    uint32_t ift_offset;          // intersectionFunctionTableOffset
    uint32_t vertex_format;       // MTLAttributeFormat (triangles; 0 => Float3 = 30)
    uint32_t index_type;          // MTLIndexType (triangles; 0=UInt16, 1=UInt32)
    uint32_t prim_count;          // triangleCount or boundingBoxCount
    uint32_t matrix_layout;       // MTLMatrixLayout (0=ColumnMajor, 1=RowMajor)
    uint32_t _pad;
    uint64_t data_addr;           // vertexBuffer or boundingBoxBuffer GPU address
    uint64_t data_len;            // vertexBuffer or boundingBoxBuffer length in bytes
    uint64_t data_stride;         // 0 => tightly packed default
    uint64_t index_addr;          // 0 => non-indexed (triangles only)
    uint64_t index_len;
    uint64_t transform_addr;      // 0 => none (triangles only; 48 B MTLPackedFloat4x3)
    uint64_t transform_len;
    uint64_t prim_data_addr;      // 0 => none
    uint64_t prim_data_len;
    uint32_t prim_data_stride;    // multiple of 4 (0 => equal to elem size)
    uint32_t prim_data_elem_size; // multiple of 4
} aspf_mtl4_as_geom_desc_t;

// 40 B, align 8 — mirrors MTL4InstanceAccelerationStructureDescriptor.
// In Metal 4, instance_desc_type must be Indirect (3) or IndirectMotion (4).
typedef struct {
    uint64_t instance_buf_addr;
    uint64_t instance_buf_len;
    uint64_t instance_stride;    // 0 => tightly packed, else >= 72 & multiple of 4
    uint32_t instance_count;
    uint32_t instance_desc_type; // 3 = Indirect, 4 = IndirectMotion
    uint32_t matrix_layout;      // MTLMatrixLayout (0=ColumnMajor, 1=RowMajor)
    uint32_t _pad;
} aspf_mtl4_as_instance_desc_t;

// 64 B, align 8 — Metal 4 visible/intersection-function-table compute dispatch
// backing ComputeEncoder.dispatch_rays (MTL4ComputeCommandEncoder has no native
// dispatchRays:/SBT selector in MacOSX27.3.sdk).
typedef struct {
    aspf_mtl_t accel;       // optional MTLAccelerationStructure (0 => omit)
    aspf_mtl_t vft;         // optional MTLVisibleFunctionTable (0 => omit)
    aspf_mtl_t ift;         // optional MTLIntersectionFunctionTable (0 => omit)
    uint32_t   accel_index; // buffer binding index in arg_table (when accel != 0)
    uint32_t   vft_index;   // buffer binding index in arg_table (when vft != 0)
    uint32_t   ift_index;   // buffer binding index in arg_table (when ift != 0)
    uint32_t   width;       // ray grid width
    uint32_t   height;      // ray grid height
    uint32_t   depth;       // ray grid depth
    uint32_t   tg_x;        // threadsPerThreadgroup.width (> 0)
    uint32_t   tg_y;        // threadsPerThreadgroup.height (> 0)
    uint32_t   tg_z;        // threadsPerThreadgroup.depth (> 0)
    uint32_t   _pad;
} aspf_mtl4_dispatch_rays_desc_t;

// 80 B, align 4 — mirrors MTL4MeshRenderPipelineDescriptor options.
// depth_pixel_format and stencil_pixel_format are reserved because Metal 4 sets
// depth/stencil pixel formats dynamically on MTL4RenderPassDescriptor.
// flags (valid mask 0x1F):
//   bit 0: objectThreadgroupSizeIsMultipleOfThreadExecutionWidth
//   bit 1: meshThreadgroupSizeIsMultipleOfThreadExecutionWidth
//   bit 2: supportObjectBinaryLinking
//   bit 3: supportMeshBinaryLinking
//   bit 4: supportFragmentBinaryLinking
typedef struct {
    uint32_t max_total_threads_per_object_tg;
    uint32_t max_total_threads_per_mesh_tg;
    uint32_t req_object_tg_x;
    uint32_t req_object_tg_y;
    uint32_t req_object_tg_z;
    uint32_t req_mesh_tg_x;
    uint32_t req_mesh_tg_y;
    uint32_t req_mesh_tg_z;
    uint32_t payload_memory_length;
    uint32_t max_total_tgs_per_mesh_grid;
    uint32_t raster_sample_count;
    uint32_t alpha_to_coverage;
    uint32_t alpha_to_one;
    uint32_t rasterization_enabled;
    uint32_t max_vertex_amp;
    uint32_t color_mapping_state;
    uint32_t support_icb;
    uint32_t flags;
    uint32_t depth_pixel_format;
    uint32_t stencil_pixel_format;
} aspf_mtl4_mesh_pso_opts_t;

// 48 B, align 4 — mirrors MTLFXTemporalScalerDescriptor.
// flags (valid mask 0x3F):
//   bit 0: autoExposureEnabled
//   bit 1: requiresSynchronousInitialization
//   bit 2: inputContentPropertiesEnabled
//   bit 3: outputResolutionMotionVectorsEnabled (macOS 27.0+)
//   bit 4: jitteredMotionVectorsEnabled (macOS 27.0+)
//   bit 5: reactiveMaskTextureEnabled
typedef struct {
    uint32_t input_width;
    uint32_t input_height;
    uint32_t output_width;
    uint32_t output_height;
    uint32_t color_format;
    uint32_t depth_format;
    uint32_t motion_format;
    uint32_t output_format;
    uint32_t reactive_mask_format;
    float    input_content_min_scale;
    float    input_content_max_scale;
    uint32_t flags;
} aspf_mtl4fx_temporal_desc_t;

// 88 B, align 8 — per-frame parameters for MTL4FXTemporalScaler encode.
// flags (valid mask 0x3): bit 0 = reset, bit 1 = depthReversed.
typedef struct {
    aspf_mtl_t color_tex;
    aspf_mtl_t depth_tex;
    aspf_mtl_t motion_tex;
    aspf_mtl_t output_tex;
    aspf_mtl_t exposure_tex;
    aspf_mtl_t reactive_mask_tex;
    aspf_mtl_t fence;
    uint32_t   content_width;  // 0 => omit
    uint32_t   content_height; // 0 => omit
    float      pre_exposure;   // must be finite and > 0
    float      jitter_offset_x;
    float      jitter_offset_y;
    float      motion_vector_scale_x;
    float      motion_vector_scale_y;
    uint32_t   flags;
} aspf_mtl4fx_temporal_encode_t;

// 24 B, align 4 — required MTLTextureUsage masks for MTL4FXTemporalScaler.
typedef struct {
    uint32_t color;
    uint32_t depth;
    uint32_t motion;
    uint32_t reactive_mask;
    uint32_t output;
    uint32_t _pad;
} aspf_mtl4fx_temporal_usages_t;

// 68 B, align 4 — mirrors MTLFXTemporalDenoisedScalerDescriptor.
// flags (valid mask 0x3F):
//   bit 0: autoExposureEnabled                bit 3: specularHitDistanceTextureEnabled
//   bit 1: requiresSynchronousInitialization  bit 4: denoiseStrengthMaskTextureEnabled
//   bit 2: reactiveMaskTextureEnabled         bit 5: transparencyOverlayTextureEnabled
typedef struct {
    uint32_t input_width;
    uint32_t input_height;
    uint32_t output_width;
    uint32_t output_height;
    uint32_t color_format;
    uint32_t depth_format;
    uint32_t motion_format;
    uint32_t output_format;
    uint32_t diffuse_albedo_format;
    uint32_t specular_albedo_format;
    uint32_t normal_format;
    uint32_t roughness_format;
    uint32_t reactive_mask_format;
    uint32_t specular_hit_distance_format;
    uint32_t denoise_strength_mask_format;
    uint32_t transparency_overlay_format;
    uint32_t flags;
} aspf_mtl4fx_denoised_desc_t;

// 264 B, align 8 — per-frame parameters for MTL4FXTemporalDenoisedScaler encode.
// Matrices are column-major 4x4 (16 floats, matching simd_float4x4).
// flags (valid mask 0x3): bit 0 = shouldResetHistory, bit 1 = depthReversed.
typedef struct {
    aspf_mtl_t color_tex;
    aspf_mtl_t depth_tex;
    aspf_mtl_t motion_tex;
    aspf_mtl_t diffuse_albedo_tex;
    aspf_mtl_t specular_albedo_tex;
    aspf_mtl_t normal_tex;
    aspf_mtl_t roughness_tex;
    aspf_mtl_t specular_hit_distance_tex;
    aspf_mtl_t denoise_strength_mask_tex;
    aspf_mtl_t transparency_overlay_tex;
    aspf_mtl_t exposure_tex;
    aspf_mtl_t reactive_mask_tex;
    aspf_mtl_t output_tex;
    aspf_mtl_t fence;
    float      world_to_view[16];
    float      view_to_clip[16];
    float      pre_exposure;
    float      jitter_offset_x;
    float      jitter_offset_y;
    float      motion_vector_scale_x;
    float      motion_vector_scale_y;
    uint32_t   flags;
} aspf_mtl4fx_denoised_encode_t;

// 52 B, align 4 — required MTLTextureUsage masks for MTL4FXTemporalDenoisedScaler.
typedef struct {
    uint32_t color;
    uint32_t depth;
    uint32_t motion;
    uint32_t diffuse_albedo;
    uint32_t specular_albedo;
    uint32_t normal;
    uint32_t roughness;
    uint32_t specular_hit_distance;
    uint32_t denoise_strength_mask;
    uint32_t transparency_overlay;
    uint32_t reactive_mask;
    uint32_t output;
    uint32_t _pad;
} aspf_mtl4fx_denoised_usages_t;

// 48 B, align 8 — mirrors MTLFXFrameInterpolatorDescriptor.
// flags (valid mask 0x3):
//   bit 0: distortionTextureEnabled (macOS 27.0+)
//   bit 1: internal_history (sets requiresPrevColorTexture = NO, macOS 27.0+)
typedef struct {
    aspf_mtl_t scaler; // optional MTLFXFrameInterpolatableScaler (0 => nil)
    uint32_t   input_width;
    uint32_t   input_height;
    uint32_t   output_width;
    uint32_t   output_height;
    uint32_t   color_format;
    uint32_t   depth_format;
    uint32_t   motion_format;
    uint32_t   output_format;
    uint32_t   ui_texture_format; // 0 => none
    uint32_t   flags;
} aspf_mtl4fx_frame_interp_desc_t;

// 232 B, align 8 — per-frame parameters for MTL4FXFrameInterpolator encode.
// field_of_view_deg is vertical FOV in degrees (per MTLFXFrameInterpolatorBase.fieldOfView).
// flags (valid mask 0xF):
//   bit 0: shouldResetHistory       bit 2: uiTextureComposited
//   bit 1: depthReversed            bit 3: has_camera_matrices (macOS 27.0+)
typedef struct {
    aspf_mtl_t color_tex;
    aspf_mtl_t prev_color_tex;
    aspf_mtl_t depth_tex;
    aspf_mtl_t motion_tex;
    aspf_mtl_t ui_tex;
    aspf_mtl_t distortion_tex; // macOS 27.0+
    aspf_mtl_t output_tex;
    aspf_mtl_t fence;
    float      world_to_view[16];
    float      view_to_clip[16];
    float      delta_time;
    float      near_plane;
    float      far_plane;
    float      field_of_view_deg;
    float      aspect_ratio;
    float      jitter_offset_x;
    float      jitter_offset_y;
    float      motion_vector_scale_x;
    float      motion_vector_scale_y;
    uint32_t   flags;
} aspf_mtl4fx_frame_interp_encode_t;

// 24 B, align 4 — required MTLTextureUsage masks for MTL4FXFrameInterpolator.
typedef struct {
    uint32_t color;
    uint32_t depth;
    uint32_t motion;
    uint32_t ui;
    uint32_t output;
    uint32_t _pad;
} aspf_mtl4fx_frame_interp_usages_t;

// ---------------------------------------------------------------------------
// v3 Additive Surface — Functions
// ---------------------------------------------------------------------------

// --- Owning-device getters (4; return retained id<MTLDevice> or 0 if null/misaligned) ---
// Note: port-metal4 stores direct CFBridgingRetain handles with no global handle
// table; callers must not pass dangling post-release handles. Release non-zero
// returned handles once via aspf_mtl_release.
aspf_mtl_t aspf_mtl4_queue_owning_device(aspf_mtl_t q);
aspf_mtl_t aspf_mtl4_allocator_owning_device(aspf_mtl_t alloc);
aspf_mtl_t aspf_mtl4_cb_owning_device(aspf_mtl_t cb);
aspf_mtl_t aspf_mtl_event_owning_device(aspf_mtl_t ev);

// --- Render PSO v3 (64-bit vertex layout stride / MTLBufferLayoutStrideDynamic) ---
aspf_mtl_t aspf_mtl4_render_pso_new_v3(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t vs_lib, const char *vs_name, aspf_mtl_t fs_lib_opt, const char *fs_name_opt,
    const aspf_mtl_vtx_attr_t *attrs, uint32_t attr_count,
    const aspf_mtl_vtx_layout_v3_t *layouts, uint32_t layout_count,
    const aspf_mtl4_color_att_t *colors, uint32_t color_count,
    const aspf_mtl4_render_pso_opts_t *opts,
    const char *label, char *err, uint32_t err_cap
);

// --- ArgumentTable generic resource binding (AS / VFT / IFT / ICB) ---
int32_t aspf_mtl4_arg_table_set_resource(aspf_mtl_t tbl, uint64_t resource_id, uint32_t buffer_index);

// --- Indirect draw/dispatch & ICB ---
int32_t  aspf_mtl4_render_enc_draw_indirect(aspf_mtl_t enc, uint32_t prim_type, uint64_t indirect_gpu_addr);
int32_t  aspf_mtl4_render_enc_draw_indexed_indirect(
    aspf_mtl_t enc, uint32_t prim_type, uint32_t index_type,
    uint64_t index_gpu_addr, uint64_t index_len, uint64_t indirect_gpu_addr
);
int32_t  aspf_mtl4_compute_enc_dispatch_indirect(
    aspf_mtl_t enc, uint64_t indirect_gpu_addr, uint32_t tx, uint32_t ty, uint32_t tz
);
int32_t  aspf_mtl_icb_new(
    aspf_mtl_t dev, const aspf_mtl_icb_desc_t *desc,
    uint32_t max_command_count, uint32_t resource_options,
    const char *label, aspf_mtl_t *out_icb, char *err, uint32_t err_cap
);
uint64_t aspf_mtl_icb_size(aspf_mtl_t icb);
uint64_t aspf_mtl_icb_gpu_resource_id(aspf_mtl_t icb);
int32_t  aspf_mtl_icb_reset_range(aspf_mtl_t icb, uint32_t start, uint32_t count);
int32_t  aspf_mtl4_compute_enc_reset_icb(aspf_mtl_t enc, aspf_mtl_t icb, uint32_t start, uint32_t count);
int32_t  aspf_mtl4_render_enc_exec_icb(aspf_mtl_t enc, aspf_mtl_t icb, uint32_t start, uint32_t count);
int32_t  aspf_mtl4_compute_enc_exec_icb(aspf_mtl_t enc, aspf_mtl_t icb, uint32_t start, uint32_t count);

// --- Counter heaps / GPU timestamps ---
uint64_t aspf_mtl_device_counter_heap_entry_size(aspf_mtl_t dev, uint32_t heap_type);
int32_t  aspf_mtl4_counter_heap_new(
    aspf_mtl_t dev, uint32_t heap_type, uint32_t count, const char *label,
    aspf_mtl_t *out_heap, char *err, uint32_t err_cap
);
uint64_t aspf_mtl4_counter_heap_count(aspf_mtl_t heap);
uint32_t aspf_mtl4_counter_heap_type(aspf_mtl_t heap);
int32_t  aspf_mtl4_counter_heap_invalidate_range(aspf_mtl_t heap, uint32_t start, uint32_t count);
int32_t  aspf_mtl4_cb_write_timestamp(aspf_mtl_t cb, aspf_mtl_t heap, uint32_t index);
int32_t  aspf_mtl4_render_enc_write_timestamp(
    aspf_mtl_t enc, uint32_t granularity, uint32_t after_stage, aspf_mtl_t heap, uint32_t index
);
int32_t  aspf_mtl4_compute_enc_write_timestamp(
    aspf_mtl_t enc, uint32_t granularity, aspf_mtl_t heap, uint32_t index
);
int32_t  aspf_mtl4_enc_write_timestamp(
    aspf_mtl_t enc, uint32_t granularity, uint32_t after_render_stage, aspf_mtl_t heap, uint32_t index
);
int32_t  aspf_mtl4_cb_resolve_counter_heap(
    aspf_mtl_t cb, aspf_mtl_t heap, uint32_t start, uint32_t count,
    uint64_t dst_gpu_addr, uint64_t dst_len,
    aspf_mtl_t wait_fence_opt, aspf_mtl_t update_fence_opt
);
int32_t  aspf_mtl4_counter_heap_resolve_cpu(
    aspf_mtl_t heap, uint32_t start, uint32_t count,
    uint8_t *out_bytes, uint64_t out_cap, uint64_t *out_written
);
// Honestly returns ASPF_M4_ERR_UNSUPPORTED: MTL4CounterHeapType only provides
// Invalid (0) and Timestamp (1) in MacOSX27.3.sdk.
int32_t  aspf_mtl4_counter_heap_pipeline_statistics(
    aspf_mtl_t heap, uint32_t start, uint32_t count,
    uint8_t *out_bytes, uint64_t out_cap, uint64_t *out_written,
    char *err, uint32_t err_cap
);

// --- Ray tracing & acceleration structures ---
int32_t  aspf_mtl_device_supports_raytracing(aspf_mtl_t dev);
int32_t  aspf_mtl_device_supports_raytracing_from_render(aspf_mtl_t dev);
int32_t  aspf_mtl4_device_as_sizes(
    aspf_mtl_t dev, uint32_t usage,
    const aspf_mtl4_as_geom_desc_t *geoms, uint32_t geom_count,
    const aspf_mtl4_as_instance_desc_t *inst_opt,
    aspf_mtl_as_sizes_t *out_sizes, char *err, uint32_t err_cap
);
int32_t  aspf_mtl_as_new(
    aspf_mtl_t dev, uint64_t size, const char *label,
    aspf_mtl_t *out_as, char *err, uint32_t err_cap
);
uint64_t aspf_mtl_as_size(aspf_mtl_t accel);
uint64_t aspf_mtl_as_gpu_resource_id(aspf_mtl_t accel);
int32_t  aspf_mtl4_compute_enc_build_as(
    aspf_mtl_t enc, aspf_mtl_t dst_as, uint32_t usage,
    const aspf_mtl4_as_geom_desc_t *geoms, uint32_t geom_count,
    const aspf_mtl4_as_instance_desc_t *inst_opt,
    uint64_t scratch_addr, uint64_t scratch_len,
    char *err, uint32_t err_cap
);
int32_t  aspf_mtl4_compute_enc_refit_as(
    aspf_mtl_t enc, aspf_mtl_t src_as, aspf_mtl_t dst_as_opt, uint32_t usage,
    const aspf_mtl4_as_geom_desc_t *geoms, uint32_t geom_count,
    const aspf_mtl4_as_instance_desc_t *inst_opt,
    uint64_t scratch_addr, uint64_t scratch_len, uint32_t refit_options,
    char *err, uint32_t err_cap
);
int32_t  aspf_mtl4_compute_enc_copy_as(aspf_mtl_t enc, aspf_mtl_t src_as, aspf_mtl_t dst_as);
int32_t  aspf_mtl4_compute_enc_copy_compact_as(aspf_mtl_t enc, aspf_mtl_t src_as, aspf_mtl_t dst_as);
int32_t  aspf_mtl4_compute_enc_write_compacted_as_size(
    aspf_mtl_t enc, aspf_mtl_t src_as, uint64_t dst_gpu_addr, uint64_t dst_len
);
int32_t  aspf_mtl_vft_new(
    aspf_mtl_t compute_pso, uint32_t function_count, const char *label,
    aspf_mtl_t *out_vft, char *err, uint32_t err_cap
);
int32_t  aspf_mtl_vft_new_render(
    aspf_mtl_t render_pso, uint32_t stage, uint32_t function_count, const char *label,
    aspf_mtl_t *out_vft, char *err, uint32_t err_cap
);
uint64_t aspf_mtl_vft_gpu_resource_id(aspf_mtl_t vft);
int32_t  aspf_mtl_ift_new(
    aspf_mtl_t compute_pso, uint32_t function_count, const char *label,
    aspf_mtl_t *out_ift, char *err, uint32_t err_cap
);
int32_t  aspf_mtl_ift_new_render(
    aspf_mtl_t render_pso, uint32_t stage, uint32_t function_count, const char *label,
    aspf_mtl_t *out_ift, char *err, uint32_t err_cap
);
uint64_t aspf_mtl_ift_gpu_resource_id(aspf_mtl_t ift);
int32_t  aspf_mtl_ift_set_opaque_triangle(aspf_mtl_t ift, uint32_t signature, uint32_t index);
int32_t  aspf_mtl4_compute_enc_dispatch_rays(
    aspf_mtl_t enc, aspf_mtl_t compute_pso, aspf_mtl_t arg_table,
    const aspf_mtl4_dispatch_rays_desc_t *desc, char *err, uint32_t err_cap
);

// --- Mesh / Amplification pipelines & draws ---
int32_t aspf_mtl4_mesh_pso_new(
    aspf_mtl_t compiler_opt, aspf_mtl_t archive_opt, aspf_mtl_t serializer_opt,
    aspf_mtl_t obj_lib_opt, const char *obj_name_opt,
    aspf_mtl_t mesh_lib, const char *mesh_name,
    aspf_mtl_t fs_lib_opt, const char *fs_name_opt,
    const aspf_mtl4_color_att_t *colors, uint32_t color_count,
    const aspf_mtl4_mesh_pso_opts_t *opts,
    const char *label, aspf_mtl_t *out_pso, char *err, uint32_t err_cap
);
int32_t aspf_mtl4_render_enc_draw_mesh_tgs(
    aspf_mtl_t enc,
    uint32_t gx, uint32_t gy, uint32_t gz,
    uint32_t ox, uint32_t oy, uint32_t oz,
    uint32_t mx, uint32_t my, uint32_t mz
);
int32_t aspf_mtl4_render_enc_draw_mesh_tgs_indirect(
    aspf_mtl_t enc, uint64_t indirect_gpu_addr,
    uint32_t ox, uint32_t oy, uint32_t oz,
    uint32_t mx, uint32_t my, uint32_t mz
);

// --- MetalFX Temporal / Denoised / Frame Interpolator ---
// Note: under macOS 27.2.1 MTL_SHADER_VALIDATION=1 (MTLGPUDebug),
// MTLGPUDebugMTL4CommandBuffer retains an unretained reference to a scaler's
// internal MTLGPUDebugHeap across beginCommandBufferWithAllocator: reuse.
// When GPU shader validation is active, release any MTL4CommandBuffer that
// encoded a MetalFX effect before releasing that scaler/interpolator.
int32_t aspf_mtl4fx_supports_temporal(aspf_mtl_t dev);
int32_t aspf_mtl4fx_temporal_new(
    aspf_mtl_t dev, aspf_mtl_t compiler, const aspf_mtl4fx_temporal_desc_t *desc,
    aspf_mtl_t *out_scaler, char *err, uint32_t err_cap
);
int32_t aspf_mtl4fx_temporal_usages(aspf_mtl_t scaler, aspf_mtl4fx_temporal_usages_t *out);
int32_t aspf_mtl4fx_temporal_encode(
    aspf_mtl_t scaler, aspf_mtl_t cb, const aspf_mtl4fx_temporal_encode_t *params,
    char *err, uint32_t err_cap
);

int32_t aspf_mtl4fx_supports_temporal_denoised(aspf_mtl_t dev);
int32_t aspf_mtl4fx_temporal_denoised_new(
    aspf_mtl_t dev, aspf_mtl_t compiler, const aspf_mtl4fx_denoised_desc_t *desc,
    aspf_mtl_t *out_scaler, char *err, uint32_t err_cap
);
int32_t aspf_mtl4fx_temporal_denoised_usages(aspf_mtl_t scaler, aspf_mtl4fx_denoised_usages_t *out);
int32_t aspf_mtl4fx_temporal_denoised_encode(
    aspf_mtl_t scaler, aspf_mtl_t cb, const aspf_mtl4fx_denoised_encode_t *params,
    char *err, uint32_t err_cap
);

int32_t aspf_mtl4fx_supports_frame_interpolator(aspf_mtl_t dev);
int32_t aspf_mtl4fx_frame_interpolator_new(
    aspf_mtl_t dev, aspf_mtl_t compiler, const aspf_mtl4fx_frame_interp_desc_t *desc,
    aspf_mtl_t *out_interp, char *err, uint32_t err_cap
);
int32_t aspf_mtl4fx_frame_interpolator_usages(aspf_mtl_t interp, aspf_mtl4fx_frame_interp_usages_t *out);
int32_t aspf_mtl4fx_frame_interpolator_encode(
    aspf_mtl_t interp, aspf_mtl_t cb, const aspf_mtl4fx_frame_interp_encode_t *params,
    char *err, uint32_t err_cap
);

// ---------------------------------------------------------------------------
// v4 Additive Surface — Activity/QoS, W8 Metal 4 Selectors, Feedback & Sparse
// ---------------------------------------------------------------------------

// 24 B, align 8 — snapshot of MTL4CommitFeedback published by GCD callback.
typedef struct {
    uint32_t done;
    uint32_t has_error;
    double   gpu_start_time;
    double   gpu_end_time;
} aspf_mtl4_commit_feedback_t;

// 40 B, align 4 — MetalFX temporal scaler subrect content/output offsets (macOS/iOS 27.0+).
typedef struct {
    uint32_t color_x;
    uint32_t color_y;
    uint32_t depth_x;
    uint32_t depth_y;
    uint32_t motion_x;
    uint32_t motion_y;
    uint32_t reactive_x;
    uint32_t reactive_y;
    uint32_t output_x;
    uint32_t output_y;
} aspf_mtl4fx_temporal_offsets_t;

// 48 B, align 8 — mirrors MTL4UpdateSparseTextureMappingOperation.
// mode: 0 = Map, 1 = Unmap (MTLSparseTextureMappingMode).
typedef struct {
    uint32_t mode;
    uint32_t level;
    uint32_t slice;
    uint32_t x;
    uint32_t y;
    uint32_t z;
    uint32_t w;
    uint32_t h;
    uint32_t d;
    uint32_t _pad;
    uint64_t heap_offset;
} aspf_mtl4_sparse_tex_update_t;

// 56 B, align 4 — mirrors MTL4CopySparseTextureMappingOperation.
typedef struct {
    uint32_t src_x;
    uint32_t src_y;
    uint32_t src_z;
    uint32_t src_w;
    uint32_t src_h;
    uint32_t src_d;
    uint32_t src_level;
    uint32_t src_slice;
    uint32_t dst_x;
    uint32_t dst_y;
    uint32_t dst_z;
    uint32_t dst_level;
    uint32_t dst_slice;
    uint32_t _pad;
} aspf_mtl4_sparse_tex_copy_t;

// 32 B, align 8 — mirrors MTL4UpdateSparseBufferMappingOperation.
// mode: 0 = Map, 1 = Unmap (MTLSparseTextureMappingMode).
typedef struct {
    uint32_t mode;
    uint32_t _pad;
    uint64_t range_loc;
    uint64_t range_len;
    uint64_t heap_offset;
} aspf_mtl4_sparse_buf_update_t;

// 24 B, align 8 — mirrors MTL4CopySparseBufferMappingOperation.
typedef struct {
    uint64_t src_loc;
    uint64_t src_len;
    uint64_t dst_offset;
} aspf_mtl4_sparse_buf_copy_t;

// --- Process activity & thread QoS / CPU count ---
// Acquires NSProcessInfo activity (NSActivityUserInitiated | NSActivityLatencyCritical)
// and sets current thread QoS to QOS_CLASS_USER_INITIATED. End once via aspf_mtl4_end_activity.
aspf_mtl_t aspf_mtl4_begin_latency_critical_activity(void);
void       aspf_mtl4_end_activity(aspf_mtl_t token);
// qos_class: 0=UserInteractive, 1=UserInitiated, 2=Default, 3=Utility, 4=Background.
// Returns 0 on success, -1 on invalid qos_class or pthread failure.
int32_t    aspf_darwin_set_thread_qos(uint32_t qos_class, int32_t rel_priority);
uint32_t   aspf_darwin_logical_cpu_count(void);
int32_t    aspf_darwin_is_ios(void);

// --- MTLDevice capability & timestamp calibration queries ---
int32_t    aspf_mtl_device_sample_timestamps(aspf_mtl_t dev, uint64_t *out_cpu, uint64_t *out_gpu);
uint32_t   aspf_mtl_device_argument_buffers_support(aspf_mtl_t dev);
uint32_t   aspf_mtl_device_read_write_texture_support(aspf_mtl_t dev);
uint64_t   aspf_mtl_device_max_arg_buffer_sampler_count(aspf_mtl_t dev);

// --- File-backed MTLLibrary (newLibraryWithURL:) & serializer script NSData ---
aspf_mtl_t aspf_mtl_library_from_path(aspf_mtl_t dev, const char *path, char *err, uint32_t err_cap);
aspf_mtl_t aspf_mtl4_serializer_script_data(aspf_mtl_t ser, char *err, uint32_t err_cap);
uint64_t   aspf_mtl_data_length(aspf_mtl_t data);
int32_t    aspf_mtl_data_copy(aspf_mtl_t data, uint8_t *dst, uint64_t len);

// --- Async MTL4CommitFeedback (GPUStartTime, GPUEndTime, async error) ---
aspf_mtl_t aspf_mtl4_commit_feedback_new(void);
int32_t    aspf_mtl4_queue_commit_with_feedback(
    aspf_mtl_t q, const aspf_mtl_t *cbs, uint32_t count,
    uint64_t optional_inflight_atomic_addr,
    uint64_t optional_signal_sem,
    aspf_mtl_t optional_feedback
);
int32_t    aspf_mtl4_commit_feedback_read(
    aspf_mtl_t fb, aspf_mtl4_commit_feedback_t *out, char *err, uint32_t err_cap
);

// --- Function constants, specialized function descriptors & static linking ---
aspf_mtl_t aspf_mtl_fn_constants_new(void);
int32_t    aspf_mtl_fn_constants_set_index(
    aspf_mtl_t fc, const uint8_t *bytes, uint64_t len, uint32_t data_type, uint32_t index
);
int32_t    aspf_mtl_fn_constants_set_name(
    aspf_mtl_t fc, const uint8_t *bytes, uint64_t len, uint32_t data_type, const char *name
);
void       aspf_mtl_fn_constants_reset(aspf_mtl_t fc);
aspf_mtl_t aspf_mtl4_lib_fn_desc_new(aspf_mtl_t lib, const char *fn_name, char *err, uint32_t err_cap);
aspf_mtl_t aspf_mtl4_specialized_fn_desc_new(
    aspf_mtl_t lib, const char *fn_name, const char *specialized_name_opt,
    aspf_mtl_t fn_constants_opt, char *err, uint32_t err_cap
);
aspf_mtl_t aspf_mtl4_static_linking_new(
    const aspf_mtl_t *fn_descs, uint32_t fn_count,
    const aspf_mtl_t *private_fn_descs, uint32_t private_count,
    char *err, uint32_t err_cap
);

// --- v4 PSO creation (MTL4FunctionDescriptor + MTL4StaticLinkingDescriptor + multi-archive) ---
aspf_mtl_t aspf_mtl4_compute_pso_new_v4(
    aspf_mtl_t compiler_opt, const aspf_mtl_t *archives, uint32_t archive_count,
    aspf_mtl_t serializer_opt, aspf_mtl_t fn_desc, aspf_mtl_t static_linking_opt,
    const aspf_mtl4_compute_pso_opts_t *opts, const char *label, char *err, uint32_t err_cap
);
aspf_mtl_t aspf_mtl4_compute_pso_new_v4_ex(
    aspf_mtl_t compiler_opt, const aspf_mtl_t *archives, uint32_t archive_count,
    aspf_mtl_t serializer_opt, aspf_mtl_t fn_desc, aspf_mtl_t static_linking_opt,
    uint32_t max_call_stack_depth, const aspf_mtl4_compute_pso_opts_t *opts,
    const char *label, char *err, uint32_t err_cap
);
aspf_mtl_t aspf_mtl4_render_pso_new_v4(
    aspf_mtl_t compiler_opt, const aspf_mtl_t *archives, uint32_t archive_count,
    aspf_mtl_t serializer_opt, aspf_mtl_t vs_fn_desc, aspf_mtl_t fs_fn_desc_opt,
    aspf_mtl_t vs_static_linking_opt, aspf_mtl_t fs_static_linking_opt,
    const aspf_mtl_vtx_attr_t *attrs, uint32_t attr_count,
    const aspf_mtl_vtx_layout_v3_t *layouts, uint32_t layout_count,
    const aspf_mtl4_color_att_t *colors, uint32_t color_count,
    const aspf_mtl4_render_pso_opts_t *opts, const char *label, char *err, uint32_t err_cap
);
int32_t    aspf_mtl4_mesh_pso_new_v4(
    aspf_mtl_t compiler_opt, const aspf_mtl_t *archives, uint32_t archive_count,
    aspf_mtl_t serializer_opt, aspf_mtl_t obj_fn_desc_opt, aspf_mtl_t mesh_fn_desc,
    aspf_mtl_t fs_fn_desc_opt, aspf_mtl_t obj_static_linking_opt,
    aspf_mtl_t mesh_static_linking_opt, aspf_mtl_t fs_static_linking_opt,
    const aspf_mtl4_color_att_t *colors, uint32_t color_count,
    const aspf_mtl4_mesh_pso_opts_t *opts, const char *label,
    aspf_mtl_t *out_pso, char *err, uint32_t err_cap
);

// --- Function handles & VFT / IFT population ---
aspf_mtl_t aspf_mtl_compute_pso_fn_handle_name(aspf_mtl_t pso, const char *name);
aspf_mtl_t aspf_mtl_compute_pso_fn_handle_binary(aspf_mtl_t pso, aspf_mtl_t bfn);
aspf_mtl_t aspf_mtl_render_pso_fn_handle_name(aspf_mtl_t pso, const char *name, uint32_t stage);
aspf_mtl_t aspf_mtl_render_pso_fn_handle_binary(aspf_mtl_t pso, aspf_mtl_t bfn, uint32_t stage);
uint32_t   aspf_mtl_fn_handle_type(aspf_mtl_t fh);
uint32_t   aspf_mtl_fn_handle_name(aspf_mtl_t fh, char *buf, uint32_t cap);
int32_t    aspf_mtl_vft_set_function(aspf_mtl_t vft, aspf_mtl_t fn_handle_opt, uint32_t index);
int32_t    aspf_mtl_ift_set_function(aspf_mtl_t ift, aspf_mtl_t fn_handle_opt, uint32_t index);
int32_t    aspf_mtl_ift_set_buffer(aspf_mtl_t ift, aspf_mtl_t buf_opt, uint64_t offset, uint32_t index);
int32_t    aspf_mtl_ift_set_visible_function_table(aspf_mtl_t ift, aspf_mtl_t vft_opt, uint32_t buffer_index);
int32_t    aspf_mtl_ift_set_opaque_curve(aspf_mtl_t ift, uint32_t signature, uint32_t index);

// --- Encoder indirect / object threadgroup memory ---
int32_t    aspf_mtl4_render_enc_set_object_tg_mem(aspf_mtl_t enc, uint32_t length, uint32_t index);
int32_t    aspf_mtl4_render_enc_exec_icb_indirect(aspf_mtl_t enc, aspf_mtl_t icb, uint64_t indirect_range_gpu_addr);
int32_t    aspf_mtl4_compute_enc_exec_icb_indirect(aspf_mtl_t enc, aspf_mtl_t icb, uint64_t indirect_range_gpu_addr);
int32_t    aspf_mtl4_compute_enc_dispatch_threads_indirect(aspf_mtl_t enc, uint64_t indirect_gpu_addr);

// --- MetalFX temporal scaler offsets & scale bounds ---
float      aspf_mtl4fx_temporal_min_scale(aspf_mtl_t dev);
float      aspf_mtl4fx_temporal_max_scale(aspf_mtl_t dev);
int32_t    aspf_mtl4fx_temporal_set_offsets(
    aspf_mtl_t scaler, const aspf_mtl4fx_temporal_offsets_t *offsets, char *err, uint32_t err_cap
);

// --- Placement sparse resources & queue mapping ops ---
aspf_mtl_t aspf_mtl_texture_new_sparse(
    aspf_mtl_t dev, const aspf_mtl_tex_desc_t *desc,
    uint32_t resource_options, uint32_t placement_sparse_page_size,
    const char *label, char *err, uint32_t err_cap
);
aspf_mtl_t aspf_mtl_buffer_new_sparse(
    aspf_mtl_t dev, uint64_t len, uint32_t resource_options,
    uint32_t placement_sparse_page_size, const char *label, char *err, uint32_t err_cap
);
int32_t    aspf_mtl4_queue_update_texture_mappings(
    aspf_mtl_t q, aspf_mtl_t tex, aspf_mtl_t heap_opt,
    const aspf_mtl4_sparse_tex_update_t *ops, uint32_t count
);
int32_t    aspf_mtl4_queue_copy_texture_mappings(
    aspf_mtl_t q, aspf_mtl_t src_tex, aspf_mtl_t dst_tex,
    const aspf_mtl4_sparse_tex_copy_t *ops, uint32_t count
);
int32_t    aspf_mtl4_queue_update_buffer_mappings(
    aspf_mtl_t q, aspf_mtl_t buf, aspf_mtl_t heap_opt,
    const aspf_mtl4_sparse_buf_update_t *ops, uint32_t count
);
int32_t    aspf_mtl4_queue_copy_buffer_mappings(
    aspf_mtl_t q, aspf_mtl_t src_buf, aspf_mtl_t dst_buf,
    const aspf_mtl4_sparse_buf_copy_t *ops, uint32_t count
);

// ---------------------------------------------------------------------------
// v5 Additive Surface — MTLTensor & MTL4MachineLearning (macOS/iOS 26.0+)
// ---------------------------------------------------------------------------

#define ASPF_MTL_TENSOR_MAX_RANK 16u

// aspf_mtl_tensor_info_t.flags bits
#define ASPF_MTL_TENSOR_INFO_HAS_BUFFER       (1u << 0)
#define ASPF_MTL_TENSOR_INFO_HAS_STRIDES      (1u << 1)
#define ASPF_MTL_TENSOR_INFO_HAS_SCALES_PLANE (1u << 2)

// aspf_mtl4_ml_binding_info_t.flags bits
#define ASPF_MTL4_ML_BINDING_USED           (1u << 0)
#define ASPF_MTL4_ML_BINDING_ARGUMENT       (1u << 1)
#define ASPF_MTL4_ML_BINDING_HAS_DIMENSIONS (1u << 2)
#define ASPF_MTL4_ML_BINDING_HAS_AUX_PLANES (1u << 3)

// 16 B, align 4 — mirrors scalar properties of MTLTensorDescriptor.
// Rank-0..=16 extents/strides are passed separately via (const int64_t *, uint32_t rank).
typedef struct {
    uint32_t data_type;        // MTLTensorDataType (non-zero; UE8M0 disallowed on data plane)
    uint32_t usage;            // MTLTensorUsage (non-zero subset of Compute|Render|MachineLearning)
    uint32_t resource_options; // MTLResourceOptions (storage/cache/hazard; memoryless disallowed)
    uint32_t _pad;             // reserved; must be 0
} aspf_mtl_tensor_desc_t;

// 32 B, align 8 — bulk MTLTensor introspection.
typedef struct {
    uint32_t rank;
    uint32_t data_type;
    uint32_t usage;
    uint32_t storage_mode;
    uint32_t resource_options;
    uint32_t flags;         // ASPF_MTL_TENSOR_INFO_*
    uint64_t buffer_offset; // 0 when device-owned
} aspf_mtl_tensor_info_t;

// 32 B, align 8 — per-plane buffer backing for aspf_mtl_tensor_new_with_scales (27.0+).
// Both data_buf and scales_buf must be valid MTLBuffers when passed as non-NULL attachments_opt.
typedef struct {
    aspf_mtl_t data_buf;
    uint64_t   data_offset;
    aspf_mtl_t scales_buf;
    uint64_t   scales_offset;
} aspf_mtl_tensor_scales_attach_t;

// 16 B, align 4 — one input dimension override for aspf_mtl4_ml_pso_new,
// indexing `all_dims[dims_offset .. dims_offset + rank]`.
typedef struct {
    uint32_t buffer_index;
    uint32_t rank;
    uint32_t dims_offset;
    uint32_t _pad; // reserved; must be 0
} aspf_mtl4_ml_input_dims_t;

// 32 B, align 4 — metadata for one binding in MTL4MachineLearningPipelineReflection.
typedef struct {
    uint32_t binding_type;     // MTLBindingType (37 = Tensor)
    uint32_t binding_index;    // MTLBinding.index
    uint32_t access;           // MTLBindingAccess (0=ReadOnly, 1=ReadWrite, 2=WriteOnly)
    uint32_t tensor_data_type; // MTLTensorDataType (0 when non-tensor)
    uint32_t index_type;       // MTLTensorBinding.indexType (0 when non-tensor)
    uint32_t rank;             // dimensions.rank (0 when scalar or undefined; see flags bit 2)
    uint32_t flags;            // ASPF_MTL4_ML_BINDING_*
    uint32_t name_len;         // full UTF-8 byte length of binding name excluding NUL
} aspf_mtl4_ml_binding_info_t;

// --- OS / capability & library function probe helpers ---
int32_t aspf_mtl_device_supports_tensor(aspf_mtl_t dev);
int32_t aspf_mtl_device_supports_ml_encoder(aspf_mtl_t dev);
// Cached once via dispatch_once: macOS/iOS 26.4+ (Int4/UInt4) and 27.0+ (FP8/FP4/Int2/UInt2 & planes).
int32_t aspf_mtl4_has_os264_support(void);
int32_t aspf_mtl4_has_os27_support(void);
// Returns 1 if lib's functionNames contains name, 0 otherwise (does not instantiate MTLFunction).
int32_t aspf_mtl_library_has_function(aspf_mtl_t lib, const char *name);

// --- MTLTensor (macOS/iOS 26.0+; auxiliary planes macOS/iOS 27.0+) ---
// When strides_opt == NULL and strides_rank == 0, size/align and buffer-backed
// creation synthesize canonical compact strides (rounded to 64 B on dim 1 for
// MachineLearning and 128 B on dims >= 1 for sub-byte/FP8 types).
int32_t aspf_mtl_device_tensor_size_align(
    aspf_mtl_t dev, const aspf_mtl_tensor_desc_t *desc,
    const int64_t *dims, uint32_t rank,
    const int64_t *strides_opt, uint32_t strides_rank,
    aspf_mtl_size_align_t *out, char *err, uint32_t err_cap
);
int32_t aspf_mtl_tensor_new(
    aspf_mtl_t dev, const aspf_mtl_tensor_desc_t *desc,
    const int64_t *dims, uint32_t rank,
    const char *label, aspf_mtl_t *out_tensor, char *err, uint32_t err_cap
);
int32_t aspf_mtl_buffer_new_tensor(
    aspf_mtl_t buf, const aspf_mtl_tensor_desc_t *desc,
    const int64_t *dims, uint32_t rank,
    const int64_t *strides_opt, uint32_t strides_rank,
    uint64_t offset, const char *label,
    aspf_mtl_t *out_tensor, char *err, uint32_t err_cap
);
// Creates a multi-plane tensor with a Scales auxiliary plane (macOS/iOS 27.0+).
// When block_factors_opt == NULL and block_factors_rank == 0, defaults to [32, 1, ..., 1].
// When attachments_opt != NULL, uses newTensorWithDescriptor:attachments:error:.
int32_t aspf_mtl_tensor_new_with_scales(
    aspf_mtl_t dev, const aspf_mtl_tensor_desc_t *desc,
    const int64_t *dims, uint32_t rank,
    const int64_t *strides_opt, uint32_t strides_rank,
    uint32_t scales_data_type,
    const int64_t *block_factors_opt, uint32_t block_factors_rank,
    const aspf_mtl_tensor_scales_attach_t *attachments_opt,
    const char *label, aspf_mtl_t *out_tensor, char *err, uint32_t err_cap
);
uint64_t aspf_mtl_tensor_gpu_resource_id(aspf_mtl_t tensor);
int32_t  aspf_mtl_tensor_get_info(aspf_mtl_t tensor, aspf_mtl_tensor_info_t *out);
int32_t  aspf_mtl_tensor_get_dims(
    aspf_mtl_t tensor, int64_t *out_dims, uint32_t cap, uint32_t *out_rank
);
int32_t  aspf_mtl_tensor_get_strides(
    aspf_mtl_t tensor, int64_t *out_strides, uint32_t cap,
    uint32_t *out_rank, uint32_t *out_has_strides
);
int32_t  aspf_mtl_tensor_replace_slice(
    aspf_mtl_t tensor,
    const int64_t *origin, const int64_t *slice_dims, uint32_t rank,
    const uint8_t *bytes, uint64_t bytes_len, const int64_t *strides
);
int32_t  aspf_mtl_tensor_get_bytes(
    aspf_mtl_t tensor,
    uint8_t *dst, uint64_t dst_len, const int64_t *strides,
    const int64_t *origin, const int64_t *slice_dims, uint32_t rank
);
// Plane-qualified CPU slice transfer (macOS/iOS 27.0+; plane: 0=Data, 1=Scales).
int32_t  aspf_mtl_tensor_replace_slice_plane(
    aspf_mtl_t tensor, uint32_t plane,
    const int64_t *origin, const int64_t *slice_dims, uint32_t rank,
    const uint8_t *bytes, uint64_t bytes_len, const int64_t *strides
);
int32_t  aspf_mtl_tensor_get_bytes_plane(
    aspf_mtl_t tensor, uint32_t plane,
    uint8_t *dst, uint64_t dst_len, const int64_t *strides,
    const int64_t *origin, const int64_t *slice_dims, uint32_t rank
);

// --- MTL4ComputeCommandEncoder tensor copy ---
int32_t aspf_mtl4_compute_enc_copy_tensor(
    aspf_mtl_t enc,
    aspf_mtl_t src, const int64_t *src_origin, const int64_t *src_dims, uint32_t src_rank,
    aspf_mtl_t dst, const int64_t *dst_origin, const int64_t *dst_dims, uint32_t dst_rank
);
// Plane-qualified GPU tensor copy (macOS/iOS 27.0+; plane: 0=Data, 1=Scales).
int32_t aspf_mtl4_compute_enc_copy_tensor_plane(
    aspf_mtl_t enc,
    aspf_mtl_t src, uint32_t src_plane,
    const int64_t *src_origin, const int64_t *src_dims, uint32_t src_rank,
    aspf_mtl_t dst, uint32_t dst_plane,
    const int64_t *dst_origin, const int64_t *dst_dims, uint32_t dst_rank
);

// --- MTL4MachineLearningPipeline (macOS/iOS 26.0+) ---
int32_t  aspf_mtl4_ml_pso_new(
    aspf_mtl_t compiler, aspf_mtl_t fn_desc,
    const aspf_mtl4_ml_input_dims_t *input_dims, uint32_t input_dims_count,
    const int64_t *all_dims, uint32_t all_dims_len,
    const char *label, aspf_mtl_t *out_pso, char *err, uint32_t err_cap
);
uint64_t aspf_mtl4_ml_pso_intermediates_heap_size(aspf_mtl_t pso);
uint32_t aspf_mtl4_ml_pso_binding_count(aspf_mtl_t pso);
int32_t  aspf_mtl4_ml_pso_binding_info(
    aspf_mtl_t pso, uint32_t binding_ordinal,
    aspf_mtl4_ml_binding_info_t *out_info,
    char *name_buf, uint32_t name_cap,
    int64_t *dims_out, uint32_t dims_cap
);

// --- MTL4MachineLearningCommandEncoder (macOS/iOS 26.0+) ---
// Reuse aspf_mtl4_enc_end, barriers, fences, and debug markers on the returned handle.
int32_t aspf_mtl4_ml_enc_begin(aspf_mtl_t cb, aspf_mtl_t *out_enc, char *err, uint32_t err_cap);
int32_t aspf_mtl4_ml_enc_set_pso(aspf_mtl_t enc, aspf_mtl_t pso);
int32_t aspf_mtl4_ml_enc_set_arg_table(aspf_mtl_t enc, aspf_mtl_t tbl_opt);
int32_t aspf_mtl4_ml_enc_dispatch(aspf_mtl_t enc, aspf_mtl_t heap);

#ifdef __cplusplus
}
#endif
#endif // ASPF_METAL4_BRIDGE_H
