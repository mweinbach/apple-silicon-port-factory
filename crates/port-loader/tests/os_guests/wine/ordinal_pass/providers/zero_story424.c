// Verified Win64 dynamic guest test for dwmapi.dll transition request ordinals
// (#138, #140, #145, #148) wired to live animation clocks (#150-#155):
// - #138 (ordinal-only): HRESULT (WINAPI *)(INT32 id) -> #148(id, NULL, NULL)
// - #140 (ordinal-only): HRESULT (WINAPI *)(INT32 id) async EndTransition
// - #145 (ordinal-only): HRESULT (WINAPI *)(INT32 id, const BYTE *inGuid) -> #148(id, inGuid, NULL)
// - #148 (ordinal-only): HRESULT (WINAPI *)(INT32 id, const BYTE *inGuid, BYTE *outClockGuid) sync StartTransition
//
// Retail Win64 ABI evidence (static PE + PDB inspection):
// - dwmapi.dll (10.0.26100):
//   - #138 (RVA 0xba00): ordinal-only, zeroes r8d/edx and tail-jumps to #148 (0xc070).
//   - #145 (RVA 0xbed0): ordinal-only, zeroes r8d and tail-jumps to #148 (0xc070).
//   - #148 (RVA 0xc070): ordinal-only, sends synchronous 0x30-byte ALPC 0x40000049
//     (id, optional 16-byte inGuid or GUID_NULL, 16-byte outClockGuid, QPC); copies
//     outClockGuid to caller only when non-NULL and server HRESULT >= 0.
//   - #140 (RVA 0xb8b0): ordinal-only, sends asynchronous 8-byte ALPC 0x4000004a
//     (id) via 0x66bc; returns S_OK when composition is enabled regardless of
//     server-side lookup result.
// - uDWM.dll (10.0.26100.1000 + uDWM.pdb):
//   - CWindowList::StartTransition (0x3fc6c): treats GUID_NULL inGuid as NULL and
//     calls CAnimationScheduler::OnBeginTransitionRequest (0x3fd58) ->
//     OnBeginTransitionRequestFromStoryboard (0x3e69c).
//   - OnBeginTransitionRequestFromStoryboard (0x3e69c): recycles abandoned
//     storyboards, reuses an existing state==0 storyboard matching (id, inGuid)
//     before checking the >10 active storyboard cap (count > 10 -> E_INVALIDARG,
//     allowing 11 concurrent storyboards), creates via CStoryboardFactory::Create
//     (0x856e4; unknown IDs and parent-required IDs 58/59 -> E_INVALIDARG),
//     checks IsEnabled (vtable +0x18; id 93 CTabSwitch uses 0x742f0 -> always
//     true; other IDs check CStoryboard::IsEnabled 0x21530), checks
//     _ShouldContinueStoryboardSetup (0x8e790; CTabSwitch IsIndependent +0x40 is
//     always true), then calls _OnBeginAnimationClock (0x5b724).
//   - _OnBeginAnimationClock (0x5b724) -> _LookupAnimationClockIdFromStoryboard
//     (0x5b864) scans 13-entry 40-byte table at 0x114b70 (entry [10]: id 93,
//     in_guid=GUID_NULL wildcard -> clock {b1c55df6-e911-4a5d-8bbf-20dea9fe7dc0};
//     entry [0]: id 15 + {2581008e-3798-479c-94ef-df3d9d4b551d} ->
//     {4a526a04-6fa2-4143-9d1d-f6d20ea39826}; entry [11]: id 110 wildcard ->
//     {1777187c-eea3-4d68-a53a-b54cf97a593b}; non-matching -> CoCreateGuid),
//     creates clock (GetTimeout 200 ms; tolerates already-exists) and begins
//     clock (tolerates ERROR_INVALID_STATE when already Started).
//   - CWindowList::EndTransition (0x7db0c): ignores id == -1, else calls
//     CAnimationScheduler::OnEndTransitionRequest (0x7dba4) ->
//     OnEndTransitionRequestFromStoryboard (0x7dc0c), which walks backwards for
//     state==0, matching id, parent==NULL, calls OnEndTransitionRequest
//     (CTabSwitch enumerates targets 2/3; none exist in this guest) and
//     _OnEndAnimationClock (0x7dd68) -> CAnimationClock::End (0x5c920).
//   - When final begin_count reaches 0 via #140 or #152, or on explicit #154
//     Start (which=0), with pending storyboards and no enumerated components,
//     uDWM!ScheduleStartAnimation (0x412a8) -> Abandon (0x4147c) synchronously
//     cancels the clock (state 5): #153 Cancel=1 returns S_OK with QPC in range,
//     #153 Start=0 returns ERROR_INVALID_STATE without touching output, #154
//     Cancel=1 again returns ERROR_INVALID_STATE, #150 or next Begin resets,
//     and #155 DComp triggers / token identities are preserved through
//     cancellation and fresh on reset. Standalone #150-#154 without pending
//     transitions remain unchanged.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE 0x4000u

#define ERROR_NOT_FOUND_HR     ((HRESULT)0x80070490L)
#define ERROR_INVALID_STATE_HR ((HRESULT)0x8007139FL)
#define HR_E_ACCESSDENIED      ((HRESULT)0x80070005L)
#define STATUS_SUCCESS_VAL     ((LONG)0x00000000L)

#define CMD_OPEN_SHARED_RESOURCE     3u
#define CMD_RELEASE_RESOURCE         4u
#define CMD_OPEN_SHARED_HANDLE       9u
#define MIL_TYPE_LEGACY_ANIM_TRIGGER 0x5Cu

#ifndef S_OK
#define S_OK ((HRESULT)0)
#endif
#ifndef E_INVALIDARG
#define E_INVALIDARG ((HRESULT)0x80070057L)
#endif
#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif

typedef HRESULT (WINAPI *PFN_DwmIsCompositionEnabled)(BOOL *);
typedef HRESULT (WINAPI *PFN_DwmpBeginTransition138)(INT32);
typedef HRESULT (WINAPI *PFN_DwmpEndTransition140)(INT32);
typedef HRESULT (WINAPI *PFN_DwmpBeginTransition145)(INT32, const BYTE *);
typedef HRESULT (WINAPI *PFN_DwmpBeginTransition148)(INT32, const BYTE *, BYTE *);

typedef HRESULT (WINAPI *PFN_DwmpCreateAnimationClock)(const BYTE *, DWORD);
typedef HRESULT (WINAPI *PFN_DwmpBeginAnimationClock)(const BYTE *, DWORD);
typedef HRESULT (WINAPI *PFN_DwmpEndAnimationClock)(const BYTE *);
typedef HRESULT (WINAPI *PFN_DwmpGetAnimationClockTime)(const BYTE *, UINT32, INT64 *);
typedef HRESULT (WINAPI *PFN_DwmpSetAnimationClockTime)(const BYTE *, UINT32, const INT64 *);
typedef HRESULT (WINAPI *PFN_DwmpGetAnimationClockToken)(const BYTE *, HANDLE *);

typedef HRESULT (WINAPI *PFN_DCompositionCreateDevice2)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *PFN_QI)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *PFN_Release)(void *);
typedef HRESULT (WINAPI *PFN_CreateAnim)(void *, void **);
typedef HRESULT (WINAPI *PFN_OpenSharedResource)(void *, HANDLE, const GUID *, void **);
typedef HRESULT (WINAPI *PFN_AnimSetBeginTime)(void *, LONGLONG);
typedef HRESULT (WINAPI *PFN_AnimSetTrigger)(void *, void *);

