// Dynamic Win64 guest test for windows.storage.dll Wine 12 ordinal-only exports:
//   - #823 SHGetFolderTypeDescription (3-arg Win64 ABI: const FOLDERTYPEID*, REFIID, void**)
//   - #851 SHGetTopViewDescription    (3-arg Win64 ABI: const TOPVIEWKEY*, REFIID, void**)
//
// Exercises:
//   - Ordinal-only resolution on windows.storage.dll (and negative named-lookup checks)
//   - Process-cached CFolderTypeDescription identity & IObjectWithCachedState::InvalidateCachedState
//   - All 19 IFolderTypeDescription methods backed by guest HKLM/HKCU Explorer\FolderTypes
//   - Parent inheritance, Modifiers non-inheritance, Order sorting, OverrideParentTopViews=0 vs 1
//     (including empty-key parent TopView deletion & AddRelatedFolderType invalidation)
//   - All ITopViewDescription / IViewDescription / ITopViewDescriptionPriv / IObjectWithUserSettings
//     methods, HKCU _WriteBack persistence, SetTopViewVersion non-customizing behavior,
//     ClearUserSettings restore, and GetChildTopViewID dynamic stack fallback
//   - GetCategorizerData -> CDateGroupingDescription (DateCategorizerInfo 2 -> 8 mapping,
//     IDateGroupingDescription + IPersistStream Save/Load round-trip)
//   - Unaligned inputs/outputs, 0x4000 PAGE_NOACCESS guards, null/bogus IIDs, unknown GUIDs
//     (0x80070002), parent cycle termination, and mid-loop vtable tampering on guest
//     IPropertyDescriptionList and IStream callbacks
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE         0x4000u
#define HR_FILE_NOT_FOUND   ((HRESULT)0x80070002L)
#define FWF_HIDEFILENAMES   0x00020000u

typedef struct {
    GUID ftid;
    GUID tvid;
} topviewkey_t;

typedef struct {
    GUID  fmtid;
    DWORD pid;
} propkey_t;

typedef struct {
    propkey_t propkey;
    int       direction;
} sortcolumn_t;

typedef HRESULT (WINAPI *pfn_get_ftd)(const GUID *pftid, const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *pfn_get_tvd)(const topviewkey_t *ptvk, const GUID *riid, void **ppv);
typedef void    (WINAPI *pfn_co_task_free)(void *);
typedef HRESULT (WINAPI *pfn_ps_get_pdl_from_str)(LPCWSTR pszPropList, const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *pfn_ps_get_pkey_from_name)(LPCWSTR pszName, propkey_t *pkey);

typedef LONG (WINAPI *pfn_reg_create_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *pfn_reg_set_w)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_reg_del_tree_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_close)(HKEY);

typedef HRESULT (WINAPI *pfn_com_qi)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *pfn_com_addref)(void *);
typedef ULONG   (WINAPI *pfn_com_release)(void *);

// IFolderTypeDescription slots
typedef HRESULT (WINAPI *pfn_ftd_get_guid)(void *, GUID *);
typedef HRESULT (WINAPI *pfn_ftd_get_modified)(void *, LPCWSTR, GUID *);
typedef HRESULT (WINAPI *pfn_ftd_get_cmdp)(void *, void **);
typedef HRESULT (WINAPI *pfn_ftd_get_str)(void *, LPWSTR *);
typedef HRESULT (WINAPI *pfn_ftd_get_i32)(void *, int *);
typedef HRESULT (WINAPI *pfn_ftd_get_u32)(void *, UINT *);
typedef HRESULT (WINAPI *pfn_ftd_get_qi)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_ftd_get_at)(void *, UINT, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_ftd_get_by_id)(void *, const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_ftd_set_guid)(void *, const GUID *);
typedef HRESULT (WINAPI *pfn_void_hr)(void *);

// ITopViewDescription slots
typedef HRESULT (WINAPI *pfn_tvd_get_groupby)(void *, propkey_t *, BOOL *);
typedef HRESULT (WINAPI *pfn_tvd_get_flags)(void *, DWORD *, DWORD *);
typedef HRESULT (WINAPI *pfn_tvd_get_sort)(void *, sortcolumn_t *, UINT, UINT *);
typedef HRESULT (WINAPI *pfn_tvd_get_pkey)(void *, propkey_t *);
typedef HRESULT (WINAPI *pfn_tvd_set_pkey)(void *, const propkey_t *);
typedef HRESULT (WINAPI *pfn_tvd_set_groupby)(void *, const propkey_t *, BOOL);
typedef HRESULT (WINAPI *pfn_tvd_set_u32)(void *, UINT);
typedef HRESULT (WINAPI *pfn_tvd_set_flags)(void *, DWORD, DWORD);
typedef HRESULT (WINAPI *pfn_tvd_set_pdl)(void *, void *);
typedef HRESULT (WINAPI *pfn_tvd_set_sort)(void *, const sortcolumn_t *, UINT);

// IPropertyDescriptionList / IDateGroupingDescription / IPersistStream slots
typedef HRESULT (WINAPI *pfn_pdl_get_count)(void *, UINT *);
typedef HRESULT (WINAPI *pfn_pdl_get_at)(void *, UINT, const GUID *, void **);
typedef HRESULT (WINAPI *pfn_dgd_get)(void *, UINT *, uint64_t *, uint64_t *);
typedef HRESULT (WINAPI *pfn_dgd_set)(void *, UINT, const uint64_t *, const uint64_t *);
typedef HRESULT (WINAPI *pfn_ps_load)(void *, void *);
typedef HRESULT (WINAPI *pfn_ps_save)(void *, void *, BOOL);

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_istream = {
    0x0000000Cu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ipersist_stream = {
    0x00000109u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ifolder_type_desc = {
    0xE2BA9629u, 0xB18Fu, 0x4E3Au, {0xAB, 0xA5, 0x42, 0xD8, 0x79, 0xE7, 0x9C, 0x80}};
static const GUID k_iid_iobject_cached_state = {
    0xCD17328Bu, 0xE4EFu, 0x4215u, {0xA9, 0x2D, 0x62, 0xA9, 0x14, 0x65, 0x8F, 0x82}};
static const GUID k_iid_iview_desc = {
    0xAE8C987Du, 0x8797u, 0x4ED3u, {0xBE, 0x72, 0x2A, 0x47, 0xDD, 0x93, 0x8D, 0xB0}};
static const GUID k_iid_itop_view_desc = {
    0xFE812157u, 0x522Cu, 0x46CBu, {0x8D, 0x53, 0x6E, 0xFE, 0x3D, 0xCE, 0x2C, 0x46}};
static const GUID k_iid_itop_view_priv = {
    0xF0DC6529u, 0xF1A4u, 0x4D8Cu, {0xB1, 0x99, 0x5C, 0xAB, 0xBC, 0x70, 0xAD, 0x64}};
static const GUID k_iid_iobject_user_settings = {
    0x0FACB8D2u, 0x6BA0u, 0x487Du, {0x97, 0xB1, 0x4D, 0x75, 0x0D, 0x5C, 0xF3, 0x95}};
static const GUID k_iid_idate_grouping_desc = {
    0x67BA1597u, 0xEDA6u, 0x4554u, {0x96, 0xA0, 0x2E, 0x5A, 0x00, 0x89, 0x16, 0xF7}};
static const GUID k_iid_iprop_desc_list = {
    0x1F9FC1D0u, 0xC39Bu, 0x4B26u, {0x81, 0x7F, 0x01, 0x19, 0x67, 0xD3, 0x44, 0x0E}};
static const GUID k_iid_iexplorer_cmd_prov = {
    0x64961751u, 0x0835u, 0x43C0u, {0x8F, 0xFE, 0xD5, 0x76, 0x86, 0x53, 0x0E, 0x64}};
static const GUID k_iid_bogus = {
    0x12345678u, 0x9ABCu, 0xDEF0u, {0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0}};
static const GUID k_ft_invalid = {
    0x57807898u, 0x8C4Fu, 0x4462u, {0xBB, 0x63, 0x71, 0x04, 0x23, 0x80, 0xB1, 0x09}};

// Unique guest-only test GUIDs (isolated from native unit test GUIDs).
static const GUID k_ft_parent = {
    0xF2260001u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x22, 0x60}};
static const GUID k_ft_child_ovr = {
    0xF2260002u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x22, 0x60}};
