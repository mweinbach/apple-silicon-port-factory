// Dynamic Win64 guest test for ntdll!LdrSetDllManifestProber integration with
// guest manifest activation, LDR_DATA_TABLE_ENTRY.EntryPointActivationContext,
// RtlQueryInformationActivationContext/QueryActCtxW, and custom release callbacks.
#undef _WIN32_WINNT
#include "check.h"

typedef LONG NTSTATUS;
typedef struct { USHORT length, maximum; WCHAR *data; } unicode_str;
typedef struct { ULONG flags; const unicode_str *full, *name; HMODULE base; ULONG size; } ldr_notice;

typedef NTSTATUS (WINAPI *prober_fn)(PVOID dll_base, LPCWSTR full_path, HANDLE *actctx);
typedef NTSTATUS (WINAPI *lang_fn)(HANDLE actctx, USHORT lang_id, HANDLE *new_actctx);
typedef void (WINAPI *release_cb_fn)(HANDLE actctx);
typedef void (WINAPI *set_prober_fn)(prober_fn, lang_fn, release_cb_fn);

typedef void (CALLBACK *dll_listener_fn)(ULONG reason, const ldr_notice *data, void *ctx);
typedef NTSTATUS (WINAPI *reg_notify_fn)(ULONG, dll_listener_fn, void *, void **);
typedef NTSTATUS (WINAPI *unreg_notify_fn)(void *);
typedef NTSTATUS (WINAPI *find_entry_fn)(void *, void **);

typedef NTSTATUS (WINAPI *create_actctx_fn)(HANDLE *, const ACTCTXW *);
typedef NTSTATUS (WINAPI *activate_actctx_fn)(ULONG, HANDLE, ULONG_PTR *);
typedef void (WINAPI *release_actctx_fn)(HANDLE);
typedef BYTE (WINAPI *is_active_fn)(HANDLE);
typedef NTSTATUS (WINAPI *query_actctx_fn)(ULONG, HANDLE, const void *, ULONG, void *, SIZE_T, SIZE_T *);
typedef NTSTATUS (WINAPI *find_section_fn)(ULONG, const GUID *, ULONG, const unicode_str *, ACTCTX_SECTION_KEYED_DATA *);
typedef NTSTATUS (WINAPI *query_settings_fn)(ULONG, HANDLE, const WCHAR *, const WCHAR *, WCHAR *, SIZE_T, SIZE_T *);
typedef BOOL (WINAPI *k32_query_actctx_fn)(DWORD, HANDLE, PVOID, ULONG, PVOID, SIZE_T, SIZE_T *);

#define ST_SUCCESS               ((NTSTATUS)0x00000000L)
#define ST_INVALID_HANDLE        ((NTSTATUS)0xC0000008L)
#define ST_RESOURCE_TYPE_MISSING ((NTSTATUS)0xC000008AL)
#define ST_DLL_NOT_FOUND         ((NTSTATUS)0xC0000135L)

#define QACTX_IS_HMODULE         0x00000008u
#define QACTX_IS_ADDRESS         0x00000010u
#define QACTX_NO_ADDREF          0x80000000u

static create_actctx_fn pCreateActCtx;
static release_actctx_fn pReleaseActCtx;
static is_active_fn pIsActive;
static find_section_fn pFindSection;

static WCHAR g_manifest_path[MAX_PATH];
static int g_probe_mode; /* 0 = none, 1 = create manifest, 2 = benign missing, 3 = bogus handle */
static unsigned g_probe_calls;
static HMODULE g_last_probed_base;
static WCHAR g_last_probed_leaf[64];
static HANDLE g_created_ctx;
static unsigned g_release_calls;
static HANDLE g_last_released_ctx;
static int g_check_notify_active;
static unsigned g_notify_saw_active;
static unsigned g_notify_error;

static const WCHAR *path_leaf(const WCHAR *path) {
    const WCHAR *slash = wcsrchr(path, L'\\');
    return slash ? slash + 1 : path;
}

static NTSTATUS WINAPI custom_prober(PVOID dll_base, LPCWSTR full_path, HANDLE *actctx_out) {
    g_probe_calls++;
    g_last_probed_base = (HMODULE)dll_base;
    g_last_probed_leaf[0] = 0;
    if (full_path) {
        wcsncpy(g_last_probed_leaf, path_leaf(full_path), 63);
        g_last_probed_leaf[63] = 0;
    }
    if (!dll_base || !full_path || !actctx_out || *actctx_out != NULL) {
        return (NTSTATUS)0xC000000DL;
    }
    if (g_probe_mode == 2) {
        return ST_RESOURCE_TYPE_MISSING;
    }
    if (g_probe_mode == 3) {
        *actctx_out = (HANDLE)(uintptr_t)0xdeadbeefu;
        return ST_SUCCESS;
    }
    if (g_probe_mode == 1) {
        ACTCTXW desc;
        memset(&desc, 0, sizeof(desc));
        desc.cbSize = sizeof(desc);
        desc.lpSource = g_manifest_path;
        HANDLE ctx = NULL;
        NTSTATUS st = pCreateActCtx(&ctx, &desc);
        if (st != ST_SUCCESS || !ctx) {
            return st ? st : (NTSTATUS)0xC0150002L;
        }
        g_created_ctx = ctx;
        *actctx_out = ctx;
        return ST_SUCCESS;
    }
    return ST_SUCCESS;
}

