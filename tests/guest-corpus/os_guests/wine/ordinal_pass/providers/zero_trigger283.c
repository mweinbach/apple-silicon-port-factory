// Verified Win64 dynamic guest test for dwmapi.dll #155 (DwmpGetAnimationClockToken)
// and DirectComposition shared CAnimationTrigger producer/consumer support:
// - dwmapi.dll 10.0.26100.863 #155 RVA 0x11910 (ALPC 0x40000068, zeroes *out_token)
//   and CInputPaneAnimationCoordinator::AddAnimation (0x15080..0x151a1)
// - uDWM.dll 10.0.19041.388 CAnimationClock::GetToken (+0x68 lazy trigger, Reset drop)
// - dcomp.dll 10.0.17763.592 IDCompositionDesktopDevicePartner (d14b6158-...,
//   +0xd8 CreateSharedResource, +0xe0 OpenSharedResourceHandle, +0xe8 OpenSharedResource),
//   CAnimationTrigger (64217f82-..., 4-slot vtable +0x18 SetTriggerTime), and
//   IDCompositionAnimationInternal (cadfc221-..., +0x48 SetAnimationTrigger).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE 0x4000u

#define HR_E_HANDLE        ((HRESULT)0x80070006L)
#define HR_E_ACCESSDENIED  ((HRESULT)0x80070005L)
#define HR_ERROR_NOT_FOUND ((HRESULT)0x80070490L)

typedef HRESULT (WINAPI *PFN_DwmpCreateAnimationClock)(const GUID *, DWORD);
typedef HRESULT (WINAPI *PFN_DwmpBeginAnimationClock)(const GUID *, DWORD);
typedef HRESULT (WINAPI *PFN_DwmpEndAnimationClock)(const GUID *);
typedef HRESULT (WINAPI *PFN_DwmpSetAnimationClockTime)(const GUID *, DWORD, const LONGLONG *);
typedef HRESULT (WINAPI *PFN_DwmpGetAnimationClockToken)(const GUID *, HANDLE *);

typedef HRESULT (WINAPI *PFN_DCompositionCreateDevice2)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *PFN_DCompositionCreateSurfaceHandle)(DWORD, void *, HANDLE *);

typedef HRESULT (WINAPI *PFN_QI)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *PFN_Release)(void *);
typedef HRESULT (WINAPI *PFN_CreateAnim)(void *, void **);
typedef HRESULT (WINAPI *PFN_CreateSurfaceFromHandle)(void *, HANDLE, void **);
typedef HRESULT (WINAPI *PFN_CreateSharedResource)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *PFN_OpenSharedResourceHandle)(void *, void *, HANDLE *);
typedef HRESULT (WINAPI *PFN_OpenSharedResource)(void *, HANDLE, const GUID *, void **);
typedef HRESULT (WINAPI *PFN_SetTriggerTime)(void *, const LONGLONG *);
typedef HRESULT (WINAPI *PFN_AnimReset)(void *);
typedef HRESULT (WINAPI *PFN_AnimSetBeginTime)(void *, LONGLONG);
typedef HRESULT (WINAPI *PFN_AnimSetTrigger)(void *, void *);

static void *vtbl_slot(void *obj, size_t slot) {
    void **vtbl = *(void ***)obj;
    return vtbl[slot];
}

