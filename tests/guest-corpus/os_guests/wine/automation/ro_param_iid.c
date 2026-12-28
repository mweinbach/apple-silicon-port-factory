// Win64 C++-compatible interfaces. Neither starts with IUnknown.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>

#define REFNAME                            \
    L"Windows.Foundation.IReference\x0060" \
    L"1"
#define VECNAME                                     \
    L"Windows.Foundation.Collections.IVector\x0060" \
    L"1"
typedef struct Builder Builder;
typedef struct Locator Locator;
typedef struct {
    HRESULT(WINAPI *SetWinRtInterface)(Builder *, GUID);
    HRESULT(WINAPI *SetDelegate)(Builder *, GUID);
    HRESULT(WINAPI *SetInterfaceGroupSimpleDefault)(Builder *, PCWSTR, PCWSTR, const GUID *);
    HRESULT(WINAPI *SetInterfaceGroupParameterizedDefault)(Builder *, PCWSTR, UINT32, PCWSTR *);
    HRESULT(WINAPI *SetRuntimeClassSimpleDefault)(Builder *, PCWSTR, PCWSTR, const GUID *);
    HRESULT(WINAPI *SetRuntimeClassParameterizedDefault)(Builder *, PCWSTR, UINT32, PCWSTR *);
    HRESULT(WINAPI *SetStruct)(Builder *, PCWSTR, UINT32, PCWSTR *);
    HRESULT(WINAPI *SetEnum)(Builder *, PCWSTR, PCWSTR);
    HRESULT(WINAPI *SetParameterizedInterface)(Builder *, GUID, UINT32);
    HRESULT(WINAPI *SetParameterizedDelegate)(Builder *, GUID, UINT32);
} BuilderVt;
struct Builder {
    const BuilderVt *v;
};
typedef struct {
    HRESULT(WINAPI *Locate)(Locator *, PCWSTR, Builder *);
} LocatorVt;
struct Locator {
    const LocatorVt *v;
    unsigned calls;
    HRESULT inner_error;
};
typedef HRESULT(WINAPI *GetId)(UINT32, PCWSTR *, Locator *, GUID *, void **);
typedef void(WINAPI *FreeExtra)(void *);
typedef PCSTR(WINAPI *Signature)(void *);
typedef HRESULT(WINAPI *Parse)(void *, UINT32 *, void ***);
typedef HRESULT(WINAPI *CreateString)(PCWSTR, UINT32, void **);
typedef HRESULT(WINAPI *DropString)(void *);
typedef PCWSTR(WINAPI *RawBuffer)(void *, UINT32 *);
static const GUID ref_id = {0x61c17706, 0x2d65, 0x11e0, {0x9a, 0xe8, 0xd4, 0x85, 0x64, 0x01, 0x54, 0x72}};
static const GUID vec_id = {0xbbe1fa4c, 0xb0e3, 0x4583, {0xba, 0xef, 0x1f, 0x1b, 0x2e, 0x48, 0x3e, 0x56}};
static const GUID expected = {0x5e10beb8, 0xb8f7, 0x5284, {0xb7, 0x1f, 0x95, 0xfb, 0xbe, 0xc4, 0xae, 0x23}};
static const GUID record_id = {0xb0ba67b9, 0xfbcc, 0x5808, {0x88, 0x25, 0xc6, 0x5c, 0x7e, 0x04, 0xd4, 0xde}};
static const GUID zero;
static HRESULT WINAPI locate(Locator *self, PCWSTR name, Builder *out) {
    ++self->calls;
    if (!wcscmp(name, REFNAME))
        return out->v->SetParameterizedInterface(out, ref_id, 1);
    if (!wcscmp(name, VECNAME))
        return out->v->SetParameterizedInterface(out, vec_id, 1);
    if (!wcscmp(name, L"Example.Kind"))
        return out->v->SetEnum(out, name, L"UInt32");
    if (!wcscmp(name, L"Example.Payload")) {
        PCWSTR fields[] = {L"Example.Kind", L"Double"};
        return out->v->SetStruct(out, name, 2, fields);
    }
    if (!wcscmp(name, L"BadEnum")) {
        self->inner_error = out->v->SetEnum(out, name, L"String");
        return S_OK;
    }
    return E_ABORT;
}

int main(void) {
    HMODULE base = LoadLibraryA("combase.dll"), types = LoadLibraryA("wintypes.dll");
    CHECK(base && types);
    GetId iid = (GetId)GetProcAddress(base, "RoGetParameterizedTypeInstanceIID");
    FreeExtra release = (FreeExtra)GetProcAddress(base, "RoFreeParameterizedTypeExtra");
    Signature signature = (Signature)GetProcAddress(base, "RoParameterizedTypeExtraGetTypeSignature");
    CreateString create = (CreateString)GetProcAddress(base, "WindowsCreateString");
    DropString drop = (DropString)GetProcAddress(base, "WindowsDeleteString");
    RawBuffer raw = (RawBuffer)GetProcAddress(base, "WindowsGetStringRawBuffer");
    Parse parse = (Parse)GetProcAddress(types, "RoParseTypeName");
    __typeof__(&CoTaskMemFree) task_free = (void *)GetProcAddress(base, "CoTaskMemFree");
    CHECK(iid && release && signature && create && drop && raw && parse && task_free);
    const WCHAR full[] = VECNAME L"<" REFNAME L"<UInt32>>";
    void *text = NULL, **parts = NULL;
    UINT32 count = 0;
    CHECK(create(full, (UINT32)wcslen(full), &text) == S_OK);
    CHECK(parse(text, &count, &parts) == S_OK && count == 3 && parts);
    CHECK(drop(text) == S_OK);
    PCWSTR names[3] = {raw(parts[0], NULL), raw(parts[1], NULL), raw(parts[2], NULL)};
    const LocatorVt vt = {locate};
    Locator locator = {&vt, 0, 0};
    GUID id = zero;
    void *extra = NULL;
    CHECK(iid(count, names, &locator, &id, &extra) == S_OK);
    CHECK(!memcmp(&id, &expected, sizeof id) && locator.calls == 2);
    for (unsigned i = 0; i < count; ++i)
        CHECK(drop(parts[i]) == S_OK);
    task_free(parts);
    CHECK(extra && extra != INVALID_HANDLE_VALUE && signature(extra));
    CHECK(!strcmp(signature(extra), "pinterface({bbe1fa4c-b0e3-4583-baef-1f1b2e483e56};"
                                    "pinterface({61c17706-2d65-11e0-9ae8-d48564015472};u4))"));
    release(extra);
    CHECK(!signature(extra));
    PCWSTR name[3] = {REFNAME, L"Example.Payload", L"UInt32"};
    CHECK(iid(2, name, &locator, &id, NULL) == S_OK);
    CHECK(!memcmp(&id, &record_id, sizeof id) && locator.calls == 5);
    CHECK(iid(3, name, &locator, &id, &extra) == E_INVALIDARG);
    CHECK(!memcmp(&id, &zero, sizeof id) && extra == INVALID_HANDLE_VALUE);
    name[1] = L"Unknown";
    CHECK(iid(2, name, &locator, &id, &extra) == E_ABORT);
    name[1] = L"BadEnum";
    CHECK(iid(2, name, &locator, &id, &extra) == E_INVALIDARG && locator.inner_error == E_INVALIDARG);
    puts("PASS ro_param_iid");
    return 0;
}
