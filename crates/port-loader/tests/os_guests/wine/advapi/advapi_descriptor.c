// Guest-only security descriptors. Exercise GetProcAddress, the 11-pointer
// call through MakeAbsoluteSD, and unaligned Win64 descriptor addresses.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(symbol)                                                      \
    __typeof__(&symbol) p##symbol = (void *)GetProcAddress(adv, #symbol); \
    CHECK(p##symbol != NULL)

_Static_assert(sizeof(SECURITY_DESCRIPTOR) == 40, "absolute descriptor");
_Static_assert(sizeof(SECURITY_DESCRIPTOR_RELATIVE) == 20, "relative descriptor");
_Static_assert(sizeof(SECURITY_DESCRIPTOR_CONTROL) == 2, "control");
_Static_assert(sizeof(BOOL) == 4, "boolean result");

// The upper bits of the mask and set registers are undefined on Win64.
__attribute__((naked)) static BOOL control_wide(void *sd, DWORD mask, DWORD bits, void *entry) {
    __asm__("jmp *%r9");
}

int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv);
    BIND(GetPrivateObjectSecurity);
    BIND(InitializeSecurityDescriptor);
    BIND(GetSecurityDescriptorControl);
    BIND(GetSecurityDescriptorGroup);
    BIND(GetSecurityDescriptorOwner);
    BIND(GetSecurityDescriptorDacl);
    BIND(GetSecurityDescriptorSacl);
    BIND(GetSecurityDescriptorLength);
    BIND(IsValidSecurityDescriptor);
    BIND(SetSecurityDescriptorControl);
    BIND(SetSecurityDescriptorGroup);
    BIND(SetSecurityDescriptorOwner);
    BIND(SetSecurityDescriptorDacl);
    BIND(SetSecurityDescriptorSacl);
    BIND(MakeSelfRelativeSD);
    BIND(MakeAbsoluteSD);

    BYTE sd_bytes[42], packed[70], result[90];
    void *sd = sd_bytes + 1;
    BYTE *rel = packed + 1, *abs = result + 1;
    BYTE owner[] = {1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0};
    BYTE group[] = {1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 33, 2, 0, 0};
    BYTE dacl[] = {4, 0, 12, 0, 0, 0, 0, 0, 0xda, 0xca, 0xfe, 0x42};
    BYTE sacl[] = {2, 0, 8, 0, 0, 0, 0, 0};

    memset(sd_bytes, 0x55, sizeof(sd_bytes));
    memset(packed, 0x55, sizeof(packed));
    memset(result, 0x55, sizeof(result));
    CHECK(!pInitializeSecurityDescriptor(sd, 2) && GetLastError() == ERROR_UNKNOWN_REVISION);
    CHECK(pInitializeSecurityDescriptor(sd, 1));
    CHECK(sd_bytes[0] == 0x55 && sd_bytes[41] == 0x55);
    CHECK(!pSetSecurityDescriptorControl(sd, SE_SELF_RELATIVE, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(control_wide(sd, 0xbeef1000, 0xcafe1000, (void *)pSetSecurityDescriptorControl));
    CHECK(pSetSecurityDescriptorOwner(sd, owner, TRUE));
    CHECK(pSetSecurityDescriptorGroup(sd, group, FALSE));
    CHECK(pSetSecurityDescriptorDacl(sd, TRUE, (PACL)dacl, TRUE));
    CHECK(pSetSecurityDescriptorSacl(sd, TRUE, (PACL)sacl, FALSE));
    CHECK(pGetSecurityDescriptorLength(sd) == 88);

    DWORD bytes = 0;
    CHECK(!pMakeSelfRelativeSD(sd, NULL, &bytes));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && bytes == 68);
    CHECK(pMakeSelfRelativeSD(sd, rel, &bytes));
    CHECK(packed[0] == 0x55 && packed[69] == 0x55);
    CHECK(pIsValidSecurityDescriptor(rel) && pGetSecurityDescriptorLength(rel) == 68);
    SECURITY_DESCRIPTOR_CONTROL flags = 0;
    DWORD revision = 0;
    CHECK(pGetSecurityDescriptorControl(rel, &flags, &revision));
    CHECK(revision == 1 && flags == 0x901d);
    CHECK(!pSetSecurityDescriptorGroup(rel, NULL, FALSE));
    CHECK(GetLastError() == ERROR_INVALID_SECURITY_DESCR);

    DWORD n = 0, d = 0, s = 0, o = 0, g = 0;
    CHECK(!pMakeAbsoluteSD(rel, NULL, &n, NULL, &d, NULL, &s, NULL, &o, NULL, &g));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(n == 40 && d == 12 && s == 8 && o == 12 && g == 16);
    BYTE *dp = abs + 40, *sp = abs + 52, *op = abs + 60, *gp = abs + 72;
    CHECK(pMakeAbsoluteSD(rel, abs, &n, (PACL)dp, &d, (PACL)sp, &s, op, &o, gp, &g));
    CHECK(result[0] == 0x55 && result[89] == 0x55);
    CHECK(!memcmp(dp, dacl, d) && !memcmp(sp, sacl, s));
    CHECK(!memcmp(op, owner, o) && !memcmp(gp, group, g));

    BOOL present = FALSE, def = FALSE;
    PSID sid;
    PACL acl;
    CHECK(pGetSecurityDescriptorOwner(abs, &sid, &def) && sid == op && def == TRUE);
    CHECK(pGetSecurityDescriptorGroup(abs, &sid, &def) && sid == gp && def == FALSE);
    CHECK(pGetSecurityDescriptorDacl(abs, &present, &acl, &def));
    CHECK(present == TRUE && acl == (PACL)dp && def == TRUE);
    CHECK(pGetSecurityDescriptorSacl(abs, &present, &acl, &def));
    CHECK(present == TRUE && acl == (PACL)sp && def == FALSE);
    DWORD filtered = 0;
    CHECK(!pGetPrivateObjectSecurity(abs, GROUP_SECURITY_INFORMATION, NULL, 0, &filtered));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && filtered == 36);
    CHECK(pGetPrivateObjectSecurity(abs, GROUP_SECURITY_INFORMATION, rel, 36, &filtered));
    CHECK(pGetSecurityDescriptorLength(rel) == 36);
    CHECK(pGetSecurityDescriptorGroup(rel, &sid, &def) && !memcmp(sid, group, g));
    CHECK(pGetSecurityDescriptorOwner(rel, &sid, &def) && sid == NULL);
    CHECK(FreeLibrary(adv));
    puts("PASS advapi_descriptor");
    return 0;
}
