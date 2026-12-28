// Dynamic Win64 guest test for verified mscoree.dll startup, path, policy-shim,
// and read-only vtable-target exports:
//   GetCORRootDirectory, GetStartupFlags, GetHostConfigurationFile,
//   CorBindToRuntimeByPath, CorBindToRuntimeByPathEx, CorDllMainWorker,
//   LoadLibraryWithPolicyShim, GetTargetForVTableEntry.
#undef _WIN32_WINNT
#include "check.h"

#define FRAMEWORK L"C:\\Windows\\Microsoft.NET\\Framework64"
#define FIXTURE_NAME L"clr54_policy_fixture"
#define FIXTURE_PATH FRAMEWORK L"\\v4.0.30319\\" FIXTURE_NAME L".dll"

#define HR_INSUFFICIENT_BUFFER ((HRESULT)0x8007007AL)
#define HR_HANDLE              ((HRESULT)0x80070006L)
#define HR_HOST_INVALIDOP      ((HRESULT)0x80131022L)
#define HR_SHIM_RUNTIME        ((HRESULT)0x80131700L)

typedef HRESULT (WINAPI *host_cb_fn)(void);
typedef HRESULT (WINAPI *lock_clr_fn)(host_cb_fn, host_cb_fn *, host_cb_fn *);
typedef HRESULT (WINAPI *clr_create_fn)(const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *get_cor_root_fn)(LPWSTR, DWORD, DWORD *);
typedef DWORD   (WINAPI *get_startup_flags_fn)(void);
typedef HRESULT (WINAPI *get_host_cfg_fn)(LPWSTR, SIZE_T *);
typedef HRESULT (WINAPI *bind_by_path_fn)(LPCWSTR, BOOL *);
typedef HRESULT (WINAPI *bind_by_path_ex_fn)(LPCWSTR, BOOL *, DWORD);
typedef BOOL    (WINAPI *cor_dll_main_worker_fn)(HINSTANCE, DWORD, LPVOID);
typedef HRESULT (WINAPI *load_policy_shim_fn)(LPCWSTR, LPCWSTR, BOOL, HMODULE *);
typedef void *  (WINAPI *get_vtable_target_fn)(HINSTANCE, void **);

typedef HRESULT (WINAPI *mh_get_runtime_fn)(void *, LPCWSTR, const GUID *, void **);
typedef HRESULT (WINAPI *ri_set_flags_fn)(void *, DWORD, LPCWSTR);
typedef ULONG   (WINAPI *com_release_fn)(void *);

static const GUID kCLSID_CLRMetaHost =
    {0x9280188d, 0x0e8e, 0x4867, {0xb3, 0x0c, 0x7f, 0xa8, 0x38, 0x84, 0xe8, 0xde}};
static const GUID kIID_ICLRMetaHost =
    {0xd332db9e, 0xb9b3, 0x4125, {0x82, 0x07, 0xa1, 0x48, 0x84, 0xf5, 0x32, 0x16}};
static const GUID kIID_ICLRRuntimeInfo =
    {0xbd39d1d2, 0xba2f, 0x486a, {0x89, 0xb0, 0xb4, 0xb0, 0xcb, 0x46, 0x68, 0x91}};

static host_cb_fn g_begin_setup = NULL;
static host_cb_fn g_end_setup = NULL;
static unsigned g_setup_calls = 0;

static HRESULT WINAPI guest_lock_setup(void) {
    ++g_setup_calls;
    if (!g_begin_setup || !g_end_setup) return E_FAIL;
    if (g_begin_setup() != S_OK) return E_FAIL;
    return g_end_setup();
}

