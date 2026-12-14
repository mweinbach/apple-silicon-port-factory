// Dynamic Win64 guest checks for windows.storage.dll Shell link serialization
// and folder localization exports:
//   SerializeLinkToText, DeserializeTextToLink, CreateLocalizationDesktopIni.
// ABI, LSB-first 6-bit codec, and behavior verified statically against retail
// x64 windows.storage.dll.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define HR_PATH_NOT_FOUND ((HRESULT)0x80070003L)
#define HR_NOACCESS       ((HRESULT)0x800703E6L)

#define SLDF_HAS_NAME_VAL         0x00000004u
#define SLDF_HAS_WORKINGDIR_VAL   0x00000010u
#define SLDF_HAS_ARGS_VAL         0x00000020u
#define SLDF_HAS_ICONLOCATION_VAL 0x00000040u
#define SLDF_UNICODE_VAL          0x00000080u

typedef HRESULT (WINAPI *pfn_serialize_link)(void *, LPWSTR *);
typedef HRESULT (WINAPI *pfn_deserialize_link)(LPCWSTR, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_create_loc_ini)(LPCWSTR, LPCWSTR);

typedef HRESULT (WINAPI *pfn_co_init_ex)(void *, DWORD);
typedef void    (WINAPI *pfn_co_uninit)(void);
typedef HRESULT (WINAPI *pfn_co_reg_class)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *pfn_co_revoke_class)(DWORD);
typedef HRESULT (WINAPI *pfn_sh_get_localized_name)(LPCWSTR, LPWSTR, UINT, int *);

typedef HRESULT (WINAPI *pfn_stream_read)(void *, void *, ULONG, ULONG *);
typedef HRESULT (WINAPI *pfn_stream_write)(void *, const void *, ULONG, ULONG *);

