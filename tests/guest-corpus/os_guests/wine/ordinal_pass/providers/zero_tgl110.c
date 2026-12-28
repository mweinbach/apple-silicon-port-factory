// Verified Win64 dynamic guest test for win32u DirectComposition telemetry
// syscalls backed by win32u/tgl110.rs and process-local ETW:
//   NtDCompositionTelemetryAnimationScenarioBegin,
//   NtDCompositionTelemetryAnimationScenarioReference,
//   NtDCompositionTelemetryAnimationScenarioUnreference,
//   NtDCompositionTelemetrySetApplicationId,
//   NtDCompositionTelemetryTouchInteractionBegin,
//   NtDCompositionTelemetryTouchInteractionUpdate,
//   NtDCompositionTelemetryTouchInteractionEnd.
#undef _WIN32_WINNT
#include "check.h"
#include <evntprov.h>
#include <evntrace.h>
#include <evntcons.h>
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#define STATUS_SUCCESS_VAL               ((LONG)0x00000000L)
#define STATUS_DATATYPE_MISALIGNMENT_VAL ((LONG)0x80000002L)
#define STATUS_ACCESS_VIOLATION_VAL      ((LONG)0xC0000005L)
#define STATUS_INVALID_PARAMETER_VAL     ((LONG)0xC000000DL)
#define STATUS_ACCESS_DENIED_VAL         ((LONG)0xC0000022L)

#ifndef EVENT_ENABLE_PROPERTY_PROVIDER_GROUP
#define EVENT_ENABLE_PROPERTY_PROVIDER_GROUP 0x20u
#endif
#ifndef EVENT_HEADER_EXT_TYPE_RELATED_ACTIVITYID
#define EVENT_HEADER_EXT_TYPE_RELATED_ACTIVITYID 1u
#endif
#ifndef EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL
#define EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL 11u
#endif
#ifndef EVENT_HEADER_EXT_TYPE_PROV_TRAITS
#define EVENT_HEADER_EXT_TYPE_PROV_TRAITS 12u
#endif

typedef LONG (WINAPI *PFN_NtDCompositionCreateChannel)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *PFN_NtDCompositionDestroyChannel)(HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionTelemetryAnimationScenarioBegin)(ULONG, SIZE_T, const void *);
typedef LONG (WINAPI *PFN_NtDCompositionTelemetryAnimationScenarioReference)(ULONG, const GUID *, const uint64_t *);
typedef LONG (WINAPI *PFN_NtDCompositionTelemetryAnimationScenarioUnreference)(ULONG, const GUID *, const uint64_t *);
typedef LONG (WINAPI *PFN_NtDCompositionTelemetrySetApplicationId)(ULONG, SIZE_T, const WCHAR *);
typedef LONG (WINAPI *PFN_NtDCompositionTelemetryTouchInteractionBegin)(ULONG, SIZE_T, const void *);
typedef LONG (WINAPI *PFN_NtDCompositionTelemetryTouchInteractionUpdate)(ULONG, SIZE_T, const void *);
typedef LONG (WINAPI *PFN_NtDCompositionTelemetryTouchInteractionEnd)(ULONG, const uint64_t *);

typedef ULONG (WINAPI *PFN_StartTraceW)(PTRACEHANDLE, LPCWSTR, PEVENT_TRACE_PROPERTIES);
typedef ULONG (WINAPI *PFN_EnableTraceEx2)(
    TRACEHANDLE, LPCGUID, ULONG, UCHAR, ULONGLONG, ULONGLONG, ULONG, PENABLE_TRACE_PARAMETERS);
typedef ULONG (WINAPI *PFN_FlushTraceW)(TRACEHANDLE, LPCWSTR, PEVENT_TRACE_PROPERTIES);
typedef ULONG (WINAPI *PFN_StopTraceW)(TRACEHANDLE, LPCWSTR, PEVENT_TRACE_PROPERTIES);
typedef TRACEHANDLE (WINAPI *PFN_OpenTraceW)(PEVENT_TRACE_LOGFILEW);
typedef ULONG (WINAPI *PFN_ProcessTrace)(PTRACEHANDLE, ULONG, LPFILETIME, LPFILETIME);
typedef ULONG (WINAPI *PFN_CloseTrace)(TRACEHANDLE);
typedef ULONG (WINAPI *PFN_EventActivityIdControl)(ULONG, LPGUID);
typedef ULONG (WINAPI *PFN_EnumerateTraceGuidsEx)(
    TRACE_QUERY_INFO_CLASS, PVOID, ULONG, PVOID, ULONG, PULONG);

