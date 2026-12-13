// Win64 OLE local ROT, ActiveObject, standard monikers and IPersistStream.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <oleauto.h>
#include <objbase.h>
#define LOAD(dll, name)                                                        \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(dll, #name); \
    CHECK(p##name)
#define AUTO(name, slot)    \
    LOAD(automation, name); \
    CHECK((void *)p##name == (void *)GetProcAddress(automation, MAKEINTRESOURCEA(slot)))

static const GUID test_id = {0x5fa10d00, 0xc110, 0x4a4b, {0x88, 0x66, 0xfa, 0xe4, 0x25, 0x9b, 0x60, 0xbc}};
static const GUID iid_moniker = {0xf, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID iid_stream = {0xc, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID iid_factory = {1, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};

int main(void) {
    HMODULE ole = LoadLibraryA("ole32.dll");
    HMODULE automation = LoadLibraryA("oleaut32.dll");
    CHECK(ole && automation);
    LOAD(ole, CoInitialize);
    LOAD(ole, CoUninitialize);
    LOAD(ole, GetRunningObjectTable);
    LOAD(ole, CreateBindCtx);
    LOAD(ole, CreateItemMoniker);
    LOAD(ole, CreateAntiMoniker);
    LOAD(ole, CreatePointerMoniker);
    LOAD(ole, CreateGenericComposite);
    LOAD(ole, BindMoniker);
    LOAD(ole, CreateStreamOnHGlobal);
    LOAD(ole, OleSaveToStream);
    LOAD(ole, OleLoadFromStream);
    LOAD(ole, CoTaskMemFree);
    LOAD(ole, MkParseDisplayName);
    LOAD(ole, CoGetObject);
    AUTO(RegisterActiveObject, 33);
    AUTO(RevokeActiveObject, 34);
    AUTO(GetActiveObject, 35);
    IRunningObjectTable *rot = NULL, *same = NULL;
    IBindCtx *ctx = NULL;
    IStream *original = NULL;
    CHECK(pCoInitialize(NULL) == S_OK);
    CHECK(pGetRunningObjectTable(1, &rot) == E_UNEXPECTED);
    CHECK(pGetRunningObjectTable(0, &rot) == S_OK);
    CHECK(pCreateBindCtx(0, &ctx) == S_OK);
    CHECK(IBindCtx_GetRunningObjectTable(ctx, &same) == S_OK && same == rot);
    IRunningObjectTable_Release(same);
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &original) == S_OK);
    IMoniker *item = NULL, *saved = NULL, *inverse = NULL, *composite = (IMoniker *)1;
    CHECK(pCreateItemMoniker(L"!", L"{5fa10d00-c110-4a4b-8866-fae4259b60bc}", &item) == S_OK);
    CHECK(IRunningObjectTable_IsRunning(rot, item) == S_FALSE);
    BYTE cookie[6] = {0xa5, 0, 0, 0, 0, 0x5a};
    CHECK(pRegisterActiveObject((IUnknown *)original, &test_id, ACTIVEOBJECT_STRONG, (DWORD *)(cookie + 1)) ==
          S_OK);
    CHECK(cookie[0] == 0xa5 && cookie[5] == 0x5a);
    DWORD id = 0;
    memcpy(&id, cookie + 1, sizeof(id));
    CHECK(id != 0 && IRunningObjectTable_IsRunning(rot, item) == S_OK);
    IUnknown *got = NULL;
    CHECK(IRunningObjectTable_GetObject(rot, item, &got) == S_OK && (IStream *)got == original);
    IUnknown_Release(got);
    CHECK(pGetActiveObject(&test_id, NULL, &got) == S_OK && (IStream *)got == original);
    IUnknown_Release(got);
    FILETIME time = {0x11223344, 0x55}, actual = {0};
    CHECK(IRunningObjectTable_NoteChangeTime(rot, id, &time) == S_OK);
    CHECK(IRunningObjectTable_GetTimeOfLastChange(rot, item, &actual) == S_OK);
    CHECK(actual.dwLowDateTime == time.dwLowDateTime && actual.dwHighDateTime == time.dwHighDateTime);
    IEnumMoniker *list = NULL, *clone = NULL;
    CHECK(IRunningObjectTable_EnumRunning(rot, &list) == S_OK);
    CHECK(IEnumMoniker_Clone(list, &clone) == S_OK);
    IMoniker *iterated = NULL;
    CHECK(IEnumMoniker_Next(clone, 1, &iterated, NULL) == S_OK);
    CHECK(IMoniker_IsEqual(iterated, item) == S_OK);
    IMoniker_Release(iterated);
    CHECK(IEnumMoniker_Next(clone, 1, &iterated, NULL) == S_FALSE);
    IEnumMoniker_Release(clone);
    IEnumMoniker_Release(list);
    CHECK(pCreateAntiMoniker(&inverse) == S_OK);
    CHECK(pCreateGenericComposite(item, inverse, &composite) == S_OK && !composite);
    IMoniker_Release(inverse);
    CHECK(pOleSaveToStream((IPersistStream *)item, original) == S_OK);
    LARGE_INTEGER zero = {0};
    CHECK(IStream_Seek(original, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(pOleLoadFromStream(original, &iid_moniker, (void **)&saved) == S_OK);
    CHECK(IMoniker_IsEqual(saved, item) == S_OK);
    LPOLESTR name = NULL;
    CHECK(IMoniker_GetDisplayName(saved, ctx, NULL, &name) == S_OK);
    CHECK(!wcscmp(name, L"!{5fa10d00-c110-4a4b-8866-fae4259b60bc}"));
    pCoTaskMemFree(name);
    IMoniker_Release(saved);
    IMoniker *pointer = NULL;
    CHECK(pCreatePointerMoniker((IUnknown *)original, &pointer) == S_OK);
    CHECK(pBindMoniker(pointer, 0, &iid_stream, (void **)&got) == S_OK && (IStream *)got == original);
    IUnknown_Release(got);
    IMoniker_Release(pointer);
    CHECK(pRevokeActiveObject(id, NULL) == S_OK);
    CHECK(pRevokeActiveObject(id, NULL) == E_INVALIDARG);
    CHECK(pGetActiveObject(&test_id, NULL, &got) == MK_E_UNAVAILABLE && !got);
    CHECK(IStream_Release(original) == 0);
    IMoniker_Release(item);
    const WCHAR class_name[] = L"clsid:00000304-0000-0000-C000-000000000046:";
    ULONG eaten = 0;
    IMoniker *class_mk = NULL;
    CHECK(pMkParseDisplayName(ctx, class_name, &eaten, &class_mk) == S_OK && eaten == wcslen(class_name));
    CHECK(IMoniker_GetDisplayName(class_mk, ctx, NULL, &name) == S_OK && !wcscmp(name, class_name));
    pCoTaskMemFree(name);
    IMoniker_Release(class_mk);
    IClassFactory *factory = NULL;
    CHECK(pCoGetObject(class_name, NULL, &iid_factory, (void **)&factory) == S_OK);
    IClassFactory_Release(factory);
    IBindCtx_Release(ctx);
    IRunningObjectTable_Release(rot);
    pCoUninitialize();
    puts("PASS ole_rot");
    return 0;
}