static const GUID IID_IUnknown_v =
    {0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID IID_IDCompositionDesktopDevice_v =
    {0x5f4633fe, 0x1e08, 0x4cb8, {0x8c, 0x75, 0xce, 0x24, 0x33, 0x3f, 0x56, 0x02}};
static const GUID IID_IDCompositionDesktopDevicePartner_v =
    {0xd14b6158, 0xc3fa, 0x4bce, {0x9c, 0x1f, 0xb6, 0x1d, 0x86, 0x65, 0xea, 0xb0}};
static const GUID IID_IDCompositionVisual_v =
    {0x4d93059d, 0x097b, 0x4651, {0x9a, 0x60, 0xf0, 0xf2, 0x51, 0x16, 0xe2, 0xf3}};
static const GUID IID_IDCompositionAnimationTrigger_v =
    {0x64217f82, 0xb1ca, 0x430c, {0x8a, 0x88, 0x6c, 0xed, 0xec, 0x74, 0xc8, 0x60}};
static const GUID IID_IDCompositionAnimationInternal_v =
    {0xcadfc221, 0x2187, 0x4f55, {0xb2, 0x89, 0x01, 0x54, 0x48, 0x17, 0xb1, 0x58}};

int main(void) {
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll");
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll");
    CHECK(is_port_builtin(dwm) && is_port_builtin(dcomp));

    PFN_DwmpCreateAnimationClock pCreateClock =
        (PFN_DwmpCreateAnimationClock)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(150));
    PFN_DwmpBeginAnimationClock pBeginClock =
        (PFN_DwmpBeginAnimationClock)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(151));
    PFN_DwmpEndAnimationClock pEndClock =
        (PFN_DwmpEndAnimationClock)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(152));
    PFN_DwmpSetAnimationClockTime pSetClockTime =
        (PFN_DwmpSetAnimationClockTime)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(154));
    PFN_DwmpGetAnimationClockToken pGetToken =
        (PFN_DwmpGetAnimationClockToken)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(155));
    CHECK(pCreateClock && pBeginClock && pEndClock && pSetClockTime && pGetToken);
    CHECK(!GetProcAddress(dwm, "DwmpGetAnimationClockToken"));

    PFN_DCompositionCreateDevice2 pCreateDevice2 =
        (PFN_DCompositionCreateDevice2)(void *)GetProcAddress(dcomp, "DCompositionCreateDevice2");
    PFN_DCompositionCreateSurfaceHandle pCreateSurfaceHandle =
        (PFN_DCompositionCreateSurfaceHandle)(void *)GetProcAddress(dcomp, "DCompositionCreateSurfaceHandle");
    CHECK(pCreateDevice2 && pCreateSurfaceHandle);

    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    DWORD old_prot = 0;
    CHECK(pages && VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    const GUID null_guid = {0};
    const GUID clock_id = {0x28301550, 0x4152, 0x6374, {0x85, 0x96, 0xa7, 0xb8, 0xc9, 0xda, 0xeb, 0xfc}};

    // Unaligned +1 buffers with guard bytes.
    BYTE guid_buf[sizeof(GUID) + 2];
    BYTE tok_buf[sizeof(HANDLE) + 2];
    memset(guid_buf, 0x6b, sizeof(guid_buf));
    memset(tok_buf, 0x5d, sizeof(tok_buf));
    memcpy(guid_buf + 1, &clock_id, sizeof(GUID));
    const GUID *u_guid = (const GUID *)(void *)(guid_buf + 1);
    HANDLE *u_tok = (HANDLE *)(void *)(tok_buf + 1);

    const DWORD sentinel_err = 0x28300155u;
    SetLastError(sentinel_err);

    // #155 negative & guard-straddle checks; valid output must be zeroed on failure.
    HANDLE sentinel_h = (HANDLE)(uintptr_t)0xdeadbeefULL;
    CHECK(pGetToken(u_guid, NULL) == E_INVALIDARG);
    CHECK(pGetToken(u_guid, (HANDLE *)(void *)(pages + PAGE_STRIDE - 4u)) == E_INVALIDARG);

    memcpy(u_tok, &sentinel_h, sizeof(HANDLE));
    CHECK(pGetToken(NULL, u_tok) == E_INVALIDARG);
    HANDLE read_h = (HANDLE)(uintptr_t)1u;
    memcpy(&read_h, u_tok, sizeof(HANDLE));
    CHECK(read_h == NULL);

    memcpy(u_tok, &sentinel_h, sizeof(HANDLE));
    CHECK(pGetToken((const GUID *)(void *)(pages + PAGE_STRIDE - 8u), u_tok) == E_INVALIDARG);
    memcpy(&read_h, u_tok, sizeof(HANDLE));
    CHECK(read_h == NULL);

    memcpy(u_tok, &sentinel_h, sizeof(HANDLE));
    CHECK(pGetToken(&null_guid, u_tok) == E_INVALIDARG);
    memcpy(&read_h, u_tok, sizeof(HANDLE));
    CHECK(read_h == NULL);

    memcpy(u_tok, &sentinel_h, sizeof(HANDLE));
    CHECK(pGetToken(u_guid, u_tok) == HR_ERROR_NOT_FOUND);
    memcpy(&read_h, u_tok, sizeof(HANDLE));
    CHECK(read_h == NULL);
    CHECK(tok_buf[0] == 0x5d && tok_buf[sizeof(tok_buf) - 1] == 0x5d);
    CHECK(GetLastError() == sentinel_err);

    // Producer: create animation clock and export two distinct token handles.
    CHECK(pCreateClock(u_guid, 500u) == S_OK);
    CHECK(pGetToken(u_guid, u_tok) == S_OK);
    HANDLE h_tok1 = NULL;
    memcpy(&h_tok1, u_tok, sizeof(HANDLE));
    CHECK(h_tok1 != NULL);
    CHECK(tok_buf[0] == 0x5d && tok_buf[sizeof(tok_buf) - 1] == 0x5d);

    HANDLE h_tok2 = NULL;
    CHECK(pGetToken(u_guid, &h_tok2) == S_OK);
    CHECK(h_tok2 != NULL && h_tok2 != h_tok1);
    CHECK(GetLastError() == sentinel_err);

    // Create two independent DComp partner devices (direct & via QI).
    void *dev_a = NULL;
    void *dev_b_base = NULL;
    void *dev_b = NULL;
    CHECK(pCreateDevice2(NULL, &IID_IDCompositionDesktopDevicePartner_v, &dev_a) == S_OK && dev_a != NULL);
    CHECK(pCreateDevice2(NULL, &IID_IDCompositionDesktopDevice_v, &dev_b_base) == S_OK && dev_b_base != NULL);
    CHECK(((PFN_QI)vtbl_slot(dev_b_base, 0))(dev_b_base, &IID_IDCompositionDesktopDevicePartner_v, &dev_b) == S_OK);
    CHECK(dev_b == dev_b_base);

    PFN_CreateAnim pCreateAnimA = (PFN_CreateAnim)vtbl_slot(dev_a, 23);
    PFN_CreateSurfaceFromHandle pCreateSurfFromH = (PFN_CreateSurfaceFromHandle)vtbl_slot(dev_a, 25);
    PFN_CreateSharedResource pCreateSharedA = (PFN_CreateSharedResource)vtbl_slot(dev_a, 27);
    PFN_OpenSharedResourceHandle pOpenHandleA = (PFN_OpenSharedResourceHandle)vtbl_slot(dev_a, 28);
    PFN_OpenSharedResource pOpenSharedA = (PFN_OpenSharedResource)vtbl_slot(dev_a, 29);

    PFN_CreateAnim pCreateAnimB = (PFN_CreateAnim)vtbl_slot(dev_b, 23);
    PFN_OpenSharedResourceHandle pOpenHandleB = (PFN_OpenSharedResourceHandle)vtbl_slot(dev_b, 28);
    PFN_OpenSharedResource pOpenSharedB = (PFN_OpenSharedResource)vtbl_slot(dev_b, 29);

    // Non-aliasing checks: surface handle / event handle / invalid handle / wrong IID.
    void *bad_out = (void *)(uintptr_t)0x1234u;
    CHECK(pOpenSharedA(dev_a, NULL, &IID_IDCompositionAnimationTrigger_v, &bad_out) == HR_E_HANDLE && bad_out == NULL);
    CHECK(pOpenSharedA(dev_a, INVALID_HANDLE_VALUE, &IID_IDCompositionAnimationTrigger_v, &bad_out) == HR_E_HANDLE);
    CHECK(pOpenSharedA(dev_a, h_tok1, &IID_IDCompositionVisual_v, &bad_out) == E_INVALIDARG && bad_out == NULL);
    CHECK(pCreateSharedA(dev_a, &IID_IDCompositionVisual_v, &bad_out) == E_INVALIDARG && bad_out == NULL);
    CHECK(pCreateSurfFromH(dev_a, h_tok1, &bad_out) == HR_E_HANDLE && bad_out == NULL);

    HANDLE h_surf = NULL;
    CHECK(pCreateSurfaceHandle(3u, NULL, &h_surf) == S_OK && h_surf != NULL);
    CHECK(pOpenSharedA(dev_a, h_surf, &IID_IDCompositionAnimationTrigger_v, &bad_out) == HR_E_HANDLE);
    CHECK(CloseHandle(h_surf));

    HANDLE h_evt = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(h_evt != NULL);
    CHECK(pOpenSharedA(dev_a, h_evt, &IID_IDCompositionAnimationTrigger_v, &bad_out) == HR_E_HANDLE);
    CHECK(CloseHandle(h_evt));

    // Consumer 1: open clock token on dev_a -> CAnimationTrigger (QI + SetTriggerTime).
    void *trig_a = NULL;
    CHECK(pOpenSharedA(dev_a, h_tok1, &IID_IDCompositionAnimationTrigger_v, &trig_a) == S_OK && trig_a != NULL);

    PFN_QI pTrigQI = (PFN_QI)vtbl_slot(trig_a, 0);
    PFN_Release pTrigRel = (PFN_Release)vtbl_slot(trig_a, 2);
    PFN_SetTriggerTime pSetTime = (PFN_SetTriggerTime)vtbl_slot(trig_a, 3);

    void *qi_same = NULL;
    void *qi_unk = NULL;
    void *qi_bad = (void *)(uintptr_t)1u;
    CHECK(pTrigQI(trig_a, &IID_IDCompositionAnimationTrigger_v, NULL) == E_INVALIDARG);
    CHECK(pTrigQI(trig_a, &IID_IDCompositionAnimationTrigger_v, &qi_same) == S_OK && qi_same == trig_a);
    CHECK(pTrigQI(trig_a, &IID_IUnknown_v, &qi_unk) == S_OK && qi_unk == trig_a);
    CHECK(pTrigQI(trig_a, &IID_IDCompositionVisual_v, &qi_bad) == E_NOINTERFACE && qi_bad == NULL);
    pTrigRel(qi_same);
    pTrigRel(qi_unk);

    BYTE time_buf[sizeof(LONGLONG) + 2];
    memset(time_buf, 0x33, sizeof(time_buf));
    LONGLONG sample_qpc = 987654321LL;
    memcpy(time_buf + 1, &sample_qpc, sizeof(LONGLONG));
    CHECK(pSetTime(trig_a, (const LONGLONG *)(void *)(time_buf + 1)) == S_OK);
    CHECK(pSetTime(trig_a, NULL) == S_OK);
    CHECK(pSetTime(trig_a, (const LONGLONG *)(void *)(pages + PAGE_STRIDE - 4u)) == E_INVALIDARG);

    // Re-export from dev_a, reject wrong-device export on dev_b, duplicate handle, open on dev_b.
    HANDLE h_re = NULL;
    CHECK(pOpenHandleB(dev_b, trig_a, &h_re) == E_INVALIDARG && h_re == NULL);
    CHECK(pOpenHandleA(dev_a, trig_a, &h_re) == S_OK && h_re != NULL);

    HANDLE h_dup = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), h_re, GetCurrentProcess(), &h_dup, 0, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(h_dup != NULL && h_dup != h_re);

    void *trig_b = NULL;
    CHECK(pOpenSharedB(dev_b, h_dup, &IID_IDCompositionAnimationTrigger_v, &trig_b) == S_OK && trig_b != NULL);
    CHECK(CloseHandle(h_re));
    CHECK(CloseHandle(h_dup));
    CHECK(pOpenSharedB(dev_b, h_dup, &IID_IDCompositionAnimationTrigger_v, &bad_out) == HR_E_HANDLE);

    // Consumer 2: IDCompositionAnimationInternal::SetAnimationTrigger (+0x48) + mutual exclusion.
    void *anim_a = NULL;
    void *anim_b = NULL;
    void *anim_b_int = NULL;
    CHECK(pCreateAnimA(dev_a, &anim_a) == S_OK && anim_a != NULL);
    CHECK(pCreateAnimB(dev_b, &anim_b) == S_OK && anim_b != NULL);
    CHECK(((PFN_QI)vtbl_slot(anim_b, 0))(anim_b, &IID_IDCompositionAnimationInternal_v, &anim_b_int) == S_OK);
    CHECK(anim_b_int == anim_b);

    PFN_AnimReset pAnimReset = (PFN_AnimReset)vtbl_slot(anim_b, 3);
    PFN_AnimSetBeginTime pAnimSetBegin = (PFN_AnimSetBeginTime)vtbl_slot(anim_b, 4);
    PFN_AnimSetTrigger pAnimSetTrig = (PFN_AnimSetTrigger)vtbl_slot(anim_b_int, 9);

    CHECK(pAnimSetTrig(anim_b_int, NULL) == E_INVALIDARG);
    void *copy = *(void **)trig_b;
    CHECK(pAnimSetTrig(anim_b_int, &copy) == E_INVALIDARG);
    CHECK(pSetTime(&copy, NULL) == E_INVALIDARG);
    CHECK(pOpenHandleB(dev_b, &copy, &h_re) == E_INVALIDARG && !h_re);
    CHECK(pAnimSetTrig(&copy, trig_b) == E_INVALIDARG);
    CHECK(pAnimSetTrig(anim_b_int, trig_a) == E_INVALIDARG); // wrong device
    CHECK(pAnimSetTrig(anim_b_int, trig_b) == S_OK);
    CHECK(pAnimSetTrig(anim_b_int, trig_b) == HR_E_ACCESSDENIED);
    CHECK(pAnimSetBegin(anim_b, 12345LL) == HR_E_ACCESSDENIED);
    CHECK(pAnimReset(anim_b) == S_OK);
    CHECK(pAnimSetBegin(anim_b, 12345LL) == S_OK);
    CHECK(pAnimSetTrig(anim_b_int, trig_b) == HR_E_ACCESSDENIED);
    CHECK(pAnimReset(anim_b) == S_OK);
    CHECK(pAnimSetTrig(anim_b_int, trig_b) == S_OK);

    // Direct DComp CreateSharedResource (+0xd8) -> OpenSharedResourceHandle (+0xe0) -> OpenSharedResource (+0xe8).
    void *direct_a = NULL;
    void *direct_b = NULL;
    HANDLE h_direct = NULL;
    CHECK(pCreateSharedA(dev_a, &IID_IDCompositionAnimationTrigger_v, &direct_a) == S_OK && direct_a != NULL);
    CHECK(pOpenHandleA(dev_a, direct_a, &h_direct) == S_OK && h_direct != NULL);
    CHECK(pOpenSharedB(dev_b, h_direct, &IID_IDCompositionAnimationTrigger_v, &direct_b) == S_OK && direct_b != NULL);
    CHECK(CloseHandle(h_direct));
    ((PFN_Release)vtbl_slot(direct_b, 2))(direct_b);
    ((PFN_Release)vtbl_slot(direct_a, 2))(direct_a);

    // Clock transitions: #155 succeeds in Started and Cancelled states, and after Reset.
    CHECK(pBeginClock(u_guid, 200u) == S_OK);
    CHECK(pEndClock(u_guid) == S_OK);
    HANDLE h_started = NULL;
    CHECK(pGetToken(u_guid, &h_started) == S_OK && h_started != NULL);
    CHECK(pSetClockTime(u_guid, 1u, NULL) == S_OK);
    HANDLE h_cancelled = NULL;
    CHECK(pGetToken(u_guid, &h_cancelled) == S_OK && h_cancelled != NULL);

    CHECK(pCreateClock(u_guid, 500u) == S_OK); // Reset cancelled clock drops old cached trigger
    HANDLE h_after_reset = NULL;
    CHECK(pGetToken(u_guid, &h_after_reset) == S_OK && h_after_reset != NULL);

    void *trig_reset = NULL;
    void *trig_old = NULL;
    CHECK(pOpenSharedB(dev_b, h_after_reset, &IID_IDCompositionAnimationTrigger_v, &trig_reset) == S_OK && trig_reset != NULL);
    CHECK(pOpenSharedB(dev_b, h_tok2, &IID_IDCompositionAnimationTrigger_v, &trig_old) == S_OK && trig_old != NULL);
    ((PFN_Release)vtbl_slot(trig_old, 2))(trig_old);
    ((PFN_Release)vtbl_slot(trig_reset, 2))(trig_reset);

    // Cleanup all handles & COM objects.
    CHECK(CloseHandle(h_tok1));
    CHECK(CloseHandle(h_tok2));
    CHECK(CloseHandle(h_started));
    CHECK(CloseHandle(h_cancelled));
    CHECK(CloseHandle(h_after_reset));
    CHECK(pOpenSharedA(dev_a, h_tok1, &IID_IDCompositionAnimationTrigger_v, &bad_out) == HR_E_HANDLE);

    ((PFN_Release)vtbl_slot(anim_b_int, 2))(anim_b_int);
    ((PFN_Release)vtbl_slot(anim_b, 2))(anim_b);
    ((PFN_Release)vtbl_slot(anim_a, 2))(anim_a);
    ((PFN_Release)vtbl_slot(trig_b, 2))(trig_b);
    pTrigRel(trig_a);
    ((PFN_Release)vtbl_slot(dev_b, 2))(dev_b);
    ((PFN_Release)vtbl_slot(dev_b_base, 2))(dev_b_base);
    ((PFN_Release)vtbl_slot(dev_a, 2))(dev_a);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    puts("PASS zero_trigger283");
    return 0;
}