// Verified retail ETW provider GUIDs from dwmcore.dll (17763.1131) and dcomp.dll (17763).
static const GUID GUID_DWM_CORE = {
    0x9e9bba3cu, 0x2e38u, 0x40cbu, {0x99, 0xf4, 0x9e, 0x82, 0x81, 0x42, 0x51, 0x64}
};
static const GUID GUID_DCOMP = {
    0xc44219d0u, 0xf344u, 0x11dfu, {0xa5, 0xe2, 0xb3, 0x07, 0xdf, 0xd7, 0x20, 0x85}
};
static const GUID GUID_WINDOWS_DWM_CORE_TLG = {
    0x289e2456u, 0xee16u, 0x4c81u, {0xaa, 0xf1, 0x74, 0x14, 0xd6, 0x6c, 0xa0, 0xbe}
};
static const GUID GUID_DWM_INTERACTION_TLG = {
    0x2729be56u, 0xb41au, 0x54beu, {0x8c, 0x2a, 0x8d, 0xa6, 0x12, 0x7a, 0x8e, 0x38}
};
static const GUID GUID_TELEMETRY_GROUP = {
    0x4f50731au, 0x89cfu, 0x4782u, {0xb3, 0xe0, 0xdc, 0xe8, 0xc9, 0x04, 0x76, 0xba}
};

static const GUID GUID_CALLER_ACTIVITY = {
    0x11002233u, 0x4455u, 0x6677u, {0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0x01}
};

static const uint64_t TEST_TOUCH_KEY = 0x777788889999AAAAULL;

typedef struct {
    uint32_t seen_mask;
    uint32_t total_events;
    GUID anim_activity;
    int has_anim_activity;
    GUID touch_activity;
    int has_touch_activity;
    GUID agg_activity;
    int has_agg_activity;
    int saw_level5_dwm;
    int saw_level4_perf;
    int saw_level4_ttff;
    int saw_group_tlg;
    int failed_check;
} TRACE_CAPTURE;

static int guid_eq(const GUID *a, const GUID *b) {
    return memcmp(a, b, sizeof(GUID)) == 0;
}

static int guid_is_zero(const GUID *g) {
    GUID z;
    memset(&z, 0, sizeof(z));
    return memcmp(g, &z, sizeof(GUID)) == 0;
}

static int has_ext_bytes(PEVENT_RECORD ev, USHORT ext_type, const void *needle, size_t nlen) {
    for (USHORT i = 0; i < ev->ExtendedDataCount; ++i) {
        const EVENT_HEADER_EXTENDED_DATA_ITEM *it = &ev->ExtendedData[i];
        if (it->ExtType != ext_type || it->DataSize < nlen || it->DataPtr == 0) {
            continue;
        }
        const uint8_t *p = (const uint8_t *)(uintptr_t)it->DataPtr;
        for (size_t off = 0; off + nlen <= it->DataSize; ++off) {
            if (memcmp(p + off, needle, nlen) == 0) {
                return 1;
            }
        }
    }
    return 0;
}

