// Dynamic Win64 guest test for retail-verified guest-local setupapi.dll exports:
//   pSetupStringTableEnum, StringTableEnum,
//   DriverStoreEnumDriverPackageW, DriverStoreEnumDriverPackageA,
//   QueryMultiSzValueToArray, SetArrayToMultiSzValue,
//   RetrieveServiceConfig.
#undef _WIN32_WINNT
#include "check.h"
#include <winsvc.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress(lib, #name); CHECK(p##name)

typedef struct {
    DWORD Flags;
    USHORT ProcessorArchitecture;
    WCHAR LocaleName[85];
    WCHAR PublishedInfName[260];
} DRIVERSTORE_INFO_W;

typedef struct {
    DWORD Flags;
    USHORT ProcessorArchitecture;
    CHAR LocaleName[85];
    CHAR PublishedInfName[260];
} DRIVERSTORE_INFO_A;

_Static_assert(sizeof(DRIVERSTORE_INFO_W) == 0x2b8, "DRIVERSTORE_INFO_W size");
_Static_assert(offsetof(DRIVERSTORE_INFO_W, ProcessorArchitecture) == 0x004, "W arch offset");
_Static_assert(offsetof(DRIVERSTORE_INFO_W, LocaleName) == 0x006, "W locale offset");
_Static_assert(offsetof(DRIVERSTORE_INFO_W, PublishedInfName) == 0x0b0, "W published offset");
_Static_assert(sizeof(DRIVERSTORE_INFO_A) == 0x160, "DRIVERSTORE_INFO_A size");
_Static_assert(offsetof(DRIVERSTORE_INFO_A, ProcessorArchitecture) == 0x004, "A arch offset");
_Static_assert(offsetof(DRIVERSTORE_INFO_A, LocaleName) == 0x006, "A locale offset");
_Static_assert(offsetof(DRIVERSTORE_INFO_A, PublishedInfName) == 0x05b, "A published offset");

typedef BOOL (CALLBACK *fn_StringTableEnumCb)(HANDLE, DWORD, LPCWSTR, LPVOID, DWORD, LPARAM);
typedef BOOL (CALLBACK *fn_DriverStoreEnumCbW)(LPCWSTR, const DRIVERSTORE_INFO_W *, PVOID);
typedef BOOL (CALLBACK *fn_DriverStoreEnumCbA)(LPCSTR, const DRIVERSTORE_INFO_A *, PVOID);

typedef HANDLE (WINAPI *fn_StringTableInitializeEx)(DWORD, DWORD);
typedef VOID (WINAPI *fn_StringTableDestroy)(HANDLE);
typedef DWORD (WINAPI *fn_StringTableAddStringEx)(HANDLE, LPCWSTR, DWORD, LPCVOID, DWORD);
typedef BOOL (WINAPI *fn_pSetupStringTableEnum)(HANDLE, LPVOID, DWORD, fn_StringTableEnumCb, LPARAM);
typedef HRESULT (WINAPI *fn_DriverStoreEnumDriverPackageW)(fn_DriverStoreEnumCbW, PVOID);
typedef HRESULT (WINAPI *fn_DriverStoreEnumDriverPackageA)(fn_DriverStoreEnumCbA, PVOID);
typedef DWORD (WINAPI *fn_QueryMultiSzValueToArray)(HKEY, LPCWSTR, LPCWSTR, LPWSTR **, PDWORD, BOOL);
typedef DWORD (WINAPI *fn_SetArrayToMultiSzValue)(HKEY, LPCWSTR, LPCWSTR, const LPCWSTR *, DWORD);
typedef DWORD (WINAPI *fn_RetrieveServiceConfig)(SC_HANDLE, LPQUERY_SERVICE_CONFIGW *);
typedef VOID (WINAPI *fn_MyFree)(LPVOID);

typedef LSTATUS (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LSTATUS (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *fn_RegDeleteKeyW)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *fn_RegCloseKey)(HKEY);
typedef SC_HANDLE (WINAPI *fn_OpenSCManagerW)(LPCWSTR, LPCWSTR, DWORD);
typedef SC_HANDLE (WINAPI *fn_CreateServiceW)(
    SC_HANDLE, LPCWSTR, LPCWSTR, DWORD, DWORD, DWORD, DWORD,
    LPCWSTR, LPCWSTR, LPDWORD, LPCWSTR, LPCWSTR, LPCWSTR);
