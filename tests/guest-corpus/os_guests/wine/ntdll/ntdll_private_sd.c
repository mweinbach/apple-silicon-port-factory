// Caller-owned descriptor transforms. Only the guest process pseudo-token
// is read, and no descriptor is applied to an operating system object.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(symbol, ...)                                                    \
    LONG(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(nt, #symbol); \
    CHECK(symbol != NULL)
#define BUFFER_TOO_SMALL ((LONG)0xc0000023)
#define INVALID_PARAMETER ((LONG)0xc000000d)
typedef const BYTE *input;
typedef BYTE **output;

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    BIND(RtlNewSecurityObject, input, input, output, BYTE, HANDLE, input);
    BIND(RtlNewSecurityObjectEx, input, input, output, input, BYTE, DWORD, HANDLE, input);
    BIND(RtlNewSecurityObjectWithMultipleInheritance, input, input, output, const input *, DWORD, BYTE, DWORD,
         HANDLE, input);
    BIND(RtlNewInstanceSecurityObject, BYTE, BYTE, const ULONGLONG *, ULONGLONG *, input, input, output, BYTE,
         HANDLE, input);
    BIND(RtlQuerySecurityObject, input, DWORD, BYTE *, DWORD, DWORD *);
    BIND(RtlSetSecurityObject, DWORD, input, output, input, HANDLE);
    BIND(RtlConvertToAutoInheritSecurityObject, input, input, output, input, BYTE, input);
    BIND(RtlDeleteSecurityObject, output);
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    CHECK(net);
    LONG (WINAPI *delete_private)(output) = (void *)GetProcAddress(net, "NetpDeleteSecurityObject");
    CHECK(delete_private);
    BIND(RtlCreateSecurityDescriptor, BYTE *, DWORD);
    BIND(RtlSetGroupSecurityDescriptor, BYTE *, input, BYTE);
    BIND(RtlSetDaclSecurityDescriptor, BYTE *, BYTE, input, BYTE);
    BIND(RtlGetDaclSecurityDescriptor, input, BYTE *, output, BYTE *);

    HANDLE token = (HANDLE)(INT_PTR)-4;
    const DWORD generic[4] = {0x100, 0x200, 0x400, 0x700};
    const BYTE group[16] = {1, 2, 0, 0, 0, 0, 0, 5, 12, 0, 0, 0, 34, 0, 0, 0};
    BYTE buffer[86], map[18], raw[10], source[42];
    memset(raw, 0xaa, sizeof(raw));
    memset(map, 0xbb, sizeof(map));
    memset(buffer, 0xcc, sizeof(buffer));
    memcpy(map + 1, generic, 16);
    output slot = (output)(void *)(raw + 1);
    SetLastError(0x3197);
    CHECK(RtlNewSecurityObject(NULL, NULL, slot, 0, token, NULL) == INVALID_PARAMETER);
    CHECK(RtlNewSecurityObject(NULL, NULL, slot, 0, NULL, map + 1) == (LONG)0xc000007c);
    for (int i = 0; i < 10; i++)
        CHECK(raw[i] == 0xaa);
    CHECK(!RtlNewSecurityObject(NULL, NULL, slot, 0, token, map + 1));
    BYTE *first = NULL, *result = NULL;
    memcpy(&first, raw + 1, 8);
    CHECK(first && first[0] == 1 && (first[3] & 0x80));
    CHECK(!RtlCreateSecurityDescriptor(source + 1, 1));
    CHECK(RtlSetSecurityObject(2, source + 1, slot, map + 1, NULL) == (LONG)0xc000005b);
    memcpy(&result, raw + 1, 8);
    CHECK(result == first);
    CHECK(!RtlSetGroupSecurityDescriptor(source + 1, group, 0));
    CHECK(!RtlSetSecurityObject(2, source + 1, slot, map + 1, NULL));
    memcpy(&result, raw + 1, 8);
    CHECK(result && result != first);
    DWORD need = 0;
    CHECK(RtlQuerySecurityObject(result, 2, NULL, 0xffffffff, &need) == BUFFER_TOO_SMALL && need == 36);
    CHECK(RtlQuerySecurityObject(result, 2, buffer + 1, 35, &need) == BUFFER_TOO_SMALL && need == 36);
    for (int i = 0; i < 86; i++)
        CHECK(buffer[i] == 0xcc);
    CHECK(!RtlQuerySecurityObject(result, 2, buffer + 1, 84, &need) && need == 36);
    CHECK(buffer[1] == 1 && buffer[4] == 0x80 && buffer[9] == 20);
    CHECK(!memcmp(buffer + 21, group, 16) && buffer[0] == 0xcc && buffer[37] == 0xcc);
    CHECK(!delete_private(slot));
    CHECK(!memcmp(raw + 1, &result, 8));
    CHECK(raw[0] == 0xaa && raw[9] == 0xaa && map[0] == 0xbb && map[17] == 0xbb);
    CHECK(GetLastError() == 0x3197);
    CHECK(FreeLibrary(net));

    BYTE ids[18];
    memset(ids, 0x43, sizeof(ids));
    ULONGLONG *old_id = (ULONGLONG *)(void *)(ids + 1);
    ULONGLONG *new_id = (ULONGLONG *)(void *)(ids + 9);
    result = NULL;
    CHECK(!RtlNewInstanceSecurityObject(1, 0, old_id, new_id, NULL, NULL, &result, 0, token, map + 1));
    CHECK(result && !RtlDeleteSecurityObject(&result));
    memcpy(ids + 1, ids + 9, 8);
    CHECK(!RtlNewInstanceSecurityObject(0, 0, old_id, new_id, NULL, NULL, &result, 0, token, map + 1));
    CHECK(!result && !memcmp(ids + 1, ids + 9, 8));
    CHECK(!RtlNewInstanceSecurityObject(0, 1, old_id, new_id, NULL, NULL, &result, 0, token, map + 1));
    CHECK(result && !RtlDeleteSecurityObject(&result) && ids[0] == 0x43 && ids[17] == 0x43);

    BYTE acl[48] = {4, 0, 48, 0, 1, 0, 0, 0, 5, 3, 40, 0, 0x20, 0, 0, 0x80, 2};
    const BYTE sid[12] = {1, 1, 0, 0, 0, 0, 0, 5, 42, 0, 0, 0};
    BYTE target[16], other[16];
    memset(target, 0x3c, 16);
    memset(other, 0x6a, 16);
    memcpy(acl + 20, target, 16);
    memcpy(acl + 36, sid, 12);
    CHECK(!RtlCreateSecurityDescriptor(source + 1, 1));
    CHECK(!RtlSetDaclSecurityDescriptor(source + 1, 1, acl, 0));
    input types[2] = {other, target};
    BYTE list[18];
    memcpy(list + 1, types, 16);
    CHECK(RtlNewSecurityObjectWithMultipleInheritance(source + 1, NULL, &result, NULL, 1, 0, 1, token,
                                                      map + 1) == INVALID_PARAMETER);
    for (int n = 0; n < 3; n++) {
        if (n == 0)
            CHECK(!RtlNewSecurityObjectEx(source + 1, NULL, &result, target, 0, 1, token, map + 1));
        else
            CHECK(!RtlNewSecurityObjectWithMultipleInheritance(
                source + 1, NULL, &result, (const input *)(void *)(list + 1), n, 0, 1, token, map + 1));
        BYTE present = 0, def = 0, *dacl = NULL;
        CHECK(!RtlGetDaclSecurityDescriptor(result, &present, &dacl, &def) && present && dacl);
        if (n == 1)
            CHECK(def && !dacl[4]);
        else {
            CHECK(!def && dacl[4] == 1 && dacl[9] == 0x10 && dacl[12] == 0x20 && dacl[13] == 1);
            CHECK(!memcmp(dacl + 20, target, 16));
            BYTE *converted = NULL;
            CHECK(!RtlConvertToAutoInheritSecurityObject(source + 1, result, &converted, target, 0, map + 1));
            CHECK(converted && converted != result && (converted[3] & 0x14) == 4);
            CHECK(!RtlDeleteSecurityObject(&converted));
        }
        CHECK(!RtlDeleteSecurityObject(&result));
    }
    CHECK(acl[9] == 3 && acl[15] == 0x80);
    puts("PASS ntdll_private_sd");
    return 0;
}
