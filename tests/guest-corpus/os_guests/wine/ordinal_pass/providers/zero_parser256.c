#include "check.h"
#include <oleauto.h>

typedef HRESULT (WINAPI *CreateParser)(const GUID *, void **);
typedef HRESULT (WINAPI *LoadXml)(void *, BSTR, VARIANT_BOOL *);
typedef HRESULT (WINAPI *GetRoot)(void *, void **);
typedef ULONG (WINAPI *ReleaseObject)(void *);

int main(void) {
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    CHECK(ws != NULL);
    CreateParser create = (CreateParser)GetProcAddress(ws, MAKEINTRESOURCEA(880));
    CHECK(create && !GetProcAddress(ws, "CreateAutoListParser"));
    const GUID document = {0x2933bf96, 0x7b36, 0x11d2, {0xb2,0x0e,0,0xc0,0x4f,0x98,0x3e,0x60}};
    const GUID invalid = {0};
    void *doc = NULL, *root = NULL;
    CHECK(create(&document, &doc) == S_OK && doc);
    void **vt = *(void ***)doc;
    BSTR xml = SysAllocString(L"<searchFolder><scope/></searchFolder>");
    VARIANT_BOOL loaded = VARIANT_FALSE;
    CHECK(xml && ((LoadXml)vt[65])(doc, xml, &loaded) == S_OK && loaded == VARIANT_TRUE);
    SysFreeString(xml);
    CHECK(((GetRoot)vt[45])(doc, &root) == S_OK && root);
    ((ReleaseObject)(*(void ***)root)[2])(root);
    ((ReleaseObject)vt[2])(doc);
    CHECK(create(&invalid, &doc) == E_NOINTERFACE && !doc);
    CHECK(create(&document, NULL) == E_POINTER);
    puts("PASS zero_parser256");
    return 0;
}
