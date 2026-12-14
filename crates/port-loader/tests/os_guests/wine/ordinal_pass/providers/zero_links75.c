// Dynamic Win64 guest checks for verified historical retail shlwapi.dll
// ordinal-only (-noname) exports:
//   #296 CreateURLFileContentsW
//   #297 CreateURLFileContentsA
//   #374 SHCheckDiskForMediaA
//   #375 SHCheckDiskForMediaW
//   #411 AssocMakeFileExtsToApplicationW
//   #412 AssocMakeFileExtsToApplicationA
//   #421 SHLoadPersistedDataObject
//   #470 IUnknown_ProfferServiceOld
//   #550 GetTemplateInfoFromHandle
// Withheld / unwired: #420 (SHPersistDataObject, COMDAT-folded with
// CMemStream::Commit as failure-only E_NOTIMPL in XP/WS03/Vista).
// Strictly guest-local; restores all temporary files and guest registry keys.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define HR_FILE_NOT_FOUND ((HRESULT)0x80070002u)
#define SHSK_ASSOC_USER   0x00006001u

typedef HRESULT (WINAPI *create_url_w_fn)(LPCWSTR, LPSTR *);
typedef HRESULT (WINAPI *create_url_a_fn)(LPCSTR, LPSTR *);
typedef BOOL    (WINAPI *check_media_a_fn)(HWND, void *, LPCSTR, UINT);
typedef BOOL    (WINAPI *check_media_w_fn)(HWND, void *, LPCWSTR, UINT);
typedef HRESULT (WINAPI *assoc_exts_w_fn)(DWORD, LPCWSTR, LPCWSTR);
typedef HRESULT (WINAPI *assoc_exts_a_fn)(DWORD, LPCSTR, LPCSTR);
typedef HRESULT (WINAPI *load_persisted_fn)(void *, void **);
typedef HRESULT (WINAPI *proffer_old_fn)(void *, const GUID *, const GUID *, void *, DWORD *);
typedef HRESULT (WINAPI *template_info_fn)(HANDLE, BYTE *, DWORD *);

typedef DWORD   (WINAPI *get_ini_utf7_w_fn)(LPCWSTR, LPCWSTR, LPWSTR, DWORD, LPCWSTR);
typedef HRESULT (WINAPI *sk_get_value_w_fn)(DWORD, LPCWSTR, LPCWSTR, DWORD *, void *, DWORD *);

typedef LONG (WINAPI *reg_open_w_fn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *reg_query_w_fn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *reg_close_fn)(HKEY);
typedef LONG (WINAPI *reg_del_tree_w_fn)(HKEY, LPCWSTR);

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name)

