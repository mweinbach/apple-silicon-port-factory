// Guest-side IPersistFile access through the actual SDK vtable.
#undef _WIN32_WINNT
#include "check.h"
#include <shlobj.h>

#define ID(n) {n, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
#define BIND(mod, ret, sym, ...)                                       \
    ret(WINAPI *sym)(__VA_ARGS__) = (void *)GetProcAddress(mod, #sym); \
    CHECK(sym)
static const IID iid_file = ID(0x10b), iid_persist = ID(0x10c), iid_extract = ID(0x214fa),
                 iid_unknown = ID(0);
typedef struct {
    HRESULT(WINAPI *qi)(void *, REFIID, void **);
    ULONG(WINAPI *retain)(void *), (WINAPI * release)(void *);
    HRESULT(WINAPI *location)(void *, UINT, PWSTR, UINT, int *, UINT *);
} ExtractW;
int main(void) {
    HMODULE shell = LoadLibraryW(L"shell32.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(shell && ole);
    BIND(shell, HRESULT, SHCreateFileExtractIconW, PCWSTR, DWORD, REFIID, void **);
    BIND(ole, void, CoTaskMemFree, void *);
    const WCHAR before[] = L"Q:\\imaginary-folder", after[] = L"Q:\\other.port-probe-file";
    IPersistFile *p = NULL;
    CHECK(SHCreateFileExtractIconW(before, FILE_ATTRIBUTE_DIRECTORY, &iid_file, (void **)&p) == S_OK && p);
    const IPersistFileVtbl *vt = p->lpVtbl;
    IPersist *base = NULL;
    CHECK(vt->QueryInterface(p, &iid_persist, (void **)&base) == S_OK && (void *)base == (void *)p);
    IUnknown *owner = NULL;
    CHECK(base->lpVtbl->QueryInterface(base, &iid_unknown, (void **)&owner) == S_OK &&
          (void *)owner != (void *)p);
    void *ext = NULL;
    CHECK(vt->QueryInterface(p, &iid_extract, &ext) == S_OK && ext == owner);
    const ExtractW *extract = *(const ExtractW **)ext;
    BYTE storage[18], zero[16] = {0};
    memset(storage, 0xa5, sizeof(storage));
    CHECK(base->lpVtbl->GetClassID(base, NULL) == E_POINTER);
    CHECK(vt->GetClassID(p, (CLSID *)(storage + 1)) == S_OK);
    CHECK(!memcmp(storage + 1, zero, sizeof(zero)) && storage[0] == 0xa5 && storage[17] == 0xa5);
    CHECK(vt->Load(p, NULL, STGM_READ) == E_POINTER);
    CHECK(vt->Load(p, L"", STGM_READ) == E_INVALIDARG);
    CHECK(vt->Load(p, after, STGM_WRITE) == STG_E_ACCESSDENIED);
    CHECK(vt->Load(p, after, STGM_CREATE) == STG_E_INVALIDFLAG);
    WCHAR source[MAX_PATH], *copy = NULL;
    int group = 0;
    CHECK(vt->GetCurFile(p, &copy) == S_OK && copy && !wcscmp(copy, before));
    CHECK(extract->location(ext, GIL_OPENICON, source, MAX_PATH, &group, NULL) == S_OK && group == -5);
    CHECK(vt->Load(p, after, STGM_READ | STGM_SHARE_DENY_NONE) == S_OK);
    CHECK(!wcscmp(copy, before));
    CoTaskMemFree(copy);
    CHECK(extract->location(ext, GIL_OPENICON, source, MAX_PATH, &group, NULL) == S_OK && group == 0);
    CHECK(vt->IsDirty(p) == S_FALSE);
    CHECK(vt->Save(p, NULL, TRUE) == STG_E_ACCESSDENIED);
    CHECK(vt->SaveCompleted(p, NULL) == E_UNEXPECTED);
    CHECK(vt->GetCurFile(p, &copy) == S_OK && copy && !wcscmp(copy, after));
    CoTaskMemFree(copy);
    CHECK(base->lpVtbl->Release(base) == 3);
    CHECK(owner->lpVtbl->Release(owner) == 2);
    CHECK(extract->release(ext) == 1);
    CHECK(vt->Release(p) == 0);
    CHECK(FreeLibrary(ole) && FreeLibrary(shell));
    puts("shell_icon_persist ok");
    puts("PASS shell_icon_persist");
    return 0;
}
