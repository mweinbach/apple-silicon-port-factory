// Dynamic Win64 guest test for guest-local sppc.dll licensing metadata and
// product-key inventory queries:
//   - SLGetGenuineInformation
//   - SLSetGenuineInformation
//   - SLGetInstalledProductKeyIds
// Uses only documented Windows SDK slpublic.h / Win32 Metadata contracts;
// verifies Wine 12 sppc.dll vs slc.dll export boundaries, odd-aligned buffers,
// guard-page boundaries, handle namespace isolation, and refusal to mutate or
// invent genuine/activation status.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef HRESULT (WINAPI *sl_open_t)(HANDLE *);
typedef HRESULT (WINAPI *sl_close_t)(HANDLE);
typedef HRESULT (WINAPI *sl_get_slid_list_t)(
    HANDLE, DWORD, const GUID *, DWORD, UINT *, GUID **);
typedef HRESULT (WINAPI *sl_persist_app_policies_t)(
    const GUID *, const GUID *, DWORD);
typedef HRESULT (WINAPI *sl_load_app_policies_t)(
    const GUID *, const GUID *, DWORD, HANDLE *);
typedef HRESULT (WINAPI *sl_unload_app_policies_t)(HANDLE, DWORD);

typedef HRESULT (WINAPI *sl_set_genuine_info_t)(
    const GUID *, PCWSTR, DWORD, UINT, const BYTE *);
typedef HRESULT (WINAPI *sl_get_genuine_info_t)(
    const GUID *, PCWSTR, DWORD *, UINT *, BYTE **);
typedef HRESULT (WINAPI *sl_get_installed_pkey_ids_t)(
    HANDLE, const GUID *, UINT *, GUID **);

