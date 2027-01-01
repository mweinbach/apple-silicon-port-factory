#ifndef ASPF_GUEST_MEM_H
#define ASPF_GUEST_MEM_H

#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------
enum {
    ASPF_ORD_RELAXED = 0,
    ASPF_ORD_ACQUIRE = 1,
    ASPF_ORD_RELEASE = 2,
    ASPF_ORD_ACQ_REL = 3,
    ASPF_ORD_SEQ_CST = 4
};

enum {
    ASPF_RMW_XCHG = 0,
    ASPF_RMW_ADD  = 1,
    ASPF_RMW_SUB  = 2,
    ASPF_RMW_AND  = 3,
    ASPF_RMW_OR   = 4,
    ASPF_RMW_XOR  = 5,
    ASPF_RMW_UMAX = 6,
    ASPF_RMW_UMIN = 7,
    ASPF_RMW_SMAX = 8,
    ASPF_RMW_SMIN = 9
};

enum {
    ASPF_PROT_NONE  = 0,
    ASPF_PROT_READ  = 1,
    ASPF_PROT_WRITE = 2,
    ASPF_PROT_EXEC  = 4
};

enum {
    ASPF_TLS_FAST_SLOTS     = 32,
    ASPF_GLOBAL_SLOTS       = 64,
    ASPF_LSE2_MAX_REGIONS   = 4096,
    ASPF_EXTRA_PROBE_RANGES = 64
};

enum {
    ASPF_FLOCK_UN    = 0,
    ASPF_FLOCK_EX    = 1,
    ASPF_FLOCK_EX_NB = 2,
    ASPF_FLOCK_SH    = 3
};

enum {
    ASPF_CPU_FEAT_AFP    = 1u << 0,
    ASPF_CPU_FEAT_ECV    = 1u << 1,
    ASPF_CPU_FEAT_LSE2   = 1u << 2,
    ASPF_CPU_FEAT_LRCPC2 = 1u << 3,
    ASPF_CPU_FEAT_SHA256 = 1u << 4,
    ASPF_CPU_FEAT_AES    = 1u << 5,
    ASPF_CPU_FEAT_CRC32  = 1u << 6,
    ASPF_CPU_FEAT_PMULL  = 1u << 7,
    ASPF_CPU_FEAT_SHA1   = 1u << 8,
    ASPF_CPU_FEAT_FLAGM  = 1u << 9,
    ASPF_CPU_FEAT_FLAGM2 = 1u << 10,
    ASPF_CPU_FEAT_I8MM   = 1u << 11,
    ASPF_CPU_FEAT_SHA3   = 1u << 12,
    ASPF_CPU_FEAT_RPRES  = 1u << 13
};

// ---------------------------------------------------------------------------
// 1. Unaligned (align 1) raw guest-address reads & writes via memcpy.
//    Avoids Blood 0.0.19 Ptr.read/MutPtr.write natural-alignment LLVM UB.
//    Caller guarantees [addr, addr + size) is mapped (or guarded by signals).
// ---------------------------------------------------------------------------
uint8_t  aspf_mem_rd_u8 (uint64_t addr);
uint16_t aspf_mem_rd_u16(uint64_t addr);
uint32_t aspf_mem_rd_u32(uint64_t addr);
uint64_t aspf_mem_rd_u64(uint64_t addr);
float    aspf_mem_rd_f32(uint64_t addr);
double   aspf_mem_rd_f64(uint64_t addr);

void aspf_mem_wr_u8 (uint64_t addr, uint8_t  v);
void aspf_mem_wr_u16(uint64_t addr, uint16_t v);
void aspf_mem_wr_u32(uint64_t addr, uint32_t v);
void aspf_mem_wr_u64(uint64_t addr, uint64_t v);
void aspf_mem_wr_f32(uint64_t addr, float    v);
void aspf_mem_wr_f64(uint64_t addr, double   v);

// 128-bit XMM unaligned load/store (avoids Blood's lack of u128).
void aspf_mem_rd_u128(uint64_t addr, uint64_t *out_lo, uint64_t *out_hi);
void aspf_mem_wr_u128(uint64_t addr, uint64_t lo, uint64_t hi);

// Bulk operations (len == 0 is a no-op; copy uses memmove for overlap safety).
void    aspf_mem_copy(uint64_t dst, uint64_t src, uint64_t len);
void    aspf_mem_move(uint64_t dst, uint64_t src, uint64_t len);
void    aspf_mem_zero(uint64_t dst, uint64_t len);
void    aspf_mem_fill(uint64_t dst, uint8_t byte, uint64_t len);
int32_t aspf_mem_cmp (uint64_t a, uint64_t b, uint64_t len);

// Slice <-> raw guest pointer transfers (pair with Blood `@ptr` slices).
void     aspf_mem_read_into (uint64_t src_addr, uint8_t *dst, uint64_t len);
void     aspf_mem_write_from(uint64_t dst_addr, const uint8_t *src, uint64_t len);
uint64_t aspf_mem_slice_ptr (const uint8_t *src);
uint64_t aspf_mem_slice_ptr_u64(const uint64_t *src);

