// Dynamic Win64 guest checks for windows.storage.dll!CMruLongList_CreateInstance
// (Win11 #124, RVA 0x4FFB20; IMruDataList / IMruDataList2 guest-registry MRU).
// ABI and behavior verified read-only against retail x64 windows.storage.dll 10.0.26100.863
// and matching Windows.Storage.pdb.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define G_GUARD_STRIDE                  0x4000u
#define G_KEY_READ                      0x00020019u
#define G_KEY_READ_WRITE                0x0002001Fu

#define G_S_OK                          ((HRESULT)0x00000000L)
#define G_E_NOINTERFACE                 ((HRESULT)0x80004002L)
#define G_E_POINTER                     ((HRESULT)0x80004003L)
#define G_E_FAIL                        ((HRESULT)0x80004005L)
#define G_HRESULT_INSUFFICIENT_BUFFER   ((HRESULT)0x8007007AL)
#define G_INTSAFE_E_ARITHMETIC_OVERFLOW ((HRESULT)0x80070216L)

#define G_MRULISTF_USE_MEMCMP           0
#define G_MRULISTF_USE_STRCMPIW         1
#define G_MRULISTF_USE_STRCMPW          2
#define G_MRULISTF_USE_ILISEQUAL        3

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_imrudatalist = {
    0xD2C22919u, 0x91F5u, 0x4284u, {0x88, 0x07, 0x58, 0xA2, 0xD6, 0x4E, 0x56, 0x1C}};
static const GUID k_iid_imrudatalist2 = {
    0x714629E5u, 0xDA8Fu, 0x49CDu, {0xAD, 0x14, 0x60, 0x5B, 0x09, 0x74, 0x4C, 0x4A}};
static const GUID k_iid_imrudatalist_xp_legacy = {
    0xFE787BCBu, 0x0EE8u, 0x44FBu, {0x8C, 0x89, 0x12, 0xF5, 0x08, 0x91, 0x3C, 0x40}};

typedef HRESULT (WINAPI *pfn_create_mru_long_list)(void *, const GUID *, void **);
typedef int     (WINAPI *pfn_mru_compare)(const BYTE *, const BYTE *, int);

typedef HRESULT (WINAPI *pfn_qi)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *pfn_addref)(void *);
typedef ULONG   (WINAPI *pfn_release)(void *);
typedef HRESULT (WINAPI *pfn_init_data)(void *, UINT, int, HKEY, LPCWSTR, pfn_mru_compare);
typedef HRESULT (WINAPI *pfn_add_data)(void *, const BYTE *, DWORD, DWORD *);
typedef HRESULT (WINAPI *pfn_insert_data)(void *, const BYTE *, int, DWORD, DWORD *);
typedef HRESULT (WINAPI *pfn_find_data)(void *, const BYTE *, DWORD, int *);
typedef HRESULT (WINAPI *pfn_get_data)(void *, int, BYTE *, DWORD);
typedef HRESULT (WINAPI *pfn_query_info)(void *, int, DWORD *, DWORD *);
typedef HRESULT (WINAPI *pfn_delete)(void *, int);
typedef HRESULT (WINAPI *pfn_init_data2)(void *, UINT, int, HKEY, LPCWSTR, void *);

typedef LONG (WINAPI *pfn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *pfn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *pfn_RegQueryValueExW)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *pfn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_RegCloseKey)(HKEY);

static inline void **vtbl_of(void *obj) {
    return *(void ***)obj;
}

