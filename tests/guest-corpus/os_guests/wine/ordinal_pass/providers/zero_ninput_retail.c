// Dynamic Win64 guest test for retail x64 ninput.dll ordinal-only exports:
//   #2500 GetInertiaEndInteractionContext
//   #2501 ProcessInertiaWithTimeInteractionContext
//   #2503 TransformOutputInteractionContext
//   #2504 SetInertiaInitialTimeInteractionContext
//   #2505 OutputPredictionInteractionContext
// Verifies ordinal-only visibility, withheld stubs (#2506, #1 DefaultInputHandler),
// TransformOutput rect scaling/aliasing/unaligned buffers, multi-axis inertia end
// queries, initial-time anchoring, monotonic/wrap/backwards/reentrant timed inertia
// stepping, callback-only output prediction matching actual next-step deltas, and
// callback context destruction safety.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>

#define ORD(lib, n) ((void *)GetProcAddress((lib), MAKEINTRESOURCEA(n)))
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define NI_E_HANDLE                                ((HRESULT)0x80070006L)
#define NI_E_ILLEGAL_METHOD_CALL                   ((HRESULT)0x8000000EL)
#define NI_E_OUT_OF_ORDER_TIMESTAMP                ((HRESULT)0x80400000L)
#define NI_E_REENTRANT_CALL                        ((HRESULT)0x80400001L)

#define NI_PROP_FILTER_POINTERS                    3u

#define NI_ID_MANIPULATION                         1u
#define NI_ID_TAP                                  2u

#define NI_FLAG_NONE                               0x00000000u
#define NI_FLAG_BEGIN                              0x00000001u
#define NI_FLAG_END                                0x00000002u
#define NI_FLAG_INERTIA                            0x00000008u

#define NI_CFG_MANIPULATION                        0x00000001u
#define NI_CFG_TRANSLATION_X                       0x00000002u
#define NI_CFG_TRANSLATION_Y                       0x00000004u
#define NI_CFG_ROTATION                            0x00000008u
#define NI_CFG_SCALING                             0x00000010u
#define NI_CFG_TRANSLATION_INERTIA                 0x00000020u
#define NI_CFG_ROTATION_INERTIA                    0x00000040u
#define NI_CFG_SCALING_INERTIA                     0x00000080u

#define NI_STATE_IDLE                              0u
#define NI_STATE_IN_INTERACTION                    1u

#define NI_INERTIA_TRANSLATION_DISPLACEMENT        2u
#define NI_INERTIA_ROTATION_ANGLE                  4u
#define NI_INERTIA_EXPANSION_DECELERATION          5u

#define NI_PF_DOWN                                 0x00010000u
#define NI_PF_UPDATE                               0x00020000u
#define NI_PF_UP                                   0x00040000u

typedef struct {
    UINT32 interactionId;
    UINT32 enable;
} NI_CONFIGURATION;
_Static_assert(sizeof(NI_CONFIGURATION) == 8, "NI_CONFIGURATION size");

typedef struct {
    UINT32 pointerType;
    UINT32 pointerId;
    UINT32 frameId;
    UINT32 pointerFlags;
    uintptr_t sourceDevice;
    uintptr_t hwndTarget;
    POINT ptPixelLocation;
    POINT ptHimetricLocation;
    POINT ptPixelLocationRaw;
    POINT ptHimetricLocationRaw;
    UINT32 dwTime;
    UINT32 historyCount;
    INT32 inputData;
    UINT32 dwKeyStates;
    UINT64 performanceCount;
    INT32 buttonChangeType;
} NI_POINTER_INFO;
_Static_assert(sizeof(NI_POINTER_INFO) == 96, "NI_POINTER_INFO size");

typedef struct {
    float translationX;
    float translationY;
    float scale;
    float expansion;
    float rotation;
} NI_MANIPULATION_TRANSFORM;
_Static_assert(sizeof(NI_MANIPULATION_TRANSFORM) == 20, "NI_MANIPULATION_TRANSFORM size");

typedef struct {
    float velocityX;
    float velocityY;
    float velocityExpansion;
    float velocityAngular;
} NI_MANIPULATION_VELOCITY;
_Static_assert(sizeof(NI_MANIPULATION_VELOCITY) == 16, "NI_MANIPULATION_VELOCITY size");

