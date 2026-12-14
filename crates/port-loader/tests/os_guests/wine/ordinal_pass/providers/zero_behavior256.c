// Dynamic Win64 guest test for d3d12.dll!GetBehaviorValue (Wine ordinal #100).
//
// Retail x64 d3d12.dll 10.0.26100.1 (RVA 0xf8c0 -> 0xf0f4 -> 0x11768,
// PDB ?GetBehaviorValueInternal@@YAHPEBDPEA_K@Z; Wine #100 matches 10240.16384
// PDB ?GetBehaviorValue@@YAHPEBDPEA_K@Z):
//   BOOL WINAPI GetBehaviorValue(LPCSTR name, UINT64 *value);
//
// Exercises:
//   - Export resolution by name and Wine ordinal #100 on d3d12.dll
//   - Real guest HKCU and HKLM Software\Microsoft\Direct3D\Direct3D12\<subkey>
//     setup against this executable's GetModuleFileNameA path and GetFileSize
//   - MostRecentApplication skip, optional Size nonzero DWORD check, required
//     REG_SZ Name validation, cross-root best-score selection (exact > basename
//     > prefix with >= 2 backslashes), and ASCII case-insensitive path matching
//   - Case-sensitive first Key=Value parsing separated by ';' (final ';'
//     optional), decimal signed i32 C atoi sign-extended to u64, <= 99 byte
//     values only, NULL value probe, and miss leaving output untouched
//   - Process-wide lazy snapshot caching across subsequent registry mutations
//     and deletions
//   - Unaligned name/output buffers and 0x4000-stride PAGE_NOACCESS/READONLY
//     negative boundary checks
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define PAGE_STRIDE 0x4000u

typedef BOOL (WINAPI *pfn_get_behavior_value)(LPCSTR name, uint64_t *value);

typedef LSTATUS (WINAPI *pfn_reg_create_a)(
    HKEY, LPCSTR, DWORD, LPSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *pfn_reg_set_a)(
    HKEY, LPCSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *pfn_reg_del_tree_a)(HKEY, LPCSTR);
typedef LSTATUS (WINAPI *pfn_reg_close)(HKEY);

static const char k_d3d12_root[] = "Software\\Microsoft\\Direct3D\\Direct3D12";

static pfn_reg_create_a   g_reg_create_a   = NULL;
static pfn_reg_set_a      g_reg_set_a      = NULL;
static pfn_reg_del_tree_a g_reg_del_tree_a = NULL;
static pfn_reg_close      g_reg_close      = NULL;

static int reg_create_subkey(HKEY root, const char *sub, HKEY *out) {
    char full[512];
    int n = snprintf(full, sizeof(full), "%s\\%s", k_d3d12_root, sub);
    if (n <= 0 || (size_t)n >= sizeof(full)) return 0;
    *out = NULL;
    return g_reg_create_a(root, full, 0, NULL, 0, KEY_ALL_ACCESS, NULL, out, NULL) == ERROR_SUCCESS
        && *out != NULL;
}

static int reg_set_sz(HKEY h, const char *name, const char *val) {
    return g_reg_set_a(h, name, 0, REG_SZ, (const BYTE *)val, (DWORD)(strlen(val) + 1)) == ERROR_SUCCESS;
}

static int reg_set_dword(HKEY h, const char *name, DWORD val) {
    return g_reg_set_a(h, name, 0, REG_DWORD, (const BYTE *)&val, sizeof(val)) == ERROR_SUCCESS;
}

static void flip_ascii_case(const char *src, char *dst, size_t cap) {
    size_t i = 0;
    for (; src[i] != '\0' && i + 1 < cap; i++) {
        unsigned char c = (unsigned char)src[i];
        if (c >= 'a' && c <= 'z') {
            dst[i] = (char)(c - 'a' + 'A');
        } else if (c >= 'A' && c <= 'Z') {
            dst[i] = (char)(c - 'A' + 'a');
        } else {
            dst[i] = (char)c;
        }
    }
    dst[i] = '\0';
}