// Write raw diagnostic bytes directly to stderr and flush (survives release builds).
void aspf_mem_write_stderr(const uint8_t *src, uint64_t len);

// Returns the calling thread's current C errno value.
int32_t aspf_mem_last_errno(void);

// Returns 64 bits of OS CSPRNG entropy (arc4random_buf on Darwin/BSD).
uint64_t aspf_mem_random_u64(void);

// ---------------------------------------------------------------------------
// 2. Atomics on raw addresses (seq_cst by default; order: 0=relaxed,
//    1=acquire, 2=release, 3=acq_rel, 4=seq_cst).
//    op for rmw: 0=xchg, 1=add, 2=sub, 3=and, 4=or, 5=xor, 6=umax, 7=umin,
//    8=smax, 9=smin.
//    Naturally-aligned addresses use C11 atomics (or CASPAL for u128).
//    Misaligned addresses fall back to a 64-way cacheline-padded atomic
//    spinlock table (locking both stripes in index order if spanning a 64-byte
//    line) with _Thread_local held-stripe tracking so non-local fault unwinds
//    can release held stripes cleanly without deadlocking.
// ---------------------------------------------------------------------------
uint8_t  aspf_mem_atomic_load_u8 (uint64_t addr, uint32_t order);
uint16_t aspf_mem_atomic_load_u16(uint64_t addr, uint32_t order);
uint32_t aspf_mem_atomic_load_u32(uint64_t addr, uint32_t order);
uint64_t aspf_mem_atomic_load_u64(uint64_t addr, uint32_t order);

// Fault-probed 64-bit atomic load via `aspf_asm_probe_ld64`.
// Returns 0 on success (*out_val written) or -1 on null/overflow/fault.
// For misaligned addresses, acquires the striped spinlock around the probe and
// always unlocks it before returning on fault.
int32_t  aspf_mem_try_atomic_load_u64(uint64_t addr, uint32_t order, uint64_t *out_val);

void aspf_mem_atomic_store_u8 (uint64_t addr, uint8_t  v, uint32_t order);
void aspf_mem_atomic_store_u16(uint64_t addr, uint16_t v, uint32_t order);
void aspf_mem_atomic_store_u32(uint64_t addr, uint32_t v, uint32_t order);
void aspf_mem_atomic_store_u64(uint64_t addr, uint64_t v, uint32_t order);

uint8_t  aspf_mem_atomic_rmw_u8 (uint64_t addr, uint32_t op, uint8_t  v, uint32_t order);
uint16_t aspf_mem_atomic_rmw_u16(uint64_t addr, uint32_t op, uint16_t v, uint32_t order);
uint32_t aspf_mem_atomic_rmw_u32(uint64_t addr, uint32_t op, uint32_t v, uint32_t order);
uint64_t aspf_mem_atomic_rmw_u64(uint64_t addr, uint32_t op, uint64_t v, uint32_t order);

// Returns 1 on exchange (old == *expected), 0 on failure (*expected updated).
int32_t aspf_mem_atomic_cas_u8 (uint64_t addr, uint8_t  *expected, uint8_t  desired, uint32_t ok_ord, uint32_t fail_ord);
int32_t aspf_mem_atomic_cas_u16(uint64_t addr, uint16_t *expected, uint16_t desired, uint32_t ok_ord, uint32_t fail_ord);
int32_t aspf_mem_atomic_cas_u32(uint64_t addr, uint32_t *expected, uint32_t desired, uint32_t ok_ord, uint32_t fail_ord);
int32_t aspf_mem_atomic_cas_u64(uint64_t addr, uint64_t *expected, uint64_t desired, uint32_t ok_ord, uint32_t fail_ord);

// 128-bit CAS for guest LOCK CMPXCHG16B (16-byte aligned -> CASPAL, else striped spinlock).
int32_t aspf_mem_atomic_cas_u128(
    uint64_t addr, uint64_t *exp_lo, uint64_t *exp_hi,
    uint64_t des_lo, uint64_t des_hi
);
void aspf_mem_fence(uint32_t order);

// Fast-path aligned acquire load / release store (skips order switch; falls
// back to the striped spinlock when `addr` is not naturally aligned).
uint16_t aspf_mem_rd_acq_u16(uint64_t addr);
uint32_t aspf_mem_rd_acq_u32(uint64_t addr);
uint64_t aspf_mem_rd_acq_u64(uint64_t addr);
void     aspf_mem_wr_rel_u16(uint64_t addr, uint16_t v);
void     aspf_mem_wr_rel_u32(uint64_t addr, uint32_t v);
void     aspf_mem_wr_rel_u64(uint64_t addr, uint64_t v);

// Release any misaligned-atomic stripe spinlocks still held by the calling
// thread after a non-local fault unwind (call in normal context after
// sigreturn / anchor_jump; no-op when no stripes are held).
void aspf_mem_release_held_atomic_stripes(void);