#define LOAD(dll, type, var, sym) \
    type var = (type)(void *)GetProcAddress((dll), #sym); \
    CHECK((var) != NULL)

#define SL_DATA_NONE_VAL                  0u
#define SL_DATA_SZ_VAL                    1u
#define SL_DATA_BINARY_VAL                3u
#define SL_DATA_DWORD_VAL                 4u
#define SL_DATA_MULTI_SZ_VAL              7u

#define SL_E_VALUE_NOT_FOUND              ((HRESULT)0xC004F012u)
#define SL_E_PRODUCT_SKU_NOT_INSTALLED    ((HRESULT)0xC004F015u)
#define SL_E_OPERATION_NOT_ALLOWED        ((HRESULT)0xC004F06Au)

static const GUID TEST_APP_A = {
    0x5802A001u, 0x2233u, 0x4455u,
    { 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD }
};
static const GUID TEST_APP_B = {
    0x5802B002u, 0x2233u, 0x4455u,
    { 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD }
};
static const GUID UNKNOWN_SKU = {
    0x5802F999u, 0x2233u, 0x4455u,
    { 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD }
};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE slc = LoadLibraryW(L"slc.dll");
    HMODULE sppc = LoadLibraryW(L"sppc.dll");
    CHECK(slc != NULL && sppc != NULL && slc != sppc);
    CHECK(is_port_builtin(slc) && is_port_builtin(sppc));

    LOAD(sppc, sl_open_t, p_open, SLOpen);
    LOAD(sppc, sl_close_t, p_close, SLClose);
    LOAD(sppc, sl_get_slid_list_t, p_get_slid_list, SLGetSLIDList);
    LOAD(sppc, sl_persist_app_policies_t, p_persist, SLPersistApplicationPolicies);
    LOAD(sppc, sl_load_app_policies_t, p_load, SLLoadApplicationPolicies);
    LOAD(sppc, sl_unload_app_policies_t, p_unload, SLUnloadApplicationPolicies);

    LOAD(sppc, sl_set_genuine_info_t, p_set_genuine, SLSetGenuineInformation);
    LOAD(sppc, sl_get_genuine_info_t, p_get_genuine, SLGetGenuineInformation);
    LOAD(sppc, sl_get_installed_pkey_ids_t, p_get_pkeys, SLGetInstalledProductKeyIds);

    // Wine 12 spec boundary: these three exports belong to sppc.dll only.
    CHECK(GetProcAddress(slc, "SLSetGenuineInformation") == NULL);
    CHECK(GetProcAddress(slc, "SLGetGenuineInformation") == NULL);
    CHECK(GetProcAddress(slc, "SLGetInstalledProductKeyIds") == NULL);

    // Allocate a 2-page [RW | NOACCESS] window and a READONLY page for memory bounds checks.
    BYTE *guard_pair = (BYTE *)VirtualAlloc(NULL, 0x2000u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_pair + 0x1000u, 0x1000u, PAGE_NOACCESS, &old_prot));
    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, 0x1000u, MEM_RESERVE | MEM_COMMIT, PAGE_READONLY);
    CHECK(ro_page != NULL);

    // --- 1. SLSetGenuineInformation / SLGetGenuineInformation ---
    unsigned char raw[48];
    memset(raw, 0x5Cu, sizeof(raw));
    GUID *odd_app = (GUID *)(raw + 1);
    DWORD *p_type = (DWORD *)(raw + 19);
    UINT *p_cb = (UINT *)(raw + 23);
    BYTE **p_val = (BYTE **)(raw + 27);
    memcpy(odd_app, &TEST_APP_A, sizeof(GUID));

    unsigned char saved_raw[48];
    memcpy(saved_raw, raw, sizeof(raw));

    // Unset keys never invent status and leave caller buffers untouched.
    CHECK(p_get_genuine(odd_app, L"Vendor-Metadata-Tag", p_type, p_cb, p_val) == SL_E_VALUE_NOT_FOUND);
    CHECK(p_get_genuine(odd_app, L"SL_GENUINE_RESULT", p_type, p_cb, p_val) == SL_E_VALUE_NOT_FOUND);
    CHECK(memcmp(raw, saved_raw, sizeof(raw)) == 0);

    // Protected genuine/activation status keys cannot be written or deleted.
    static const WCHAR *const protected_keys[] = {
        L"SL_GENUINE_RESULT",
        L"sl_get_genuine_authz",
        L"SL_NONGENUINE_GRACE_FLAG",
        L"SL_LAST_ACT_ATTEMPT_HRESULT",
        L"Security-SPP-GenuineLocalStatus",
    };
    DWORD zero_dw = 0u;
    for (size_t i = 0; i < sizeof(protected_keys) / sizeof(protected_keys[0]); i++) {
        CHECK(p_set_genuine(odd_app, protected_keys[i], SL_DATA_DWORD_VAL, 4u, (const BYTE *)&zero_dw)
              == SL_E_OPERATION_NOT_ALLOWED);
        CHECK(p_set_genuine(odd_app, protected_keys[i], SL_DATA_NONE_VAL, 0u, NULL)
              == SL_E_OPERATION_NOT_ALLOWED);
        CHECK(p_get_genuine(odd_app, protected_keys[i], p_type, p_cb, p_val)
              == SL_E_VALUE_NOT_FOUND);
    }
    CHECK(memcmp(raw, saved_raw, sizeof(raw)) == 0);

    // DWORD set/get (case-insensitive key, optional peDataType == NULL, independent LocalAlloc).
    DWORD dw_in = 0x12345678u;
    CHECK(p_set_genuine(odd_app, L"Vendor-Metadata-Tag", SL_DATA_DWORD_VAL, 4u, (const BYTE *)&dw_in) == S_OK);
    CHECK(p_get_genuine(odd_app, L"vendor-metadata-tag", p_type, p_cb, p_val) == S_OK);
    DWORD type_read = 0u;
    UINT cb_read = 0u;
    BYTE *ptr1 = NULL;
    memcpy(&type_read, p_type, sizeof(type_read));
    memcpy(&cb_read, p_cb, sizeof(cb_read));
    memcpy(&ptr1, p_val, sizeof(ptr1));
    CHECK(type_read == SL_DATA_DWORD_VAL && cb_read == 4u && ptr1 != NULL);
    DWORD dw_out = 0u;
    memcpy(&dw_out, ptr1, sizeof(dw_out));
    CHECK(dw_out == 0x12345678u);

    CHECK(p_get_genuine(odd_app, L"VENDOR-METADATA-TAG", NULL, p_cb, p_val) == S_OK);
    BYTE *ptr2 = NULL;
    memcpy(&ptr2, p_val, sizeof(ptr2));
    CHECK(ptr2 != NULL && ptr2 != ptr1);
    memcpy(&dw_out, ptr2, sizeof(dw_out));
    CHECK(dw_out == 0x12345678u);
    CHECK(LocalFree(ptr1) == NULL && LocalFree(ptr2) == NULL);

    // Per-GUID isolation.
    CHECK(p_get_genuine(&TEST_APP_B, L"Vendor-Metadata-Tag", p_type, p_cb, p_val) == SL_E_VALUE_NOT_FOUND);

    // SZ, MULTI_SZ, and BINARY roundtrips.
    const WCHAR sz_in[] = L"alpha-meta";
    CHECK(p_set_genuine(odd_app, L"Vendor-Label", SL_DATA_SZ_VAL, (UINT)sizeof(sz_in), (const BYTE *)sz_in) == S_OK);
    CHECK(p_get_genuine(odd_app, L"vendor-label", p_type, p_cb, p_val) == S_OK);
    memcpy(&type_read, p_type, sizeof(type_read));
    memcpy(&cb_read, p_cb, sizeof(cb_read));
    memcpy(&ptr1, p_val, sizeof(ptr1));
    CHECK(type_read == SL_DATA_SZ_VAL && cb_read == (UINT)sizeof(sz_in) && ptr1 != NULL);
    CHECK(wcscmp((const WCHAR *)ptr1, L"alpha-meta") == 0 && LocalFree(ptr1) == NULL);

    const WCHAR msz_in[] = L"one\0two\0";
    CHECK(p_set_genuine(odd_app, L"Vendor-List", SL_DATA_MULTI_SZ_VAL, (UINT)sizeof(msz_in), (const BYTE *)msz_in) == S_OK);
    CHECK(p_get_genuine(odd_app, L"vendor-list", p_type, p_cb, p_val) == S_OK);
    memcpy(&type_read, p_type, sizeof(type_read));
    memcpy(&cb_read, p_cb, sizeof(cb_read));
    memcpy(&ptr1, p_val, sizeof(ptr1));
    CHECK(type_read == SL_DATA_MULTI_SZ_VAL && cb_read == (UINT)sizeof(msz_in) && ptr1 != NULL);
    CHECK(memcmp(ptr1, msz_in, sizeof(msz_in)) == 0 && LocalFree(ptr1) == NULL);

    const BYTE blob_in[5] = { 0xDEu, 0xADu, 0xBEu, 0xEFu, 0x58u };
    CHECK(p_set_genuine(odd_app, L"Vendor-Blob", SL_DATA_BINARY_VAL, (UINT)sizeof(blob_in), blob_in) == S_OK);
    CHECK(p_get_genuine(odd_app, L"vendor-blob", p_type, p_cb, p_val) == S_OK);
    memcpy(&type_read, p_type, sizeof(type_read));
    memcpy(&cb_read, p_cb, sizeof(cb_read));
    memcpy(&ptr1, p_val, sizeof(ptr1));
    CHECK(type_read == SL_DATA_BINARY_VAL && cb_read == (UINT)sizeof(blob_in) && ptr1 != NULL);
    CHECK(memcmp(ptr1, blob_in, sizeof(blob_in)) == 0 && LocalFree(ptr1) == NULL);

    CHECK(raw[0] == 0x5Cu && raw[17] == 0x5Cu && raw[18] == 0x5Cu && raw[35] == 0x5Cu);
    memcpy(saved_raw, raw, sizeof(raw));

    // Negative / malformed / guard-page checks must fail cleanly without touching state or outputs.
    const WCHAR bad_sz_nonul[2] = { L'a', L'b' };
    const WCHAR bad_sz_embed[3] = { L'a', 0, 0 };
    const WCHAR bad_msz[2] = { L'a', 0 };
    CHECK(p_set_genuine(NULL, L"Vendor-Metadata-Tag", SL_DATA_DWORD_VAL, 4u, (const BYTE *)&dw_in) == E_INVALIDARG);
    CHECK(p_set_genuine(odd_app, NULL, SL_DATA_DWORD_VAL, 4u, (const BYTE *)&dw_in) == E_INVALIDARG);
    CHECK(p_set_genuine(odd_app, L"", SL_DATA_DWORD_VAL, 4u, (const BYTE *)&dw_in) == E_INVALIDARG);
    CHECK(p_set_genuine(odd_app, L"Vendor-Metadata-Tag", SL_DATA_DWORD_VAL, 2u, (const BYTE *)&dw_in) == E_INVALIDARG);
    CHECK(p_set_genuine(odd_app, L"Vendor-Metadata-Tag", SL_DATA_SZ_VAL, (UINT)sizeof(bad_sz_nonul), (const BYTE *)bad_sz_nonul) == E_INVALIDARG);
    CHECK(p_set_genuine(odd_app, L"Vendor-Metadata-Tag", SL_DATA_SZ_VAL, 3u, (const BYTE *)bad_sz_embed) == E_INVALIDARG);
    CHECK(p_set_genuine(odd_app, L"Vendor-Metadata-Tag", SL_DATA_SZ_VAL, (UINT)sizeof(bad_sz_embed), (const BYTE *)bad_sz_embed) == E_INVALIDARG);
    CHECK(p_set_genuine(odd_app, L"Vendor-Metadata-Tag", SL_DATA_MULTI_SZ_VAL, (UINT)sizeof(bad_msz), (const BYTE *)bad_msz) == E_INVALIDARG);
    CHECK(p_set_genuine(odd_app, L"Vendor-Metadata-Tag", SL_DATA_BINARY_VAL, 0u, blob_in) == E_INVALIDARG);
    CHECK(p_set_genuine(odd_app, L"Vendor-Metadata-Tag", 100u, 4u, (const BYTE *)&dw_in) == E_INVALIDARG);
    CHECK(p_set_genuine(odd_app, L"Vendor-Metadata-Tag", SL_DATA_NONE_VAL, 4u, NULL) == E_INVALIDARG);
    CHECK(p_set_genuine((const GUID *)(guard_pair + 0x0FF8u), L"Vendor-Metadata-Tag", SL_DATA_DWORD_VAL, 4u, (const BYTE *)&dw_in) == E_INVALIDARG);
    CHECK(p_set_genuine(odd_app, L"Vendor-Metadata-Tag", SL_DATA_BINARY_VAL, 16u, guard_pair + 0x0FF8u) == E_INVALIDARG);

    CHECK(p_get_genuine(NULL, L"Vendor-Metadata-Tag", p_type, p_cb, p_val) == E_INVALIDARG);
    CHECK(p_get_genuine(odd_app, NULL, p_type, p_cb, p_val) == E_INVALIDARG);
    CHECK(p_get_genuine(odd_app, L"", p_type, p_cb, p_val) == E_INVALIDARG);
    CHECK(p_get_genuine(odd_app, L"Vendor-Metadata-Tag", (DWORD *)p_cb, p_cb, p_val) == E_INVALIDARG);
    CHECK(p_get_genuine(odd_app, L"Vendor-Metadata-Tag", p_type, NULL, p_val) == E_INVALIDARG);
    CHECK(p_get_genuine(odd_app, L"Vendor-Metadata-Tag", p_type, p_cb, NULL) == E_INVALIDARG);
    CHECK(p_get_genuine(odd_app, L"Vendor-Metadata-Tag", (DWORD *)ro_page, p_cb, p_val) == E_INVALIDARG);
    CHECK(p_get_genuine((const GUID *)(guard_pair + 0x0FF8u), L"Vendor-Metadata-Tag", p_type, p_cb, p_val) == E_INVALIDARG);
    CHECK(memcmp(raw, saved_raw, sizeof(raw)) == 0);

    // Original value survived failed mutations; overwrite & delete cleanly via SL_DATA_NONE.
    DWORD dw_next = 0xCAFEBABEu;
    CHECK(p_set_genuine(odd_app, L"Vendor-Metadata-Tag", SL_DATA_DWORD_VAL, 4u, (const BYTE *)&dw_next) == S_OK);
    CHECK(p_get_genuine(odd_app, L"Vendor-Metadata-Tag", p_type, p_cb, p_val) == S_OK);
    memcpy(&ptr1, p_val, sizeof(ptr1));
    CHECK(ptr1 != NULL);
    memcpy(&dw_out, ptr1, sizeof(dw_out));
    CHECK(dw_out == 0xCAFEBABEu && LocalFree(ptr1) == NULL);

    CHECK(p_set_genuine(odd_app, L"vendor-metadata-tag", SL_DATA_NONE_VAL, 0u, NULL) == S_OK);
    CHECK(p_set_genuine(odd_app, L"Vendor-Metadata-Tag", SL_DATA_NONE_VAL, 0u, NULL) == SL_E_VALUE_NOT_FOUND);
    CHECK(p_get_genuine(odd_app, L"Vendor-Metadata-Tag", p_type, p_cb, p_val) == SL_E_VALUE_NOT_FOUND);

    // --- 2. SLGetInstalledProductKeyIds ---
    HANDLE hslc = NULL;
    CHECK(p_open(&hslc) == S_OK && hslc != NULL);

    UINT count = 0u;
    GUID *app = NULL;
    GUID *sku = NULL;
    CHECK(p_get_slid_list(hslc, 0u, NULL, 0u, &count, &app) == S_OK && count == 1u && app != NULL);
    CHECK(p_get_slid_list(hslc, 1u, NULL, 1u, &count, &sku) == S_OK && count == 1u && sku != NULL);

    unsigned char pk_buf[48];
    memset(pk_buf, 0x6Du, sizeof(pk_buf));
    GUID *odd_sku = (GUID *)(pk_buf + 1);
    UINT *p_pk_count = (UINT *)(pk_buf + 19);
    GUID **p_pk_ids = (GUID **)(pk_buf + 25);
    memcpy(odd_sku, sku, sizeof(GUID));
    UINT poison_count = 0xDEADBEEFu;
    GUID *poison_ids = (GUID *)(uintptr_t)0x1234u;
    memcpy(p_pk_count, &poison_count, sizeof(poison_count));
    memcpy(p_pk_ids, &poison_ids, sizeof(poison_ids));

    CHECK(p_get_pkeys(hslc, odd_sku, p_pk_count, p_pk_ids) == S_OK);
    UINT pk_count_out = 99u;
    GUID *pk_ids_out = (GUID *)(uintptr_t)0x9999u;
    memcpy(&pk_count_out, p_pk_count, sizeof(pk_count_out));
    memcpy(&pk_ids_out, p_pk_ids, sizeof(pk_ids_out));
    CHECK(pk_count_out == 0u && pk_ids_out == NULL);
    CHECK(pk_buf[0] == 0x6Du && pk_buf[17] == 0x6Du && pk_buf[18] == 0x6Du && pk_buf[23] == 0x6Du && pk_buf[33] == 0x6Du);

    // Negative / unknown SKU / guard-page / handle isolation checks preserve outputs.
    poison_count = 77u;
    poison_ids = (GUID *)(uintptr_t)0x5555u;
    memcpy(p_pk_count, &poison_count, sizeof(poison_count));
    memcpy(p_pk_ids, &poison_ids, sizeof(poison_ids));
    unsigned char saved_pk[48];
    memcpy(saved_pk, pk_buf, sizeof(pk_buf));

    CHECK(p_get_pkeys(NULL, odd_sku, p_pk_count, p_pk_ids) == E_INVALIDARG);
    CHECK(p_get_pkeys(hslc, NULL, p_pk_count, p_pk_ids) == E_INVALIDARG);
    CHECK(p_get_pkeys(hslc, (const GUID *)(guard_pair + 0x0FF8u), p_pk_count, p_pk_ids) == E_INVALIDARG);
    CHECK(p_get_pkeys(hslc, odd_sku, NULL, p_pk_ids) == E_INVALIDARG);
    CHECK(p_get_pkeys(hslc, odd_sku, p_pk_count, NULL) == E_INVALIDARG);
    CHECK(p_get_pkeys(hslc, odd_sku, p_pk_count, (GUID **)p_pk_count) == E_INVALIDARG);
    CHECK(p_get_pkeys(hslc, odd_sku, (UINT *)ro_page, p_pk_ids) == E_INVALIDARG);
    CHECK(p_get_pkeys(hslc, &UNKNOWN_SKU, p_pk_count, p_pk_ids) == SL_E_PRODUCT_SKU_NOT_INSTALLED);
    CHECK(memcmp(pk_buf, saved_pk, sizeof(pk_buf)) == 0);

    // HSLP policy handle must not be accepted as an HSLC session handle.
    HANDLE hslp = NULL;
    CHECK(p_persist(app, NULL, 0u) == S_OK);
    CHECK(p_load(app, NULL, 0u, &hslp) == S_OK && hslp != NULL);
    CHECK(p_get_pkeys(hslp, odd_sku, p_pk_count, p_pk_ids) == E_INVALIDARG);
    CHECK(memcmp(pk_buf, saved_pk, sizeof(pk_buf)) == 0);
    CHECK(p_unload(hslp, 0u) == S_OK);

    // Closed HSLC handle is rejected cleanly.
    CHECK(p_close(hslc) == S_OK);
    CHECK(p_get_pkeys(hslc, odd_sku, p_pk_count, p_pk_ids) == E_INVALIDARG);
    CHECK(memcmp(pk_buf, saved_pk, sizeof(pk_buf)) == 0);

    CHECK(LocalFree(sku) == NULL && LocalFree(app) == NULL);
    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(VirtualFree(guard_pair, 0u, MEM_RELEASE));

    puts("PASS zero_spp58");
    return 0;
}