typedef LONG (WINAPI *PFN_NtDCompositionCreateChannel)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *PFN_NtDCompositionDestroyChannel)(HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionProcessChannelBatchBuffer)(ULONG, ULONG, ULONG *, BYTE *);
typedef BOOL (WINAPI *PFN_CompareObjectHandles)(HANDLE, HANDLE);

static const GUID IID_IDCompositionDesktopDevicePartner_v =
    {0xd14b6158, 0xc3fa, 0x4bce, {0x9c, 0x1f, 0xb6, 0x1d, 0x86, 0x65, 0xea, 0xb0}};
static const GUID IID_IDCompositionAnimationTrigger_v =
    {0x64217f82, 0xb1ca, 0x430c, {0x8a, 0x88, 0x6c, 0xed, 0xec, 0x74, 0xc8, 0x60}};
static const GUID IID_IDCompositionAnimationInternal_v =
    {0xcadfc221, 0x2187, 0x4f55, {0xb2, 0x89, 0x01, 0x54, 0x48, 0x17, 0xb1, 0x58}};

// uDWM.dll 26100.1000 table 0x114b70 entry [10]:
// id=93 (CTabSwitch), in_guid=GUID_NULL (wildcard),
// clock_guid={b1c55df6-e911-4a5d-8bbf-20dea9fe7dc0}, target_id=1.
static const BYTE CLOCK_GUID_93[16] = {
    0xf6, 0x5d, 0xc5, 0xb1, 0x11, 0xe9, 0x5d, 0x4a,
    0x8b, 0xbf, 0x20, 0xde, 0xa9, 0xfe, 0x7d, 0xc0
};

// uDWM.dll 26100.1000 table 0x114b70 entry [0]:
// id=15 (CSlideInLong), in_guid={2581008e-3798-479c-94ef-df3d9d4b551d},
// clock_guid={4a526a04-6fa2-4143-9d1d-f6d20ea39826}, target_id=1.
static const BYTE IN_GUID_15[16] = {
    0x8e, 0x00, 0x81, 0x25, 0x98, 0x37, 0x9c, 0x47,
    0x94, 0xef, 0xdf, 0x3d, 0x9d, 0x4b, 0x55, 0x1d
};
static const BYTE CLOCK_GUID_15[16] = {
    0x04, 0x6a, 0x52, 0x4a, 0xa2, 0x6f, 0x43, 0x41,
    0x9d, 0x1d, 0xf6, 0xd2, 0x0e, 0xa3, 0x98, 0x26
};

// uDWM.dll 26100.1000 table 0x114b70 entry [11]:
// id=110 (CSlideInAppBar), in_guid=GUID_NULL (wildcard),
// clock_guid={1777187c-eea3-4d68-a53a-b54cf97a593b}, target_id=1.
static const BYTE CLOCK_GUID_110[16] = {
    0x7c, 0x18, 0x77, 0x17, 0xa3, 0xee, 0x68, 0x4d,
    0xa5, 0x3a, 0xb5, 0x4c, 0xf9, 0x7a, 0x59, 0x3b
};

// Independent non-transition clock GUID for standalone #150-#154 verification.
static const BYTE STANDALONE_CLOCK_GUID[16] = {
    0x24, 0x04, 0x42, 0x53, 0x74, 0x6f, 0x72, 0x79,
    0x91, 0xa2, 0xb3, 0xc4, 0xd5, 0xe6, 0xf7, 0x01
};

static int is_null_guid(const BYTE g[16]) {
    for (size_t i = 0; i < 16u; ++i) {
        if (g[i] != 0u) return 0;
    }
    return 1;
}

static void *vtbl_slot(void *obj, size_t slot) {
    void **vtbl = *(void ***)obj;
    return vtbl[slot];
}

