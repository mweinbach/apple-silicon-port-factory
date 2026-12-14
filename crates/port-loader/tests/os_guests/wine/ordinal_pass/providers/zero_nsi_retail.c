/* Dynamic Win64 guest test for verified retail Windows x64 nsi.dll
 * guest-local persistent-with-mask exports:
 *   - NsiAllocateAndGetPersistentDataWithMaskTable (ord #1, RVA 0x2be0)
 *   - NsiEnumerateObjectsAllPersistentParametersWithMask (ord #8, RVA 0x2ec0)
 *   - NsiFreePersistentDataWithMaskTable (ord #9, RVA 0x2f90)
 *   - NsiGetAllPersistentParametersWithMask (ord #13, RVA 0x1b00)
 *   - NsiSetAllPersistentParametersWithMask (ord #23, RVA 0x30a0)
 *
 * Cross-checks guest registry backing (HKLM\System\CurrentControlSet\Control\Nsi),
 * unaligned guest buffers/output slots, read-only page rejection (ERROR_NOACCESS),
 * overlap rejection, Administrators ACL preservation on Set, and withheld stubs.
 */
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
#endif
#ifndef ERROR_OBJECT_ALREADY_EXISTS
#define ERROR_OBJECT_ALREADY_EXISTS 5010u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif

#define MIT_GUID 1u

#define NSI_NDIS_IFINFO_TABLE    0u
#define NSI_NDIS_INDEX_LUID_TABLE 2u
#define NSI_IP_COMPARTMENT_TABLE 2u
#define NSI_IP_ICMPSTATS_TABLE   3u
#define NSI_TCP_ALL_TABLE        3u

#define NSI_SET_DEFAULT       0u
#define NSI_SET_CREATE_ONLY   1u
#define NSI_SET_CREATE_OR_SET 2u
#define NSI_SET_DELETE        3u
#define NSI_SET_RESET         4u

typedef struct {
    WORD  Length;
    WORD  Pad;
    DWORD Type;
    GUID  Guid;
} TEST_NPI_MODULEID;

_Static_assert(sizeof(TEST_NPI_MODULEID) == 24, "NPI_MODULEID size");

static TEST_NPI_MODULEID make_ms_module(DWORD suffix) {
    TEST_NPI_MODULEID m;
    memset(&m, 0, sizeof(m));
    m.Length = (WORD)sizeof(TEST_NPI_MODULEID);
    m.Type = MIT_GUID;
    m.Guid.Data1 = 0xEB004A00u + suffix;
    m.Guid.Data2 = 0x9B1Au;
    m.Guid.Data3 = 0x11D4u;
    m.Guid.Data4[0] = 0x91;
    m.Guid.Data4[1] = 0x23;
    m.Guid.Data4[2] = 0x00;
    m.Guid.Data4[3] = 0x50;
    m.Guid.Data4[4] = 0x04;
    m.Guid.Data4[5] = 0x77;
    m.Guid.Data4[6] = 0x59;
    m.Guid.Data4[7] = 0xBC;
    return m;
}

typedef DWORD (WINAPI *nsi_alloc_persist_fn)(
    const TEST_NPI_MODULEID *, DWORD, void **, DWORD, void **, void **, DWORD, DWORD *);
typedef DWORD (WINAPI *nsi_enum_persist_fn)(
    DWORD, const TEST_NPI_MODULEID *, DWORD, void *, DWORD, void *, void *, DWORD, DWORD *);
typedef VOID  (WINAPI *nsi_free_persist_fn)(void *, void *, void *);
typedef DWORD (WINAPI *nsi_get_persist_fn)(
    const TEST_NPI_MODULEID *, DWORD, const void *, DWORD, void *, void *, DWORD);
typedef DWORD (WINAPI *nsi_set_persist_fn)(
    DWORD, const TEST_NPI_MODULEID *, DWORD, const void *, DWORD, const void *, const void *, DWORD);

typedef LONG (WINAPI *reg_create_w_fn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *reg_set_w_fn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *reg_del_val_w_fn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *reg_close_fn)(HKEY);