// Return the active 64-way misaligned-atomic stripe table pointer (defaulting
// to this translation unit's local `g_atomic_stripes`). Passing this address to
// a staticlib shard's `aspf_mem_set_atomic_stripes_ptr` eliminates split-brain
// on concurrent misaligned guest atomics with zero RPC hop.
uint64_t aspf_mem_atomic_stripes_ptr(void);
// Override the active misaligned-atomic stripe table pointer (`0` restores the
// local table; non-zero pointers must match the stripe cache-line alignment and
// remain valid for the lifetime of the shard).
void     aspf_mem_set_atomic_stripes_ptr(uint64_t ptr);

// ---------------------------------------------------------------------------
// 2b. Process-global 4 KiB subpage flag and concurrency primitives.
// ---------------------------------------------------------------------------
// Atomic 0/1 flag set whenever at least one restricted 16 KiB host page or
// active MEM_WRITE_WATCH allocation exists.
void     aspf_mem_set_subpage_flag(uint32_t val);
uint32_t aspf_mem_has_subpage_flag(void);
// Returns the address of the underlying `_Atomic uint32_t` for 1-load acquire
// reads from staticlib shards.
uint64_t aspf_mem_subpage_flag_ptr(void);

// 16-entry atomic ring tracking recently protected 16 KiB host pages, indexed
// by `(hp >> 14) & 15` (async-signal-safe; `0` is ignored / returns 0).
void     aspf_mem_note_hpage_prot_change(uint64_t hp);
uint32_t aspf_mem_was_hpage_recently_protected(uint64_t hp);

// 64-way striped per-16 KiB-host-page mutexes (`(hp >> 14) & 63`).
void     aspf_mem_hpage_lock(uint64_t hp);
void     aspf_mem_hpage_unlock(uint64_t hp);

// Global rwlock serializing subpage-emulated memory transfers (read) against
// unaligned / cross-host-page atomic operations (write).
void     aspf_mem_subpage_atomic_rdlock(void);
void     aspf_mem_subpage_atomic_wrlock(void);
void     aspf_mem_subpage_atomic_unlock(void);

// 2-slot frozen host-page tracker, 16-entry recently-frozen ring, and
// monotonic freeze epoch for cross-host-page atomic emulation.
void     aspf_mem_set_frozen_atomic_hpages(uint64_t hp0, uint64_t hp1);
uint64_t aspf_mem_get_frozen_atomic_hpage(uint32_t slot);
uint32_t aspf_mem_is_hpage_frozen_atomic(uint64_t hp);
void     aspf_mem_note_frozen_atomic_hpage(uint64_t hp);
uint32_t aspf_mem_was_hpage_recently_frozen(uint64_t hp);
uint64_t aspf_mem_atomic_freeze_epoch(void);
uint64_t aspf_mem_bump_atomic_freeze_epoch(void);

// ---------------------------------------------------------------------------
// 3. Executable memory (MAP_JIT / W^X / icache) & virtual memory helpers.
//    On !TARGET_OS_OSX, MAP_JIT alloc returns 0 (errno = EPERM) and
//    write_protect is a no-op.
//    prot bitmask: 1=R, 2=W, 4=X. Returns 0 on alloc failure (check last_errno).
// ---------------------------------------------------------------------------
uint64_t aspf_jit_alloc(uint64_t len);
int32_t  aspf_jit_free(uint64_t addr, uint64_t len);
int32_t  aspf_jit_probe_writable(void);
void     aspf_jit_write_protect(int32_t enable_exec);
void     aspf_jit_icache_invalidate(uint64_t addr, uint64_t len);

// Lock-free, async-signal-safe registry of writable MAP_JIT code regions and
// paired 16-byte exact-TSO LSE2 self-patching island slabs.
// `code` and `slab` must be non-null, 4-byte aligned, non-overlapping, with
// `code_lo < code_hi` and `slab_lo + 16 <= slab_hi` (no wraparound).
// Returns a non-zero generation-tagged handle `(gen << 16) | (slot + 1)`, or 0
// on invalid input, overflow, full table, or unsupported platform (!macOS arm64).
uint64_t aspf_mem_lse2_register_region(
    uint64_t code_lo, uint64_t code_hi, uint64_t slab_lo, uint64_t slab_hi
);
// Retire a registered region, draining any active signal-handler patchers on the
// slot before returning. Must be called BEFORE `aspf_jit_free` / `munmap`.
// Zero, out-of-range, and stale-generation handles are ignored.
void     aspf_mem_lse2_unregister_region(uint64_t handle);
uint64_t aspf_mem_lse2_trap_count(void);
uint64_t aspf_mem_lse2_patch_count(void);