static NTSTATUS WINAPI dummy_lang_cb(HANDLE actctx, USHORT lang_id, HANDLE *new_actctx) {
    (void)actctx;
    (void)lang_id;
    (void)new_actctx;
    return ST_SUCCESS;
}

static void WINAPI custom_release(HANDLE actctx) {
    g_release_calls++;
    g_last_released_ctx = actctx;
    pReleaseActCtx(actctx);
}

static void CALLBACK on_dll_notify(ULONG reason, const ldr_notice *info, void *ctx) {
    (void)ctx;
    if (reason != 1 || !info || !info->name || !info->name->data) {
        return;
    }
    if (g_check_notify_active && lstrcmpiW(info->name->data, L"msimg32.dll") == 0) {
        HANDLE expected = g_created_ctx;
        HANDLE cur = NULL;
        if (!expected || !pIsActive(expected)) {
            g_notify_error = 1;
            return;
        }
        if (!GetCurrentActCtx(&cur) || cur != expected) {
            g_notify_error = 2;
            return;
        }
        pReleaseActCtx(cur);
        WCHAR item[] = L"PROBED_ITEM.DLL";
        unicode_str key = { (USHORT)(sizeof(item) - 2), (USHORT)sizeof(item), item };
        if (pFindSection(0, NULL, 2, &key, NULL) != ST_SUCCESS) {
            g_notify_error = 3;
            return;
        }
        g_notify_saw_active++;
    }
}

