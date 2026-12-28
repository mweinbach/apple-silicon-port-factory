// Memory-only guest security descriptors, message-only font properties
// and a normal module reference for a virtual in-process class.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <wingdi.h>
#include <winuser.h>
#define ORD(l, n) ((void *)GetProcAddress(l, MAKEINTRESOURCEA(n)))
#define LOAD(lib, proc)                                             \
    __typeof__(&proc) p##proc = (void *)GetProcAddress(lib, #proc); \
    CHECK(p##proc)
typedef struct {
    SID_IDENTIFIER_AUTHORITY authority;
    DWORD group, user, kind;
    BOOL inherit;
    DWORD mask, flags, inherited;
} Permission;
_Static_assert(sizeof(Permission) == 36, "shell permission layout");
typedef PSECURITY_DESCRIPTOR(WINAPI *MakeDescriptor)(const Permission **, int);
typedef HWND(WINAPI *MakeWorker)(WNDPROC, HWND, DWORD, DWORD, HMENU, LONG_PTR);

static int descriptor(HMODULE lib, HMODULE sec) {
    MakeDescriptor build = ORD(lib, 475);
    CHECK(build && !GetProcAddress(lib, "#475") && !GetProcAddress(lib, "GetShellSecurityDescriptor"));
    LOAD(sec, GetSecurityDescriptorControl);
    LOAD(sec, GetSecurityDescriptorDacl);
    LOAD(sec, IsValidSecurityDescriptor);
    LOAD(sec, IsValidAcl);
    LOAD(sec, GetAce);
    LOAD(sec, GetAclInformation);
    Permission self = {SECURITY_NULL_SID_AUTHORITY, 0, 0, ACCESS_ALLOWED_ACE_TYPE, FALSE, GENERIC_ALL, 0, 0};
    Permission any = {SECURITY_WORLD_SID_AUTHORITY,
                      0,
                      0,
                      ACCESS_DENIED_ACE_TYPE,
                      TRUE,
                      GENERIC_WRITE,
                      0x52abe0be,
                      GENERIC_READ};
    Permission group = {SECURITY_NT_AUTHORITY, 32, 545, ACCESS_ALLOWED_ACE_TYPE, FALSE, 1, 0, 0};
    BYTE row[38], table[26];
    memset(row, 0xba, sizeof(row));
    memset(table, 0xd5, sizeof(table));
    memcpy(row + 1, &any, sizeof(any));
    const Permission *items[] = {&self, (Permission *)(row + 1), &group};
    memcpy(table + 1, items, sizeof(items));
    CHECK(!build(NULL, 3) && !build((const Permission **)(table + 1), 0));
    PSECURITY_DESCRIPTOR result = build((const Permission **)(table + 1), 3);
    CHECK(result && pIsValidSecurityDescriptor(result));
    DWORD rev = 0;
    SECURITY_DESCRIPTOR_CONTROL control = 0;
    CHECK(pGetSecurityDescriptorControl(result, &control, &rev) && rev == 1 && control == SE_DACL_PRESENT);
    PACL acl = NULL;
    BOOL present = FALSE, def = TRUE;
    CHECK(pGetSecurityDescriptorDacl(result, &present, &acl, &def) && present && !def);
    CHECK((BYTE *)acl == (BYTE *)result + sizeof(SECURITY_DESCRIPTOR) && pIsValidAcl(acl));
    ACL_SIZE_INFORMATION info;
    CHECK(pGetAclInformation(acl, &info, sizeof(info), AclSizeInformation));
    CHECK(info.AceCount == 4 && !info.AclBytesFree);
    const BYTE kinds[] = {0, 1, 1, 0}, flags[] = {0, 0, 0xbe, 0};
    const DWORD masks[] = {GENERIC_ALL, GENERIC_WRITE, GENERIC_READ, 1};
    for (DWORD i = 0; i < 4; i++) {
        ACCESS_ALLOWED_ACE *ace = NULL;
        CHECK(pGetAce(acl, i, (void **)&ace) && ace);
        CHECK(ace->Header.AceType == kinds[i] && ace->Header.AceFlags == flags[i] && ace->Mask == masks[i]);
        SID *sid = (SID *)&ace->SidStart;
        CHECK(sid->Revision == 1);
        if (i == 3) {
            CHECK(sid->SubAuthorityCount == 2 && sid->IdentifierAuthority.Value[5] == 5);
            DWORD rids[2];
            memcpy(rids, &sid->SubAuthority, sizeof(rids));
            CHECK(rids[0] == 32 && rids[1] == 545);
        }
    }
    CHECK(row[0] == 0xba && row[37] == 0xba && table[0] == 0xd5 && table[25] == 0xd5);
    CHECK(!LocalFree(result));
    group.kind = 7;
    CHECK(!build(items, 3));
    return 0;
}
static int dialog_font(HMODULE lib, HMODULE ui, HMODULE gdi) {
    HANDLE(WINAPI * remove_font)(HWND) = ORD(lib, 221);
    MakeWorker worker = ORD(lib, 278);
    CHECK(remove_font && worker && !GetProcAddress(lib, "SHRemoveDefaultDialogFont"));
    LOAD(gdi, CreateFontW);
    LOAD(gdi, GetObjectType);
    LOAD(ui, SetPropA);
    LOAD(ui, GetPropA);
    LOAD(ui, DestroyWindow);
    HWND hwnd = worker(NULL, HWND_MESSAGE, 0, 0, NULL, 0);
    CHECK(hwnd && !remove_font(hwnd));
    HFONT font = pCreateFontW(-14, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, NULL);
    CHECK(font && pGetObjectType(font) == OBJ_FONT);
    CHECK(pSetPropA(hwnd, "PropDlgFont", font));
    CHECK(remove_font(hwnd) == font && !pGetObjectType(font) && !pGetPropA(hwnd, "PropDlgFont"));
    CHECK(!remove_font(hwnd));
    CHECK(pDestroyWindow(hwnd));
    return 0;
}
static int pin(HMODULE lib, HMODULE sec) {
    static const GUID cls = {0x7528415a, 0x9dee, 0x4c18, {0x9a, 0xe7, 0x10, 0x37, 0xda, 0x33, 0x44, 0x8d}};
    static const WCHAR keyname[] = L"CLSID\\{7528415A-9DEE-4C18-9AE7-1037DA33448D}";
    static const WCHAR module[] = L"shlwapi.dll";
    HMODULE(WINAPI * load)(REFGUID) = ORD(lib, 236);
    CHECK(load && !GetProcAddress(lib, "SHPinDllOfCLSID"));
    LOAD(sec, RegCreateKeyExW);
    LOAD(sec, RegSetValueExW);
    LOAD(sec, RegCloseKey);
    LOAD(sec, RegDeleteTreeW);
    CHECK(!load(NULL) && !load(&cls));
    HKEY key = NULL, child = NULL;
    DWORD disp = 0;
    CHECK(!pRegCreateKeyExW(HKEY_CLASSES_ROOT, keyname, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                            &key, &disp));
    CHECK(disp == REG_CREATED_NEW_KEY);
    CHECK(!pRegCreateKeyExW(key, L"InprocServer32", 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                            &child, &disp));
    CHECK(!pRegSetValueExW(child, NULL, 0, REG_SZ, (const BYTE *)module, sizeof(module)));
    CHECK(!pRegCloseKey(child) && !pRegCloseKey(key));
    BYTE packed[18] = {0};
    memcpy(packed + 1, &cls, 16);
    HMODULE got = load((REFGUID)(packed + 1));
    CHECK(!pRegDeleteTreeW(HKEY_CLASSES_ROOT, keyname));
    CHECK(got == lib && FreeLibrary(got) && GetModuleHandleW(module) == lib);
    CHECK(!load(&cls));
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE lib = LoadLibraryW(L"shlwapi.dll"), sec = LoadLibraryW(L"advapi32.dll");
    HMODULE ui = LoadLibraryW(L"user32.dll"), gd = LoadLibraryW(L"gdi32.dll");
    CHECK(lib && sec && ui && gd);
    CHECK(!descriptor(lib, sec));
    CHECK(!dialog_font(lib, ui, gd));
    CHECK(!pin(lib, sec));
    puts("PASS shell_ordinals");
    return 0;
}