// Non-JIT VM mappings (for guest PE images, stacks, VirtualAlloc).
uint64_t aspf_mem_vm_alloc(uint64_t hint, uint64_t len, uint32_t prot, int32_t fixed);
int32_t  aspf_mem_vm_protect(uint64_t addr, uint64_t len, uint32_t prot);
int32_t  aspf_mem_vm_protect_max(uint64_t addr, uint64_t len, uint32_t cur_prot, uint32_t max_prot);
uint64_t aspf_mem_vm_find_gap(uint64_t min_addr, uint64_t max_addr, uint64_t len, uint64_t align);
uint64_t aspf_mem_vm_remap_alias(uint64_t src_addr, uint64_t len, uint64_t dst_hint, uint32_t prot);
int32_t  aspf_mem_vm_free(uint64_t addr, uint64_t len);
// Probes whether [addr, addr + len) can be reserved with PROT_NONE without MAP_FIXED.
// Immediately unmaps the probe reservation before returning 1 (exact match) or 0.
int32_t  aspf_mem_can_reserve_exact(uint64_t addr, uint64_t len);
// Re-executes the current process on macOS via execv with PORT_BASE_RETRY_ATTEMPT
// set to next_attempt (capped at <= 16). Returns -1 on error (sets errno).
int32_t  aspf_mem_reexec_self(uint32_t next_attempt);
uint64_t aspf_mem_page_size(void);
// Returns the host performance-core (P-core) logical CPU count
// (`hw.perflevel0.logicalcpu` on Apple platforms), or 0 when unavailable.
uint32_t aspf_mem_perf_core_count(void);

// Anonymous & file-backed shared/private VM mappings (for Win32 FileMapping).
int32_t  aspf_mem_shm_create(uint64_t size);
int32_t  aspf_mem_fd_dup(int32_t fd);
int32_t  aspf_mem_fd_close(int32_t fd);
int64_t  aspf_mem_fd_size(int32_t fd);
int32_t  aspf_mem_fd_truncate(int32_t fd, uint64_t size);
uint64_t aspf_mem_vm_map_fd(int32_t fd, uint64_t offset, uint64_t len, uint32_t prot, uint64_t hint, int32_t fixed, int32_t shared);
int32_t  aspf_mem_vm_flush(uint64_t addr, uint64_t len);

// Safe read-only bounded file mapping (O_RDONLY | O_NOFOLLOW | O_CLOEXEC,
// S_ISREG, rejects size > max_bytes, maps 0-byte files as out_addr=0/out_len=0,
// advises MADV_WILLNEED when >= 64 KiB, closes fd) and advisory file locking.
int32_t  aspf_mem_map_file_ro_nofollow(
    const uint8_t *path, uint64_t path_len, uint64_t max_bytes,
    uint64_t *out_addr, uint64_t *out_len
);
int32_t  aspf_mem_unmap_file(uint64_t addr, uint64_t len);
int32_t  aspf_file_flock(int32_t fd, int32_t op);
int32_t  aspf_file_statvfs(
    const uint8_t *path, uint64_t path_len,
    uint64_t *out_bsize, uint64_t *out_frsize,
    uint64_t *out_blocks, uint64_t *out_bfree, uint64_t *out_bavail
);
// Darwin-safe (macOS + iOS) kqueue EVFILT_VNODE directory watcher helpers.
int32_t  aspf_file_kqueue_create(void);
int32_t  aspf_file_kqueue_watch_vnode(int32_t kq, const uint8_t *path, uint64_t path_len);
int32_t  aspf_file_kqueue_poll(int32_t kq, uint32_t timeout_ms);
int32_t  aspf_file_kqueue_close(int32_t fd);

// ---------------------------------------------------------------------------
// 4. Thread-local storage & mutable process-global slots.
//    Fixed fast `_Thread_local` bank (32 slots) + dynamic pthread_key_* helpers
//    + 64 atomic process-global slots.
// ---------------------------------------------------------------------------
uint64_t aspf_tls_get(uint32_t slot);
void     aspf_tls_set(uint32_t slot, uint64_t val);
int32_t  aspf_tls_key_create(uint32_t *out_key, void (*dtor)(uint64_t));
int32_t  aspf_tls_key_delete(uint32_t key);
uint64_t aspf_tls_key_get(uint32_t key);
int32_t  aspf_tls_key_set(uint32_t key, uint64_t val);

uint64_t aspf_mem_global_load(uint32_t slot);
void     aspf_mem_global_store(uint32_t slot, uint64_t val);
int32_t  aspf_mem_global_cas(uint32_t slot, uint64_t *expected, uint64_t desired);

// ---------------------------------------------------------------------------
// 5. Detached/joinable OS threads.
// ---------------------------------------------------------------------------
typedef void (*aspf_thr_entry_fn)(uint64_t arg);
int32_t  aspf_thr_spawn(
    uint64_t *out_handle,
    uint64_t stack_size,
    int32_t detached,
    aspf_thr_entry_fn entry,
    uint64_t arg
);
int32_t  aspf_thr_join(uint64_t handle);
int32_t  aspf_thr_detach(uint64_t handle);
uint64_t aspf_thr_self_id(void);
void     aspf_thr_yield(void);

// ---------------------------------------------------------------------------
// 6. ARM64 assembly primitives (implemented in native/arm64_trampoline.S).
// ---------------------------------------------------------------------------
uint64_t aspf_asm_cntvct(void);
uint64_t aspf_asm_cntvct_ordered(void);
uint64_t aspf_asm_cntvctss(void);
uint64_t aspf_asm_cntfrq(void);
uint64_t aspf_asm_read_fpcr(void);
void     aspf_asm_write_fpcr(uint64_t v);
double   aspf_asm_frinti_f64(double x);
void     aspf_asm_dsb_isb(void);