#define SLOT(type, var, ord, hidden) \
    type var = (type)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(ord)); \
    CHECK(var && !GetProcAddress(shlwapi, hidden) && !GetProcAddress(shlwapi, "#" #ord))

static const GUID kIidUnknown =
    { 0x00000000, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidDataObject =
    { 0x0000010E, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidOleWindow =
    { 0x00000114, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidOleInPlaceFrame =
    { 0x00000116, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidServiceProvider =
    { 0x6D5140C1, 0x7436, 0x11CE, { 0x80, 0x34, 0x00, 0xAA, 0x00, 0x60, 0x09, 0xFA } };
static const GUID kIidProfferService =
    { 0xCB728B20, 0xF786, 0x11CE, { 0x92, 0xAD, 0x00, 0xAA, 0x00, 0xA7, 0x4C, 0xD0 } };
static const GUID kSidCustomProffer =
    { 0x75A02001, 0x2233, 0x4455, { 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x01 } };
static const GUID kSidSampleService =
    { 0x75A02002, 0x2233, 0x4455, { 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x02 } };

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

// ---- Guest COM mock for IOleInPlaceFrame (#374/#375 modeless callback) ----

typedef struct {
    void *const *vtbl;
    LONG refs;
    int calls;
    int disabled_count;
    int enabled_count;
    BOOL last_enable;
} GuestFrame;

static HRESULT WINAPI frame_qi(void *self, const GUID *iid, void **out) {
    GuestFrame *o = (GuestFrame *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidOleWindow) ||
        guid_eq(iid, &kIidOleInPlaceFrame)) {
        o->refs++;
        *out = o;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI frame_addref(void *self) { return (ULONG)++((GuestFrame *)self)->refs; }
static ULONG WINAPI frame_release(void *self) { return (ULONG)--((GuestFrame *)self)->refs; }
static HRESULT WINAPI frame_notimpl(void *self) { (void)self; return E_NOTIMPL; }
static HRESULT WINAPI frame_enable_modeless(void *self, BOOL enable) {
    GuestFrame *o = (GuestFrame *)self;
    o->calls++;
    o->last_enable = enable;
    if (enable) o->enabled_count++;
    else o->disabled_count++;
    return S_OK;
}
static void *const kFrameVtbl[15] = {
    (void *)frame_qi,
    (void *)frame_addref,
    (void *)frame_release,
    (void *)frame_notimpl,
    (void *)frame_notimpl,
    (void *)frame_notimpl,
    (void *)frame_notimpl,
    (void *)frame_notimpl,
    (void *)frame_notimpl,
    (void *)frame_notimpl,
    (void *)frame_notimpl,
    (void *)frame_notimpl,
    (void *)frame_notimpl,
    (void *)frame_enable_modeless,
    (void *)frame_notimpl,
};

// ---- Guest COM mock for IDataObject (#421 SHLoadPersistedDataObject) ----

typedef struct {
    void *const *vtbl;
    LONG refs;
    int accept_data_object;
    int qi_calls;
    int query_get_data_calls;
} GuestDataObj;

static HRESULT WINAPI do_qi(void *self, const GUID *iid, void **out) {
    GuestDataObj *o = (GuestDataObj *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    o->qi_calls++;
    if (guid_eq(iid, &kIidUnknown) ||
        (o->accept_data_object && guid_eq(iid, &kIidDataObject))) {
        o->refs++;
        *out = o;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI do_addref(void *self) { return (ULONG)++((GuestDataObj *)self)->refs; }
static ULONG WINAPI do_release(void *self) { return (ULONG)--((GuestDataObj *)self)->refs; }
static HRESULT WINAPI do_notimpl(void *self) { (void)self; return E_NOTIMPL; }
static HRESULT WINAPI do_query_get_data(void *self, void *fmt) {
    (void)fmt;
    ((GuestDataObj *)self)->query_get_data_calls++;
    return S_OK;
}
static void *const kDataObjVtbl[6] = {
    (void *)do_qi,
    (void *)do_addref,
    (void *)do_release,
    (void *)do_notimpl,
    (void *)do_notimpl,
    (void *)do_query_get_data,
};

// ---- Guest COM mocks for #470 IUnknown_ProfferServiceOld ----

typedef struct {
    void *const *vtbl;
    LONG refs;
    int proffer_calls;
    int revoke_calls;
    GUID last_service_sid;
    void *last_provider;
    DWORD last_revoked_cookie;
    DWORD next_cookie;
} GuestProffer;

static HRESULT WINAPI prof_qi(void *self, const GUID *iid, void **out) {
    GuestProffer *o = (GuestProffer *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidProfferService)) {
        o->refs++;
        *out = o;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI prof_addref(void *self) { return (ULONG)++((GuestProffer *)self)->refs; }
static ULONG WINAPI prof_release(void *self) { return (ULONG)--((GuestProffer *)self)->refs; }
static HRESULT WINAPI prof_proffer(void *self, const GUID *sid, void *psp, DWORD *cookie) {
    GuestProffer *o = (GuestProffer *)self;
    if (!sid || !cookie) return E_POINTER;
    o->proffer_calls++;
    memcpy(&o->last_service_sid, sid, sizeof(GUID));
    o->last_provider = psp;
    *cookie = o->next_cookie++;
    return S_OK;
}
static HRESULT WINAPI prof_revoke(void *self, DWORD cookie) {
    GuestProffer *o = (GuestProffer *)self;
    o->revoke_calls++;
    o->last_revoked_cookie = cookie;
    return S_OK;
}
static void *const kProfferVtbl[5] = {
    (void *)prof_qi,
    (void *)prof_addref,
    (void *)prof_release,
    (void *)prof_proffer,
    (void *)prof_revoke,
};

typedef struct {
    void *const *vtbl;
    LONG refs;
    GuestProffer *proffer;
    int qs_calls;
} GuestSite;

static HRESULT WINAPI site_qi(void *self, const GUID *iid, void **out) {
    GuestSite *o = (GuestSite *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    if (guid_eq(iid, &kIidUnknown) || guid_eq(iid, &kIidServiceProvider)) {
        o->refs++;
        *out = o;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static ULONG WINAPI site_addref(void *self) { return (ULONG)++((GuestSite *)self)->refs; }
static ULONG WINAPI site_release(void *self) { return (ULONG)--((GuestSite *)self)->refs; }
static HRESULT WINAPI site_query_service(void *self, const GUID *sid, const GUID *iid, void **out) {
    GuestSite *o = (GuestSite *)self;
    if (!out) return E_POINTER;
    *out = NULL;
    o->qs_calls++;
    if (guid_eq(sid, &kSidCustomProffer) && guid_eq(iid, &kIidProfferService)) {
        o->proffer->refs++;
        *out = o->proffer;
        return S_OK;
    }
    return E_NOINTERFACE;
}
static void *const kSiteVtbl[4] = {
    (void *)site_qi,
    (void *)site_addref,
    (void *)site_release,
    (void *)site_query_service,
};

int main(void) {
    HMODULE shlwapi = LoadLibraryA("shlwapi.dll");
    HMODULE advapi = LoadLibraryA("advapi32.dll");
    CHECK(shlwapi && advapi);

    SLOT(create_url_w_fn,   p_url_w,        296, "CreateURLFileContentsW");
    SLOT(create_url_a_fn,   p_url_a,        297, "CreateURLFileContentsA");
    SLOT(check_media_a_fn,  p_media_a,      374, "SHCheckDiskForMediaA");
    SLOT(check_media_w_fn,  p_media_w,      375, "SHCheckDiskForMediaW");
    SLOT(assoc_exts_w_fn,   p_assoc_w,      411, "AssocMakeFileExtsToApplicationW");
    SLOT(assoc_exts_a_fn,   p_assoc_a,      412, "AssocMakeFileExtsToApplicationA");
    SLOT(load_persisted_fn, p_load_do,      421, "SHLoadPersistedDataObject");
    SLOT(proffer_old_fn,    p_proffer_old,  470, "IUnknown_ProfferServiceOld");
    SLOT(template_info_fn,  p_tpl_info,     550, "GetTemplateInfoFromHandle");

    get_ini_utf7_w_fn p_get_ini_utf7 =
        (get_ini_utf7_w_fn)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(473));
    sk_get_value_w_fn p_sk_get_val =
        (sk_get_value_w_fn)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(516));
    CHECK(p_get_ini_utf7 && p_sk_get_val);

    BIND(advapi, RegOpenKeyExW,    reg_open_w_fn);
    BIND(advapi, RegQueryValueExW, reg_query_w_fn);
    BIND(advapi, RegCloseKey,      reg_close_fn);
    BIND(advapi, RegDeleteTreeW,   reg_del_tree_w_fn);

    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen >= 3 && tlen < MAX_PATH - 64);

    // 1. #296 CreateURLFileContentsW & #297 CreateURLFileContentsA
    {
        LPSTR sentinel = (LPSTR)(uintptr_t)0x1234u;
        CHECK(p_url_w(NULL, &sentinel) == E_INVALIDARG);
        CHECK(sentinel == (LPSTR)(uintptr_t)0x1234u);
        CHECK(p_url_a(NULL, &sentinel) == E_INVALIDARG);
        CHECK(sentinel == (LPSTR)(uintptr_t)0x1234u);

        CHECK(p_url_w(L"https://example.test/ok", (LPSTR *)(uintptr_t)1u) == E_POINTER);
        CHECK(p_url_a("https://example.test/ok", (LPSTR *)(uintptr_t)1u) == E_POINTER);
        CHECK(p_url_w((LPCWSTR)(uintptr_t)1u, &sentinel) == E_POINTER);
        CHECK(sentinel == NULL);
        sentinel = (LPSTR)(uintptr_t)0x5678u;
        CHECK(p_url_a((LPCSTR)(uintptr_t)1u, &sentinel) == E_POINTER);
        CHECK(sentinel == NULL);

        // 7-bit-clean W size query + odd-aligned output slot.
        const char *expected = "[InternetShortcut]\r\nURL=https://example.test/path?q=1\r\n";
        HRESULT exp_len = (HRESULT)strlen(expected);
        CHECK(p_url_w(L"https://example.test/path?q=1", NULL) == exp_len);

        BYTE odd_out[1 + sizeof(LPSTR) + 1];
        memset(odd_out, 0xAB, sizeof(odd_out));
        CHECK(p_url_w(L"https://example.test/path?q=1", (LPSTR *)(void *)(odd_out + 1)) == exp_len);
        CHECK(odd_out[0] == 0xAB && odd_out[sizeof(odd_out) - 1] == 0xAB);
        LPSTR buf_w = NULL;
        memcpy(&buf_w, odd_out + 1, sizeof(buf_w));
        CHECK(buf_w != NULL);
        CHECK(memcmp(buf_w, expected, (size_t)exp_len + 1) == 0);
        CHECK(GlobalFree(buf_w) == NULL);

        // 7-bit-clean A with odd-aligned input.
        BYTE odd_in[1 + 24 + 1];
        memset(odd_in, 0xCD, sizeof(odd_in));
        memcpy(odd_in + 1, "https://a.example/guest", 24);
        LPSTR buf_a = NULL;
        const char *expected_a = "[InternetShortcut]\r\nURL=https://a.example/guest\r\n";
        CHECK(p_url_a((LPCSTR)(odd_in + 1), &buf_a) == (HRESULT)strlen(expected_a));
        CHECK(buf_a != NULL && strcmp(buf_a, expected_a) == 0);
        CHECK(GlobalFree(buf_a) == NULL);

        // Non-7-bit-clean W: write generated .url file and read back with real INI consumers.
        const WCHAR uni_url[] = L"https://example.test/caf\x00E9/\x65E5\x672C";
        LPSTR buf_u = NULL;
        HRESULT hr_u = p_url_w(uni_url, &buf_u);
        CHECK(hr_u > 0 && buf_u != NULL);
        CHECK(strstr(buf_u, "[InternetShortcut]\r\nURL=") != NULL);
        CHECK(strstr(buf_u, "[InternetShortcut.A]\r\nURL=") != NULL);
        CHECK(strstr(buf_u, "[InternetShortcut.W]\r\nURL=") != NULL);

        WCHAR url_path[MAX_PATH];
        wcscpy(url_path, temp_dir);
        wcscat(url_path, L"zero_links75_sample.url");
        HANDLE hf = CreateFileW(url_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                                FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE);
        DWORD written = 0;
        CHECK(WriteFile(hf, buf_u, (DWORD)hr_u, &written, NULL) && written == (DWORD)hr_u);
        CHECK(CloseHandle(hf));
        CHECK(GlobalFree(buf_u) == NULL);

        WCHAR decoded[256];
        memset(decoded, 0, sizeof(decoded));
        DWORD got_cch = p_get_ini_utf7(L"InternetShortcut", L"@URL", decoded, 256, url_path);
        CHECK(got_cch == (DWORD)wcslen(uni_url));
        CHECK(wcscmp(decoded, uni_url) == 0);

        char url_path_a[MAX_PATH];
        int a_len = WideCharToMultiByte(CP_ACP, 0, url_path, -1, url_path_a, MAX_PATH, NULL, NULL);
        CHECK(a_len > 0);
        char ini_url_a[256];
        memset(ini_url_a, 0, sizeof(ini_url_a));
        DWORD got_a = GetPrivateProfileStringA("InternetShortcut", "URL", "", ini_url_a, 256, url_path_a);
        CHECK(got_a > 0 && strncmp(ini_url_a, "https://example.test/caf", 24) == 0);
        DeleteFileW(url_path);

        // Non-7-bit-clean ANSI (CP1252 0xE9 = é).
        const char ansi_non_ascii[] = "https://example.test/caf\xE9";
        LPSTR buf_na = NULL;
        HRESULT hr_na = p_url_a(ansi_non_ascii, &buf_na);
        CHECK(hr_na > 0 && buf_na != NULL);
        CHECK(strstr(buf_na, "[InternetShortcut.A]\r\nURL=") != NULL);
        CHECK(strstr(buf_na, "[InternetShortcut.W]\r\nURL=") != NULL);
        CHECK(GlobalFree(buf_na) == NULL);
    }

    // 2. #374 SHCheckDiskForMediaA & #375 SHCheckDiskForMediaW
    {
        CHECK(p_media_w(NULL, NULL, NULL, 0) == FALSE);
        CHECK(p_media_a(NULL, NULL, NULL, 0) == FALSE);
        CHECK(p_media_w(NULL, NULL, (LPCWSTR)(uintptr_t)1u, 0) == FALSE);
        CHECK(p_media_a(NULL, NULL, (LPCSTR)(uintptr_t)1u, 0) == FALSE);
        CHECK(p_media_w(NULL, NULL, L"\\\\server\\share\\file.bin", 0) == FALSE);
        CHECK(p_media_a(NULL, NULL, "relative\\file.bin", 0) == FALSE);

        // Positive: active temp drive (with unaligned path and nonexistent leaf).
        WCHAR drive_w[32];
        drive_w[0] = temp_dir[0];
        drive_w[1] = L':';
        drive_w[2] = L'\\';
        wcscpy(drive_w + 3, L"missing_leaf\\probe.dat");
        BYTE odd_path_w[1 + sizeof(drive_w) + 1];
        memset(odd_path_w, 0xA5, sizeof(odd_path_w));
        memcpy(odd_path_w + 1, drive_w, (wcslen(drive_w) + 1) * sizeof(WCHAR));
        CHECK(p_media_w(NULL, NULL, (LPCWSTR)(const void *)(odd_path_w + 1), 1) == TRUE);

        char drive_a[32];
        drive_a[0] = (char)temp_dir[0];
        drive_a[1] = ':';
        drive_a[2] = '\\';
        strcpy(drive_a + 3, "missing_leaf\\probe.dat");
        CHECK(p_media_a(NULL, NULL, drive_a, 2) == TRUE);

        // Negative: find an unmounted drive letter from GetLogicalDrives().
        DWORD mask = GetLogicalDrives();
        int unused = -1;
        for (int i = 25; i >= 3; i--) {
            if ((mask & (1u << i)) == 0) {
                unused = i;
                break;
            }
        }
        CHECK(unused >= 3);
        WCHAR absent_w[16] = { (WCHAR)(L'A' + unused), L':', L'\\', L'x', 0 };
        char  absent_a[16] = { (char)('A' + unused), ':', '\\', 'x', 0 };
        CHECK(p_media_w(NULL, NULL, absent_w, 0) == FALSE);
        CHECK(p_media_a(NULL, NULL, absent_a, 0) == FALSE);

        GuestFrame frame = { kFrameVtbl, 1, 0, 0, 0, FALSE };
        CHECK(p_media_w((HWND)(uintptr_t)0x1234u, &frame, absent_w, 0) == FALSE);
        CHECK(frame.calls == 2 && frame.disabled_count == 1 && frame.enabled_count == 1);
        CHECK(frame.last_enable == TRUE && frame.refs == 1);
    }

    // 3. #411 AssocMakeFileExtsToApplicationW & #412 AssocMakeFileExtsToApplicationA
    {
        const WCHAR *ext_w = L".zlinks75w";
        const WCHAR *key_w = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\.zlinks75w";
        const WCHAR *key_a = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\.zlinks75a";
        p_RegDeleteTreeW(HKEY_CURRENT_USER, key_w);
        p_RegDeleteTreeW(HKEY_CURRENT_USER, key_a);

        // Negative checks.
        CHECK(p_assoc_w(0, NULL, L"App.exe") == E_INVALIDARG);
        CHECK(p_assoc_a(0, NULL, "App.exe") == E_INVALIDARG);
        CHECK(p_assoc_w(0, L"bad\\ext", L"App.exe") == E_INVALIDARG);
        CHECK(p_assoc_w(0, (LPCWSTR)(uintptr_t)1u, L"App.exe") == E_POINTER);
        CHECK(p_assoc_w(0, ext_w, (LPCWSTR)(uintptr_t)1u) == E_POINTER);
        CHECK(p_assoc_a(0, (LPCSTR)(uintptr_t)1u, NULL) == E_POINTER);
        CHECK(p_assoc_a(0, ".zlinks75a", (LPCSTR)(uintptr_t)1u) == E_POINTER);
        CHECK(p_assoc_w(0, ext_w, NULL) == HR_FILE_NOT_FOUND);

        // Positive W set -> verify via SKGetValueW (#516) and RegQueryValueExW -> delete.
        CHECK(p_assoc_w(0, ext_w, L"ZeroLinks75W.exe") == S_OK);
        DWORD ty = 0;
        WCHAR val[64];
        DWORD cb = sizeof(val);
        memset(val, 0, sizeof(val));
        CHECK(p_sk_get_val(SHSK_ASSOC_USER, ext_w, L"Application", &ty, val, &cb) == S_OK);
        CHECK(ty == REG_SZ && wcscmp(val, L"ZeroLinks75W.exe") == 0);

        HKEY hk = NULL;
        CHECK(p_RegOpenKeyExW(HKEY_CURRENT_USER, key_w, 0, KEY_READ, &hk) == ERROR_SUCCESS);
        cb = sizeof(val);
        memset(val, 0, sizeof(val));
        CHECK(p_RegQueryValueExW(hk, L"Application", NULL, &ty, (BYTE *)val, &cb) == ERROR_SUCCESS);
        CHECK(ty == REG_SZ && wcscmp(val, L"ZeroLinks75W.exe") == 0);
        p_RegCloseKey(hk);

        CHECK(p_assoc_w(0, ext_w, NULL) == S_OK);
        cb = sizeof(val);
        CHECK(FAILED(p_sk_get_val(SHSK_ASSOC_USER, ext_w, L"Application", &ty, val, &cb)));

        // Positive A with odd-aligned inputs -> verify via SKGetValueW -> delete.
        BYTE odd_ext[1 + 11 + 1];
        BYTE odd_app[1 + 17 + 1];
        memset(odd_ext, 0xEE, sizeof(odd_ext));
        memset(odd_app, 0xDD, sizeof(odd_app));
        memcpy(odd_ext + 1, ".zlinks75a", 11);
        memcpy(odd_app + 1, "ZeroLinks75A.exe", 17);
        CHECK(p_assoc_a(0, (LPCSTR)(odd_ext + 1), (LPCSTR)(odd_app + 1)) == S_OK);

        cb = sizeof(val);
        memset(val, 0, sizeof(val));
        CHECK(p_sk_get_val(SHSK_ASSOC_USER, L".zlinks75a", L"Application", &ty, val, &cb) == S_OK);
        CHECK(ty == REG_SZ && wcscmp(val, L"ZeroLinks75A.exe") == 0);
        CHECK(p_assoc_a(0, (LPCSTR)(odd_ext + 1), NULL) == S_OK);
        cb = sizeof(val);
        CHECK(FAILED(p_sk_get_val(SHSK_ASSOC_USER, L".zlinks75a", L"Application", &ty, val, &cb)));

        p_RegDeleteTreeW(HKEY_CURRENT_USER, key_w);
        p_RegDeleteTreeW(HKEY_CURRENT_USER, key_a);
    }

    // 4. #421 SHLoadPersistedDataObject
    {
        CHECK(p_load_do(NULL, NULL) == E_POINTER);
        CHECK(p_load_do(NULL, (void **)(uintptr_t)1u) == E_POINTER);

        void *out = (void *)(uintptr_t)0xDEADu;
        CHECK(p_load_do(NULL, &out) == E_INVALIDARG);
        CHECK(out == NULL);

        out = (void *)(uintptr_t)0xBEEFu;
        CHECK(p_load_do((void *)(uintptr_t)1u, &out) == E_POINTER);
        CHECK(out == NULL);

        GuestDataObj good = { kDataObjVtbl, 1, 1, 0, 0 };
        BYTE odd_ppdo[1 + sizeof(void *) + 1];
        memset(odd_ppdo, 0x5A, sizeof(odd_ppdo));
        CHECK(p_load_do(&good, (void **)(void *)(odd_ppdo + 1)) == S_OK);
        CHECK(odd_ppdo[0] == 0x5A && odd_ppdo[sizeof(odd_ppdo) - 1] == 0x5A);
        void *loaded = NULL;
        memcpy(&loaded, odd_ppdo + 1, sizeof(loaded));
        CHECK(loaded == &good && good.refs == 2 && good.qi_calls == 1);

        // Invoke IDataObject::QueryGetData (slot 5) through the returned pointer.
        typedef HRESULT (WINAPI *qgd_fn)(void *, void *);
        typedef ULONG (WINAPI *rel_fn)(void *);
        void *const *vt = *(void *const *const *)loaded;
        CHECK(((qgd_fn)vt[5])(loaded, NULL) == S_OK);
        CHECK(good.query_get_data_calls == 1);
        CHECK(((rel_fn)vt[2])(loaded) == 1);

        GuestDataObj plain = { kDataObjVtbl, 1, 0, 0, 0 };
        out = (void *)(uintptr_t)0x7777u;
        CHECK(p_load_do(&plain, &out) == E_NOINTERFACE);
        CHECK(out == NULL && plain.refs == 1);
    }

    // 5. #470 IUnknown_ProfferServiceOld
    {
        DWORD cookie = 0;
        CHECK(p_proffer_old(NULL, &kSidCustomProffer, &kSidSampleService, NULL, &cookie) == E_FAIL);
        CHECK(p_proffer_old((void *)(uintptr_t)1u, &kSidCustomProffer, &kSidSampleService,
                            NULL, &cookie) == E_POINTER);
        CHECK(p_proffer_old(NULL, NULL, &kSidSampleService, NULL, &cookie) == E_POINTER);

        GuestProffer proffer = { kProfferVtbl, 1, 0, 0, { 0, 0, 0, { 0 } }, NULL, 0, 0x7501u };
        GuestSite site = { kSiteVtbl, 1, &proffer, 0 };

        // Wrong proffer SID must fail with E_NOINTERFACE.
        CHECK(p_proffer_old(&site, &kIidProfferService, &kSidSampleService, &site, &cookie) ==
              E_NOINTERFACE);
        CHECK(proffer.refs == 1 && proffer.proffer_calls == 0);

        // Positive ProfferService with odd-aligned GUIDs and cookie.
        BYTE odd_psid[1 + sizeof(GUID) + 1];
        BYTE odd_ssid[1 + sizeof(GUID) + 1];
        BYTE odd_cookie[1 + sizeof(DWORD) + 1];
        memset(odd_psid, 0x11, sizeof(odd_psid));
        memset(odd_ssid, 0x22, sizeof(odd_ssid));
        memset(odd_cookie, 0x33, sizeof(odd_cookie));
        memcpy(odd_psid + 1, &kSidCustomProffer, sizeof(GUID));
        memcpy(odd_ssid + 1, &kSidSampleService, sizeof(GUID));
        DWORD zero = 0;
        memcpy(odd_cookie + 1, &zero, sizeof(DWORD));

        CHECK(p_proffer_old(&site,
                            (const GUID *)(const void *)(odd_psid + 1),
                            (const GUID *)(const void *)(odd_ssid + 1),
                            &site,
                            (DWORD *)(void *)(odd_cookie + 1)) == S_OK);
        CHECK(odd_cookie[0] == 0x33 && odd_cookie[sizeof(odd_cookie) - 1] == 0x33);
        DWORD got_cookie = 0;
        memcpy(&got_cookie, odd_cookie + 1, sizeof(DWORD));
        CHECK(got_cookie == 0x7501u);
        CHECK(proffer.proffer_calls == 1 && proffer.refs == 1);
        CHECK(guid_eq(&proffer.last_service_sid, &kSidSampleService));
        CHECK(proffer.last_provider == &site);

        // Positive RevokeService (psp == NULL) reads unaligned cookie and preserves *pdwCookie.
        CHECK(p_proffer_old(&site,
                            (const GUID *)(const void *)(odd_psid + 1),
                            NULL,
                            NULL,
                            (DWORD *)(void *)(odd_cookie + 1)) == S_OK);
        CHECK(proffer.revoke_calls == 1 && proffer.last_revoked_cookie == 0x7501u);
        CHECK(proffer.refs == 1);
        DWORD after_cookie = 0;
        memcpy(&after_cookie, odd_cookie + 1, sizeof(DWORD));
        CHECK(after_cookie == 0x7501u);

        // Negative null cookie on proffer and revoke still releases IProfferService.
        CHECK(p_proffer_old(&site, &kSidCustomProffer, &kSidSampleService, &site, NULL) == E_POINTER);
        CHECK(p_proffer_old(&site, &kSidCustomProffer, NULL, NULL, NULL) == E_POINTER);
        CHECK(proffer.refs == 1 && site.refs == 1);
    }

    // 6. #550 GetTemplateInfoFromHandle
    {
        BYTE hash[16];
        DWORD size = 0;
        CHECK(p_tpl_info(INVALID_HANDLE_VALUE, NULL, &size) == E_POINTER);
        CHECK(p_tpl_info(INVALID_HANDLE_VALUE, hash, NULL) == E_POINTER);
        CHECK(p_tpl_info(INVALID_HANDLE_VALUE, (BYTE *)(uintptr_t)1u, &size) == E_POINTER);
        CHECK(p_tpl_info(INVALID_HANDLE_VALUE, hash, (DWORD *)(uintptr_t)1u) == E_POINTER);
        CHECK(p_tpl_info(INVALID_HANDLE_VALUE, hash, &size) == E_FAIL);
        CHECK(p_tpl_info(NULL, hash, &size) == E_FAIL);

        WCHAR tpl_path[MAX_PATH];
        wcscpy(tpl_path, temp_dir);
        wcscat(tpl_path, L"zero_links75_template.htt");
        HANDLE h = CreateFileW(tpl_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ, NULL,
                               CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(h != INVALID_HANDLE_VALUE);
        const char payload[] = "message digest";
        DWORD written = 0;
        CHECK(WriteFile(h, payload, 14, &written, NULL) && written == 14);
        CHECK(SetFilePointer(h, 0, NULL, FILE_BEGIN) == 0);

        BYTE odd_hash[1 + 16 + 1];
        BYTE odd_size[1 + 4 + 1];
        memset(odd_hash, 0x99, sizeof(odd_hash));
        memset(odd_size, 0x77, sizeof(odd_size));
        CHECK(p_tpl_info(h, odd_hash + 1, (DWORD *)(void *)(odd_size + 1)) == S_OK);
        CHECK(odd_hash[0] == 0x99 && odd_hash[17] == 0x99);
        CHECK(odd_size[0] == 0x77 && odd_size[5] == 0x77);
        static const BYTE kExpectedMd5[16] = {
            0xF9, 0x6B, 0x69, 0x7D, 0x7C, 0xB7, 0x93, 0x8D,
            0x52, 0x5A, 0x2F, 0x31, 0xAA, 0xF1, 0x61, 0xD0
        };
        CHECK(memcmp(odd_hash + 1, kExpectedMd5, 16) == 0);
        DWORD got_size = 0;
        memcpy(&got_size, odd_size + 1, sizeof(DWORD));
        CHECK(got_size == 14u);
        CHECK(CloseHandle(h));
        // Closed handle must fail cleanly.
        CHECK(p_tpl_info(h, hash, &size) == E_FAIL);
        DeleteFileW(tpl_path);

        // Empty file -> RFC 1321 MD5 of "" and size 0.
        WCHAR empty_path[MAX_PATH];
        wcscpy(empty_path, temp_dir);
        wcscat(empty_path, L"zero_links75_empty.htt");
        HANDLE he = CreateFileW(empty_path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ, NULL,
                                CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(he != INVALID_HANDLE_VALUE);
        CHECK(p_tpl_info(he, hash, &size) == S_OK);
        static const BYTE kEmptyMd5[16] = {
            0xD4, 0x1D, 0x8C, 0xD9, 0x8F, 0x00, 0xB2, 0x04,
            0xE9, 0x80, 0x09, 0x98, 0xEC, 0xF8, 0x42, 0x7E
        };
        CHECK(memcmp(hash, kEmptyMd5, 16) == 0 && size == 0u);
        CHECK(CloseHandle(he));
        DeleteFileW(empty_path);
    }

    puts("PASS zero_links75");
    return 0;
}
