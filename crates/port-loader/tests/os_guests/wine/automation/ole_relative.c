// Relative file and composite monikers are lexical. No files are required.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#define LOAD(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(ole, #name); \
    CHECK(p##name)

int main(void) {
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(ole);
    LOAD(CoInitialize);
    LOAD(CoUninitialize);
    LOAD(CoTaskMemFree);
    LOAD(CreateBindCtx);
    LOAD(CreateFileMoniker);
    LOAD(CreateItemMoniker);
    LOAD(CreateGenericComposite);
    LOAD(MonikerRelativePathTo);
    CHECK(pCoInitialize(NULL) == S_OK);
    IBindCtx *ctx = NULL;
    CHECK(pCreateBindCtx(0, &ctx) == S_OK);
    IMoniker *source = NULL, *destination = NULL, *relative = NULL, *joined = NULL, *item = NULL,
             *pair = NULL;
    CHECK(pCreateFileMoniker(L"C:\\work\\docs\\report.doc", &source) == S_OK);
    CHECK(pCreateFileMoniker(L"c:\\WORK\\art\\picture.bmp", &destination) == S_OK);
    CHECK(pMonikerRelativePathTo(source, destination, &relative, FALSE) == E_INVALIDARG && !relative);
    BYTE bytes[10] = {0xa5, 0, 0, 0, 0, 0, 0, 0, 0, 0x5a};
    CHECK(pMonikerRelativePathTo(source, destination, (IMoniker **)(bytes + 1), TRUE) == S_OK);
    CHECK(bytes[0] == 0xa5 && bytes[9] == 0x5a);
    memcpy(&relative, bytes + 1, sizeof relative);
    LPOLESTR text = NULL;
    CHECK(IMoniker_GetDisplayName(relative, ctx, NULL, &text) == S_OK);
    CHECK(!wcscmp(text, L"..\\..\\art\\picture.bmp"));
    pCoTaskMemFree(text);
    CHECK(IMoniker_ComposeWith(source, relative, TRUE, &joined) == S_OK);
    CHECK(IMoniker_IsEqual(joined, destination) == S_OK);
    IMoniker_Release(joined);
    IMoniker_Release(relative);
    CHECK(pCreateItemMoniker(L"!", L"sheet", &item) == S_OK);
    CHECK(pCreateGenericComposite(source, item, &pair) == S_OK);
    CHECK(IMoniker_RelativePathTo(pair, destination, &relative) == S_OK);
    CHECK(pCreateGenericComposite(pair, relative, &joined) == S_OK);
    CHECK(IMoniker_IsEqual(joined, destination) == S_OK);
    IMoniker_Release(relative);
    IMoniker_Release(joined);
    CHECK(pMonikerRelativePathTo(item, source, &relative, TRUE) == MK_E_NOTBINDABLE && !relative);
    IMoniker_Release(pair);
    IMoniker_Release(item);
    IMoniker_Release(source);
    IMoniker_Release(destination);
    IBindCtx_Release(ctx);
    pCoUninitialize();
    puts("PASS ole_relative");
    return 0;
}
