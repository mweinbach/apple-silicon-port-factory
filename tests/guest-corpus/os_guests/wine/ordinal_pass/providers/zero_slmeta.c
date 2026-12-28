// Guest-local Software Licensing (slc.dll / sppc.dll) policy query and
// application policy context ABI & isolation checks.
// Uses only documented Windows SDK slpublic.h contracts; no licensing,
// product-key, or activation bypass and no host persistence.
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT (WINAPI *sl_open_t)(HANDLE *);
typedef HRESULT (WINAPI *sl_close_t)(HANDLE);
typedef HRESULT (WINAPI *sl_get_slid_list_t)(
    HANDLE, DWORD, const GUID *, DWORD, UINT *, GUID **);
typedef HRESULT (WINAPI *sl_get_policy_info_t)(
    HANDLE, PCWSTR, DWORD *, UINT *, BYTE **);
typedef HRESULT (WINAPI *sl_get_policy_dword_t)(HANDLE, PCWSTR, DWORD *);
typedef HRESULT (WINAPI *sl_persist_app_policies_t)(
    const GUID *, const GUID *, DWORD);
typedef HRESULT (WINAPI *sl_load_app_policies_t)(
    const GUID *, const GUID *, DWORD, HANDLE *);
typedef HRESULT (WINAPI *sl_get_app_policy_t)(
    HANDLE, PCWSTR, DWORD *, UINT *, BYTE **);
typedef HRESULT (WINAPI *sl_unload_app_policies_t)(HANDLE, DWORD);

