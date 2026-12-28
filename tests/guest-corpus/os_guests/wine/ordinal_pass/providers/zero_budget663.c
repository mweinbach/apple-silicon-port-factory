// MSXML 3 SP7 anonymous allocation controls. Query through the actual
// class factory so denied allocations surface as COM failures.
#include "check.h"

static const GUID clsid = {0xf5078f32,0xc551,0x11d3,{0x89,0xb9,0,0,0xf8,0x1f,0xe2,0x21}};
static const GUID iid_cf = {1,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const GUID iid_doc = {0x2933bf81,0x7b36,0x11d2,{0xb2,0x0e,0,0xc0,0x4f,0x98,0x3e,0x60}};
typedef LONG (WINAPI *Used)(void);
typedef HRESULT (WINAPI *SetLimit)(LONG);
typedef HRESULT (WINAPI *Factory)(const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *Create)(void *, void *, const GUID *, void **);
typedef HRESULT (WINAPI *Load)(void *, const WCHAR *, SHORT *);
typedef HRESULT (WINAPI *Node)(void *, void **);
typedef ULONG (WINAPI *Release)(void *);
#define METHOD(p,i,t) ((t)(*(void ***)(p))[i])

int main(void) {
    HMODULE m = LoadLibraryW(L"msxml3.dll");
    CHECK(m && !GetProcAddress(m, "GetMemoryUsed") && !GetProcAddress(m, "SetMemoryLimit"));
    Used used = (Used)(void *)GetProcAddress(m, MAKEINTRESOURCEA(8));
    SetLimit limit = (SetLimit)(void *)GetProcAddress(m, MAKEINTRESOURCEA(12));
    Factory factory = (Factory)(void *)GetProcAddress(m, "DllGetClassObject");
    void *cf = NULL, *doc = NULL, *other = (void *)1;
    CHECK(used && limit && factory && !factory(&clsid, &iid_cf, &cf) && cf);
    Create create = METHOD(cf, 3, Create);
    CHECK(!used() && !limit(1));
    CHECK(create(cf, NULL, &iid_doc, &other) == E_OUTOFMEMORY && !other && !used());
    CHECK(!limit(1024*1024) && !create(cf, NULL, &iid_doc, &doc) && doc);
    LONG initial = used();
    CHECK(initial > 1 && !limit(initial) && limit(initial - 1) == E_FAIL);
    CHECK(create(cf, NULL, &iid_doc, &other) == E_OUTOFMEMORY && !other);
    SHORT ok = -1;
    Load load = METHOD(doc, 65, Load);
    CHECK(load(doc, L"<root><child/></root>", &ok) == E_OUTOFMEMORY && !ok);
    CHECK(used() == initial && !limit(1024*1024));
    CHECK(!load(doc, L"<root><child/></root>", &ok) && ok == -1);
    LONG parsed = used();
    CHECK(parsed > initial && !limit(parsed));
    CHECK(load(doc, L"<other/>", &ok) == E_OUTOFMEMORY && !ok && used() == parsed);
    void *element = NULL;
    CHECK(!METHOD(doc, 45, Node)(doc, &element) && element);
    CHECK(!limit(-1) && !create(cf, NULL, &iid_doc, &other) && other);
    METHOD(other, 2, Release)(other);
    METHOD(doc, 2, Release)(doc);
    CHECK(used() == parsed);
    METHOD(element, 2, Release)(element);
    CHECK(!used() && !limit(0));
    METHOD(cf, 2, Release)(cf);
    puts("PASS zero_budget663");
    return 0;
}