// 16-byte aligned callee-saved host anchor (x19..x28, x29, x30, sp, d8..d15).
// Non-"returns-twice": calls f(arg), returns 0 on normal return or `val` (!= 0)
// on jump (0 passed to jump is normalized to 1).
typedef struct __attribute__((aligned(16))) {
    uint64_t regs[21];
} aspf_anchor_t;

uint64_t       aspf_asm_anchor_enter(aspf_anchor_t *a, void (*f)(uint64_t), uint64_t arg);
_Noreturn void aspf_asm_anchor_jump(const aspf_anchor_t *a, uint64_t val);

// Under AddressSanitizer, unpoison the calling thread's stack range `[low_sp, high_sp)`
// read from 8-byte-aligned fields `*(base + low_off)` and `*(base + high_off)` after
// sigreturn raises SP to `anchor.sp` (so abandoned frames below `anchor.sp` do not
// leave stale redzones). No-op when ASan is inactive or when the range lies outside
// the calling thread's stack.
void aspf_asm_asan_unpoison_stack_at(uint64_t base, uint64_t low_off, uint64_t high_off);

// Win64/guest <-> AAPCS64 call frame.
// xmm stored as 4 x (lo, hi) pairs (no u128 in Blood 0.0.19).
typedef struct __attribute__((aligned(16))) {
    uint64_t gpr[8];        // x0..x7
    uint64_t xmm[8];        // q0..q3 as (lo, hi) pairs
    uint64_t stack_args[8]; // args 9..16
} aspf_call_frame_t;

// Fenced call into host_fn/JIT/stub: saves/restores x19..x28, d8..d15, x29/x30.
// Writes return x0 into frame->gpr[0] and q0 into frame->xmm[0..1].
void aspf_asm_call_fenced(uint64_t host_fn, aspf_call_frame_t *frame);

// Fast leaf call (no callee-saved fence). Copies stack_args iff with_stack != 0.
void aspf_asm_call_plain(uint64_t host_fn, aspf_call_frame_t *frame, int32_t with_stack);

// Thin 3-instruction tail-branch entry for AAPCS64-clean JIT/AOT blocks
// (x86-jit / x86-jit-ext save/restore x27/x28, leave x18, x19..x26, x29, x30,
// and d8..d15 untouched, take cpu_addr in x0, and return u64 in x0).
uint64_t aspf_asm_call_jit(uint64_t code_addr, uint64_t cpu_addr);

// Probe host ARM64 optional CPU features once (ASPF_CPU_FEAT_* bitmask).
uint32_t aspf_cpu_features(void);

// Evaluate ARMv8.7 FEAT_RPRES 12-bit reciprocal / reciprocal-sqrt estimate on
// one IEEE-754 binary32 lane under FPCR.AH=1 (saving and restoring host FPCR
// when FPCR != 0x2). Matches JIT `frecpe`/`frsqrte` under `hw_fpcr && AFP && RPRES`
// bit-for-bit without mutating host FPCR.
uint32_t aspf_cpu_rpres_rcp_f32(uint32_t bits);
uint32_t aspf_cpu_rpres_rsqrt_f32(uint32_t bits);

// Fast leaf call with a zero-initialized 16-byte (2 x u64) stack scratch buffer
// passed in `frame->gpr[out_gpr]` (when `out_gpr < 8`), copied back to `out0`/`out1`
// only after `host_fn` returns (so caller-owned state stays untouched on decline/jump).
void aspf_asm_call_plain_out2(
    uint64_t host_fn, aspf_call_frame_t *frame, uint32_t out_gpr, uint64_t *out0, uint64_t *out1
);

// Inbound trampoline target jumped to by JIT/signal dispatch with target VA in x16.
typedef void (*aspf_bridge_dispatch_fn)(uint64_t raw_pc, aspf_call_frame_t *frame, uint64_t caller_sp);
void     aspf_asm_set_bridge_dispatch(aspf_bridge_dispatch_fn fn);
uint64_t aspf_asm_bridge_trampoline_addr(void);

// Captures caller's x19..x28 into out_nv[10] and (fp, lr, sp) into out_fls[3].
void aspf_asm_capture_nv(uint64_t out_nv[10], uint64_t out_fls[3]);

// Signal-safe guarded probe loads (uses `.arch_extension rcpc` inside .S).
// Signal handler checks pc in [begin, end) and sets x0 = 1, pc = lr on fault.
// Returns 0 on success (value stored in *out_val), 1 on fault.
void    aspf_asm_probe_bounds(uint64_t *out_begin, uint64_t *out_end);
int32_t aspf_asm_probe_ld8 (uint64_t addr, uint64_t *out_val);
int32_t aspf_asm_probe_ld16(uint64_t addr, uint64_t *out_val);
int32_t aspf_asm_probe_ld32(uint64_t addr, uint64_t *out_val);
int32_t aspf_asm_probe_ld64(uint64_t addr, uint64_t *out_val);
int32_t aspf_asm_probe_st8 (uint64_t addr, uint8_t val);

