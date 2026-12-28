// Dynamic Win64 guest test for verified shdocvw.dll -> ieframe.dll forwarded
// ordinal-only exports:
//   #103 CreateShortcutInDirW            (ieframe.dll RVA 0x188110)
//   #105 CreateShortcutInDirEx           (ieframe.dll RVA 0x187f40)
//   #141 IEInvalidateImageList           (ieframe.dll RVA 0x15c010)
//   #142 IEMapPIDLToSystemImageListIndex (ieframe.dll RVA 0x15c080)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define HR_OK          ((HRESULT)0x00000000L)
#define HR_NOINTERFACE ((HRESULT)0x80004002L)
#define HR_POINTER     ((HRESULT)0x80004003L)
#define HR_INVALIDARG  ((HRESULT)0x80070057L)

typedef struct CreateShortcutInDirParams {
    const void *pidlTarget;   // +0x00
    LPCWSTR     pszTitle;     // +0x08
    LPCWSTR     pszDir;       // +0x10
    LPWSTR      pszOut;       // +0x18
    int         cchOut;       // +0x20
    UINT        uCodePage;    // +0x24
    BOOL        bUnique;      // +0x28
    DWORD       reserved2c;   // +0x2c
    void       *pcmdTarget;   // +0x30
    uintptr_t   reserved38;   // +0x38
    DWORD       dwFlags;      // +0x40
    DWORD       reserved44;   // +0x44
} CreateShortcutInDirParams;

typedef char check_params_size[(sizeof(CreateShortcutInDirParams) == 0x48) ? 1 : -1];
typedef char check_params_unique[(offsetof(CreateShortcutInDirParams, bUnique) == 0x28) ? 1 : -1];
typedef char check_params_cmd[(offsetof(CreateShortcutInDirParams, pcmdTarget) == 0x30) ? 1 : -1];
typedef char check_params_flags[(offsetof(CreateShortcutInDirParams, dwFlags) == 0x40) ? 1 : -1];

typedef HRESULT (WINAPI *create_shortcut_w_fn)(const void *, LPCWSTR, LPCWSTR, LPWSTR, UINT);
typedef HRESULT (WINAPI *create_shortcut_ex_fn)(const CreateShortcutInDirParams *);
typedef void    (WINAPI *ie_invalidate_il_fn)(void);
typedef int     (WINAPI *ie_map_pidl_il_fn)(void *, const void *, int *);

typedef HRESULT (WINAPI *sh_get_desktop_folder_fn)(void **);
typedef void   *(WINAPI *il_create_from_path_w_fn)(LPCWSTR);
typedef void    (WINAPI *il_free_fn)(void *);
typedef int     (WINAPI *sh_map_pidl_il_fn)(void *, const void *, int *);
typedef int     (WINAPI *shell_get_cached_il_w_fn)(LPCWSTR, int, UINT);

static const BYTE CLSID_INTERNET_BYTES[16] = {
    0x80, 0x53, 0x1c, 0x87, 0xa0, 0x42, 0x69, 0x10,
    0xa2, 0xea, 0x08, 0x00, 0x2b, 0x30, 0x30, 0x9d
};