static void WINAPI full_capture_cb(PEVENT_RECORD ev) {
    TRACE_CAPTURE *cap = (TRACE_CAPTURE *)ev->UserContext;
    if (!cap) return;
    cap->total_events++;
    const GUID *prov = &ev->EventHeader.ProviderId;
    const EVENT_DESCRIPTOR *d = &ev->EventHeader.EventDescriptor;
    const GUID *act = &ev->EventHeader.ActivityId;

    if (guid_eq(prov, &GUID_DCOMP)) {
        if (d->Id == 50 && d->Version == 0 && d->Level == 5 && d->Task == 37) {
            if (guid_is_zero(act) ||
                !has_ext_bytes(ev, EVENT_HEADER_EXT_TYPE_RELATED_ACTIVITYID, &GUID_CALLER_ACTIVITY, 16)) {
                cap->failed_check = 1;
            }
            cap->anim_activity = *act;
            cap->has_anim_activity = 1;
            cap->seen_mask |= (1u << 0);
        } else if (d->Id == 51 && d->Task == 38) {
            if (!cap->has_anim_activity || !guid_eq(act, &cap->anim_activity)) {
                cap->failed_check = 2;
            }
            cap->seen_mask |= (1u << 1);
        } else if (d->Id == 52 && d->Task == 39) {
            if (!cap->has_anim_activity || !guid_eq(act, &cap->anim_activity)) {
                cap->failed_check = 3;
            }
            cap->seen_mask |= (1u << 2);
        }
    } else if (guid_eq(prov, &GUID_DWM_CORE)) {
        if (d->Id == 238 && d->Task == 158) {
            if (!cap->has_anim_activity || !guid_eq(act, &cap->anim_activity)) cap->failed_check = 4;
            cap->seen_mask |= (1u << 3);
        } else if (d->Id == 239 && d->Task == 159) {
            if (!cap->has_anim_activity || !guid_eq(act, &cap->anim_activity)) cap->failed_check = 5;
            cap->seen_mask |= (1u << 4);
        } else if (d->Id == 237 && d->Version == 1 && d->Level == 4 && d->Task == 157) {
            if (!cap->has_anim_activity || !guid_eq(act, &cap->anim_activity)) cap->failed_check = 6;
            cap->seen_mask |= (1u << 5);
        } else if (d->Id == 259 && d->Version == 1 && d->Level == 4 && d->Task == 175) {
            if (!cap->has_anim_activity || !guid_eq(act, &cap->anim_activity)) cap->failed_check = 7;
            cap->seen_mask |= (1u << 6);
        } else if (d->Id == 173 && d->Version == 1 && d->Task == 173) {
            if (guid_is_zero(act) || ev->UserDataLength < 12) {
                cap->failed_check = 8;
            } else {
                uint64_t k = 0;
                uint16_t w = 0, h = 0;
                memcpy(&k, (const uint8_t *)ev->UserData, 8);
                memcpy(&w, (const uint8_t *)ev->UserData + 8, 2);
                memcpy(&h, (const uint8_t *)ev->UserData + 10, 2);
                if (k != TEST_TOUCH_KEY || w != 1920u || h != 1080u) cap->failed_check = 9;
            }
            if (!has_ext_bytes(ev, EVENT_HEADER_EXT_TYPE_RELATED_ACTIVITYID, &GUID_CALLER_ACTIVITY, 16)) {
                cap->failed_check = 10;
            }
            cap->touch_activity = *act;
            cap->has_touch_activity = 1;
            cap->seen_mask |= (1u << 7);
        } else if (d->Id == 330 && d->Task == 173) {
            if (!cap->has_touch_activity || !guid_eq(act, &cap->touch_activity)) cap->failed_check = 11;
            cap->seen_mask |= (1u << 8);
        } else if (d->Id == 174 && d->Version == 1) {
            if (!cap->has_touch_activity || !guid_eq(act, &cap->touch_activity)) cap->failed_check = 12;
            cap->seen_mask |= (1u << 9);
        } else if (d->Id == 357 && d->Version == 1) {
            if (!cap->has_touch_activity || !guid_eq(act, &cap->touch_activity)) cap->failed_check = 13;
            cap->seen_mask |= (1u << 10);
        } else if (d->Id == 178 && d->Version == 1) {
            if (!cap->has_touch_activity || !guid_eq(act, &cap->touch_activity)) cap->failed_check = 14;
            cap->seen_mask |= (1u << 11);
        } else if (d->Id == 175 && d->Version == 3 && d->Task == 174) {
            if (!cap->has_touch_activity || !guid_eq(act, &cap->touch_activity)) cap->failed_check = 15;
            cap->seen_mask |= (1u << 12);
        } else if (d->Id == 332 && d->Version == 0) {
            if (!cap->has_touch_activity || !guid_eq(act, &cap->touch_activity)) cap->failed_check = 16;
            cap->seen_mask |= (1u << 13);
        }
    } else if (guid_eq(prov, &GUID_WINDOWS_DWM_CORE_TLG)) {
        if (d->Channel == 11 && d->Keyword == 0x0000200000000004ULL) {
            if (!has_ext_bytes(ev, EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL, "AnimationLastFrame", 19) ||
                !has_ext_bytes(ev, EVENT_HEADER_EXT_TYPE_PROV_TRAITS, "WindowsDwmCore", 15)) {
                cap->failed_check = 17;
            }
            if (!cap->has_anim_activity || !guid_eq(act, &cap->anim_activity)) cap->failed_check = 18;
            cap->seen_mask |= (1u << 14);
        }
    } else if (guid_eq(prov, &GUID_DWM_INTERACTION_TLG)) {
        if (d->Channel == 11 && d->Opcode == 1) {
            if (!has_ext_bytes(ev, EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL, "InteractionAggregation", 23) ||
                !has_ext_bytes(ev, EVENT_HEADER_EXT_TYPE_PROV_TRAITS, "Microsoft.Windows.Dwm.Interaction", 34) ||
                !cap->has_touch_activity ||
                !has_ext_bytes(ev, EVENT_HEADER_EXT_TYPE_RELATED_ACTIVITYID, &cap->touch_activity, 16)) {
                cap->failed_check = 19;
            }
            cap->agg_activity = *act;
            cap->has_agg_activity = 1;
            cap->seen_mask |= (1u << 15);
        } else if (d->Channel == 11 && d->Opcode == 2) {
            if (!cap->has_agg_activity || !guid_eq(act, &cap->agg_activity)) cap->failed_check = 20;
            cap->seen_mask |= (1u << 16);
        }
    }
}