#define LOAD(dll, type, var, sym) \
    type var = (type)(void *)GetProcAddress((dll), #sym); \
    CHECK((var) != NULL)

#define SL_E_VALUE_NOT_FOUND                ((HRESULT)0xC004F012u)
#define SL_E_RIGHT_NOT_GRANTED              ((HRESULT)0xC004F013u)
#define SL_E_NOT_SUPPORTED                  ((HRESULT)0xC004F016u)
#define SL_E_DATATYPE_MISMATCHED            ((HRESULT)0xC004F01Eu)
#define SL_E_APPLICATION_POLICIES_MISSING   ((HRESULT)0xC004F072u)
#define SL_E_APPLICATION_POLICIES_NOT_LOADED ((HRESULT)0xC004F073u)

static const GUID OTHER_APP = {
    0x11223344u, 0x5566u, 0x7788u,
    { 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x01 }
};
static const GUID OTHER_SKU = {
    0x11223345u, 0x5566u, 0x7788u,
    { 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x01 }
};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE slc = LoadLibraryW(L"slc.dll");
    HMODULE sppc = LoadLibraryW(L"sppc.dll");
    CHECK(slc != NULL && sppc != NULL && slc != sppc);
    CHECK(is_port_builtin(slc) && is_port_builtin(sppc));

    LOAD(slc, sl_open_t, p_slc_open, SLOpen);
    LOAD(sppc, sl_close_t, p_sppc_close, SLClose);
    LOAD(sppc, sl_get_slid_list_t, p_get_slid_list, SLGetSLIDList);

    LOAD(slc, sl_get_policy_info_t, p_slc_policy, SLGetPolicyInformation);
    LOAD(slc, sl_get_policy_dword_t, p_slc_policy_dw, SLGetPolicyInformationDWORD);
    LOAD(sppc, sl_get_policy_info_t, p_sppc_policy, SLGetPolicyInformation);
    LOAD(sppc, sl_get_policy_dword_t, p_sppc_policy_dw, SLGetPolicyInformationDWORD);

    LOAD(sppc, sl_persist_app_policies_t, p_persist, SLPersistApplicationPolicies);
    LOAD(sppc, sl_load_app_policies_t, p_load, SLLoadApplicationPolicies);
    LOAD(sppc, sl_get_app_policy_t, p_get_app_policy, SLGetApplicationPolicy);
    LOAD(sppc, sl_unload_app_policies_t, p_unload, SLUnloadApplicationPolicies);

    // Wine 12 spec boundary: application policy context APIs belong to sppc.dll only.
    CHECK(GetProcAddress(slc, "SLLoadApplicationPolicies") == NULL);
    CHECK(GetProcAddress(slc, "SLGetApplicationPolicy") == NULL);
    CHECK(GetProcAddress(slc, "SLUnloadApplicationPolicies") == NULL);

    HANDLE hslc = NULL;
    CHECK(p_slc_open(&hslc) == S_OK && hslc != NULL);

    UINT count = 0;
    GUID *app = NULL;
    GUID *sku = NULL;
    CHECK(p_get_slid_list(hslc, 0, NULL, 0, &count, &app) == S_OK && count == 1 && app != NULL);
    CHECK(p_get_slid_list(hslc, 0, app, 1, &count, &sku) == S_OK && count == 1 && sku != NULL);

    // --- 1. Session policy queries (slc.dll + sppc.dll, unaligned outputs) ---
    unsigned char raw[32];
    memset(raw, 0x5Au, sizeof(raw));
    DWORD *p_type = (DWORD *)(raw + 1);
    UINT *p_cb = (UINT *)(raw + 5);
    BYTE **p_val = (BYTE **)(raw + 9);
    DWORD *p_dw = (DWORD *)(raw + 21);

    CHECK(p_sppc_policy_dw(hslc, L"KERNEL-PRODUCTINFO", p_dw) == S_OK);
    DWORD dw_read = 0;
    memcpy(&dw_read, p_dw, sizeof(dw_read));
    CHECK(dw_read == 48u);

    CHECK(p_slc_policy(hslc, L"Kernel-MUI-Number-Allowed", p_type, p_cb, p_val) == S_OK);
    DWORD type_read = 0;
    UINT cb_read = 0;
    BYTE *ptr_read = NULL;
    memcpy(&type_read, p_type, sizeof(type_read));
    memcpy(&cb_read, p_cb, sizeof(cb_read));
    memcpy(&ptr_read, p_val, sizeof(ptr_read));
    CHECK(type_read == REG_DWORD && cb_read == 4u && ptr_read != NULL);
    memcpy(&dw_read, ptr_read, sizeof(dw_read));
    CHECK(dw_read == 1u && LocalFree(ptr_read) == NULL);

    // Optional peDataType == NULL on SZ policy
    CHECK(p_sppc_policy(hslc, L"Kernel-MUI-Language-SKU", NULL, p_cb, p_val) == S_OK);
    memcpy(&cb_read, p_cb, sizeof(cb_read));
    memcpy(&ptr_read, p_val, sizeof(ptr_read));
    CHECK(cb_read == 12u && ptr_read != NULL);
    CHECK(wcscmp((const WCHAR *)ptr_read, L"en-US") == 0 && LocalFree(ptr_read) == NULL);

    // Binary policy
    CHECK(p_slc_policy(hslc, L"Kernel-ExpirationDate", p_type, p_cb, p_val) == S_OK);
    memcpy(&type_read, p_type, sizeof(type_read));
    memcpy(&cb_read, p_cb, sizeof(cb_read));
    memcpy(&ptr_read, p_val, sizeof(ptr_read));
    CHECK(type_read == REG_BINARY && cb_read == 8u && ptr_read != NULL);
    unsigned char zeros[8] = { 0 };
    CHECK(memcmp(ptr_read, zeros, 8) == 0 && LocalFree(ptr_read) == NULL);

    CHECK(raw[0] == 0x5Au && raw[17] == 0x5Au && raw[20] == 0x5Au && raw[25] == 0x5Au);
    unsigned char saved_raw[32];
    memcpy(saved_raw, raw, sizeof(raw));

    // Negative session policy queries must leave caller buffers untouched
    CHECK(p_slc_policy_dw(hslc, L"Kernel-MUI-Language-SKU", p_dw) == SL_E_DATATYPE_MISMATCHED);
    CHECK(p_sppc_policy_dw(hslc, L"Kernel-ExpirationDate", p_dw) == SL_E_DATATYPE_MISMATCHED);
    CHECK(p_slc_policy_dw(hslc, L"", p_dw) == SL_E_RIGHT_NOT_GRANTED);
    CHECK(p_sppc_policy(hslc, L"", p_type, p_cb, p_val) == SL_E_RIGHT_NOT_GRANTED);
    CHECK(p_slc_policy_dw(hslc, L"No-Such-Policy", p_dw) == SL_E_VALUE_NOT_FOUND);
    CHECK(p_sppc_policy(hslc, L"No-Such-Policy", p_type, p_cb, p_val) == SL_E_VALUE_NOT_FOUND);
    CHECK(p_slc_policy(NULL, L"Kernel-ProductInfo", p_type, p_cb, p_val) == E_INVALIDARG);
    CHECK(p_sppc_policy_dw(NULL, L"Kernel-ProductInfo", p_dw) == E_INVALIDARG);
    CHECK(p_slc_policy(hslc, NULL, p_type, p_cb, p_val) == E_INVALIDARG);
    CHECK(p_slc_policy(hslc, L"Kernel-ProductInfo", (DWORD *)p_cb, p_cb, p_val) == E_INVALIDARG);
    CHECK(p_slc_policy(hslc, L"Kernel-ProductInfo", p_type, NULL, p_val) == E_INVALIDARG);
    CHECK(p_slc_policy(hslc, L"Kernel-ProductInfo", p_type, p_cb, NULL) == E_INVALIDARG);
    CHECK(p_slc_policy_dw(hslc, L"Kernel-ProductInfo", NULL) == E_INVALIDARG);
    CHECK(memcmp(raw, saved_raw, sizeof(raw)) == 0);

    // --- 2. Application policy context lifecycle (sppc.dll) ---
    unsigned char ctx_buf[64];
    memset(ctx_buf, 0xA5u, sizeof(ctx_buf));
    GUID *odd_app = (GUID *)(ctx_buf + 1);
    GUID *odd_sku = (GUID *)(ctx_buf + 17);
    HANDLE *p_ctx1 = (HANDLE *)(ctx_buf + 35);
    HANDLE *p_ctx2 = (HANDLE *)(ctx_buf + 45);
    memcpy(odd_app, app, sizeof(GUID));
    memcpy(odd_sku, sku, sizeof(GUID));

    CHECK(p_persist(NULL, NULL, 0) == E_INVALIDARG);
    CHECK(p_persist(odd_app, odd_sku, 1) == E_INVALIDARG);
    CHECK(p_load(odd_app, odd_sku, 0, p_ctx1) == SL_E_APPLICATION_POLICIES_MISSING);
    CHECK(p_persist(odd_app, NULL, 0) == S_OK);
    CHECK(p_persist(odd_app, odd_sku, 0) == S_OK);
    CHECK(p_persist(&OTHER_APP, NULL, 0) == SL_E_NOT_SUPPORTED);

    unsigned char saved_ctx[64];
    memcpy(saved_ctx, ctx_buf, sizeof(ctx_buf));
    CHECK(p_load(NULL, NULL, 0, p_ctx1) == E_INVALIDARG);
    CHECK(p_load(odd_app, NULL, 1, p_ctx1) == E_INVALIDARG);
    CHECK(p_load(odd_app, NULL, 0, NULL) == E_INVALIDARG);
    CHECK(p_load(&OTHER_APP, NULL, 0, p_ctx1) == SL_E_APPLICATION_POLICIES_MISSING);
    CHECK(p_load(odd_app, &OTHER_SKU, 0, p_ctx1) == SL_E_APPLICATION_POLICIES_MISSING);
    CHECK(memcmp(ctx_buf, saved_ctx, sizeof(ctx_buf)) == 0);

    CHECK(p_load(odd_app, NULL, 0, p_ctx1) == S_OK);
    CHECK(p_load(odd_app, odd_sku, 0, p_ctx2) == S_OK);
    HANDLE ctx1 = NULL, ctx2 = NULL;
    memcpy(&ctx1, p_ctx1, sizeof(ctx1));
    memcpy(&ctx2, p_ctx2, sizeof(ctx2));
    CHECK(ctx1 != NULL && ctx2 != NULL && ctx1 != ctx2 && ctx1 != hslc);
    CHECK(ctx_buf[0] == 0xA5u && ctx_buf[34] == 0xA5u && ctx_buf[44] == 0xA5u && ctx_buf[55] == 0xA5u);

    // Positive queries on both contexts
    CHECK(p_get_app_policy(ctx1, L"Kernel-Licensing-Edition", p_type, p_cb, p_val) == S_OK);
    memcpy(&type_read, p_type, sizeof(type_read));
    memcpy(&cb_read, p_cb, sizeof(cb_read));
    memcpy(&ptr_read, p_val, sizeof(ptr_read));
    CHECK(type_read == REG_SZ && cb_read == 26u && ptr_read != NULL);
    CHECK(wcscmp((const WCHAR *)ptr_read, L"Professional") == 0 && LocalFree(ptr_read) == NULL);

    CHECK(p_get_app_policy(ctx2, L"kernel-productinfo", NULL, p_cb, p_val) == S_OK);
    memcpy(&cb_read, p_cb, sizeof(cb_read));
    memcpy(&ptr_read, p_val, sizeof(ptr_read));
    CHECK(cb_read == 4u && ptr_read != NULL);
    memcpy(&dw_read, ptr_read, sizeof(dw_read));
    CHECK(dw_read == 48u && LocalFree(ptr_read) == NULL);

    // Negative queries & HSLC / HSLP handle namespace isolation
    memcpy(saved_raw, raw, sizeof(raw));
    CHECK(p_get_app_policy(NULL, L"Kernel-ProductInfo", p_type, p_cb, p_val) == E_INVALIDARG);
    CHECK(p_get_app_policy(ctx1, NULL, p_type, p_cb, p_val) == E_INVALIDARG);
    CHECK(p_get_app_policy(ctx1, L"Kernel-ProductInfo", (DWORD *)p_cb, p_cb, p_val) == E_INVALIDARG);
    CHECK(p_get_app_policy(ctx1, L"", p_type, p_cb, p_val) == SL_E_RIGHT_NOT_GRANTED);
    CHECK(p_get_app_policy(ctx1, L"*", p_type, p_cb, p_val) == SL_E_NOT_SUPPORTED);
    CHECK(p_get_app_policy(ctx1, L"No-Such-App-Policy", p_type, p_cb, p_val) == SL_E_VALUE_NOT_FOUND);
    CHECK(p_get_app_policy(hslc, L"Kernel-ProductInfo", p_type, p_cb, p_val) == SL_E_APPLICATION_POLICIES_NOT_LOADED);
    CHECK(p_sppc_policy(ctx1, L"Kernel-ProductInfo", p_type, p_cb, p_val) == E_INVALIDARG);
    CHECK(p_sppc_close(ctx1) == E_INVALIDARG);
    CHECK(p_unload(hslc, 0) == SL_E_APPLICATION_POLICIES_NOT_LOADED);
    CHECK(p_unload(NULL, 0) == E_INVALIDARG);
    CHECK(p_unload(ctx1, 1) == E_INVALIDARG);
    CHECK(memcmp(raw, saved_raw, sizeof(raw)) == 0);

    // Unload ctx1 leaves ctx2 live; double unload & post-unload query fail cleanly
    CHECK(p_unload(ctx1, 0) == S_OK);
    CHECK(p_unload(ctx1, 0) == SL_E_APPLICATION_POLICIES_NOT_LOADED);
    CHECK(p_get_app_policy(ctx1, L"Kernel-ProductInfo", p_type, p_cb, p_val) == SL_E_APPLICATION_POLICIES_NOT_LOADED);
    CHECK(p_get_app_policy(ctx2, L"Kernel-MUI-Number-Allowed", p_type, p_cb, p_val) == S_OK);
    memcpy(&ptr_read, p_val, sizeof(ptr_read));
    CHECK(ptr_read != NULL && LocalFree(ptr_read) == NULL);

    CHECK(p_unload(ctx2, 0) == S_OK);
    CHECK(p_sppc_close(hslc) == S_OK);
    CHECK(p_slc_policy_dw(hslc, L"Kernel-ProductInfo", p_dw) == E_INVALIDARG);
    CHECK(LocalFree(sku) == NULL && LocalFree(app) == NULL);

    puts("PASS zero_slmeta");
    return 0;
}
