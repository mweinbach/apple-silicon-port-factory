#undef _WIN32_WINNT
#include "check.h"

#define GET(mod, var, ret, symbol, ...)                                                               \
    ret(WINAPI *var)(__VA_ARGS__) = (ret(WINAPI *)(__VA_ARGS__))(void *)GetProcAddress(mod, #symbol); \
    CHECK(var)
#define ACCESS ((LONG)0xc0000005)
#define DENIED ((LONG)0xc0000022)
#define SHORT_LIST ((LONG)0xc0000023)
#define NO_IMPERSONATION_TOKEN ((LONG)0xc000005c)
#define GENERIC_NOT_MAPPED ((LONG)0xc00000e6)
typedef struct {
    USHORT len, max;
    WCHAR *buf;
} counted;

static DWORD read32(const void *p) {
    DWORD d;
    memcpy(&d, p, 4);
    return d;
}
static void write32(void *p, DWORD d) {
    memcpy(p, &d, 4);
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(nt && adv);
    GET(nt, format, LONG, RtlFormatCurrentUserKeyPath, counted *);
    GET(nt, release, void, RtlFreeUnicodeString, counted *);
    GET(nt, user_key, LONG, RtlOpenCurrentUser, ULONG, HANDLE *);
    GET(nt, create_sd, LONG, RtlCreateSecurityDescriptor, BYTE *, ULONG);
    GET(nt, set_owner, LONG, RtlSetOwnerSecurityDescriptor, BYTE *, const BYTE *, BYTE);
    GET(nt, set_group, LONG, RtlSetGroupSecurityDescriptor, BYTE *, const BYTE *, BYTE);
    GET(nt, set_acl, LONG, RtlSetDaclSecurityDescriptor, BYTE *, BYTE, const BYTE *, BYTE);
    GET(nt, create_acl, LONG, RtlCreateAcl, BYTE *, ULONG, ULONG);
    GET(nt, allow, LONG, RtlAddAccessAllowedAce, BYTE *, ULONG, ULONG, const BYTE *);
    GET(nt, access, LONG, NtAccessCheck, const BYTE *, HANDLE, ULONG, const GENERIC_MAPPING *, BYTE *,
        ULONG *, ULONG *, LONG *);
    GET(nt, privileges, LONG, NtPrivilegeCheck, HANDLE, BYTE *, BYTE *);
    GET(adv, token, BOOL, OpenProcessToken, HANDLE, DWORD, HANDLE *);
    GET(adv, duplicate, BOOL, DuplicateToken, HANDLE, DWORD, HANDLE *);
    GET(adv, info, BOOL, GetTokenInformation, HANDLE, DWORD, BYTE *, DWORD, DWORD *);
    GET(adv, text, BOOL, ConvertSidToStringSidW, const BYTE *, WCHAR **);
    GET(adv, close_key, LONG, RegCloseKey, HANDLE);

    HANDLE primary, ident, key;
    CHECK(token(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &primary));
    CHECK(duplicate(primary, SecurityIdentification, &ident));
    BYTE user[128];
    DWORD n;
    CHECK(info(primary, TokenUser, user, sizeof(user), &n));
    BYTE *sid;
    memcpy(&sid, user, sizeof(sid));
    WCHAR *sid_text;
    CHECK(text(sid, &sid_text));
    BYTE dst[18];
    memset(dst, 0xad, sizeof(dst));
    counted desc;
    CHECK(format((counted *)(dst + 1)) == 0);
    memcpy(&desc, dst + 1, sizeof(desc));
    static const WCHAR prefix[] = L"\\Registry\\User\\";
    CHECK(desc.len == sizeof(prefix) - 2 + 2 * wcslen(sid_text) && desc.max == desc.len + 2);
    CHECK(!memcmp(desc.buf, prefix, sizeof(prefix) - 2));
    CHECK(!wcscmp(desc.buf + sizeof(prefix) / 2 - 1, sid_text));
    CHECK(!LocalFree(sid_text));
    release((counted *)(dst + 1));
    memcpy(&desc, dst + 1, sizeof(desc));
    CHECK(!desc.buf && dst[0] == 0xad && dst[17] == 0xad);
    CHECK(format(NULL) == ACCESS);
    CHECK(user_key(KEY_READ, &key) == 0 && key && (uintptr_t)key != 0x80000001);
    CHECK(close_key(key) == 0);

    BYTE raw[42], list[66];
    BYTE *sd = raw + 1, *acl = list + 1;
    CHECK(create_sd(sd, 1) == 0 && set_owner(sd, sid, 0) == 0 && set_group(sd, sid, 0) == 0);
    CHECK(create_acl(acl, 64, 2) == 0 && allow(acl, 2, 1, sid) == 0 && set_acl(sd, 1, acl, 0) == 0);
    BYTE bytes[46];
    memset(bytes, 0xaa, sizeof(bytes));
    BYTE *priv = bytes + 1;
    ULONG *sz = (ULONG *)(priv + 32);
    ULONG *granted = (ULONG *)(priv + 36);
    LONG *decision = (LONG *)(priv + 40);
    GENERIC_MAPPING mapping = {1, 2, 4, 7};
    SetLastError(0xabcdbd);
    write32(sz, 32);
    CHECK(access(sd, primary, 1, &mapping, priv, sz, granted, decision) == NO_IMPERSONATION_TOKEN);
    CHECK(access(sd, ident, GENERIC_READ, &mapping, priv, sz, granted, decision) == GENERIC_NOT_MAPPED);
    write32(sz, 19);
    CHECK(access(sd, ident, 1, &mapping, priv, sz, granted, decision) == SHORT_LIST);
    CHECK(read32(sz) == 20 && read32(granted) == 0xaaaaaaaa && read32(decision) == 0xaaaaaaaa);
    CHECK(access(sd, ident, 1, &mapping, priv, sz, granted, decision) == 0);
    CHECK(read32(granted) == 1 && read32(decision) == 0 && read32(priv) == 0);
    CHECK(access(sd, ident, 2, &mapping, priv, sz, granted, decision) == 0);
    CHECK(!read32(granted) && (LONG)read32(decision) == DENIED);
    CHECK(bytes[0] == 0xaa && bytes[45] == 0xaa);
    BYTE flag[] = {0xbb, 0xbb, 0xbb};
    write32(priv, 2);
    write32(priv + 4, 0);
    write32(priv + 8, 23);
    write32(priv + 12, 0);
    write32(priv + 16, 2);
    write32(priv + 20, 23);
    write32(priv + 24, 1);
    write32(priv + 28, 3);
    CHECK(privileges(ident, priv, flag + 1) == 0 && flag[1] == 1);
    CHECK(read32(priv + 16) == 0x80000002 && read32(priv + 28) == 3);
    write32(priv + 4, 1);
    CHECK(privileges(ident, priv, flag + 1) == 0 && flag[1] == 0);
    CHECK(flag[0] == 0xbb && flag[2] == 0xbb);
    CHECK(GetLastError() == 0xabcdbd);
    CHECK(CloseHandle(ident) && CloseHandle(primary));
    puts("PASS ntdll_user_security");
    return 0;
}