typedef struct {
    NI_MANIPULATION_TRANSFORM delta;
    NI_MANIPULATION_TRANSFORM cumulative;
    NI_MANIPULATION_VELOCITY velocity;
    UINT32 railsState;
} NI_ARGUMENTS_MANIPULATION;
_Static_assert(sizeof(NI_ARGUMENTS_MANIPULATION) == 60, "NI_ARGUMENTS_MANIPULATION size");

typedef struct {
    UINT32 interactionId;
    UINT32 interactionFlags;
    UINT32 inputType;
    float x;
    float y;
    NI_ARGUMENTS_MANIPULATION arguments;
} NI_OUTPUT;
_Static_assert(sizeof(NI_OUTPUT) == 80, "NI_OUTPUT size");

typedef struct {
    UINT32 interactionId;
    UINT32 interactionFlags;
    UINT32 inputType;
    UINT32 contactCount;
    UINT32 currentContactCount;
    float x;
    float y;
    NI_ARGUMENTS_MANIPULATION arguments;
} NI_OUTPUT2;
_Static_assert(sizeof(NI_OUTPUT2) == 88, "NI_OUTPUT2 size");

typedef void (CALLBACK *NI_OUTPUT_CB2)(void *clientData, const NI_OUTPUT2 *output);

typedef HRESULT (WINAPI *fn_CreateInteractionContext)(uintptr_t *);
typedef HRESULT (WINAPI *fn_DestroyInteractionContext)(uintptr_t);
typedef HRESULT (WINAPI *fn_SetPropertyInteractionContext)(uintptr_t, UINT32, UINT32);
typedef HRESULT (WINAPI *fn_SetInteractionConfigurationInteractionContext)(uintptr_t, UINT32, const NI_CONFIGURATION *);
typedef HRESULT (WINAPI *fn_RegisterOutputCallbackInteractionContext2)(uintptr_t, NI_OUTPUT_CB2, void *);
typedef HRESULT (WINAPI *fn_AddPointerInteractionContext)(uintptr_t, UINT32);
typedef HRESULT (WINAPI *fn_ProcessPointerFramesInteractionContext)(uintptr_t, UINT32, UINT32, const NI_POINTER_INFO *);
typedef HRESULT (WINAPI *fn_SetInertiaParameterInteractionContext)(uintptr_t, UINT32, float);
typedef HRESULT (WINAPI *fn_GetStateInteractionContext)(uintptr_t, const NI_POINTER_INFO *, UINT32 *);
typedef HRESULT (WINAPI *fn_StopInteractionContext)(uintptr_t);

typedef HRESULT (WINAPI *fn_GetInertiaEnd)(uintptr_t, NI_MANIPULATION_TRANSFORM *, UINT32 *, UINT32 *, UINT32 *);
typedef HRESULT (WINAPI *fn_ProcessInertiaWithTime)(uintptr_t, UINT64);
typedef HRESULT (WINAPI *fn_TransformOutput)(const RECT *, const RECT *, const NI_OUTPUT *, NI_OUTPUT *);
typedef HRESULT (WINAPI *fn_SetInertiaInitialTime)(uintptr_t, UINT64);
typedef HRESULT (WINAPI *fn_OutputPrediction)(uintptr_t, UINT64, UINT64, UINT64, UINT64, NI_MANIPULATION_TRANSFORM *);

static int approx(float a, float b, float eps) {
    float d = a - b;
    return (d < 0.0f ? -d : d) <= eps;
}

static NI_POINTER_INFO make_touch(UINT32 id, UINT32 flags, INT32 x, INT32 y, UINT32 time_ms) {
    NI_POINTER_INFO p;
    memset(&p, 0, sizeof(p));
    p.pointerType = 2u;
    p.pointerId = id;
    p.pointerFlags = flags;
    p.ptPixelLocation.x = x;
    p.ptPixelLocation.y = y;
    p.ptHimetricLocation.x = x;
    p.ptHimetricLocation.y = y;
    p.dwTime = time_ms;
    return p;
}

