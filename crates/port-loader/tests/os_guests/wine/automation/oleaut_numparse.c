// Standalone guest. Add crates/port-loader/tests/os_guests to the include path.
#undef _WIN32_WINNT
#include "check.h"

int main(void) {
    HMODULE module = LoadLibraryW(L"oleaut32.dll");
    CHECK(module);
    HRESULT(WINAPI * parse)(const WCHAR *, LCID, ULONG, void *, BYTE *) =
        (void *)GetProcAddress(module, "VarParseNumFromStr");
    HRESULT(WINAPI * make)(const void *, const BYTE *, ULONG, void *) =
        (void *)GetProcAddress(module, "VarNumFromParseNum");
    HRESULT(WINAPI * months)(LCID, WCHAR ***) = (void *)GetProcAddress(module, "GetAltMonthNames");
    CHECK(parse && (void *)parse == (void *)GetProcAddress(module, MAKEINTRESOURCEA(46)));
    CHECK(make && (void *)make == (void *)GetProcAddress(module, MAKEINTRESOURCEA(47)));
    CHECK(months && (void *)months == (void *)GetProcAddress(module, MAKEINTRESOURCEA(332)));

    // The digit buffer is the fifth Win64 argument. Exercise odd addresses
    // for all other caller-owned storage and preserve surrounding bytes.
    BYTE input[40] = {0}, fields[26], digits[9], output[26];
    LONG np[6] = {8, 0x1fff};
    const WCHAR num[] = L"($1,234.50)";
    memcpy(input + 1, num, sizeof(num));
    memset(fields, 0xa5, sizeof(fields));
    memset(output, 0xa5, sizeof(output));
    memset(digits, 0xa5, sizeof(digits));
    memcpy(fields + 1, np, sizeof(np));
    CHECK(parse((WCHAR *)(input + 1), 0x409, 0x80000000, fields + 1, digits) == S_OK);
    memcpy(np, fields + 1, sizeof(np));
    CHECK(np[0] == 5 && np[1] == 0x1fff && np[2] == 0x10780 && np[3] == 11 && np[4] == 0 && np[5] == -1);
    CHECK(!memcmp(digits, "\1\2\3\4\5", 5) && digits[8] == 0xa5);
    CHECK(fields[0] == 0xa5 && fields[25] == 0xa5);
    CHECK(make(fields + 1, digits, 1u << 6, output + 1) == S_OK);
    int64_t cy;
    memcpy(&cy, output + 9, sizeof(cy));
    CHECK(output[1] == 6 && output[2] == 0 && cy == -12345000);
    CHECK(output[0] == 0xa5 && output[25] == 0xa5);
    CHECK(make(fields + 1, digits, 1u << 17, output + 1) == DISP_E_OVERFLOW);
    CHECK(parse(L"1e+", 0x409, 0, fields + 1, digits) == DISP_E_TYPEMISMATCH);

    WCHAR **ptr = NULL, **again = NULL;
    CHECK(months(0x415, &ptr) == S_OK && ptr && !ptr[12] && !wcscmp(ptr[0], L"stycznia"));
    CHECK(months(0x415, &again) == S_OK && ptr == again);
    CHECK(months(0x409, &again) == S_OK && !again);
    CHECK(FreeLibrary(module));
    puts("PASS oleaut_numparse");
    return 0;
}