static void WINAPI filtered_capture_cb(PEVENT_RECORD ev) {
    TRACE_CAPTURE *cap = (TRACE_CAPTURE *)ev->UserContext;
    if (!cap) return;
    const GUID *prov = &ev->EventHeader.ProviderId;
    const EVENT_DESCRIPTOR *d = &ev->EventHeader.EventDescriptor;
    if (guid_eq(prov, &GUID_DWM_CORE)) {
        if (d->Level >= 5) cap->saw_level5_dwm = 1;
        if (d->Id == 237) cap->saw_level4_perf = 1;
        if (d->Id == 259) cap->saw_level4_ttff = 1;
    } else if (guid_eq(prov, &GUID_DWM_INTERACTION_TLG)) {
        cap->saw_group_tlg = 1;
    }
}

static void init_props(uint8_t *buf, size_t buf_sz) {
    memset(buf, 0, buf_sz);
    EVENT_TRACE_PROPERTIES *p = (EVENT_TRACE_PROPERTIES *)buf;
    p->Wnode.BufferSize = (ULONG)buf_sz;
    p->Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    p->Wnode.ClientContext = 2u;
    p->BufferSize = 64u;
    p->LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    p->LoggerNameOffset = sizeof(EVENT_TRACE_PROPERTIES);
}

static size_t pack_animation_begin(
    uint8_t *out,
    const GUID *guid,
    const WCHAR *name,
    const WCHAR *details,
    uint16_t priority,
    uint16_t flags,
    uint64_t qpc_init,
    uint64_t qpc_input,
    uint32_t intended_ms,
    uint32_t details_hash
) {
    size_t nlen = wcslen(name);
    size_t dlen = wcslen(details);
    uint16_t guid_off = 0x30u;
    uint16_t name_off = (uint16_t)(guid_off + 16u);
    uint16_t det_off = (uint16_t)(name_off + (nlen + 1u) * 2u);
    size_t total = (size_t)det_off + (dlen + 1u) * 2u;
    memset(out, 0, total);
    uint16_t ver = 0x1000u;
    uint16_t sz16 = (uint16_t)total;
    uint16_t n16 = (uint16_t)nlen;
    uint16_t d16 = (uint16_t)dlen;
    memcpy(out + 0x00, &ver, 2);
    memcpy(out + 0x02, &sz16, 2);
    memcpy(out + 0x04, &priority, 2);
    memcpy(out + 0x06, &flags, 2);
    memcpy(out + 0x08, &qpc_init, 8);
    memcpy(out + 0x10, &qpc_input, 8);
    memcpy(out + 0x18, &intended_ms, 4);
    memcpy(out + 0x1c, &details_hash, 4);
    memcpy(out + 0x20, &guid_off, 2);
    memcpy(out + 0x22, &name_off, 2);
    memcpy(out + 0x24, &n16, 2);
    memcpy(out + 0x26, &det_off, 2);
    memcpy(out + 0x28, &d16, 2);
    memcpy(out + guid_off, guid, 16);
    memcpy(out + name_off, name, (nlen + 1u) * 2u);
    memcpy(out + det_off, details, (dlen + 1u) * 2u);
    return total;
}

