// Dynamic Win64 guest test for verified Windows XP / Server 2003 kernel32.dll
// legacy NLS exports (crates/win32-rt/src/kernel32/lang94.rs):
//   GetDefaultSortkeySize (Srv03 #332 RVA 0x7abdd; XP #324 RVA 0x7ba61)
//   GetLinguistLangSize   (Srv03 #371 RVA 0x7ac07; XP #362 RVA 0x7ba8b)
//   OpenDataFile          (Srv03 #637 RVA 0x81fc;  XP #622 RVA 0x2ad80)
//   ValidateLCType        (Srv03 #891 RVA 0x7ac31; XP #871 RVA 0x7bab5)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u
#define NLS_USER_INFO_SIZE 0x1870u

typedef LONG NTSTATUS;

#define NT_STATUS_SUCCESS               ((NTSTATUS)0x00000000L)
#define NT_STATUS_ACCESS_VIOLATION      ((NTSTATUS)0xC0000005L)
#define NT_STATUS_INVALID_PARAMETER     ((NTSTATUS)0xC000000DL)
#define NT_STATUS_OBJECT_NAME_INVALID   ((NTSTATUS)0xC0000033L)
#define NT_STATUS_OBJECT_NAME_NOT_FOUND ((NTSTATUS)0xC0000034L)

typedef ULONG    (WINAPI *GetDefaultSortkeySizeFn)(LARGE_INTEGER *);
typedef ULONG    (WINAPI *GetLinguistLangSizeFn)(LARGE_INTEGER *);
typedef NTSTATUS (WINAPI *OpenDataFileFn)(HANDLE *, LPCWSTR);
typedef BOOL     (WINAPI *ValidateLCTypeFn)(void *, DWORD, LPCWSTR *, LPWSTR *);
typedef NTSTATUS (WINAPI *NtGetNlsSectionPtrFn)(ULONG, ULONG, void *, void **, SIZE_T *);
typedef NTSTATUS (WINAPI *NtUnmapViewOfSectionFn)(HANDLE, void *);