static HRESULT call_qi(void *obj, const GUID *iid, void **out) {
    return ((pfn_qi)vtbl_of(obj)[0])(obj, iid, out);
}
static ULONG call_addref(void *obj) {
    return ((pfn_addref)vtbl_of(obj)[1])(obj);
}
static ULONG call_release(void *obj) {
    return ((pfn_release)vtbl_of(obj)[2])(obj);
}
static HRESULT call_init_data(void *obj, UINT umax, int flags, HKEY hk, LPCWSTR sub, pfn_mru_compare cb) {
    return ((pfn_init_data)vtbl_of(obj)[3])(obj, umax, flags, hk, sub, cb);
}
static HRESULT call_add_data(void *obj, const BYTE *data, DWORD cb, DWORD *slot) {
    return ((pfn_add_data)vtbl_of(obj)[4])(obj, data, cb, slot);
}
static HRESULT call_insert_data(void *obj, const BYTE *data, int item, DWORD cb, DWORD *slot) {
    return ((pfn_insert_data)vtbl_of(obj)[5])(obj, data, item, cb, slot);
}
static HRESULT call_find_data(void *obj, const BYTE *data, DWORD cb, int *idx) {
    return ((pfn_find_data)vtbl_of(obj)[6])(obj, data, cb, idx);
}
static HRESULT call_get_data(void *obj, int idx, BYTE *buf, DWORD cb) {
    return ((pfn_get_data)vtbl_of(obj)[7])(obj, idx, buf, cb);
}
static HRESULT call_query_info(void *obj, int idx, DWORD *slot, DWORD *cb) {
    return ((pfn_query_info)vtbl_of(obj)[8])(obj, idx, slot, cb);
}
static HRESULT call_delete(void *obj, int idx) {
    return ((pfn_delete)vtbl_of(obj)[9])(obj, idx);
}
static HRESULT call_init_data2(void *obj, UINT umax, int flags, HKEY hk, LPCWSTR sub, void *cmp) {
    return ((pfn_init_data2)vtbl_of(obj)[10])(obj, umax, flags, hk, sub, cmp);
}

// ---------------------------------------------------------------------------
// Guest callback + guest IMruDataCompare (with reentry check)
// ---------------------------------------------------------------------------

static int g_pfn_compare_calls = 0;

static int WINAPI guest_first_byte_compare(const BYTE *a, const BYTE *b, int cb) {
    g_pfn_compare_calls++;
    if (!a || !b || cb <= 0) return 1;
    return (a[0] == b[0]) ? 0 : 1;
}

typedef struct guest_mru_compare {
    void **vtbl;
    LONG refs;
    int compare_calls;
    int reentered_slot;
    void *target_mru;
} guest_mru_compare;