static const GUID k_clsid_shell_link = {
    0x00021401u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iclassfactory = {
    0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ipersist = {
    0x0000010Cu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ipersist_stream = {
    0x00000109u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ishell_link_w = {
    0x000214F9u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_guest_custom = {
    0x7A41D8A1u, 0x9D8Cu, 0x4C32u, {0x9A, 0x51, 0x22, 0x4B, 0x4B, 0x22, 0xF0, 0x02}};

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static void com_release_raw(void *obj) {
    typedef ULONG (WINAPI *rel_fn)(void *);
    void **vtbl = *(void ***)obj;
    ((rel_fn)vtbl[2])(obj);
}

// ---------------------------------------------------------------------------
// Guest IPersistStream + IClassFactory for testing guest callback routes
// ---------------------------------------------------------------------------

typedef struct {
    void **vtbl;
    LONG refs;
    int save_calls;
    int load_calls;
    HRESULT save_hr;
    HRESULT load_hr;
    const BYTE *payload;
    ULONG payload_len;
    BYTE loaded[1024];
    ULONG loaded_len;
} guest_persist;

static HRESULT WINAPI gp_qi(void *self, const GUID *riid, void **ppv) {
    guest_persist *o = (guest_persist *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_POINTER;
    if (guid_eq(riid, &k_iid_iunknown) ||
        guid_eq(riid, &k_iid_ipersist) ||
        guid_eq(riid, &k_iid_ipersist_stream) ||
        guid_eq(riid, &k_iid_guest_custom)) {
        InterlockedIncrement(&o->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gp_addref(void *self) {
    guest_persist *o = (guest_persist *)self;
    return (ULONG)InterlockedIncrement(&o->refs);
}

static ULONG WINAPI gp_release(void *self) {
    guest_persist *o = (guest_persist *)self;
    return (ULONG)InterlockedDecrement(&o->refs);
}

static HRESULT WINAPI gp_get_class_id(void *self, GUID *pclsid) {
    (void)self;
    if (!pclsid) return E_POINTER;
    *pclsid = k_clsid_shell_link;
    return S_OK;
}

static HRESULT WINAPI gp_is_dirty(void *self) {
    (void)self;
    return S_FALSE;
}

static HRESULT WINAPI gp_load(void *self, void *pstm) {
    guest_persist *o = (guest_persist *)self;
    o->load_calls++;
    o->loaded_len = 0;
    if (!pstm) return E_INVALIDARG;
    void **vtbl = *(void ***)pstm;
    pfn_stream_read read_fn = (pfn_stream_read)vtbl[3];
    ULONG total = 0;
    while (total < sizeof(o->loaded)) {
        ULONG got = 0;
        HRESULT hr = read_fn(pstm, o->loaded + total, (ULONG)(sizeof(o->loaded) - total), &got);
        if (hr < 0) return hr;
        if (got == 0) break;
        total += got;
        if (hr == S_FALSE) break;
    }
    o->loaded_len = total;
    return o->load_hr;
}

static HRESULT WINAPI gp_save(void *self, void *pstm, BOOL clear_dirty) {
    guest_persist *o = (guest_persist *)self;
    (void)clear_dirty;
    o->save_calls++;
    if (o->save_hr < 0) return o->save_hr;
    if (!pstm) return E_INVALIDARG;
    if (o->payload_len > 0) {
        void **vtbl = *(void ***)pstm;
        pfn_stream_write write_fn = (pfn_stream_write)vtbl[4];
        ULONG written = 0;
        HRESULT hr = write_fn(pstm, o->payload, o->payload_len, &written);
        if (hr < 0) return hr;
        if (written != o->payload_len) return E_FAIL;
    }
    return S_OK;
}

static HRESULT WINAPI gp_get_size_max(void *self, ULARGE_INTEGER *pcb) {
    guest_persist *o = (guest_persist *)self;
    if (!pcb) return E_POINTER;
    pcb->QuadPart = o->payload_len;
    return S_OK;
}

static void *g_guest_persist_vtbl[8] = {
    (void *)gp_qi,
    (void *)gp_addref,
    (void *)gp_release,
    (void *)gp_get_class_id,
    (void *)gp_is_dirty,
    (void *)gp_load,
    (void *)gp_save,
    (void *)gp_get_size_max,
};

typedef struct {
    void **vtbl;
    LONG refs;
    guest_persist *target;
} guest_factory;

static HRESULT WINAPI gf_qi(void *self, const GUID *riid, void **ppv) {
    guest_factory *f = (guest_factory *)self;
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iclassfactory)) {
        InterlockedIncrement(&f->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gf_addref(void *self) {
    guest_factory *f = (guest_factory *)self;
    return (ULONG)InterlockedIncrement(&f->refs);
}

static ULONG WINAPI gf_release(void *self) {
    guest_factory *f = (guest_factory *)self;
    return (ULONG)InterlockedDecrement(&f->refs);
}

static HRESULT WINAPI gf_create_instance(void *self, void *outer, const GUID *riid, void **ppv) {
    guest_factory *f = (guest_factory *)self;
    if (outer) return (HRESULT)0x80040110L;
    return gp_qi(f->target, riid, ppv);
}

static HRESULT WINAPI gf_lock_server(void *self, BOOL lock) {
    (void)self;
    (void)lock;
    return S_OK;
}

static void *g_guest_factory_vtbl[5] = {
    (void *)gf_qi,
    (void *)gf_addref,
    (void *)gf_release,
    (void *)gf_create_instance,
    (void *)gf_lock_server,
};

static size_t append_shllink_str(BYTE *dst, size_t off, LPCWSTR s) {
    WORD cch = (WORD)wcslen(s);
    memcpy(dst + off, &cch, 2);
    off += 2;
    memcpy(dst + off, s, (size_t)cch * 2);
    off += (size_t)cch * 2;
    return off;
}

static ULONG build_ms_shllink_blob(BYTE *buf, size_t cap) {
    if (cap < 512) return 0;
    memset(buf, 0, cap);
    DWORD hdr_size = 0x4Cu;
    DWORD flags = SLDF_HAS_NAME_VAL | SLDF_HAS_WORKINGDIR_VAL |
                  SLDF_HAS_ARGS_VAL | SLDF_HAS_ICONLOCATION_VAL | SLDF_UNICODE_VAL;
    DWORD attrs = 0x20u;
    DWORD fsize = 1234u;
    DWORD icon_idx = 5u;
    DWORD show_cmd = 1u;
    WORD hotkey = 0x0242u;
    memcpy(buf + 0, &hdr_size, 4);
    memcpy(buf + 4, &k_clsid_shell_link, 16);
    memcpy(buf + 20, &flags, 4);
    memcpy(buf + 24, &attrs, 4);
    memcpy(buf + 52, &fsize, 4);
    memcpy(buf + 56, &icon_idx, 4);
    memcpy(buf + 60, &show_cmd, 4);
    memcpy(buf + 64, &hotkey, 2);

    size_t off = 0x4Cu;
    off = append_shllink_str(buf, off, L"Dynamic Guest Link");
    off = append_shllink_str(buf, off, L"C:\\Work");
    off = append_shllink_str(buf, off, L"--guest-arg");
    off = append_shllink_str(buf, off, L"C:\\Windows\\System32\\shell32.dll");
    DWORD term = 0u;
    memcpy(buf + off, &term, 4);
    off += 4;
    return (ULONG)off;
}

static BYTE g_non_exec_data[16] = { 0xC3, 0xC3, 0xC3, 0xC3 };

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE sh32 = LoadLibraryW(L"shell32.dll");
    CHECK(ws && ole && sh32);
    CHECK(is_port_builtin(ws) && is_port_builtin(ole) && is_port_builtin(sh32));

    pfn_serialize_link p_serialize =
        (pfn_serialize_link)(void *)GetProcAddress(ws, "SerializeLinkToText");
    pfn_deserialize_link p_deserialize =
        (pfn_deserialize_link)(void *)GetProcAddress(ws, "DeserializeTextToLink");
    pfn_create_loc_ini p_create_loc_ini =
        (pfn_create_loc_ini)(void *)GetProcAddress(ws, "CreateLocalizationDesktopIni");
    CHECK(p_serialize && p_deserialize && p_create_loc_ini);

    pfn_co_init_ex p_co_init = (pfn_co_init_ex)(void *)GetProcAddress(ole, "CoInitializeEx");
    pfn_co_uninit p_co_uninit = (pfn_co_uninit)(void *)GetProcAddress(ole, "CoUninitialize");
    pfn_co_reg_class p_co_reg =
        (pfn_co_reg_class)(void *)GetProcAddress(ole, "CoRegisterClassObject");
    pfn_co_revoke_class p_co_revoke =
        (pfn_co_revoke_class)(void *)GetProcAddress(ole, "CoRevokeClassObject");
    pfn_sh_get_localized_name p_get_loc_name =
        (pfn_sh_get_localized_name)(void *)GetProcAddress(sh32, "SHGetLocalizedName");
    CHECK(p_co_init && p_co_uninit && p_co_reg && p_co_revoke && p_get_loc_name);

    // 1. SerializeLinkToText: verified LSB-first 6-bit codec, unaligned out,
    //    error propagation, and non-executable vtable slot rejection.
    {
        static const BYTE v1[1] = { 0xAB };
        static const BYTE v2[2] = { 0xAB, 0xCD };
        static const BYTE v3[3] = { 0x12, 0x34, 0x56 };
        const struct {
            const BYTE *data;
            ULONG len;
            LPCWSTR expected;
        } cases[4] = {
            { NULL, 0, L"" },
            { v1, 1, L"rC" },
            { v2, 2, L"r2M" },
            { v3, 3, L"SQjV" },
        };

        for (int i = 0; i < 4; ++i) {
            guest_persist gp;
            memset(&gp, 0, sizeof(gp));
            gp.vtbl = g_guest_persist_vtbl;
            gp.refs = 1;
            gp.save_hr = S_OK;
            gp.payload = cases[i].data;
            gp.payload_len = cases[i].len;

            BYTE raw_out[sizeof(LPWSTR) + 2];
            memset(raw_out, 0xA5, sizeof(raw_out));
            LPWSTR *unaligned_out = (LPWSTR *)(void *)(raw_out + 1);

            CHECK(p_serialize(&gp, unaligned_out) == S_OK);
            CHECK(raw_out[0] == 0xA5 && raw_out[sizeof(LPWSTR) + 1] == 0xA5);

            LPWSTR out = NULL;
            memcpy(&out, raw_out + 1, sizeof(out));
            CHECK(out != NULL);
            CHECK(wcscmp(out, cases[i].expected) == 0);
            CHECK(LocalFree(out) == NULL);
            CHECK(gp.refs == 1 && gp.save_calls == 1);
        }

        // Save error propagation and balanced Release.
        guest_persist failing;
        memset(&failing, 0, sizeof(failing));
        failing.vtbl = g_guest_persist_vtbl;
        failing.refs = 1;
        failing.save_hr = E_FAIL;
        LPWSTR out = (LPWSTR)(UINT_PTR)0x1234;
        CHECK(p_serialize(&failing, &out) == E_FAIL);
        CHECK(out == NULL && failing.refs == 1);

        // Non-executable data vtable slot must be rejected with E_POINTER.
        void *bad_vtbl[8] = {
            g_non_exec_data, g_non_exec_data, g_non_exec_data, g_non_exec_data,
            g_non_exec_data, g_non_exec_data, g_non_exec_data, g_non_exec_data,
        };
        void *bad_obj = bad_vtbl;
        out = (LPWSTR)(UINT_PTR)0x1234;
        CHECK(p_serialize(&bad_obj, &out) == E_POINTER);
        CHECK(out == NULL);

        // Zero vtable slot -> E_NOTIMPL; NULL args -> E_POINTER.
        void *zero_vtbl[8] = {0};
        void *zero_obj = zero_vtbl;
        CHECK(p_serialize(&zero_obj, &out) == E_NOTIMPL);
        CHECK(p_serialize(NULL, NULL) == E_POINTER);
        CHECK(p_serialize(NULL, &out) == E_POINTER);
    }

    // 2. DeserializeTextToLink: built-in MS-SHLLINK fallback + IShellLinkW getters
    //    + exact re-serialization round-trip + unaligned arguments.
    {
        BYTE blob[512];
        ULONG blob_len = build_ms_shllink_blob(blob, sizeof(blob));
        CHECK(blob_len > 0x4Cu);

        guest_persist src;
        memset(&src, 0, sizeof(src));
        src.vtbl = g_guest_persist_vtbl;
        src.refs = 1;
        src.save_hr = S_OK;
        src.payload = blob;
        src.payload_len = blob_len;

        LPWSTR text1 = NULL;
        CHECK(p_serialize(&src, &text1) == S_OK && text1 != NULL);

        // Copy text1, IID_IShellLinkW, and ppv into odd-aligned buffers.
        size_t tchars = wcslen(text1);
        BYTE text_raw[2048];
        CHECK((tchars + 1) * sizeof(WCHAR) + 2 <= sizeof(text_raw));
        memset(text_raw, 0x5A, sizeof(text_raw));
        memcpy(text_raw + 1, text1, (tchars + 1) * sizeof(WCHAR));

        BYTE iid_raw[sizeof(GUID) + 2];
        memset(iid_raw, 0x33, sizeof(iid_raw));
        memcpy(iid_raw + 1, &k_iid_ishell_link_w, sizeof(GUID));

        BYTE ppv_raw[sizeof(void *) + 2];
        memset(ppv_raw, 0x77, sizeof(ppv_raw));

        CHECK(p_deserialize(
            (LPCWSTR)(const void *)(text_raw + 1),
            (const GUID *)(const void *)(iid_raw + 1),
            (void **)(void *)(ppv_raw + 1)) == S_OK);
        CHECK(ppv_raw[0] == 0x77 && ppv_raw[sizeof(void *) + 1] == 0x77);

        void *link = NULL;
        memcpy(&link, ppv_raw + 1, sizeof(link));
        CHECK(link != NULL);

        typedef HRESULT (WINAPI *pfn_get_str)(void *, LPWSTR, int);
        typedef HRESULT (WINAPI *pfn_get_word)(void *, WORD *);
        typedef HRESULT (WINAPI *pfn_get_int)(void *, int *);
        typedef HRESULT (WINAPI *pfn_get_icon)(void *, LPWSTR, int, int *);
        typedef HRESULT (WINAPI *pfn_qi)(void *, const GUID *, void **);
        typedef HRESULT (WINAPI *pfn_get_clsid)(void *, GUID *);

        void **vtbl = *(void ***)link;
        WCHAR buf[128];
        CHECK(((pfn_get_str)vtbl[6])(link, buf, 128) == S_OK);
        CHECK(wcscmp(buf, L"Dynamic Guest Link") == 0);
        CHECK(((pfn_get_str)vtbl[8])(link, buf, 128) == S_OK);
        CHECK(wcscmp(buf, L"C:\\Work") == 0);
        CHECK(((pfn_get_str)vtbl[10])(link, buf, 128) == S_OK);
        CHECK(wcscmp(buf, L"--guest-arg") == 0);

        WORD hotkey = 0;
        CHECK(((pfn_get_word)vtbl[12])(link, &hotkey) == S_OK && hotkey == 0x0242u);
        int show_cmd = 0;
        CHECK(((pfn_get_int)vtbl[14])(link, &show_cmd) == S_OK && show_cmd == 1);
        int icon_idx = -1;
        CHECK(((pfn_get_icon)vtbl[16])(link, buf, 128, &icon_idx) == S_OK);
        CHECK(wcscmp(buf, L"C:\\Windows\\System32\\shell32.dll") == 0 && icon_idx == 5);

        void *persist = NULL;
        CHECK(((pfn_qi)vtbl[0])(link, &k_iid_ipersist, &persist) == S_OK && persist != NULL);
        GUID clsid;
        memset(&clsid, 0, sizeof(clsid));
        void **pvtbl = *(void ***)persist;
        CHECK(((pfn_get_clsid)pvtbl[3])(persist, &clsid) == S_OK);
        CHECK(guid_eq(&clsid, &k_clsid_shell_link));
        com_release_raw(persist);

        LPWSTR text2 = NULL;
        CHECK(p_serialize(link, &text2) == S_OK && text2 != NULL);
        CHECK(wcscmp(text1, text2) == 0);
        CHECK(LocalFree(text2) == NULL);
        CHECK(LocalFree(text1) == NULL);
        com_release_raw(link);

        // Corrupt payload and invalid pointers.
        void *bad_out = (void *)(UINT_PTR)1;
        CHECK(p_deserialize(L"AAAA", &k_iid_ishell_link_w, &bad_out) == STG_E_READFAULT);
        CHECK(bad_out == NULL);
        CHECK(p_deserialize(L"AAAA", &k_iid_ishell_link_w, NULL) == E_POINTER);
        CHECK(p_deserialize(NULL, &k_iid_ishell_link_w, &bad_out) == E_INVALIDARG);
        CHECK(p_deserialize(L"AAAA", NULL, &bad_out) == E_INVALIDARG);
        CHECK(p_deserialize((LPCWSTR)(UINT_PTR)0x10, &k_iid_ishell_link_w, &bad_out) == E_POINTER);
    }

    // 3. DeserializeTextToLink: CoRegisterClassObject(CLSID_ShellLink) precedence
    //    and S_FALSE -> E_FAIL normalization.
    {
        HRESULT hr_init = p_co_init(NULL, 2u /* COINIT_APARTMENTTHREADED */);
        CHECK(hr_init == S_OK || hr_init == S_FALSE);

        guest_persist target;
        memset(&target, 0, sizeof(target));
        target.vtbl = g_guest_persist_vtbl;
        target.refs = 1;
        target.load_hr = S_OK;

        guest_factory factory;
        factory.vtbl = g_guest_factory_vtbl;
        factory.refs = 1;
        factory.target = &target;

        DWORD cookie = 0;
        CHECK(p_co_reg(&k_clsid_shell_link, &factory, 1u, 1u, &cookie) == S_OK && cookie != 0);

        void *out = NULL;
        CHECK(p_deserialize(L"SQjV", &k_iid_guest_custom, &out) == S_OK);
        CHECK(out == (void *)&target);
        CHECK(target.load_calls == 1 && target.loaded_len == 3);
        CHECK(target.loaded[0] == 0x12 && target.loaded[1] == 0x34 && target.loaded[2] == 0x56);
        com_release_raw(out);
        CHECK(target.refs == 1);

        target.load_hr = S_FALSE;
        out = (void *)(UINT_PTR)1;
        CHECK(p_deserialize(L"SQjV", &k_iid_guest_custom, &out) == E_FAIL);
        CHECK(out == NULL && target.refs == 1);

        CHECK(p_co_revoke(cookie) == S_OK);
        p_co_uninit();
    }

    // 4. CreateLocalizationDesktopIni: UTF-16LE BOM, HIDDEN|SYSTEM, SHGetLocalizedName
    //    interop, stale key cleanup, unaligned paths, and negative validation.
    {
        WCHAR temp[MAX_PATH], root[MAX_PATH], loc_dir[MAX_PATH], noop_dir[MAX_PATH];
        WCHAR ini_path[MAX_PATH], noop_ini[MAX_PATH], plain_file[MAX_PATH];
        DWORD tlen = GetTempPathW(MAX_PATH, temp);
        CHECK(tlen > 0 && tlen < MAX_PATH - 96);
        CHECK(GetTempFileNameW(temp, L"wsl", 0, root));
        CHECK(DeleteFileW(root) && CreateDirectoryW(root, NULL));

        swprintf(loc_dir, MAX_PATH, L"%ls\\loc", root);
        swprintf(noop_dir, MAX_PATH, L"%ls\\noop", root);
        swprintf(ini_path, MAX_PATH, L"%ls\\desktop.ini", loc_dir);
        swprintf(noop_ini, MAX_PATH, L"%ls\\desktop.ini", noop_dir);
        swprintf(plain_file, MAX_PATH, L"%ls\\plain.txt", root);

        CHECK(CreateDirectoryW(loc_dir, NULL));
        CHECK(CreateDirectoryW(noop_dir, NULL));

        // Unaligned UTF-16 path and value buffers.
        const WCHAR res1[] = L"@%SystemRoot%\\system32\\shell32.dll,-21770";
        BYTE dir_raw[MAX_PATH * 2 + 4], res_raw[256];
        memset(dir_raw, 0x42, sizeof(dir_raw));
        memset(res_raw, 0x24, sizeof(res_raw));
        memcpy(dir_raw + 1, loc_dir, (wcslen(loc_dir) + 1) * sizeof(WCHAR));
        memcpy(res_raw + 1, res1, sizeof(res1));

        CHECK(p_create_loc_ini(
            (LPCWSTR)(const void *)(dir_raw + 1),
            (LPCWSTR)(const void *)(res_raw + 1)) == S_OK);

        // Verify UTF-16LE BOM (0xFF 0xFE) on newly created desktop.ini.
        HANDLE hf = CreateFileW(ini_path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE);
        BYTE bom[2] = {0, 0};
        DWORD got = 0;
        CHECK(ReadFile(hf, bom, 2, &got, NULL) && got == 2 && bom[0] == 0xFF && bom[1] == 0xFE);
        CHECK(CloseHandle(hf));

        // Verify HIDDEN | SYSTEM attributes.
        DWORD attrs = GetFileAttributesW(ini_path);
        CHECK(attrs != INVALID_FILE_ATTRIBUTES);
        CHECK((attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM)) ==
              (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM));

        // Verify shell32!SHGetLocalizedName reads the created entry.
        WCHAR mod_buf[128];
        int res_id = 0;
        CHECK(p_get_loc_name(loc_dir, mod_buf, 128, &res_id) == S_OK);
        CHECK(wcscmp(mod_buf, L"%SystemRoot%\\system32\\shell32.dll") == 0);
        CHECK(res_id == 21770);

        // Verify update clears stale InfoTip/IconResource while keeping unrelated keys.
        CHECK(WritePrivateProfileStringW(L".ShellClassInfo", L"InfoTip", L"OldTip", ini_path));
        CHECK(WritePrivateProfileStringW(L".ShellClassInfo", L"IconResource", L"shell32.dll,0", ini_path));
        CHECK(WritePrivateProfileStringW(L".ShellClassInfo", L"KeepKey", L"Stay", ini_path));
        CHECK(p_create_loc_ini(loc_dir, L"@shell32.dll,-9001") == S_OK);

        WCHAR val[128];
        GetPrivateProfileStringW(L".ShellClassInfo", L"InfoTip", L"GONE", val, 128, ini_path);
        CHECK(wcscmp(val, L"GONE") == 0);
        GetPrivateProfileStringW(L".ShellClassInfo", L"IconResource", L"GONE", val, 128, ini_path);
        CHECK(wcscmp(val, L"GONE") == 0);
        GetPrivateProfileStringW(L".ShellClassInfo", L"KeepKey", L"GONE", val, 128, ini_path);
        CHECK(wcscmp(val, L"Stay") == 0);
        GetPrivateProfileStringW(L".ShellClassInfo", L"LocalizedResourceName", L"GONE", val, 128, ini_path);
        CHECK(wcscmp(val, L"@shell32.dll,-9001") == 0);

        // NULL localized resource name is a no-op on a valid directory.
        CHECK(p_create_loc_ini(noop_dir, NULL) == S_OK);
        CHECK(GetFileAttributesW(noop_ini) == INVALID_FILE_ATTRIBUTES);

        // Negative validation.
        HANDLE pf = CreateFileW(plain_file, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(pf != INVALID_HANDLE_VALUE && CloseHandle(pf));

        WCHAR missing[MAX_PATH];
        swprintf(missing, MAX_PATH, L"%ls\\missing", root);
        CHECK(p_create_loc_ini(NULL, L"@shell32.dll,-1") == E_INVALIDARG);
        CHECK(p_create_loc_ini(L"rel\\dir", L"@shell32.dll,-1") == E_INVALIDARG);
        CHECK(p_create_loc_ini(L"\\\\server\\share\\dir", L"@shell32.dll,-1") == E_INVALIDARG);
        CHECK(p_create_loc_ini(missing, L"@shell32.dll,-1") == HR_PATH_NOT_FOUND);
        CHECK(p_create_loc_ini(plain_file, L"@shell32.dll,-1") == HR_PATH_NOT_FOUND);
        CHECK(p_create_loc_ini(loc_dir, L"@shell32.dll,-1\r\nBad=1") == E_INVALIDARG);
        CHECK(p_create_loc_ini((LPCWSTR)(UINT_PTR)0x10, L"@shell32.dll,-1") == HR_NOACCESS);

        // Clean up only the exact paths created by this test.
        CHECK(SetFileAttributesW(ini_path, FILE_ATTRIBUTE_NORMAL));
        CHECK(DeleteFileW(ini_path));
        CHECK(DeleteFileW(plain_file));
        CHECK(RemoveDirectoryW(loc_dir));
        CHECK(RemoveDirectoryW(noop_dir));
        CHECK(RemoveDirectoryW(root));
    }

    puts("PASS zero_storage_links");
    return 0;
}