static int64_t rd_i64(const unsigned char *p) {
    int64_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_i64(unsigned char *p, int64_t v) {
    memcpy(p, &v, sizeof(v));
}

static uintptr_t rd_ptr(const unsigned char *p) {
    uintptr_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_ptr(unsigned char *p, uintptr_t v) {
    memcpy(p, &v, sizeof(v));
}

static int write_exact_file(const WCHAR *path, const void *data, DWORD len) {
    HANDLE h = CreateFileW(
        path,
        GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL,
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        NULL);
    if (h == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD written = 0;
    BOOL ok = WriteFile(h, data, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok ? 1 : 0;
}

typedef struct {
    DWORD lc_type;
    const WCHAR *reg_name;
    size_t offset;
} LcTypeCase;

static const LcTypeCase kLcTypeCases[27] = {
    { 0x000cu, L"sList",            0x01e0u },
    { 0x000du, L"iMeasure",         0x0280u },
    { 0x000eu, L"sDecimal",         0x03c0u },
    { 0x000fu, L"sThousand",        0x0460u },
    { 0x0010u, L"sGrouping",        0x0500u },
    { 0x0011u, L"iDigits",          0x05a0u },
    { 0x0012u, L"iLZero",           0x0640u },
    { 0x0013u, L"sNativeDigits",    0x0780u },
    { 0x0014u, L"sCurrency",        0x08c0u },
    { 0x0016u, L"sMonDecimalSep",   0x0960u },
    { 0x0017u, L"sMonThousandSep",  0x0a00u },
    { 0x0018u, L"sMonGrouping",     0x0aa0u },
    { 0x0019u, L"iCurrDigits",      0x0b40u },
    { 0x001bu, L"iCurrency",        0x0be0u },
    { 0x001cu, L"iNegCurr",         0x0c80u },
    { 0x0020u, L"sLongDate",        0x1540u },
    { 0x0028u, L"s1159",            0x1180u },
    { 0x0029u, L"s2359",            0x1220u },
    { 0x0050u, L"sPositiveSign",    0x0d20u },
    { 0x0051u, L"sNegativeSign",    0x0dc0u },
    { 0x1006u, L"sYearMonth",       0x14a0u },
    { 0x1009u, L"iCalendarType",    0x15e0u },
    { 0x100au, L"iPaperSize",       0x0320u },
    { 0x100cu, L"iFirstDayOfWeek",  0x1680u },
    { 0x100du, L"iFirstWeekOfYear", 0x1720u },
    { 0x1010u, L"iNegNumber",       0x06e0u },
    { 0x1014u, L"NumShape",         0x0820u },
};

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE nt  = GetModuleHandleW(L"ntdll.dll");
    CHECK(k32 != NULL && nt != NULL && is_port_builtin(k32));

    BIND(k32, GetDefaultSortkeySize, GetDefaultSortkeySizeFn);
    BIND(k32, GetLinguistLangSize,   GetLinguistLangSizeFn);
    BIND(k32, OpenDataFile,          OpenDataFileFn);
    BIND(k32, ValidateLCType,        ValidateLCTypeFn);
    BIND(nt,  NtGetNlsSectionPtr,    NtGetNlsSectionPtrFn);
    BIND(nt,  NtUnmapViewOfSection,  NtUnmapViewOfSectionFn);

    WCHAR sys_dir[MAX_PATH];
    DWORD sys_len = GetSystemDirectoryW(sys_dir, MAX_PATH);
    CHECK(sys_len > 0 && sys_len < MAX_PATH - 64);
    CreateDirectoryW(L"C:\\Windows", NULL);
    CreateDirectoryW(sys_dir, NULL);
    CreateDirectoryW(L"C:\\Windows\\Globalization", NULL);
    CreateDirectoryW(L"C:\\Windows\\Globalization\\Sorting", NULL);

    unsigned char *pages = (unsigned char *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    unsigned char *guard_page = pages + PAGE_STRIDE;
    DWORD old_prot = 0;

    /* =========================================================================
       1. GetLinguistLangSize: matches NtGetNlsSectionPtr(10, 0) + override
       ========================================================================= */
    void *case_view = NULL;
    SIZE_T case_len = 0;
    CHECK(pNtGetNlsSectionPtr(10u, 0u, NULL, &case_view, &case_len) == NT_STATUS_SUCCESS);
    CHECK(case_view != NULL && case_len > 0 && (case_len % 4096u) == 0u);
    CHECK(pNtUnmapViewOfSection(GetCurrentProcess(), case_view) == NT_STATUS_SUCCESS);

    unsigned char sz_guard[10];
    memset(sz_guard, 0xA5, sizeof(sz_guard));
    LARGE_INTEGER *odd_sz = (LARGE_INTEGER *)(void *)(sz_guard + 1);
    wr_i64(sz_guard + 1, 0x1122334455667788LL);

    SetLastError(0x94001001u);
    CHECK(pGetLinguistLangSize(odd_sz) == ERROR_SUCCESS);
    CHECK(GetLastError() == 0x94001001u);
    CHECK(sz_guard[0] == 0xA5 && sz_guard[9] == 0xA5);
    CHECK(rd_i64(sz_guard + 1) == (int64_t)case_len);

    /* Custom C:\Windows\System32\l_intl.nls dynamically updates the view size. */
    WCHAR lintl_path[MAX_PATH];
    swprintf(lintl_path, MAX_PATH, L"%ls\\l_intl.nls", sys_dir);
    unsigned char dummy_9k[9000];
    memset(dummy_9k, 0x11, sizeof(dummy_9k));
    CHECK(write_exact_file(lintl_path, dummy_9k, (DWORD)sizeof(dummy_9k)));
    CHECK(pGetLinguistLangSize(odd_sz) == ERROR_SUCCESS);
    CHECK(rd_i64(sz_guard + 1) == 12288LL);
    CHECK(DeleteFileW(lintl_path));
    CHECK(pGetLinguistLangSize(odd_sz) == ERROR_SUCCESS);
    CHECK(rd_i64(sz_guard + 1) == (int64_t)case_len);

    CHECK(pGetLinguistLangSize(NULL) == ERROR_INVALID_PARAMETER);

    CHECK(VirtualProtect(guard_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    uint32_t mark = 0xCAFEBABEu;
    memcpy(guard_page - 4, &mark, 4);
    CHECK(pGetLinguistLangSize((LARGE_INTEGER *)(void *)guard_page) == ERROR_NOACCESS);
    CHECK(pGetLinguistLangSize((LARGE_INTEGER *)(void *)(guard_page - 4)) == ERROR_NOACCESS);
    uint32_t after_mark = 0;
    memcpy(&after_mark, guard_page - 4, 4);
    CHECK(after_mark == mark);

    CHECK(VirtualProtect(guard_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    SetLastError(0x94001001u);
    CHECK(pGetLinguistLangSize((LARGE_INTEGER *)(void *)guard_page) == ERROR_NOACCESS);
    CHECK(GetLastError() == 0x94001001u);

    /* =========================================================================
       2. GetDefaultSortkeySize: absent -> 0, sortdefault.nls, sortkey.nls
       ========================================================================= */
    WCHAR sortkey_path[MAX_PATH];
    swprintf(sortkey_path, MAX_PATH, L"%ls\\sortkey.nls", sys_dir);
    const WCHAR *sortdef_path = L"C:\\Windows\\Globalization\\Sorting\\sortdefault.nls";
    DeleteFileW(sortkey_path);
    DeleteFileW(sortdef_path);

    SetLastError(0x94002001u);
    wr_i64(sz_guard + 1, 0x7766554433221100LL);
    CHECK(pGetDefaultSortkeySize(odd_sz) == ERROR_SUCCESS);
    CHECK(GetLastError() == 0x94002001u);
    CHECK(sz_guard[0] == 0xA5 && sz_guard[9] == 0xA5);
    CHECK(rd_i64(sz_guard + 1) == 0LL);

    unsigned char dummy_5k[5000];
    memset(dummy_5k, 0x22, sizeof(dummy_5k));
    CHECK(write_exact_file(sortdef_path, dummy_5k, (DWORD)sizeof(dummy_5k)));
    CHECK(pGetDefaultSortkeySize(odd_sz) == ERROR_SUCCESS);
    CHECK(rd_i64(sz_guard + 1) == 8192LL);

    unsigned char dummy_6k[6144];
    memset(dummy_6k, 0x33, sizeof(dummy_6k));
    CHECK(write_exact_file(sortkey_path, dummy_6k, (DWORD)sizeof(dummy_6k)));
    CHECK(pGetDefaultSortkeySize(odd_sz) == ERROR_SUCCESS);
    CHECK(rd_i64(sz_guard + 1) == 6144LL);

    CHECK(DeleteFileW(sortkey_path));
    CHECK(DeleteFileW(sortdef_path));
    CHECK(pGetDefaultSortkeySize(odd_sz) == ERROR_SUCCESS);
    CHECK(rd_i64(sz_guard + 1) == 0LL);

    CHECK(pGetDefaultSortkeySize(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(VirtualProtect(guard_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    SetLastError(0x94002001u);
    CHECK(pGetDefaultSortkeySize((LARGE_INTEGER *)(void *)guard_page) == ERROR_NOACCESS);
    CHECK(pGetDefaultSortkeySize((LARGE_INTEGER *)(void *)(guard_page - 4)) == ERROR_NOACCESS);
    CHECK(GetLastError() == 0x94002001u);

    /* =========================================================================
       3. OpenDataFile: System32 read-only open, case-insensitive, unaligned, guards
       ========================================================================= */
    static const char kPayload[] = "LANG94-NLS-DATA!";
    WCHAR data_path[MAX_PATH];
    swprintf(data_path, MAX_PATH, L"%ls\\lang94_guest.nls", sys_dir);
    CHECK(write_exact_file(data_path, kPayload, (DWORD)(sizeof(kPayload) - 1)));

    const WCHAR *fname = L"lang94_guest.nls";
    size_t fname_bytes = (wcslen(fname) + 1) * sizeof(WCHAR);
    unsigned char odd_name[64];
    memset(odd_name, 0xCC, sizeof(odd_name));
    memcpy(odd_name + 1, fname, fname_bytes);

    unsigned char h_guard[10];
    memset(h_guard, 0x55, sizeof(h_guard));
    HANDLE *odd_h = (HANDLE *)(void *)(h_guard + 1);

    SetLastError(0x94003001u);
    CHECK(pOpenDataFile(odd_h, (LPCWSTR)(void *)(odd_name + 1)) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x94003001u);
    CHECK(h_guard[0] == 0x55 && h_guard[9] == 0x55);
    CHECK(odd_name[0] == 0xCC && odd_name[1 + fname_bytes] == 0xCC);

    HANDLE hf = (HANDLE)rd_ptr(h_guard + 1);
    CHECK(hf != NULL && hf != INVALID_HANDLE_VALUE);

    LARGE_INTEGER fsz;
    fsz.QuadPart = 0;
    CHECK(GetFileSizeEx(hf, &fsz) && fsz.QuadPart == (LONGLONG)(sizeof(kPayload) - 1));

    char rbuf[32];
    memset(rbuf, 0, sizeof(rbuf));
    DWORD nread = 0;
    CHECK(ReadFile(hf, rbuf, (DWORD)sizeof(rbuf), &nread, NULL));
    CHECK(nread == (DWORD)(sizeof(kPayload) - 1));
    CHECK(memcmp(rbuf, kPayload, sizeof(kPayload) - 1) == 0);

    /* Opened read-only (FILE_READ_DATA | SYNCHRONIZE): WriteFile must fail. */
    DWORD nwritten = 0;
    CHECK(!WriteFile(hf, "Z", 1, &nwritten, NULL));
    CHECK(CloseHandle(hf));

    /* OBJ_CASE_INSENSITIVE lookup succeeds for uppercase filename. */
    HANDLE hf_upper = NULL;
    SetLastError(0x94003002u);
    CHECK(pOpenDataFile(&hf_upper, L"LANG94_GUEST.NLS") == NT_STATUS_SUCCESS);
    CHECK(hf_upper != NULL && hf_upper != INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == 0x94003002u);
    CHECK(CloseHandle(hf_upper));

    /* Negative cases preserve sentinel handle and LastError. */
    const uintptr_t sentinel_h = (uintptr_t)0x13572468ULL;
    wr_ptr(h_guard + 1, sentinel_h);
    CHECK(pOpenDataFile(odd_h, L"lang94_absent.nls") == NT_STATUS_OBJECT_NAME_NOT_FOUND);
    CHECK(rd_ptr(h_guard + 1) == sentinel_h);
    CHECK(pOpenDataFile(odd_h, L"") == NT_STATUS_OBJECT_NAME_INVALID);
    CHECK(pOpenDataFile(NULL, fname) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pOpenDataFile(odd_h, NULL) == NT_STATUS_INVALID_PARAMETER);

    WCHAR overlong[520];
    for (size_t i = 0; i < 519; ++i) overlong[i] = L'x';
    overlong[519] = 0;
    CHECK(pOpenDataFile(odd_h, overlong) == (NTSTATUS)ERROR_FILE_NOT_FOUND);

    CHECK(VirtualProtect(guard_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    memcpy(guard_page - 4, &mark, 4);
    CHECK(pOpenDataFile((HANDLE *)(void *)guard_page, fname) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pOpenDataFile((HANDLE *)(void *)(guard_page - 4), fname) == NT_STATUS_ACCESS_VIOLATION);
    memcpy(&after_mark, guard_page - 4, 4);
    CHECK(after_mark == mark);

    CHECK(VirtualProtect(guard_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    SetLastError(0x94003002u);
    CHECK(pOpenDataFile((HANDLE *)(void *)guard_page, fname) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(pOpenDataFile(odd_h, (LPCWSTR)(void *)guard_page) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(GetLastError() == 0x94003002u);

    CHECK(DeleteFileW(data_path));

    /* =========================================================================
       4. ValidateLCType: all 27 LCTYPEs, odd alignment, pointer stability, guards
       ========================================================================= */
    unsigned char user_buf[NLS_USER_INFO_SIZE + 2];
    memset(user_buf, 0, sizeof(user_buf));
    void *odd_user = (void *)(user_buf + 1);

    unsigned char name_guard[10];
    unsigned char field_guard[10];
    memset(name_guard, 0x33, sizeof(name_guard));
    memset(field_guard, 0x44, sizeof(field_guard));
    LPCWSTR *odd_name_out = (LPCWSTR *)(void *)(name_guard + 1);
    LPWSTR  *odd_field_out = (LPWSTR *)(void *)(field_guard + 1);

    SetLastError(0x94004001u);
    for (size_t i = 0; i < sizeof(kLcTypeCases) / sizeof(kLcTypeCases[0]); ++i) {
        const LcTypeCase *c = &kLcTypeCases[i];
        CHECK(pValidateLCType(odd_user, c->lc_type, odd_name_out, odd_field_out) == TRUE);
        CHECK(name_guard[0] == 0x33 && name_guard[9] == 0x33);
        CHECK(field_guard[0] == 0x44 && field_guard[9] == 0x44);

        LPCWSTR reg_name = (LPCWSTR)rd_ptr(name_guard + 1);
        LPWSTR  field_p  = (LPWSTR)rd_ptr(field_guard + 1);
        CHECK(reg_name != NULL);
        CHECK(wcscmp(reg_name, c->reg_name) == 0);
        CHECK((uintptr_t)field_p == (uintptr_t)odd_user + c->offset);

        /* Stable static string pointer identity across repeated calls. */
        LPCWSTR reg_again = NULL;
        LPWSTR  field_again = NULL;
        CHECK(pValidateLCType(odd_user, c->lc_type, &reg_again, &field_again) == TRUE);
        CHECK(reg_again == reg_name && field_again == field_p);
    }
    CHECK(GetLastError() == 0x94004001u);

    /* Writing through returned field pointer updates the exact NLS_USER_INFO slot. */
    LPCWSTR dec_name = NULL;
    LPWSTR  dec_field = NULL;
    CHECK(pValidateLCType(odd_user, 0x000eu, &dec_name, &dec_field) == TRUE);
    CHECK(wcscmp(dec_name, L"sDecimal") == 0);
    const WCHAR dot_w[2] = { L'.', 0 };
    memcpy(dec_field, dot_w, sizeof(dot_w));
    WCHAR read_back[2] = { 0, 0 };
    memcpy(read_back, user_buf + 1 + 0x03c0u, sizeof(read_back));
    CHECK(read_back[0] == L'.' && read_back[1] == 0);

    /* Unsupported LCTYPEs return FALSE without touching outputs or LastError. */
    static const DWORD kInvalidTypes[] = {
        0x0000u, 0x0001u, 0x000bu, 0x0015u, 0x001au, 0x001du, 0x001fu, 0x0021u,
        0x0027u, 0x002au, 0x004fu, 0x0052u, 0x1005u, 0x1007u, 0x1008u, 0x100bu,
        0x100eu, 0x100fu, 0x1011u, 0x1013u, 0x1015u, 0x8000000cu, 0xFFFFFFFFu
    };
    const uintptr_t s_name = (uintptr_t)0x11112222ULL;
    const uintptr_t s_field = (uintptr_t)0x33334444ULL;
    for (size_t i = 0; i < sizeof(kInvalidTypes) / sizeof(kInvalidTypes[0]); ++i) {
        wr_ptr(name_guard + 1, s_name);
        wr_ptr(field_guard + 1, s_field);
        CHECK(pValidateLCType(odd_user, kInvalidTypes[i], odd_name_out, odd_field_out) == FALSE);
        CHECK(rd_ptr(name_guard + 1) == s_name && rd_ptr(field_guard + 1) == s_field);
        CHECK(pValidateLCType(odd_user, kInvalidTypes[i], NULL, NULL) == FALSE);
    }

    /* Null / RO / NOACCESS / straddling output pointers fail atomically. */
    wr_ptr(name_guard + 1, s_name);
    wr_ptr(field_guard + 1, s_field);
    CHECK(pValidateLCType(odd_user, 0x000cu, NULL, odd_field_out) == FALSE);
    CHECK(rd_ptr(field_guard + 1) == s_field);
    CHECK(pValidateLCType(odd_user, 0x000cu, odd_name_out, NULL) == FALSE);
    CHECK(rd_ptr(name_guard + 1) == s_name);

    CHECK(VirtualProtect(guard_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(pValidateLCType(odd_user, 0x000cu, (LPCWSTR *)(void *)guard_page, odd_field_out) == FALSE);
    CHECK(rd_ptr(field_guard + 1) == s_field);
    CHECK(pValidateLCType(odd_user, 0x000cu, odd_name_out, (LPWSTR *)(void *)guard_page) == FALSE);
    CHECK(rd_ptr(name_guard + 1) == s_name);
    CHECK(pValidateLCType(odd_user, 0x000cu, (LPCWSTR *)(void *)(guard_page - 4), odd_field_out) == FALSE);
    CHECK(rd_ptr(field_guard + 1) == s_field);

    CHECK(VirtualProtect(guard_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    SetLastError(0x94004001u);
    CHECK(pValidateLCType(odd_user, 0x000cu, (LPCWSTR *)(void *)guard_page, odd_field_out) == FALSE);
    CHECK(pValidateLCType(odd_user, 0x000cu, odd_name_out, (LPWSTR *)(void *)guard_page) == FALSE);
    CHECK(GetLastError() == 0x94004001u);

    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    puts("PASS zero_lang94");
    return 0;
}