int main(void) {
    int rc = 1;
    uint8_t *guard_region = NULL;
    uint8_t *ro_page = NULL;
    HKEY hk = NULL;

    HMODULE advapi = LoadLibraryA("advapi32.dll");
    CHECK(advapi != NULL);
    g_reg_create_a   = (pfn_reg_create_a)(void *)GetProcAddress(advapi, "RegCreateKeyExA");
    g_reg_set_a      = (pfn_reg_set_a)(void *)GetProcAddress(advapi, "RegSetValueExA");
    g_reg_del_tree_a = (pfn_reg_del_tree_a)(void *)GetProcAddress(advapi, "RegDeleteTreeA");
    g_reg_close      = (pfn_reg_close)(void *)GetProcAddress(advapi, "RegCloseKey");
    CHECK(g_reg_create_a != NULL);
    CHECK(g_reg_set_a != NULL);
    CHECK(g_reg_del_tree_a != NULL);
    CHECK(g_reg_close != NULL);

    HMODULE d3d12 = LoadLibraryA("d3d12.dll");
    CHECK(d3d12 != NULL);
    pfn_get_behavior_value p_get_beh =
        (pfn_get_behavior_value)(void *)GetProcAddress(d3d12, "GetBehaviorValue");
    pfn_get_behavior_value p_get_beh_ord =
        (pfn_get_behavior_value)(void *)GetProcAddress(d3d12, MAKEINTRESOURCEA(100));
    CHECK(p_get_beh != NULL);
    CHECK((void *)p_get_beh == (void *)p_get_beh_ord);

    // Obtain our real executable path and low-32 file size (share mode 7, read).
    char exe_path[260];
    memset(exe_path, 0, sizeof(exe_path));
    DWORD exe_len = GetModuleFileNameA(NULL, exe_path, (DWORD)sizeof(exe_path));
    CHECK(exe_len > 0 && exe_len < sizeof(exe_path));

    HANDLE hfile = CreateFileA(
        exe_path, GENERIC_READ, 7, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hfile != INVALID_HANDLE_VALUE);
    DWORD exe_size = GetFileSize(hfile, NULL);
    CloseHandle(hfile);
    CHECK(exe_size != INVALID_FILE_SIZE && exe_size != 0);

    // Extract basename and directory prefix (>= 2 backslashes if present).
    const char *last_bs = strrchr(exe_path, '\\');
    CHECK(last_bs != NULL && last_bs[1] != '\0');
    const char *basename = last_bs + 1;

    char exe_flipped[260];
    flip_ascii_case(exe_path, exe_flipped, sizeof(exe_flipped));
    char base_flipped[260];
    flip_ascii_case(basename, base_flipped, sizeof(base_flipped));

    char prefix[260];
    size_t prefix_len = (size_t)(last_bs - exe_path) + 1;
    CHECK(prefix_len < sizeof(prefix));
    memcpy(prefix, exe_path, prefix_len);
    prefix[prefix_len] = '\0';

    // Clean any pre-existing Direct3D12 subkeys before setting up our test tree.
    g_reg_del_tree_a(HKEY_CURRENT_USER, k_d3d12_root);
    g_reg_del_tree_a(HKEY_LOCAL_MACHINE, k_d3d12_root);

    // 1. HKCU\MostRecentApplication: exact path + matching size, must be skipped.
    if (!reg_create_subkey(HKEY_CURRENT_USER, "MostRecentApplication", &hk)) { rc = __LINE__; goto cleanup; }
    if (!reg_set_sz(hk, "Name", exe_path) ||
        !reg_set_dword(hk, "Size", exe_size) ||
        !reg_set_sz(hk, "D3DBehaviors", "Winner=999")) { rc = __LINE__; goto cleanup; }
    g_reg_close(hk); hk = NULL;

    // 2. HKCU exact path with mismatched nonzero Size: must be skipped.
    if (!reg_create_subkey(HKEY_CURRENT_USER, "01_wrong_size", &hk)) { rc = __LINE__; goto cleanup; }
    if (!reg_set_sz(hk, "Name", exe_path) ||
        !reg_set_dword(hk, "Size", exe_size + 1u) ||
        !reg_set_sz(hk, "D3DBehaviors", "Winner=888")) { rc = __LINE__; goto cleanup; }
    g_reg_close(hk); hk = NULL;

    // 3. HKCU wrong Name type (REG_DWORD instead of REG_SZ): must be skipped.
    if (!reg_create_subkey(HKEY_CURRENT_USER, "02_bad_name_type", &hk)) { rc = __LINE__; goto cleanup; }
    if (!reg_set_dword(hk, "Name", 12345u) ||
        !reg_set_sz(hk, "D3DBehaviors", "Winner=777")) { rc = __LINE__; goto cleanup; }
    g_reg_close(hk); hk = NULL;

    // 4. HKCU basename match (Size=0 optional wildcard): valid, but must lose to HKLM exact.
    if (!reg_create_subkey(HKEY_CURRENT_USER, "03_hkcu_basename", &hk)) { rc = __LINE__; goto cleanup; }
    if (!reg_set_sz(hk, "Name", base_flipped) ||
        !reg_set_dword(hk, "Size", 0u) ||
        !reg_set_sz(hk, "D3DBehaviors", "Winner=200")) { rc = __LINE__; goto cleanup; }
    g_reg_close(hk); hk = NULL;

    // 5. HKCU prefix match: valid if >=2 backslashes, loses to basename and exact.
    if (!reg_create_subkey(HKEY_CURRENT_USER, "04_hkcu_prefix", &hk)) { rc = __LINE__; goto cleanup; }
    if (!reg_set_sz(hk, "Name", prefix) ||
        !reg_set_sz(hk, "D3DBehaviors", "Winner=100")) { rc = __LINE__; goto cleanup; }
    g_reg_close(hk); hk = NULL;

    // 6. HKLM first exact path (flipped ASCII case, exact nonzero Size): MUST WIN across roots!
    char v99[100];
    memset(v99, '0', 98);
    v99[98] = '7';
    v99[99] = '\0';

    char v100[101];
    memset(v100, '0', 99);
    v100[99] = '8';
    v100[100] = '\0';

    char behaviors[1024];
    int blen = snprintf(
        behaviors,
        sizeof(behaviors),
        "Winner=42;Winner=99;Neg=-1;MinI32=-2147483648;MaxI32=2147483647;"
        "Plus=+77;Space= \t -12xyz;Zero=0;NonNum=abc;Empty=;"
        "CaseKey=5;casekey=6;Len99=%s;Len100=%s;DupLong=%s;DupLong=3;NoEq;TailNoSemi=1234",
        v99, v100, v100);
    if (blen <= 0 || (size_t)blen >= sizeof(behaviors)) { rc = __LINE__; goto cleanup; }

    if (!reg_create_subkey(HKEY_LOCAL_MACHINE, "05_hklm_exact_first", &hk)) { rc = __LINE__; goto cleanup; }
    if (!reg_set_sz(hk, "Name", exe_flipped) ||
        !reg_set_dword(hk, "Size", exe_size) ||
        !reg_set_sz(hk, "D3DBehaviors", behaviors)) { rc = __LINE__; goto cleanup; }
    g_reg_close(hk); hk = NULL;

    // 7. HKLM second exact path: must lose to first exact path (05_hklm_exact_first).
    if (!reg_create_subkey(HKEY_LOCAL_MACHINE, "06_hklm_exact_second", &hk)) { rc = __LINE__; goto cleanup; }
    if (!reg_set_sz(hk, "Name", exe_path) ||
        !reg_set_sz(hk, "D3DBehaviors", "Winner=555")) { rc = __LINE__; goto cleanup; }
    g_reg_close(hk); hk = NULL;

    // First valid call snapshots D3DBehaviors from the winning subkey.
    uint64_t val = 0xDEADBEEFCAFEBABEULL;
    if (!p_get_beh("Winner", &val) || val != 42ULL) { rc = __LINE__; goto cleanup; }

    // Verify signed i32 atoi + sign extension to u64, case sensitivity, lengths, optional ';'.
    if (!p_get_beh("Neg", &val) || val != 0xFFFFFFFFFFFFFFFFULL) { rc = __LINE__; goto cleanup; }
    if (!p_get_beh("MinI32", &val) || val != 0xFFFFFFFF80000000ULL) { rc = __LINE__; goto cleanup; }
    if (!p_get_beh("MaxI32", &val) || val != 0x000000007FFFFFFFULL) { rc = __LINE__; goto cleanup; }
    if (!p_get_beh("Plus", &val) || val != 77ULL) { rc = __LINE__; goto cleanup; }
    if (!p_get_beh("Space", &val) || val != (uint64_t)(int64_t)-12) { rc = __LINE__; goto cleanup; }
    if (!p_get_beh("Zero", &val) || val != 0ULL) { rc = __LINE__; goto cleanup; }
    if (!p_get_beh("NonNum", &val) || val != 0ULL) { rc = __LINE__; goto cleanup; }
    if (!p_get_beh("Empty", &val) || val != 0ULL) { rc = __LINE__; goto cleanup; }
    if (!p_get_beh("CaseKey", &val) || val != 5ULL) { rc = __LINE__; goto cleanup; }
    if (!p_get_beh("casekey", &val) || val != 6ULL) { rc = __LINE__; goto cleanup; }
    if (!p_get_beh("Len99", &val) || val != 7ULL) { rc = __LINE__; goto cleanup; }
    if (!p_get_beh("TailNoSemi", &val) || val != 1234ULL) { rc = __LINE__; goto cleanup; }

    // NULL value pointer is a valid probe.
    if (!p_get_beh("Winner", NULL)) { rc = __LINE__; goto cleanup; }
    if (p_get_beh("NoSuchBehavior", NULL)) { rc = __LINE__; goto cleanup; }
    if (p_get_beh("Len100", NULL)) { rc = __LINE__; goto cleanup; }

    // Misses and >99-byte values return FALSE and leave output untouched.
    const uint64_t sentinel = 0xA1B2C3D4E5F60718ULL;
    val = sentinel;
    if (p_get_beh("CASEKEY", &val) || val != sentinel) { rc = __LINE__; goto cleanup; }
    if (p_get_beh("NoSuchBehavior", &val) || val != sentinel) { rc = __LINE__; goto cleanup; }
    if (p_get_beh("Len100", &val) || val != sentinel) { rc = __LINE__; goto cleanup; }
    if (p_get_beh("DupLong", &val) || val != sentinel) { rc = __LINE__; goto cleanup; }
    if (p_get_beh("NoEq", &val) || val != sentinel) { rc = __LINE__; goto cleanup; }

    // Mutate and delete the registry tree: cached snapshot must remain unchanged.
    if (!reg_create_subkey(HKEY_LOCAL_MACHINE, "05_hklm_exact_first", &hk)) { rc = __LINE__; goto cleanup; }
    if (!reg_set_sz(hk, "D3DBehaviors", "Winner=7777;AfterCache=1")) { rc = __LINE__; goto cleanup; }
    g_reg_close(hk); hk = NULL;
    g_reg_del_tree_a(HKEY_CURRENT_USER, k_d3d12_root);
    g_reg_del_tree_a(HKEY_LOCAL_MACHINE, k_d3d12_root);

    val = sentinel;
    if (!p_get_beh("Winner", &val) || val != 42ULL) { rc = __LINE__; goto cleanup; }
    val = sentinel;
    if (p_get_beh("AfterCache", &val) || val != sentinel) { rc = __LINE__; goto cleanup; }

    // Checked unaligned memory and 0x4000 PAGE_NOACCESS / PAGE_READONLY negatives.
    guard_region = (uint8_t *)VirtualAlloc(
        NULL, 2 * PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    if (!guard_region) { rc = __LINE__; goto cleanup; }
    uint8_t *guard = guard_region + PAGE_STRIDE;
    DWORD old_prot = 0;
    if (!VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot)) { rc = __LINE__; goto cleanup; }

    ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    if (!ro_page) { rc = __LINE__; goto cleanup; }
    if (!VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot)) { rc = __LINE__; goto cleanup; }

    // Unaligned name flush before guard ("Winner\0", 7 bytes at guard - 7).
    uint8_t *name_flush = guard - 7;
    memcpy(name_flush, "Winner\0", 7);
    // Unaligned output (odd address, 8 bytes at guard - 17..guard - 9).
    uint8_t *out_unaligned = guard - 17;
    memset(out_unaligned, 0xCC, 8);
    if (!p_get_beh((LPCSTR)name_flush, (uint64_t *)out_unaligned)) { rc = __LINE__; goto cleanup; }
    uint64_t unaligned_val = 0;
    memcpy(&unaligned_val, out_unaligned, sizeof(unaligned_val));
    if (unaligned_val != 42ULL) { rc = __LINE__; goto cleanup; }

    // Output flush against guard (guard - 8..guard).
    uint8_t *out_flush = guard - 8;
    memset(out_flush, 0xDD, 8);
    if (!p_get_beh("TailNoSemi", (uint64_t *)out_flush)) { rc = __LINE__; goto cleanup; }
    memcpy(&unaligned_val, out_flush, sizeof(unaligned_val));
    if (unaligned_val != 1234ULL) { rc = __LINE__; goto cleanup; }

    // Unterminated name touching PAGE_NOACCESS -> FALSE, output untouched.
    uint8_t *name_unterm = guard - 6;
    memcpy(name_unterm, "Winner", 6);
    val = sentinel;
    if (p_get_beh((LPCSTR)name_unterm, &val) || val != sentinel) { rc = __LINE__; goto cleanup; }

    // NULL / empty / inaccessible name -> FALSE, output untouched.
    if (p_get_beh(NULL, &val) || val != sentinel) { rc = __LINE__; goto cleanup; }
    if (p_get_beh("", &val) || val != sentinel) { rc = __LINE__; goto cleanup; }
    if (p_get_beh((LPCSTR)guard, &val) || val != sentinel) { rc = __LINE__; goto cleanup; }

    // Inaccessible / guard-straddling / read-only output -> FALSE.
    if (p_get_beh("Winner", (uint64_t *)guard)) { rc = __LINE__; goto cleanup; }
    if (p_get_beh("Winner", (uint64_t *)(guard - 4))) { rc = __LINE__; goto cleanup; }
    if (p_get_beh("Winner", (uint64_t *)ro_page)) { rc = __LINE__; goto cleanup; }

    rc = 0;

cleanup:
    if (hk) g_reg_close(hk);
    g_reg_del_tree_a(HKEY_CURRENT_USER, k_d3d12_root);
    g_reg_del_tree_a(HKEY_LOCAL_MACHINE, k_d3d12_root);
    if (guard_region) VirtualFree(guard_region, 0, MEM_RELEASE);
    if (ro_page) VirtualFree(ro_page, 0, MEM_RELEASE);

    if (rc != 0) {
        fprintf(stderr, "FAIL: zero_behavior256 failed on line %d\n", rc);
        return 1;
    }
    printf("PASS zero_behavior256\n");
    return 0;
}