// 128-bit CASPAL (requires 16-byte aligned addr; `.arch_extension lse`).
void aspf_asm_caspal128(uint64_t addr, uint64_t *lo, uint64_t *hi, uint64_t rep_lo, uint64_t rep_hi);

// Static 24-row ARM64 threaded interpreter for certified dead-flag GPR prefixes
// (`PORT_INTERP_ARM64`; implemented in native/interp_arm64.S inside `__TEXT,__text`,
// zero executable allocation). `regs` holds 16 guest GPRs; `tokens` and `imms` hold
// `count` entries; token bits `12:8` select handler `0..23` (`24..31` trap via `brk #0`).
void aspf_interp_arm64_run(
    uint64_t *regs, const uint16_t *tokens, const uint64_t *imms, uint64_t count
);

// Expanded 256-entry 16 KiB scalar dispatch table (`interp_arm64.S`, 64 B/slot,
// strict W^X, PIC `adrp`/`add`, zero `MAP_JIT`).
enum {
    ASPF_SCALAR_EXIT_END      = 0,
    ASPF_SCALAR_EXIT_BUDGET   = 1,
    ASPF_SCALAR_EXIT_TAKEN    = 2,
    ASPF_SCALAR_EXIT_FALL     = 3,
    ASPF_SCALAR_EXIT_IND      = 4,
    ASPF_SCALAR_EXIT_RET      = 5,
    ASPF_SCALAR_EXIT_NULL_MEM = 6,
    ASPF_SCALAR_EXIT_BAIL     = 7,
};

enum {
    ASPF_SCALAR_CFG_TSO         = 1u << 0,
    ASPF_SCALAR_CFG_ALLOW_LINKS = 1u << 1,
    ASPF_SCALAR_CFG_AF          = 1u << 7,
};

enum {
    ASPF_HW_TSO_PROBE_HAS_SETTER = 1u << 0,
    ASPF_HW_TSO_PROBE_HAS_QUERY  = 1u << 1,
    ASPF_HW_TSO_PROBE_SUPPORTED  = 1u << 2,
    ASPF_HW_TSO_PROBE_USABLE     = 1u << 3,
};

typedef struct {
    uint64_t budget;
    uint64_t steps;
    uint64_t gs_base;
    uint64_t next_rip;
    uint32_t tok_index;
    uint32_t aux_index;
    uint32_t cur_slot;
    uint32_t cur_op_idx;
    uint32_t link_gen;
    uint32_t links_taken;
    uint8_t  exit_kind;
    uint8_t  cfg_flags;
    uint8_t  cf;
    uint8_t  zf;
    uint8_t  sf;
    uint8_t  of;
    uint8_t  pfv;
    uint8_t  exit_op;
} aspf_interp_scalar_state_t;

typedef struct {
    uint32_t taken_gen;
    uint32_t taken_slot;
    uint32_t taken_tok;
    uint32_t taken_aux;
    uint32_t fall_gen;
    uint32_t fall_slot;
    uint32_t fall_tok;
    uint32_t fall_aux;
} aspf_interp_scalar_link_t;

typedef struct {
    uint64_t entered;
    uint64_t restored;
    uint64_t denied_threads;
    uint32_t probe_bits;
    uint32_t pad0;
} aspf_hw_tso_stats_t;

void aspf_interp_arm64_scalar_run(
    aspf_interp_scalar_state_t *state,
    uint64_t *regs,
    uint8_t *last_bits,
    const uint16_t *tokens,
    const uint64_t *aux,
    const aspf_interp_scalar_link_t *links,
    uint32_t tok_len,
    uint32_t link_count
);

uint32_t aspf_interp_arm64_hw_tso_probe(void);
int32_t  aspf_interp_arm64_hw_tso_enter(int32_t guard_armed);
void     aspf_interp_arm64_hw_tso_leave(void);
void     aspf_interp_arm64_hw_tso_stats(aspf_hw_tso_stats_t *out);

// ---------------------------------------------------------------------------
// 7. Signal altstack & sigaction helpers (SA_SIGINFO | SA_ONSTACK | SA_NODEFER).
//    Compatible with Blood `@c_fn("...", signal_safe: true)` handlers.
//    ss_regs points to x0..x28, fp (29), lr (30), sp (31), pc (32) on Darwin arm64.
// ---------------------------------------------------------------------------
typedef void (*aspf_sig_handler_fn)(
    int32_t sig, uint64_t fault_addr, uint32_t esr,
    uint64_t *ss_regs, uint8_t *ns_regs, void *uctx
);