static const GUID k_ft_child_rep = {
    0xF2260003u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x22, 0x60}};
static const GUID k_ft_modified = {
    0xF2260004u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x22, 0x60}};
static const GUID k_ft_cycle_a = {
    0xF2260005u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x22, 0x60}};
static const GUID k_ft_cycle_b = {
    0xF2260006u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x22, 0x60}};
static const GUID k_ft_missing = {
    0xF2260099u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x22, 0x60}};

static const GUID k_tv_one = {
    0xB2260001u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x22, 0x60}};
static const GUID k_tv_two = {
    0xB2260002u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x22, 0x60}};
static const GUID k_tv_three = {
    0xB2260003u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x22, 0x60}};
static const GUID k_tv_missing = {
    0xB2260099u, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x44, 0x44, 0x22, 0x60}};

static pfn_co_task_free          g_co_task_free = NULL;
static pfn_ps_get_pdl_from_str   g_ps_get_pdl   = NULL;
static pfn_ps_get_pkey_from_name g_ps_get_pkey  = NULL;
static pfn_reg_create_w          g_reg_create_w = NULL;
static pfn_reg_set_w             g_reg_set_w    = NULL;
static pfn_reg_del_tree_w        g_reg_del_tree = NULL;
static pfn_reg_close             g_reg_close    = NULL;

static int guid_eq(const GUID *a, const GUID *b) {
    return a && b && memcmp(a, b, sizeof(GUID)) == 0;
}

static int pkey_eq(const propkey_t *a, const propkey_t *b) {
    return a && b && memcmp(a, b, sizeof(propkey_t)) == 0;
}

static HRESULT com_qi(void *obj, const GUID *iid, void **out) {
    void **vt = *(void ***)obj;
    return ((pfn_com_qi)vt[0])(obj, iid, out);
}

static ULONG com_release(void *obj) {
    void **vt = *(void ***)obj;
    return ((pfn_com_release)vt[2])(obj);
}

static int reg_set_sz(HKEY root, LPCWSTR subkey, LPCWSTR name, LPCWSTR val) {
    HKEY h = NULL;
    if (g_reg_create_w(root, subkey, 0, NULL, 0, KEY_WRITE, NULL, &h, NULL) != ERROR_SUCCESS || !h) {
        return 0;
    }
    DWORD cb = (DWORD)((wcslen(val) + 1u) * sizeof(WCHAR));
    LONG rc = g_reg_set_w(h, name, 0, REG_SZ, (const BYTE *)val, cb);
    g_reg_close(h);
    return rc == ERROR_SUCCESS;
}

static int reg_set_dw(HKEY root, LPCWSTR subkey, LPCWSTR name, DWORD val) {
    HKEY h = NULL;
    if (g_reg_create_w(root, subkey, 0, NULL, 0, KEY_WRITE, NULL, &h, NULL) != ERROR_SUCCESS || !h) {
        return 0;
    }
    LONG rc = g_reg_set_w(h, name, 0, REG_DWORD, (const BYTE *)&val, sizeof(val));
    g_reg_close(h);
    return rc == ERROR_SUCCESS;
}

static int reg_create_empty(HKEY root, LPCWSTR subkey) {
    HKEY h = NULL;
    if (g_reg_create_w(root, subkey, 0, NULL, 0, KEY_WRITE, NULL, &h, NULL) != ERROR_SUCCESS || !h) {
        return 0;
    }
    g_reg_close(h);
    return 1;
}

// --- Guest mock IStream for IPersistStream::Save / Load & mid-read tampering ---

static uint64_t g_non_exec_data = 0xDEADBEEF12345678ULL;

typedef struct {
    void **vtbl;
    LONG   refs;
    BYTE   buf[64];
    size_t len;
    size_t pos;
    int    tamper_read_after_first;
} GuestMemStream;