typedef BOOL (WINAPI *fn_DeleteService)(SC_HANDLE);
typedef BOOL (WINAPI *fn_CloseServiceHandle)(SC_HANDLE);

typedef struct {
    HANDLE expected_table;
    DWORD id1;
    DWORD id2;
    DWORD calls;
    DWORD seen1;
    DWORD seen2;
    DWORD saw_null_extra;
    DWORD stop_after;
} StEnumCtx;

static BOOL CALLBACK st_enum_cb(
    HANDLE table,
    DWORD id,
    LPCWSTR text,
    LPVOID extra,
    DWORD extra_len,
    LPARAM lparam
) {
    StEnumCtx *ctx = (StEnumCtx *)(uintptr_t)lparam;
    if (!ctx || table != ctx->expected_table || !text) {
        return FALSE;
    }
    ctx->calls++;
    if (!extra) {
        if (extra_len == 0) {
            ctx->saw_null_extra++;
        }
    } else if (extra_len == 4) {
        DWORD val = 0;
        memcpy(&val, extra, sizeof(val));
        if (id == ctx->id1 && wcscmp(text, L"RetailAlpha") == 0 && val == 0x13572468u) {
            ctx->seen1++;
        } else if (id == ctx->id2 && wcscmp(text, L"RetailBeta") == 0 && val == 0x2468ACE0u) {
            ctx->seen2++;
        }
    }
    if (ctx->stop_after > 0 && ctx->calls >= ctx->stop_after) {
        return FALSE;
    }
    return TRUE;
}

typedef struct {
    DWORD calls;
    DWORD saw_pkg1;
    DWORD saw_pkg2;
    DWORD stop_after;
} StoreEnumCtx;

static BOOL CALLBACK ds_enum_cb_w(LPCWSTR inf_path, const DRIVERSTORE_INFO_W *info, PVOID ctx_ptr) {
    StoreEnumCtx *ctx = (StoreEnumCtx *)ctx_ptr;
    if (!ctx || !inf_path || !info) {
        return FALSE;
    }
    ctx->calls++;
    if (wcsstr(inf_path, L"zret1.inf_amd64_a1b2c3d4\\zret1.inf") != NULL) {
        if (info->Flags == 0 &&
            info->ProcessorArchitecture == 9 &&
            info->LocaleName[0] == 0 &&
            _wcsicmp(info->PublishedInfName, L"oem997.inf") == 0) {
            ctx->saw_pkg1++;
        }
    } else if (wcsstr(inf_path, L"zret2.inf_x86_e5f60718\\zret2.inf") != NULL) {
        if (info->Flags == 0 &&
            info->ProcessorArchitecture == 0 &&
            info->LocaleName[0] == 0 &&
            info->PublishedInfName[0] == 0) {
            ctx->saw_pkg2++;
        }
    }
    if (ctx->stop_after > 0 && ctx->calls >= ctx->stop_after) {
        return FALSE;
    }
    return TRUE;
}

static BOOL CALLBACK ds_enum_cb_a(LPCSTR inf_path, const DRIVERSTORE_INFO_A *info, PVOID ctx_ptr) {
    StoreEnumCtx *ctx = (StoreEnumCtx *)ctx_ptr;
    if (!ctx || !inf_path || !info) {
        return FALSE;
    }
    ctx->calls++;
    if (strstr(inf_path, "zret1.inf_amd64_a1b2c3d4\\zret1.inf") != NULL) {
        if (info->Flags == 0 &&
            info->ProcessorArchitecture == 9 &&
            info->LocaleName[0] == 0 &&
            _stricmp(info->PublishedInfName, "oem997.inf") == 0) {
            ctx->saw_pkg1++;
        }
    } else if (strstr(inf_path, "zret2.inf_x86_e5f60718\\zret2.inf") != NULL) {
        if (info->Flags == 0 &&
            info->ProcessorArchitecture == 0 &&
            info->LocaleName[0] == 0 &&
            info->PublishedInfName[0] == 0) {
            ctx->saw_pkg2++;
        }
    }
    if (ctx->stop_after > 0 && ctx->calls >= ctx->stop_after) {
        return FALSE;
    }
    return TRUE;
}

