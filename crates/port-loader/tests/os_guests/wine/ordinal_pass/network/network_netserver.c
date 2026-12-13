#undef _WIN32_WINNT
#include "check.h"

typedef DWORD (WINAPI *files_fn)(LPCWSTR, LPCWSTR, LPCWSTR, DWORD, BYTE **, DWORD, DWORD *, DWORD *, DWORD_PTR *);
typedef DWORD (WINAPI *file_info)(LPCWSTR, DWORD, DWORD, BYTE **);
typedef DWORD (WINAPI *site_fn)(LPCWSTR, LPWSTR *);
typedef DWORD (WINAPI *open_fn)(LPCSTR, DWORD, LPCSTR, const GUID *, LPCSTR, DWORD, HANDLE *);
typedef DWORD (WINAPI *next_fn)(HANDLE, DWORD *, void **, LPSTR *);
typedef void (WINAPI *close_fn)(HANDLE);
typedef DWORD (WINAPI *job_add)(LPCWSTR, const BYTE *, DWORD *);
typedef DWORD (WINAPI *job_enum)(LPCWSTR, BYTE **, DWORD, DWORD *, DWORD *, DWORD *);
typedef DWORD (WINAPI *job_get)(LPCWSTR, DWORD, BYTE **);
typedef DWORD (WINAPI *job_del)(LPCWSTR, DWORD, DWORD);
typedef DWORD (WINAPI *browser_set)(LPCWSTR, LPCWSTR, LPCWSTR, DWORD);
typedef DWORD (WINAPI *browser_get)(LPCWSTR, BYTE **, DWORD *);
typedef DWORD (WINAPI *browser_reset)(LPCWSTR);
typedef DWORD (WINAPI *free_fn)(void *);
#define GET(module, type, var, symbol) type var = (type)(void *)GetProcAddress(module, #symbol); CHECK(var)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    HMODULE srv = LoadLibraryW(L"srvcli.dll");
    CHECK(net && srv);
    GET(srv, files_fn, files, NetFileEnum);
    GET(net, file_info, file, NetFileGetInfo);
    GET(net, site_fn, site, DsGetSiteNameW);
    GET(net, open_fn, open_dc, DsGetDcOpenA);
    GET(net, next_fn, next_dc, DsGetDcNext);
    GET(net, close_fn, close_dc, DsGetDcClose);
    GET(net, job_add, add, NetScheduleJobAdd);
    GET(net, job_enum, list, NetScheduleJobEnum);
    GET(net, job_get, get, NetScheduleJobGetInfo);
    GET(net, job_del, remove_job, NetScheduleJobDel);
    GET(net, browser_set, set_domain, I_BrowserSetNetlogonState);
    GET(net, browser_get, domains, I_BrowserQueryEmulatedDomains);
    GET(net, browser_reset, reset, I_BrowserResetNetlogonState);
    GET(net, free_fn, release, NetApiBufferFree);

    BYTE *out = (BYTE *)1;
    DWORD count = 7, total = 7;
    DWORD_PTR resume = (DWORD_PTR)1 << 32;
    CHECK(files(NULL, NULL, NULL, 1, &out, 0, &count, &total, &resume) == ERROR_INVALID_LEVEL);
    CHECK(resume == ((DWORD_PTR)1 << 32));
    CHECK(!files(NULL, NULL, NULL, 3, &out, 0, &count, &total, &resume));
    CHECK(!out && !count && !total && !resume);
    CHECK(file(NULL, 1, 2, &out) == ERROR_FILE_NOT_FOUND && !out);
    HANDLE cursor = (HANDLE)1;
    CHECK(open_dc(NULL, 0, NULL, NULL, NULL, 0, &cursor) == ERROR_INVALID_PARAMETER && !cursor);
    CHECK(!open_dc("guest.invalid", 2, NULL, NULL, NULL, 0, &cursor) && cursor);
    char *name = (char *)1;
    CHECK(next_dc(cursor, NULL, NULL, &name) == ERROR_FILEMARK_DETECTED && name == (char *)1);
    CHECK(next_dc(cursor, NULL, NULL, &name) == ERROR_NO_MORE_ITEMS && name == (char *)1);
    close_dc(cursor);
    CHECK(next_dc(cursor, NULL, NULL, &name) == ERROR_INVALID_HANDLE);
    WCHAR *sitename = (WCHAR *)1;
    CHECK(site(NULL, &sitename) == ERROR_NO_SITENAME && !sitename);

    CHECK(!set_domain(NULL, L"Fixture", L"Local", 2));
    CHECK(!domains(NULL, &out, &count) && count == 1 && out);
    WCHAR **fields = (WCHAR **)out;
    CHECK(!wcscmp(fields[0], L"Fixture") && !wcscmp(fields[1], L"Local"));
    CHECK(!release(out));
    CHECK(!reset(NULL));
    CHECK(!domains(NULL, &out, &count) && !count && !out);

    DWORD id = 0x5a5a, index = 0;
    BYTE invalid[24] = {0};
    CHECK(add(NULL, invalid, &id) == ERROR_INVALID_PARAMETER && id == 0x5a5a);
    CHECK(!list(NULL, &out, MAXDWORD, &count, &total, &index) && !out && !count && !total);
    CHECK(get(NULL, id, &out) == 0xede && !out);
    CHECK(remove_job(NULL, 2, 1) == ERROR_INVALID_PARAMETER);
    puts("PASS network_netserver");
    return 0;
}