static HRESULT WINAPI gm_qi(void *self, const GUID *iid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (!iid) return E_POINTER;
    if (guid_eq(iid, &k_iid_iunknown) || guid_eq(iid, &k_iid_istream)) {
        GuestMemStream *s = (GuestMemStream *)self;
        s->refs++;
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gm_addref(void *self) {
    return (ULONG)(++((GuestMemStream *)self)->refs);
}

static ULONG WINAPI gm_release(void *self) {
    GuestMemStream *s = (GuestMemStream *)self;
    if (s->refs > 0) s->refs--;
    return (ULONG)s->refs;
}

static HRESULT WINAPI gm_read(void *self, void *pv, ULONG cb, ULONG *pcbRead) {
    GuestMemStream *s = (GuestMemStream *)self;
    size_t avail = s->len > s->pos ? (s->len - s->pos) : 0u;
    size_t take = (size_t)cb < avail ? (size_t)cb : avail;
    if (take > 0u) {
        memcpy(pv, s->buf + s->pos, take);
        s->pos += take;
    }
    if (pcbRead) *pcbRead = (ULONG)take;
    if (s->tamper_read_after_first) {
        s->tamper_read_after_first = 0;
        s->vtbl[3] = (void *)&g_non_exec_data;
    }
    return S_OK;
}

static HRESULT WINAPI gm_write(void *self, const void *pv, ULONG cb, ULONG *pcbWritten) {
    GuestMemStream *s = (GuestMemStream *)self;
    if (s->len + cb > sizeof(s->buf)) return E_OUTOFMEMORY;
    memcpy(s->buf + s->len, pv, cb);
    s->len += cb;
    if (pcbWritten) *pcbWritten = cb;
    return S_OK;
}

// --- Guest mock IPropertyDescriptionList for SetColumnPropertyList mid-loop tampering ---

typedef struct {
    void **vtbl;
    LONG   refs;
    void  *real_pdl;
    int    tamper_get_at_after_first;
    int    calls;
} GuestTamperPdl;

static HRESULT WINAPI gp_qi(void *self, const GUID *iid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (!iid) return E_POINTER;
    if (guid_eq(iid, &k_iid_iunknown) || guid_eq(iid, &k_iid_iprop_desc_list)) {
        ((GuestTamperPdl *)self)->refs++;
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gp_addref(void *self) {
    return (ULONG)(++((GuestTamperPdl *)self)->refs);
}

static ULONG WINAPI gp_release(void *self) {
    GuestTamperPdl *p = (GuestTamperPdl *)self;
    if (p->refs > 0) p->refs--;
    return (ULONG)p->refs;
}

static HRESULT WINAPI gp_get_count(void *self, UINT *pc) {
    (void)self;
    if (!pc) return E_POINTER;
    *pc = 2u;
    return S_OK;
}

static HRESULT WINAPI gp_get_at(void *self, UINT idx, const GUID *riid, void **ppv) {
    GuestTamperPdl *p = (GuestTamperPdl *)self;
    if (p->calls++ == 0 && p->tamper_get_at_after_first) {
        p->vtbl[4] = (void *)&g_non_exec_data;
    }
    void **rvt = *(void ***)p->real_pdl;
    return ((pfn_pdl_get_at)rvt[4])(p->real_pdl, idx, riid, ppv);
}

#define FAIL_VIEW() do { rc = __LINE__; goto cleanup; } while (0)

int main(void) {
    HMODULE ws      = LoadLibraryW(L"windows.storage.dll");
    HMODULE ole     = LoadLibraryW(L"ole32.dll");
    HMODULE adv     = LoadLibraryW(L"advapi32.dll");
    HMODULE propsys = LoadLibraryW(L"propsys.dll");
    CHECK(ws && ole && adv && propsys);

    pfn_get_ftd p823 = (pfn_get_ftd)(void *)GetProcAddress(ws, MAKEINTRESOURCEA(823));
    pfn_get_tvd p851 = (pfn_get_tvd)(void *)GetProcAddress(ws, MAKEINTRESOURCEA(851));
    CHECK(p823 != NULL);
    CHECK(p851 != NULL);
    CHECK((void *)p823 != (void *)p851);
    // Ordinal-only in Wine 12 and retail windows.storage.dll: must not resolve by name.
    CHECK(GetProcAddress(ws, "SHGetFolderTypeDescription") == NULL);
    CHECK(GetProcAddress(ws, "SHGetTopViewDescription") == NULL);

    g_co_task_free = (pfn_co_task_free)(void *)GetProcAddress(ole, "CoTaskMemFree");
    g_ps_get_pdl   = (pfn_ps_get_pdl_from_str)(void *)GetProcAddress(propsys, "PSGetPropertyDescriptionListFromString");
    g_ps_get_pkey  = (pfn_ps_get_pkey_from_name)(void *)GetProcAddress(propsys, "PSGetPropertyKeyFromName");
    g_reg_create_w = (pfn_reg_create_w)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    g_reg_set_w    = (pfn_reg_set_w)(void *)GetProcAddress(adv, "RegSetValueExW");
    g_reg_del_tree = (pfn_reg_del_tree_w)(void *)GetProcAddress(adv, "RegDeleteTreeW");
    g_reg_close    = (pfn_reg_close)(void *)GetProcAddress(adv, "RegCloseKey");
    CHECK(g_co_task_free && g_ps_get_pdl && g_ps_get_pkey);
    CHECK(g_reg_create_w && g_reg_set_w && g_reg_del_tree && g_reg_close);

    BYTE *guard_buf = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_buf != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_buf + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    BYTE *noaccess = guard_buf + PAGE_STRIDE;

    static const WCHAR k_key_parent[]    = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{F2260001-1111-2222-3333-444444442260}";
    static const WCHAR k_key_parent_m[]  = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{F2260001-1111-2222-3333-444444442260}\\Modifiers";
    static const WCHAR k_key_p_tv1[]     = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{F2260001-1111-2222-3333-444444442260}\\TopViews\\{B2260001-1111-2222-3333-444444442260}";
    static const WCHAR k_key_p_tv2[]     = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{F2260001-1111-2222-3333-444444442260}\\TopViews\\{B2260002-1111-2222-3333-444444442260}";
    static const WCHAR k_key_child_ovr[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{F2260002-1111-2222-3333-444444442260}";
    static const WCHAR k_key_covr_tvs[]  = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{F2260002-1111-2222-3333-444444442260}\\TopViews";
    static const WCHAR k_key_covr_tv1[]  = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{F2260002-1111-2222-3333-444444442260}\\TopViews\\{B2260001-1111-2222-3333-444444442260}";
    static const WCHAR k_key_covr_tv2[]  = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{F2260002-1111-2222-3333-444444442260}\\TopViews\\{B2260002-1111-2222-3333-444444442260}";
    static const WCHAR k_key_child_rep[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{F2260003-1111-2222-3333-444444442260}";
    static const WCHAR k_key_crep_tv3[]  = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{F2260003-1111-2222-3333-444444442260}\\TopViews\\{B2260003-1111-2222-3333-444444442260}";
    static const WCHAR k_key_cyc_a[]     = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{F2260005-1111-2222-3333-444444442260}";
    static const WCHAR k_key_cyc_b[]     = L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FolderTypes\\{F2260006-1111-2222-3333-444444442260}";

    int rc = 1;
    void *ftd1 = NULL, *ftd2 = NULL, *ftd_ovr = NULL, *ftd_rep = NULL, *ftd_cyc = NULL;
    void *tv1 = NULL, *tv2 = NULL, *tv_ovr = NULL, *dgd = NULL, *ps = NULL;
    void *real_pdl = NULL;

    // Clean any pre-existing state.
    g_reg_del_tree(HKEY_LOCAL_MACHINE, k_key_parent);
    g_reg_del_tree(HKEY_CURRENT_USER,  k_key_parent);
    g_reg_del_tree(HKEY_LOCAL_MACHINE, k_key_child_ovr);
    g_reg_del_tree(HKEY_CURRENT_USER,  k_key_child_ovr);
    g_reg_del_tree(HKEY_LOCAL_MACHINE, k_key_child_rep);
    g_reg_del_tree(HKEY_CURRENT_USER,  k_key_child_rep);
    g_reg_del_tree(HKEY_LOCAL_MACHINE, k_key_cyc_a);
    g_reg_del_tree(HKEY_LOCAL_MACHINE, k_key_cyc_b);

    // Populate guest FolderTypes registry hierarchy.
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_parent, L"CanonicalName", L"Guest226.Parent")) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_parent, L"PerceivedType", 3u)) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_parent, L"Theme", L"GuestTheme226")) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_parent, L"LayoutType", 2u)) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_parent, L"TopViewPersistence", 1u)) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_parent, L"ViewSettingsPersistence", 2u)) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_parent, L"Mode", 4u)) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_parent, L"HelpTopic", L"mshelp://guest226")) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_parent, L"Class", L"GuestClass226")) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_parent, L"MostRelevant", L"prop:System.ItemNameDisplay;System.Size")) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_parent_m, L"Search", L"{F2260004-1111-2222-3333-444444442260}")) FAIL_VIEW();

    // Parent TopView 1 (Order 20).
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_p_tv1, L"Name", L"GuestParentViewOne")) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_p_tv1, L"Order", 20u)) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_p_tv1, L"Version", 5u)) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_p_tv1, L"LogicalViewMode", 1u)) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_p_tv1, L"IconSize", 48u)) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_p_tv1, L"QueryType", 2u)) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_p_tv1, L"HideFileNames", 1u)) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_p_tv1, L"DateCategorizerInfo", 2u)) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_p_tv1, L"GroupBy", L"System.DateModified")) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_p_tv1, L"GroupAscending", 0u)) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_p_tv1, L"PrimaryProperty", L"System.ItemNameDisplay")) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_p_tv1, L"PrimarySettings", 7u)) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_p_tv1, L"ColumnList", L"prop:0(34)System.ItemNameDisplay;0System.DateModified;1System.Size")) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_p_tv1, L"SortByList", L"prop:-System.DateModified;+System.ItemNameDisplay")) FAIL_VIEW();

    // Parent TopView 2 (Order 10 -> sorted first).
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_p_tv2, L"Name", L"GuestParentViewTwo")) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_p_tv2, L"Order", 10u)) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_p_tv2, L"LogicalViewMode", 3u)) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_p_tv2, L"IconSize", 16u)) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_p_tv2, L"StackBy", L"System.ItemTypeText")) FAIL_VIEW();

    // Child with OverrideParentTopViews=1: overrides TV2, deletes TV1 (no Name value).
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_child_ovr, L"Parent", L"{F2260001-1111-2222-3333-444444442260}")) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_child_ovr, L"CanonicalName", L"Guest226.ChildOverride")) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_covr_tvs, L"OverrideParentTopViews", 1u)) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_covr_tv2, L"Name", L"GuestChildOverriddenTwo")) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_covr_tv2, L"LogicalViewMode", 4u)) FAIL_VIEW();
    if (!reg_create_empty(HKEY_LOCAL_MACHINE, k_key_covr_tv1)) FAIL_VIEW();

    // Child with OverrideParentTopViews=0 (default): replaces TopViews with TV3 only.
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_child_rep, L"Parent", L"{F2260001-1111-2222-3333-444444442260}")) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_child_rep, L"CanonicalName", L"Guest226.ChildReplace")) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_crep_tv3, L"Name", L"GuestChildOnlyThree")) FAIL_VIEW();
    if (!reg_set_dw(HKEY_LOCAL_MACHINE, k_key_crep_tv3, L"LogicalViewMode", 2u)) FAIL_VIEW();

    // Cycle fixture.
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_cyc_a, L"Parent", L"{F2260006-1111-2222-3333-444444442260}")) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_cyc_a, L"CanonicalName", L"GuestCycleA")) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_cyc_b, L"Parent", L"{F2260005-1111-2222-3333-444444442260}")) FAIL_VIEW();
    if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_cyc_b, L"CanonicalName", L"GuestCycleB")) FAIL_VIEW();

    // 1. Negative guards on #823 and #851 (null, bogus IID, PAGE_NOACCESS straddle, missing GUIDs).
    {
        void *out = (void *)(uintptr_t)0x1234u;
        if (p823(&k_ft_parent, &k_iid_ifolder_type_desc, NULL) != E_POINTER) FAIL_VIEW();
        if (p823(NULL, &k_iid_ifolder_type_desc, &out) != E_POINTER || out != NULL) FAIL_VIEW();
        out = (void *)(uintptr_t)0x1234u;
        if (p823(&k_ft_parent, NULL, &out) != E_POINTER || out != NULL) FAIL_VIEW();
        out = (void *)(uintptr_t)0x1234u;
        if (p823(&k_ft_parent, &k_iid_bogus, &out) != E_NOINTERFACE || out != NULL) FAIL_VIEW();
        if (p823(&k_ft_parent, &k_iid_ifolder_type_desc, (void **)(noaccess - 4u)) != E_POINTER) FAIL_VIEW();
        if (p823((const GUID *)(noaccess - 8u), &k_iid_ifolder_type_desc, &out) != E_POINTER || out != NULL) FAIL_VIEW();

        topviewkey_t tvk_miss = { k_ft_parent, k_tv_missing };
        topviewkey_t tvk_noft = { k_ft_missing, k_tv_one };
        out = (void *)(uintptr_t)0x1234u;
        if (p851(NULL, &k_iid_itop_view_desc, &out) != E_POINTER || out != NULL) FAIL_VIEW();
        if (p851(&tvk_miss, &k_iid_itop_view_desc, NULL) != E_POINTER) FAIL_VIEW();
        if (p851(&tvk_miss, &k_iid_itop_view_desc, (void **)(noaccess - 4u)) != E_POINTER) FAIL_VIEW();
        if (p851((const topviewkey_t *)(noaccess - 16u), &k_iid_itop_view_desc, &out) != E_POINTER || out != NULL) FAIL_VIEW();
        if (p851(&tvk_miss, &k_iid_itop_view_desc, &out) != HR_FILE_NOT_FOUND || out != NULL) FAIL_VIEW();
        if (p851(&tvk_noft, &k_iid_itop_view_desc, &out) != HR_FILE_NOT_FOUND || out != NULL) FAIL_VIEW();
    }

    // 2. #823 SHGetFolderTypeDescription: cached identity & all 19 IFolderTypeDescription methods.
    if (p823(&k_ft_parent, &k_iid_ifolder_type_desc, &ftd1) != S_OK || !ftd1) FAIL_VIEW();
    if (p823(&k_ft_parent, &k_iid_ifolder_type_desc, &ftd2) != S_OK || ftd2 != ftd1) FAIL_VIEW();
    if (com_release(ftd2) != 1u) FAIL_VIEW();
    ftd2 = NULL;

    {
        void **vt = *(void ***)ftd1;
        GUID g = {0};
        if (((pfn_ftd_get_guid)vt[3])(ftd1, &g) != E_FAIL || !guid_eq(&g, &k_ft_invalid)) FAIL_VIEW();
        if (((pfn_ftd_get_modified)vt[4])(ftd1, L"sEaRcH", &g) != S_OK || !guid_eq(&g, &k_ft_modified)) FAIL_VIEW();
        if (((pfn_ftd_get_modified)vt[4])(ftd1, L"Nope", &g) != E_FAIL || !guid_eq(&g, &k_ft_invalid)) FAIL_VIEW();

        void *cmdp = NULL;
        if (((pfn_ftd_get_cmdp)vt[5])(ftd1, &cmdp) != S_OK || !cmdp) FAIL_VIEW();
        void *cmdp_qi = NULL;
        if (com_qi(cmdp, &k_iid_iexplorer_cmd_prov, &cmdp_qi) != S_OK || !cmdp_qi) {
            com_release(cmdp);
            FAIL_VIEW();
        }
        com_release(cmdp_qi);
        com_release(cmdp);

        LPWSTR str = NULL;
        if (((pfn_ftd_get_str)vt[6])(ftd1, &str) != S_OK || !str || wcscmp(str, L"Guest226.Parent") != 0) FAIL_VIEW();
        g_co_task_free(str); str = NULL;

        int pt = 0;
        if (((pfn_ftd_get_i32)vt[7])(ftd1, &pt) != S_OK || pt != 3) FAIL_VIEW();

        if (((pfn_ftd_get_str)vt[8])(ftd1, &str) != S_OK || !str || wcscmp(str, L"GuestTheme226") != 0) FAIL_VIEW();
        g_co_task_free(str); str = NULL;

        UINT layout = 0, tvp = 0, vsp = 0, mode = 0, cnt = 0;
        if (((pfn_ftd_get_u32)vt[9])(ftd1, &layout) != S_OK || layout != 2u) FAIL_VIEW();

        if (((pfn_ftd_get_str)vt[10])(ftd1, &str) != S_OK || !str || wcscmp(str, L"GuestClass226") != 0) FAIL_VIEW();
        g_co_task_free(str); str = NULL;

        if (((pfn_ftd_get_str)vt[11])(ftd1, &str) != S_OK || !str || wcscmp(str, L"mshelp://guest226") != 0) FAIL_VIEW();
        g_co_task_free(str); str = NULL;

        if (((pfn_ftd_get_u32)vt[12])(ftd1, &tvp) != S_OK || tvp != 1u) FAIL_VIEW();
        if (((pfn_ftd_get_u32)vt[13])(ftd1, &vsp) != S_OK || vsp != 2u) FAIL_VIEW();
        if (((pfn_ftd_get_u32)vt[14])(ftd1, &mode) != S_OK || mode != 4u) FAIL_VIEW();

        void *mr = NULL;
        if (((pfn_ftd_get_qi)vt[15])(ftd1, &k_iid_iprop_desc_list, &mr) != S_OK || !mr) FAIL_VIEW();
        UINT mr_cnt = 0;
        void **mvt = *(void ***)mr;
        if (((pfn_pdl_get_count)mvt[3])(mr, &mr_cnt) != S_OK || mr_cnt != 2u) {
            com_release(mr);
            FAIL_VIEW();
        }
        com_release(mr);

        if (((pfn_ftd_get_u32)vt[16])(ftd1, &cnt) != S_OK || cnt != 2u) FAIL_VIEW();
        // Out-of-bounds GetTopViewAt returns E_FAIL.
        void *oob = (void *)(uintptr_t)1u;
        if (((pfn_ftd_get_at)vt[17])(ftd1, 2u, &k_iid_itop_view_desc, &oob) != E_FAIL || oob != NULL) FAIL_VIEW();
        // Default TopView is TV2 (Order 10 < Order 20).
        if (((pfn_ftd_get_guid)vt[20])(ftd1, &g) != S_OK || !guid_eq(&g, &k_tv_two)) FAIL_VIEW();
        // SetDefaultTopViewID persists to HKCU and updates GetDefaultTopViewID.
        if (((pfn_ftd_set_guid)vt[21])(ftd1, &k_tv_one) != S_OK) FAIL_VIEW();
        if (((pfn_ftd_get_guid)vt[20])(ftd1, &g) != S_OK || !guid_eq(&g, &k_tv_one)) FAIL_VIEW();
    }

    // 3. Parent inheritance, OverrideParentTopViews=1, empty-key deletion, & InvalidateCachedState.
    if (p823(&k_ft_child_ovr, &k_iid_ifolder_type_desc, &ftd_ovr) != S_OK || !ftd_ovr) FAIL_VIEW();
    {
        void **vt = *(void ***)ftd_ovr;
        GUID g = {0};
        UINT cnt = 0;
        LPWSTR str = NULL;
        if (((pfn_ftd_get_guid)vt[3])(ftd_ovr, &g) != S_OK || !guid_eq(&g, &k_ft_parent)) FAIL_VIEW();
        if (((pfn_ftd_get_str)vt[8])(ftd_ovr, &str) != S_OK || !str || wcscmp(str, L"GuestTheme226") != 0) FAIL_VIEW();
        g_co_task_free(str); str = NULL;
        // Modifiers are NOT inherited from Parent.
        if (((pfn_ftd_get_modified)vt[4])(ftd_ovr, L"Search", &g) != E_FAIL) FAIL_VIEW();
        // TV1 was deleted by empty override subkey; only overridden TV2 remains.
        if (((pfn_ftd_get_u32)vt[16])(ftd_ovr, &cnt) != S_OK || cnt != 1u) FAIL_VIEW();
        void *gone = NULL;
        if (((pfn_ftd_get_by_id)vt[18])(ftd_ovr, &k_tv_one, &k_iid_itop_view_desc, &gone) != HR_FILE_NOT_FOUND || gone != NULL) FAIL_VIEW();
        if (((pfn_ftd_get_at)vt[17])(ftd_ovr, 0u, &k_iid_itop_view_desc, &tv_ovr) != S_OK || !tv_ovr) FAIL_VIEW();
        void **tvt = *(void ***)tv_ovr;
        if (((pfn_ftd_get_str)tvt[10])(tv_ovr, &str) != S_OK || !str || wcscmp(str, L"GuestChildOverriddenTwo") != 0) FAIL_VIEW();
        g_co_task_free(str); str = NULL;
        if (((pfn_ftd_get_str)tvt[13])(tv_ovr, &str) != S_OK || !str ||
            wcscmp(str, L"{F2260001-1111-2222-3333-444444442260}\\{B2260002-1111-2222-3333-444444442260}") != 0) {
            FAIL_VIEW();
        }
        g_co_task_free(str); str = NULL;
        com_release(tv_ovr); tv_ovr = NULL;

        // Modify Parent Theme in registry and verify IObjectWithCachedState::InvalidateCachedState propagates to Parent.
        if (!reg_set_sz(HKEY_LOCAL_MACHINE, k_key_parent, L"Theme", L"GuestThemeReloaded")) FAIL_VIEW();
        void *cs = NULL;
        if (com_qi(ftd_ovr, &k_iid_iobject_cached_state, &cs) != S_OK || !cs) FAIL_VIEW();
        void **cvt = *(void ***)cs;
        if (((pfn_void_hr)cvt[3])(cs) != S_OK) {
            com_release(cs);
            FAIL_VIEW();
        }
        com_release(cs);
        if (((pfn_ftd_get_str)vt[8])(ftd_ovr, &str) != S_OK || !str || wcscmp(str, L"GuestThemeReloaded") != 0) FAIL_VIEW();
        g_co_task_free(str); str = NULL;
        void **pvt = *(void ***)ftd1;
        if (((pfn_ftd_get_str)pvt[8])(ftd1, &str) != S_OK || !str || wcscmp(str, L"GuestThemeReloaded") != 0) FAIL_VIEW();
        g_co_task_free(str); str = NULL;
    }

    // Child with OverrideParentTopViews=0 replaces TopViews with TV3 only.
    if (p823(&k_ft_child_rep, &k_iid_ifolder_type_desc, &ftd_rep) != S_OK || !ftd_rep) FAIL_VIEW();
    {
        void **vt = *(void ***)ftd_rep;
        UINT cnt = 0;
        GUID g = {0};
        if (((pfn_ftd_get_u32)vt[16])(ftd_rep, &cnt) != S_OK || cnt != 1u) FAIL_VIEW();
        if (((pfn_ftd_get_guid)vt[20])(ftd_rep, &g) != S_OK || !guid_eq(&g, &k_tv_three)) FAIL_VIEW();
    }

    // 4. #851 SHGetTopViewDescription with unaligned TOPVIEWKEY & output buffer + full ITopViewDescription exercise.
    {
        BYTE raw_tvk[sizeof(topviewkey_t) + 2u];
        BYTE raw_out[sizeof(void *) + 2u];
        memset(raw_tvk, 0x5Au, sizeof(raw_tvk));
        memset(raw_out, 0xA5u, sizeof(raw_out));
        topviewkey_t k1 = { k_ft_parent, k_tv_one };
        memcpy(raw_tvk + 1u, &k1, sizeof(k1));
        if (p851((const topviewkey_t *)(raw_tvk + 1u), &k_iid_itop_view_desc, (void **)(raw_out + 1u)) != S_OK) {
            FAIL_VIEW();
        }
        if (raw_out[0] != 0xA5u || raw_out[sizeof(raw_out) - 1u] != 0xA5u) FAIL_VIEW();
        memcpy(&tv1, raw_out + 1u, sizeof(tv1));
        if (!tv1) FAIL_VIEW();

        // IViewDescription QI shares identity with ITopViewDescription.
        void *ivd = NULL;
        if (com_qi(tv1, &k_iid_iview_desc, &ivd) != S_OK || ivd != tv1) FAIL_VIEW();
        com_release(ivd);

        // ITopViewDescriptionPriv QI succeeds.
        void *priv = NULL;
        if (com_qi(tv1, &k_iid_itop_view_priv, &priv) != S_OK || !priv) FAIL_VIEW();
        void **prvt = *(void ***)priv;
        if (((pfn_ftd_set_guid)prvt[3])(priv, &k_ft_child_rep) != S_OK) {
            com_release(priv);
            FAIL_VIEW();
        }
        com_release(priv);

        void **vt = *(void ***)tv1;
        LPWSTR str = NULL;
        GUID g = {0};
        UINT ver = 0, vm = 0, icon = 0, qt = 0, st = 99u, pset = 0;
        DWORD mask = 0, flags = 0;
        if (((pfn_ftd_get_str)vt[10])(tv1, &str) != S_OK || !str || wcscmp(str, L"GuestParentViewOne") != 0) FAIL_VIEW();
        g_co_task_free(str); str = NULL;
        if (((pfn_ftd_get_guid)vt[11])(tv1, &g) != S_OK || !guid_eq(&g, &k_tv_one)) FAIL_VIEW();
        if (((pfn_ftd_get_guid)vt[12])(tv1, &g) != S_OK || !guid_eq(&g, &k_ft_parent)) FAIL_VIEW();
        if (((pfn_ftd_get_u32)vt[5])(tv1, &vm) != S_OK || vm != 1u) FAIL_VIEW();
        if (((pfn_ftd_get_u32)vt[6])(tv1, &icon) != S_OK || icon != 48u) FAIL_VIEW();
        if (((pfn_tvd_get_flags)vt[7])(tv1, &mask, &flags) != S_OK || mask != FWF_HIDEFILENAMES || flags != FWF_HIDEFILENAMES) FAIL_VIEW();
        if (((pfn_ftd_get_u32)vt[14])(tv1, &st) != S_OK || st != 0u) FAIL_VIEW();
        if (((pfn_ftd_get_u32)vt[15])(tv1, &qt) != S_OK || qt != 2u) FAIL_VIEW();
        if (((pfn_ftd_get_u32)vt[22])(tv1, &ver) != S_OK || ver != 5u) FAIL_VIEW();
        if (((pfn_ftd_get_u32)vt[25])(tv1, &pset) != S_OK || pset != 7u) FAIL_VIEW();

        // E_NOTIMPL slots (9, 16, 17, 32).
        if (((pfn_ftd_get_u32)vt[9])(tv1, &ver) != E_NOTIMPL) FAIL_VIEW();
        void *dummy = NULL;
        if (((pfn_ftd_get_qi)vt[16])(tv1, &k_iid_iunknown, &dummy) != E_NOTIMPL) FAIL_VIEW();
        if (((pfn_ftd_get_qi)vt[17])(tv1, &k_iid_iunknown, &dummy) != E_NOTIMPL) FAIL_VIEW();
        if (((pfn_tvd_set_u32)vt[32])(tv1, 3u) != E_NOTIMPL) FAIL_VIEW();

        // ColumnList & SortByList.
        void *col_pdl = NULL;
        if (((pfn_ftd_get_qi)vt[3])(tv1, &k_iid_iprop_desc_list, &col_pdl) != S_OK || !col_pdl) FAIL_VIEW();
        UINT col_cnt = 0;
        void **cvt = *(void ***)col_pdl;
        if (((pfn_pdl_get_count)cvt[3])(col_pdl, &col_cnt) != S_OK || col_cnt != 3u) {
            com_release(col_pdl);
            FAIL_VIEW();
        }
        com_release(col_pdl);

        sortcolumn_t sc[4];
        UINT sc_cnt = 0;
        if (((pfn_tvd_get_sort)vt[8])(tv1, sc, 4u, &sc_cnt) != S_OK || sc_cnt != 2u ||
            sc[0].direction != -1 || sc[1].direction != 1) {
            FAIL_VIEW();
        }

        // GetCategorizerData: DateCategorizerInfo == 2 maps to 8, IPersistStream Save/Load + mid-read tampering.
        if (((pfn_ftd_get_qi)vt[21])(tv1, &k_iid_idate_grouping_desc, &dgd) != S_OK || !dgd) FAIL_VIEW();
        void **dvt = *(void ***)dgd;
        UINT unit = 0;
        uint64_t fts = 1u, fte = 1u;
        if (((pfn_dgd_get)dvt[3])(dgd, &unit, &fts, &fte) != S_OK || unit != 8u || fts != 0u || fte != 0u) FAIL_VIEW();
        uint64_t ns = 0x1122334455667788ULL, ne = 0x8877665544332211ULL;
        if (((pfn_dgd_set)dvt[4])(dgd, 4u, &ns, &ne) != S_OK) FAIL_VIEW();
        if (com_qi(dgd, &k_iid_ipersist_stream, &ps) != S_OK || !ps) FAIL_VIEW();
        void **psvt = *(void ***)ps;
        void *stm_vtbl[5] = { (void *)gm_qi, (void *)gm_addref, (void *)gm_release, (void *)gm_read, (void *)gm_write };
        GuestMemStream stm;
        memset(&stm, 0, sizeof(stm));
        stm.vtbl = stm_vtbl;
        stm.refs = 1;
        if (((pfn_ps_save)psvt[6])(ps, &stm, TRUE) != S_OK || stm.len != 20u) FAIL_VIEW();
        uint64_t z = 0u;
        if (((pfn_dgd_set)dvt[4])(dgd, 1u, &z, &z) != S_OK) FAIL_VIEW();
        if (((pfn_ps_load)psvt[5])(ps, &stm) != S_OK) FAIL_VIEW();
        if (((pfn_dgd_get)dvt[3])(dgd, &unit, &fts, &fte) != S_OK || unit != 4u || fts != ns || fte != ne) FAIL_VIEW();
        // Mid-read vtable tampering on IPersistStream::Load rejected with E_POINTER.
        stm.pos = 0u;
        stm.tamper_read_after_first = 1;
        if (((pfn_ps_load)psvt[5])(ps, &stm) != E_POINTER) FAIL_VIEW();
        com_release(ps); ps = NULL;
        com_release(dgd); dgd = NULL;

        // SetTopViewVersion does NOT flip TopViewState to 1.
        if (((pfn_tvd_set_u32)vt[23])(tv1, 9u) != S_OK) FAIL_VIEW();
        if (((pfn_ftd_get_u32)vt[14])(tv1, &st) != S_OK || st != 0u) FAIL_VIEW();

        // SetColumnPropertyList positive + mid-loop tampering negative.
        if (g_ps_get_pdl(L"prop:0System.ItemNameDisplay;1System.Size", &k_iid_iprop_desc_list, &real_pdl) != S_OK || !real_pdl) {
            FAIL_VIEW();
        }
        if (((pfn_tvd_set_pdl)vt[26])(tv1, real_pdl) != S_OK) FAIL_VIEW();
        void *pdl_vtbl[5] = { (void *)gp_qi, (void *)gp_addref, (void *)gp_release, (void *)gp_get_count, (void *)gp_get_at };
        GuestTamperPdl bad_pdl;
        memset(&bad_pdl, 0, sizeof(bad_pdl));
        bad_pdl.vtbl = pdl_vtbl;
        bad_pdl.refs = 1;
        bad_pdl.real_pdl = real_pdl;
        bad_pdl.tamper_get_at_after_first = 1;
        if (((pfn_tvd_set_pdl)vt[26])(tv1, &bad_pdl) != E_POINTER) FAIL_VIEW();
        com_release(real_pdl); real_pdl = NULL;

        // SetViewMode / SetIconSize / SetFolderFlags / SetStackByProperty / SetGroupByProperty / SetSortColumns.
        propkey_t pk_size = {{0}, 0}, pk_name = {{0}, 0}, chk_pk = {{0}, 0};
        BOOL asc = FALSE;
        if (g_ps_get_pkey(L"System.Size", &pk_size) != S_OK) FAIL_VIEW();
        if (g_ps_get_pkey(L"System.ItemNameDisplay", &pk_name) != S_OK) FAIL_VIEW();
        if (((pfn_tvd_set_u32)vt[28])(tv1, 4u) != S_OK) FAIL_VIEW();
        if (((pfn_tvd_set_u32)vt[29])(tv1, 96u) != S_OK) FAIL_VIEW();
        if (((pfn_tvd_set_flags)vt[30])(tv1, FWF_HIDEFILENAMES, 0u) != S_OK) FAIL_VIEW();
        if (((pfn_tvd_set_pkey)vt[20])(tv1, &pk_size) != S_OK) FAIL_VIEW();
        if (((pfn_tvd_get_groupby)vt[4])(tv1, &chk_pk, &asc) != E_FAIL) FAIL_VIEW();
        if (((pfn_tvd_get_pkey)vt[24])(tv1, &chk_pk) != S_OK || !pkey_eq(&chk_pk, &pk_size)) FAIL_VIEW();
        if (((pfn_tvd_set_groupby)vt[27])(tv1, &pk_name, TRUE) != S_OK) FAIL_VIEW();
        if (((pfn_tvd_get_pkey)vt[19])(tv1, &chk_pk) != E_FAIL) FAIL_VIEW();
        if (((pfn_tvd_get_groupby)vt[4])(tv1, &chk_pk, &asc) != S_OK || !pkey_eq(&chk_pk, &pk_name) || asc != TRUE) FAIL_VIEW();
        sortcolumn_t new_sc = { pk_size, -1 };
        if (((pfn_tvd_set_sort)vt[31])(tv1, &new_sc, 1u) != S_OK) FAIL_VIEW();
        com_release(tv1); tv1 = NULL;

        // Reload fresh from HKCU and verify persisted state == 1, then ClearUserSettings restores HKLM defaults.
        if (p851(&k1, &k_iid_itop_view_desc, &tv1) != S_OK || !tv1) FAIL_VIEW();
        vt = *(void ***)tv1;
        if (((pfn_ftd_get_u32)vt[14])(tv1, &st) != S_OK || st != 1u) FAIL_VIEW();
        if (((pfn_ftd_get_u32)vt[5])(tv1, &vm) != S_OK || vm != 4u) FAIL_VIEW();
        if (((pfn_ftd_get_u32)vt[6])(tv1, &icon) != S_OK || icon != 96u) FAIL_VIEW();
        if (((pfn_ftd_get_u32)vt[22])(tv1, &ver) != S_OK || ver != 9u) FAIL_VIEW();
        // StackBy cleared in HKCU when GroupBy superseded it.
        if (((pfn_tvd_get_pkey)vt[19])(tv1, &chk_pk) != E_FAIL) FAIL_VIEW();
        if (((pfn_tvd_get_groupby)vt[4])(tv1, &chk_pk, &asc) != S_OK || !pkey_eq(&chk_pk, &pk_name) || asc != TRUE) {
            FAIL_VIEW();
        }

        void *us = NULL;
        if (com_qi(tv1, &k_iid_iobject_user_settings, &us) != S_OK || !us) FAIL_VIEW();
        void **uvt = *(void ***)us;
        if (((pfn_void_hr)uvt[3])(us) != S_OK) {
            com_release(us);
            FAIL_VIEW();
        }
        com_release(us);
        com_release(tv1); tv1 = NULL;

        if (p851(&k1, &k_iid_itop_view_desc, &tv1) != S_OK || !tv1) FAIL_VIEW();
        vt = *(void ***)tv1;
        if (((pfn_ftd_get_u32)vt[14])(tv1, &st) != S_OK || st != 0u) FAIL_VIEW();
        if (((pfn_ftd_get_u32)vt[5])(tv1, &vm) != S_OK || vm != 1u) FAIL_VIEW();
        com_release(tv1); tv1 = NULL;
    }

    // 5. Dynamic GetChildTopViewID fallback on stacked TV2 + private COM hardening checks.
    {
        topviewkey_t k2 = { k_ft_parent, k_tv_two };
        if (p851(&k2, &k_iid_itop_view_desc, &tv2) != S_OK || !tv2) FAIL_VIEW();
        void **vt = *(void ***)tv2;
        GUID child_id = {0};
        if (((pfn_ftd_get_guid)vt[18])(tv2, &child_id) != S_OK || !guid_eq(&child_id, &k_tv_one)) FAIL_VIEW();

        // Forged COM `this` rejected on both CTopViewDescription and CFolderTypeDescription.
        void *fake_obj[3] = { NULL, NULL, NULL };
        void *fake_out = (void *)(uintptr_t)0x1234u;
        if (((pfn_com_addref)vt[1])(fake_obj) != 0u) FAIL_VIEW();
        if (((pfn_com_release)vt[2])(fake_obj) != 0u) FAIL_VIEW();
        if (((pfn_com_qi)vt[0])(fake_obj, &k_iid_iunknown, &fake_out) != E_INVALIDARG || fake_out != NULL) FAIL_VIEW();
        if (((pfn_ftd_get_guid)vt[11])(fake_obj, &child_id) != E_INVALIDARG) FAIL_VIEW();

        void **fvt = *(void ***)ftd1;
        fake_out = (void *)(uintptr_t)0x1234u;
        if (((pfn_com_addref)fvt[1])(fake_obj) != 0u) FAIL_VIEW();
        if (((pfn_com_release)fvt[2])(fake_obj) != 0u) FAIL_VIEW();
        if (((pfn_com_qi)fvt[0])(fake_obj, &k_iid_iunknown, &fake_out) != E_INVALIDARG || fake_out != NULL) FAIL_VIEW();

        // Output pointers aliasing live private COM headers are rejected without clobbering.
        if (p823(&k_ft_parent, &k_iid_ifolder_type_desc, (void **)ftd1) != E_POINTER) FAIL_VIEW();
        if (p851(&k2, &k_iid_itop_view_desc, (void **)tv2) != E_POINTER) FAIL_VIEW();
        if (((pfn_ftd_get_guid)vt[11])(tv2, (GUID *)tv2) != E_POINTER) FAIL_VIEW();
        if (((pfn_ftd_get_guid)fvt[3])(ftd1, (GUID *)ftd1) != E_POINTER) FAIL_VIEW();

        // riid == ppv aliasing on QI snapshots IID before writing the output pointer.
        GUID ftd_alias = k_iid_iobject_cached_state;
        if (com_qi(ftd1, &ftd_alias, (void **)&ftd_alias) != S_OK) FAIL_VIEW();
        void *aliased_cs = NULL;
        memcpy(&aliased_cs, &ftd_alias, sizeof(aliased_cs));
        if (!aliased_cs) FAIL_VIEW();
        com_release(aliased_cs);

        GUID tv_alias = k_iid_iview_desc;
        if (com_qi(tv2, &tv_alias, (void **)&tv_alias) != S_OK) FAIL_VIEW();
        void *aliased_ivd = NULL;
        memcpy(&aliased_ivd, &tv_alias, sizeof(aliased_ivd));
        if (aliased_ivd != tv2) {
            if (aliased_ivd) com_release(aliased_ivd);
            FAIL_VIEW();
        }
        com_release(aliased_ivd);

        com_release(tv2); tv2 = NULL;
    }

    // 6. Parent cycle terminates cleanly and missing Class/HelpTopic return E_NOTIMPL.
    if (p823(&k_ft_cycle_a, &k_iid_ifolder_type_desc, &ftd_cyc) != S_OK || !ftd_cyc) FAIL_VIEW();
    {
        void **vt = *(void ***)ftd_cyc;
        LPWSTR str = NULL;
        if (((pfn_ftd_get_str)vt[6])(ftd_cyc, &str) != S_OK || !str || wcscmp(str, L"GuestCycleA") != 0) FAIL_VIEW();
        g_co_task_free(str); str = NULL;
        if (((pfn_ftd_get_str)vt[10])(ftd_cyc, &str) != E_NOTIMPL || str != NULL) FAIL_VIEW();
        if (((pfn_ftd_get_str)vt[11])(ftd_cyc, &str) != E_NOTIMPL || str != NULL) FAIL_VIEW();
    }

    rc = 0;

