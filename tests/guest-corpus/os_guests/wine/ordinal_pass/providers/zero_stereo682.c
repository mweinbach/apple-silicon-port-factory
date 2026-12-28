// Win64 live console guest regression for win32u!NtGdiDdDDISetStereoEnabled
// observed via real ntdll!NtQueryWnfStateData and ntdll!RtlQueryWnfStateData.
//
// Retail Win11 verification:
//   - dxgkrnl.sys (base 0x1c0000000):
//     * NtGdiDdDDISetStereoEnabled (RVA 0x1c47f0, VA 0x1c01c47f0):
//       takes 32-bit BOOL in ecx (movl %ecx, %ebx), validates current DXGPROCESS
//       and interactive/console stereo support callback, normalizes
//       (bEnabled != 0) ? 1u : 0u via `testl %ebx, %ebx; setne %al; movl %eax`,
//       and calls ZwUpdateWnfStateData(&WNF_DX_STEREO_CONFIG, &val, 4, NULL,
//       NULL, 0, FALSE).
//     * WNF_DX_STEREO_CONFIG (RVA 0xbf040, VA 0x1c00bf040):
//       exact 64-bit state name 0x41c61629a3bc0c75ULL (LE: 75 0c bc a3 29 16 c6 41),
//       Version=1, Lifetime=WnfWellKnownStateName(0), DataScope=WnfDataScopeSystem(0),
//       PermanentData=1.
//   - ntoskrnl.exe NtQueryWnfStateData (VA 0x1408c2920):
//     * Probes full *BufferSize capacity of Buffer for write whenever *BufferSize > 0
//       (including < 4 and tail bytes beyond payload length); skips Buffer probe when
//       *BufferSize == 0.
//     * Rejects non-NULL ExplicitScope for WnfDataScopeSystem(0) with
//       STATUS_INVALID_PARAMETER (0xC000000D).
//     * Returns STATUS_SUCCESS with *ChangeStamp = 0 and *BufferSize = 0 (without
//       modifying Buffer) for an unpublished known permanent WNF state.
//   - ntdll.dll RtlQueryWnfStateData (RVA 0xa8ad0 -> RtlQueryWnfStateDataWithExplicitScope
//     RVA 0xa8b00):
//     * Calls ZwQueryWnfStateData(&StateName, TypeId, NULL, &stamp, buf, &len).
//     * On NTSTATUS < 0 (e.g. unknown valid state name -> STATUS_OBJECT_NAME_NOT_FOUND),
//       returns immediately without writing *ChangeStamp or invoking Callback.
//     * On success, stores *ChangeStamp and invokes
//       Callback(StateName, ChangeStamp, TypeId, CallbackContext, Buffer, Length),
//       returning the callback's NTSTATUS.
//
// Link requirements: none (default CRT + kernel32 only); win32u.dll and
// ntdll.dll are resolved dynamically via LoadLibraryW / GetModuleHandleW.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                     0x4000u

#define NT_STATUS_SUCCESS               ((LONG)0x00000000L)
#define NT_STATUS_PENDING               ((LONG)0x00000103L)
#define NT_STATUS_UNSUCCESSFUL          ((LONG)0xC0000001L)
#define NT_STATUS_ACCESS_VIOLATION      ((LONG)0xC0000005L)
#define NT_STATUS_INVALID_PARAMETER     ((LONG)0xC000000DL)
#define NT_STATUS_ACCESS_DENIED         ((LONG)0xC0000022L)
#define NT_STATUS_BUFFER_TOO_SMALL      ((LONG)0xC0000023L)
#define NT_STATUS_OBJECT_NAME_NOT_FOUND ((LONG)0xC0000034L)

#define WNF_DX_STEREO_CONFIG            0x41C61629A3BC0C75ULL

_Static_assert(sizeof(BOOL) == 4, "Win64 BOOL size");
_Static_assert(sizeof(LONG) == 4, "Win64 NTSTATUS/LONG size");
_Static_assert(sizeof(UINT32) == 4, "UINT32 size");
_Static_assert(sizeof(UINT64) == 8, "WNF_STATE_NAME size");
_Static_assert(sizeof(GUID) == 16, "Win64 GUID size");

typedef LONG (WINAPI *PFN_NtGdiDdDDISetStereoEnabled)(BOOL);
typedef LONG (WINAPI *PFN_NtQueryWnfStateData)(
    const UINT64 *StateName,
    const void *TypeId,
    const void *ExplicitScope,
    UINT32 *ChangeStamp,
    void *Buffer,
    UINT32 *BufferSize
);
typedef LONG (WINAPI *PFN_WnfUserCallback)(
    UINT64 StateName,
    UINT32 ChangeStamp,
    const GUID *TypeId,
    void *CallbackContext,
    void *Buffer,
    UINT32 Length
);
typedef LONG (WINAPI *PFN_RtlQueryWnfStateData)(
    UINT32 *ChangeStamp,
    UINT64 StateName,
    PFN_WnfUserCallback Callback,
    void *CallbackContext,
    const GUID *TypeId
);

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

static int is_null_ptr_error(LONG st) {
    return st == NT_STATUS_ACCESS_VIOLATION || st == NT_STATUS_INVALID_PARAMETER;
}

typedef struct WnfCaptureCtx {
    UINT32 calls;
    UINT64 seen_name;
    UINT32 seen_stamp;
    const GUID *seen_type_id;
    void *seen_ctx;
    UINT32 seen_len;
    UINT32 seen_val;
    int had_nonnull_buf;
    LONG ret_status;
} WnfCaptureCtx;

static LONG WINAPI wnf_capture_cb(
    UINT64 state_name,
    UINT32 change_stamp,
    const GUID *type_id,
    void *ctx_ptr,
    void *buffer,
    UINT32 length
) {
    WnfCaptureCtx *ctx = (WnfCaptureCtx *)ctx_ptr;
    if (ctx == NULL) {
        return NT_STATUS_INVALID_PARAMETER;
    }
    ctx->calls += 1u;
    ctx->seen_name = state_name;
    ctx->seen_stamp = change_stamp;
    ctx->seen_type_id = type_id;
    ctx->seen_ctx = ctx_ptr;
    ctx->seen_len = length;
    ctx->had_nonnull_buf = (buffer != NULL);
    if (buffer != NULL && length >= (UINT32)sizeof(UINT32)) {
        memcpy(&ctx->seen_val, buffer, sizeof(ctx->seen_val));
    }
    return ctx->ret_status;
}

