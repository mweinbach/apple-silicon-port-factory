// Dynamic Win64 guest test for verified guest-local wevtapi.dll retail exports:
//   EvtIntAssertConfig                   (#20, RVA 0x18e0, [MS-EVEN6] Opnum 15)
//   EvtIntRetractConfig                  (#27, RVA 0x19a0, [MS-EVEN6] Opnum 16)
//   EvtIntReportEventAndSourceAsync      (#26 -> ntdll #100, RVA 0xfb650)

// (EvtSetObjectArrayProperty #2 RVA 0x2bb60 is withheld: retail Windows
// unconditionally fails with ERROR_CALL_NOT_IMPLEMENTED.)
//
// Strictly guest-local: isolates HKLM onto a private HKEY_USERS subtree via
// RegOverridePredefKey, exercises direct candidate probes first, odd-aligned
// inputs with sentinel canaries, PAGE_NOACCESS guard pages, real-time ETW
// consumer delivery, and wevtapi event/channel/publisher consumers, then cleans
// up all temporary files, channels, and registry state before exiting.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define BIND(mod, type, name)                                     \
    type p_##name = (type)(void *)GetProcAddress((mod), #name);   \
    CHECK(p_##name != NULL)

#define PAGE_STRIDE 0x4000u

#ifndef ERROR_EVT_CHANNEL_NOT_FOUND
#define ERROR_EVT_CHANNEL_NOT_FOUND 15007u
#endif
#ifndef ERROR_NO_MORE_ITEMS
#define ERROR_NO_MORE_ITEMS 259u
#endif

#define LOCAL_EVT_RPC_LOGIN                     1u
#define LOCAL_EVT_QUERY_CHANNEL_PATH            1u
#define LOCAL_EVT_RENDER_CONTEXT_SYSTEM         1u
#define LOCAL_EVT_RENDER_EVENT_VALUES           0u
#define LOCAL_EVT_RENDER_EVENT_XML              1u
#define LOCAL_EVT_LOG_NUMBER_OF_LOG_RECORDS     5u

#define LOCAL_EVT_CH_ENABLED                    0u
#define LOCAL_EVT_CH_ISOLATION                  1u
#define LOCAL_EVT_CH_TYPE                       2u
#define LOCAL_EVT_CH_OWNING_PUBLISHER           3u
#define LOCAL_EVT_CH_ACCESS                     5u
#define LOCAL_EVT_CH_RETENTION                  6u
#define LOCAL_EVT_CH_AUTO_BACKUP                7u
#define LOCAL_EVT_CH_MAX_SIZE                   8u
#define LOCAL_EVT_CH_LOG_FILE_PATH              9u
#define LOCAL_EVT_CH_LEVEL                      10u
#define LOCAL_EVT_CH_KEYWORDS                   11u

#define LOCAL_EVT_PUB_CHANNEL_REFERENCES        6u
#define LOCAL_EVT_PUB_CHANNEL_REF_PATH          7u

#define LOCAL_EVT_FMT_EVENT                     1u
#define LOCAL_EVT_FMT_LEVEL                     2u
#define LOCAL_EVT_FMT_KEYWORD                   5u
#define LOCAL_EVT_FMT_CHANNEL                   6u
#define LOCAL_EVT_FMT_PROVIDER                  7u

#define LOCAL_EVT_VAR_STRING                    1u
#define LOCAL_EVT_VAR_UINT16                    6u
#define LOCAL_EVT_VAR_UINT32                    8u
#define LOCAL_EVT_VAR_UINT64                    10u
#define LOCAL_EVT_VAR_BOOLEAN                   13u
#define LOCAL_EVT_VAR_EVT_HANDLE                32u

#define LOCAL_EVENTLOG_ERROR_TYPE               1u
#define LOCAL_EVENTLOG_WARNING_TYPE             2u
#define LOCAL_EVENTLOG_INFORMATION_TYPE         4u
#define LOCAL_EVENTLOG_AUDIT_SUCCESS            8u
#define LOCAL_EVENTLOG_AUDIT_FAILURE            16u

#define LOCAL_ETW_TRACE_REALTIME                0x00000100u
#define LOCAL_ETW_TRACE_EVENT_RECORD            0x10000000u
#define LOCAL_WNODE_FLAG_TRACED_GUID            0x00020000u
#define LOCAL_WINEVENT_KEYWORD_CLASSIC          0x8000000000000000ULL

typedef struct _LOCAL_EVT_VARIANT {
    UINT64 val;
    DWORD  Count;
    DWORD  Type;
} LOCAL_EVT_VARIANT;
_Static_assert(sizeof(LOCAL_EVT_VARIANT) == 16, "EVT_VARIANT size");

// Candidate wevtapi.dll exports under test
typedef BOOL (WINAPI *fn_EvtIntAssertConfig)(HANDLE, LPCWSTR, DWORD);
typedef BOOL (WINAPI *fn_EvtIntRetractConfig)(HANDLE, LPCWSTR, DWORD);
typedef BOOL (WINAPI *fn_EvtIntReportEventAndSourceAsync)(
    UINT64, LPCWSTR, WORD, WORD, DWORD, const void *, WORD, DWORD, const LPCWSTR *, const void *);
// Existing wevtapi.dll consumers
typedef HANDLE (WINAPI *fn_EvtOpenSession)(DWORD, void *, DWORD, DWORD);
typedef BOOL   (WINAPI *fn_EvtClose)(HANDLE);
typedef HANDLE (WINAPI *fn_EvtOpenChannelEnum)(HANDLE, DWORD);
typedef BOOL   (WINAPI *fn_EvtNextChannelPath)(HANDLE, DWORD, LPWSTR, DWORD *);
typedef HANDLE (WINAPI *fn_EvtOpenChannelConfig)(HANDLE, LPCWSTR, DWORD);
typedef BOOL   (WINAPI *fn_EvtGetChannelConfigProperty)(
    HANDLE, DWORD, DWORD, DWORD, LOCAL_EVT_VARIANT *, DWORD *);
typedef HANDLE (WINAPI *fn_EvtOpenPublisherEnum)(HANDLE, DWORD);
typedef BOOL   (WINAPI *fn_EvtNextPublisherId)(HANDLE, DWORD, LPWSTR, DWORD *);
typedef HANDLE (WINAPI *fn_EvtOpenPublisherMetadata)(HANDLE, LPCWSTR, LPCWSTR, DWORD, DWORD);
typedef BOOL   (WINAPI *fn_EvtGetPublisherMetadataProperty)(
    HANDLE, DWORD, DWORD, DWORD, LOCAL_EVT_VARIANT *, DWORD *);
typedef BOOL   (WINAPI *fn_EvtGetObjectArraySize)(HANDLE, DWORD *);
typedef BOOL   (WINAPI *fn_EvtGetObjectArrayProperty)(
    HANDLE, DWORD, DWORD, DWORD, DWORD, LOCAL_EVT_VARIANT *, DWORD *);
typedef HANDLE (WINAPI *fn_EvtOpenLog)(HANDLE, LPCWSTR, DWORD);
typedef BOOL   (WINAPI *fn_EvtGetLogInfo)(HANDLE, DWORD, DWORD, LOCAL_EVT_VARIANT *, DWORD *);
typedef HANDLE (WINAPI *fn_EvtQuery)(HANDLE, LPCWSTR, LPCWSTR, DWORD);
typedef BOOL   (WINAPI *fn_EvtNext)(HANDLE, DWORD, HANDLE *, DWORD, DWORD, DWORD *);
typedef HANDLE (WINAPI *fn_EvtCreateRenderContext)(DWORD, const LPCWSTR *, DWORD);
typedef BOOL   (WINAPI *fn_EvtRender)(HANDLE, HANDLE, DWORD, DWORD, void *, DWORD *, DWORD *);
typedef BOOL   (WINAPI *fn_EvtFormatMessage)(
    HANDLE, HANDLE, DWORD, DWORD, const LOCAL_EVT_VARIANT *, DWORD, DWORD, LPWSTR, DWORD *);

// advapi32.dll registry & ETW helpers
typedef LONG   (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG   (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG   (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG   (WINAPI *fn_RegOverridePredefKey)(HKEY, HKEY);
typedef LONG   (WINAPI *fn_RegCloseKey)(HKEY);

typedef ULONG  (WINAPI *fn_EventRegister)(const BYTE *, void *, void *, UINT64 *);
typedef ULONG  (WINAPI *fn_EventUnregister)(UINT64);
typedef ULONG  (WINAPI *fn_StartTraceW)(UINT64 *, LPCWSTR, BYTE *);
typedef ULONG  (WINAPI *fn_StopTraceW)(UINT64, LPCWSTR, BYTE *);
typedef ULONG  (WINAPI *fn_EnableTraceEx)(
    const BYTE *, const BYTE *, UINT64, ULONG, BYTE, UINT64, UINT64, ULONG, const BYTE *);
typedef UINT64 (WINAPI *fn_OpenTraceW)(BYTE *);
typedef ULONG  (WINAPI *fn_ProcessTrace)(const UINT64 *, ULONG, const UINT64 *, const UINT64 *);
typedef ULONG  (WINAPI *fn_CloseTrace)(UINT64);

static fn_RegCreateKeyExW      g_RegCreateKeyExW;
static fn_RegSetValueExW       g_RegSetValueExW;
static fn_RegDeleteTreeW       g_RegDeleteTreeW;
static fn_RegOverridePredefKey g_RegOverridePredefKey;
static fn_RegCloseKey          g_RegCloseKey;

static fn_EvtOpenChannelEnum   g_EvtOpenChannelEnum;
static fn_EvtNextChannelPath   g_EvtNextChannelPath;
static fn_EvtOpenPublisherEnum g_EvtOpenPublisherEnum;
static fn_EvtNextPublisherId   g_EvtNextPublisherId;
static fn_EvtClose             g_EvtClose;

static WORD rd16(const BYTE *p) {
    WORD v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static DWORD rd32(const BYTE *p) {
    DWORD v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static UINT64 rd64(const BYTE *p) {
    UINT64 v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr32(BYTE *p, size_t off, DWORD v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wrptr(BYTE *p, size_t off, const void *v) {
    uintptr_t u = (uintptr_t)v;
    memcpy(p + off, &u, sizeof(u));
}

static int set_reg_sz(const WCHAR *subkey, const WCHAR *name, const WCHAR *val) {
    HKEY h = NULL;
    DWORD disp = 0;
    if (g_RegCreateKeyExW(HKEY_LOCAL_MACHINE, subkey, 0, NULL, 0, KEY_ALL_ACCESS,
                          NULL, &h, &disp) != ERROR_SUCCESS) {
        return 0;
    }
    DWORD bytes = (DWORD)((wcslen(val) + 1u) * sizeof(WCHAR));
    LONG rc = g_RegSetValueExW(h, name, 0, REG_SZ, (const BYTE *)val, bytes);
    g_RegCloseKey(h);
    return rc == ERROR_SUCCESS;
}

static int set_reg_dword(const WCHAR *subkey, const WCHAR *name, DWORD val) {
    HKEY h = NULL;
    DWORD disp = 0;
    if (g_RegCreateKeyExW(HKEY_LOCAL_MACHINE, subkey, 0, NULL, 0, KEY_ALL_ACCESS,
                          NULL, &h, &disp) != ERROR_SUCCESS) {
        return 0;
    }
    LONG rc = g_RegSetValueExW(h, name, 0, REG_DWORD, (const BYTE *)&val, sizeof(val));
    g_RegCloseKey(h);
    return rc == ERROR_SUCCESS;
}

static int set_reg_qword(const WCHAR *subkey, const WCHAR *name, UINT64 val) {
    HKEY h = NULL;
    DWORD disp = 0;
    if (g_RegCreateKeyExW(HKEY_LOCAL_MACHINE, subkey, 0, NULL, 0, KEY_ALL_ACCESS,
                          NULL, &h, &disp) != ERROR_SUCCESS) {
        return 0;
    }
    LONG rc = g_RegSetValueExW(h, name, 0, REG_QWORD, (const BYTE *)&val, sizeof(val));
    g_RegCloseKey(h);
    return rc == ERROR_SUCCESS;
}

static int channel_in_enum(const WCHAR *target) {
    HANDLE h = g_EvtOpenChannelEnum(NULL, 0u);
    if (!h) return -1;
    WCHAR buf[512];
    DWORD used = 0;
    int found = 0;
    while (g_EvtNextChannelPath(h, 512u, buf, &used)) {
        if (wcscmp(buf, target) == 0) {
            found = 1;
        }
    }
    g_EvtClose(h);
    return found;
}

static int publisher_in_enum(const WCHAR *target) {
    HANDLE h = g_EvtOpenPublisherEnum(NULL, 0u);
    if (!h) return -1;
    WCHAR buf[512];
    DWORD used = 0;
    int found = 0;
    while (g_EvtNextPublisherId(h, 512u, buf, &used)) {
        if (wcscmp(buf, target) == 0) {
            found = 1;
        }
    }
    g_EvtClose(h);
    return found;
}

typedef struct _ETW_CAPTURE {
    int    count;
    BYTE   levels[4];
    WORD   tasks[4];
    UINT64 keywords[4];
    WORD   lengths[4];
    BYTE   payloads[4][512];
} ETW_CAPTURE;

static void WINAPI etw_record_cb(const BYTE *record) {
    if (!record) return;
    uintptr_t ctx_addr = (uintptr_t)rd64(record + 104u);
    ETW_CAPTURE *cap = (ETW_CAPTURE *)ctx_addr;
    if (!cap || cap->count >= 4) return;
    int idx = cap->count++;
    cap->levels[idx]   = record[44u];
    cap->tasks[idx]    = rd16(record + 46u);
    cap->keywords[idx] = rd64(record + 48u);
    WORD dlen = rd16(record + 86u);
    cap->lengths[idx] = dlen;
    const BYTE *dptr = (const BYTE *)(uintptr_t)rd64(record + 96u);
    if (dptr && dlen > 0u) {
        WORD copy_n = dlen <= 512u ? dlen : 512u;
        memcpy(cap->payloads[idx], dptr, copy_n);
    }
}

int main(void) {
    HMODULE k32  = GetModuleHandleW(L"kernel32.dll");
    HMODULE wevt = LoadLibraryW(L"wevtapi.dll");
    HMODULE adv  = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && wevt != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(wevt) && is_port_builtin(adv));

    // Bind candidate exports and verify distinct entry points.
    BIND(wevt, fn_EvtIntAssertConfig,                   EvtIntAssertConfig);
    BIND(wevt, fn_EvtIntRetractConfig,                  EvtIntRetractConfig);
    BIND(wevt, fn_EvtIntReportEventAndSourceAsync,      EvtIntReportEventAndSourceAsync);
    CHECK((void *)p_EvtIntAssertConfig != (void *)p_EvtIntRetractConfig);
    CHECK((void *)p_EvtIntAssertConfig != (void *)p_EvtIntReportEventAndSourceAsync);

    // Direct candidate probes FIRST (before any registry, file, or ETW setup).
    SetLastError(ERROR_SUCCESS);
    CHECK(p_EvtIntAssertConfig(NULL, L"Evt137DirectProbe", 2u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(ERROR_SUCCESS);
    CHECK(p_EvtIntRetractConfig(NULL, L"Evt137DirectProbe", 2u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(ERROR_SUCCESS);
    CHECK(p_EvtIntReportEventAndSourceAsync(
              0ULL, NULL, LOCAL_EVENTLOG_INFORMATION_TYPE, 0u, 1u, NULL, 0u, 0u, NULL, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Bind existing wevtapi and advapi32 consumers/helpers.
    BIND(wevt, fn_EvtOpenSession,                  EvtOpenSession);
    BIND(wevt, fn_EvtClose,                        EvtClose);
    BIND(wevt, fn_EvtOpenChannelEnum,              EvtOpenChannelEnum);
    BIND(wevt, fn_EvtNextChannelPath,              EvtNextChannelPath);
    BIND(wevt, fn_EvtOpenChannelConfig,            EvtOpenChannelConfig);
    BIND(wevt, fn_EvtGetChannelConfigProperty,     EvtGetChannelConfigProperty);
    BIND(wevt, fn_EvtOpenPublisherEnum,            EvtOpenPublisherEnum);
    BIND(wevt, fn_EvtNextPublisherId,              EvtNextPublisherId);
    BIND(wevt, fn_EvtOpenPublisherMetadata,        EvtOpenPublisherMetadata);
    BIND(wevt, fn_EvtGetPublisherMetadataProperty, EvtGetPublisherMetadataProperty);
    BIND(wevt, fn_EvtGetObjectArraySize,           EvtGetObjectArraySize);
    BIND(wevt, fn_EvtGetObjectArrayProperty,       EvtGetObjectArrayProperty);
    BIND(wevt, fn_EvtOpenLog,                      EvtOpenLog);
    BIND(wevt, fn_EvtGetLogInfo,                   EvtGetLogInfo);
    BIND(wevt, fn_EvtQuery,                        EvtQuery);
    BIND(wevt, fn_EvtNext,                         EvtNext);
    BIND(wevt, fn_EvtCreateRenderContext,          EvtCreateRenderContext);
    BIND(wevt, fn_EvtRender,                       EvtRender);
    BIND(wevt, fn_EvtFormatMessage,                EvtFormatMessage);

    BIND(adv,  fn_RegCreateKeyExW,                 RegCreateKeyExW);
    BIND(adv,  fn_RegSetValueExW,                  RegSetValueExW);
    BIND(adv,  fn_RegDeleteTreeW,                  RegDeleteTreeW);
    BIND(adv,  fn_RegOverridePredefKey,            RegOverridePredefKey);
    BIND(adv,  fn_RegCloseKey,                     RegCloseKey);

    BIND(adv,  fn_EventRegister,                   EventRegister);
    BIND(adv,  fn_EventUnregister,                 EventUnregister);
    BIND(adv,  fn_StartTraceW,                     StartTraceW);
    BIND(adv,  fn_StopTraceW,                      StopTraceW);
    BIND(adv,  fn_EnableTraceEx,                   EnableTraceEx);
    BIND(adv,  fn_OpenTraceW,                      OpenTraceW);
    BIND(adv,  fn_ProcessTrace,                    ProcessTrace);
    BIND(adv,  fn_CloseTrace,                      CloseTrace);

    g_RegCreateKeyExW      = p_RegCreateKeyExW;
    g_RegSetValueExW       = p_RegSetValueExW;
    g_RegDeleteTreeW       = p_RegDeleteTreeW;
    g_RegOverridePredefKey = p_RegOverridePredefKey;
    g_RegCloseKey          = p_RegCloseKey;

    g_EvtOpenChannelEnum   = p_EvtOpenChannelEnum;
    g_EvtNextChannelPath   = p_EvtNextChannelPath;
    g_EvtOpenPublisherEnum = p_EvtOpenPublisherEnum;
    g_EvtNextPublisherId   = p_EvtNextPublisherId;
    g_EvtClose             = p_EvtClose;

    // Isolate HKEY_LOCAL_MACHINE onto a private HKEY_USERS subtree.
    DWORD pid = GetCurrentProcessId();
    WCHAR hive_name[64];
    swprintf(hive_name, 64, L"Evt137GuestHKLM_%lu", (unsigned long)pid);
    HKEY h_root = NULL;
    DWORD disp = 0;
    CHECK(g_RegCreateKeyExW(HKEY_USERS, hive_name, 0, NULL, 0, KEY_ALL_ACCESS,
                            NULL, &h_root, &disp) == ERROR_SUCCESS);
    CHECK(h_root != NULL);
    CHECK(g_RegOverridePredefKey(HKEY_LOCAL_MACHINE, h_root) == ERROR_SUCCESS);
    CHECK(g_RegCloseKey(h_root) == ERROR_SUCCESS);

    HANDLE sess = p_EvtOpenSession(LOCAL_EVT_RPC_LOGIN, NULL, 0u, 0u);
    CHECK(sess != NULL);

    // Guard-page allocation reused across all 4 exports.
    BYTE *guard_region = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_region != NULL);
    BYTE *guard_page = guard_region + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != 0);

    // ----------------------------------------------------------------------
    // 1. EvtIntAssertConfig / EvtIntRetractConfig: Channel mode (Flags == 0)
    // ----------------------------------------------------------------------
    {
        // Negative validation & guard checks.
        CHECK(p_EvtIntAssertConfig(sess, NULL, 0u) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(p_EvtIntRetractConfig(sess, NULL, 0u) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(p_EvtIntAssertConfig(sess, L"", 0u) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(p_EvtIntAssertConfig(sess, L"Bad\\Channel", 0u) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(p_EvtIntAssertConfig((HANDLE)(uintptr_t)0x1234, L"ValidChan", 0u) == FALSE &&
              GetLastError() == ERROR_INVALID_HANDLE);
        CHECK(p_EvtIntRetractConfig((HANDLE)(uintptr_t)0x1234, L"ValidChan", 0u) == FALSE &&
              GetLastError() == ERROR_INVALID_HANDLE);

        WCHAR overlong[514];
        for (int i = 0; i < 513; ++i) overlong[i] = L'C';
        overlong[513] = L'\0';
        CHECK(p_EvtIntAssertConfig(sess, overlong, 0u) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);

        WCHAR *unterm = (WCHAR *)(void *)(guard_page - 4u);
        unterm[0] = L'E';
        unterm[1] = L'V';
        CHECK(p_EvtIntAssertConfig(sess, (LPCWSTR)(const void *)guard_page, 0u) == FALSE &&
              GetLastError() == ERROR_NOACCESS);
        CHECK(p_EvtIntAssertConfig(sess, unterm, 0u) == FALSE &&
              GetLastError() == ERROR_NOACCESS);
        CHECK(p_EvtIntRetractConfig(sess, (LPCWSTR)(const void *)guard_page, 0u) == FALSE &&
              GetLastError() == ERROR_NOACCESS);

        // Out-of-range registry channel Type (> 3) must fail.
        const WCHAR *bad_type_key = L"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WINEVT\\Channels\\Evt137Guest/BadType";
        CHECK(set_reg_dword(bad_type_key, L"Type", 9u));
        CHECK(p_EvtIntAssertConfig(sess, L"Evt137Guest/BadType", 0u) == FALSE &&
              GetLastError() == ERROR_INVALID_PARAMETER);

        // Real guest WINEVT\Channels registry entry asserted via odd-aligned path.
        const WCHAR *ch_name = L"Evt137Guest/Operational";
        const WCHAR *ch_key  = L"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WINEVT\\Channels\\Evt137Guest/Operational";
        CHECK(set_reg_dword(ch_key, L"Enabled", 0u));
        CHECK(set_reg_dword(ch_key, L"Isolation", 1u));
        CHECK(set_reg_dword(ch_key, L"Type", 1u));
        CHECK(set_reg_sz(ch_key, L"OwningPublisher", L"Evt137GuestOwner"));
        CHECK(set_reg_sz(ch_key, L"ChannelAccess", L"O:BAG:SYD:(A;;0x1;;;WD)"));
        CHECK(set_reg_dword(ch_key, L"Retention", 1u));
        CHECK(set_reg_dword(ch_key, L"AutoBackup", 1u));
        CHECK(set_reg_qword(ch_key, L"MaxSize", 0x400000ULL));
        CHECK(set_reg_sz(ch_key, L"FileName", L"C:\\Temp\\evt137_guest.evtx"));
        CHECK(set_reg_dword(ch_key, L"Level", 3u));
        CHECK(set_reg_qword(ch_key, L"Keywords", 0x12345678ULL));

        BYTE odd_ch[128];
        memset(odd_ch, 0xA5, sizeof(odd_ch));
        size_t ch_bytes = (wcslen(ch_name) + 1u) * sizeof(WCHAR);
        memcpy(odd_ch + 1, ch_name, ch_bytes);
        LPCWSTR odd_ch_ptr = (LPCWSTR)(const void *)(odd_ch + 1);

        SetLastError(ERROR_INVALID_DATA);
        CHECK(p_EvtIntAssertConfig(sess, odd_ch_ptr, 0u) == TRUE);
        CHECK(GetLastError() == ERROR_SUCCESS);
        CHECK(odd_ch[0] == 0xA5u && odd_ch[1u + ch_bytes] == 0xA5u);

        // Consumers immediately observe the asserted channel and its metadata.
        CHECK(channel_in_enum(ch_name) == 1);
        CHECK(publisher_in_enum(L"Evt137GuestOwner") == 1);

        HANDLE cfg = p_EvtOpenChannelConfig(sess, odd_ch_ptr, 0u);
        CHECK(cfg != NULL);
        LOCAL_EVT_VARIANT v;
        DWORD used = 0;
        memset(&v, 0, sizeof(v));
        CHECK(p_EvtGetChannelConfigProperty(cfg, LOCAL_EVT_CH_ENABLED, 0u, 16u, &v, &used));
        CHECK(v.Type == LOCAL_EVT_VAR_BOOLEAN && v.val == 0ULL);
        CHECK(p_EvtGetChannelConfigProperty(cfg, LOCAL_EVT_CH_ISOLATION, 0u, 16u, &v, &used));
        CHECK(v.Type == LOCAL_EVT_VAR_UINT32 && v.val == 1ULL);
        CHECK(p_EvtGetChannelConfigProperty(cfg, LOCAL_EVT_CH_TYPE, 0u, 16u, &v, &used));
        CHECK(v.Type == LOCAL_EVT_VAR_UINT32 && v.val == 1ULL);
        CHECK(p_EvtGetChannelConfigProperty(cfg, LOCAL_EVT_CH_RETENTION, 0u, 16u, &v, &used));
        CHECK(v.val == 1ULL);
        CHECK(p_EvtGetChannelConfigProperty(cfg, LOCAL_EVT_CH_AUTO_BACKUP, 0u, 16u, &v, &used));
        CHECK(v.val == 1ULL);
        CHECK(p_EvtGetChannelConfigProperty(cfg, LOCAL_EVT_CH_MAX_SIZE, 0u, 16u, &v, &used));
        CHECK(v.Type == LOCAL_EVT_VAR_UINT64 && v.val == 0x400000ULL);
        CHECK(p_EvtGetChannelConfigProperty(cfg, LOCAL_EVT_CH_LEVEL, 0u, 16u, &v, &used));
        CHECK(v.val == 3ULL);
        CHECK(p_EvtGetChannelConfigProperty(cfg, LOCAL_EVT_CH_KEYWORDS, 0u, 16u, &v, &used));
        CHECK(v.val == 0x12345678ULL);

        BYTE str_buf[256];
        CHECK(p_EvtGetChannelConfigProperty(cfg, LOCAL_EVT_CH_OWNING_PUBLISHER, 0u, sizeof(str_buf),
                                            (LOCAL_EVT_VARIANT *)(void *)str_buf, &used));
        memcpy(&v, str_buf, sizeof(v));
        CHECK(v.Type == LOCAL_EVT_VAR_STRING && wcscmp((LPCWSTR)(uintptr_t)v.val, L"Evt137GuestOwner") == 0);

        CHECK(p_EvtGetChannelConfigProperty(cfg, LOCAL_EVT_CH_ACCESS, 0u, sizeof(str_buf),
                                            (LOCAL_EVT_VARIANT *)(void *)str_buf, &used));
        memcpy(&v, str_buf, sizeof(v));
        CHECK(wcscmp((LPCWSTR)(uintptr_t)v.val, L"O:BAG:SYD:(A;;0x1;;;WD)") == 0);

        CHECK(p_EvtGetChannelConfigProperty(cfg, LOCAL_EVT_CH_LOG_FILE_PATH, 0u, sizeof(str_buf),
                                            (LOCAL_EVT_VARIANT *)(void *)str_buf, &used));
        memcpy(&v, str_buf, sizeof(v));
        CHECK(wcscmp((LPCWSTR)(uintptr_t)v.val, L"C:\\Temp\\evt137_guest.evtx") == 0);
        CHECK(p_EvtClose(cfg));

        HANDLE pm = p_EvtOpenPublisherMetadata(sess, L"Evt137GuestOwner", NULL, 0u, 0u);
        CHECK(pm != NULL);
        CHECK(p_EvtGetPublisherMetadataProperty(pm, LOCAL_EVT_PUB_CHANNEL_REFERENCES, 0u, 16u, &v, &used));
        CHECK(v.Type == LOCAL_EVT_VAR_EVT_HANDLE);
        HANDLE arr_h = (HANDLE)(uintptr_t)v.val;
        DWORD cnt = 0;
        CHECK(p_EvtGetObjectArraySize(arr_h, &cnt) && cnt == 1u);
        CHECK(p_EvtGetObjectArrayProperty(arr_h, LOCAL_EVT_PUB_CHANNEL_REF_PATH, 0u, 0u,
                                          sizeof(str_buf), (LOCAL_EVT_VARIANT *)(void *)str_buf, &used));
        memcpy(&v, str_buf, sizeof(v));
        CHECK(wcscmp((LPCWSTR)(uintptr_t)v.val, ch_name) == 0);
        CHECK(p_EvtClose(arr_h));

        // Retract channel -> gone from enum, query fails, channel refs drop to 0.
        CHECK(p_EvtIntRetractConfig(sess, odd_ch_ptr, 0u) == TRUE);
        CHECK(GetLastError() == ERROR_SUCCESS);
        CHECK(channel_in_enum(ch_name) == 0);
        CHECK(p_EvtQuery(sess, odd_ch_ptr, NULL, LOCAL_EVT_QUERY_CHANNEL_PATH) == NULL);
        CHECK(GetLastError() == ERROR_EVT_CHANNEL_NOT_FOUND);

        // Idempotent retract on syntactically valid nonexistent channel succeeds (<60>).
        CHECK(p_EvtIntRetractConfig(sess, odd_ch_ptr, 0u) == TRUE);
        CHECK(GetLastError() == ERROR_SUCCESS);

        CHECK(p_EvtGetPublisherMetadataProperty(pm, LOCAL_EVT_PUB_CHANNEL_REFERENCES, 0u, 16u, &v, &used));
        HANDLE arr_h2 = (HANDLE)(uintptr_t)v.val;
        CHECK(p_EvtGetObjectArraySize(arr_h2, &cnt) && cnt == 0u);
        CHECK(p_EvtClose(arr_h2));
        CHECK(p_EvtClose(pm));
    }

    // ----------------------------------------------------------------------
    // 2. EvtIntAssertConfig / EvtIntRetractConfig: Publisher mode (Flags == 1)
    // ----------------------------------------------------------------------
    {
        WCHAR temp_dir[MAX_PATH];
        DWORD td_len = GetTempPathW(MAX_PATH, temp_dir);
        CHECK(td_len > 0u && td_len < MAX_PATH - 48u);
        if (temp_dir[td_len - 1u] != L'\\') {
            temp_dir[td_len] = L'\\';
            temp_dir[td_len + 1u] = L'\0';
        }
        WCHAR res_file[MAX_PATH];
        WCHAR missing_file[MAX_PATH];
        swprintf(res_file, MAX_PATH, L"%lsevt137_guest_res_%lu.dll", temp_dir, (unsigned long)pid);
        swprintf(missing_file, MAX_PATH, L"%lsevt137_guest_missing_%lu.dll", temp_dir, (unsigned long)pid);
        DeleteFileW(res_file);
        DeleteFileW(missing_file);

        const WCHAR *guid_s   = L"{13701370-aaaa-bbbb-cccc-111122223333}";
        const WCHAR *pub_name = L"Evt137GuestPub";
        const WCHAR *ch_name  = L"Evt137GuestPub/Admin";
        const WCHAR *pub_reg  = L"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WINEVT\\Publishers\\{13701370-aaaa-bbbb-cccc-111122223333}";
        const WCHAR *ch_reg   = L"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WINEVT\\Channels\\Evt137GuestPub/Admin";

        CHECK(set_reg_sz(pub_reg, NULL, pub_name));
        CHECK(set_reg_sz(pub_reg, L"ResourceFileName", missing_file));
        CHECK(set_reg_sz(ch_reg, L"OwningPublisher", guid_s));
        CHECK(set_reg_dword(ch_reg, L"Type", 0u));

        BYTE odd_pub[128];
        memset(odd_pub, 0x5Au, sizeof(odd_pub));
        memcpy(odd_pub + 1, pub_name, (wcslen(pub_name) + 1u) * sizeof(WCHAR));
        LPCWSTR odd_pub_ptr = (LPCWSTR)(const void *)(odd_pub + 1);

        // Missing ResourceFileName fails with ERROR_FILE_NOT_FOUND ([MS-EVEN6] <70>).
        CHECK(p_EvtIntAssertConfig(NULL, odd_pub_ptr, 1u) == FALSE);
        CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
        CHECK(channel_in_enum(ch_name) == 0);

        // Host POSIX path rejected with ERROR_INVALID_PARAMETER.
        CHECK(set_reg_sz(pub_reg, L"ResourceFileName", L"/tmp/forbidden_host_evt137.dll"));
        CHECK(p_EvtIntAssertConfig(NULL, odd_pub_ptr, 1u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        // Create real guest resource file -> AssertConfig succeeds and activates owned channel.
        HANDLE hf = CreateFileW(res_file, GENERIC_WRITE, 0u, NULL, CREATE_ALWAYS, 0u, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE);
        DWORD bw = 0;
        CHECK(WriteFile(hf, "MZ\0\0", 4u, &bw, NULL) && bw == 4u);
        CloseHandle(hf);

        CHECK(set_reg_sz(pub_reg, L"ResourceFileName", res_file));
        CHECK(p_EvtIntAssertConfig(NULL, odd_pub_ptr, 1u) == TRUE);
        CHECK(GetLastError() == ERROR_SUCCESS);
        CHECK(publisher_in_enum(pub_name) == 1);
        CHECK(channel_in_enum(ch_name) == 1);

        // Retract publisher -> owned channel and publisher removed.
        CHECK(p_EvtIntRetractConfig(NULL, odd_pub_ptr, 1u) == TRUE);
        CHECK(GetLastError() == ERROR_SUCCESS);
        CHECK(channel_in_enum(ch_name) == 0);
        CHECK(publisher_in_enum(pub_name) == 0);
        CHECK(p_EvtQuery(NULL, ch_name, NULL, LOCAL_EVT_QUERY_CHANNEL_PATH) == NULL);
        CHECK(GetLastError() == ERROR_EVT_CHANNEL_NOT_FOUND);

        DeleteFileW(res_file);
    }

    // ----------------------------------------------------------------------
    // 3. EvtIntReportEventAndSourceAsync: ETW + wevtapi consumers + guards
    // ----------------------------------------------------------------------
    {
        const WCHAR *ch_name  = L"Evt137GuestReportChan";
        const WCHAR *src_name = L"Evt137GuestReportSrc";
        const WCHAR *ch_reg   = L"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WINEVT\\Channels\\Evt137GuestReportChan";
        CHECK(set_reg_sz(ch_reg, L"OwningPublisher", src_name));
        CHECK(p_EvtIntAssertConfig(NULL, ch_name, 0u) == TRUE);

        // Negative parameter, invalid SID, invalid REGHANDLE, and guard-page checks.
        CHECK(p_EvtIntReportEventAndSourceAsync(0ULL, src_name, LOCAL_EVENTLOG_ERROR_TYPE, 0u, 1u,
                                                NULL, 1u, 0u, NULL, NULL) == FALSE &&
              GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(p_EvtIntReportEventAndSourceAsync(0ULL, src_name, LOCAL_EVENTLOG_ERROR_TYPE, 0u, 1u,
                                                NULL, 0u, 4u, NULL, NULL) == FALSE &&
              GetLastError() == ERROR_INVALID_PARAMETER);

        const BYTE bad_sid_rev[12] = { 2, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0 };
        CHECK(p_EvtIntReportEventAndSourceAsync(0ULL, src_name, LOCAL_EVENTLOG_ERROR_TYPE, 0u, 1u,
                                                bad_sid_rev, 0u, 0u, NULL, NULL) == FALSE &&
              GetLastError() == ERROR_INVALID_PARAMETER);
        const BYTE bad_sid_cnt[8] = { 1, 16, 0, 0, 0, 0, 0, 5 };
        CHECK(p_EvtIntReportEventAndSourceAsync(0ULL, src_name, LOCAL_EVENTLOG_ERROR_TYPE, 0u, 1u,
                                                bad_sid_cnt, 0u, 0u, NULL, NULL) == FALSE &&
              GetLastError() == ERROR_INVALID_PARAMETER);

        CHECK(p_EvtIntReportEventAndSourceAsync(0ULL, src_name, LOCAL_EVENTLOG_INFORMATION_TYPE, 0u, 1u,
                                                NULL, 0u, 0u, NULL, NULL) == FALSE &&
              GetLastError() == ERROR_INVALID_HANDLE);
        CHECK(p_EvtIntReportEventAndSourceAsync(0xDEADBEEFULL, src_name, LOCAL_EVENTLOG_INFORMATION_TYPE, 0u, 1u,
                                                NULL, 0u, 0u, NULL, NULL) == FALSE &&
              GetLastError() == ERROR_INVALID_HANDLE);

        // Guard-page checks: SourceName, SID crossing guard, Strings array, RawData crossing guard.
        CHECK(p_EvtIntReportEventAndSourceAsync(0ULL, (LPCWSTR)(const void *)guard_page,
                                                LOCAL_EVENTLOG_ERROR_TYPE, 0u, 1u, NULL, 0u, 0u, NULL, NULL) == FALSE &&
              GetLastError() == ERROR_NOACCESS);
        BYTE *tail_sid = guard_page - 8u;
        const BYTE sid_hdr[8] = { 1, 1, 0, 0, 0, 0, 0, 5 };
        memcpy(tail_sid, sid_hdr, 8u);
        CHECK(p_EvtIntReportEventAndSourceAsync(0ULL, src_name, LOCAL_EVENTLOG_ERROR_TYPE, 0u, 1u,
                                                tail_sid, 0u, 0u, NULL, NULL) == FALSE &&
              GetLastError() == ERROR_NOACCESS);
        CHECK(p_EvtIntReportEventAndSourceAsync(0ULL, src_name, LOCAL_EVENTLOG_ERROR_TYPE, 0u, 1u,
                                                NULL, 1u, 0u, (const LPCWSTR *)(const void *)(guard_page - 4u), NULL) == FALSE &&
              GetLastError() == ERROR_NOACCESS);
        CHECK(p_EvtIntReportEventAndSourceAsync(0ULL, src_name, LOCAL_EVENTLOG_ERROR_TYPE, 0u, 1u,
                                                NULL, 0u, 8u, NULL, guard_page - 4u) == FALSE &&
              GetLastError() == ERROR_NOACCESS);

        // Start real-time ETW trace session and register provider.
        const BYTE prov_guid[16] = {
            0x37, 0x13, 0x70, 0x02, 0x11, 0x22, 0x33, 0x44,
            0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc
        };
        UINT64 reg_h = 0;
        CHECK(p_EventRegister(prov_guid, NULL, NULL, &reg_h) == ERROR_SUCCESS && reg_h != 0ULL);

        WCHAR etw_sess_name[64];
        swprintf(etw_sess_name, 64, L"Evt137GuestEtw_%lu", (unsigned long)pid);
        BYTE props_buf[258];
        memset(props_buf, 0, sizeof(props_buf));
        BYTE *props = props_buf + 1;
        wr32(props, 0u, 256u);
        wr32(props, 44u, LOCAL_WNODE_FLAG_TRACED_GUID);
        wr32(props, 48u, 64u);
        wr32(props, 64u, LOCAL_ETW_TRACE_REALTIME);
        wr32(props, 116u, 120u);

        UINT64 trace_sess = 0;
        CHECK(p_StartTraceW(&trace_sess, etw_sess_name, props) == ERROR_SUCCESS);
        CHECK(p_EnableTraceEx(prov_guid, NULL, trace_sess, 1u, 5u, 0ULL, 0ULL, 0u, NULL) == ERROR_SUCCESS);

        ETW_CAPTURE cap;
        memset(&cap, 0, sizeof(cap));
        BYTE log_buf[450];
        memset(log_buf, 0, sizeof(log_buf));
        BYTE *log = log_buf + 1;
        wrptr(log, 8u, etw_sess_name);
        wr32(log, 28u, LOCAL_ETW_TRACE_REALTIME | LOCAL_ETW_TRACE_EVENT_RECORD);
        wrptr(log, 424u, (const void *)etw_record_cb);
        wrptr(log, 440u, &cap);
        UINT64 reader = p_OpenTraceW(log);
        CHECK(reader != UINT64_MAX);

        // Odd-aligned inputs with sentinel canaries.
        BYTE odd_src[128];
        memset(odd_src, 0x66, sizeof(odd_src));
        memcpy(odd_src + 1, src_name, (wcslen(src_name) + 1u) * sizeof(WCHAR));

        const BYTE valid_sid[12] = { 1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0 };
        BYTE odd_sid[14];
        memset(odd_sid, 0x55, sizeof(odd_sid));
        memcpy(odd_sid + 1, valid_sid, sizeof(valid_sid));

        BYTE odd_s1[32], odd_s2[32];
        memset(odd_s1, 0x44, sizeof(odd_s1));
        memset(odd_s2, 0x44, sizeof(odd_s2));
        memcpy(odd_s1 + 1, L"alpha", 6u * sizeof(WCHAR));
        memcpy(odd_s2 + 1, L"beta",  5u * sizeof(WCHAR));

        UINT64 ptr_vals[2];
        ptr_vals[0] = (UINT64)(uintptr_t)(odd_s1 + 1);
        ptr_vals[1] = (UINT64)(uintptr_t)(odd_s2 + 1);
        BYTE odd_ptrs[18];
        memset(odd_ptrs, 0x33, sizeof(odd_ptrs));
        memcpy(odd_ptrs + 1, ptr_vals, sizeof(ptr_vals));

        const BYTE raw_bytes[5] = { 0xDE, 0xAD, 0xBE, 0xEF, 0x42 };
        BYTE odd_raw[7];
        memset(odd_raw, 0x77, sizeof(odd_raw));
        memcpy(odd_raw + 1, raw_bytes, sizeof(raw_bytes));

        const DWORD ev_id1 = 0x00021371u;
        const DWORD ev_id2 = 0x00011372u;
        CHECK(p_EvtIntReportEventAndSourceAsync(
                  reg_h, (LPCWSTR)(const void *)(odd_src + 1),
                  LOCAL_EVENTLOG_WARNING_TYPE, 7u, ev_id1,
                  odd_sid + 1, 2u, 5u,
                  (const LPCWSTR *)(const void *)(odd_ptrs + 1),
                  odd_raw + 1) == TRUE);
        CHECK(GetLastError() == ERROR_SUCCESS);

        CHECK(p_EvtIntReportEventAndSourceAsync(
                  reg_h, (LPCWSTR)(const void *)(odd_src + 1),
                  LOCAL_EVENTLOG_ERROR_TYPE, 8u, ev_id2,
                  NULL, 0u, 0u, NULL, NULL) == TRUE);
        CHECK(GetLastError() == ERROR_SUCCESS);

        CHECK(odd_sid[0] == 0x55u && odd_sid[13] == 0x55u);
        CHECK(odd_ptrs[0] == 0x33u && odd_ptrs[17] == 0x33u);
        CHECK(odd_raw[0] == 0x77u && odd_raw[6] == 0x77u);

        // Drain ETW session and verify exact retail descriptors & binary payloads.
        CHECK(p_EventUnregister(reg_h) == ERROR_SUCCESS);
        CHECK(p_StopTraceW(trace_sess, NULL, props) == ERROR_SUCCESS);
        CHECK(p_ProcessTrace(&reader, 1u, NULL, NULL) == ERROR_SUCCESS);
        CHECK(p_CloseTrace(reader) == ERROR_SUCCESS);

        CHECK(cap.count == 2);
        CHECK(cap.levels[0] == 3u && cap.tasks[0] == 7u && cap.keywords[0] == LOCAL_WINEVENT_KEYWORD_CLASSIC);
        CHECK(cap.levels[1] == 2u && cap.tasks[1] == 8u && cap.keywords[1] == LOCAL_WINEVENT_KEYWORD_CLASSIC);

        const BYTE *p0 = cap.payloads[0];
        CHECK(rd64(p0) > 0ULL);
        CHECK(rd32(p0 + 8u) == ev_id1);
        WORD src_cch = rd16(p0 + 12u);
        CHECK(src_cch == (WORD)(wcslen(src_name) + 1u));
        size_t off = 14u + (size_t)src_cch * 2u;
        CHECK(rd16(p0 + off) == 12u);
        off += 2u;
        CHECK(memcmp(p0 + off, valid_sid, 12u) == 0);
        off += 12u;
        CHECK(rd16(p0 + off) == 2u);
        off += 2u;
        CHECK(memcmp(p0 + off, L"alpha", 6u * sizeof(WCHAR)) == 0);
        off += 6u * sizeof(WCHAR);
        CHECK(memcmp(p0 + off, L"beta", 5u * sizeof(WCHAR)) == 0);
        off += 5u * sizeof(WCHAR);
        CHECK(rd32(p0 + off) == 5u);
        off += 4u;
        CHECK(memcmp(p0 + off, raw_bytes, 5u) == 0);
        CHECK(off + 5u == (size_t)cap.lengths[0]);

        // Verify wevtapi consumers read back both records from the asserted channel.
        HANDLE log_h = p_EvtOpenLog(NULL, ch_name, 1u);
        CHECK(log_h != NULL);
        LOCAL_EVT_VARIANT cnt_v;
        DWORD used = 0;
        memset(&cnt_v, 0, sizeof(cnt_v));
        CHECK(p_EvtGetLogInfo(log_h, LOCAL_EVT_LOG_NUMBER_OF_LOG_RECORDS, 16u, &cnt_v, &used));
        CHECK(cnt_v.val == 2ULL);
        CHECK(p_EvtClose(log_h));

        HANDLE q = p_EvtQuery(NULL, ch_name, NULL, LOCAL_EVT_QUERY_CHANNEL_PATH);
        CHECK(q != NULL);
        HANDLE evs[4] = { NULL, NULL, NULL, NULL };
        DWORD ret = 0;
        CHECK(p_EvtNext(q, 4u, evs, 0u, 0u, &ret) && ret == 2u);

        HANDLE sys_ctx = p_EvtCreateRenderContext(0u, NULL, LOCAL_EVT_RENDER_CONTEXT_SYSTEM);
        CHECK(sys_ctx != NULL);
        BYTE rbuf[1024];
        DWORD pcount = 0;
        CHECK(p_EvtRender(sys_ctx, evs[0], LOCAL_EVT_RENDER_EVENT_VALUES, sizeof(rbuf), rbuf, &used, &pcount));
        CHECK(pcount == 18u);
        LOCAL_EVT_VARIANT sv[18];
        memcpy(sv, rbuf, sizeof(sv));
        CHECK(wcscmp((LPCWSTR)(uintptr_t)sv[0].val, src_name) == 0);
        CHECK(sv[2].Type == LOCAL_EVT_VAR_UINT16 && sv[2].val == 0x1371ULL);
        CHECK(sv[3].Type == LOCAL_EVT_VAR_UINT16 && sv[3].val == 2ULL);
        CHECK(sv[4].val == 3ULL);
        CHECK(sv[5].val == 7ULL);
        CHECK(wcscmp((LPCWSTR)(uintptr_t)sv[14].val, ch_name) == 0);

        WCHAR wbuf[256];
        CHECK(p_EvtFormatMessage(NULL, evs[0], 0u, 0u, NULL, LOCAL_EVT_FMT_LEVEL, 256u, wbuf, &used));
        CHECK(wcscmp(wbuf, L"Warning") == 0);
        CHECK(p_EvtFormatMessage(NULL, evs[0], 0u, 0u, NULL, LOCAL_EVT_FMT_PROVIDER, 256u, wbuf, &used));
        CHECK(wcscmp(wbuf, src_name) == 0);
        CHECK(p_EvtFormatMessage(NULL, evs[0], 0u, 0u, NULL, LOCAL_EVT_FMT_CHANNEL, 256u, wbuf, &used));
        CHECK(wcscmp(wbuf, ch_name) == 0);
        CHECK(p_EvtFormatMessage(NULL, evs[0], 0u, 0u, NULL, LOCAL_EVT_FMT_EVENT, 256u, wbuf, &used));
        CHECK(wcscmp(wbuf, L"alpha\nbeta") == 0);

        CHECK(p_EvtFormatMessage(NULL, evs[1], 0u, 0u, NULL, LOCAL_EVT_FMT_LEVEL, 256u, wbuf, &used));
        CHECK(wcscmp(wbuf, L"Error") == 0);

        CHECK(p_EvtClose(sys_ctx));
        CHECK(p_EvtClose(evs[0]));
        CHECK(p_EvtClose(evs[1]));
        CHECK(p_EvtClose(q));
        CHECK(p_EvtIntRetractConfig(NULL, ch_name, 0u) == TRUE);
    }

    // ----------------------------------------------------------------------
    // Missing configuration is idempotent, but built-in logs aren't owned here.
    CHECK(p_EvtIntRetractConfig(NULL, L"Security", 0u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(channel_in_enum(L"Security") == 1);

    CHECK(VirtualFree(guard_region, 0u, MEM_RELEASE) != 0);
    CHECK(p_EvtClose(sess));

    // Restore HKLM and tear down isolated registry subtree.
    CHECK(g_RegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL) == ERROR_SUCCESS);
    CHECK(g_RegDeleteTreeW(HKEY_USERS, hive_name) == ERROR_SUCCESS);

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(wevt));

    puts("PASS zero_evt137");
    return 0;
}
