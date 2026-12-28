// The eleven-pointer absolute conversion exercises all three Win64 stack
// positions after Darwin's eight integer argument registers. Guest data only.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(dll, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(dll, #symbol); \
    CHECK(symbol != NULL)

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    BIND(nt, LONG, RtlCreateSecurityDescriptor, BYTE *, DWORD);
    BIND(nt, LONG, RtlSetOwnerSecurityDescriptor, BYTE *, const BYTE *, BYTE);
    BIND(nt, LONG, RtlSetGroupSecurityDescriptor, BYTE *, const BYTE *, BYTE);
    BIND(nt, LONG, RtlGetOwnerSecurityDescriptor, const BYTE *, BYTE **, BYTE *);
    BIND(nt, LONG, RtlGetGroupSecurityDescriptor, const BYTE *, BYTE **, BYTE *);
    BIND(nt, BYTE, RtlValidRelativeSecurityDescriptor, const BYTE *, DWORD, DWORD);
    BIND(nt, DWORD, RtlLengthSecurityDescriptor, const BYTE *);
    BIND(nt, LONG, RtlMakeSelfRelativeSD, const BYTE *, BYTE *, DWORD *);
    BIND(nt, LONG, RtlAbsoluteToSelfRelativeSD, const BYTE *, BYTE *, DWORD *);
    BIND(nt, LONG, RtlSelfRelativeToAbsoluteSD, const BYTE *, BYTE *, DWORD *, BYTE *, DWORD *, BYTE *,
         DWORD *, BYTE *, DWORD *, BYTE *, DWORD *);

    const BYTE owner[] = {1, 1, 0, 0, 0, 0, 0, 5, 42, 0, 0, 0};
    const BYTE group[] = {1, 2, 0, 0, 0, 0, 0, 5, 12, 0, 0, 0, 34, 0, 0, 0};
    BYTE source[42], relative[50], target[42], new_owner[14], new_group[18];
    BYTE flags[4] = {0xab, 0xab, 0xab, 0xab};
    BYTE *value = NULL;
    DWORD size = 0, abs_size = 0, dacl_size = 0, sacl_size = 0, owner_size = 0, group_size = 0;
    memset(source, 0xab, sizeof(source));
    memset(relative, 0xab, sizeof(relative));
    memset(target, 0xab, sizeof(target));
    memset(new_owner, 0xab, sizeof(new_owner));
    memset(new_group, 0xab, sizeof(new_group));
    CHECK(RtlCreateSecurityDescriptor(source + 1, 2) == (LONG)0xc0000058);
    CHECK(source[1] == 0xab);
    CHECK(!RtlCreateSecurityDescriptor(source + 1, 1));
    CHECK(!RtlSetOwnerSecurityDescriptor(source + 1, owner, 1));
    CHECK(!RtlSetGroupSecurityDescriptor(source + 1, group, 0));
    CHECK(RtlLengthSecurityDescriptor(source + 1) == 68);
    CHECK(RtlMakeSelfRelativeSD(source + 1, NULL, &size) == (LONG)0xc0000023);
    CHECK(size == 48);
    CHECK(!RtlAbsoluteToSelfRelativeSD(source + 1, relative + 1, &size));
    CHECK(RtlValidRelativeSecurityDescriptor(relative + 1, size, 3) == 1);
    CHECK(!RtlValidRelativeSecurityDescriptor(relative + 1, size - 1, 3));
    CHECK(RtlAbsoluteToSelfRelativeSD(relative + 1, NULL, &size) == (LONG)0xc00000e7);
    CHECK(RtlSelfRelativeToAbsoluteSD(relative + 1, NULL, &abs_size, NULL, &dacl_size, NULL, &sacl_size, NULL,
                                      &owner_size, NULL, &group_size) == (LONG)0xc0000023);
    CHECK(abs_size == 40 && !dacl_size && !sacl_size && owner_size == 12 && group_size == 16);
    CHECK(!RtlSelfRelativeToAbsoluteSD(relative + 1, target + 1, &abs_size, NULL, &dacl_size, NULL,
                                       &sacl_size, new_owner + 1, &owner_size, new_group + 1, &group_size));
    CHECK(!RtlGetOwnerSecurityDescriptor(target + 1, &value, flags + 1));
    CHECK(value == new_owner + 1 && !memcmp(value, owner, sizeof(owner)));
    CHECK(!RtlGetGroupSecurityDescriptor(target + 1, &value, flags + 2));
    CHECK(value == new_group + 1 && !memcmp(value, group, sizeof(group)));
    CHECK(flags[0] == 0xab && flags[1] == 1 && flags[2] == 0 && flags[3] == 0xab);
    CHECK(source[0] == 0xab && source[41] == 0xab && relative[0] == 0xab && relative[49] == 0xab);
    CHECK(target[0] == 0xab && target[41] == 0xab);
    CHECK(new_owner[0] == 0xab && new_owner[13] == 0xab && new_group[0] == 0xab && new_group[17] == 0xab);
    puts("PASS ntdll_descriptor");
    return 0;
}