static size_t pack_touch_begin(
    uint8_t *out,
    uint64_t unique_key,
    uint16_t w,
    uint16_t h,
    uint32_t app_type,
    uint32_t lib_type,
    const WCHAR *app_id
) {
    size_t alen = wcslen(app_id);
    uint16_t app_off = 0x20u;
    size_t total = (size_t)app_off + (alen + 1u) * 2u;
    memset(out, 0, total);
    uint16_t sz16 = (uint16_t)total;
    uint16_t a16 = (uint16_t)alen;
    memcpy(out + 0x00, &unique_key, 8);
    memcpy(out + 0x08, &sz16, 2);
    memcpy(out + 0x0a, &w, 2);
    memcpy(out + 0x0c, &h, 2);
    memcpy(out + 0x10, &app_type, 4);
    memcpy(out + 0x14, &lib_type, 4);
    memcpy(out + 0x18, &app_off, 2);
    memcpy(out + 0x1a, &a16, 2);
    memcpy(out + app_off, app_id, (alen + 1u) * 2u);
    return total;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(w32u != NULL && adv != NULL);

    BIND(w32u, NtDCompositionCreateChannel, PFN_NtDCompositionCreateChannel);
    BIND(w32u, NtDCompositionDestroyChannel, PFN_NtDCompositionDestroyChannel);
    BIND(w32u, NtDCompositionTelemetryAnimationScenarioBegin, PFN_NtDCompositionTelemetryAnimationScenarioBegin);
    BIND(w32u, NtDCompositionTelemetryAnimationScenarioReference, PFN_NtDCompositionTelemetryAnimationScenarioReference);
    BIND(w32u, NtDCompositionTelemetryAnimationScenarioUnreference, PFN_NtDCompositionTelemetryAnimationScenarioUnreference);
    BIND(w32u, NtDCompositionTelemetrySetApplicationId, PFN_NtDCompositionTelemetrySetApplicationId);
    BIND(w32u, NtDCompositionTelemetryTouchInteractionBegin, PFN_NtDCompositionTelemetryTouchInteractionBegin);
    BIND(w32u, NtDCompositionTelemetryTouchInteractionUpdate, PFN_NtDCompositionTelemetryTouchInteractionUpdate);
    BIND(w32u, NtDCompositionTelemetryTouchInteractionEnd, PFN_NtDCompositionTelemetryTouchInteractionEnd);

    BIND(adv, StartTraceW, PFN_StartTraceW);
    BIND(adv, EnableTraceEx2, PFN_EnableTraceEx2);
    BIND(adv, FlushTraceW, PFN_FlushTraceW);
    BIND(adv, StopTraceW, PFN_StopTraceW);
    BIND(adv, OpenTraceW, PFN_OpenTraceW);
    BIND(adv, ProcessTrace, PFN_ProcessTrace);
    BIND(adv, CloseTrace, PFN_CloseTrace);
    BIND(adv, EventActivityIdControl, PFN_EventActivityIdControl);
    BIND(adv, EnumerateTraceGuidsEx, PFN_EnumerateTraceGuidsEx);

    HANDLE ch = NULL;
    SIZE_T ch_sz = 0x1000u;
    void *ch_map = NULL;
    CHECK(pNtDCompositionTelemetryAnimationScenarioBegin(0, 0, NULL) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionCreateChannel(&ch, &ch_sz, &ch_map) == STATUS_SUCCESS_VAL);
    CHECK(ch != NULL);
    ULONG cid = (ULONG)(uintptr_t)ch;

    // 1. Positive end-to-end ETW schema & correlation test with active listeners.
    GUID prev_act;
    memset(&prev_act, 0, sizeof(prev_act));
    CHECK(pEventActivityIdControl(1u, &prev_act) == 0u);
    GUID caller_act = GUID_CALLER_ACTIVITY;
    CHECK(pEventActivityIdControl(2u, &caller_act) == 0u);

    uint8_t props_buf[512];
    init_props(props_buf, sizeof(props_buf));
    EVENT_TRACE_PROPERTIES *props = (EVENT_TRACE_PROPERTIES *)props_buf;
    TRACEHANDLE session = 0;
    CHECK(pStartTraceW(&session, L"zero-tgl110-full", props) == 0u);
    CHECK(pEnableTraceEx2(session, &GUID_DWM_CORE, 1u, 5u, ~0ULL, 0ULL, 0u, NULL) == 0u);
    CHECK(pEnableTraceEx2(session, &GUID_DCOMP, 1u, 5u, ~0ULL, 0ULL, 0u, NULL) == 0u);
    CHECK(pEnableTraceEx2(session, &GUID_WINDOWS_DWM_CORE_TLG, 1u, 5u, ~0ULL, 0ULL, 0u, NULL) == 0u);
    CHECK(pEnableTraceEx2(session, &GUID_DWM_INTERACTION_TLG, 1u, 5u, ~0ULL, 0ULL, 0u, NULL) == 0u);

    TRACE_CAPTURE cap;
    memset(&cap, 0, sizeof(cap));
    EVENT_TRACE_LOGFILEW logfile;
    memset(&logfile, 0, sizeof(logfile));
    logfile.LoggerName = L"zero-tgl110-full";
    logfile.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    logfile.EventRecordCallback = full_capture_cb;
    logfile.Context = &cap;
    TRACEHANDLE reader = pOpenTraceW(&logfile);
    CHECK(reader != INVALID_PROCESSTRACE_HANDLE);

    SetLastError(0x1100ABCDu);

    // Odd-aligned SetApplicationId.
    const WCHAR app_id[] = L"Contoso.ZeroTgl110";
    uint8_t app_odd[sizeof(app_id) + 2];
    memset(app_odd, 0x5Au, sizeof(app_odd));
    memcpy(app_odd + 1, app_id, sizeof(app_id));
    CHECK(pNtDCompositionTelemetrySetApplicationId(
              cid, sizeof(app_id), (const WCHAR *)(app_odd + 1)) == STATUS_SUCCESS_VAL);
    CHECK(GetLastError() == 0x1100ABCDu);

    // AnimationScenario Begin (8-byte aligned) -> Reference (odd) -> Unreference (odd).
    LARGE_INTEGER qpc;
    QueryPerformanceCounter(&qpc);
    GUID scen_guid = {
        0xa1b2c3d4u, 0x0506u, 0x0708u, {0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80}
    };
    uint64_t anim_aligned[32];
    size_t anim_len = pack_animation_begin(
        (uint8_t *)anim_aligned,
        &scen_guid,
        L"ScrollBounce",
        L"ListView",
        2u,
        1u,
        (uint64_t)qpc.QuadPart,
        (uint64_t)qpc.QuadPart,
        250u,
        0x12345678u);
    CHECK(pNtDCompositionTelemetryAnimationScenarioBegin(
              cid, anim_len, anim_aligned) == STATUS_SUCCESS_VAL);

    uint8_t odd_guid[18];
    memset(odd_guid, 0xCCu, sizeof(odd_guid));
    memcpy(odd_guid + 1, &scen_guid, 16);
    uint8_t odd_key[10];
    uint64_t anim_key = 0xDEADBEEFCAFE0001ULL;
    memset(odd_key, 0xDDu, sizeof(odd_key));
    memcpy(odd_key + 1, &anim_key, 8);
    CHECK(pNtDCompositionTelemetryAnimationScenarioReference(
              cid, (const GUID *)(odd_guid + 1), (const uint64_t *)(odd_key + 1)) ==
          STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioUnreference(
              cid, (const GUID *)(odd_guid + 1), (const uint64_t *)(odd_key + 1)) ==
          STATUS_SUCCESS_VAL);

    // TouchInteraction Begin (8-byte aligned) -> Update (odd) -> End (odd).
    uint64_t touch_aligned[32];
    size_t touch_len = pack_touch_begin(
        (uint8_t *)touch_aligned,
        TEST_TOUCH_KEY,
        1920u,
        1080u,
        1u,
        2u,
        L"Contoso.TouchGuest");
    CHECK(pNtDCompositionTelemetryTouchInteractionBegin(
              cid, touch_len, touch_aligned) == STATUS_SUCCESS_VAL);

    uint8_t upd_odd[0x40 + 2];
    memset(upd_odd, 0xEEu, sizeof(upd_odd));
    memset(upd_odd + 1, 0, 0x40);
    uint64_t q = (uint64_t)qpc.QuadPart;
    uint32_t input_type = 2u;
    uint16_t touch_pts = 1u;
    uint32_t m_frame = 7u;
    uint32_t p_frame = 9u;
    memcpy(upd_odd + 1 + 0x00, &TEST_TOUCH_KEY, 8);
    memcpy(upd_odd + 1 + 0x08, &q, 8);
    memcpy(upd_odd + 1 + 0x10, &q, 8);
    memcpy(upd_odd + 1 + 0x18, &q, 8);
    memcpy(upd_odd + 1 + 0x20, &input_type, 4);
    memcpy(upd_odd + 1 + 0x24, &touch_pts, 2);
    memcpy(upd_odd + 1 + 0x28, &m_frame, 4);
    memcpy(upd_odd + 1 + 0x2c, &p_frame, 4);
    CHECK(pNtDCompositionTelemetryTouchInteractionUpdate(
              cid, 0x40u, upd_odd + 1) == STATUS_SUCCESS_VAL);

    CHECK(GetLastError() == 0x1100ABCDu);
    typedef LONG (WINAPI *CommitChannel)(HANDLE, ULONG *, BYTE *, BYTE, HANDLE);
    typedef HRESULT (WINAPI *CreateDevice)(void *, const GUID *, void **);
    typedef HRESULT (WINAPI *CommitDevice)(void *);
    typedef ULONG (WINAPI *ReleaseDevice)(void *);
    static const GUID device_iid = {0xc37ea93a, 0xe7aa, 0x450d,
        {0xb1, 0x6f, 0x97, 0x46, 0xcb, 0x04, 0x07, 0xf3}};
    HMODULE dc = LoadLibraryW(L"dcomp.dll");
    CommitChannel commit = (CommitChannel)(void *)GetProcAddress(w32u, "NtDCompositionCommitChannel");
    CreateDevice create = (CreateDevice)(void *)GetProcAddress(dc, "DCompositionCreateDevice");
    void *device = NULL;
    ULONG batch = 0;
    BYTE sync = 0;
    CHECK(commit && create && create(NULL, &device_iid, &device) == 0 && device);
    void **vt = *(void ***)device;
    CHECK(commit(ch, &batch, &sync, 0, NULL) == 0 && batch != 0);
    CHECK(((CommitDevice)vt[3])(device) == 0);
    ((ReleaseDevice)vt[2])(device);
    SetLastError(0x1100ABCDu);
    uint8_t end_odd[10];
    memset(end_odd, 0xFFu, sizeof(end_odd));
    memcpy(end_odd + 1, &TEST_TOUCH_KEY, 8);
    CHECK(pNtDCompositionTelemetryTouchInteractionEnd(
              cid, (const uint64_t *)(end_odd + 1)) == STATUS_SUCCESS_VAL);
    CHECK(GetLastError() == 0x1100ABCDu);

    CHECK(pStopTraceW(session, NULL, props) == 0u);
    CHECK(pProcessTrace(&reader, 1u, NULL, NULL) == 0u);
    CHECK(pCloseTrace(reader) == 0u);
    CHECK(cap.failed_check == 0);
    CHECK(cap.seen_mask == (7u | (1u << 7) | (1u << 9) | (1u << 11)));

    // 2. Active-listener gating + level filtering + telemetry group routing.
    init_props(props_buf, sizeof(props_buf));
    TRACEHANDLE gate_session = 0;
    CHECK(pStartTraceW(&gate_session, L"zero-tgl110-gate", props) == 0u);
    GUID g2 = {0x90909090u, 0x1111u, 0x2222u, {1, 2, 3, 4, 5, 6, 7, 8}};
    uint64_t k2 = 0x55556666ULL;
    CHECK(pNtDCompositionTelemetryAnimationScenarioReference(cid, &g2, &k2) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioUnreference(cid, &g2, &k2) == STATUS_SUCCESS_VAL);
    CHECK(pFlushTraceW(gate_session, NULL, props) == 0u);
    CHECK(props->BuffersWritten == 0u);

    CHECK(pEnableTraceEx2(gate_session, &GUID_DWM_CORE, 1u, 4u, ~0ULL, 0ULL, 0u, NULL) == 0u);
    ENABLE_TRACE_PARAMETERS gparams;
    memset(&gparams, 0, sizeof(gparams));
    gparams.Version = 2u;
    gparams.EnableProperty = EVENT_ENABLE_PROPERTY_PROVIDER_GROUP;
    CHECK(pEnableTraceEx2(
              gate_session, &GUID_TELEMETRY_GROUP, 1u, 5u, ~0ULL, 0ULL, 0u, &gparams) == 0u);

    TRACE_CAPTURE fcap;
    memset(&fcap, 0, sizeof(fcap));
    memset(&logfile, 0, sizeof(logfile));
    logfile.LoggerName = L"zero-tgl110-gate";
    logfile.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    logfile.EventRecordCallback = filtered_capture_cb;
    logfile.Context = &fcap;
    TRACEHANDLE freader = pOpenTraceW(&logfile);
    CHECK(freader != INVALID_PROCESSTRACE_HANDLE);

    GUID g3 = {0x91919191u, 0x1111u, 0x2222u, {1, 2, 3, 4, 5, 6, 7, 8}};
    CHECK(pNtDCompositionTelemetryAnimationScenarioReference(cid, &g3, &k2) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioUnreference(cid, &g3, &k2) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionTelemetryTouchInteractionBegin(cid, touch_len, touch_aligned) == STATUS_SUCCESS_VAL);
    uint64_t repeated_touch = TEST_TOUCH_KEY;
    CHECK(pNtDCompositionTelemetryTouchInteractionEnd(cid, &repeated_touch) == STATUS_SUCCESS_VAL);
    CHECK(pStopTraceW(gate_session, NULL, props) == 0u);
    CHECK(pProcessTrace(&freader, 1u, NULL, NULL) == 0u);
    CHECK(pCloseTrace(freader) == 0u);
    CHECK(!fcap.saw_level4_perf && !fcap.saw_level4_ttff && !fcap.saw_level5_dwm);
    CHECK(!fcap.saw_group_tlg);

    // EnumerateTraceGuidsEx sees registered Microsoft-Windows-Dwm-Core provider.
    ULONG need = 0;
    CHECK(pEnumerateTraceGuidsEx(TraceGuidQueryInfo, (PVOID)&GUID_DWM_CORE, 16u, NULL, 0u, &need) ==
          ERROR_INSUFFICIENT_BUFFER);
    CHECK(need >= 24u);

    // 3. Parameter, alignment, and channel error checks.
    ULONG bogus_cid = 0x7FFFFFFEu;
    const void *p_misaligned = (const uint8_t *)anim_aligned + 2;

    CHECK(pNtDCompositionTelemetryAnimationScenarioBegin(cid, 0x30u, NULL) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioBegin(cid, 0x2eu, anim_aligned) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioBegin(cid, 0xf2u, anim_aligned) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioBegin(cid, 0x31u, anim_aligned) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioBegin(cid, 0x30u, p_misaligned) == STATUS_DATATYPE_MISALIGNMENT_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioBegin(bogus_cid, 0x30u, anim_aligned) == STATUS_ACCESS_DENIED_VAL);

    CHECK(pNtDCompositionTelemetryAnimationScenarioReference(cid, NULL, &k2) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioReference(cid, &g2, NULL) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioReference(bogus_cid, &g2, &k2) == STATUS_ACCESS_DENIED_VAL);

    CHECK(pNtDCompositionTelemetryAnimationScenarioUnreference(cid, NULL, &k2) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioUnreference(cid, &g2, NULL) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioUnreference(bogus_cid, &g2, &k2) == STATUS_ACCESS_DENIED_VAL);

    CHECK(pNtDCompositionTelemetrySetApplicationId(cid, 0u, app_id) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetrySetApplicationId(cid, 3u, app_id) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetrySetApplicationId(cid, 0x12eu, app_id) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetrySetApplicationId(cid, 4u, NULL) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetrySetApplicationId(bogus_cid, 4u, app_id) == STATUS_ACCESS_DENIED_VAL);

    CHECK(pNtDCompositionTelemetryTouchInteractionBegin(cid, 0u, touch_aligned) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetryTouchInteractionBegin(cid, 0xc9u, touch_aligned) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetryTouchInteractionBegin(cid, 0x20u, NULL) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetryTouchInteractionBegin(cid, 0x20u, p_misaligned) == STATUS_DATATYPE_MISALIGNMENT_VAL);
    CHECK(pNtDCompositionTelemetryTouchInteractionBegin(bogus_cid, 0x20u, touch_aligned) == STATUS_ACCESS_DENIED_VAL);

    CHECK(pNtDCompositionTelemetryTouchInteractionUpdate(cid, 0x3fu, upd_odd + 1) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetryTouchInteractionUpdate(cid, 0x40u, NULL) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetryTouchInteractionUpdate(bogus_cid, 0x40u, upd_odd + 1) == STATUS_ACCESS_DENIED_VAL);

    CHECK(pNtDCompositionTelemetryTouchInteractionEnd(cid, NULL) == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDCompositionTelemetryTouchInteractionEnd(bogus_cid, &k2) == STATUS_ACCESS_DENIED_VAL);

    // 4. Guard-page straddle tests (0x4000 stride) for all 7 syscalls.
    uint8_t *pair = (uint8_t *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    uint8_t *boundary = pair + PAGE_STRIDE;

    CHECK(pNtDCompositionTelemetryAnimationScenarioBegin(cid, 0x30u, boundary - 0x10) ==
          STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioReference(
              cid, (const GUID *)(boundary - 8), &k2) == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioReference(
              cid, &g2, (const uint64_t *)(boundary - 4)) == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionTelemetryAnimationScenarioUnreference(
              cid, (const GUID *)(boundary - 8), &k2) == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionTelemetrySetApplicationId(
              cid, 0x10u, (const WCHAR *)(boundary - 8)) == STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionTelemetryTouchInteractionBegin(cid, 0x20u, boundary - 0x10) ==
          STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionTelemetryTouchInteractionUpdate(cid, 0x40u, boundary - 0x20) ==
          STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionTelemetryTouchInteractionEnd(
              cid, (const uint64_t *)(boundary - 4)) == STATUS_ACCESS_VIOLATION_VAL);

    // Also verify PAGE_GUARD straddle returns STATUS_ACCESS_VIOLATION without crashing.
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_READWRITE | PAGE_GUARD, &old_prot));
    CHECK(pNtDCompositionTelemetryTouchInteractionUpdate(cid, 0x40u, boundary - 0x20) ==
          STATUS_ACCESS_VIOLATION_VAL);
    CHECK(pNtDCompositionTelemetrySetApplicationId(
              cid, 0x10u, (const WCHAR *)(boundary - 8)) == STATUS_ACCESS_VIOLATION_VAL);

    CHECK(VirtualFree(pair, 0u, MEM_RELEASE));
    CHECK(pNtDCompositionDestroyChannel(ch) == STATUS_SUCCESS_VAL);
    CHECK(pNtDCompositionTelemetryTouchInteractionEnd(cid, &k2) == STATUS_ACCESS_DENIED_VAL);

    CHECK(pEventActivityIdControl(2u, &prev_act) == 0u);
    puts("PASS zero_tgl110");
    return 0;
}