static BOOL write_text_file(LPCWSTR path, const char *text) {
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE) {
        return FALSE;
    }
    DWORD written = 0;
    DWORD len = (DWORD)strlen(text);
    BOOL ok = WriteFile(f, text, len, &written, NULL) && written == len;
    CloseHandle(f);
    return ok;
}

static BOOL ensure_dir(LPCWSTR path) {
    if (CreateDirectoryW(path, NULL)) {
        return TRUE;
    }
    return GetLastError() == ERROR_ALREADY_EXISTS;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    HMODULE setup = LoadLibraryA("setupapi.dll");
    CHECK(k32 && adv && setup);
    CHECK(is_port_builtin(k32) && is_port_builtin(adv) && is_port_builtin(setup));

    GET(setup, fn_StringTableInitializeEx, StringTableInitializeEx);
    GET(setup, fn_StringTableDestroy, StringTableDestroy);
    GET(setup, fn_StringTableAddStringEx, StringTableAddStringEx);
    GET(setup, fn_pSetupStringTableEnum, pSetupStringTableEnum);
    GET(setup, fn_pSetupStringTableEnum, StringTableEnum);
    GET(setup, fn_DriverStoreEnumDriverPackageW, DriverStoreEnumDriverPackageW);
    GET(setup, fn_DriverStoreEnumDriverPackageA, DriverStoreEnumDriverPackageA);
    GET(setup, fn_QueryMultiSzValueToArray, QueryMultiSzValueToArray);
    GET(setup, fn_SetArrayToMultiSzValue, SetArrayToMultiSzValue);
    GET(setup, fn_RetrieveServiceConfig, RetrieveServiceConfig);
    GET(setup, fn_MyFree, MyFree);

    GET(adv, fn_RegOpenKeyExW, RegOpenKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegDeleteKeyW, RegDeleteKeyW);
    GET(adv, fn_RegCloseKey, RegCloseKey);
    GET(adv, fn_OpenSCManagerW, OpenSCManagerW);
    GET(adv, fn_CreateServiceW, CreateServiceW);
    GET(adv, fn_DeleteService, DeleteService);
    GET(adv, fn_CloseServiceHandle, CloseServiceHandle);

    /* 1. pSetupStringTableEnum / StringTableEnum */
    {
        HANDLE st = pStringTableInitializeEx(4, 0);
        CHECK(st != NULL);

        DWORD d1 = 0x13572468u;
        DWORD d2 = 0x2468ACE0u;
        DWORD id1 = pStringTableAddStringEx(st, L"RetailAlpha", 1, &d1, 4);
        DWORD id2 = pStringTableAddStringEx(st, L"RetailBeta", 1, &d2, 4);
        CHECK(id1 != (DWORD)-1 && id2 != (DWORD)-1);

        BYTE extra_raw[6];
        memset(extra_raw, 0xA5, sizeof(extra_raw));

        /* Negative paths */
        CHECK(!ppSetupStringTableEnum(NULL, extra_raw + 1, 4, st_enum_cb, 0));
        CHECK(!ppSetupStringTableEnum((HANDLE)(uintptr_t)0x1234u, extra_raw + 1, 4, st_enum_cb, 0));
        CHECK(!ppSetupStringTableEnum(st, extra_raw + 1, 3, st_enum_cb, 0));
        CHECK(!ppSetupStringTableEnum(st, extra_raw + 1, 4, NULL, 0));

        /* Full enumeration via StringTableEnum with unaligned extra buffer */
        StEnumCtx ctx;
        memset(&ctx, 0, sizeof(ctx));
        ctx.expected_table = st;
        ctx.id1 = id1;
        ctx.id2 = id2;
        CHECK(pStringTableEnum(st, extra_raw + 1, 4, st_enum_cb, (LPARAM)(uintptr_t)&ctx));
        CHECK(ctx.calls == 2 && ctx.seen1 == 1 && ctx.seen2 == 1);
        CHECK(extra_raw[0] == 0xA5 && extra_raw[5] == 0xA5);

        /* Early stop + NULL extra buffer via pSetupStringTableEnum */
        memset(&ctx, 0, sizeof(ctx));
        ctx.expected_table = st;
        ctx.id1 = id1;
        ctx.id2 = id2;
        ctx.stop_after = 1;
        CHECK(ppSetupStringTableEnum(st, NULL, 0, st_enum_cb, (LPARAM)(uintptr_t)&ctx));
        CHECK(ctx.calls == 1 && ctx.saw_null_extra == 1);

        pStringTableDestroy(st);
        CHECK(!ppSetupStringTableEnum(st, NULL, 0, st_enum_cb, (LPARAM)(uintptr_t)&ctx));
    }

    /* 2. DriverStoreEnumDriverPackageW / DriverStoreEnumDriverPackageA */
    {
        CHECK(pDriverStoreEnumDriverPackageW(NULL, NULL) == E_INVALIDARG);
        CHECK(pDriverStoreEnumDriverPackageA(NULL, NULL) == E_INVALIDARG);

        CHECK(ensure_dir(L"C:\\Windows"));
        CHECK(ensure_dir(L"C:\\Windows\\inf"));
        CHECK(ensure_dir(L"C:\\Windows\\system32"));
        CHECK(ensure_dir(L"C:\\Windows\\system32\\DriverStore"));
        CHECK(ensure_dir(L"C:\\Windows\\system32\\DriverStore\\FileRepository"));
        CHECK(ensure_dir(L"C:\\Windows\\system32\\DriverStore\\FileRepository\\zret1.inf_amd64_a1b2c3d4"));
        CHECK(ensure_dir(L"C:\\Windows\\system32\\DriverStore\\FileRepository\\zret2.inf_x86_e5f60718"));

        const char *inf1 = "[Version]\r\nSignature=\"$Windows NT$\"\r\nClass=Display\r\n";
        const char *inf2 = "[Version]\r\nSignature=\"$Windows NT$\"\r\nClass=HIDClass\r\n";
        LPCWSTR f1 = L"C:\\Windows\\system32\\DriverStore\\FileRepository\\zret1.inf_amd64_a1b2c3d4\\zret1.inf";
        LPCWSTR f2 = L"C:\\Windows\\system32\\DriverStore\\FileRepository\\zret2.inf_x86_e5f60718\\zret2.inf";
        LPCWSTR pub1 = L"C:\\Windows\\inf\\oem997.inf";

        CHECK(write_text_file(f1, inf1));
        CHECK(write_text_file(f2, inf2));
        CHECK(write_text_file(pub1, inf1));

        StoreEnumCtx wctx;
        memset(&wctx, 0, sizeof(wctx));
        CHECK(pDriverStoreEnumDriverPackageW(ds_enum_cb_w, &wctx) == S_OK);
        CHECK(wctx.saw_pkg1 == 1 && wctx.saw_pkg2 == 1 && wctx.calls >= 2);

        StoreEnumCtx actx;
        memset(&actx, 0, sizeof(actx));
        CHECK(pDriverStoreEnumDriverPackageA(ds_enum_cb_a, &actx) == S_OK);
        CHECK(actx.saw_pkg1 == 1 && actx.saw_pkg2 == 1 && actx.calls >= 2);

        StoreEnumCtx stop_w;
        memset(&stop_w, 0, sizeof(stop_w));
        stop_w.stop_after = 1;
        CHECK(pDriverStoreEnumDriverPackageW(ds_enum_cb_w, &stop_w) == S_OK);
        CHECK(stop_w.calls == 1);

        StoreEnumCtx stop_a;
        memset(&stop_a, 0, sizeof(stop_a));
        stop_a.stop_after = 1;
        CHECK(pDriverStoreEnumDriverPackageA(ds_enum_cb_a, &stop_a) == S_OK);
        CHECK(stop_a.calls == 1);

        CHECK(DeleteFileW(f1));
        CHECK(DeleteFileW(f2));
        CHECK(DeleteFileW(pub1));
        CHECK(RemoveDirectoryW(L"C:\\Windows\\system32\\DriverStore\\FileRepository\\zret1.inf_amd64_a1b2c3d4"));
        CHECK(RemoveDirectoryW(L"C:\\Windows\\system32\\DriverStore\\FileRepository\\zret2.inf_x86_e5f60718"));
    }

    /* 3. SetArrayToMultiSzValue / QueryMultiSzValueToArray */
    {
        LPCWSTR sub = L"Software\\PortGuestSetupRetailMultiSz";
        LPCWSTR val = L"Entries";
        LPCWSTR missing = L"NoSuchValue";

        /* Negative validation */
        CHECK(pSetArrayToMultiSzValue(HKEY_CURRENT_USER, sub, val, NULL, 1) == ERROR_INVALID_PARAMETER);
        LPCWSTR bad_arr[2] = { L"Valid", L"" };
        CHECK(pSetArrayToMultiSzValue(HKEY_CURRENT_USER, sub, val, bad_arr, 2) == ERROR_INVALID_DATA);

        LPWSTR *qarr = NULL;
        DWORD qcnt = 0;
        CHECK(pQueryMultiSzValueToArray(HKEY_CURRENT_USER, sub, val, NULL, &qcnt, TRUE) == ERROR_INVALID_PARAMETER);
        CHECK(pQueryMultiSzValueToArray(HKEY_CURRENT_USER, sub, val, &qarr, NULL, TRUE) == ERROR_INVALID_PARAMETER);
        CHECK(pQueryMultiSzValueToArray(HKEY_CURRENT_USER, sub, missing, &qarr, &qcnt, TRUE) == ERROR_FILE_NOT_FOUND);

        /* FailIfNotPresent == FALSE returns empty array */
        qcnt = 77;
        CHECK(pQueryMultiSzValueToArray(HKEY_CURRENT_USER, sub, missing, &qarr, &qcnt, FALSE) == ERROR_SUCCESS);
        CHECK(qcnt == 0 && qarr != NULL);
        pMyFree(qarr);

        /* Unaligned input array -> write REG_MULTI_SZ */
        LPCWSTR s0 = L"GuestItemOne";
        LPCWSTR s1 = L"GuestItemTwo";
        BYTE in_raw[sizeof(LPCWSTR) * 2 + 2];
        memset(in_raw, 0x5A, sizeof(in_raw));
        memcpy(in_raw + 1, &s0, sizeof(s0));
        memcpy(in_raw + 1 + sizeof(LPCWSTR), &s1, sizeof(s1));
        CHECK(pSetArrayToMultiSzValue(HKEY_CURRENT_USER, sub, val, (const LPCWSTR *)(const void *)(in_raw + 1), 2)
              == ERROR_SUCCESS);

        /* Unaligned output pointers with sentinels */
        BYTE out_raw[sizeof(LPWSTR *) + sizeof(DWORD) + 2];
        memset(out_raw, 0x77, sizeof(out_raw));
        CHECK(pQueryMultiSzValueToArray(
                  HKEY_CURRENT_USER,
                  sub,
                  val,
                  (LPWSTR **)(void *)(out_raw + 1),
                  (PDWORD)(void *)(out_raw + 1 + sizeof(LPWSTR *)),
                  TRUE) == ERROR_SUCCESS);
        CHECK(out_raw[0] == 0x77 && out_raw[sizeof(out_raw) - 1] == 0x77);
        memcpy(&qarr, out_raw + 1, sizeof(qarr));
        memcpy(&qcnt, out_raw + 1 + sizeof(LPWSTR *), sizeof(qcnt));
        CHECK(qcnt == 2 && qarr != NULL);
        CHECK(wcscmp(qarr[0], L"GuestItemOne") == 0);
        CHECK(wcscmp(qarr[1], L"GuestItemTwo") == 0);
        pMyFree(qarr[0]);
        pMyFree(qarr[1]);
        pMyFree(qarr);

        /* Direct-to-root (NULL subkey) empty array roundtrip + wrong type / unterminated rejection */
        HKEY hkey = NULL;
        CHECK(pRegOpenKeyExW(HKEY_CURRENT_USER, sub, 0, KEY_READ | KEY_SET_VALUE, &hkey) == ERROR_SUCCESS);
        CHECK(pSetArrayToMultiSzValue(hkey, NULL, val, NULL, 0) == ERROR_SUCCESS);
        qarr = NULL;
        qcnt = 55;
        CHECK(pQueryMultiSzValueToArray(hkey, NULL, val, &qarr, &qcnt, TRUE) == ERROR_SUCCESS);
        CHECK(qcnt == 0 && qarr != NULL);
        pMyFree(qarr);

        /* Unterminated REG_MULTI_SZ -> ERROR_INVALID_DATA */
        WCHAR bad_multi[2] = { L'X', 0 };
        CHECK(pRegSetValueExW(hkey, val, 0, REG_MULTI_SZ, (const BYTE *)bad_multi, sizeof(bad_multi))
              == ERROR_SUCCESS);
        CHECK(pQueryMultiSzValueToArray(hkey, NULL, val, &qarr, &qcnt, TRUE) == ERROR_INVALID_DATA);

        /* Non-MULTI_SZ value -> ERROR_INVALID_DATA */
        DWORD dw = 1234u;
        CHECK(pRegSetValueExW(hkey, val, 0, REG_DWORD, (const BYTE *)&dw, sizeof(dw)) == ERROR_SUCCESS);
        CHECK(pQueryMultiSzValueToArray(hkey, NULL, val, &qarr, &qcnt, TRUE) == ERROR_INVALID_DATA);

        CHECK(pRegCloseKey(hkey) == ERROR_SUCCESS);
        CHECK(pRegDeleteKeyW(HKEY_CURRENT_USER, sub) == ERROR_SUCCESS);
    }

    /* 4. RetrieveServiceConfig */
    {
        CHECK(pRetrieveServiceConfig(NULL, NULL) == ERROR_INVALID_PARAMETER);

        BYTE cfg_raw[sizeof(LPQUERY_SERVICE_CONFIGW) + 2];
        memset(cfg_raw, 0xC3, sizeof(cfg_raw));
        LPQUERY_SERVICE_CONFIGW sentinel = (LPQUERY_SERVICE_CONFIGW)(uintptr_t)0x5678u;
        memcpy(cfg_raw + 1, &sentinel, sizeof(sentinel));
        CHECK(pRetrieveServiceConfig(NULL, (LPQUERY_SERVICE_CONFIGW *)(void *)(cfg_raw + 1))
              == ERROR_INVALID_HANDLE);
        LPQUERY_SERVICE_CONFIGW got_cfg = (LPQUERY_SERVICE_CONFIGW)(uintptr_t)1u;
        memcpy(&got_cfg, cfg_raw + 1, sizeof(got_cfg));
        CHECK(got_cfg == NULL);
        CHECK(cfg_raw[0] == 0xC3 && cfg_raw[1 + sizeof(got_cfg)] == 0xC3);

        SC_HANDLE scm = pOpenSCManagerW(NULL, NULL, SC_MANAGER_ALL_ACCESS);
        CHECK(scm != NULL);
        SC_HANDLE svc = pCreateServiceW(
            scm,
            L"GuestSetupRetailSvc",
            L"Guest Setup Retail Display",
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_DEMAND_START,
            SERVICE_ERROR_NORMAL,
            L"C:\\Guest\\setup_retail_svc.exe",
            NULL,
            NULL,
            NULL,
            NULL,
            NULL);
        CHECK(svc != NULL);

        CHECK(pRetrieveServiceConfig(svc, (LPQUERY_SERVICE_CONFIGW *)(void *)(cfg_raw + 1))
              == ERROR_SUCCESS);
        CHECK(cfg_raw[0] == 0xC3 && cfg_raw[1 + sizeof(got_cfg)] == 0xC3);
        memcpy(&got_cfg, cfg_raw + 1, sizeof(got_cfg));
        CHECK(got_cfg != NULL);
        CHECK(got_cfg->dwServiceType == SERVICE_WIN32_OWN_PROCESS);
        CHECK(got_cfg->dwStartType == SERVICE_DEMAND_START);
        CHECK(got_cfg->lpBinaryPathName &&
              wcscmp(got_cfg->lpBinaryPathName, L"C:\\Guest\\setup_retail_svc.exe") == 0);
        CHECK(got_cfg->lpDisplayName &&
              wcscmp(got_cfg->lpDisplayName, L"Guest Setup Retail Display") == 0);
        pMyFree(got_cfg);

        CHECK(pDeleteService(svc));
        CHECK(pCloseServiceHandle(svc));
        CHECK(pCloseServiceHandle(scm));
    }

    CHECK(FreeLibrary(setup));
    CHECK(FreeLibrary(adv));
    puts("PASS zero_setupapi_retail");
    return 0;
}