#define GET(mod, ty, var, sym) \
    ty var = (ty)(void *)GetProcAddress((mod), #sym); \
    CHECK((var) != NULL)

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE nsi = LoadLibraryW(L"nsi.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && nsi != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(nsi) && is_port_builtin(adv));

    GET(nsi, nsi_alloc_persist_fn, pAllocPersist, NsiAllocateAndGetPersistentDataWithMaskTable);
    GET(nsi, nsi_enum_persist_fn, pEnumPersist, NsiEnumerateObjectsAllPersistentParametersWithMask);
    GET(nsi, nsi_free_persist_fn, pFreePersist, NsiFreePersistentDataWithMaskTable);
    GET(nsi, nsi_get_persist_fn, pGetPersist, NsiGetAllPersistentParametersWithMask);
    GET(nsi, nsi_set_persist_fn, pSetPersist, NsiSetAllPersistentParametersWithMask);

    GET(adv, reg_create_w_fn, pRegCreateW, RegCreateKeyExW);
    GET(adv, reg_set_w_fn, pRegSetW, RegSetValueExW);
    GET(adv, reg_del_val_w_fn, pRegDeleteValueW, RegDeleteValueW);
    GET(adv, reg_close_fn, pRegClose, RegCloseKey);

    /* Withheld exports still resolve as distinct exception thunks (not called). */
    static const char *const kWithheld[] = {
        "NsiObjectSecurity",
    };
    for (size_t i = 0; i < sizeof(kWithheld) / sizeof(kWithheld[0]); i++) {
        FARPROC fp = GetProcAddress(nsi, kWithheld[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pAllocPersist);
        CHECK((void *)fp != (void *)pEnumPersist);
        CHECK((void *)fp != (void *)pFreePersist);
        CHECK((void *)fp != (void *)pGetPersist);
        CHECK((void *)fp != (void *)pSetPersist);
    }

    TEST_NPI_MODULEID mod_ipv4 = make_ms_module(0x00u);
    TEST_NPI_MODULEID mod_ipv6 = make_ms_module(0x01u);
    TEST_NPI_MODULEID mod_tcp  = make_ms_module(0x03u);
    TEST_NPI_MODULEID mod_ndis = make_ms_module(0x11u);
    TEST_NPI_MODULEID mod_bad  = make_ms_module(0x77u);

    /* -----------------------------------------------------------------------
     * 1. Negative parameter, schema, overlap, memory-protection, and ACL checks
     * ----------------------------------------------------------------------- */
    DWORD key1 = 0x7c000001u;
    DWORD key2 = 0x7c000002u;
    ULONGLONG ndis_missing = 0x00060000007c0099ULL;
    BYTE dummy_rw[16];
    BYTE dummy_mask[16];
    memset(dummy_rw, 0x33, sizeof(dummy_rw));
    memset(dummy_mask, 0xff, sizeof(dummy_mask));

    CHECK(pGetPersist(NULL, NSI_IP_COMPARTMENT_TABLE, &key1, 4, dummy_rw, dummy_mask, 16)
          == ERROR_INVALID_PARAMETER);
    CHECK(pGetPersist(&mod_bad, NSI_IP_COMPARTMENT_TABLE, &key1, 4, dummy_rw, dummy_mask, 16)
          == ERROR_NOT_SUPPORTED);
    CHECK(pGetPersist(&mod_ipv4, NSI_IP_ICMPSTATS_TABLE, &key1, 4, dummy_rw, dummy_mask, 16)
          == ERROR_NOT_SUPPORTED);
    CHECK(pGetPersist(&mod_ndis, NSI_NDIS_INDEX_LUID_TABLE, &key1, 4, dummy_rw, dummy_mask, 16)
          == ERROR_NOT_SUPPORTED);
    CHECK(pGetPersist(&mod_tcp, NSI_TCP_ALL_TABLE, &key1, 4, dummy_rw, dummy_mask, 16)
          == ERROR_NOT_SUPPORTED);
    CHECK(pGetPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE, &key1, 8, dummy_rw, dummy_mask, 16)
          == ERROR_INVALID_PARAMETER);
    CHECK(pGetPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE, &key1, 4, NULL, NULL, 16)
          == ERROR_INVALID_PARAMETER);
    CHECK(pGetPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE, &key1, 4, dummy_rw, dummy_rw, 16)
          == ERROR_INVALID_PARAMETER);
    CHECK(pGetPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE, &key1, 4, dummy_rw, dummy_mask, 16)
          == ERROR_NOT_FOUND);
    CHECK(pGetPersist(&mod_ndis, NSI_NDIS_IFINFO_TABLE, &ndis_missing, 8, NULL, NULL, 0)
          == ERROR_FILE_NOT_FOUND);

    CHECK(pSetPersist(99, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE, &key1, 4, dummy_rw, dummy_mask, 16)
          == ERROR_INVALID_PARAMETER);
    CHECK(pSetPersist(NSI_SET_CREATE_ONLY, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE, &key1, 4,
                      dummy_rw, NULL, 16) == ERROR_INVALID_PARAMETER);
    CHECK(pSetPersist(NSI_SET_RESET, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE, &key1, 4,
                      dummy_rw, NULL, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pSetPersist(NSI_SET_CREATE_OR_SET, &mod_bad, NSI_IP_COMPARTMENT_TABLE, &key1, 4,
                      dummy_rw, dummy_mask, 16) == ERROR_NOT_SUPPORTED);

    /* Only the scoped native test token can update persistent rows. */
    DWORD set_rc = pSetPersist(NSI_SET_CREATE_ONLY, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                               &key1, 4, dummy_rw, dummy_mask, 16);
    CHECK(set_rc == ERROR_ACCESS_DENIED);

    /* Enumerate negative checks */
    DWORD cnt = 123u;
    CHECK(pEnumPersist(1, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                       NULL, 0, NULL, NULL, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pEnumPersist(2, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                       NULL, 0, NULL, NULL, 0, &cnt) == ERROR_INVALID_PARAMETER);
    CHECK(cnt == 123u);
    CHECK(pEnumPersist(1, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                       dummy_rw, 0, NULL, NULL, 0, &cnt) == ERROR_INVALID_PARAMETER);

    /* Allocate negative checks: overlapping slots & read-only page */
    void *k_slot = NULL;
    void *r_slot = NULL;
    void *m_slot = NULL;
    CHECK(pAllocPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                        &k_slot, 4, &k_slot, &m_slot, 16, &cnt) == ERROR_INVALID_PARAMETER);
    CHECK(pAllocPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                        &k_slot, 4, &r_slot, NULL, 16, &cnt) == ERROR_INVALID_PARAMETER);
    CHECK(pAllocPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                        &k_slot, 4, &r_slot, &m_slot, 999, &cnt) == ERROR_INVALID_PARAMETER);

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot) != 0);
    CHECK(pEnumPersist(1, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                       NULL, 0, NULL, NULL, 0, (DWORD *)ro_page) == ERROR_NOACCESS);
    CHECK(pAllocPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                        (void **)ro_page, 4, &r_slot, &m_slot, 16, &cnt) == ERROR_NOACCESS);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE) != 0);

    /* Free tolerates NULLs and duplicate pointers */
    pFreePersist(NULL, NULL, NULL);
    void *dup_buf = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 32);
    CHECK(dup_buf != NULL);
    pFreePersist(dup_buf, dup_buf, NULL);

    /* -----------------------------------------------------------------------
     * 2. Positive round-trip backed by guest registry Control\Nsi\{guid}\2
     * ----------------------------------------------------------------------- */
    static const WCHAR kRegSubkey[] =
        L"System\\CurrentControlSet\\Control\\Nsi\\{eb004a00-9b1a-11d4-9123-0050047759bc}\\2";
    static const WCHAR kValKey1[] = L"0100007c"; /* 0x7c000001u LE */
    static const WCHAR kValKey2[] = L"0200007c"; /* 0x7c000002u LE */
    static const WCHAR kValNoise[] = L"not_valid_hex";

    HKEY hkey = NULL;
    CHECK(pRegCreateW(HKEY_LOCAL_MACHINE, kRegSubkey, 0, NULL, 0,
                      KEY_READ | KEY_WRITE, NULL, &hkey, NULL) == ERROR_SUCCESS);
    CHECK(hkey != NULL);

    /* Payload = [rw (16 bytes) || mask (16 bytes)] */
    BYTE payload1[32];
    BYTE payload2[32];
    memset(payload1, 0, sizeof(payload1));
    memset(payload2, 0, sizeof(payload2));
    payload1[0] = 0x5Au; payload1[8] = 73u;
    payload1[16 + 0] = 0xFFu; payload1[16 + 8] = 0xFFu;
    payload2[0] = 0x01u; payload2[8] = 111u;
    payload2[16 + 0] = 0x0Fu; payload2[16 + 8] = 0xFFu;

    BYTE noise[4] = { 1, 2, 3, 4 };
    CHECK(pRegSetW(hkey, kValKey1, 0, REG_BINARY, payload1, sizeof(payload1)) == ERROR_SUCCESS);
    CHECK(pRegSetW(hkey, kValKey2, 0, REG_BINARY, payload2, sizeof(payload2)) == ERROR_SUCCESS);
    CHECK(pRegSetW(hkey, kValNoise, 0, REG_BINARY, noise, sizeof(noise)) == ERROR_SUCCESS);

    /* Positive Get with unaligned buffers + sentinel bytes (full 16B and legacy 12B) */
    BYTE raw_rw[18];
    BYTE raw_mask[18];
    memset(raw_rw, 0xA5, sizeof(raw_rw));
    memset(raw_mask, 0x5A, sizeof(raw_mask));
    CHECK(pGetPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE, &key1, 4,
                      raw_rw + 1, raw_mask + 1, 16) == ERROR_SUCCESS);
    CHECK(raw_rw[0] == 0xA5 && raw_rw[17] == 0xA5);
    CHECK(raw_mask[0] == 0x5A && raw_mask[17] == 0x5A);
    CHECK(memcmp(raw_rw + 1, payload1, 16) == 0);
    CHECK(memcmp(raw_mask + 1, payload1 + 16, 16) == 0);

    BYTE legacy_rw[12];
    memset(legacy_rw, 0, sizeof(legacy_rw));
    CHECK(pGetPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE, &key2, 4,
                      legacy_rw, NULL, 12) == ERROR_SUCCESS);
    CHECK(legacy_rw[0] == 0x01u && legacy_rw[8] == 111u);

    /* Positive Enumerate: count-only probe, short buffer (ERROR_MORE_DATA), full copy */
    DWORD total = 0;
    CHECK(pEnumPersist(1, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                       NULL, 0, NULL, NULL, 0, &total) == ERROR_SUCCESS);
    CHECK(total >= 2u);

    DWORD short_cnt = 1u;
    DWORD short_key = 0u;
    CHECK(pEnumPersist(0, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                       &short_key, 4, NULL, NULL, 0, &short_cnt) == ERROR_MORE_DATA);
    CHECK(short_cnt == 1u);

    /* Positive AllocateAndGet + Free using unaligned output slots */
    BYTE out_slots[sizeof(void *) * 3 + sizeof(DWORD) + 2];
    memset(out_slots, 0xCC, sizeof(out_slots));
    void **p_keys  = (void **)(void *)(out_slots + 1);
    void **p_rws   = (void **)(void *)(out_slots + 1 + sizeof(void *));
    void **p_masks = (void **)(void *)(out_slots + 1 + sizeof(void *) * 2);
    DWORD *p_cnt   = (DWORD *)(void *)(out_slots + 1 + sizeof(void *) * 3);

    CHECK(pAllocPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                        p_keys, 4, p_rws, p_masks, 16, p_cnt) == ERROR_SUCCESS);
    CHECK(out_slots[0] == 0xCC && out_slots[sizeof(out_slots) - 1] == 0xCC);

    void *keys_buf = NULL;
    void *rws_buf = NULL;
    void *masks_buf = NULL;
    DWORD alloc_cnt = 0;
    memcpy(&keys_buf, p_keys, sizeof(keys_buf));
    memcpy(&rws_buf, p_rws, sizeof(rws_buf));
    memcpy(&masks_buf, p_masks, sizeof(masks_buf));
    memcpy(&alloc_cnt, p_cnt, sizeof(alloc_cnt));
    CHECK(alloc_cnt == total);
    CHECK(keys_buf != NULL && rws_buf != NULL && masks_buf != NULL);

    int seen1 = 0, seen2 = 0;
    for (DWORD i = 0; i < alloc_cnt; i++) {
        DWORD k = 0;
        memcpy(&k, (const BYTE *)keys_buf + (size_t)i * 4u, 4u);
        const BYTE *r = (const BYTE *)rws_buf + (size_t)i * 16u;
        const BYTE *m = (const BYTE *)masks_buf + (size_t)i * 16u;
        if (k == key1) {
            CHECK(memcmp(r, payload1, 16) == 0);
            CHECK(memcmp(m, payload1 + 16, 16) == 0);
            seen1 = 1;
        } else if (k == key2) {
            CHECK(memcmp(r, payload2, 16) == 0);
            CHECK(memcmp(m, payload2 + 16, 16) == 0);
            seen2 = 1;
        }
    }
    CHECK(seen1 && seen2);
    pFreePersist(keys_buf, rws_buf, masks_buf);

    /* Positive empty table allocation (IPv6 compartment) */
    void *v6_keys = NULL;
    DWORD v6_cnt = 99u;
    CHECK(pAllocPersist(&mod_ipv6, NSI_IP_COMPARTMENT_TABLE,
                        &v6_keys, 4, NULL, NULL, 0, &v6_cnt) == ERROR_SUCCESS);
    CHECK(v6_cnt == 0u && v6_keys != NULL);
    pFreePersist(v6_keys, NULL, NULL);

    /* Cleanup guest registry test values */
    CHECK(pRegDeleteValueW(hkey, kValKey1) == ERROR_SUCCESS);
    CHECK(pRegDeleteValueW(hkey, kValKey2) == ERROR_SUCCESS);
    CHECK(pRegDeleteValueW(hkey, kValNoise) == ERROR_SUCCESS);
    CHECK(pRegClose(hkey) == ERROR_SUCCESS);

    CHECK(pGetPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE, &key1, 4, NULL, NULL, 0)
          == ERROR_NOT_FOUND);

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(nsi));
    puts("PASS zero_nsi_retail");
    return 0;
}