int32_t aspf_thr_install_altstack(uint64_t bytes); // 0 -> default 2 MiB
int32_t aspf_sig_install(aspf_sig_handler_fn handler); // SIGSEGV/BUS/ILL/FPE/TRAP; NULL restores saved
int32_t aspf_sig_install_one(int32_t sig, aspf_sig_handler_fn handler); // single signal; NULL restores saved
int32_t aspf_sig_restore_one(int32_t sig);
void    aspf_sig_restore_async(int32_t sig); // async-signal-safe restore for unhandled faults
int32_t aspf_sig_register_probe_range(uint64_t begin, uint64_t end); // 0 ok (or dup), -1 invalid/full
int32_t aspf_sig_is_probe_pc(uint64_t pc); // async-signal-safe: 1 if pc is in primary or extra probe range
int32_t aspf_sig_probe_fixup(uint64_t *ss_regs); // async-signal-safe: returns 1 if pc was in probe range
// Async-signal-safe FEAT_LSE2 alignment-fault emulation (Data Abort DFSC == 0x21)
// for 16/32/64-bit LDAPR/STLR/LDAPUR/STLUR. Guards memory accesses via probe_ld/st,
// increments ss_regs[32] by 4, and returns 1 on success (0 if unhandled/inaccessible).
int32_t aspf_sig_emulate_lse2_align(uint64_t *ss_regs, uint32_t esr);
// Invokes cb(frame_va, io_va, trap_thunk, jit_thunk) with a 16-byte-aligned
// 512-byte stack scratch buffer valid for the duration of cb (zero heap alloc).
typedef void (*aspf_sig_trap_frame_cb)(
    uint64_t frame_va, uint64_t io_va, void (*trap_thunk)(uint64_t), uint64_t (*jit_thunk)(uint64_t)
);
void    aspf_sig_with_trap_frame(
    aspf_sig_trap_frame_cb cb,
    uint64_t *io,
    void (*trap_thunk)(uint64_t),
    uint64_t (*jit_thunk)(uint64_t)
);
int32_t aspf_sig_call_jit_fast(
    uint64_t trap_addr,
    uint64_t sig_mask,
    uint64_t code_addr,
    uint64_t cpu_addr,
    uint64_t regs_out,
    uint64_t xmm_out,
    uint64_t *io_out
);
int32_t aspf_sig_raise(int32_t sig);

// ---------------------------------------------------------------------------
// 8. Static AOT module descriptor registry (populated by __mod_init_func).
// ---------------------------------------------------------------------------
void     port_static_aot_register_desc(const void *desc);
uint32_t aspf_static_aot_count(void);
uint64_t aspf_static_aot_get(uint32_t idx);
int32_t  aspf_static_aot_dlopen(const uint8_t *path, uint64_t path_len);
uint64_t aspf_static_aot_exe_path(uint8_t *out_buf, uint64_t cap);

// Static AOT host-transfer symbol (traps honestly with brk #0xa070 / abort
// until Phase 2D installs a handler via aspf_static_aot_set_host_xfer).
typedef uint64_t (*aspf_static_aot_host_xfer_fn)(uint64_t cpu, uint64_t target, uint64_t kind);
void     aspf_static_aot_set_host_xfer(aspf_static_aot_host_xfer_fn fn);
uint64_t port_static_aot_host_xfer_addr(void);
void     port_static_aot_host_xfer(void);

// ---------------------------------------------------------------------------
// 9. Lock-free 256-bucket futex wake table & D3D12 command-stream ring (d3d_cs.c).
// ---------------------------------------------------------------------------
uint64_t aspf_wake_table_new(void);
void     aspf_wake_table_free(uint64_t handle);
uint64_t aspf_wake_load_epoch(uint64_t handle, uint64_t idx);
int32_t  aspf_wake_wait_begin(uint64_t handle, uint64_t idx, uint64_t key, uint64_t seen_epoch, uint32_t *out_seq);
void     aspf_wake_wait_park(uint64_t handle, uint64_t idx, int32_t slot, uint32_t seq, uint64_t timeout_ns);
void     aspf_wake_wait_end(uint64_t handle, uint64_t idx, int32_t slot);
uint64_t aspf_wake_notify_key(uint64_t handle, uint64_t idx, uint64_t key, uint32_t count, uint32_t match_all, uint32_t *out_ovf);
uint32_t aspf_wake_slot_waiters(uint64_t handle, uint64_t idx, int32_t slot);
uint32_t aspf_wake_bucket_waiters(uint64_t handle, uint64_t idx);