typedef struct WnfReentrantCtx {
    PFN_NtGdiDdDDISetStereoEnabled set_fn;
    PFN_NtQueryWnfStateData nt_query_fn;
    PFN_RtlQueryWnfStateData rtl_query_fn;
    UINT64 unknown_name;
    LONG outer_ret_status;

    UINT32 outer_calls;
    UINT64 outer_name;
    UINT32 outer_stamp;
    const GUID *outer_type_id;
    void *outer_ctx;
    UINT32 outer_len;
    UINT32 outer_val_before;
    UINT32 outer_val_after;
    int outer_had_nonnull_buf;

    LONG set_st;
    LONG nt_st;
    UINT32 nt_stamp;
    UINT32 nt_val;
    UINT32 nt_size;

    LONG inner_rtl_st;
    UINT32 inner_rtl_stamp;
    WnfCaptureCtx inner_ctx;

    LONG inner_unk_st;
    UINT32 inner_unk_stamp;
    WnfCaptureCtx inner_unk_ctx;
} WnfReentrantCtx;

static LONG WINAPI wnf_reentrant_cb(
    UINT64 state_name,
    UINT32 change_stamp,
    const GUID *type_id,
    void *ctx_ptr,
    void *buffer,
    UINT32 length
) {
    WnfReentrantCtx *ctx = (WnfReentrantCtx *)ctx_ptr;
    if (ctx == NULL) {
        return NT_STATUS_INVALID_PARAMETER;
    }
    ctx->outer_calls += 1u;
    ctx->outer_name = state_name;
    ctx->outer_stamp = change_stamp;
    ctx->outer_type_id = type_id;
    ctx->outer_ctx = ctx_ptr;
    ctx->outer_len = length;
    ctx->outer_had_nonnull_buf = (buffer != NULL);
    if (buffer != NULL && length >= (UINT32)sizeof(UINT32)) {
        memcpy(&ctx->outer_val_before, buffer, sizeof(ctx->outer_val_before));
    }

    // Reentrant write while outer RtlQueryWnfStateData callback is active.
    ctx->set_st = ctx->set_fn((BOOL)0x42);

    // Reentrant NtQueryWnfStateData read observes updated stereo value and new stamp.
    ctx->nt_stamp = 0u;
    ctx->nt_val = 0xDEADBEEFu;
    ctx->nt_size = (UINT32)sizeof(ctx->nt_val);
    ctx->nt_st = ctx->nt_query_fn(
        &state_name, NULL, NULL, &ctx->nt_stamp, &ctx->nt_val, &ctx->nt_size);

    // Nested RtlQueryWnfStateData read observes updated value and propagates inner status.
    memset(&ctx->inner_ctx, 0, sizeof(ctx->inner_ctx));
    ctx->inner_ctx.seen_val = 0xBADC0FFEu;
    ctx->inner_ctx.ret_status = (LONG)0x00000105L;
    ctx->inner_rtl_stamp = 0x99887766u;
    ctx->inner_rtl_st = ctx->rtl_query_fn(
        &ctx->inner_rtl_stamp, state_name, wnf_capture_cb, &ctx->inner_ctx, NULL);

    // Nested unknown valid name preserves its stamp without invoking callback.
    memset(&ctx->inner_unk_ctx, 0, sizeof(ctx->inner_unk_ctx));
    ctx->inner_unk_ctx.ret_status = NT_STATUS_SUCCESS;
    ctx->inner_unk_stamp = 0x77665544u;
    ctx->inner_unk_st = ctx->rtl_query_fn(
        &ctx->inner_unk_stamp, ctx->unknown_name, wnf_capture_cb, &ctx->inner_unk_ctx, NULL);

    // Confirm the outer callback's snapshot buffer was not clobbered by nested calls.
    if (buffer != NULL && length >= (UINT32)sizeof(UINT32)) {
        memcpy(&ctx->outer_val_after, buffer, sizeof(ctx->outer_val_after));
    }
    return ctx->outer_ret_status;
}

static int query_wnf_unaligned(
    PFN_NtQueryWnfStateData query_fn,
    UINT64 state_name,
    UINT32 in_size,
    UINT32 *out_stamp,
    UINT32 *out_val,
    UINT32 *out_size,
    LONG *out_st
) {
    BYTE raw_state[sizeof(UINT64) + 2u];
    BYTE raw_stamp[sizeof(UINT32) + 2u];
    BYTE raw_val[sizeof(UINT32) + 2u];
    BYTE raw_size[sizeof(UINT32) + 2u];

    const UINT32 sentinel_stamp = 0xA55A1122u;
    const UINT32 sentinel_val = 0x5AA53344u;

    memset(raw_state, 0xA1, sizeof(raw_state));
    memset(raw_stamp, 0xB2, sizeof(raw_stamp));
    memset(raw_val, 0xC3, sizeof(raw_val));
    memset(raw_size, 0xD4, sizeof(raw_size));

    memcpy(raw_state + 1, &state_name, sizeof(state_name));
    memcpy(raw_stamp + 1, &sentinel_stamp, sizeof(sentinel_stamp));
    memcpy(raw_val + 1, &sentinel_val, sizeof(sentinel_val));
    memcpy(raw_size + 1, &in_size, sizeof(in_size));

    *out_st = query_fn(
        (const UINT64 *)(const void *)(raw_state + 1),
        NULL,
        NULL,
        (UINT32 *)(void *)(raw_stamp + 1),
        (void *)(raw_val + 1),
        (UINT32 *)(void *)(raw_size + 1)
    );

    CHECK(raw_state[0] == 0xA1 && raw_state[sizeof(raw_state) - 1] == 0xA1);
    CHECK(raw_stamp[0] == 0xB2 && raw_stamp[sizeof(raw_stamp) - 1] == 0xB2);
    CHECK(raw_val[0] == 0xC3 && raw_val[sizeof(raw_val) - 1] == 0xC3);
    CHECK(raw_size[0] == 0xD4 && raw_size[sizeof(raw_size) - 1] == 0xD4);

    memcpy(out_stamp, raw_stamp + 1, sizeof(*out_stamp));
    memcpy(out_val, raw_val + 1, sizeof(*out_val));
    memcpy(out_size, raw_size + 1, sizeof(*out_size));
    return 0;
}