static HRESULT WINAPI guest_cmp_qi(void *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_POINTER;
    if (memcmp(riid, &k_iid_iunknown, sizeof(GUID)) == 0) {
        guest_mru_compare *c = (guest_mru_compare *)self;
        c->refs++;
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI guest_cmp_addref(void *self) {
    guest_mru_compare *c = (guest_mru_compare *)self;
    return (ULONG)(++c->refs);
}

static ULONG WINAPI guest_cmp_release(void *self) {
    guest_mru_compare *c = (guest_mru_compare *)self;
    return (ULONG)(--c->refs);
}

static HRESULT WINAPI guest_cmp_items(
    void *self, const BYTE *p1, int cb1, const BYTE *p2, int cb2
) {
    guest_mru_compare *c = (guest_mru_compare *)self;
    c->compare_calls++;
    if (c->target_mru) {
        DWORD s = 999u;
        if (call_query_info(c->target_mru, 0, &s, NULL) == G_S_OK) {
            c->reentered_slot = (int)s;
        }
    }
    if (cb1 == cb2 && cb1 > 0 && p1 && p2 && p1[0] == p2[0]) {
        return G_S_OK;
    }
    return (HRESULT)1;
}

static void *g_guest_cmp_vtbl[4] = {
    (void *)guest_cmp_qi,
    (void *)guest_cmp_addref,
    (void *)guest_cmp_release,
    (void *)guest_cmp_items,
};

int main(void) {
    HMODULE storage = LoadLibraryW(L"windows.storage.dll");
    HMODULE advapi = LoadLibraryW(L"advapi32.dll");
    CHECK(storage != NULL && advapi != NULL);

    GET(storage, pfn_create_mru_long_list, CMruLongList_CreateInstance);
    GET(advapi, pfn_RegCreateKeyExW, RegCreateKeyExW);
    GET(advapi, pfn_RegOpenKeyExW, RegOpenKeyExW);
    GET(advapi, pfn_RegQueryValueExW, RegQueryValueExW);
    GET(advapi, pfn_RegSetValueExW, RegSetValueExW);
    GET(advapi, pfn_RegDeleteTreeW, RegDeleteTreeW);
    GET(advapi, pfn_RegCloseKey, RegCloseKey);

    LPCWSTR root_key = L"Software\\PortFactoryGuestTest\\ZeroMru115";
    pRegDeleteTreeW(HKEY_CURRENT_USER, root_key);

    // Two-page guard allocation: page 0 RW, page 1 NOACCESS.
    BYTE *guard_pages = (BYTE *)VirtualAlloc(
        NULL, G_GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pages != NULL);
    DWORD old_prot = 0u;
    BYTE *boundary = guard_pages + G_GUARD_STRIDE;
    CHECK(VirtualProtect(boundary, G_GUARD_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    // 1. CreateInstance, QI, guard-page validation, uninitialized behavior.
    void *obj = (void *)(uintptr_t)0x1234u;
    CHECK(pCMruLongList_CreateInstance(NULL, &k_iid_imrudatalist, NULL) == G_E_POINTER);
    CHECK(pCMruLongList_CreateInstance(NULL, &k_iid_imrudatalist, (void **)(void *)(boundary - 4)) == G_E_POINTER);
    CHECK(pCMruLongList_CreateInstance(NULL, NULL, &obj) == G_E_POINTER);
    CHECK(obj == NULL);
    obj = (void *)(uintptr_t)0x1234u;
    CHECK(pCMruLongList_CreateInstance(NULL, (const GUID *)(const void *)(boundary - 8), &obj) == G_E_POINTER);
    CHECK(obj == NULL);

    // Legacy XP IID is unsupported by retail Win11 CMruLongList.
    obj = (void *)(uintptr_t)0x1234u;
    CHECK(pCMruLongList_CreateInstance(NULL, &k_iid_imrudatalist_xp_legacy, &obj) == G_E_NOINTERFACE);
    CHECK(obj == NULL);

    // Non-null pUnkOuter is ignored by CMruLongList_CreateInstance (retail 0x4FFB20).
    CHECK(pCMruLongList_CreateInstance((void *)(uintptr_t)1u, &k_iid_imrudatalist, &obj) == G_S_OK);
    CHECK(obj != NULL);

    void *obj2 = NULL;
    void *obju = NULL;
    CHECK(call_qi(obj, &k_iid_imrudatalist2, &obj2) == G_S_OK);
    CHECK(obj2 == obj);
    CHECK(call_qi(obj2, &k_iid_iunknown, &obju) == G_S_OK);
    CHECK(obju == obj);
    CHECK(call_release(obju) == 2u);
    CHECK(call_release(obj2) == 1u);

    // Uninitialized calls fail cleanly with E_FAIL.
    DWORD slot = 99u;
    int idx = -1;
    BYTE tmp_buf[16];
    CHECK(call_add_data(obj, (const BYTE *)"abc", 3u, &slot) == G_E_FAIL);
    CHECK(call_insert_data(obj, (const BYTE *)"abc", 0, 3u, &slot) == G_E_FAIL);
    CHECK(call_find_data(obj, (const BYTE *)"abc", 3u, &idx) == G_E_FAIL);
    CHECK(call_get_data(obj, 0, tmp_buf, sizeof(tmp_buf)) == G_E_FAIL);
    CHECK(call_query_info(obj, 0, &slot, NULL) == G_E_FAIL);
    CHECK(call_delete(obj, 0) == G_E_FAIL);

    // 2. MEMCMP CRUD, promotion, eviction, InsertData, Delete, QueryInfo, GetData, persistence.
    LPCWSTR crud_key = L"Software\\PortFactoryGuestTest\\ZeroMru115\\Crud";
    CHECK(call_init_data(obj, 0x80000000u, G_MRULISTF_USE_MEMCMP, HKEY_CURRENT_USER, crud_key, NULL)
          == G_INTSAFE_E_ARITHMETIC_OVERFLOW);
    memset(boundary - 2, 0x41, 2);
    CHECK(call_init_data(obj, 3u, G_MRULISTF_USE_MEMCMP, HKEY_CURRENT_USER, (LPCWSTR)(const void *)(boundary - 2), NULL)
          == G_E_POINTER);
    CHECK(call_init_data(obj, 3u, G_MRULISTF_USE_MEMCMP, HKEY_CURRENT_USER, crud_key, NULL) == G_S_OK);

    DWORD s0 = 99u, s1 = 99u, s2 = 99u;
    CHECK(call_add_data(obj, (const BYTE *)"alpha", 5u, &s0) == G_S_OK && s0 == 0u);
    CHECK(call_add_data(obj, (const BYTE *)"beta", 4u, &s1) == G_S_OK && s1 == 1u);
    CHECK(call_add_data(obj, (const BYTE *)"gamma", 5u, &s2) == G_S_OK && s2 == 2u);

    // Promote "alpha" (slot 0) to index 0 -> order [alpha(0), gamma(2), beta(1)].
    DWORD sp = 99u;
    CHECK(call_add_data(obj, (const BYTE *)"alpha", 5u, &sp) == G_S_OK && sp == 0u);
    CHECK(call_find_data(obj, (const BYTE *)"alpha", 5u, &idx) == G_S_OK && idx == 0);
    CHECK(call_find_data(obj, (const BYTE *)"beta", 4u, &idx) == G_S_OK && idx == 2);

    // Full list: InsertData refuses without evicting; AddData evicts LRU slot 1 ("beta").
    DWORD si = 99u;
    CHECK(call_insert_data(obj, (const BYTE *)"nope", 0, 4u, &si) == G_E_FAIL);
    DWORD s3 = 99u;
    CHECK(call_add_data(obj, (const BYTE *)"delta", 5u, &s3) == G_S_OK && s3 == 1u);
    CHECK(call_find_data(obj, (const BYTE *)"beta", 4u, &idx) == G_E_FAIL);
    CHECK(call_find_data(obj, (const BYTE *)"delta", 5u, &idx) == G_S_OK && idx == 0);

    // Delete index 1 ("alpha", slot 0) and InsertData at -1 (append at index 2).
    CHECK(call_delete(obj, 1) == G_S_OK);
    CHECK(call_find_data(obj, (const BYTE *)"alpha", 5u, &idx) == G_E_FAIL);
    DWORD sins = 99u;
    CHECK(call_insert_data(obj, (const BYTE *)"tail!", -1, 5u, &sins) == G_S_OK && sins == 0u);

    // QueryInfo + GetData + guard-page checks.
    DWORD q_slot = 99u, q_cb = 99u;
    CHECK(call_query_info(obj, 2, &q_slot, &q_cb) == G_S_OK && q_slot == 0u && q_cb == 5u);
    CHECK(call_query_info(obj, 2, &q_cb, &q_cb) == (HRESULT)0x80070057L && q_cb == 5u);
    CHECK(call_query_info(obj, 2, (DWORD *)(void *)(boundary - 2), NULL) == G_E_POINTER);
    CHECK(call_get_data(obj, 2, tmp_buf, 3u) == G_HRESULT_INSUFFICIENT_BUFFER);
    CHECK(call_get_data(obj, 2, boundary - 3, 5u) == G_E_POINTER);
    memset(tmp_buf, 0, sizeof(tmp_buf));
    CHECK(call_get_data(obj, 2, tmp_buf, sizeof(tmp_buf)) == G_S_OK);
    CHECK(memcmp(tmp_buf, "tail!", 5u) == 0);
    CHECK(call_add_data(obj, boundary - 2, 4u, &slot) == G_E_POINTER);

    CHECK(call_release(obj) == 0u);

    // Reopen fresh instance and verify persisted MRUListEx [1, 2, 0, -1] + lazy load.
    obj = NULL;
    CHECK(pCMruLongList_CreateInstance(NULL, &k_iid_imrudatalist, &obj) == G_S_OK);
    CHECK(call_init_data(obj, 3u, G_MRULISTF_USE_MEMCMP, HKEY_CURRENT_USER, crud_key, NULL) == G_S_OK);
    CHECK(call_find_data(obj, (const BYTE *)"delta", 5u, &idx) == G_S_OK && idx == 0);
    CHECK(call_find_data(obj, (const BYTE *)"gamma", 5u, &idx) == G_S_OK && idx == 1);
    CHECK(call_find_data(obj, (const BYTE *)"tail!", 5u, &idx) == G_S_OK && idx == 2);
    CHECK(call_release(obj) == 0u);

    // 3. Private HKEY ownership (pszSubKey == NULL) + legacy MRUList import.
    LPCWSTR short_key = L"Software\\PortFactoryGuestTest\\ZeroMru115\\ShortImport";
    HKEY hk = NULL;
    CHECK(pRegCreateKeyExW(
        HKEY_CURRENT_USER, short_key, 0u, NULL, 0u, G_KEY_READ_WRITE, NULL, &hk, NULL) == ERROR_SUCCESS);
    const WCHAR short_order[] = L"ba";
    CHECK(pRegSetValueExW(hk, L"MRUList", 0u, REG_SZ, (const BYTE *)short_order, sizeof(short_order)) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(hk, L"a", 0u, REG_BINARY, (const BYTE *)"item-a", 6u) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(hk, L"b", 0u, REG_BINARY, (const BYTE *)"item-b", 6u) == ERROR_SUCCESS);

    obj = NULL;
    CHECK(pCMruLongList_CreateInstance(NULL, &k_iid_imrudatalist, &obj) == G_S_OK);
    CHECK(call_init_data(obj, 8u, G_MRULISTF_USE_MEMCMP, hk, NULL, NULL) == G_S_OK);
    // Close caller HKEY immediately; CMruLongList must retain its private duplicate.
    CHECK(pRegCloseKey(hk) == ERROR_SUCCESS);

    CHECK(call_query_info(obj, 0, &q_slot, &q_cb) == G_S_OK && q_slot == 1u && q_cb == 6u);
    CHECK(call_get_data(obj, 0, tmp_buf, sizeof(tmp_buf)) == G_S_OK && memcmp(tmp_buf, "item-b", 6u) == 0);
    CHECK(call_query_info(obj, 1, &q_slot, &q_cb) == G_S_OK && q_slot == 0u && q_cb == 6u);
    CHECK(call_get_data(obj, 1, tmp_buf, sizeof(tmp_buf)) == G_S_OK && memcmp(tmp_buf, "item-a", 6u) == 0);
    CHECK(call_release(obj) == 0u);

    HKEY hk_check = NULL;
    CHECK(pRegOpenKeyExW(HKEY_CURRENT_USER, short_key, 0u, G_KEY_READ, &hk_check) == ERROR_SUCCESS);
    DWORD chk_cb = 0u;
    CHECK(pRegQueryValueExW(hk_check, L"MRUList", NULL, NULL, NULL, &chk_cb) != ERROR_SUCCESS);
    DWORD ex_vals[4] = {0, 0, 0, 0};
    chk_cb = sizeof(ex_vals);
    CHECK(pRegQueryValueExW(hk_check, L"MRUListEx", NULL, NULL, (LPBYTE)ex_vals, &chk_cb) == ERROR_SUCCESS);
    CHECK(chk_cb == 12u && ex_vals[0] == 1u && ex_vals[1] == 0u && ex_vals[2] == 0xFFFFFFFFu);
    CHECK(pRegCloseKey(hk_check) == ERROR_SUCCESS);

    // 4. Built-in StrCmpIW (1), StrCmpW (2), ILIsEqual (3) + unaligned guest spans.
    LPCWSTR str_i_key = L"Software\\PortFactoryGuestTest\\ZeroMru115\\StrI";
    LPCWSTR str_s_key = L"Software\\PortFactoryGuestTest\\ZeroMru115\\StrS";
    LPCWSTR pidl_key  = L"Software\\PortFactoryGuestTest\\ZeroMru115\\Pidl";
    const WCHAR w_up[] = L"AlphaBeta";
    const WCHAR w_lo[] = L"alphabeta";

    CHECK(pCMruLongList_CreateInstance(NULL, &k_iid_imrudatalist, &obj) == G_S_OK);
    CHECK(call_init_data(obj, 4u, G_MRULISTF_USE_STRCMPIW, HKEY_CURRENT_USER, str_i_key, NULL) == G_S_OK);
    CHECK(call_add_data(obj, (const BYTE *)w_up, sizeof(w_up), &slot) == G_S_OK);
    CHECK(call_find_data(obj, (const BYTE *)w_lo, sizeof(w_lo), &idx) == G_S_OK && idx == 0);
    CHECK(call_release(obj) == 0u);

    CHECK(pCMruLongList_CreateInstance(NULL, &k_iid_imrudatalist, &obj) == G_S_OK);
    CHECK(call_init_data(obj, 4u, G_MRULISTF_USE_STRCMPW, HKEY_CURRENT_USER, str_s_key, NULL) == G_S_OK);
    CHECK(call_add_data(obj, (const BYTE *)w_up, sizeof(w_up), &slot) == G_S_OK);
    CHECK(call_find_data(obj, (const BYTE *)w_lo, sizeof(w_lo), &idx) == G_E_FAIL);
    CHECK(call_find_data(obj, (const BYTE *)w_up, sizeof(w_up), &idx) == G_S_OK && idx == 0);
    CHECK(call_release(obj) == 0u);

    // Unaligned GUID, out pointer, PIDL bytes, slot and index pointers.
    BYTE unaligned[96];
    memset(unaligned, 0, sizeof(unaligned));
    memcpy(unaligned + 1, &k_iid_imrudatalist, sizeof(GUID));
    CHECK(pCMruLongList_CreateInstance(
        NULL, (const GUID *)(const void *)(unaligned + 1), (void **)(void *)(unaligned + 19)) == G_S_OK);
    memcpy(&obj, unaligned + 19, sizeof(void *));
    CHECK(obj != NULL);
    CHECK(call_init_data(obj, 4u, G_MRULISTF_USE_ILISEQUAL, HKEY_CURRENT_USER, pidl_key, NULL) == G_S_OK);
    const BYTE pidl_ok[6]  = {4, 0, 0x1F, 0x50, 0, 0};
    const BYTE pidl_bad[4] = {4, 0, 0x1F, 0x50};
    memcpy(unaligned + 31, pidl_ok, sizeof(pidl_ok));
    CHECK(call_add_data(obj, unaligned + 31, sizeof(pidl_ok), (DWORD *)(void *)(unaligned + 41)) == G_S_OK);
    DWORD u_slot = 99u;
    memcpy(&u_slot, unaligned + 41, sizeof(DWORD));
    CHECK(u_slot == 0u);
    CHECK(call_find_data(obj, pidl_bad, sizeof(pidl_bad), &idx) == G_E_FAIL);
    CHECK(call_find_data(obj, unaligned + 31, sizeof(pidl_ok), (int *)(void *)(unaligned + 45)) == G_S_OK);
    int u_idx = -1;
    memcpy(&u_idx, unaligned + 45, sizeof(int));
    CHECK(u_idx == 0);
    CHECK(call_release(obj) == 0u);

    // 5. Validated callbacks (InitData pfnCompare + InitData2 IMruDataCompare + reentry).
    LPCWSTR cb_key = L"Software\\PortFactoryGuestTest\\ZeroMru115\\Callbacks";
    CHECK(pCMruLongList_CreateInstance(NULL, &k_iid_imrudatalist2, &obj) == G_S_OK);

    // Non-executable RW buffer and bogus pointers must be rejected before init.
    BYTE rw_dummy[16] = {0};
    CHECK(call_init_data(obj, 4u, 0, HKEY_CURRENT_USER, cb_key, (pfn_mru_compare)(void *)rw_dummy) == G_E_POINTER);
    CHECK(call_init_data2(obj, 4u, 0, HKEY_CURRENT_USER, cb_key, (void *)(uintptr_t)0x1234u) == G_E_POINTER);

    g_pfn_compare_calls = 0;
    CHECK(call_init_data(obj, 4u, 0, HKEY_CURRENT_USER, cb_key, guest_first_byte_compare) == G_S_OK);
    CHECK(call_add_data(obj, (const BYTE *)"A111", 4u, &slot) == G_S_OK && slot == 0u);
    CHECK(call_find_data(obj, (const BYTE *)"A999", 4u, &idx) == G_S_OK && idx == 0);
    CHECK(g_pfn_compare_calls >= 1);

    guest_mru_compare cmp;
    cmp.vtbl = g_guest_cmp_vtbl;
    cmp.refs = 1;
    cmp.compare_calls = 0;
    cmp.reentered_slot = -1;
    cmp.target_mru = obj;

    CHECK(call_init_data2(obj, 4u, 0, HKEY_CURRENT_USER, cb_key, &cmp) == G_S_OK);
    CHECK(cmp.refs == 2);
    CHECK(call_addref(obj) == 2u);
    CHECK(call_release(obj) == 1u);

    DWORD slot2 = 99u;
    CHECK(call_add_data(obj, (const BYTE *)"Z111", 4u, &slot2) == G_S_OK && slot2 == 1u);
    CHECK(call_find_data(obj, (const BYTE *)"A111", 4u, &idx) == G_S_OK && idx == 1);
    CHECK(call_find_data(obj, (const BYTE *)"Z999", 4u, &idx) == G_S_OK && idx == 0);
    CHECK(cmp.compare_calls >= 1);
    CHECK(cmp.reentered_slot == (int)slot2);

    // Releasing CMruLongList must release its retained reference on IMruDataCompare.
    CHECK(call_release(obj) == 0u);
    CHECK(cmp.refs == 1);

    pRegDeleteTreeW(HKEY_CURRENT_USER, root_key);
    CHECK(VirtualFree(guard_pages, 0u, MEM_RELEASE) == TRUE);
    CHECK(FreeLibrary(advapi) == TRUE);
    CHECK(FreeLibrary(storage) == TRUE);
    puts("PASS zero_mru115");
    return 0;
}