uint64_t aspf_d3d_cs_new(uint64_t copy_desc_simple_va, uint64_t cl_base, uint64_t cl_end);
void     aspf_d3d_cs_free(uint64_t ctx);
void     aspf_d3d_cs_set_enabled(uint64_t ctx, uint32_t enabled);
void     aspf_d3d_cs_set_trace(uint64_t ctx, uint32_t trace_on);
void     aspf_d3d_cs_set_extra_vas(uint64_t ctx, uint64_t q_ecl_va, uint64_t q_sig_va, uint64_t q_wait_va, uint64_t al_reset_va);
void     aspf_d3d_cs_set_fast_vas(uint64_t ctx, uint64_t create_cbv_va, uint64_t res_map_va, uint64_t res_unmap_va, uint64_t res_gpu_va);
void     aspf_d3d_cs_set_ro_vas(uint64_t ctx, uint64_t dev_inc_va, uint64_t res_desc_va, uint64_t dh_desc_va, uint64_t dh_cpu_va, uint64_t dh_gpu_va, uint32_t target_inc);
void     aspf_d3d_res_upsert(uint64_t ctx, uint64_t handle_raw, uint64_t res_va, uint64_t gpu_va, uint64_t cpu_ptr);
void     aspf_d3d_res_set_desc(uint64_t ctx, uint64_t handle_raw, uint64_t w0, uint64_t w1, uint64_t w2, uint64_t w3, uint64_t w4, uint64_t w5, uint64_t w6);
void     aspf_d3d_res_remove(uint64_t ctx, uint64_t handle_raw);
void     aspf_d3d_dh_upsert(uint64_t ctx, uint64_t handle_raw, uint64_t dh_va, uint64_t cpu_base, uint64_t gpu_base, uint32_t type, uint32_t num_desc, uint32_t flags, uint32_t node_mask);
void     aspf_d3d_dh_remove(uint64_t ctx, uint64_t handle_raw);
void     aspf_d3d_cl_upsert(uint64_t ctx, uint64_t handle_raw, uint64_t cl_va, uint32_t list_type);
void     aspf_d3d_cl_remove(uint64_t ctx, uint64_t handle_raw);
void     aspf_d3d_cs_set_fence_get(uint64_t ctx, uint64_t fence_get_va, uint64_t fn_addr);
void     aspf_d3d_fence_upsert(uint64_t ctx, uint64_t fence_va, uint64_t ev_raw);
void     aspf_d3d_fence_remove(uint64_t ctx, uint64_t fence_va);
void     aspf_d3d_fence_set_inhibit(uint64_t ctx, uint32_t bit, uint32_t set);
int32_t  aspf_d3d_cs_has_pending_desc_copies(uint64_t ctx);
int32_t  aspf_d3d_cs_src_conflicts_pending(uint64_t ctx, uint64_t cpu_ptr);
void     aspf_d3d_cs_note_flush(uint64_t ctx, uint64_t va);
void     aspf_d3d_cs_note_inplace(uint64_t ctx, uint64_t va);
void     aspf_d3d_cs_set_has_err(uint64_t ctx);
int32_t  aspf_d3d_cs_is_idle(uint64_t ctx);
void     aspf_d3d_cs_shutdown(uint64_t ctx);
void     aspf_d3d_set_device(uint64_t ctx, uint64_t dev_va, uint64_t dev_handle_raw);
void     aspf_d3d_heap_upsert(uint64_t ctx, uint64_t cpu_base, uint64_t backing_ptr, uint64_t byte_len, uint32_t kind, uint32_t inc, uint32_t count, uint32_t shader_visible);
void     aspf_d3d_heap_remove(uint64_t ctx, uint64_t cpu_base);
void     aspf_d3d_heap_set_uav(uint64_t ctx, uint64_t cpu_base, uint32_t uav_count, uint32_t uav_min, uint32_t uav_max);
void     aspf_d3d_heap_set_uav_bit(uint64_t ctx, uint64_t cpu_base, uint32_t idx, uint32_t is_uav);
void     aspf_d3d_heap_copy_uav_bits(uint64_t ctx, uint64_t dst_base, uint32_t dst_idx, uint64_t src_base, uint32_t src_idx, uint32_t num);
void     aspf_d3d_heap_clear(uint64_t ctx);
int32_t  aspf_d3d_cs_enqueue_cdsv(uint64_t ctx, uint64_t va, uint64_t rcx, uint64_t rdx, uint64_t r8, uint32_t depth_bits, uint64_t stencil, uint64_t nrects, uint64_t prects);
int32_t  aspf_d3d_cs_enqueue_custom(uint64_t ctx, uint64_t va, uint64_t rcx, uint64_t rdx, uint64_t r8, uint64_t r9, uint32_t slot, int32_t wake_now);
uint64_t aspf_d3d_plain_dispatch(uint64_t target_va, uint64_t rcx, uint64_t rdx, uint64_t r8, uint64_t r9, uint64_t call_rsp, uint64_t ctx, uint64_t *ok_out);
uint64_t aspf_d3d_plain_dispatch_addr(void);
int32_t  aspf_d3d_cs_poll_batch(uint64_t ctx, uint64_t *out_slots, uint32_t max_batch, uint64_t *out_pay_tail);
int32_t  aspf_d3d_cs_poll_batch_us(uint64_t ctx, uint64_t *out_slots, uint32_t max_batch, uint64_t *out_pay_tail, uint32_t spin_us);
void     aspf_d3d_cs_commit_batch(uint64_t ctx, uint32_t n, uint64_t new_pay_tail);
void     aspf_d3d_cs_wait_idle(uint64_t ctx);
int32_t  aspf_d3d_cs_flush_begin(uint64_t ctx, uint64_t *out_target);
int32_t  aspf_d3d_cs_flush_wait(uint64_t ctx, uint64_t target);
void     aspf_d3d_cs_flush_end(uint64_t ctx);

#ifdef __cplusplus
}
#endif

#endif // ASPF_GUEST_MEM_H
