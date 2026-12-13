#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <shobjidl.h>
#include <wingdi.h>
#include <winuser.h>
#define ORD(dll, n) ((void *)GetProcAddress((dll), MAKEINTRESOURCEA(n)))
#define API(dll, name) ((void *)GetProcAddress((dll), (name)))
static const GUID iid_reg = {0x4e530b0a, 0xe611, 0x4c77, {0xa3, 0xac, 0x90, 0x31, 0xd0, 0x22, 0x28, 0x1b}};
typedef HRESULT(WINAPI *CreateRegistration)(REFIID, void **);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE sh = LoadLibraryA("shell32.dll");
    HMODULE st = LoadLibraryA("windows.storage.dll");
    HMODULE lw = LoadLibraryA("shlwapi.dll");
    HMODULE gd = LoadLibraryA("gdi32.dll");
    HMODULE us = LoadLibraryA("user32.dll");
    CHECK(sh && st && lw && gd && us);
    __typeof__(&CharToOemW) convert = ORD(lw, 42);
    __typeof__(&MessageBoxIndirectW) message_box = ORD(lw, 108);
    __typeof__(&GetCharacterPlacementW) place = ORD(lw, 111);
    __typeof__(&CreateCompatibleDC) make_dc = API(gd, "CreateCompatibleDC");
    __typeof__(&DeleteDC) delete_dc = API(gd, "DeleteDC");
    CHECK(convert && message_box && place && make_dc && delete_dc);
    CHECK(!API(lw, "#42") && !API(lw, "CharToOemWrapW"));
    CHECK(!API(lw, "MessageBoxIndirectWrapW") && !API(lw, "GetCharacterPlacementWrapW"));
    char bytes[7];
    memset(bytes, 0xcc, sizeof bytes);
    CHECK(convert(L"data", bytes + 1));
    CHECK(!memcmp(bytes,
                  "\xcc"
                  "data\0\xcc",
                  7));
    CHECK(!message_box(NULL));
    HDC dc = make_dc(NULL);
    CHECK(dc);
    UINT indices[4] = {~0u, ~0u, ~0u, ~0u};
    GCP_RESULTSW result = {0};
    result.lStructSize = sizeof(result);
    result.lpOrder = indices;
    result.nGlyphs = 3;
    unsigned char raw[sizeof(result) + 2];
    memset(raw, 0xa5, sizeof(raw));
    memcpy(raw + 1, &result, sizeof(result));
    CHECK(place(dc, L"abc", 3, 0, (GCP_RESULTSW *)(raw + 1), 0));
    memcpy(&result, raw + 1, sizeof(result));
    CHECK(result.nGlyphs == 3 && result.nMaxFit == 3);
    CHECK(indices[0] == 0 && indices[1] == 1 && indices[2] == 2 && indices[3] == ~0u);
    CHECK(raw[0] == 0xa5 && raw[sizeof(raw) - 1] == 0xa5);
    CHECK(delete_dc(dc));
    __typeof__(&CreateColorSpaceW) create_space = ORD(lw, 543);
    __typeof__(&GetLogColorSpaceW) read_space = API(gd, "GetLogColorSpaceW");
    __typeof__(&DeleteColorSpace) free_space = API(gd, "DeleteColorSpace");
    CHECK(create_space && read_space && free_space && !API(lw, "#543"));
    CHECK(!API(lw, "CreateColorSpaceWrapW") && !API(lw, "CreateColorSpaceW"));
    _Static_assert(sizeof(LOGCOLORSPACEW) == 588, "LOGCOLORSPACEW");
    LOGCOLORSPACEW color = {0}, output = {0};
    CHECK(!create_space(&color));
    color.lcsSignature = 0x50534f43;
    color.lcsVersion = 0x400;
    color.lcsSize = sizeof(color);
    color.lcsCSType = LCS_sRGB;
    color.lcsIntent = LCS_GM_IMAGES;
    BYTE packed[590];
    memset(packed, 0xfb, sizeof(packed));
    memcpy(packed + 1, &color, sizeof(color));
    HCOLORSPACE space = create_space((LOGCOLORSPACEW *)(packed + 1));
    CHECK(space && packed[0] == 0xfb && packed[589] == 0xfb);
    CHECK(read_space(space, &output, sizeof(output)) && !memcmp(&color, &output, sizeof(color)));
    CHECK(free_space(space) && !free_space(space));
    const WCHAR ext[] = L".port-default-query-17";
    const WCHAR machine[] = L"Port.Default.Query.17";
    HKEY key;
    DWORD disposition;
    CHECK(!RegCreateKeyExW(HKEY_CLASSES_ROOT, ext, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &key,
                           &disposition) &&
          disposition == REG_CREATED_NEW_KEY);
    CHECK(!RegSetValueExW(key, NULL, 0, REG_SZ, (const BYTE *)machine, sizeof(machine)));
    CHECK(!RegCloseKey(key));
    HMODULE ole = LoadLibraryA("ole32.dll");
    __typeof__(&CoTaskMemFree) free_task = API(ole, "CoTaskMemFree");
    CHECK(free_task);
    for (int i = 0; i < 2; ++i) {
        CreateRegistration create = API(i ? st : sh, "SHCreateAssociationRegistration");
        IApplicationAssociationRegistration *obj = NULL;
        CHECK(create && create(&iid_reg, (void **)&obj) == S_OK && obj);
        WCHAR *out = NULL;
        CHECK(obj->lpVtbl->QueryCurrentDefault(obj, ext, AT_FILEEXTENSION, AL_EFFECTIVE, &out) == S_OK);
        CHECK(out && !lstrcmpW(out, machine));
        free_task(out);
        CHECK(obj->lpVtbl->QueryCurrentDefault(obj, ext, AT_FILEEXTENSION, AL_USER, &out) ==
              HRESULT_FROM_WIN32(ERROR_NO_ASSOCIATION));
        CHECK(!out);
        CHECK(obj->lpVtbl->QueryCurrentDefault(obj, L"bad", AT_FILEEXTENSION, AL_EFFECTIVE, &out) ==
              E_INVALIDARG);
        CHECK(obj->lpVtbl->Release(obj) == 0);
    }
    CHECK(!RegDeleteKeyW(HKEY_CLASSES_ROOT, ext));
    puts("PASS shell_forwards");
    return 0;
}