static int rtl_query_wnf_unaligned_stamp(
    PFN_RtlQueryWnfStateData rtl_query_fn,
    UINT64 state_name,
    UINT32 init_stamp,
    WnfCaptureCtx *ctx,
    UINT32 *out_stamp,
    LONG *out_st
) {
    BYTE raw_stamp[sizeof(UINT32) + 2u];
    memset(raw_stamp, 0xE5, sizeof(raw_stamp));
    memcpy(raw_stamp + 1, &init_stamp, sizeof(init_stamp));

    *out_st = rtl_query_fn(
        (UINT32 *)(void *)(raw_stamp + 1),
        state_name,
        wnf_capture_cb,
        ctx,
        NULL
    );

    CHECK(raw_stamp[0] == 0xE5 && raw_stamp[sizeof(raw_stamp) - 1] == 0xE5);
    memcpy(out_stamp, raw_stamp + 1, sizeof(*out_stamp));
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    CHECK(k32 != NULL && ntdll != NULL && w32u != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(ntdll) && is_port_builtin(w32u));

    BIND(w32u, NtGdiDdDDISetStereoEnabled, PFN_NtGdiDdDDISetStereoEnabled);
    BIND(ntdll, NtQueryWnfStateData, PFN_NtQueryWnfStateData);
    BIND(ntdll, RtlQueryWnfStateData, PFN_RtlQueryWnfStateData);

    const UINT64 stereo_state = WNF_DX_STEREO_CONFIG;
    const UINT64 unknown_states[3] = {
        WNF_DX_STEREO_CONFIG ^ (1ULL << 11), // valid version/owner, wrong sequence
        WNF_DX_STEREO_CONFIG ^ (1ULL << 32), // identical low 32 bits, different high 32 bits
        0x41C64E6DA3BC0075ULL                // unrelated valid-version well-known name
    };
    const UINT32 scope_dummy = 0x12345678u;

    // Guard-page arena shared across pre- and post-publication probe tests:
    //   [ro_page (PAGE_READONLY) | guard1 (PAGE_NOACCESS) |
    //    rw_page (PAGE_READWRITE) | guard2 (PAGE_NOACCESS)]
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, 4u * PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *ro_page = pages + 0u * PAGE_STRIDE;
    BYTE *guard1 = pages + 1u * PAGE_STRIDE;
    BYTE *rw_page = pages + 2u * PAGE_STRIDE;
    BYTE *guard2 = pages + 3u * PAGE_STRIDE;

    const UINT32 ro_four = 4u;
    const UINT64 ro_sentinel = 0x55AA33CC669911EEULL;
    memcpy(ro_page + 0, &ro_four, sizeof(ro_four));
    memcpy(ro_page + 16, &ro_sentinel, sizeof(ro_sentinel));
    memcpy(ro_page + PAGE_STRIDE - sizeof(UINT64), &stereo_state, sizeof(stereo_state));

    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot) != FALSE);
    CHECK(VirtualProtect(guard1, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);
    CHECK(VirtualProtect(guard2, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);

    // 1. Pre-publication checks: unknown valid names, unpublished known state,
    //    full capacity probe before publication, and non-NULL ExplicitScope.
    SetLastError(0x68201111u);
    for (size_t i = 0; i < 3; ++i) {
        UINT32 stamp = 0x13579BDFu;
        UINT32 val = 0xDEADBEEFu;
        UINT32 size = (UINT32)sizeof(val);
        LONG st = pNtQueryWnfStateData(&unknown_states[i], NULL, NULL, &stamp, &val, &size);
        CHECK(st == NT_STATUS_OBJECT_NAME_NOT_FOUND);
        CHECK(stamp == 0x13579BDFu && val == 0xDEADBEEFu && size == (UINT32)sizeof(val));

        WnfCaptureCtx rctx;
        memset(&rctx, 0, sizeof(rctx));
        rctx.seen_val = 0xDEADBEEFu;
        rctx.ret_status = NT_STATUS_SUCCESS;
        UINT32 rtl_stamp = 0x13579BDFu;
        LONG rst = pRtlQueryWnfStateData(
            &rtl_stamp, unknown_states[i], wnf_capture_cb, &rctx, NULL);
        CHECK(rst == NT_STATUS_OBJECT_NAME_NOT_FOUND);
        CHECK(rtl_stamp == 0x13579BDFu);
        CHECK(rctx.calls == 0u);
    }

    // Unpublished known permanent state (WNF_DX_STEREO_CONFIG) returns STATUS_SUCCESS
    // with ChangeStamp == 0 and BufferSize == 0 without touching Buffer (ntoskrnl 0x1408c2920).
    UINT32 pre_stamp = 0x2468ACE0u;
    UINT32 pre_val = 0xCAFEBABEu;
    UINT32 pre_size = (UINT32)sizeof(pre_val);
    LONG pre_st = pNtQueryWnfStateData(&stereo_state, NULL, NULL, &pre_stamp, &pre_val, &pre_size);
    CHECK(pre_st == NT_STATUS_SUCCESS);
    CHECK(pre_size == 0u && pre_stamp == 0u && pre_val == 0xCAFEBABEu);

    // Zero-capacity query on unpublished known state skips Buffer probe and succeeds with 0/0.
    pre_stamp = 0x2468ACE0u;
    pre_size = 0u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &pre_stamp, NULL, &pre_size)
          == NT_STATUS_SUCCESS);
    CHECK(pre_size == 0u && pre_stamp == 0u);

    pre_stamp = 0x2468ACE0u;
    pre_size = 0u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &pre_stamp, (void *)guard2, &pre_size)
          == NT_STATUS_SUCCESS);
    CHECK(pre_size == 0u && pre_stamp == 0u);

    // Small valid writable buffer (< 4) on unpublished known state succeeds with 0/0.
    BYTE pre_tiny[4] = { 0xCC, 0xCC, 0xCC, 0xCC };
    pre_stamp = 0x2468ACE0u;
    pre_size = 2u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &pre_stamp, pre_tiny, &pre_size)
          == NT_STATUS_SUCCESS);
    CHECK(pre_size == 0u && pre_stamp == 0u);
    CHECK(pre_tiny[0] == 0xCC && pre_tiny[1] == 0xCC && pre_tiny[2] == 0xCC && pre_tiny[3] == 0xCC);

    // Full capacity write probe runs even before publication when *BufferSize > 0 (incl < 4).
    pre_stamp = 0x2468ACE0u;
    pre_size = 2u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &pre_stamp, (void *)guard2, &pre_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pre_stamp == 0x2468ACE0u && pre_size == 2u);

    pre_stamp = 0x2468ACE0u;
    pre_size = 2u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &pre_stamp, NULL, &pre_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pre_stamp == 0x2468ACE0u && pre_size == 2u);

    const UINT32 pre_edge_guard = 0xA55A1234u;
    memcpy(rw_page + PAGE_STRIDE - 4, &pre_edge_guard, sizeof(pre_edge_guard));
    pre_stamp = 0x2468ACE0u;
    pre_size = 8u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &pre_stamp,
                               (void *)(rw_page + PAGE_STRIDE - 4), &pre_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pre_stamp == 0x2468ACE0u && pre_size == 8u);
    CHECK(memcmp(rw_page + PAGE_STRIDE - 4, &pre_edge_guard, sizeof(pre_edge_guard)) == 0);

    // Non-NULL ExplicitScope for WnfDataScopeSystem returns STATUS_INVALID_PARAMETER.
    pre_stamp = 0x2468ACE0u;
    pre_val = 0xCAFEBABEu;
    pre_size = (UINT32)sizeof(pre_val);
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, &scope_dummy, &pre_stamp, &pre_val, &pre_size)
          == NT_STATUS_INVALID_PARAMETER);
    CHECK(pre_stamp == 0x2468ACE0u && pre_val == 0xCAFEBABEu && pre_size == (UINT32)sizeof(pre_val));

    // Unpublished known state via RtlQueryWnfStateData invokes callback with stamp 0, len 0,
    // NULL TypeId, and returns the callback's NTSTATUS.
    WnfCaptureCtx pre_rctx;
    memset(&pre_rctx, 0, sizeof(pre_rctx));
    pre_rctx.seen_val = 0xCAFEBABEu;
    pre_rctx.ret_status = NT_STATUS_PENDING;
    UINT32 pre_rtl_stamp = 0x2468ACE0u;
    CHECK(pRtlQueryWnfStateData(&pre_rtl_stamp, stereo_state, wnf_capture_cb, &pre_rctx, NULL)
          == NT_STATUS_PENDING);
    CHECK(pre_rtl_stamp == 0u);
    CHECK(pre_rctx.calls == 1u && pre_rctx.seen_name == stereo_state && pre_rctx.seen_stamp == 0u);
    CHECK(pre_rctx.seen_type_id == NULL && pre_rctx.seen_ctx == (void *)&pre_rctx);
    CHECK(pre_rctx.seen_len == 0u && pre_rctx.seen_val == 0xCAFEBABEu);
    CHECK(GetLastError() == 0x68201111u);

    // 2. Noncanonical BOOL -> normalized 1, stable read-back, zero -> 0, and changed stamp.
    SetLastError(0x68202222u);
    CHECK(pNtGdiDdDDISetStereoEnabled((BOOL)2) == NT_STATUS_SUCCESS);

    UINT32 stamp1 = 0u;
    UINT32 val = 0xDEADBEEFu;
    UINT32 size = (UINT32)sizeof(val);
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &stamp1, &val, &size)
          == NT_STATUS_SUCCESS);
    CHECK(size == (UINT32)sizeof(UINT32));
    CHECK(val == 1u);
    CHECK(stamp1 != 0u);

    // Repeated read-only query without an intervening update observes the same stamp and value.
    UINT32 stamp_repeat = 0u;
    val = 0xBADC0FFEu;
    size = (UINT32)sizeof(val);
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &stamp_repeat, &val, &size)
          == NT_STATUS_SUCCESS);
    CHECK(size == (UINT32)sizeof(UINT32) && val == 1u && stamp_repeat == stamp1);

    // Zero (FALSE) -> normalized 0 with changed stamp.
    CHECK(pNtGdiDdDDISetStereoEnabled(FALSE) == NT_STATUS_SUCCESS);
    UINT32 stamp2 = 0u;
    val = 0xDEADBEEFu;
    size = (UINT32)sizeof(val);
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &stamp2, &val, &size)
          == NT_STATUS_SUCCESS);
    CHECK(size == (UINT32)sizeof(UINT32));
    CHECK(val == 0u);
    CHECK(stamp2 != 0u && stamp2 != stamp1);

    // Noncanonical 32-bit BOOL with zero low byte (0x100) -> normalized 1 with changed stamp
    // (catches 8-bit BOOLEAN truncation; dxgkrnl 0x1c01c490c uses full 32-bit `testl %ebx, %ebx`).
    CHECK(pNtGdiDdDDISetStereoEnabled((BOOL)0x00000100) == NT_STATUS_SUCCESS);
    UINT32 stamp3 = 0u;
    val = 0xDEADBEEFu;
    size = (UINT32)sizeof(val);
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &stamp3, &val, &size)
          == NT_STATUS_SUCCESS);
    CHECK(size == (UINT32)sizeof(UINT32));
    CHECK(val == 1u);
    CHECK(stamp3 != 0u && stamp3 != stamp2 && stamp3 != stamp1);

    // Noncanonical negative BOOL (-1) -> still normalized 1 and still updates WNF change stamp.
    CHECK(pNtGdiDdDDISetStereoEnabled((BOOL)-1) == NT_STATUS_SUCCESS);
    UINT32 stamp4 = 0u;
    val = 0xDEADBEEFu;
    size = (UINT32)sizeof(val);
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &stamp4, &val, &size)
          == NT_STATUS_SUCCESS);
    CHECK(size == (UINT32)sizeof(UINT32));
    CHECK(val == 1u);
    CHECK(stamp4 != 0u && stamp4 != stamp3);

    // Larger buffer writes exact 4 bytes and preserves trailing bytes.
    BYTE big_buf[8];
    memset(big_buf, 0xEE, sizeof(big_buf));
    UINT32 big_size = (UINT32)sizeof(big_buf);
    UINT32 big_stamp = 0u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &big_stamp, big_buf, &big_size)
          == NT_STATUS_SUCCESS);
    CHECK(big_size == (UINT32)sizeof(UINT32) && big_stamp == stamp4);
    UINT32 decoded = 0u;
    memcpy(&decoded, big_buf, sizeof(decoded));
    CHECK(decoded == 1u);
    CHECK(big_buf[4] == 0xEE && big_buf[5] == 0xEE && big_buf[6] == 0xEE && big_buf[7] == 0xEE);

    // Undersized buffer returns STATUS_BUFFER_TOO_SMALL, reports required size 4 and current stamp.
    UINT32 small_size = 0u;
    UINT32 small_stamp = 0u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &small_stamp, NULL, &small_size)
          == NT_STATUS_BUFFER_TOO_SMALL);
    CHECK(small_size == (UINT32)sizeof(UINT32) && small_stamp == stamp4);

    BYTE tiny_buf[4] = { 0xDD, 0xDD, 0xDD, 0xDD };
    small_size = 2u;
    small_stamp = 0u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &small_stamp, tiny_buf, &small_size)
          == NT_STATUS_BUFFER_TOO_SMALL);
    CHECK(small_size == (UINT32)sizeof(UINT32) && small_stamp == stamp4);
    CHECK(tiny_buf[0] == 0xDD && tiny_buf[1] == 0xDD && tiny_buf[2] == 0xDD && tiny_buf[3] == 0xDD);

    // Non-NULL ExplicitScope after publication returns STATUS_INVALID_PARAMETER (both 4 and 0 cap).
    UINT32 scope_stamp = 0x13572468u;
    UINT32 scope_val = 0xDEADBEEFu;
    UINT32 scope_size = (UINT32)sizeof(scope_val);
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, &scope_dummy,
                               &scope_stamp, &scope_val, &scope_size)
          == NT_STATUS_INVALID_PARAMETER);
    CHECK(scope_stamp == 0x13572468u && scope_val == 0xDEADBEEFu && scope_size == 4u);

    scope_stamp = 0x13572468u;
    scope_size = 0u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, &scope_dummy,
                               &scope_stamp, NULL, &scope_size)
          == NT_STATUS_INVALID_PARAMETER);
    CHECK(scope_stamp == 0x13572468u && scope_size == 0u);

    // Reset back to zero -> 0 with changed stamp.
    CHECK(pNtGdiDdDDISetStereoEnabled(0) == NT_STATUS_SUCCESS);
    UINT32 stamp5 = 0u;
    val = 0xDEADBEEFu;
    size = (UINT32)sizeof(val);
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &stamp5, &val, &size)
          == NT_STATUS_SUCCESS);
    CHECK(size == (UINT32)sizeof(UINT32) && val == 0u && stamp5 != 0u && stamp5 != stamp4);
    CHECK(GetLastError() == 0x68202222u);

    // 3. Unknown-name negative checks AFTER publication confirm exact 64-bit state matching.
    SetLastError(0x68203333u);
    for (size_t i = 0; i < 3; ++i) {
        UINT32 stamp = 0x13579BDFu;
        val = 0xDEADBEEFu;
        size = (UINT32)sizeof(val);
        LONG st = pNtQueryWnfStateData(&unknown_states[i], NULL, NULL, &stamp, &val, &size);
        CHECK(st == NT_STATUS_OBJECT_NAME_NOT_FOUND);
        CHECK(stamp == 0x13579BDFu && val == 0xDEADBEEFu && size == (UINT32)sizeof(val));

        WnfCaptureCtx rctx;
        memset(&rctx, 0, sizeof(rctx));
        rctx.seen_val = 0xDEADBEEFu;
        rctx.ret_status = NT_STATUS_SUCCESS;
        UINT32 rtl_stamp = 0x13579BDFu;
        LONG rst = pRtlQueryWnfStateData(
            &rtl_stamp, unknown_states[i], wnf_capture_cb, &rctx, NULL);
        CHECK(rst == NT_STATUS_OBJECT_NAME_NOT_FOUND);
        CHECK(rtl_stamp == 0x13579BDFu && rctx.calls == 0u);
    }

    UINT32 u_stamp = 0u;
    UINT32 u_val = 0u;
    UINT32 u_size = 0u;
    LONG u_st = 0;
    CHECK(query_wnf_unaligned(
              pNtQueryWnfStateData, unknown_states[0], 4u,
              &u_stamp, &u_val, &u_size, &u_st) == 0);
    CHECK(u_st == NT_STATUS_OBJECT_NAME_NOT_FOUND && u_stamp == 0xA55A1122u &&
          u_val == 0x5AA53344u && u_size == 4u);

    WnfCaptureCtx u_rctx;
    memset(&u_rctx, 0, sizeof(u_rctx));
    u_rctx.ret_status = NT_STATUS_SUCCESS;
    UINT32 u_rtl_stamp = 0u;
    LONG u_rtl_st = 0;
    CHECK(rtl_query_wnf_unaligned_stamp(
              pRtlQueryWnfStateData, unknown_states[0], 0x13579BDFu,
              &u_rctx, &u_rtl_stamp, &u_rtl_st) == 0);
    CHECK(u_rtl_st == NT_STATUS_OBJECT_NAME_NOT_FOUND && u_rtl_stamp == 0x13579BDFu &&
          u_rctx.calls == 0u);
    CHECK(GetLastError() == 0x68203333u);

    // 4. Unaligned queries across both 0 and normalized-1 states with odd (+1) pointers.
    SetLastError(0x68204444u);
    CHECK(query_wnf_unaligned(
              pNtQueryWnfStateData, stereo_state, 4u,
              &u_stamp, &u_val, &u_size, &u_st) == 0);
    CHECK(u_st == NT_STATUS_SUCCESS && u_size == 4u && u_val == 0u && u_stamp == stamp5);

    CHECK(pNtGdiDdDDISetStereoEnabled((BOOL)0x12345678) == NT_STATUS_SUCCESS);
    UINT32 stamp6 = 0u;
    CHECK(query_wnf_unaligned(
              pNtQueryWnfStateData, stereo_state, 4u,
              &stamp6, &u_val, &u_size, &u_st) == 0);
    CHECK(u_st == NT_STATUS_SUCCESS && u_size == 4u && u_val == 1u);
    CHECK(stamp6 != 0u && stamp6 != stamp5);
    CHECK(GetLastError() == 0x68204444u);

    // 5. Guard-page boundary queries, full capacity probes (incl < 4 and > 4), and fault isolation.
    SetLastError(0x68205555u);

    // 5a. Exact boundary reads/writes flush against PAGE_NOACCESS guard pages succeed.
    UINT32 init_size = 4u;
    UINT32 init_val = 0xCAFEBABEu;
    UINT32 init_stamp = 0u;
    memcpy(rw_page + PAGE_STRIDE - 12, &init_stamp, sizeof(init_stamp));
    memcpy(rw_page + PAGE_STRIDE - 8, &init_size, sizeof(init_size));
    memcpy(rw_page + PAGE_STRIDE - 4, &init_val, sizeof(init_val));
    CHECK(pNtQueryWnfStateData(
              (const UINT64 *)(const void *)(ro_page + PAGE_STRIDE - sizeof(UINT64)),
              NULL,
              NULL,
              (UINT32 *)(void *)(rw_page + PAGE_STRIDE - 12),
              (void *)(rw_page + PAGE_STRIDE - 4),
              (UINT32 *)(void *)(rw_page + PAGE_STRIDE - 8))
          == NT_STATUS_SUCCESS);
    UINT32 b_stamp = 0u, b_size = 0u, b_val = 0u;
    memcpy(&b_stamp, rw_page + PAGE_STRIDE - 12, sizeof(b_stamp));
    memcpy(&b_size, rw_page + PAGE_STRIDE - 8, sizeof(b_size));
    memcpy(&b_val, rw_page + PAGE_STRIDE - 4, sizeof(b_val));
    CHECK(b_stamp == stamp6 && b_size == 4u && b_val == 1u);

    // Flush ChangeStamp at rw_page end before guard2.
    val = 0xCAFEBABEu;
    size = 4u;
    memcpy(rw_page + PAGE_STRIDE - 4, &init_stamp, sizeof(init_stamp));
    CHECK(pNtQueryWnfStateData(
              (const UINT64 *)(const void *)(ro_page + PAGE_STRIDE - sizeof(UINT64)),
              NULL,
              NULL,
              (UINT32 *)(void *)(rw_page + PAGE_STRIDE - 4),
              &val,
              &size)
          == NT_STATUS_SUCCESS);
    memcpy(&b_stamp, rw_page + PAGE_STRIDE - 4, sizeof(b_stamp));
    CHECK(b_stamp == stamp6 && size == 4u && val == 1u);

    // Flush BufferSize at rw_page end before guard2.
    val = 0xCAFEBABEu;
    b_stamp = 0u;
    memcpy(rw_page + PAGE_STRIDE - 4, &init_size, sizeof(init_size));
    CHECK(pNtQueryWnfStateData(
              (const UINT64 *)(const void *)(ro_page + PAGE_STRIDE - sizeof(UINT64)),
              NULL,
              NULL,
              &b_stamp,
              &val,
              (UINT32 *)(void *)(rw_page + PAGE_STRIDE - 4))
          == NT_STATUS_SUCCESS);
    memcpy(&b_size, rw_page + PAGE_STRIDE - 4, sizeof(b_size));
    CHECK(b_stamp == stamp6 && b_size == 4u && val == 1u);

    // Exact 8-byte Buffer flush before guard2 succeeds, writes 4 bytes, preserves tail 4 bytes.
    memset(rw_page + PAGE_STRIDE - 8, 0xEE, 8);
    b_stamp = 0u;
    b_size = 8u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &b_stamp, (void *)(rw_page + PAGE_STRIDE - 8), &b_size)
          == NT_STATUS_SUCCESS);
    memcpy(&b_val, rw_page + PAGE_STRIDE - 8, sizeof(b_val));
    CHECK(b_stamp == stamp6 && b_size == 4u && b_val == 1u);
    CHECK(rw_page[PAGE_STRIDE - 4] == 0xEE && rw_page[PAGE_STRIDE - 3] == 0xEE &&
          rw_page[PAGE_STRIDE - 2] == 0xEE && rw_page[PAGE_STRIDE - 1] == 0xEE);

    // Exact 2-byte Buffer (< 4) flush before guard2 passes write probe -> STATUS_BUFFER_TOO_SMALL.
    const UINT16 edge_guard = 0xA55Au;
    memcpy(rw_page + PAGE_STRIDE - 2, &edge_guard, sizeof(edge_guard));
    b_stamp = 0u;
    b_size = 2u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &b_stamp, (void *)(rw_page + PAGE_STRIDE - 2), &b_size)
          == NT_STATUS_BUFFER_TOO_SMALL);
    CHECK(b_stamp == stamp6 && b_size == 4u);
    CHECK(memcmp(rw_page + PAGE_STRIDE - 2, &edge_guard, sizeof(edge_guard)) == 0);

    // Zero capacity skips Buffer probe even for guard2 or read-only pages.
    b_stamp = 0u;
    b_size = 0u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &b_stamp, (void *)guard2, &b_size)
          == NT_STATUS_BUFFER_TOO_SMALL);
    CHECK(b_stamp == stamp6 && b_size == 4u);

    b_stamp = 0u;
    b_size = 0u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &b_stamp, (void *)(ro_page + 16), &b_size)
          == NT_STATUS_BUFFER_TOO_SMALL);
    CHECK(b_stamp == stamp6 && b_size == 4u);
    CHECK(memcmp(ro_page + 16, &ro_sentinel, sizeof(ro_sentinel)) == 0);

    // 5b. Guard-page, read-only, and full-capacity-probe faults fail cleanly with ACCESS_VIOLATION.
    UINT32 f_stamp = 0x11223344u;
    UINT32 f_val = 0xDEADBEEFu;
    UINT32 f_size = 4u;

    // StateName in NOACCESS and straddling RO -> NOACCESS.
    CHECK(pNtQueryWnfStateData((const UINT64 *)(const void *)guard1, NULL, NULL,
                               &f_stamp, &f_val, &f_size) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_val == 0xDEADBEEFu);

    f_size = 4u;
    CHECK(pNtQueryWnfStateData((const UINT64 *)(const void *)(ro_page + PAGE_STRIDE - 4), NULL, NULL,
                               &f_stamp, &f_val, &f_size) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_val == 0xDEADBEEFu);

    // ChangeStamp in NOACCESS, READONLY, and straddling RW -> NOACCESS.
    f_size = 4u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               (UINT32 *)(void *)guard2, &f_val, &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_val == 0xDEADBEEFu);

    f_size = 4u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               (UINT32 *)(void *)(ro_page + 16), &f_val, &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(memcmp(ro_page + 16, &ro_sentinel, sizeof(ro_sentinel)) == 0);

    f_size = 4u;
    memcpy(rw_page + PAGE_STRIDE - 2, &edge_guard, sizeof(edge_guard));
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               (UINT32 *)(void *)(rw_page + PAGE_STRIDE - 2), &f_val, &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(memcmp(rw_page + PAGE_STRIDE - 2, &edge_guard, sizeof(edge_guard)) == 0);

    // BufferSize in NOACCESS, READONLY (holding 4u), and straddling RW -> NOACCESS.
    f_val = 0xDEADBEEFu;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &f_stamp, &f_val, (UINT32 *)(void *)guard2)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_val == 0xDEADBEEFu);

    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &f_stamp, &f_val, (UINT32 *)(void *)ro_page)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(memcmp(ro_page + 0, &ro_four, sizeof(ro_four)) == 0);

    memcpy(rw_page + PAGE_STRIDE - 2, &edge_guard, sizeof(edge_guard));
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &f_stamp, &f_val, (UINT32 *)(void *)(rw_page + PAGE_STRIDE - 2))
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(memcmp(rw_page + PAGE_STRIDE - 2, &edge_guard, sizeof(edge_guard)) == 0);

    // Buffer in NOACCESS, READONLY, and straddling RW -> NOACCESS with size == 4.
    f_stamp = 0x11223344u;
    f_size = 4u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &f_stamp, (void *)guard2, &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_stamp == 0x11223344u && f_size == 4u);

    f_stamp = 0x11223344u;
    f_size = 4u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &f_stamp, (void *)(ro_page + 16), &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_stamp == 0x11223344u && f_size == 4u);
    CHECK(memcmp(ro_page + 16, &ro_sentinel, sizeof(ro_sentinel)) == 0);

    f_stamp = 0x11223344u;
    f_size = 4u;
    memcpy(rw_page + PAGE_STRIDE - 2, &edge_guard, sizeof(edge_guard));
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &f_stamp, (void *)(rw_page + PAGE_STRIDE - 2), &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_stamp == 0x11223344u && f_size == 4u);
    CHECK(memcmp(rw_page + PAGE_STRIDE - 2, &edge_guard, sizeof(edge_guard)) == 0);

    // Full capacity probe with 0 < *BufferSize < 4 must fault with ACCESS_VIOLATION
    // rather than returning STATUS_BUFFER_TOO_SMALL (ntoskrnl 0x1408c2b62..0x1408c2bac).
    f_stamp = 0x11223344u;
    f_size = 1u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &f_stamp, (void *)guard2, &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_stamp == 0x11223344u && f_size == 1u);

    f_stamp = 0x11223344u;
    f_size = 2u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &f_stamp, (void *)guard2, &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_stamp == 0x11223344u && f_size == 2u);

    f_stamp = 0x11223344u;
    f_size = 2u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &f_stamp, (void *)(ro_page + 16), &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_stamp == 0x11223344u && f_size == 2u);
    CHECK(memcmp(ro_page + 16, &ro_sentinel, sizeof(ro_sentinel)) == 0);

    rw_page[PAGE_STRIDE - 1] = 0x5Au;
    f_stamp = 0x11223344u;
    f_size = 2u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &f_stamp, (void *)(rw_page + PAGE_STRIDE - 1), &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_stamp == 0x11223344u && f_size == 2u && rw_page[PAGE_STRIDE - 1] == 0x5Au);

    memcpy(rw_page + PAGE_STRIDE - 2, &edge_guard, sizeof(edge_guard));
    f_stamp = 0x11223344u;
    f_size = 3u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &f_stamp, (void *)(rw_page + PAGE_STRIDE - 2), &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_stamp == 0x11223344u && f_size == 3u);
    CHECK(memcmp(rw_page + PAGE_STRIDE - 2, &edge_guard, sizeof(edge_guard)) == 0);

    f_stamp = 0x11223344u;
    f_size = 2u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &f_stamp, NULL, &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_stamp == 0x11223344u && f_size == 2u);

    // Full capacity probe with *BufferSize > 4 probes tail bytes past the 4-byte payload.
    const UINT32 tail_guard = 0x778899AAu;
    memcpy(rw_page + PAGE_STRIDE - 4, &tail_guard, sizeof(tail_guard));
    f_stamp = 0x11223344u;
    f_size = 8u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &f_stamp, (void *)(rw_page + PAGE_STRIDE - 4), &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_stamp == 0x11223344u && f_size == 8u);
    CHECK(memcmp(rw_page + PAGE_STRIDE - 4, &tail_guard, sizeof(tail_guard)) == 0);

    memcpy(rw_page + 0, &tail_guard, sizeof(tail_guard));
    f_stamp = 0x11223344u;
    f_size = PAGE_STRIDE + 1u;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &f_stamp, (void *)rw_page, &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_stamp == 0x11223344u && f_size == PAGE_STRIDE + 1u);
    CHECK(memcmp(rw_page + 0, &tail_guard, sizeof(tail_guard)) == 0);

    memcpy(rw_page + PAGE_STRIDE - 4, &tail_guard, sizeof(tail_guard));
    f_stamp = 0x11223344u;
    f_size = 0xFFFFFFFFu;
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL,
                               &f_stamp, (void *)(rw_page + PAGE_STRIDE - 4), &f_size)
          == NT_STATUS_ACCESS_VIOLATION);
    CHECK(f_stamp == 0x11223344u && f_size == 0xFFFFFFFFu);
    CHECK(memcmp(rw_page + PAGE_STRIDE - 4, &tail_guard, sizeof(tail_guard)) == 0);

    // 5c. NULL required pointers fail cleanly without corrupting valid outputs.
    f_val = 0xDEADBEEFu;
    f_size = 4u;
    CHECK(is_null_ptr_error(pNtQueryWnfStateData(NULL, NULL, NULL, &f_stamp, &f_val, &f_size)));
    CHECK(f_val == 0xDEADBEEFu);

    f_size = 4u;
    CHECK(is_null_ptr_error(pNtQueryWnfStateData(&stereo_state, NULL, NULL, NULL, &f_val, &f_size)));
    CHECK(f_val == 0xDEADBEEFu);

    CHECK(is_null_ptr_error(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &f_stamp, &f_val, NULL)));
    CHECK(f_val == 0xDEADBEEFu);

    f_size = 4u;
    CHECK(is_null_ptr_error(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &f_stamp, NULL, &f_size)));
    CHECK(GetLastError() == 0x68205555u);

    // 6. RtlQueryWnfStateData stereo queries with NULL type, callback NTSTATUS propagation,
    //    post-fault live update, and reentrant set/read inside the callback.
    SetLastError(0x68206666u);

    // 6a. Published stereo == 1 (stamp6): verify callback args and NTSTATUS propagation.
    WnfCaptureCtx rctx1;
    memset(&rctx1, 0, sizeof(rctx1));
    rctx1.seen_val = 0xDEADBEEFu;
    rctx1.ret_status = NT_STATUS_SUCCESS;
    UINT32 rtl_stamp = 0xAAAAAAAAu;
    CHECK(pRtlQueryWnfStateData(&rtl_stamp, stereo_state, wnf_capture_cb, &rctx1, NULL)
          == NT_STATUS_SUCCESS);
    CHECK(rtl_stamp == stamp6);
    CHECK(rctx1.calls == 1u && rctx1.seen_name == stereo_state && rctx1.seen_stamp == stamp6);
    CHECK(rctx1.seen_type_id == NULL && rctx1.seen_ctx == (void *)&rctx1);
    CHECK(rctx1.had_nonnull_buf && rctx1.seen_len == (UINT32)sizeof(UINT32) && rctx1.seen_val == 1u);

    UINT32 shared = 4, serial = 0;
    const GUID arbitrary = { 0x682, 0, 0, {0} };
    CHECK(pNtQueryWnfStateData(&stereo_state, &arbitrary, NULL, &serial, &shared, &shared)
          == NT_STATUS_SUCCESS);
    CHECK(serial == stamp6 && shared == 1u);
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &shared, &shared, &shared)
          == NT_STATUS_BUFFER_TOO_SMALL);
    CHECK(shared == 4u);
    const UINT64 bad_permanent = stereo_state ^ (1ULL << 6);
    CHECK(pNtQueryWnfStateData(&bad_permanent, NULL, NULL, NULL, NULL, NULL)
          == NT_STATUS_INVALID_PARAMETER);

    WnfCaptureCtx rctx_err;
    memset(&rctx_err, 0, sizeof(rctx_err));
    rctx_err.seen_val = 0xDEADBEEFu;
    rctx_err.ret_status = NT_STATUS_UNSUCCESSFUL;
    rtl_stamp = 0xBBBBBBBBu;
    CHECK(pRtlQueryWnfStateData(&rtl_stamp, stereo_state, wnf_capture_cb, &rctx_err, NULL)
          == NT_STATUS_UNSUCCESSFUL);
    CHECK(rtl_stamp == stamp6);
    CHECK(rctx_err.calls == 1u && rctx_err.seen_name == stereo_state &&
          rctx_err.seen_stamp == stamp6 && rctx_err.seen_type_id == NULL &&
          rctx_err.seen_ctx == (void *)&rctx_err && rctx_err.had_nonnull_buf &&
          rctx_err.seen_len == (UINT32)sizeof(UINT32) && rctx_err.seen_val == 1u);

    WnfCaptureCtx rctx_info;
    memset(&rctx_info, 0, sizeof(rctx_info));
    rctx_info.seen_val = 0xDEADBEEFu;
    rctx_info.ret_status = NT_STATUS_PENDING;
    rtl_stamp = 0xCCCCCCCCu;
    CHECK(pRtlQueryWnfStateData(&rtl_stamp, stereo_state, wnf_capture_cb, &rctx_info, NULL)
          == NT_STATUS_PENDING);
    CHECK(rtl_stamp == stamp6);
    CHECK(rctx_info.calls == 1u && rctx_info.seen_len == (UINT32)sizeof(UINT32) &&
          rctx_info.seen_val == 1u);

    // Unaligned ChangeStamp pointer on RtlQueryWnfStateData writes exact 4 bytes.
    memset(&u_rctx, 0, sizeof(u_rctx));
    u_rctx.seen_val = 0xDEADBEEFu;
    u_rctx.ret_status = NT_STATUS_SUCCESS;
    CHECK(rtl_query_wnf_unaligned_stamp(
              pRtlQueryWnfStateData, stereo_state, 0xDDDDDDDDu,
              &u_rctx, &u_rtl_stamp, &u_rtl_st) == 0);
    CHECK(u_rtl_st == NT_STATUS_SUCCESS && u_rtl_stamp == stamp6);
    CHECK(u_rctx.calls == 1u && u_rctx.seen_name == stereo_state &&
          u_rctx.seen_stamp == stamp6 && u_rctx.seen_type_id == NULL &&
          u_rctx.had_nonnull_buf && u_rctx.seen_len == (UINT32)sizeof(UINT32) &&
          u_rctx.seen_val == 1u);

    // 6b. Post-fault live update confirms WNF state remains healthy via NtQuery and RtlQuery.
    CHECK(pNtGdiDdDDISetStereoEnabled(FALSE) == NT_STATUS_SUCCESS);
    UINT32 stamp7 = 0u;
    val = 0xDEADBEEFu;
    size = (UINT32)sizeof(val);
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &stamp7, &val, &size)
          == NT_STATUS_SUCCESS);
    CHECK(size == (UINT32)sizeof(UINT32) && val == 0u && stamp7 != 0u && stamp7 != stamp6);

    WnfCaptureCtx rctx0;
    memset(&rctx0, 0, sizeof(rctx0));
    rctx0.seen_val = 0xDEADBEEFu;
    rctx0.ret_status = NT_STATUS_SUCCESS;
    rtl_stamp = 0xEEEEEEEEu;
    CHECK(pRtlQueryWnfStateData(&rtl_stamp, stereo_state, wnf_capture_cb, &rctx0, NULL)
          == NT_STATUS_SUCCESS);
    CHECK(rtl_stamp == stamp7);
    CHECK(rctx0.calls == 1u && rctx0.seen_name == stereo_state && rctx0.seen_stamp == stamp7);
    CHECK(rctx0.seen_type_id == NULL && rctx0.seen_ctx == (void *)&rctx0);
    CHECK(rctx0.had_nonnull_buf && rctx0.seen_len == (UINT32)sizeof(UINT32) && rctx0.seen_val == 0u);

    // 6c. Reentrant set + NtQuery read + nested RtlQuery read inside RtlQueryWnfStateData callback.
    WnfReentrantCtx reent;
    memset(&reent, 0, sizeof(reent));
    reent.set_fn = pNtGdiDdDDISetStereoEnabled;
    reent.nt_query_fn = pNtQueryWnfStateData;
    reent.rtl_query_fn = pRtlQueryWnfStateData;
    reent.unknown_name = unknown_states[1];
    reent.outer_ret_status = NT_STATUS_ACCESS_DENIED;
    reent.outer_val_before = 0xDEADBEEFu;
    reent.outer_val_after = 0xDEADBEEFu;

    UINT32 outer_stamp = 0x12344321u;
    LONG outer_st = pRtlQueryWnfStateData(
        &outer_stamp, stereo_state, wnf_reentrant_cb, &reent, NULL);
    CHECK(outer_st == NT_STATUS_ACCESS_DENIED);
    CHECK(outer_stamp == stamp7);
    CHECK(reent.outer_calls == 1u && reent.outer_name == stereo_state &&
          reent.outer_stamp == stamp7 && reent.outer_type_id == NULL &&
          reent.outer_ctx == (void *)&reent && reent.outer_had_nonnull_buf &&
          reent.outer_len == (UINT32)sizeof(UINT32));
    CHECK(reent.outer_val_before == 0u && reent.outer_val_after == 0u);
    CHECK(reent.set_st == NT_STATUS_SUCCESS);
    CHECK(reent.nt_st == NT_STATUS_SUCCESS && reent.nt_size == (UINT32)sizeof(UINT32) &&
          reent.nt_val == 1u && reent.nt_stamp != 0u && reent.nt_stamp != stamp7);
    CHECK(reent.inner_rtl_st == (LONG)0x00000105L && reent.inner_rtl_stamp == reent.nt_stamp);
    CHECK(reent.inner_ctx.calls == 1u && reent.inner_ctx.seen_name == stereo_state &&
          reent.inner_ctx.seen_stamp == reent.nt_stamp && reent.inner_ctx.seen_type_id == NULL &&
          reent.inner_ctx.seen_ctx == (void *)&reent.inner_ctx &&
          reent.inner_ctx.had_nonnull_buf &&
          reent.inner_ctx.seen_len == (UINT32)sizeof(UINT32) &&
          reent.inner_ctx.seen_val == 1u);
    CHECK(reent.inner_unk_st == NT_STATUS_OBJECT_NAME_NOT_FOUND &&
          reent.inner_unk_stamp == 0x77665544u && reent.inner_unk_ctx.calls == 0u);

    // Final read confirms post-reentrancy live stereo state matches the reentrant set.
    UINT32 stamp8 = 0u;
    val = 0xDEADBEEFu;
    size = (UINT32)sizeof(val);
    CHECK(pNtQueryWnfStateData(&stereo_state, NULL, NULL, &stamp8, &val, &size)
          == NT_STATUS_SUCCESS);
    CHECK(size == (UINT32)sizeof(UINT32) && val == 1u && stamp8 == reent.nt_stamp);
    CHECK(GetLastError() == 0x68206666u);

    CHECK(VirtualFree(pages, 0, MEM_RELEASE) != FALSE);

    puts("PASS zero_stereo682");
    return 0;
}
