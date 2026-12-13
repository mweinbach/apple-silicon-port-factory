// Generated local PE32+ metadata only. The assembly is never loaded.
#undef _WIN32_WINNT
#include "check.h"
typedef BOOLEAN(WINAPI *FromFile)(const WCHAR *, BYTE **, ULONG *);
typedef BOOLEAN(WINAPI *FromFileEx)(const WCHAR *, BYTE **, ULONG *, BYTE **, ULONG *);
typedef BOOLEAN(WINAPI *FromKey)(const BYTE *, ULONG, BYTE **, ULONG *);
typedef VOID(WINAPI *Free)(BYTE *);
typedef HRESULT(WINAPI *Last)(void);
static const BYTE key[16] = {0, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0};
static const BYTE expected[8] = {0xb7, 0x7a, 0x5c, 0x56, 0x19, 0x34, 0xe0, 0x89};
static const unsigned char image[1024] = {
    [0] = 77,    [1] = 90,    [60] = 128,  [128] = 80,  [129] = 69,  [132] = 100, [133] = 134, [134] = 1,
    [148] = 240, [150] = 34,  [151] = 32,  [152] = 11,  [153] = 2,   [185] = 16,  [189] = 2,   [209] = 48,
    [213] = 2,   [260] = 16,  [377] = 32,  [380] = 72,  [392] = 46,  [393] = 116, [394] = 101, [395] = 120,
    [396] = 116, [400] = 80,  [401] = 1,   [405] = 32,  [409] = 2,   [413] = 2,   [428] = 32,  [431] = 96,
    [512] = 72,  [516] = 2,   [518] = 5,   [520] = 72,  [521] = 32,  [524] = 8,   [525] = 1,   [528] = 1,
    [584] = 66,  [585] = 83,  [586] = 74,  [587] = 66,  [588] = 1,   [590] = 1,   [596] = 12,  [600] = 118,
    [601] = 52,  [602] = 46,  [603] = 48,  [604] = 46,  [605] = 51,  [606] = 48,  [607] = 51,  [608] = 49,
    [609] = 57,  [614] = 5,   [616] = 108, [620] = 84,  [624] = 35,  [625] = 126, [628] = 192, [632] = 32,
    [636] = 35,  [637] = 83,  [638] = 116, [639] = 114, [640] = 105, [641] = 110, [642] = 103, [643] = 115,
    [648] = 224, [652] = 4,   [656] = 35,  [657] = 85,  [658] = 83,  [660] = 228, [664] = 16,  [668] = 35,
    [669] = 71,  [670] = 85,  [671] = 73,  [672] = 68,  [676] = 244, [680] = 20,  [684] = 35,  [685] = 66,
    [686] = 108, [687] = 111, [688] = 98,  [696] = 2,   [699] = 1,   [700] = 5,   [704] = 1,   [716] = 1,
    [720] = 1,   [724] = 1,   [730] = 18,  [732] = 1,   [742] = 1,   [748] = 1,   [750] = 1,   [752] = 4,
    [753] = 128, [756] = 1,   [764] = 1,   [768] = 1,   [770] = 10,  [777] = 60,  [778] = 77,  [779] = 111,
    [780] = 100, [781] = 117, [782] = 108, [783] = 101, [784] = 62,  [786] = 70,  [787] = 105, [788] = 120,
    [789] = 116, [790] = 117, [791] = 114, [792] = 101, [794] = 70,  [795] = 105, [796] = 120, [797] = 116,
    [798] = 117, [799] = 114, [800] = 101, [801] = 46,  [802] = 100, [803] = 108, [804] = 108, [829] = 16,
    [838] = 4,
};

int main(void) {
    HMODULE dll = LoadLibraryA("mscoree.dll");
    CHECK(dll);
    FromKey token = (FromKey)GetProcAddress(dll, "StrongNameTokenFromPublicKey");
    FromFile file_token = (FromFile)GetProcAddress(dll, "StrongNameTokenFromAssembly");
    FromFileEx file_both = (FromFileEx)GetProcAddress(dll, "StrongNameTokenFromAssemblyEx");
    Free release = (Free)GetProcAddress(dll, "StrongNameFreeBuffer");
    Last last = (Last)GetProcAddress(dll, "StrongNameErrorInfo");
    CHECK(token && file_token && file_both && release && last);
    BYTE *result = NULL, *returned = NULL;
    ULONG n = 0, len = 0;
    CHECK(!token(key, 15, &result, &n) && !result && !n && (DWORD)last() == 0x8013141eu);
    CHECK(token(key, sizeof(key), &result, &n) && n == 8 && !memcmp(result, expected, 8));
    release(result);
    release(NULL);
    const WCHAR *dir = L"C:\\clr_token_probe", *name = L"C:\\clr_token_probe\\fixture.dat";
    CHECK(CreateDirectoryW(dir, NULL));
    HANDLE file = CreateFileW(name, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(file, image, sizeof(image), &n, NULL) && n == sizeof(image));
    CHECK(CloseHandle(file));
    CHECK(file_token(name, &result, &n) && n == 8 && !memcmp(result, expected, 8));
    release(result);
    CHECK(file_both(name, &result, &n, &returned, &len) && n == 8 && len == 16);
    CHECK(!memcmp(returned, key, len) && result != returned);
    release(returned);
    CHECK(!memcmp(result, expected, n));
    release(result);
    CHECK(DeleteFileW(name) && RemoveDirectoryW(dir));
    CHECK(!file_token(name, &result, &n) && !result && !n && FAILED(last()));
    puts("PASS clr_token");
    return 0;
}