typedef struct {
    uintptr_t ctx;
    fn_DestroyInteractionContext pDestroy;
    fn_ProcessInertiaWithTime pProcessWithTime;
    fn_ProcessInertiaWithTime pStopWithTime;
    fn_OutputPrediction pPredict;
    int count;
    NI_OUTPUT2 last;
    int probe_on_next;
    int check_end_pred;
    int got_mid_pred;
    NI_MANIPULATION_TRANSFORM mid_pred;
    HRESULT reentrant_hr;
    HRESULT reentrant_stop_hr;
    HRESULT bad_freq_hr;
    HRESULT bad_order_hr;
    HRESULT null_out_hr;
    int got_end_pred;
    NI_MANIPULATION_TRANSFORM end_pred;
    int destroy_on_next;
    HRESULT post_destroy_pred_hr;
} GuestCbState;

static void CALLBACK guest_cb2(void *client_data, const NI_OUTPUT2 *out) {
    GuestCbState *st = (GuestCbState *)client_data;
    NI_OUTPUT2 ev;
    memcpy(&ev, out, sizeof(ev));
    st->count++;
    st->last = ev;

    if (st->destroy_on_next) {
        st->destroy_on_next = 0;
        if (st->pDestroy(st->ctx) == S_OK) {
            NI_MANIPULATION_TRANSFORM tmp;
            memset(&tmp, 0, sizeof(tmp));
            st->post_destroy_pred_hr = st->pPredict(st->ctx, 1000ULL, 100ULL, 100ULL, 120ULL, &tmp);
        }
        return;
    }

    if (st->probe_on_next && ev.interactionFlags == NI_FLAG_INERTIA) {
        st->probe_on_next = 0;
        st->reentrant_hr = st->pProcessWithTime(st->ctx, 2000000ULL);
        st->reentrant_stop_hr = st->pStopWithTime(st->ctx, 2000000ULL);
        NI_MANIPULATION_TRANSFORM tmp;
        memset(&tmp, 0, sizeof(tmp));
        st->bad_freq_hr = st->pPredict(st->ctx, 0ULL, 100ULL, 100ULL, 110ULL, &tmp);
        st->bad_order_hr = st->pPredict(st->ctx, 1000ULL, 120ULL, 100ULL, 110ULL, &tmp);
        st->null_out_hr = st->pPredict(st->ctx, 1000ULL, 100ULL, 100ULL, 110ULL, NULL);

        BYTE raw[sizeof(NI_MANIPULATION_TRANSFORM) + 4];
        memset(raw, 0x3C, sizeof(raw));
        NI_MANIPULATION_TRANSFORM *unaligned = (NI_MANIPULATION_TRANSFORM *)(void *)(raw + 1);
        HRESULT hr = st->pPredict(st->ctx, 1000000ULL, 100000ULL, 100000ULL, 120000ULL, unaligned);
        if (hr == S_OK && raw[0] == 0x3C && raw[1 + sizeof(NI_MANIPULATION_TRANSFORM)] == 0x3C) {
            memcpy(&st->mid_pred, unaligned, sizeof(st->mid_pred));
            st->got_mid_pred = 1;
        }
    } else if (st->check_end_pred && ev.interactionFlags == (NI_FLAG_INERTIA | NI_FLAG_END)) {
        st->check_end_pred = 0;
        NI_MANIPULATION_TRANSFORM tmp;
        memset(&tmp, 0, sizeof(tmp));
        if (st->pPredict(st->ctx, 1000ULL, 100ULL, 100ULL, 120ULL, &tmp) == S_OK) {
            st->end_pred = tmp;
            st->got_end_pred = 1;
        }
    }
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ni = LoadLibraryW(L"ninput.dll");
    CHECK(k32 != NULL && ni != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(ni));

    // Ordinal-only visibility: #2500, #2501, #2503, #2504, #2505 resolve by ordinal only.
    fn_GetInertiaEnd pGetInertiaEnd = (fn_GetInertiaEnd)ORD(ni, 2500);
    fn_ProcessInertiaWithTime pProcessWithTime = (fn_ProcessInertiaWithTime)ORD(ni, 2501);
    fn_TransformOutput pTransformOutput = (fn_TransformOutput)ORD(ni, 2503);
    fn_SetInertiaInitialTime pSetInitialTime = (fn_SetInertiaInitialTime)ORD(ni, 2504);
    fn_OutputPrediction pPredict = (fn_OutputPrediction)ORD(ni, 2505);
    CHECK(pGetInertiaEnd && pProcessWithTime && pTransformOutput && pSetInitialTime && pPredict);

    const char *private_names[] = {
        "GetInertiaEndInteractionContext",
        "ProcessInertiaWithTimeInteractionContext",
        "TransformOutputInteractionContext",
        "SetInertiaInitialTimeInteractionContext",
        "OutputPredictionInteractionContext",
        "ConfigureDownlevelInput", "#2500", "#2501", "#2503", "#2504", "#2505", "#2506",
    };
    for (size_t i = 0; i < sizeof(private_names) / sizeof(private_names[0]); i++) {
        CHECK(GetProcAddress(ni, private_names[i]) == NULL);
    }

    void *config = ORD(ni, 2506);
    void *handler = ORD(ni, 1);
    CHECK(config != NULL && handler != NULL && config != handler);
    CHECK((void *)GetProcAddress(ni, "DefaultInputHandler") == handler);
    CHECK(config != (void *)pGetInertiaEnd && config != (void *)pTransformOutput);
    CHECK(handler != (void *)pProcessWithTime && handler != (void *)pPredict);

    GET(ni, fn_CreateInteractionContext, CreateInteractionContext);
    GET(ni, fn_DestroyInteractionContext, DestroyInteractionContext);
    GET(ni, fn_SetPropertyInteractionContext, SetPropertyInteractionContext);
    GET(ni, fn_SetInteractionConfigurationInteractionContext, SetInteractionConfigurationInteractionContext);
    GET(ni, fn_RegisterOutputCallbackInteractionContext2, RegisterOutputCallbackInteractionContext2);
    GET(ni, fn_AddPointerInteractionContext, AddPointerInteractionContext);
    GET(ni, fn_ProcessPointerFramesInteractionContext, ProcessPointerFramesInteractionContext);
    GET(ni, fn_SetInertiaParameterInteractionContext, SetInertiaParameterInteractionContext);
    GET(ni, fn_GetStateInteractionContext, GetStateInteractionContext);
    GET(ni, fn_StopInteractionContext, StopInteractionContext);

    // --- 1. #2503 TransformOutputInteractionContext ---
    RECT rc_from = { 10, 20, 110, 70 };   // 100 x 50
    RECT rc_to   = { 100, 200, 300, 400 }; // 200 x 200 (sx = 2, sy = 4)
    NI_OUTPUT in_out;
    NI_OUTPUT out_out;
    memset(&in_out, 0, sizeof(in_out));
    memset(&out_out, 0, sizeof(out_out));
    in_out.interactionId = NI_ID_MANIPULATION;
    in_out.interactionFlags = NI_FLAG_INERTIA;
    in_out.inputType = 2u;
    in_out.x = 60.0f;
    in_out.y = 45.0f;
    in_out.arguments.delta.translationX = 15.0f;
    in_out.arguments.delta.translationY = -5.0f;
    in_out.arguments.delta.scale = 1.5f;
    in_out.arguments.delta.expansion = 10.0f;
    in_out.arguments.delta.rotation = 0.75f;
    in_out.arguments.cumulative.translationX = 25.0f;
    in_out.arguments.cumulative.translationY = 12.5f;
    in_out.arguments.cumulative.scale = 2.0f;
    in_out.arguments.cumulative.expansion = -4.0f;
    in_out.arguments.cumulative.rotation = -0.5f;
    in_out.arguments.velocity.velocityX = 1.5f;
    in_out.arguments.velocity.velocityY = -2.0f;
    in_out.arguments.velocity.velocityExpansion = 6.0f;
    in_out.arguments.velocity.velocityAngular = 0.25f;
    in_out.arguments.railsState = 2u;

    CHECK(pTransformOutput(NULL, &rc_to, &in_out, &out_out) == E_POINTER);
    CHECK(pTransformOutput(&rc_from, NULL, &in_out, &out_out) == E_POINTER);
    CHECK(pTransformOutput(&rc_from, &rc_to, NULL, &out_out) == E_POINTER);
    CHECK(pTransformOutput(&rc_from, &rc_to, &in_out, NULL) == E_POINTER);

    RECT deg_w = { 5, 10, 5, 40 };
    RECT deg_h = { 5, 10, 25, 10 };
    CHECK(pTransformOutput(&deg_w, &rc_to, &in_out, &out_out) == E_INVALIDARG);
    CHECK(pTransformOutput(&deg_h, &rc_to, &in_out, &out_out) == E_INVALIDARG);
    CHECK(pTransformOutput(&rc_from, &deg_w, &in_out, &out_out) == E_INVALIDARG);
    CHECK(pTransformOutput(&rc_from, &deg_h, &in_out, &out_out) == E_INVALIDARG);

    // Unaligned buffers with canary bytes.
    BYTE raw_from[sizeof(RECT) + 4];
    BYTE raw_to[sizeof(RECT) + 4];
    BYTE raw_in[sizeof(NI_OUTPUT) + 4];
    BYTE raw_out[sizeof(NI_OUTPUT) + 4];
    memset(raw_from, 0x5A, sizeof(raw_from));
    memset(raw_to, 0x5A, sizeof(raw_to));
    memset(raw_in, 0x5A, sizeof(raw_in));
    memset(raw_out, 0x5A, sizeof(raw_out));
    memcpy(raw_from + 1, &rc_from, sizeof(RECT));
    memcpy(raw_to + 3, &rc_to, sizeof(RECT));
    memcpy(raw_in + 1, &in_out, sizeof(NI_OUTPUT));
    CHECK(pTransformOutput(
        (const RECT *)(void *)(raw_from + 1),
        (const RECT *)(void *)(raw_to + 3),
        (const NI_OUTPUT *)(void *)(raw_in + 1),
        (NI_OUTPUT *)(void *)(raw_out + 3)
    ) == S_OK);
    CHECK(raw_out[0] == 0x5A && raw_out[2] == 0x5A && raw_out[3 + sizeof(NI_OUTPUT)] == 0x5A);
    memcpy(&out_out, raw_out + 3, sizeof(NI_OUTPUT));
    CHECK(out_out.interactionId == NI_ID_MANIPULATION);
    CHECK(out_out.interactionFlags == NI_FLAG_INERTIA);
    CHECK(approx(out_out.x, 200.0f, 1e-4f) && approx(out_out.y, 300.0f, 1e-4f));
    CHECK(approx(out_out.arguments.delta.translationX, 30.0f, 1e-4f));
    CHECK(approx(out_out.arguments.delta.translationY, -20.0f, 1e-4f));
    CHECK(approx(out_out.arguments.delta.scale, 1.5f, 1e-4f));
    CHECK(approx(out_out.arguments.delta.expansion, 30.0f, 1e-4f));
    CHECK(approx(out_out.arguments.delta.rotation, 0.75f, 1e-4f));
    CHECK(approx(out_out.arguments.cumulative.translationX, 50.0f, 1e-4f));
    CHECK(approx(out_out.arguments.cumulative.translationY, 50.0f, 1e-4f));
    CHECK(approx(out_out.arguments.cumulative.expansion, -12.0f, 1e-4f));
    CHECK(approx(out_out.arguments.velocity.velocityX, 3.0f, 1e-4f));
    CHECK(approx(out_out.arguments.velocity.velocityY, -8.0f, 1e-4f));
    CHECK(approx(out_out.arguments.velocity.velocityExpansion, 18.0f, 1e-4f));
    CHECK(approx(out_out.arguments.velocity.velocityAngular, 0.25f, 1e-4f));
    CHECK(out_out.arguments.railsState == 2u);

    // Non-manipulation tap output with in-place aliasing: only (x, y) transforms.
    NI_OUTPUT tap;
    memset(&tap, 0, sizeof(tap));
    tap.interactionId = NI_ID_TAP;
    tap.x = 60.0f;
    tap.y = 45.0f;
    UINT32 tap_count = 2u;
    memcpy(&tap.arguments.delta.translationX, &tap_count, sizeof(tap_count));
    CHECK(pTransformOutput(&rc_from, &rc_to, &tap, &tap) == S_OK);
    CHECK(approx(tap.x, 200.0f, 1e-4f) && approx(tap.y, 300.0f, 1e-4f));
    UINT32 got_tap = 0u;
    memcpy(&got_tap, &tap.arguments.delta.translationX, sizeof(got_tap));
    CHECK(got_tap == 2u);

    // --- 2. #2500, #2501, #2504, #2505 lifecycle & negative checks ---
    GuestCbState st;
    memset(&st, 0, sizeof(st));
    st.pDestroy = pDestroyInteractionContext;
    st.pProcessWithTime = pProcessWithTime;
    st.pStopWithTime = (fn_ProcessInertiaWithTime)ORD(ni, 2502);
    CHECK(st.pStopWithTime && st.pStopWithTime(0, 0) == NI_E_HANDLE);
    st.pPredict = pPredict;

    CHECK(pCreateInteractionContext(&st.ctx) == S_OK && st.ctx != 0);

    NI_MANIPULATION_TRANSFORM xf;
    memset(&xf, 0, sizeof(xf));
    CHECK(pGetInertiaEnd(0, &xf, NULL, NULL, NULL) == NI_E_HANDLE);
    CHECK(pProcessWithTime(0, 1000ULL) == NI_E_HANDLE);
    CHECK(pSetInitialTime(0, 1000ULL) == NI_E_HANDLE);
    CHECK(pPredict(0, 1000ULL, 0ULL, 0ULL, 10ULL, &xf) == NI_E_HANDLE);

    // Idle context: #2500/#2504/#2505 return E_ILLEGAL_METHOD_CALL, #2501 does not fabricate motion.
    CHECK(pGetInertiaEnd(st.ctx, &xf, NULL, NULL, NULL) == NI_E_ILLEGAL_METHOD_CALL);
    CHECK(pSetInitialTime(st.ctx, 1000000ULL) == NI_E_ILLEGAL_METHOD_CALL);
    CHECK(pPredict(st.ctx, 1000ULL, 0ULL, 0ULL, 10ULL, &xf) == NI_E_ILLEGAL_METHOD_CALL);
    CHECK(pProcessWithTime(st.ctx, 1000000ULL) == S_OK);
    CHECK(st.count == 0);

    // Configure multi-axis manipulation + inertia.
    CHECK(pSetPropertyInteractionContext(st.ctx, NI_PROP_FILTER_POINTERS, 0u) == S_OK);
    NI_CONFIGURATION cfg = {
        NI_ID_MANIPULATION,
        NI_CFG_MANIPULATION | NI_CFG_TRANSLATION_X | NI_CFG_TRANSLATION_Y |
        NI_CFG_ROTATION | NI_CFG_SCALING |
        NI_CFG_TRANSLATION_INERTIA | NI_CFG_ROTATION_INERTIA | NI_CFG_SCALING_INERTIA
    };
    CHECK(pSetInteractionConfigurationInteractionContext(st.ctx, 1u, &cfg) == S_OK);
    CHECK(pSetInertiaParameterInteractionContext(st.ctx, NI_INERTIA_TRANSLATION_DISPLACEMENT, 50.0f) == S_OK);
    CHECK(pSetInertiaParameterInteractionContext(st.ctx, NI_INERTIA_ROTATION_ANGLE, 0.78539816f) == S_OK);
    CHECK(pSetInertiaParameterInteractionContext(st.ctx, NI_INERTIA_EXPANSION_DECELERATION, 0.025f) == S_OK);
    CHECK(pRegisterOutputCallbackInteractionContext2(st.ctx, guest_cb2, &st) == S_OK);

    // 2-finger gesture starting translation + rotation + expansion inertia:
    // t=10 DOWN (0,0)&(20,0), t=20 UPDATE (0,0)&(20,0), t=30 UP (20,-20)&(20,20).
    // Expected: trans=50 (100ms), rot=pi/4 (10ms), exp=20 / scale=2.0 (40ms).
    NI_POINTER_INFO multi[6] = {
        make_touch(1u, NI_PF_UP,     20, -20, 30u),
        make_touch(2u, NI_PF_UP,     20,  20, 30u),
        make_touch(1u, NI_PF_UPDATE,  0,   0, 20u),
        make_touch(2u, NI_PF_UPDATE, 20,   0, 20u),
        make_touch(1u, NI_PF_DOWN,    0,   0, 10u),
        make_touch(2u, NI_PF_DOWN,   20,   0, 10u),
    };
    CHECK(pProcessPointerFramesInteractionContext(st.ctx, 3u, 2u, multi) == S_OK);
    CHECK(st.count == 3);
    CHECK(st.last.interactionFlags == NI_FLAG_INERTIA);
    st.count = 0;

    // #2500 all-NULL outputs succeeds while inertia is active.
    CHECK(pGetInertiaEnd(st.ctx, NULL, NULL, NULL, NULL) == S_OK);

    // #2500 unaligned outputs with canary bytes.
    BYTE raw_end[sizeof(NI_MANIPULATION_TRANSFORM) + 4];
    BYTE raw_dur[16];
    memset(raw_end, 0xAA, sizeof(raw_end));
    memset(raw_dur, 0xAA, sizeof(raw_dur));
    CHECK(pGetInertiaEnd(
        st.ctx,
        (NI_MANIPULATION_TRANSFORM *)(void *)(raw_end + 1),
        (UINT32 *)(void *)(raw_dur + 1),
        (UINT32 *)(void *)(raw_dur + 5),
        (UINT32 *)(void *)(raw_dur + 9)
    ) == S_OK);
    CHECK(raw_end[0] == 0xAA && raw_end[1 + sizeof(NI_MANIPULATION_TRANSFORM)] == 0xAA);
    CHECK(raw_dur[0] == 0xAA && raw_dur[13] == 0xAA);

    NI_MANIPULATION_TRANSFORM end0;
    UINT32 d_trans = 0u, d_rot = 0u, d_exp = 0u;
    memcpy(&end0, raw_end + 1, sizeof(end0));
    memcpy(&d_trans, raw_dur + 1, 4);
    memcpy(&d_rot, raw_dur + 5, 4);
    memcpy(&d_exp, raw_dur + 9, 4);
    CHECK(approx(end0.translationX, 50.0f, 1e-3f));
    CHECK(approx(end0.translationY, 0.0f, 1e-4f));
    CHECK(approx(end0.rotation, 0.78539816f, 1e-3f));
    CHECK(approx(end0.expansion, 20.0f, 1e-3f));
    CHECK(approx(end0.scale, 2.0f, 1e-3f));
    CHECK(d_trans == 100u && d_rot == 10u && d_exp == 40u);

    // #2504 anchors initial time once; duplicate call fails E_ILLEGAL_METHOD_CALL.
    CHECK(pSetInitialTime(st.ctx, 1000000ULL) == S_OK);
    CHECK(pSetInitialTime(st.ctx, 1000000ULL) == NI_E_ILLEGAL_METHOD_CALL);

    // #2501 at same timestamp produces no event; backwards fails 0x80400000.
    CHECK(pProcessWithTime(st.ctx, 1000000ULL) == S_OK);
    CHECK(st.count == 0);
    CHECK(pProcessWithTime(st.ctx, 999000ULL) == NI_E_OUT_OF_ORDER_TIMESTAMP);
    CHECK(st.count == 0);

    // Step 20 ms -> rotation finished, translation delta_x = 18.0, callback runs #2505 & reentrant #2501 check.
    st.probe_on_next = 1;
    CHECK(pProcessWithTime(st.ctx, 1020000ULL) == S_OK);
    CHECK(st.count == 1);
    CHECK(st.last.interactionFlags == NI_FLAG_INERTIA);
    CHECK(approx(st.last.arguments.delta.translationX, 18.0f, 1e-3f));
    CHECK(st.reentrant_hr == NI_E_REENTRANT_CALL);
    CHECK(st.reentrant_stop_hr == NI_E_REENTRANT_CALL);
    CHECK(st.bad_freq_hr == E_INVALIDARG);
    CHECK(st.bad_order_hr == E_INVALIDARG);
    CHECK(st.null_out_hr == E_POINTER);
    CHECK(st.got_mid_pred == 1);

    // Mid-inertia #2500 reflects remaining displacement (32.0) and duration (trans=80, rot=0, exp=20).
    CHECK(pGetInertiaEnd(st.ctx, &end0, &d_trans, &d_rot, &d_exp) == S_OK);
    CHECK(approx(end0.translationX, 32.0f, 1e-3f));
    CHECK(d_trans == 80u && d_rot == 0u && d_exp == 20u);

    // Step another 20 ms -> actual delta matches #2505 prediction from prior callback!
    CHECK(pProcessWithTime(st.ctx, 1040000ULL) == S_OK);
    CHECK(st.count == 2);
    CHECK(approx(st.last.arguments.delta.translationX, st.mid_pred.translationX, 1e-3f));
    CHECK(approx(st.last.arguments.delta.expansion, st.mid_pred.expansion, 1e-3f));
    CHECK(approx(st.last.arguments.delta.scale, st.mid_pred.scale, 1e-3f));

    // Outside callback, #2505 fails E_ILLEGAL_METHOD_CALL.
    CHECK(pPredict(st.ctx, 1000ULL, 100ULL, 100ULL, 120ULL, &xf) == NI_E_ILLEGAL_METHOD_CALL);

    // Advance past stopping time -> finishes with END, #2505 inside END returns identity, state is IDLE.
    st.check_end_pred = 1;
    CHECK(pProcessWithTime(st.ctx, 1200000ULL) == S_OK);
    CHECK(st.count == 3);
    CHECK(st.last.interactionFlags == (NI_FLAG_INERTIA | NI_FLAG_END));
    CHECK(approx(st.last.arguments.cumulative.translationX, 60.0f, 1e-3f)); // 10 active + 50 inertia
    CHECK(st.got_end_pred == 1);
    CHECK(approx(st.end_pred.translationX, 0.0f, 1e-5f) && approx(st.end_pred.scale, 1.0f, 1e-5f));

    UINT32 state = 99u;
    CHECK(pGetStateInteractionContext(st.ctx, NULL, &state) == S_OK && state == NI_STATE_IDLE);
    CHECK(pGetInertiaEnd(st.ctx, &xf, NULL, NULL, NULL) == NI_E_ILLEGAL_METHOD_CALL);

    // --- 3. Second inertia session: u32 ms rollover without #2504 + callback context destroy ---
    CHECK(pAddPointerInteractionContext(st.ctx, 1u) == S_OK);
    NI_POINTER_INFO single[3] = {
        make_touch(1u, NI_PF_UP,     20, 0, 30u),
        make_touch(1u, NI_PF_UPDATE, 10, 0, 20u),
        make_touch(1u, NI_PF_DOWN,    0, 0, 10u),
    };
    CHECK(pProcessPointerFramesInteractionContext(st.ctx, 3u, 1u, single) == S_OK);
    CHECK(pGetStateInteractionContext(st.ctx, NULL, &state) == S_OK && state == NI_STATE_IN_INTERACTION);
    st.count = 0;

    // Anchor near u32::MAX ms without #2504 (no fabricated jump), then step 20 ms across wrap.
    UINT64 near_wrap_us = (UINT64)(0xFFFFFFFFu - 5u) * 1000ULL;
    UINT64 after_wrap_us = ((UINT64)0xFFFFFFFFu + 15ULL) * 1000ULL;
    CHECK(pProcessWithTime(st.ctx, near_wrap_us) == S_OK);
    CHECK(st.count == 0);
    st.destroy_on_next = 1;
    CHECK(st.pStopWithTime(st.ctx, after_wrap_us) == S_OK);
    CHECK(st.last.interactionFlags & NI_FLAG_END);
    CHECK(st.count == 1);
    CHECK(approx(st.last.arguments.delta.translationX, 18.0f, 1e-3f));
    CHECK(st.post_destroy_pred_hr == NI_E_HANDLE);
    CHECK(pStopInteractionContext(st.ctx) == NI_E_HANDLE);

    CHECK(FreeLibrary(ni));
    puts("PASS zero_ninput_retail");
    return 0;
}
