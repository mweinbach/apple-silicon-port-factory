#undef _WIN32_WINNT
#include "check.h"

#define BIND(var, ret, symbol, ...)                                                                     \
    ret(WINAPI *var)(__VA_ARGS__) = (ret(WINAPI *)(__VA_ARGS__))(void *)GetProcAddress(ntdll, #symbol); \
    CHECK(var)
#define INVALID ((LONG)0xc000000d)
#define SHORT_INFO ((LONG)0xc0000004)
#define TOO_SMALL ((LONG)0xc0000023)
#define MISMATCH ((LONG)0xc0000059)
#define SENTINEL 0x34567123u

static DWORD get32(const BYTE *p) {
    DWORD n;
    memcpy(&n, p, 4);
    return n;
}

static int query_checks(HMODULE ntdll) {
    BIND(default_locale, LONG, NtQueryDefaultLocale, BYTE, DWORD *);
    BIND(default_ui, LONG, NtQueryDefaultUILanguage, WORD *);
    BIND(install_ui, LONG, NtQueryInstallUILanguage, WORD *);
    BIND(system_info, LONG, RtlGetNativeSystemInformation, ULONG, BYTE *, ULONG, ULONG *);
    BIND(ex, LONG, NtQuerySystemInformationEx, ULONG, const BYTE *, ULONG, BYTE *, ULONG, ULONG *);
    BIND(proc, LONG, NtQueryInformationProcess, HANDLE, ULONG, BYTE *, ULONG, ULONG *);
    BIND(compare, LONG, NtCompareObjects, HANDLE, HANDLE);
    BIND(convert, ULONG, RtlNtStatusToDosErrorNoTeb, LONG);
    BIND(machine, USHORT, RtlWow64GetCurrentMachine, void);
    BIND(machines, LONG, RtlWow64GetProcessMachines, HANDLE, USHORT *, USHORT *);
    BIND(guest_supported, LONG, RtlWow64IsWowGuestMachineSupported, USHORT, BYTE *);
    BIND(shared, LONG, RtlWow64GetSharedInfoProcess, HANDLE, BYTE *, void *);
    BIND(family, ULONG, RtlConvertDeviceFamilyInfoToString, ULONG *, ULONG *, WCHAR *, WCHAR *);
    BIND(get_tx, HANDLE, RtlGetCurrentTransaction, void);
    BIND(set_tx, ULONG, RtlSetCurrentTransaction, HANDLE);
    BIND(version, LONG, RtlGetVersion, OSVERSIONINFOEXW *);
    BIND(mask, ULONGLONG, VerSetConditionMask, ULONGLONG, DWORD, BYTE);
    BIND(verify, LONG, RtlVerifyVersionInfo, OSVERSIONINFOEXW *, DWORD, ULONGLONG);

    DWORD default_system = GetSystemDefaultLCID();
    DWORD default_user = GetUserDefaultLCID();
    WORD default_language = GetUserDefaultUILanguage();
    BYTE b[70], *p = b + 1;
    memset(b, 0xcc, sizeof(b));
    SetLastError(SENTINEL);
    CHECK(default_locale(0, (DWORD *)p) == 0 && get32(p) == default_system);
    CHECK(default_locale(1, (DWORD *)p) == 0 && get32(p) == default_user);
    CHECK(default_ui((WORD *)p) == 0 && LOWORD(get32(p)) == default_language);
    CHECK(install_ui((WORD *)p) == 0 && LOWORD(get32(p)) == LOWORD(default_system));
    CHECK(b[0] == 0xcc && b[5] == 0xcc);
    ULONG ret = 0;
    CHECK(system_info(28, p, 11, &ret) == SHORT_INFO && ret == 12);
    CHECK(system_info(28, p, 12, &ret) == 0 && get32(p) == 156250 && get32(p + 4) == 156250);
    CHECK(get32(p + 8) == 1 && b[13] == 0xcc);
    HANDLE self = (HANDLE)(intptr_t)-1;
    CHECK(proc(self, 34, p, 4, &ret) == 0 && ret == 4 && get32(p) == 0xd);
    CHECK(proc(self, 34, p, 8, &ret) == SHORT_INFO);
    CHECK(compare(self, self) == 0);
    CHECK(convert(compare(self, (HANDLE)(intptr_t)-2)) == 1656);
    CHECK(convert(MISMATCH) == 1306);
    CHECK(convert((LONG)0xc0000204) == 1815);
    CHECK(machine() == 0x8664);
    CHECK(machines(self, (USHORT *)p, (USHORT *)(p + 2)) == 0 && get32(p) == 0x86640000u);
    CHECK(guest_supported(0x14c, p) == 0 && p[0] == 0);
    p[0] = 1;
    p[1] = 0xab;
    CHECK(shared(self, p, p + 1) == 0 && p[0] == 0 && p[1] == 0xab);
    BYTE q[9];
    memcpy(q + 1, &self, 8);
    for (int i = 0; i < 2; i++) {
        ULONG c = i ? 230 : 181;
        CHECK(ex(c, q + 1, 8, p, 7, &ret) == TOO_SMALL && ret == 8);
        CHECK(ex(c, q + 1, 8, p, 8, &ret) == 0 && get32(p) == 0xf8664 && get32(p + 4) == 0);
        CHECK(ex(c, q + 1, 7, p, 8, &ret) == INVALID);
    }
    ULONG rel = 0xffff;
    CHECK(ex(107, (BYTE *)&rel, 4, NULL, 0, &ret) == SHORT_INFO && ret >= 8);
    ret = 0;
    CHECK(ex(175, q + 1, 8, NULL, 0, &ret) == TOO_SMALL && ret >= 32 && !(ret % 32));
    ret = 123;
    CHECK(ex(175, q + 1, 8, NULL, 0xffffffffu, &ret) == (LONG)0xc0000005 && ret == 123);
    ULONG a = 0, d = 0;
    memset(b, 0xab, sizeof(b));
    CHECK(family(&a, &d, NULL, NULL) == (ULONG)TOO_SMALL && a == 32 && d == 16);
    CHECK(family(&a, &d, (WCHAR *)p, (WCHAR *)(p + 32)) == 0);
    CHECK(!memcmp(p, L"Windows.Desktop", 32) && !memcmp(p + 32, L"Unknown", 16));
    CHECK(b[0] == 0xab && b[49] == 0xab);
    HANDLE initial = get_tx();
    HANDLE epoch = (HANDLE)(uintptr_t)0x12345678abcdef00ULL;
    CHECK(set_tx(epoch) == 1 && get_tx() == epoch);
    CHECK(set_tx(INVALID_HANDLE_VALUE) == 0 && get_tx() == epoch);
    CHECK(set_tx(initial) == 1 && get_tx() == initial);
    OSVERSIONINFOEXW v = {0};
    v.dwOSVersionInfoSize = sizeof(v);
    CHECK(version(&v) == 0 && v.dwMajorVersion == 10);
    ULONGLONG eq = mask(0, 2, 1);
    CHECK(eq == 8 && verify(&v, 2, eq) == 0 && verify(&v, 2, 0) == INVALID);
    v.dwMajorVersion++;
    CHECK(verify(&v, 2, eq) == MISMATCH);
    CHECK(GetLastError() == SENTINEL);
    return 0;
}

static int acl_checks(HMODULE ntdll) {
    BIND(create, LONG, RtlCreateAcl, BYTE *, ULONG, ULONG);
    BIND(valid, BYTE, RtlValidAcl, const BYTE *);
    BIND(first, BYTE, RtlFirstFreeAce, const BYTE *, BYTE **);
    BIND(get, LONG, RtlGetAce, const BYTE *, ULONG, BYTE **);
    BIND(add, LONG, RtlAddAce, BYTE *, ULONG, ULONG, const BYTE *, ULONG);
    BIND(remove_ace, LONG, RtlDeleteAce, BYTE *, ULONG);
    BIND(query, LONG, RtlQueryInformationAcl, const BYTE *, BYTE *, ULONG, ULONG);
    BIND(audit, LONG, RtlAddAuditAccessObjectAce, BYTE *, ULONG, ULONG, ULONG, const BYTE *, const BYTE *,
         const BYTE *, BYTE, BYTE);
    BIND(trust, LONG, RtlAddProcessTrustLabelAce, BYTE *, ULONG, ULONG, const BYTE *, BYTE, ULONG);
    BIND(mandatory, LONG, RtlAddMandatoryAce, BYTE *, ULONG, ULONG, ULONG, ULONG, const BYTE *);
    const BYTE world[] = {1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0};
    BYTE guid[33], raw[146], *acl = raw + 1, *p = NULL;
    memset(raw, 0x55, sizeof(raw));
    memset(guid + 1, 0x23, 16);
    memset(guid + 17, 0x34, 16);
    CHECK(create(acl, 144, 2) == 0 && valid(acl) == 1);
    CHECK(first(acl, &p) == 1 && p == acl + 8);
    CHECK(audit(acl, 3, 1, 5, guid + 1, guid + 17, world, 0, 1) == MISMATCH);
    CHECK(audit(acl, 4, 1, 5, guid + 1, guid + 17, world, 0, 1) == 0 && acl[0] == 4);
    CHECK(get(acl, 0, &p) == 0 && p == acl + 8);
    CHECK(get32(p) == 0x00388107 && get32(p + 4) == 5 && get32(p + 8) == 3);
    CHECK(!memcmp(p + 12, guid + 1, 32) && !memcmp(p + 44, world, sizeof(world)));
    CHECK(add(acl, 2, 0, p, 56) == INVALID && acl[4] == 1);
    CHECK(add(acl, 4, 0, p, 56) == 0 && acl[4] == 2 && !memcmp(p, p + 56, 56));
    CHECK(remove_ace(acl, 0) == 0 && acl[4] == 1);
    CHECK(remove_ace(acl, 1) == INVALID && acl[4] == 1);
    CHECK(trust(acl, 4, 0, world, 0x14, 0x321) == 0);
    CHECK(mandatory(acl, 4, 0, 1, 0x11, world) == 0);
    BYTE stats[14];
    memset(stats, 0x66, sizeof(stats));
    CHECK(query(acl, stats + 1, 12, 2) == 0 && get32(stats + 1) == 3);
    CHECK(get32(stats + 5) == 104 && get32(stats + 9) == 40);
    CHECK(stats[0] == 0x66 && stats[13] == 0x66);
    CHECK(first(acl, &p) == 1 && p == acl + 104);
    CHECK(raw[0] == 0x55 && raw[145] == 0x55);
    CHECK(valid(NULL) == 0 && valid(acl) == 1);
    return 0;
}

static int etw_checks(HMODULE ntdll) {
    BIND(activity, ULONG, EtwEventActivityIdControl, ULONG, BYTE *);
    BIND(reg, ULONG, EtwEventRegister, const BYTE *, void *, void *, ULONGLONG *);
    BIND(enabled, BYTE, EtwEventEnabled, ULONGLONG, const BYTE *);
    BIND(provider, BYTE, EtwEventProviderEnabled, ULONGLONG, BYTE, ULONGLONG);
    BIND(setinfo, ULONG, EtwEventSetInformation, ULONGLONG, ULONG, const BYTE *, ULONG);
    BIND(write_evt, ULONG, EtwEventWrite, ULONGLONG, const BYTE *, ULONG, const void *);
    BIND(write_ex, ULONG, EtwEventWriteEx, ULONGLONG, const BYTE *, ULONGLONG, ULONG, const BYTE *,
         const BYTE *, ULONG, const void *);
    BIND(write_str, ULONG, EtwEventWriteString, ULONGLONG, BYTE, ULONGLONG, const WCHAR *);
    BIND(unreg, ULONG, EtwEventUnregister, ULONGLONG);
    BYTE current[16], id[18], proof[16], desc[17] = {0}, registration[10];
    memset(id, 0x27, sizeof(id));
    memset(registration, 0x55, sizeof(registration));
    CHECK(activity(1, current) == 0 && activity(2, id + 1) == 0);
    CHECK(activity(1, proof) == 0 && !memcmp(proof, id + 1, 16));
    CHECK(activity(4, current) == 0 && !memcmp(current, id + 1, 16));
    CHECK(reg(NULL, NULL, NULL, (ULONGLONG *)(registration + 1)) == ERROR_INVALID_PARAMETER);
    CHECK(reg(id + 1, NULL, NULL, (ULONGLONG *)(registration + 1)) == 0);
    ULONGLONG h;
    memcpy(&h, registration + 1, 8);
    CHECK(h != 0 && registration[0] == 0x55 && registration[9] == 0x55);
    CHECK(enabled(h, desc + 1) == 0 && provider(h, 4, 0) == 0);
    BYTE traits[3] = {3, 0, 0};
    CHECK(setinfo(h, 2, traits, 3) == 0);
    CHECK(write_evt(h, desc + 1, 1, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(write_evt(h, desc + 1, 0, NULL) == 0);
    CHECK(write_ex(h, desc + 1, 0, 0, NULL, NULL, 0, NULL) == 0);
    CHECK(write_ex(h, desc + 1, 0, 4, NULL, NULL, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(write_str(h, 4, 0, L"test") == 0);
    CHECK(unreg(h) == 0 && unreg(h) == ERROR_INVALID_HANDLE);
    CHECK(write_evt(h, desc + 1, 0, NULL) == ERROR_INVALID_HANDLE);
    return 0;
}

static int unwind_checks(HMODULE ntdll) {
    BIND(unwind, void *, RtlVirtualUnwind, ULONG, ULONG64, ULONG64, void *, void *, void *, void *, void *);
    BYTE image[64], input[sizeof(CONTEXT) + 2], func[13], stack[9], out[18];
    CONTEXT ctx;
    memset(&ctx, 0, sizeof(ctx));
    memset(input, 0xa5, sizeof(input));
    memset(out, 0x5a, sizeof(out));
    memset(image, 0x90, sizeof(image));
    DWORD main_func[3] = {1, 16, 17}, chained[3] = {1, 16, 37};
    DWORD flags = 0x21, handler = 9, rva = 48;
    memcpy(func + 1, main_func, sizeof(main_func));
    memcpy(image + 17, &flags, 4);
    memcpy(image + 21, chained, sizeof(chained));
    memcpy(image + 37, &handler, 4);
    memcpy(image + 41, &rva, 4);
    ULONG64 caller = 0x123456789abcdef0ULL;
    memcpy(stack + 1, &caller, 8);
    ctx.Rip = (ULONG64)(image + 8);
    ctx.Rsp = (ULONG64)(stack + 1);
    ctx.Rbx = 0xabcd;
    memcpy(input + 1, &ctx, sizeof(ctx));
    void *result = unwind(1, (ULONG64)image, ctx.Rip, func + 1, input + 1, out + 1, out + 9, NULL);
    memcpy(&ctx, input + 1, sizeof(ctx));
    ULONG64 data, frame;
    memcpy(&data, out + 1, 8);
    memcpy(&frame, out + 9, 8);
    CHECK(result == image + 48 && data == (ULONG64)(image + 45) && frame == (ULONG64)(stack + 1));
    CHECK(ctx.Rip == caller && ctx.Rsp == (ULONG64)(stack + 9) && ctx.Rbx == 0xabcd);
    CHECK(input[0] == 0xa5 && input[sizeof(input) - 1] == 0xa5 && out[0] == 0x5a && out[17] == 0x5a);
    return 0;
}

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll);
    CHECK(query_checks(ntdll) == 0);
    CHECK(acl_checks(ntdll) == 0);
    CHECK(etw_checks(ntdll) == 0);
    CHECK(unwind_checks(ntdll) == 0);
    puts("PASS ntdll_native");
    return 0;
}