cleanup:
    if (real_pdl) com_release(real_pdl);
    if (ps)       com_release(ps);
    if (dgd)      com_release(dgd);
    if (tv_ovr)   com_release(tv_ovr);
    if (tv2)      com_release(tv2);
    if (tv1)      com_release(tv1);
    if (ftd_cyc)  com_release(ftd_cyc);
    if (ftd_rep)  com_release(ftd_rep);
    if (ftd_ovr)  com_release(ftd_ovr);
    if (ftd2)     com_release(ftd2);
    if (ftd1)     com_release(ftd1);

    g_reg_del_tree(HKEY_LOCAL_MACHINE, k_key_parent);
    g_reg_del_tree(HKEY_CURRENT_USER,  k_key_parent);
    g_reg_del_tree(HKEY_LOCAL_MACHINE, k_key_child_ovr);
    g_reg_del_tree(HKEY_CURRENT_USER,  k_key_child_ovr);
    g_reg_del_tree(HKEY_LOCAL_MACHINE, k_key_child_rep);
    g_reg_del_tree(HKEY_CURRENT_USER,  k_key_child_rep);
    g_reg_del_tree(HKEY_LOCAL_MACHINE, k_key_cyc_a);
    g_reg_del_tree(HKEY_LOCAL_MACHINE, k_key_cyc_b);
    VirtualFree(guard_buf, 0, MEM_RELEASE);

    if (rc != 0) {
        fprintf(stderr, "FAIL: zero_views226 failed on line %d\n", rc);
        return 1;
    }
    printf("PASS zero_views226 (#823 SHGetFolderTypeDescription, #851 SHGetTopViewDescription)\n");
    return 0;
}