static void wr_u32(uint8_t *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static HANDLE rd_handle(const uint8_t *p) {
    uintptr_t v = 0;
    memcpy(&v, p, sizeof(v));
    return (HANDLE)v;
}

static LONG run_batch(
    PFN_NtDCompositionProcessChannelBatchBuffer pBatch,
    ULONG ch_id,
    void *map,
    const uint32_t *words,
    size_t count
) {
    uint8_t *dst = (uint8_t *)map;
    for (size_t i = 0; i < count; ++i) {
        wr_u32(dst + i * 4u, words[i]);
    }
    ULONG proc = 0u;
    BYTE del = 0u;
    return pBatch(ch_id, (ULONG)(count * 4u), &proc, &del);
}

// Bridges a #155 clock token handle into a shared-resource handle backed by the
// exact same underlying CAnimationTrigger state so CompareObjectHandles can
// verify trigger identity preservation vs. fresh allocation on reset.
static HANDLE bridge_clock_token(
    PFN_NtDCompositionProcessChannelBatchBuffer pBatch,
    ULONG ch_id,
    void *map,
    uint32_t slot_id,
    HANDLE tok
) {
    uint32_t lo = (uint32_t)(uintptr_t)tok;
    uint32_t hi = (uint32_t)((uintptr_t)tok >> 32);
    const uint32_t w_open[] = {
        CMD_OPEN_SHARED_RESOURCE, slot_id, lo, hi, MIL_TYPE_LEGACY_ANIM_TRIGGER, 0u,
        CMD_OPEN_SHARED_HANDLE, slot_id, 0u, 0u
    };
    if (run_batch(pBatch, ch_id, map, w_open, 10u) != STATUS_SUCCESS_VAL) {
        return NULL;
    }
    HANDLE bridged = rd_handle((const uint8_t *)map + 8u * 4u);
    const uint32_t w_rel[] = { CMD_RELEASE_RESOURCE, slot_id };
    if (run_batch(pBatch, ch_id, map, w_rel, 2u) != STATUS_SUCCESS_VAL) {
        if (bridged != NULL) {
            CloseHandle(bridged);
        }
        return NULL;
    }
    return bridged;
}

// Opens a #155 clock token through IDCompositionDesktopDevicePartner and binds
// the resulting CAnimationTrigger to an IDCompositionAnimationInternal instance.
static int verify_dcomp_trigger_token(void *dev, HANDLE tok) {
    PFN_CreateAnim pCreateAnim = (PFN_CreateAnim)vtbl_slot(dev, 23);
    PFN_OpenSharedResource pOpenShared = (PFN_OpenSharedResource)vtbl_slot(dev, 29);

    void *trig = NULL;
    if (pOpenShared(dev, tok, &IID_IDCompositionAnimationTrigger_v, &trig) != S_OK
        || trig == NULL) {
        return 0;
    }

    void *anim = NULL;
    void *anim_int = NULL;
    int ok = 0;
    if (pCreateAnim(dev, &anim) == S_OK && anim != NULL) {
        PFN_QI pAnimQI = (PFN_QI)vtbl_slot(anim, 0);
        if (pAnimQI(anim, &IID_IDCompositionAnimationInternal_v, &anim_int) == S_OK
            && anim_int != NULL) {
            PFN_AnimSetBeginTime pSetBegin = (PFN_AnimSetBeginTime)vtbl_slot(anim, 4);
            PFN_AnimSetTrigger pSetTrig = (PFN_AnimSetTrigger)vtbl_slot(anim_int, 9);
            if (pSetTrig(anim_int, trig) == S_OK
                && pSetTrig(anim_int, trig) == HR_E_ACCESSDENIED
                && pSetBegin(anim, 1LL) == HR_E_ACCESSDENIED) {
                ok = 1;
            }
            ((PFN_Release)vtbl_slot(anim_int, 2))(anim_int);
        }
        ((PFN_Release)vtbl_slot(anim, 2))(anim);
    }
    ((PFN_Release)vtbl_slot(trig, 2))(trig);
    return ok;
}

typedef struct {
    PFN_DwmpBeginTransition148 pBegin148;
    PFN_DwmpEndTransition140 pEnd140;
    HANDLE start_event;
    int failed;
} TransitionRaceCtx;

static DWORD WINAPI transition_race_worker(LPVOID param) {
    TransitionRaceCtx *ctx = (TransitionRaceCtx *)param;
    if (WaitForSingleObject(ctx->start_event, 5000u) != WAIT_OBJECT_0) {
        ctx->failed = 1;
        return 1;
    }
    for (int i = 0; i < 16; ++i) {
        BYTE out[16];
        memset(out, 0x55, sizeof(out));
        if (ctx->pBegin148(93, NULL, out) != S_OK) {
            ctx->failed = 2;
            return 1;
        }
        if (memcmp(out, CLOCK_GUID_93, 16u) != 0) {
            ctx->failed = 3;
            return 1;
        }
        if (ctx->pEnd140(93) != S_OK) {
            ctx->failed = 4;
            return 1;
        }
    }
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE kb = LoadLibraryW(L"kernelbase.dll");
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll");
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    CHECK(k32 != NULL && kb != NULL && dwm != NULL && dcomp != NULL && w32u != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(kb) && is_port_builtin(dwm)
          && is_port_builtin(dcomp) && is_port_builtin(w32u));

    PFN_DwmIsCompositionEnabled pIsComp =
        (PFN_DwmIsCompositionEnabled)(void *)GetProcAddress(dwm, "DwmIsCompositionEnabled");
    CHECK(pIsComp != NULL);
    BOOL comp_on = FALSE;
    CHECK(pIsComp(&comp_on) == S_OK && comp_on != FALSE);

    // =========================================================================
    // 1. Ordinal-only export visibility for #138, #140, #145, #148 and #150-#155
    //    plus DComp / win32u / kernelbase helpers for #155 trigger verification
    // =========================================================================
    PFN_DwmpBeginTransition138 pBegin138 =
        (PFN_DwmpBeginTransition138)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(138));
    PFN_DwmpEndTransition140 pEnd140 =
        (PFN_DwmpEndTransition140)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(140));
    PFN_DwmpBeginTransition145 pBegin145 =
        (PFN_DwmpBeginTransition145)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(145));
    PFN_DwmpBeginTransition148 pBegin148 =
        (PFN_DwmpBeginTransition148)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(148));
    CHECK(pBegin138 != NULL && pEnd140 != NULL && pBegin145 != NULL && pBegin148 != NULL);

    CHECK(GetProcAddress(dwm, "DwmpBeginTransitionRequest") == NULL);
    CHECK(GetProcAddress(dwm, "DwmpEndTransitionRequest") == NULL);
    CHECK(GetProcAddress(dwm, "DwmpBeginTransitionRequestWithId") == NULL);
    CHECK(GetProcAddress(dwm, "DwmBeginTransitionRequest") == NULL);
    CHECK(GetProcAddress(dwm, "DwmEndTransitionRequest") == NULL);
    CHECK(GetProcAddress(dwm, "#138") == NULL);
    CHECK(GetProcAddress(dwm, "#140") == NULL);
    CHECK(GetProcAddress(dwm, "#145") == NULL);
    CHECK(GetProcAddress(dwm, "#148") == NULL);

    PFN_DwmpCreateAnimationClock pCreateClock =
        (PFN_DwmpCreateAnimationClock)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(150));
    PFN_DwmpBeginAnimationClock pBeginClock =
        (PFN_DwmpBeginAnimationClock)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(151));
    PFN_DwmpEndAnimationClock pEndClock =
        (PFN_DwmpEndAnimationClock)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(152));
    PFN_DwmpGetAnimationClockTime pGetClockTime =
        (PFN_DwmpGetAnimationClockTime)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(153));
    PFN_DwmpSetAnimationClockTime pSetClockTime =
        (PFN_DwmpSetAnimationClockTime)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(154));
    PFN_DwmpGetAnimationClockToken pGetClockToken =
        (PFN_DwmpGetAnimationClockToken)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(155));
    CHECK(pCreateClock && pBeginClock && pEndClock && pGetClockTime
          && pSetClockTime && pGetClockToken);

    PFN_DCompositionCreateDevice2 pDCompCreateDevice2 =
        (PFN_DCompositionCreateDevice2)(void *)GetProcAddress(dcomp, "DCompositionCreateDevice2");
    PFN_NtDCompositionCreateChannel pNtCreateChannel =
        (PFN_NtDCompositionCreateChannel)(void *)GetProcAddress(w32u, "NtDCompositionCreateChannel");
    PFN_NtDCompositionDestroyChannel pNtDestroyChannel =
        (PFN_NtDCompositionDestroyChannel)(void *)GetProcAddress(w32u, "NtDCompositionDestroyChannel");
    PFN_NtDCompositionProcessChannelBatchBuffer pNtProcessBatch =
        (PFN_NtDCompositionProcessChannelBatchBuffer)(void *)GetProcAddress(
            w32u, "NtDCompositionProcessChannelBatchBuffer");
    PFN_CompareObjectHandles pCompareObjectHandles =
        (PFN_CompareObjectHandles)(void *)GetProcAddress(kb, "CompareObjectHandles");
    CHECK(pDCompCreateDevice2 && pNtCreateChannel && pNtDestroyChannel
          && pNtProcessBatch && pCompareObjectHandles);

    void *dcomp_dev = NULL;
    CHECK(pDCompCreateDevice2(NULL, &IID_IDCompositionDesktopDevicePartner_v, &dcomp_dev) == S_OK
          && dcomp_dev != NULL);

    HANDLE ch_h = NULL;
    SIZE_T ch_sz = 0x4000u;
    void *ch_map = NULL;
    CHECK(pNtCreateChannel(&ch_h, &ch_sz, &ch_map) == STATUS_SUCCESS_VAL);
    CHECK(ch_h != NULL && ch_map != NULL && ch_sz >= 64u);
    ULONG ch_id = (ULONG)(uintptr_t)ch_h;

    // Guard-page and read-only memory fixtures (16 KiB ARM64 page stride).
    BYTE *guard_pair = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    BYTE *ro_page = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    const BYTE ro_in_guid[16] = {
        0x42, 0x40, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66,
        0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee
    };
    memcpy(ro_page, ro_in_guid, sizeof(ro_in_guid));
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // Odd-aligned input/output scratch buffers with guard sentinel bytes.
    BYTE guid_out_buf[20];
    BYTE *odd_out_guid = guid_out_buf + 1;

    BYTE guid_in_buf[20];
    memset(guid_in_buf, 0x6du, sizeof(guid_in_buf));
    const BYTE custom_in_guid[16] = {
        0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80,
        0x90, 0xa0, 0xb0, 0xc0, 0xd0, 0xe0, 0xf0, 0x24
    };
    memcpy(guid_in_buf + 1, custom_in_guid, 16u);
    const BYTE *odd_in_guid = guid_in_buf + 1;

    BYTE null_guid[16];
    memset(null_guid, 0, sizeof(null_guid));

    BYTE time_buf[12];
    memset(time_buf, 0x4eu, sizeof(time_buf));
    const INT64 sentinel_t = (INT64)0x1122334455667788LL;
    memcpy(time_buf + 1, &sentinel_t, sizeof(sentinel_t));
    BYTE time_snap[sizeof(time_buf)];
    memcpy(time_snap, time_buf, sizeof(time_buf));
    INT64 *odd_time = (INT64 *)(void *)(time_buf + 1);

    const DWORD sentinel_err = 0x04240148u;

    // =========================================================================
    // 2. Pre-begin baseline, async #140 non-creation, invalid/parent-only IDs,
    //    and guard-page / read-only pointer validation
    // =========================================================================
    {
        SetLastError(sentinel_err);

        // Clock 93 does not exist before any transition begins.
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_NOT_FOUND_HR);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_NOT_FOUND_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);

        // #140 sends async ALPC 0x4000004a: returns S_OK even for -1, invalid,
        // or unbegun storyboard IDs, and must not create any animation clock.
        CHECK(pEnd140(-1) == S_OK);
        CHECK(pEnd140(0) == S_OK);
        CHECK(pEnd140(9999) == S_OK);
        CHECK(pEnd140(93) == S_OK);
        CHECK(GetLastError() == sentinel_err);
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_NOT_FOUND_HR);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_NOT_FOUND_HR);

        // Unknown storyboard IDs and parent-required IDs (58 CAppLaunch,
        // 59 CAppSwitch) fail synchronously with E_INVALIDARG and preserve outGuid.
        const INT32 bad_ids[] = { -1, 0, 1, 2, 6, 58, 59, 94, 999, 0x7fffffff };
        for (size_t i = 0; i < sizeof(bad_ids) / sizeof(bad_ids[0]); ++i) {
            memset(guid_out_buf, 0xa5u, sizeof(guid_out_buf));
            BYTE out_snap[sizeof(guid_out_buf)];
            memcpy(out_snap, guid_out_buf, sizeof(guid_out_buf));

            CHECK(pBegin148(bad_ids[i], NULL, odd_out_guid) == E_INVALIDARG);
            CHECK(memcmp(guid_out_buf, out_snap, sizeof(guid_out_buf)) == 0);
            CHECK(pBegin148(bad_ids[i], odd_in_guid, odd_out_guid) == E_INVALIDARG);
            CHECK(memcmp(guid_out_buf, out_snap, sizeof(guid_out_buf)) == 0);
            CHECK(pBegin138(bad_ids[i]) == E_INVALIDARG);
            CHECK(pBegin145(bad_ids[i], NULL) == E_INVALIDARG);
            CHECK(pBegin145(bad_ids[i], odd_in_guid) == E_INVALIDARG);
        }
        CHECK(GetLastError() == sentinel_err);

        // Guard-page and read-only pointer validation on #148 and #145.
        memset(guid_out_buf, 0x7cu, sizeof(guid_out_buf));
        BYTE out_snap[sizeof(guid_out_buf)];
        memcpy(out_snap, guid_out_buf, sizeof(guid_out_buf));

        CHECK(pBegin148(93, (const BYTE *)(uintptr_t)0x100u, odd_out_guid) == E_INVALIDARG);
        CHECK(pBegin148(93, guard_pair + PAGE_STRIDE, odd_out_guid) == E_INVALIDARG);
        CHECK(pBegin148(93, guard_pair + PAGE_STRIDE - 8u, odd_out_guid) == E_INVALIDARG);
        CHECK(pBegin145(93, (const BYTE *)(uintptr_t)0x100u) == E_INVALIDARG);
        CHECK(pBegin145(93, guard_pair + PAGE_STRIDE - 8u) == E_INVALIDARG);
        CHECK(memcmp(guid_out_buf, out_snap, sizeof(guid_out_buf)) == 0);

        CHECK(pBegin148(93, NULL, (BYTE *)(uintptr_t)0x100u) == E_INVALIDARG);
        CHECK(pBegin148(93, NULL, guard_pair + PAGE_STRIDE) == E_INVALIDARG);
        CHECK(pBegin148(93, NULL, guard_pair + PAGE_STRIDE - 8u) == E_INVALIDARG);
        CHECK(pBegin148(93, NULL, ro_page) == E_INVALIDARG);
        CHECK(GetLastError() == sentinel_err);

        // Rejected pointer calls must not have created clock 93.
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_NOT_FOUND_HR);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_NOT_FOUND_HR);
    }

    // =========================================================================
    // 3. Storyboard 93 (CTabSwitch): no-target abandonment -> Cancelled (state 5),
    //    #155 DComp triggers & token identity preserved through cancellation and
    //    fresh on #150 / next-Begin reset, plus unchanged standalone #150-#154
    // =========================================================================
    {
        memset(guid_out_buf, 0x3bu, sizeof(guid_out_buf));
        SetLastError(sentinel_err);

        CHECK(pBegin148(93, NULL, odd_out_guid) == S_OK);
        CHECK(GetLastError() == sentinel_err);
        CHECK(memcmp(odd_out_guid, CLOCK_GUID_93, 16u) == 0);
        CHECK(guid_out_buf[0] == 0x3bu && guid_out_buf[17] == 0x3bu);

        // Clock 93 now exists in Initialized state (begin_count == 1).
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);

        // #155 while Initialized: real DComp trigger + bridged identity handle.
        HANDLE tok_init = NULL;
        CHECK(pGetClockToken(CLOCK_GUID_93, &tok_init) == S_OK && tok_init != NULL);
        CHECK(GetLastError() == sentinel_err);
        CHECK(verify_dcomp_trigger_token(dcomp_dev, tok_init));
        HANDLE id_init = bridge_clock_token(pNtProcessBatch, ch_id, ch_map, 1u, tok_init);
        CHECK(id_init != NULL);

        // #140(93) enumerates targets 2/3 (none here) -> ScheduleStartAnimation
        // 0x412a8 -> Abandon 0x4147c synchronously CANCELS clock 93 (state 5).
        LARGE_INTEGER qpc_before, qpc_after;
        SetLastError(sentinel_err);
        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEnd140(93) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        CHECK(GetLastError() == sentinel_err);

        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);

        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        INT64 t_cancel = 0;
        memcpy(&t_cancel, odd_time, sizeof(t_cancel));
        CHECK(t_cancel >= qpc_before.QuadPart && t_cancel <= qpc_after.QuadPart);
        CHECK(time_buf[0] == 0x4eu && time_buf[9] == 0x4eu);

        // Already Cancelled (state 5): #154 Cancel/Start and #151 reject.
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);
        CHECK(pSetClockTime(CLOCK_GUID_93, 0u, NULL) == ERROR_INVALID_STATE_HR);
        CHECK(pBeginClock(CLOCK_GUID_93, 200u) == ERROR_INVALID_STATE_HR);

        // #155 DComp trigger and token identity preserved through cancellation.
        HANDLE tok_cancel = NULL;
        CHECK(pGetClockToken(CLOCK_GUID_93, &tok_cancel) == S_OK
              && tok_cancel != NULL && tok_cancel != tok_init);
        CHECK(verify_dcomp_trigger_token(dcomp_dev, tok_init));
        CHECK(verify_dcomp_trigger_token(dcomp_dev, tok_cancel));
        HANDLE id_cancel = bridge_clock_token(pNtProcessBatch, ch_id, ch_map, 1u, tok_cancel);
        CHECK(id_cancel != NULL);
        CHECK(pCompareObjectHandles(id_init, id_cancel) == TRUE);

        // #150 resets Cancelled clock 93 -> Initialized with a fresh trigger identity.
        SetLastError(sentinel_err);
        CHECK(pCreateClock(CLOCK_GUID_93, 500u) == S_OK);
        CHECK(GetLastError() == sentinel_err);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);

        HANDLE tok_reset150 = NULL;
        CHECK(pGetClockToken(CLOCK_GUID_93, &tok_reset150) == S_OK && tok_reset150 != NULL);
        CHECK(verify_dcomp_trigger_token(dcomp_dev, tok_reset150));
        CHECK(verify_dcomp_trigger_token(dcomp_dev, tok_init));
        HANDLE id_reset150 = bridge_clock_token(pNtProcessBatch, ch_id, ch_map, 1u, tok_reset150);
        CHECK(id_reset150 != NULL);
        CHECK(pCompareObjectHandles(id_init, id_reset150) == FALSE);
        CHECK(pCompareObjectHandles(id_cancel, id_reset150) == FALSE);

        // Standalone #150-#154 on CLOCK_GUID_93 with NO pending transition is
        // unchanged: #151 + #152 transitions cleanly to Started (state 2).
        SetLastError(sentinel_err);
        CHECK(pBeginClock(CLOCK_GUID_93, 200u) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEndClock(CLOCK_GUID_93) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        CHECK(GetLastError() == sentinel_err);

        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == S_OK);
        INT64 t_standalone = 0;
        memcpy(&t_standalone, odd_time, sizeof(t_standalone));
        CHECK(t_standalone >= qpc_before.QuadPart && t_standalone <= qpc_after.QuadPart);
        CHECK(time_buf[0] == 0x4eu && time_buf[9] == 0x4eu);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);

        // Re-beginning storyboard 93 while clock 93 is already Started succeeds
        // (uDWM _OnBeginAnimationClock 0x5b823/0x5b833 tolerates already-exists
        // and ERROR_INVALID_STATE) and preserves the live Started timestamp.
        memset(guid_out_buf, 0x2du, sizeof(guid_out_buf));
        CHECK(pBegin148(93, NULL, odd_out_guid) == S_OK);
        CHECK(memcmp(odd_out_guid, CLOCK_GUID_93, 16u) == 0);
        CHECK(guid_out_buf[0] == 0x2du && guid_out_buf[17] == 0x2du);
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == S_OK);
        INT64 t_same = 0;
        memcpy(&t_same, odd_time, sizeof(t_same));
        CHECK(t_same == t_standalone);
        CHECK(pEnd140(93) == S_OK);
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == S_OK);
        memcpy(&t_same, odd_time, sizeof(t_same));
        CHECK(t_same == t_standalone);

        // Explicit #154 Cancel on standalone Started clock succeeds, preserves
        // trigger identity, and rejects a second #154 Cancel.
        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        memcpy(&t_cancel, odd_time, sizeof(t_cancel));
        CHECK(t_cancel >= qpc_before.QuadPart && t_cancel <= qpc_after.QuadPart);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);

        HANDLE tok_standalone_cancel = NULL;
        CHECK(pGetClockToken(CLOCK_GUID_93, &tok_standalone_cancel) == S_OK
              && tok_standalone_cancel != NULL);
        HANDLE id_standalone_cancel =
            bridge_clock_token(pNtProcessBatch, ch_id, ch_map, 1u, tok_standalone_cancel);
        CHECK(id_standalone_cancel != NULL);
        CHECK(pCompareObjectHandles(id_reset150, id_standalone_cancel) == TRUE);

        // Standalone #150 + explicit #154 Start (no pending transition) -> Started.
        CHECK(pCreateClock(CLOCK_GUID_93, 500u) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pSetClockTime(CLOCK_GUID_93, 0u, NULL) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == S_OK);
        memcpy(&t_standalone, odd_time, sizeof(t_standalone));
        CHECK(t_standalone >= qpc_before.QuadPart && t_standalone <= qpc_after.QuadPart);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == S_OK);

        // Next Begin (#148) resets Cancelled clock 93 -> fresh trigger identity,
        // which is then preserved through the subsequent #140 abandonment.
        HANDLE tok_pre_begin = NULL;
        CHECK(pGetClockToken(CLOCK_GUID_93, &tok_pre_begin) == S_OK && tok_pre_begin != NULL);
        HANDLE id_pre_begin =
            bridge_clock_token(pNtProcessBatch, ch_id, ch_map, 1u, tok_pre_begin);
        CHECK(id_pre_begin != NULL);

        CHECK(pBegin148(93, NULL, odd_out_guid) == S_OK);
        CHECK(memcmp(odd_out_guid, CLOCK_GUID_93, 16u) == 0);
        HANDLE tok_reset_begin = NULL;
        CHECK(pGetClockToken(CLOCK_GUID_93, &tok_reset_begin) == S_OK && tok_reset_begin != NULL);
        CHECK(verify_dcomp_trigger_token(dcomp_dev, tok_reset_begin));
        HANDLE id_reset_begin =
            bridge_clock_token(pNtProcessBatch, ch_id, ch_map, 1u, tok_reset_begin);
        CHECK(id_reset_begin != NULL);
        CHECK(pCompareObjectHandles(id_pre_begin, id_reset_begin) == FALSE);

        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEnd140(93) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        memcpy(&t_cancel, odd_time, sizeof(t_cancel));
        CHECK(t_cancel >= qpc_before.QuadPart && t_cancel <= qpc_after.QuadPart);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);

        HANDLE tok_reset_begin_cancel = NULL;
        CHECK(pGetClockToken(CLOCK_GUID_93, &tok_reset_begin_cancel) == S_OK
              && tok_reset_begin_cancel != NULL);
        HANDLE id_reset_begin_cancel =
            bridge_clock_token(pNtProcessBatch, ch_id, ch_map, 1u, tok_reset_begin_cancel);
        CHECK(id_reset_begin_cancel != NULL);
        CHECK(pCompareObjectHandles(id_reset_begin, id_reset_begin_cancel) == TRUE);

        // Standalone #150-#154 on an independent non-transition GUID unchanged.
        CHECK(pCreateClock(STANDALONE_CLOCK_GUID, 500u) == S_OK);
        CHECK(pBeginClock(STANDALONE_CLOCK_GUID, 200u) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEndClock(STANDALONE_CLOCK_GUID) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        CHECK(pGetClockTime(STANDALONE_CLOCK_GUID, 0u, odd_time) == S_OK);
        memcpy(&t_standalone, odd_time, sizeof(t_standalone));
        CHECK(t_standalone >= qpc_before.QuadPart && t_standalone <= qpc_after.QuadPart);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(STANDALONE_CLOCK_GUID, 1u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pSetClockTime(STANDALONE_CLOCK_GUID, 1u, NULL) == S_OK);
        CHECK(pSetClockTime(STANDALONE_CLOCK_GUID, 1u, NULL) == ERROR_INVALID_STATE_HR);

        CHECK(CloseHandle(id_reset_begin_cancel));
        CHECK(CloseHandle(tok_reset_begin_cancel));
        CHECK(CloseHandle(id_reset_begin));
        CHECK(CloseHandle(tok_reset_begin));
        CHECK(CloseHandle(id_pre_begin));
        CHECK(CloseHandle(tok_pre_begin));
        CHECK(CloseHandle(id_standalone_cancel));
        CHECK(CloseHandle(tok_standalone_cancel));
        CHECK(CloseHandle(id_reset150));
        CHECK(CloseHandle(tok_reset150));
        CHECK(CloseHandle(id_cancel));
        CHECK(CloseHandle(tok_cancel));
        CHECK(CloseHandle(id_init));
        CHECK(CloseHandle(tok_init));
    }

    // =========================================================================
    // 4. #138(93) -> #148(93,NULL,NULL), #145(93,inGuid) -> #148(93,inGuid,NULL),
    //    GUID_NULL equivalence, and read-only inGuid acceptance
    // =========================================================================
    {
        LARGE_INTEGER qpc_before, qpc_after;
        INT64 t_got = 0;

        // 4a. #138(93) resets Cancelled clock 93 -> Initialized, #140(93) abandons/cancels it.
        SetLastError(sentinel_err);
        CHECK(pBegin138(93) == S_OK);
        CHECK(GetLastError() == sentinel_err);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);

        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEnd140(93) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        CHECK(GetLastError() == sentinel_err);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        memcpy(&t_got, odd_time, sizeof(t_got));
        CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
        CHECK(time_buf[0] == 0x4eu && time_buf[9] == 0x4eu);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);

        // 4b. #145(93, odd_in_guid) with non-NULL custom GUID still resolves
        //     CLOCK_GUID_93 (entry [10] has wildcard GUID_NULL) and drives it.
        SetLastError(sentinel_err);
        CHECK(pBegin145(93, odd_in_guid) == S_OK);
        CHECK(GetLastError() == sentinel_err);
        CHECK(guid_in_buf[0] == 0x6du && guid_in_buf[17] == 0x6du);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);

        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEnd140(93) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        CHECK(GetLastError() == sentinel_err);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        memcpy(&t_got, odd_time, sizeof(t_got));
        CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);

        // 4c. #145(93, NULL) succeeds and drives CLOCK_GUID_93.
        CHECK(pBegin145(93, NULL) == S_OK);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEnd140(93) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        memcpy(&t_got, odd_time, sizeof(t_got));
        CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);

        // 4d. #148(93, &GUID_NULL, out): unlike #150 which rejects GUID_NULL,
        //     StartTransition normalizes GUID_NULL to NULL.
        memset(guid_out_buf, 0x19u, sizeof(guid_out_buf));
        CHECK(pBegin148(93, null_guid, odd_out_guid) == S_OK);
        CHECK(memcmp(odd_out_guid, CLOCK_GUID_93, 16u) == 0);
        CHECK(guid_out_buf[0] == 0x19u && guid_out_buf[17] == 0x19u);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEnd140(93) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        memcpy(&t_got, odd_time, sizeof(t_got));
        CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);

        // 4e. Read-only page as inGuid succeeds (inGuid only needs read access).
        memset(guid_out_buf, 0x2au, sizeof(guid_out_buf));
        CHECK(pBegin148(93, ro_page, odd_out_guid) == S_OK);
        CHECK(memcmp(odd_out_guid, CLOCK_GUID_93, 16u) == 0);
        CHECK(guid_out_buf[0] == 0x2au && guid_out_buf[17] == 0x2au);
        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEnd140(93) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        memcpy(&t_got, odd_time, sizeof(t_got));
        CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);
    }

    // =========================================================================
    // 5. Shared clock begin-count refcounting across #148/#140, #150/#151/#152,
    //    and explicit #154 Start while pending (all abandon/cancel at no-target)
    // =========================================================================
    {
        LARGE_INTEGER qpc_before, qpc_after;
        INT64 t_got = 0;

        // 5a. #148(93) + external #151(CLOCK_GUID_93) -> #140(93) leaves clock
        //     Initialized until #152(CLOCK_GUID_93) closes final begin -> Cancelled.
        CHECK(pBegin148(93, NULL, odd_out_guid) == S_OK);
        CHECK(memcmp(odd_out_guid, CLOCK_GUID_93, 16u) == 0);
        CHECK(pBeginClock(CLOCK_GUID_93, 200u) == S_OK);

        HANDLE tok_5a_before = NULL;
        CHECK(pGetClockToken(CLOCK_GUID_93, &tok_5a_before) == S_OK && tok_5a_before != NULL);
        HANDLE id_5a_before =
            bridge_clock_token(pNtProcessBatch, ch_id, ch_map, 1u, tok_5a_before);
        CHECK(id_5a_before != NULL);

        CHECK(pEnd140(93) == S_OK);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);

        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEndClock(CLOCK_GUID_93) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        memcpy(&t_got, odd_time, sizeof(t_got));
        CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);

        HANDLE tok_5a_after = NULL;
        CHECK(pGetClockToken(CLOCK_GUID_93, &tok_5a_after) == S_OK && tok_5a_after != NULL);
        HANDLE id_5a_after =
            bridge_clock_token(pNtProcessBatch, ch_id, ch_map, 1u, tok_5a_after);
        CHECK(id_5a_after != NULL);
        CHECK(pCompareObjectHandles(id_5a_before, id_5a_after) == TRUE);
        CHECK(CloseHandle(id_5a_after));
        CHECK(CloseHandle(tok_5a_after));
        CHECK(CloseHandle(id_5a_before));
        CHECK(CloseHandle(tok_5a_before));

        // 5b. Pre-created #150 + #151 before #148(93): #148 joins the existing
        //     Initialized clock (increments begin_count to 2); #140 leaves it
        //     Initialized; final #152 reaches 0 with pending storyboard -> Cancelled.
        CHECK(pCreateClock(CLOCK_GUID_93, 500u) == S_OK);
        CHECK(pBeginClock(CLOCK_GUID_93, 200u) == S_OK);
        memset(guid_out_buf, 0x81u, sizeof(guid_out_buf));
        CHECK(pBegin148(93, NULL, odd_out_guid) == S_OK);
        CHECK(memcmp(odd_out_guid, CLOCK_GUID_93, 16u) == 0);

        CHECK(pEnd140(93) == S_OK);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);

        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEndClock(CLOCK_GUID_93) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        memcpy(&t_got, odd_time, sizeof(t_got));
        CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);

        // 5c. Nested #148(93, same inGuid) reuses the active storyboard and
        //     increments begin_count; requires two #140(93) calls to abandon/cancel.
        CHECK(pBegin148(93, odd_in_guid, odd_out_guid) == S_OK);
        CHECK(memcmp(odd_out_guid, CLOCK_GUID_93, 16u) == 0);
        CHECK(pBegin148(93, odd_in_guid, odd_out_guid) == S_OK);
        CHECK(memcmp(odd_out_guid, CLOCK_GUID_93, 16u) == 0);

        CHECK(pEnd140(93) == S_OK);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);

        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEnd140(93) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        memcpy(&t_got, odd_time, sizeof(t_got));
        CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);

        // 5d. Explicit #154 Start (which=0) while pending storyboards exist with
        //     no targets synchronously abandons/cancels clock 93 (state 5) and
        //     preserves #155 trigger identity.
        CHECK(pBegin148(93, NULL, odd_out_guid) == S_OK);
        CHECK(pBegin148(93, NULL, odd_out_guid) == S_OK);
        HANDLE tok_5d_before = NULL;
        CHECK(pGetClockToken(CLOCK_GUID_93, &tok_5d_before) == S_OK && tok_5d_before != NULL);
        CHECK(verify_dcomp_trigger_token(dcomp_dev, tok_5d_before));
        HANDLE id_5d_before =
            bridge_clock_token(pNtProcessBatch, ch_id, ch_map, 1u, tok_5d_before);
        CHECK(id_5d_before != NULL);

        SetLastError(sentinel_err);
        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pSetClockTime(CLOCK_GUID_93, 0u, NULL) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        CHECK(GetLastError() == sentinel_err);

        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        memcpy(&t_got, odd_time, sizeof(t_got));
        CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);

        HANDLE tok_5d_after = NULL;
        CHECK(pGetClockToken(CLOCK_GUID_93, &tok_5d_after) == S_OK && tok_5d_after != NULL);
        CHECK(verify_dcomp_trigger_token(dcomp_dev, tok_5d_after));
        HANDLE id_5d_after =
            bridge_clock_token(pNtProcessBatch, ch_id, ch_map, 1u, tok_5d_after);
        CHECK(id_5d_after != NULL);
        CHECK(pCompareObjectHandles(id_5d_before, id_5d_after) == TRUE);

        // Pending storyboards were retired on abandonment; stray #140 is a no-op.
        CHECK(pEnd140(93) == S_OK);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        INT64 t_still = 0;
        memcpy(&t_still, odd_time, sizeof(t_still));
        CHECK(t_still == t_got);

        CHECK(CloseHandle(id_5d_after));
        CHECK(CloseHandle(tok_5d_after));
        CHECK(CloseHandle(id_5d_before));
        CHECK(CloseHandle(tok_5d_before));

        // 5e. Pre-created INFINITE clock transitions to finite 200 ms timeout on
        //     #148(93), so final #140(93) reaches 0 and synchronously cancels it.
        CHECK(pCreateClock(CLOCK_GUID_93, 0xffffffffu) == S_OK);
        CHECK(pBegin148(93, NULL, odd_out_guid) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEnd140(93) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        memcpy(&t_got, odd_time, sizeof(t_got));
        CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);
    }

    // =========================================================================
    // 6. Active storyboard cap (> 10 -> 11 allowed, 12th rejected with
    //    E_INVALIDARG; deduplication of active (id, inGuid) runs before cap;
    //    abandonment and early #154 Cancel both recycle all pending slots)
    // =========================================================================
    {
        BYTE cap_guids[12][16];
        for (size_t i = 0; i < 12u; ++i) {
            memset(cap_guids[i], 0x42u, 16u);
            cap_guids[i][0] = (BYTE)(i + 1u);
            cap_guids[i][15] = 0x93u;
        }

        // Fill all 11 concurrent slots (count 0..10 before each insert).
        for (size_t i = 0; i < 11u; ++i) {
            memset(guid_out_buf, 0x5cu, sizeof(guid_out_buf));
            CHECK(pBegin148(93, cap_guids[i], odd_out_guid) == S_OK);
            CHECK(memcmp(odd_out_guid, CLOCK_GUID_93, 16u) == 0);
        }

        // 12th distinct storyboard hits count > 10 -> E_INVALIDARG, out untouched.
        memset(guid_out_buf, 0x9eu, sizeof(guid_out_buf));
        BYTE out_snap[sizeof(guid_out_buf)];
        memcpy(out_snap, guid_out_buf, sizeof(guid_out_buf));
        CHECK(pBegin148(93, cap_guids[11], odd_out_guid) == E_INVALIDARG);
        CHECK(memcmp(guid_out_buf, out_snap, sizeof(guid_out_buf)) == 0);
        CHECK(pBegin138(93) == E_INVALIDARG);
        CHECK(pBegin145(93, cap_guids[11]) == E_INVALIDARG);

        // Existing active (93, cap_guids[0]) is found before the cap check (0x3e6f7).
        CHECK(pBegin148(93, cap_guids[0], odd_out_guid) == S_OK);
        CHECK(memcmp(odd_out_guid, CLOCK_GUID_93, 16u) == 0);

        // Total begin_count == 12: first 11 Ends leave clock Initialized;
        // 12th End reaches 0 -> synchronously abandons/cancels & retires all 11 slots.
        for (size_t i = 0; i < 11u; ++i) {
            CHECK(pEnd140(93) == S_OK);
            memcpy(time_buf, time_snap, sizeof(time_buf));
            CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
            CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_INVALID_STATE_HR);
            CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        }
        LARGE_INTEGER qpc_before, qpc_after;
        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEnd140(93) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        INT64 t_got = 0;
        memcpy(&t_got, odd_time, sizeof(t_got));
        CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);

        // Verify slot recycling immediately after abandonment without needing #154.
        CHECK(pBegin148(93, cap_guids[11], odd_out_guid) == S_OK);
        CHECK(memcmp(odd_out_guid, CLOCK_GUID_93, 16u) == 0);
        CHECK(pEnd140(93) == S_OK);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);

        // Early #154 Cancel while Initialized still succeeds and retires pending slots.
        CHECK(pBegin148(93, cap_guids[0], odd_out_guid) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        memcpy(&t_got, odd_time, sizeof(t_got));
        CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);
    }

    // =========================================================================
    // 7. Additional retail table 0x114b70 entries & dynamic CoCreateGuid
    //    storyboards (gated on CStoryboard::IsEnabled / window animations)
    // =========================================================================
    {
        memset(guid_out_buf, 0x61u, sizeof(guid_out_buf));
        BYTE out_snap[sizeof(guid_out_buf)];
        memcpy(out_snap, guid_out_buf, sizeof(guid_out_buf));

        HRESULT hr15 = pBegin148(15, IN_GUID_15, odd_out_guid);
        CHECK(hr15 == S_OK || hr15 == E_INVALIDARG);
        if (hr15 == E_INVALIDARG) {
            // Window animations disabled: output preserved and clock not created.
            CHECK(memcmp(guid_out_buf, out_snap, sizeof(guid_out_buf)) == 0);
            CHECK(pGetClockTime(CLOCK_GUID_15, 0u, odd_time) == ERROR_NOT_FOUND_HR);
            CHECK(pGetClockTime(CLOCK_GUID_15, 1u, odd_time) == ERROR_NOT_FOUND_HR);
        } else {
            LARGE_INTEGER qpc_before, qpc_after;
            INT64 t_got = 0;

            // Table entry [0]: id 15 + IN_GUID_15 -> CLOCK_GUID_15 (abandoned without targets).
            CHECK(memcmp(odd_out_guid, CLOCK_GUID_15, 16u) == 0);
            CHECK(pGetClockTime(CLOCK_GUID_15, 0u, odd_time) == ERROR_INVALID_STATE_HR);
            CHECK(QueryPerformanceCounter(&qpc_before));
            CHECK(pEnd140(15) == S_OK);
            CHECK(QueryPerformanceCounter(&qpc_after));
            memcpy(time_buf, time_snap, sizeof(time_buf));
            CHECK(pGetClockTime(CLOCK_GUID_15, 0u, odd_time) == ERROR_INVALID_STATE_HR);
            CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
            CHECK(pGetClockTime(CLOCK_GUID_15, 1u, odd_time) == S_OK);
            memcpy(&t_got, odd_time, sizeof(t_got));
            CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
            CHECK(pSetClockTime(CLOCK_GUID_15, 1u, NULL) == ERROR_INVALID_STATE_HR);

            // id 15 with non-matching inGuid (NULL) falls back to CoCreateGuid.
            BYTE dyn15[16];
            memset(dyn15, 0, sizeof(dyn15));
            CHECK(pBegin148(15, NULL, dyn15) == S_OK);
            CHECK(!is_null_guid(dyn15) && memcmp(dyn15, CLOCK_GUID_15, 16u) != 0);
            CHECK(pGetClockTime(dyn15, 0u, odd_time) == ERROR_INVALID_STATE_HR);
            CHECK(QueryPerformanceCounter(&qpc_before));
            CHECK(pEnd140(15) == S_OK);
            CHECK(QueryPerformanceCounter(&qpc_after));
            memcpy(time_buf, time_snap, sizeof(time_buf));
            CHECK(pGetClockTime(dyn15, 0u, odd_time) == ERROR_INVALID_STATE_HR);
            CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
            CHECK(pGetClockTime(dyn15, 1u, odd_time) == S_OK);
            memcpy(&t_got, odd_time, sizeof(t_got));
            CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
            CHECK(pSetClockTime(dyn15, 1u, NULL) == ERROR_INVALID_STATE_HR);

            // Table entry [11]: id 110 (CSlideInAppBar) wildcard -> CLOCK_GUID_110.
            memset(guid_out_buf, 0x62u, sizeof(guid_out_buf));
            CHECK(pBegin148(110, NULL, odd_out_guid) == S_OK);
            CHECK(memcmp(odd_out_guid, CLOCK_GUID_110, 16u) == 0);
            CHECK(pGetClockTime(CLOCK_GUID_110, 0u, odd_time) == ERROR_INVALID_STATE_HR);
            CHECK(QueryPerformanceCounter(&qpc_before));
            CHECK(pEnd140(110) == S_OK);
            CHECK(QueryPerformanceCounter(&qpc_after));
            memcpy(time_buf, time_snap, sizeof(time_buf));
            CHECK(pGetClockTime(CLOCK_GUID_110, 0u, odd_time) == ERROR_INVALID_STATE_HR);
            CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
            CHECK(pGetClockTime(CLOCK_GUID_110, 1u, odd_time) == S_OK);
            memcpy(&t_got, odd_time, sizeof(t_got));
            CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
            CHECK(pSetClockTime(CLOCK_GUID_110, 1u, NULL) == ERROR_INVALID_STATE_HR);

            // Non-table storyboard id 4 (CFadeIn) allocates distinct CoCreateGuid clocks.
            BYTE dyn4a[16], dyn4b[16];
            memset(dyn4a, 0, sizeof(dyn4a));
            memset(dyn4b, 0, sizeof(dyn4b));
            CHECK(pBegin148(4, NULL, dyn4a) == S_OK && !is_null_guid(dyn4a));
            CHECK(pGetClockTime(dyn4a, 0u, odd_time) == ERROR_INVALID_STATE_HR);
            CHECK(pEnd140(4) == S_OK);
            memcpy(time_buf, time_snap, sizeof(time_buf));
            CHECK(pGetClockTime(dyn4a, 0u, odd_time) == ERROR_INVALID_STATE_HR);
            CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
            CHECK(pGetClockTime(dyn4a, 1u, odd_time) == S_OK);
            CHECK(pSetClockTime(dyn4a, 1u, NULL) == ERROR_INVALID_STATE_HR);

            CHECK(pBegin148(4, NULL, dyn4b) == S_OK && !is_null_guid(dyn4b));
            CHECK(memcmp(dyn4a, dyn4b, 16u) != 0);
            CHECK(pGetClockTime(dyn4b, 0u, odd_time) == ERROR_INVALID_STATE_HR);
            CHECK(pEnd140(4) == S_OK);
            memcpy(time_buf, time_snap, sizeof(time_buf));
            CHECK(pGetClockTime(dyn4b, 0u, odd_time) == ERROR_INVALID_STATE_HR);
            CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
            CHECK(pGetClockTime(dyn4b, 1u, odd_time) == S_OK);
            CHECK(pSetClockTime(dyn4b, 1u, NULL) == ERROR_INVALID_STATE_HR);
        }
    }

    // =========================================================================
    // 8. 4-thread concurrent #148/#140 stress on storyboard 93
    // =========================================================================
    {
        SetLastError(sentinel_err);
        CHECK(pBegin148(93, NULL, odd_out_guid) == S_OK);
        CHECK(memcmp(odd_out_guid, CLOCK_GUID_93, 16u) == 0);

        HANDLE start_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(start_ev != NULL);
        TransitionRaceCtx ctx[4];
        HANDLE threads[4];
        for (int i = 0; i < 4; ++i) {
            ctx[i].pBegin148 = pBegin148;
            ctx[i].pEnd140 = pEnd140;
            ctx[i].start_event = start_ev;
            ctx[i].failed = 0;
            threads[i] = CreateThread(NULL, 0, transition_race_worker, &ctx[i], 0, NULL);
            CHECK(threads[i] != NULL);
        }
        CHECK(SetEvent(start_ev));
        CHECK(WaitForMultipleObjects(4u, threads, TRUE, 10000u) == WAIT_OBJECT_0);
        for (int i = 0; i < 4; ++i) {
            CHECK(ctx[i].failed == 0);
            CHECK(CloseHandle(threads[i]));
        }
        CHECK(CloseHandle(start_ev));

        // Still held open by main thread's initial #148 until final #140 -> Cancelled.
        SetLastError(sentinel_err);
        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);

        LARGE_INTEGER qpc_before, qpc_after;
        CHECK(QueryPerformanceCounter(&qpc_before));
        CHECK(pEnd140(93) == S_OK);
        CHECK(QueryPerformanceCounter(&qpc_after));
        CHECK(GetLastError() == sentinel_err);

        memcpy(time_buf, time_snap, sizeof(time_buf));
        CHECK(pGetClockTime(CLOCK_GUID_93, 0u, odd_time) == ERROR_INVALID_STATE_HR);
        CHECK(memcmp(time_buf, time_snap, sizeof(time_buf)) == 0);
        CHECK(pGetClockTime(CLOCK_GUID_93, 1u, odd_time) == S_OK);
        INT64 t_got = 0;
        memcpy(&t_got, odd_time, sizeof(t_got));
        CHECK(t_got >= qpc_before.QuadPart && t_got <= qpc_after.QuadPart);
        CHECK(time_buf[0] == 0x4eu && time_buf[9] == 0x4eu);
        CHECK(pSetClockTime(CLOCK_GUID_93, 1u, NULL) == ERROR_INVALID_STATE_HR);
    }

    CHECK(pNtDestroyChannel(ch_h) == STATUS_SUCCESS_VAL);
    ((PFN_Release)vtbl_slot(dcomp_dev, 2))(dcomp_dev);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(guard_pair, 0, MEM_RELEASE));
    CHECK(FreeLibrary(w32u));
    CHECK(FreeLibrary(dcomp));
    CHECK(FreeLibrary(dwm));
    CHECK(FreeLibrary(kb));

    puts("PASS zero_story424");
    return 0;
}