static const GUID IID_IEXTRACTICONW = {
    0x000214fau, 0x0000u, 0x0000u,
    { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};

static size_t build_url_pidl_wide(BYTE *buf, size_t cap, LPCWSTR url) {
    size_t len = wcslen(url) + 1;
    size_t cb1 = 8 + len * 2;
    size_t total = 0x14 + cb1 + 2;
    if (total > cap) return 0;
    WORD cb0 = 0x0014;
    memcpy(buf + 0, &cb0, 2);
    buf[2] = 0x1f;
    buf[3] = 0x80;
    memcpy(buf + 4, CLSID_INTERNET_BYTES, 16);
    WORD cb1_w = (WORD)cb1;
    memcpy(buf + 0x14, &cb1_w, 2);
    buf[0x16] = 0x61;
    buf[0x17] = 0x80;
    memset(buf + 0x18, 0, 4);
    memcpy(buf + 0x1c, url, len * 2);
    WORD term = 0;
    memcpy(buf + 0x14 + cb1, &term, 2);
    return total;
}

static size_t build_url_pidl_ansi(BYTE *buf, size_t cap, const char *url) {
    size_t len = strlen(url) + 1;
    size_t cb1 = 8 + len;
    size_t total = 0x14 + cb1 + 2;
    if (total > cap) return 0;
    WORD cb0 = 0x0014;
    memcpy(buf + 0, &cb0, 2);
    buf[2] = 0x1f;
    buf[3] = 0x80;
    memcpy(buf + 4, CLSID_INTERNET_BYTES, 16);
    WORD cb1_w = (WORD)cb1;
    memcpy(buf + 0x14, &cb1_w, 2);
    buf[0x16] = 0x61;
    buf[0x17] = 0x00;
    memset(buf + 0x18, 0, 4);
    memcpy(buf + 0x1c, url, len);
    WORD term = 0;
    memcpy(buf + 0x14 + cb1, &term, 2);
    return total;
}

static BOOL read_file_text(LPCWSTR path, char *out, DWORD cap, DWORD *out_len) {
    HANDLE h = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD got = 0;
    BOOL ok = ReadFile(h, out, cap - 1, &got, NULL);
    CloseHandle(h);
    if (!ok) return FALSE;
    out[got] = '\0';
    if (out_len) *out_len = got;
    return TRUE;
}

static BOOL write_temp_file(LPCWSTR path, const char *data, DWORD len) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static ULONG com_release_obj(void *obj) {
    typedef ULONG (WINAPI *rel_fn)(void *);
    void **vtbl = *(void ***)obj;
    return ((rel_fn)vtbl[2])(obj);
}

// --- Guest COM IOleCommandTarget stub (validated by #105 pcmdTarget) ---

typedef struct GuestCmdTarget GuestCmdTarget;
typedef struct GuestCmdVtbl {
    HRESULT (WINAPI *QueryInterface)(GuestCmdTarget *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(GuestCmdTarget *);
    ULONG   (WINAPI *Release)(GuestCmdTarget *);
    HRESULT (WINAPI *QueryStatus)(GuestCmdTarget *, const GUID *, ULONG, void *, void *);
    HRESULT (WINAPI *Exec)(GuestCmdTarget *, const GUID *, DWORD, DWORD, void *, void *);
} GuestCmdVtbl;

struct GuestCmdTarget {
    const GuestCmdVtbl *lpVtbl;
    LONG refs;
};

static HRESULT WINAPI cmd_qi(GuestCmdTarget *self, const GUID *riid, void **ppv) {
    (void)self; (void)riid;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    return HR_NOINTERFACE;
}
static ULONG WINAPI cmd_addref(GuestCmdTarget *self) { return (ULONG)(++self->refs); }
static ULONG WINAPI cmd_release(GuestCmdTarget *self) { return (ULONG)(--self->refs); }
static HRESULT WINAPI cmd_query(GuestCmdTarget *self, const GUID *g, ULONG c, void *p, void *t) {
    (void)self; (void)g; (void)c; (void)p; (void)t;
    return HR_OK;
}
static HRESULT WINAPI cmd_exec(GuestCmdTarget *self, const GUID *g, DWORD id, DWORD opt, void *in, void *out) {
    (void)self; (void)g; (void)id; (void)opt; (void)in; (void)out;
    return HR_OK;
}
static const GuestCmdVtbl g_cmd_vtbl = { cmd_qi, cmd_addref, cmd_release, cmd_query, cmd_exec };

// --- Guest COM IShellFolder + IExtractIconW (callback verification for #142) ---

typedef struct GuestExtractIcon GuestExtractIcon;
typedef struct GuestExtractIconVtbl {
    HRESULT (WINAPI *QueryInterface)(GuestExtractIcon *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(GuestExtractIcon *);
    ULONG   (WINAPI *Release)(GuestExtractIcon *);
    HRESULT (WINAPI *GetIconLocation)(GuestExtractIcon *, UINT, LPWSTR, UINT, int *, UINT *);
    HRESULT (WINAPI *Extract)(GuestExtractIcon *, LPCWSTR, UINT, HICON *, HICON *, UINT);
} GuestExtractIconVtbl;

struct GuestExtractIcon {
    const GuestExtractIconVtbl *lpVtbl;
    LONG refs;
    int location_calls;
    WCHAR icon_module[MAX_PATH];
    int icon_index;
};

static HRESULT WINAPI ext_qi(GuestExtractIcon *self, const GUID *riid, void **ppv) {
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (riid && memcmp(riid, &IID_IEXTRACTICONW, sizeof(GUID)) == 0) {
        self->refs++;
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}
static ULONG WINAPI ext_addref(GuestExtractIcon *self) { return (ULONG)(++self->refs); }
static ULONG WINAPI ext_release(GuestExtractIcon *self) { return (ULONG)(--self->refs); }
static HRESULT WINAPI ext_get_location(
    GuestExtractIcon *self,
    UINT uFlags,
    LPWSTR pszIconFile,
    UINT cchMax,
    int *piIndex,
    UINT *pwFlags
) {
    (void)uFlags;
    self->location_calls++;
    if (!pszIconFile || cchMax == 0 || !piIndex || !pwFlags) return HR_INVALIDARG;
    size_t len = wcslen(self->icon_module);
    if (len >= cchMax) len = cchMax - 1;
    memcpy(pszIconFile, self->icon_module, len * sizeof(WCHAR));
    pszIconFile[len] = 0;
    *piIndex = self->icon_index;
    *pwFlags = 0;
    return HR_OK;
}
static HRESULT WINAPI ext_extract(
    GuestExtractIcon *self,
    LPCWSTR file,
    UINT idx,
    HICON *large,
    HICON *small,
    UINT size
) {
    (void)self; (void)file; (void)idx; (void)large; (void)small; (void)size;
    return S_FALSE;
}
static const GuestExtractIconVtbl g_extract_vtbl = {
    ext_qi, ext_addref, ext_release, ext_get_location, ext_extract
};

typedef struct GuestFolder GuestFolder;
typedef struct GuestFolderVtbl {
    HRESULT (WINAPI *QueryInterface)(GuestFolder *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(GuestFolder *);
    ULONG   (WINAPI *Release)(GuestFolder *);
    HRESULT (WINAPI *slot3)(GuestFolder *);
    HRESULT (WINAPI *slot4)(GuestFolder *);
    HRESULT (WINAPI *slot5)(GuestFolder *);
    HRESULT (WINAPI *slot6)(GuestFolder *);
    HRESULT (WINAPI *slot7)(GuestFolder *);
    HRESULT (WINAPI *slot8)(GuestFolder *);
    HRESULT (WINAPI *slot9)(GuestFolder *);
    HRESULT (WINAPI *GetUIObjectOf)(
        GuestFolder *, HWND, UINT, const void *const *, const GUID *, UINT *, void **);
    HRESULT (WINAPI *slot11)(GuestFolder *);
    HRESULT (WINAPI *slot12)(GuestFolder *);
} GuestFolderVtbl;

struct GuestFolder {
    const GuestFolderVtbl *lpVtbl;
    LONG refs;
    int ui_calls;
    GuestExtractIcon *extractor;
};

static HRESULT WINAPI gf_qi(GuestFolder *self, const GUID *riid, void **ppv) {
    (void)self; (void)riid;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    return HR_NOINTERFACE;
}
static ULONG WINAPI gf_addref(GuestFolder *self) { return (ULONG)(++self->refs); }
static ULONG WINAPI gf_release(GuestFolder *self) { return (ULONG)(--self->refs); }
static HRESULT WINAPI gf_noop(GuestFolder *self) { (void)self; return HR_NOINTERFACE; }
static HRESULT WINAPI gf_get_ui_object_of(
    GuestFolder *self,
    HWND hwnd,
    UINT cidl,
    const void *const *apidl,
    const GUID *riid,
    UINT *rgfReserved,
    void **ppv
) {
    (void)hwnd; (void)rgfReserved;
    self->ui_calls++;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (cidl != 1 || !apidl || !apidl[0] || !riid) return HR_INVALIDARG;
    if (memcmp(riid, &IID_IEXTRACTICONW, sizeof(GUID)) == 0 && self->extractor) {
        self->extractor->refs++;
        *ppv = self->extractor;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}
static const GuestFolderVtbl g_folder_vtbl = {
    gf_qi, gf_addref, gf_release,
    gf_noop, gf_noop, gf_noop, gf_noop, gf_noop, gf_noop, gf_noop,
    gf_get_ui_object_of, gf_noop, gf_noop
};

#define ORDINAL_ONLY(mod, type, var, ord, hidden) \
    type var = (type)(void *)GetProcAddress((mod), MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL); \
    CHECK(GetProcAddress((mod), hidden) == NULL); \
    CHECK(GetProcAddress((mod), "#" #ord) == NULL)

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE shdocvw = LoadLibraryW(L"shdocvw.dll");
    HMODULE shell32 = LoadLibraryW(L"shell32.dll");
    CHECK(k32 && shdocvw && shell32);
    CHECK(is_port_builtin(k32) && is_port_builtin(shdocvw) && is_port_builtin(shell32));

    // #102 still resolves to its explicit Wine exception thunk.
    ORDINAL_ONLY(shdocvw, create_shortcut_w_fn, p_create_w, 103, "CreateShortcutInDirW");
    ORDINAL_ONLY(shdocvw, create_shortcut_ex_fn, p_create_ex, 105, "CreateShortcutInDirEx");
    ORDINAL_ONLY(shdocvw, ie_invalidate_il_fn, p_invalidate_il, 141, "IEInvalidateImageList");
    ORDINAL_ONLY(shdocvw, ie_map_pidl_il_fn, p_map_pidl_il, 142, "IEMapPIDLToSystemImageListIndex");
    CHECK(GetProcAddress(shdocvw, MAKEINTRESOURCEA(102)) != NULL);

    sh_get_desktop_folder_fn p_get_desktop =
        (sh_get_desktop_folder_fn)(void *)GetProcAddress(shell32, "SHGetDesktopFolder");
    il_create_from_path_w_fn p_il_create =
        (il_create_from_path_w_fn)(void *)GetProcAddress(shell32, "ILCreateFromPathW");
    il_free_fn p_il_free =
        (il_free_fn)(void *)GetProcAddress(shell32, "ILFree");
    sh_map_pidl_il_fn p_sh_map_pidl =
        (sh_map_pidl_il_fn)(void *)GetProcAddress(shell32, "SHMapPIDLToSystemImageListIndex");
    shell_get_cached_il_w_fn p_get_cached_il =
        (shell_get_cached_il_w_fn)(void *)GetProcAddress(shell32, "Shell_GetCachedImageIndexW");
    CHECK(p_get_desktop && p_il_create && p_il_free && p_sh_map_pidl && p_get_cached_il);

    // Prepare a dedicated guest temp directory.
    WCHAR temp_root[MAX_PATH];
    WCHAR seed_file[MAX_PATH];
    WCHAR work_dir[MAX_PATH];
    WCHAR doc_path[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64);
    CHECK(GetTempFileNameW(temp_root, L"s53", 0, seed_file));
    CHECK(DeleteFileW(seed_file));
    wcscpy(work_dir, seed_file);
    wcscat(work_dir, L"_d");
    CHECK(CreateDirectoryW(work_dir, NULL));
    wcscpy(doc_path, work_dir);
    wcscat(doc_path, L"\\local_doc.txt");
    CHECK(write_temp_file(doc_path, "shortcut-target", 15));

    // Allocate a PAGE_READONLY guard page for negative write checks.
    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    memset(ro_page, 0x33, 4096);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));

    BYTE pidl_https[512];
    BYTE pidl_host[256];
    BYTE pidl_shell[256];
    BYTE pidl_noscheme[256];
    CHECK(build_url_pidl_wide(
        pidl_https, sizeof(pidl_https), L"https://example.invalid/docs/guide.html?q=1#top") > 0);
    CHECK(build_url_pidl_ansi(pidl_host, sizeof(pidl_host), "https://example.invalid/") > 0);
    CHECK(build_url_pidl_wide(pidl_shell, sizeof(pidl_shell), L"shell:Desktop") > 0);
    CHECK(build_url_pidl_ansi(pidl_noscheme, sizeof(pidl_noscheme), "missing scheme text") > 0);

    // 1. Negative checks on #103 and #105 (invalid pointers, read-only output, invalid schemes).
    CHECK(p_create_ex(NULL) == HR_INVALIDARG);
    CHECK(p_create_ex((const CreateShortcutInDirParams *)(uintptr_t)0x1234) == HR_INVALIDARG);
    CHECK(p_create_w(NULL, L"Title", work_dir, NULL, 0) == HR_INVALIDARG);
    CHECK(p_create_w((const void *)(uintptr_t)0x1234, L"Title", work_dir, NULL, 0) == HR_INVALIDARG);
    CHECK(p_create_w(pidl_https, (LPCWSTR)(uintptr_t)0x1234, work_dir, NULL, 0) == HR_INVALIDARG);
    CHECK(p_create_w(pidl_https, L"Title", (LPCWSTR)(uintptr_t)0x1234, NULL, 0) == HR_INVALIDARG);
    CHECK(p_create_w(pidl_https, L"Title", work_dir, (LPWSTR)(uintptr_t)0x1234, 0) == HR_INVALIDARG);
    CHECK(p_create_w(pidl_https, L"RoFail", work_dir, (LPWSTR)ro_page, 0) == HR_INVALIDARG);
    CHECK(p_create_w(pidl_shell, L"ShellFail", work_dir, NULL, 0) == HR_INVALIDARG);
    CHECK(p_create_w(pidl_noscheme, L"NoSchemeFail", work_dir, NULL, 0) == HR_INVALIDARG);

    WCHAR out_buf[MAX_PATH];
    CreateShortcutInDirParams bad_params;
    memset(&bad_params, 0, sizeof(bad_params));
    bad_params.pidlTarget = pidl_https;
    bad_params.pszTitle = L"ZeroCch";
    bad_params.pszDir = work_dir;
    bad_params.pszOut = out_buf;
    bad_params.cchOut = 0;
    CHECK(p_create_ex(&bad_params) == HR_INVALIDARG);
    bad_params.cchOut = MAX_PATH;
    bad_params.pcmdTarget = (void *)(uintptr_t)0x1234;
    CHECK(p_create_ex(&bad_params) == HR_INVALIDARG);

    // 2. Positive #103: dirty title sanitized via PathCleanupSpec + unaligned odd-offset pszOut.
    BYTE raw_out[MAX_PATH * sizeof(WCHAR) + 4];
    memset(raw_out, 0x5A, sizeof(raw_out));
    LPWSTR unaligned_out = (LPWSTR)(void *)(raw_out + 1);
    CHECK(p_create_w(pidl_https, L"My:Site*Link", work_dir, unaligned_out, 65001) == HR_OK);
    CHECK(raw_out[0] == 0x5A);

    WCHAR path1[MAX_PATH];
    memset(path1, 0, sizeof(path1));
    memcpy(path1, raw_out + 1, sizeof(path1) - sizeof(WCHAR));
    WCHAR expected1[MAX_PATH];
    wcscpy(expected1, work_dir);
    wcscat(expected1, L"\\My-Site-Link.url");
    CHECK(_wcsicmp(path1, expected1) == 0);

    char file_text[512];
    DWORD file_len = 0;
    CHECK(read_file_text(expected1, file_text, sizeof(file_text), &file_len));
    CHECK(strcmp(
        file_text,
        "[InternetShortcut]\r\nURL=https://example.invalid/docs/guide.html?q=1#top\r\n") == 0);

    // 3. Positive #103 repeat with NULL pszOut overwrites (bUnique == FALSE in #103) and NULL title derives "guide.url".
    CHECK(p_create_w(pidl_https, L"My:Site*Link", work_dir, NULL, 65001) == HR_OK);
    CHECK(p_create_w(pidl_https, NULL, work_dir, NULL, 0) == HR_OK);
    WCHAR guide_url[MAX_PATH];
    wcscpy(guide_url, work_dir);
    wcscat(guide_url, L"\\guide.url");
    CHECK(read_file_text(guide_url, file_text, sizeof(file_text), &file_len));
    CHECK(strstr(file_text, "URL=https://example.invalid/docs/guide.html?q=1#top") != NULL);

    // 4. Positive #105 with unaligned params struct + bUnique = TRUE -> "My-Site-Link (2).url".
    GuestCmdTarget cmd_obj = { &g_cmd_vtbl, 1 };
    CreateShortcutInDirParams ex_params;
    memset(&ex_params, 0, sizeof(ex_params));
    ex_params.pidlTarget = pidl_https;
    ex_params.pszTitle = L"My:Site*Link";
    ex_params.pszDir = work_dir;
    ex_params.pszOut = out_buf;
    ex_params.cchOut = MAX_PATH;
    ex_params.bUnique = TRUE;
    ex_params.pcmdTarget = &cmd_obj;

    BYTE raw_params[sizeof(CreateShortcutInDirParams) + 4];
    memset(raw_params, 0xA5, sizeof(raw_params));
    memcpy(raw_params + 1, &ex_params, sizeof(ex_params));
    memset(out_buf, 0, sizeof(out_buf));
    CHECK(p_create_ex((const CreateShortcutInDirParams *)(const void *)(raw_params + 1)) == HR_OK);
    CHECK(raw_params[0] == 0xA5 && raw_params[1 + sizeof(ex_params)] == 0xA5);
    CHECK(cmd_obj.refs == 1);

    WCHAR expected2[MAX_PATH];
    wcscpy(expected2, work_dir);
    wcscat(expected2, L"\\My-Site-Link (2).url");
    CHECK(_wcsicmp(out_buf, expected2) == 0);
    CHECK(read_file_text(expected2, file_text, sizeof(file_text), &file_len));
    CHECK(strcmp(
        file_text,
        "[InternetShortcut]\r\nURL=https://example.invalid/docs/guide.html?q=1#top\r\n") == 0);

    // 5. Positive #105 with ANSI host-only URL PIDL + short bounded cchOut (10 WCHARs).
    WCHAR short_out[16];
    for (int i = 0; i < 16; ++i) short_out[i] = 0x55AA;
    CreateShortcutInDirParams host_params;
    memset(&host_params, 0, sizeof(host_params));
    host_params.pidlTarget = pidl_host;
    host_params.pszTitle = NULL;
    host_params.pszDir = work_dir;
    host_params.pszOut = short_out;
    host_params.cchOut = 10;
    CHECK(p_create_ex(&host_params) == HR_OK);
    CHECK(short_out[9] == 0 && wcslen(short_out) == 9);
    CHECK(short_out[10] == 0x55AA && short_out[15] == 0x55AA);
    WCHAR host_url[MAX_PATH];
    wcscpy(host_url, work_dir);
    wcscat(host_url, L"\\example.invalid.url");
    CHECK(read_file_text(host_url, file_text, sizeof(file_text), &file_len));
    CHECK(strcmp(file_text, "[InternetShortcut]\r\nURL=https://example.invalid/\r\n") == 0);

    // 6. Positive #103 from real shell filesystem PIDL -> file:///...local_doc.txt.
    void *fs_pidl = p_il_create(doc_path);
    CHECK(fs_pidl != NULL);
    memset(out_buf, 0, sizeof(out_buf));
    CHECK(p_create_w(fs_pidl, L"LocalDoc", work_dir, out_buf, 0) == HR_OK);
    WCHAR local_url[MAX_PATH];
    wcscpy(local_url, work_dir);
    wcscat(local_url, L"\\LocalDoc.url");
    CHECK(_wcsicmp(out_buf, local_url) == 0);
    CHECK(read_file_text(local_url, file_text, sizeof(file_text), &file_len));
    CHECK(strncmp(file_text, "[InternetShortcut]\r\nURL=file:///", 32) == 0);
    CHECK(strstr(file_text, "local_doc.txt") != NULL);

    // 7. #141 IEInvalidateImageList & #142 IEMapPIDLToSystemImageListIndex:
    //    negative checks, builtin desktop IShellFolder parity, unaligned out, and custom COM callback.
    void *desktop = NULL;
    CHECK(p_get_desktop(&desktop) == HR_OK && desktop != NULL);
    void *dir_pidl = p_il_create(work_dir);
    CHECK(dir_pidl != NULL);

    CHECK(p_map_pidl_il(NULL, dir_pidl, NULL) == -1);
    CHECK(p_map_pidl_il((void *)(uintptr_t)0x1234, dir_pidl, NULL) == -1);
    CHECK(p_map_pidl_il(desktop, NULL, NULL) == -1);
    CHECK(p_map_pidl_il(desktop, (const void *)(uintptr_t)0x1234, NULL) == -1);
    CHECK(p_map_pidl_il(desktop, dir_pidl, (int *)(uintptr_t)0x1234) == -1);
    CHECK(p_map_pidl_il(desktop, dir_pidl, (int *)ro_page) == -1);

    BYTE raw_sel[8];
    memset(raw_sel, 0x5A, sizeof(raw_sel));
    int *unaligned_sel = (int *)(void *)(raw_sel + 1);
    int idx = p_map_pidl_il(desktop, dir_pidl, unaligned_sel);
    int expected_sel = -1;
    int expected_idx = p_sh_map_pidl(desktop, dir_pidl, &expected_sel);
    CHECK(idx >= 0 && idx == expected_idx);
    int got_sel = -1;
    memcpy(&got_sel, raw_sel + 1, sizeof(int));
    CHECK(got_sel == expected_sel);
    CHECK(raw_sel[0] == 0x5A && raw_sel[5] == 0x5A);
    CHECK(p_map_pidl_il(desktop, dir_pidl, NULL) == expected_idx);

    // Call #141 IEInvalidateImageList and verify #142 still returns valid index cleanly.
    p_invalidate_il();
    CHECK(p_map_pidl_il(desktop, dir_pidl, NULL) == expected_idx);

    // Custom guest IShellFolder -> IExtractIconW callback test via #142.
    WCHAR sys_shell[MAX_PATH];
    UINT slen = GetSystemDirectoryW(sys_shell, MAX_PATH - 16);
    CHECK(slen > 0 && slen < MAX_PATH - 16);
    wcscat(sys_shell, L"\\shell32.dll");
    int cached_open_folder = p_get_cached_il(sys_shell, -5, 0);
    CHECK(cached_open_folder >= 0);

    GuestExtractIcon extractor;
    memset(&extractor, 0, sizeof(extractor));
    extractor.lpVtbl = &g_extract_vtbl;
    extractor.refs = 0;
    wcscpy(extractor.icon_module, sys_shell);
    extractor.icon_index = -5;

    GuestFolder folder;
    memset(&folder, 0, sizeof(folder));
    folder.lpVtbl = &g_folder_vtbl;
    folder.refs = 1;
    folder.extractor = &extractor;

    int cb_sel = -1;
    int cb_idx = p_map_pidl_il(&folder, dir_pidl, &cb_sel);
    CHECK(folder.ui_calls == 1 && extractor.location_calls == 1);
    CHECK(folder.refs == 1 && extractor.refs == 0);
    CHECK(cb_idx == cached_open_folder && cb_sel == cached_open_folder);

    // Cleanup guest objects & temp files.
    p_il_free(dir_pidl);
    p_il_free(fs_pidl);
    com_release_obj(desktop);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    CHECK(DeleteFileW(expected1));
    CHECK(DeleteFileW(expected2));
    CHECK(DeleteFileW(guide_url));
    CHECK(DeleteFileW(host_url));
    CHECK(DeleteFileW(local_url));
    CHECK(DeleteFileW(doc_path));
    CHECK(RemoveDirectoryW(work_dir));

    CHECK(FreeLibrary(shell32));
    CHECK(FreeLibrary(shdocvw));
    puts("PASS zero_shortcuts53");
    return 0;
}
