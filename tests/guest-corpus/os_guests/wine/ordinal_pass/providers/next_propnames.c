#undef _WIN32_WINNT
#include "check.h"

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    ULONG (WINAPI *encode)(const GUID *, WCHAR *) =
        (void *)GetProcAddress(nt, "RtlGuidToPropertySetName");
    LONG (WINAPI *decode)(ULONG, const WCHAR *, GUID *) =
        (void *)GetProcAddress(nt, "RtlPropertySetNameToGuid");
    CHECK(encode && decode);
    const GUID id = {0x13a, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    WCHAR name[28];
    GUID result = {0};
    CHECK(encode(&id, name) == 27);
    CHECK(!memcmp(name, L"\0050jaaaaaaAaaaaadaAaaaaaaaGc", sizeof(name)));
    name[2] = L'J';
    name[27] = L'!';
    CHECK(decode(27, name, &result) == 0 && !memcmp(&result, &id, sizeof(id)));
    name[26] = L'z'; /* nonzero padding bits */
    CHECK(decode(27, name, &result) == (LONG)0xc000000d);
    CHECK(!memcmp(&result, &id, sizeof(id)));
    CHECK(decode(19, L"\005summaryinformation", &result) == 0);
    CHECK(result.Data1 == 0xf29f85e0 && encode(&result, name) == 19);
    CHECK(!wcscmp(name, L"\005SummaryInformation"));
    CHECK(decode(20, name, &result) == (LONG)0xc000000d);
    puts("PASS next_propnames");
    return 0;
}