static HANDLE read_handle_unaligned(const BYTE *p) {
    HANDLE h = NULL;
    memcpy(&h, p, sizeof(h));
    return h;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(k32 && nt && is_port_builtin(k32) && is_port_builtin(nt));

    set_prober_fn pSetProber = (set_prober_fn)(void *)GetProcAddress(nt, "LdrSetDllManifestProber");
    reg_notify_fn pRegNotify = (reg_notify_fn)(void *)GetProcAddress(nt, "LdrRegisterDllNotification");
    unreg_notify_fn pUnregNotify = (unreg_notify_fn)(void *)GetProcAddress(nt, "LdrUnregisterDllNotification");
    find_entry_fn pFindEntry = (find_entry_fn)(void *)GetProcAddress(nt, "LdrFindEntryForAddress");
    pCreateActCtx = (create_actctx_fn)(void *)GetProcAddress(nt, "RtlCreateActivationContext");
    activate_actctx_fn pActivate = (activate_actctx_fn)(void *)GetProcAddress(nt, "RtlActivateActivationContext");
    pReleaseActCtx = (release_actctx_fn)(void *)GetProcAddress(nt, "RtlReleaseActivationContext");
    pIsActive = (is_active_fn)(void *)GetProcAddress(nt, "RtlIsActivationContextActive");
    query_actctx_fn pQueryActCtx = (query_actctx_fn)(void *)GetProcAddress(nt, "RtlQueryInformationActivationContext");
    pFindSection = (find_section_fn)(void *)GetProcAddress(nt, "RtlFindActivationContextSectionString");
    query_settings_fn pQuerySettings = (query_settings_fn)(void *)GetProcAddress(nt, "RtlQueryActivationContextApplicationSettings");
    k32_query_actctx_fn pK32QueryActCtx = (k32_query_actctx_fn)(void *)GetProcAddress(k32, "QueryActCtxW");
    CHECK(pSetProber && pRegNotify && pUnregNotify && pFindEntry && pCreateActCtx && pActivate &&
          pReleaseActCtx && pIsActive && pQueryActCtx && pFindSection && pQuerySettings && pK32QueryActCtx);

    /* Write a real XML manifest file to temp storage. */
    static const char xml[] =
        "<assembly xmlns=\"urn:schemas-microsoft-com:asm.v1\" manifestVersion=\"1.0\">"
        "<assemblyIdentity type=\"win32\" name=\"ZeroProber\" version=\"1.0.0.0\"/>"
        "<file name=\"probed_item.dll\"/>"
        "<application xmlns=\"urn:schemas-microsoft-com:asm.v3\"><windowsSettings>"
        "<dpiAware xmlns=\"http://schemas.microsoft.com/SMI/2005/WindowsSettings\">true</dpiAware>"
        "</windowsSettings></application></assembly>";
    WCHAR dir[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, dir));
    CHECK(GetTempFileNameW(dir, L"zmp", 0, g_manifest_path));
    HANDLE f = CreateFileW(g_manifest_path, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, 0, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    DWORD wrote = 0;
    CHECK(WriteFile(f, xml, (DWORD)strlen(xml), &wrote, NULL) && wrote == strlen(xml));
    CHECK(CloseHandle(f));

    /* 1. Negative: inaccessible callback pointers are rejected safely. */
    pSetProber((prober_fn)(uintptr_t)0x1000, NULL, NULL);
    HMODULE probe_safe = LoadLibraryW(L"msimg32.dll");
    CHECK(probe_safe && FreeLibrary(probe_safe));

    pSetProber(custom_prober, dummy_lang_cb, custom_release);
    /* Invalid second or third pointers must not clobber the active registration. */
    pSetProber(custom_prober, (lang_fn)(uintptr_t)0x1000, custom_release);
    pSetProber(custom_prober, NULL, (release_cb_fn)(uintptr_t)0x1000);

    /* 2. Benign "no manifest" NTSTATUS allows normal DLL load with NULL actctx. */
    g_probe_mode = 2;
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll");
    CHECK(dwm != NULL);
    CHECK(g_probe_calls == 1 && g_last_probed_base == dwm && lstrcmpiW(g_last_probed_leaf, L"dwmapi.dll") == 0);
    void *dwm_entry = NULL;
    CHECK(pFindEntry(dwm, &dwm_entry) == ST_SUCCESS && dwm_entry != NULL);
    CHECK(read_handle_unaligned((const BYTE *)dwm_entry + 0x88) == NULL);
    BYTE basic_buf[18];
    SIZE_T returned = 0;
    memset(basic_buf, 0xcd, sizeof(basic_buf));
    CHECK(pQueryActCtx(QACTX_IS_HMODULE | QACTX_NO_ADDREF, dwm, NULL, 1, basic_buf + 1, 16, &returned) == ST_SUCCESS);
    CHECK(returned == 16 && read_handle_unaligned(basic_buf + 1) == NULL);
    CHECK(basic_buf[0] == 0xcd && basic_buf[17] == 0xcd);
    CHECK(FreeLibrary(dwm) && g_release_calls == 0);

    /* 3. Positive: probe creates real activation context, activates during load
     *    notification, populates LDR_DATA_TABLE_ENTRY +0x88, answers HMODULE/ADDRESS
     *    queries, and invokes custom_release on final unload. */
    void *notify_cookie = NULL;
    CHECK(pRegNotify(0, on_dll_notify, NULL, &notify_cookie) == ST_SUCCESS && notify_cookie != NULL);
    g_probe_mode = 1;
    g_created_ctx = NULL;
    g_notify_saw_active = 0;
    g_notify_error = 0;
    g_check_notify_active = 1;

    HMODULE mod = LoadLibraryW(L"msimg32.dll");
    g_check_notify_active = 0;
    CHECK(pUnregNotify(notify_cookie) == ST_SUCCESS);
    CHECK(mod != NULL && g_created_ctx != NULL);
    CHECK(g_probe_calls == 2 && g_last_probed_base == mod && lstrcmpiW(g_last_probed_leaf, L"msimg32.dll") == 0);
    CHECK(g_notify_saw_active == 1 && g_notify_error == 0);
    HANDLE ctx = g_created_ctx;
    CHECK(!pIsActive(ctx));

    void *mod_entry = NULL;
    CHECK(pFindEntry(mod, &mod_entry) == ST_SUCCESS && mod_entry != NULL);
    CHECK(read_handle_unaligned((const BYTE *)mod_entry + 0x88) == ctx);

    /* Unaligned RtlQueryInformationActivationContext (HMODULE, with addref). */
    memset(basic_buf, 0xab, sizeof(basic_buf));
    CHECK(pQueryActCtx(QACTX_IS_HMODULE, mod, NULL, 1, basic_buf + 1, 16, &returned) == ST_SUCCESS);
    CHECK(returned == 16 && read_handle_unaligned(basic_buf + 1) == ctx);
    CHECK(basic_buf[0] == 0xab && basic_buf[17] == 0xab);
    pReleaseActCtx(ctx);

    /* RtlQueryInformationActivationContext (ADDRESS, NO_ADDREF) + HMODULE offset rejection. */
    memset(basic_buf, 0xef, sizeof(basic_buf));
    CHECK(pQueryActCtx(QACTX_IS_ADDRESS | QACTX_NO_ADDREF, (HANDLE)((BYTE *)mod + 16), NULL, 1, basic_buf + 1, 16, &returned) == ST_SUCCESS);
    CHECK(read_handle_unaligned(basic_buf + 1) == ctx);
    CHECK(pQueryActCtx(QACTX_IS_HMODULE | QACTX_NO_ADDREF, (HANDLE)((BYTE *)mod + 16), NULL, 1, basic_buf + 1, 16, &returned) == ST_DLL_NOT_FOUND);

    /* kernel32!QueryActCtxW forwards to the module's probed activation context. */
    memset(basic_buf, 0x55, sizeof(basic_buf));
    CHECK(pK32QueryActCtx(QACTX_IS_HMODULE | QACTX_NO_ADDREF, mod, NULL, 1, basic_buf + 1, 16, &returned));
    CHECK(read_handle_unaligned(basic_buf + 1) == ctx);

    /* Detailed manifest info + application settings from the probed context. */
    BYTE detailed[512];
    memset(detailed, 0, sizeof(detailed));
    CHECK(pQueryActCtx(QACTX_IS_HMODULE, mod, NULL, 2, detailed, sizeof(detailed), &returned) == ST_SUCCESS);
    ULONG asm_count = 0;
    memcpy(&asm_count, detailed + 8, sizeof(asm_count));
    CHECK(asm_count == 1);

    WCHAR dpi[8];
    memset(dpi, 0, sizeof(dpi));
    CHECK(pQuerySettings(0, ctx, NULL, L"dpiAware", dpi, 5, &returned) == ST_SUCCESS);
    CHECK(returned == 5 && wcscmp(dpi, L"true") == 0);

    /* Refcount 1 -> 2 -> 1 must not re-probe or prematurely release. */
    unsigned probes_before = g_probe_calls;
    unsigned releases_before = g_release_calls;
    HMODULE again = LoadLibraryW(L"msimg32.dll");
    CHECK(again == mod && g_probe_calls == probes_before);
    CHECK(FreeLibrary(again) && g_release_calls == releases_before);

    /* Final FreeLibrary (1 -> 0) zeroes LdrEntry +0x88, calls custom_release, frees ctx. */
    CHECK(FreeLibrary(mod));
    CHECK(g_release_calls == releases_before + 1 && g_last_released_ctx == ctx);
    CHECK(read_handle_unaligned((const BYTE *)mod_entry + 0x88) == NULL);
    CHECK(pQueryActCtx(QACTX_IS_HMODULE | QACTX_NO_ADDREF, mod, NULL, 1, basic_buf + 1, 16, &returned) == ST_DLL_NOT_FOUND);
    ULONG_PTR cookie = 0;
    CHECK(pActivate(0, ctx, &cookie) == ST_INVALID_HANDLE);

    /* 4. NULL ReleaseActCtxRoutine fallback + bogus handle rejection. */
    pSetProber(custom_prober, NULL, NULL);
    g_probe_mode = 3;
    mod = LoadLibraryW(L"msimg32.dll");
    CHECK(mod != NULL);
    CHECK(read_handle_unaligned((const BYTE *)mod_entry + 0x88) == NULL);
    CHECK(pQueryActCtx(QACTX_IS_HMODULE | QACTX_NO_ADDREF, mod, NULL, 1, basic_buf + 1, 16, &returned) == ST_SUCCESS);
    CHECK(read_handle_unaligned(basic_buf + 1) == NULL);
    CHECK(FreeLibrary(mod) && g_release_calls == releases_before + 1);

    g_probe_mode = 1;
    g_created_ctx = NULL;
    mod = LoadLibraryW(L"msimg32.dll");
    CHECK(mod != NULL && g_created_ctx != NULL);
    HANDLE ctx2 = g_created_ctx;
    CHECK(pQueryActCtx(QACTX_IS_HMODULE | QACTX_NO_ADDREF, mod, NULL, 1, basic_buf + 1, 16, &returned) == ST_SUCCESS);
    CHECK(read_handle_unaligned(basic_buf + 1) == ctx2);
    CHECK(FreeLibrary(mod));
    /* custom_release not called, yet fallback RtlReleaseActivationContext freed ctx2. */
    CHECK(g_release_calls == releases_before + 1);
    CHECK(pActivate(0, ctx2, &cookie) == ST_INVALID_HANDLE);

    /* 5. Clearing with (NULL, NULL, NULL) disables probing on subsequent loads. */
    pSetProber(NULL, NULL, NULL);
    probes_before = g_probe_calls;
    mod = LoadLibraryW(L"msimg32.dll");
    CHECK(mod != NULL && g_probe_calls == probes_before);
    CHECK(FreeLibrary(mod));

    CHECK(DeleteFileW(g_manifest_path));
    puts("PASS zero_manifest_prober");
    return 0;
}