// Create a read-only data-only PE32+ DLL (zero executable code, no entry point)
// in the guest's isolated Framework64\v4.0.30319 directory.
static int create_policy_fixture(void) {
    static const WCHAR *dirs[] = {
        L"C:\\Windows",
        L"C:\\Windows\\Microsoft.NET",
        FRAMEWORK,
        FRAMEWORK L"\\v4.0.30319",
    };
    for (unsigned i = 0; i < sizeof(dirs) / sizeof(dirs[0]); ++i) {
        CHECK(CreateDirectoryW(dirs[i], NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    }

    BYTE image[1024];
    memset(image, 0, sizeof(image));
    IMAGE_DOS_HEADER *dos = (IMAGE_DOS_HEADER *)(void *)image;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 0x80;

    IMAGE_NT_HEADERS64 *nt = (IMAGE_NT_HEADERS64 *)(void *)(image + 0x80);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);
    nt->FileHeader.Characteristics =
        IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_LARGE_ADDRESS_AWARE;
    nt->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt->OptionalHeader.ImageBase = 0x180000000ULL;
    nt->OptionalHeader.FileAlignment = 512;
    nt->OptionalHeader.SectionAlignment = 4096;
    nt->OptionalHeader.SizeOfHeaders = 512;
    nt->OptionalHeader.SizeOfImage = 8192;
    nt->OptionalHeader.SizeOfInitializedData = 512;
    nt->OptionalHeader.Subsystem = IMAGE_SUBSYSTEM_WINDOWS_CUI;
    nt->OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;

    IMAGE_SECTION_HEADER *sec = IMAGE_FIRST_SECTION(nt);
    memcpy(sec->Name, ".rdata", 6);
    sec->VirtualAddress = 4096;
    sec->PointerToRawData = 512;
    sec->Misc.VirtualSize = 512;
    sec->SizeOfRawData = 512;
    sec->Characteristics = IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ;
    memcpy(image + 512, "CLR54-OK", 8);

    HANDLE f = CreateFileW(
        FIXTURE_PATH, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    BOOL ok = WriteFile(f, image, sizeof(image), &written, NULL);
    CHECK(CloseHandle(f));
    CHECK(ok && written == sizeof(image));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE shim = LoadLibraryW(L"mscoree.dll");
    CHECK(shim != NULL && is_port_builtin(shim));

    lock_clr_fn pLockClrVersion =
        (lock_clr_fn)(void *)GetProcAddress(shim, "LockClrVersion");
    clr_create_fn pCLRCreateInstance =
        (clr_create_fn)(void *)GetProcAddress(shim, "CLRCreateInstance");
    get_cor_root_fn pGetCORRootDirectory =
        (get_cor_root_fn)(void *)GetProcAddress(shim, "GetCORRootDirectory");
    get_startup_flags_fn pGetStartupFlags =
        (get_startup_flags_fn)(void *)GetProcAddress(shim, "GetStartupFlags");
    get_host_cfg_fn pGetHostConfigurationFile =
        (get_host_cfg_fn)(void *)GetProcAddress(shim, "GetHostConfigurationFile");
    bind_by_path_fn pCorBindToRuntimeByPath =
        (bind_by_path_fn)(void *)GetProcAddress(shim, "CorBindToRuntimeByPath");
    bind_by_path_ex_fn pCorBindToRuntimeByPathEx =
        (bind_by_path_ex_fn)(void *)GetProcAddress(shim, "CorBindToRuntimeByPathEx");
    cor_dll_main_worker_fn pCorDllMainWorker =
        (cor_dll_main_worker_fn)(void *)GetProcAddress(shim, "CorDllMainWorker");
    load_policy_shim_fn pLoadLibraryWithPolicyShim =
        (load_policy_shim_fn)(void *)GetProcAddress(shim, "LoadLibraryWithPolicyShim");
    get_vtable_target_fn pGetTargetForVTableEntry =
        (get_vtable_target_fn)(void *)GetProcAddress(shim, "GetTargetForVTableEntry");

    CHECK(pLockClrVersion && pCLRCreateInstance);
    CHECK(pGetCORRootDirectory && pGetStartupFlags && pGetHostConfigurationFile);
    CHECK(pCorBindToRuntimeByPath && pCorBindToRuntimeByPathEx && pCorDllMainWorker);
    CHECK(pLoadLibraryWithPolicyShim && pGetTargetForVTableEntry);

    // -----------------------------------------------------------------------
    // 1. GetCORRootDirectory (sizing, unaligned buffers, overlap, exact path)
    // -----------------------------------------------------------------------
    CHECK(pGetCORRootDirectory(NULL, 0, NULL) == E_POINTER);
    BYTE root_raw[96];
    memset(root_raw, 0x5a, sizeof(root_raw));
    DWORD *u_root_len = (DWORD *)(void *)(root_raw + 1);
    LPWSTR u_root_buf = (LPWSTR)(void *)(root_raw + 7);

    CHECK(pGetCORRootDirectory(NULL, 0, u_root_len) == HR_INSUFFICIENT_BUFFER);
    DWORD root_need = 0;
    memcpy(&root_need, u_root_len, sizeof(root_need));
    CHECK(root_need == 25);
    CHECK(root_raw[0] == 0x5a && root_raw[5] == 0x5a);

    CHECK(pGetCORRootDirectory(u_root_buf, root_need - 1, u_root_len) == HR_INSUFFICIENT_BUFFER);
    CHECK(root_raw[7] == 0x5a && root_raw[8] == 0x5a);

    CHECK(pGetCORRootDirectory((LPWSTR)(void *)(root_raw + 1), root_need, u_root_len) == E_INVALIDARG);

    CHECK(pGetCORRootDirectory(u_root_buf, root_need, u_root_len) == S_OK);
    WCHAR root_out[32];
    memset(root_out, 0, sizeof(root_out));
    memcpy(root_out, u_root_buf, (size_t)root_need * sizeof(WCHAR));
    CHECK(wcscmp(root_out, L"C:\\Windows\\Microsoft.NET") == 0);
    CHECK(root_raw[0] == 0x5a && root_raw[5] == 0x5a && root_raw[6] == 0x5a &&
          root_raw[7 + root_need * sizeof(WCHAR)] == 0x5a);

    // -----------------------------------------------------------------------
    // 2. CorDllMainWorker before runtime bind
    // -----------------------------------------------------------------------
    CHECK(pCorDllMainWorker(NULL, 4, NULL) == FALSE);
    CHECK(pCorDllMainWorker(NULL, DLL_PROCESS_DETACH, NULL) == FALSE);

    // -----------------------------------------------------------------------
    // 3. CorBindToRuntimeByPath[Ex] + LockClrVersion callback + GetStartupFlags
    // -----------------------------------------------------------------------
    BYTE bind_raw[8];
    memset(bind_raw, 0x33, sizeof(bind_raw));
    BOOL *u_bound = (BOOL *)(void *)(bind_raw + 1);
    BOOL one = TRUE;
    memcpy(u_bound, &one, sizeof(one));

    CHECK(pCorBindToRuntimeByPath(L"missing_separator", u_bound) == E_INVALIDARG);
    BOOL bound_val = TRUE;
    memcpy(&bound_val, u_bound, sizeof(bound_val));
    CHECK(bound_val == FALSE);

    CHECK(pCorBindToRuntimeByPath(
              L"C:\\Windows\\Microsoft.NET\\Framework64\\v1.1.4322\\mscorwks.dll", u_bound) ==
          HR_HOST_INVALIDOP);
    CHECK(pCorBindToRuntimeByPathEx(
              L"C:\\Windows\\Microsoft.NET\\Framework64\\v2.0.50727\\mscorwks.dll", u_bound, 0x3) ==
          HR_SHIM_RUNTIME);

    CHECK(pLockClrVersion(guest_lock_setup, &g_begin_setup, &g_end_setup) == S_OK);
    CHECK(g_setup_calls == 0);

    CHECK(pCorBindToRuntimeByPathEx(
              FRAMEWORK L"\\v4.0.30319\\clr.dll", u_bound, 0x00000005u) == S_OK);
    memcpy(&bound_val, u_bound, sizeof(bound_val));
    CHECK(bound_val == TRUE && g_setup_calls == 1);
    CHECK(bind_raw[0] == 0x33 && bind_raw[5] == 0x33);
    CHECK(pGetStartupFlags() == 0x00000005u);

    // Second bind is idempotent: S_OK, *pBindSuccess == FALSE, flags and callback count preserved.
    CHECK(pCorBindToRuntimeByPath(FRAMEWORK L"\\v4.0.30319\\mscorwks.dll", u_bound) == S_OK);
    memcpy(&bound_val, u_bound, sizeof(bound_val));
    CHECK(bound_val == FALSE && g_setup_calls == 1);
    CHECK(pGetStartupFlags() == 0x00000005u);

    // -----------------------------------------------------------------------
    // 4. CorDllMainWorker after runtime bind
    // -----------------------------------------------------------------------
    HMODULE self_mod = GetModuleHandleW(NULL);
    CHECK(pCorDllMainWorker(self_mod, DLL_PROCESS_ATTACH, NULL) == TRUE);
    CHECK(pCorDllMainWorker(self_mod, DLL_THREAD_ATTACH, NULL) == TRUE);
    CHECK(pCorDllMainWorker(self_mod, DLL_THREAD_DETACH, NULL) == TRUE);
    CHECK(pCorDllMainWorker(self_mod, DLL_PROCESS_DETACH, NULL) == TRUE);

    // -----------------------------------------------------------------------
    // 5. GetHostConfigurationFile + GetStartupFlags via ICLRRuntimeInfo
    // -----------------------------------------------------------------------
    CHECK(pGetHostConfigurationFile(NULL, NULL) == E_POINTER);
    SIZE_T unset_len = 99;
    CHECK(pGetHostConfigurationFile(NULL, &unset_len) == S_OK && unset_len == 99);

    void *metahost = NULL;
    CHECK(pCLRCreateInstance(&kCLSID_CLRMetaHost, &kIID_ICLRMetaHost, &metahost) == S_OK &&
          metahost != NULL);
    void **mh_vt = *(void ***)metahost;
    void *rt_info = NULL;
    CHECK(((mh_get_runtime_fn)mh_vt[3])(metahost, L"v4.0.30319", &kIID_ICLRRuntimeInfo, &rt_info) ==
              S_OK &&
          rt_info != NULL);
    void **ri_vt = *(void ***)rt_info;

    const WCHAR *expected_cfg = L"C:\\Apps\\clr54.exe.config";
    CHECK(((ri_set_flags_fn)ri_vt[11])(rt_info, 0x00000013u, expected_cfg) == S_OK);
    CHECK(pGetStartupFlags() == 0x00000013u);

    BYTE cfg_raw[112];
    memset(cfg_raw, 0x77, sizeof(cfg_raw));
    SIZE_T *u_cfg_len = (SIZE_T *)(void *)(cfg_raw + 1);
    LPWSTR u_cfg_buf = (LPWSTR)(void *)(cfg_raw + 11);
    SIZE_T zero_sz = 0;
    memcpy(u_cfg_len, &zero_sz, sizeof(zero_sz));

    CHECK(pGetHostConfigurationFile(NULL, u_cfg_len) == HR_INSUFFICIENT_BUFFER);
    SIZE_T cfg_need = 0;
    memcpy(&cfg_need, u_cfg_len, sizeof(cfg_need));
    CHECK(cfg_need == wcslen(expected_cfg) + 1);
    CHECK(cfg_raw[0] == 0x77 && cfg_raw[9] == 0x77);

    CHECK(pGetHostConfigurationFile(NULL, u_cfg_len) == E_POINTER);
    CHECK(pGetHostConfigurationFile((LPWSTR)(void *)(cfg_raw + 1), u_cfg_len) == E_INVALIDARG);

    SIZE_T cfg_cap = cfg_need + 4;
    memcpy(u_cfg_len, &cfg_cap, sizeof(cfg_cap));
    CHECK(pGetHostConfigurationFile(u_cfg_buf, u_cfg_len) == S_OK);
    SIZE_T cfg_written = 0;
    memcpy(&cfg_written, u_cfg_len, sizeof(cfg_written));
    CHECK(cfg_written == cfg_need);

    WCHAR cfg_out[64];
    memset(cfg_out, 0, sizeof(cfg_out));
    memcpy(cfg_out, u_cfg_buf, cfg_need * sizeof(WCHAR));
    CHECK(wcscmp(cfg_out, expected_cfg) == 0);
    CHECK(cfg_raw[0] == 0x77 && cfg_raw[9] == 0x77 && cfg_raw[10] == 0x77 &&
          cfg_raw[11 + cfg_need * sizeof(WCHAR)] == 0x77);

    ((com_release_fn)ri_vt[2])(rt_info);
    ((com_release_fn)mh_vt[2])(metahost);

    // -----------------------------------------------------------------------
    // 6. GetTargetForVTableEntry (read-only unaligned slot query)
    // -----------------------------------------------------------------------
    CHECK(pGetTargetForVTableEntry(NULL, NULL) == NULL);
    BYTE slot_raw[12];
    memset(slot_raw, 0x99, sizeof(slot_raw));
    void *sentinel = (void *)(uintptr_t)0x0000000180004321ULL;
    memcpy(slot_raw + 3, &sentinel, sizeof(sentinel));
    void **u_slot = (void **)(void *)(slot_raw + 3);
    CHECK(pGetTargetForVTableEntry(shim, u_slot) == sentinel);
    CHECK(slot_raw[0] == 0x99 && slot_raw[2] == 0x99 && slot_raw[11] == 0x99);

    // -----------------------------------------------------------------------
    // 7. LoadLibraryWithPolicyShim (safe mode vs policy roll-forward)
    // -----------------------------------------------------------------------
    CHECK(create_policy_fixture() == 0);

    BYTE mod_raw[10];
    memset(mod_raw, 0xc3, sizeof(mod_raw));
    HMODULE *u_mod = (HMODULE *)(void *)(mod_raw + 1);
    HMODULE keep = (HMODULE)(uintptr_t)0x1234;
    memcpy(u_mod, &keep, sizeof(keep));

    CHECK(pLoadLibraryWithPolicyShim(NULL, NULL, FALSE, u_mod) == E_POINTER);
    HMODULE cur = NULL;
    memcpy(&cur, u_mod, sizeof(cur));
    CHECK(cur == keep);
    CHECK(pLoadLibraryWithPolicyShim(FIXTURE_NAME, NULL, FALSE, NULL) == E_POINTER);

    CHECK(pLoadLibraryWithPolicyShim(L"kernel32.dll", NULL, FALSE, u_mod) == HR_HANDLE);
    memcpy(&cur, u_mod, sizeof(cur));
    CHECK(cur == NULL);

    CHECK(pLoadLibraryWithPolicyShim(L"..\\v4.0.30319\\" FIXTURE_NAME, NULL, FALSE, u_mod) ==
          HR_HANDLE);
    // Safe mode disables policy roll-forward from v2.0.50727 to v4.0.30319.
    CHECK(pLoadLibraryWithPolicyShim(FIXTURE_NAME, L"v2.0.50727", TRUE, u_mod) == HR_HANDLE);
    memcpy(&cur, u_mod, sizeof(cur));
    CHECK(cur == NULL);
    // Newer version cannot roll backward even with policy enabled.
    CHECK(pLoadLibraryWithPolicyShim(FIXTURE_NAME, L"v5.0.0", FALSE, u_mod) == HR_HANDLE);
    memcpy(&cur, u_mod, sizeof(cur));
    CHECK(cur == NULL);

    // Policy enabled (bSafeMode = FALSE) rolls v2.0.50727 forward to installed v4.0.30319.
    CHECK(pLoadLibraryWithPolicyShim(FIXTURE_NAME, L"v2.0.50727", FALSE, u_mod) == S_OK);
    HMODULE mod1 = NULL;
    memcpy(&mod1, u_mod, sizeof(mod1));
    CHECK(mod1 != NULL);
    CHECK(memcmp((const BYTE *)mod1 + 4096, "CLR54-OK", 8) == 0);
    CHECK(mod_raw[0] == 0xc3 && mod_raw[9] == 0xc3);

    WCHAR loaded_path[MAX_PATH];
    CHECK(GetModuleFileNameW(mod1, loaded_path, MAX_PATH) && _wcsicmp(loaded_path, FIXTURE_PATH) == 0);

    // Safe mode with exact installed version or NULL version succeeds and matches mod1.
    HMODULE mod2 = NULL, mod3 = NULL;
    CHECK(pLoadLibraryWithPolicyShim(FIXTURE_NAME L".dll", L"v4.0.30319", TRUE, &mod2) == S_OK &&
          mod2 == mod1);
    CHECK(pLoadLibraryWithPolicyShim(FIXTURE_NAME, NULL, TRUE, &mod3) == S_OK && mod3 == mod1);

    CHECK(FreeLibrary(mod3));
    CHECK(FreeLibrary(mod2));
    CHECK(FreeLibrary(mod1));
    CHECK(DeleteFileW(FIXTURE_PATH));
    CHECK(FreeLibrary(shim));

    puts("PASS zero_clr54");
    return 0;
}
