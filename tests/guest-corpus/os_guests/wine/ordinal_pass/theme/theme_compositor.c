// DComp factory, combase dispatch and Win64 composition-object vtable ABI.
#undef _WIN32_WINNT
#include "check.h"

typedef void *Obj;
typedef HRESULT (WINAPI *StringFn)(const WCHAR *, UINT, Obj *);
typedef HRESULT (WINAPI *DeleteFn)(Obj);
typedef HRESULT (WINAPI *ActiveFn)(Obj, Obj *);
typedef HRESULT (WINAPI *ClassFn)(const GUID *, const GUID *, Obj *);
typedef HRESULT (WINAPI *QI)(Obj, const GUID *, Obj *);
typedef ULONG (WINAPI *Release)(Obj);
typedef HRESULT (WINAPI *Close)(Obj);
typedef HRESULT (WINAPI *ColorFn)(Obj, DWORD, Obj *);
typedef HRESULT (WINAPI *InsetsFn)(Obj, float, float, float, float, Obj *);
typedef HRESULT (WINAPI *GetFloat)(Obj, float *);
typedef HRESULT (WINAPI *PutFloat)(Obj, float);
typedef HRESULT (WINAPI *PutScalar)(Obj, Obj, float);
typedef HRESULT (WINAPI *GetScalar)(Obj, Obj, float *, int *);
typedef struct { float xyz[3]; } Vector3;
typedef HRESULT (WINAPI *PutVec3)(Obj, Obj, Vector3);
typedef HRESULT (WINAPI *GetVec3)(Obj, Obj, Vector3 *, int *);
#define METHOD(obj, i, type) ((type)(*(void ***)(obj))[i])
#define DROP(obj) METHOD(obj, 2, Release)(obj)
static const GUID base = {0xbcb4ad45,0x7609,0x4550,{0x93,0x4f,0x16,0x00,0x2a,0x68,0xfd,0xed}};
static const GUID closable = {0x30d5a829,0x7fa4,0x4026,{0x83,0xbb,0xd7,0x5b,0xae,0x4e,0xa9,0x9e}};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dcomp = LoadLibraryW(L"dcomp.dll"), combase = LoadLibraryW(L"combase.dll");
    CHECK(dcomp && combase);
    StringFn create = (void *)GetProcAddress(combase, "WindowsCreateString");
    DeleteFn destroy = (void *)GetProcAddress(combase, "WindowsDeleteString");
    ActiveFn factory = (void *)GetProcAddress(dcomp, "DllGetActivationFactory");
    ClassFn getclass = (void *)GetProcAddress(dcomp, "DllGetClassObject");
    ActiveFn activate = (void *)GetProcAddress(combase, "RoActivateInstance");
    CHECK(create && destroy && factory && getclass && activate);
    Obj cls, name, f = (Obj)1, comp = NULL, other = NULL, brush, prop, clip, iface;
    const WCHAR className[] = L"Windows.UI.Composition.Compositor";
    CHECK(create(className, ARRAYSIZE(className)-1, &cls) == S_OK);
    CHECK(create(L"Offset", 6, &name) == S_OK);
    CHECK(getclass(&base, &closable, &f) == (HRESULT)0x80040111 && !f);
    CHECK(factory(cls, NULL) == E_POINTER);
    CHECK(factory(name, &f) == (HRESULT)0x80040111 && !f);
    CHECK(factory(cls, &f) == S_OK && f);
    CHECK(METHOD(f,6,ActiveFn)(f,&comp) == S_OK && comp);
    DROP(f);
    CHECK(activate(cls,&other) == S_OK && other && other != comp);
    DROP(other);
    CHECK(METHOD(comp,8,ColorFn)(comp,0x332211fe,&brush) == S_OK && brush);
    DWORD color = 0;
    CHECK(METHOD(brush,6,HRESULT (WINAPI *)(Obj,DWORD *))(brush,&color) == S_OK && color == 0x332211fe);
    CHECK(METHOD(brush,0,QI)(brush,&base,&iface) == S_OK && iface != brush);
    CHECK(METHOD(iface,6,ActiveFn)(iface,&other) == S_OK && other == comp);
    DROP(other);
    CHECK(METHOD(iface,8,ActiveFn)(iface,&prop) == S_OK && prop);
    int status = -1;
    float scalar = -1;
    CHECK(METHOD(prop,18,GetScalar)(prop,name,&scalar,&status) == S_OK && status == 2 && scalar == -1);
    CHECK(METHOD(prop,10,PutScalar)(prop,name,2.75f) == S_OK);
    CHECK(METHOD(prop,18,GetScalar)(prop,name,&scalar,&status) == S_OK && status == 0 && scalar == 2.75f);
    Vector3 vec = {{1.25f,-2.0f,3.75f}}, copy = {{0}};
    CHECK(METHOD(prop,12,PutVec3)(prop,name,vec) == S_OK);
    CHECK(METHOD(prop,18,GetScalar)(prop,name,&scalar,&status) == S_OK && status == 1 && scalar == 2.75f);
    CHECK(METHOD(prop,20,GetVec3)(prop,name,&copy,&status) == S_OK && status == 0);
    CHECK(!memcmp(&copy,&vec,sizeof(vec)));
    CHECK(METHOD(comp,16,InsetsFn)(comp,1.0f,2.25f,3.0f,4.5f,&clip) == S_OK);
    CHECK(METHOD(clip,6,GetFloat)(clip,&scalar) == S_OK && scalar == 4.5f);
    CHECK(METHOD(clip,12,GetFloat)(clip,&scalar) == S_OK && scalar == 2.25f);
    CHECK(METHOD(clip,9,PutFloat)(clip,-5.5f) == S_OK);
    CHECK(METHOD(clip,8,GetFloat)(clip,&scalar) == S_OK && scalar == -5.5f);
    CHECK(METHOD(comp,0,QI)(comp,&closable,&other) == S_OK);
    CHECK(METHOD(other,6,Close)(other) == S_OK);
    CHECK(METHOD(clip,6,GetFloat)(clip,&scalar) == (HRESULT)0x80000013 && scalar == -5.5f);
    DROP(other); DROP(clip); DROP(prop); DROP(iface); DROP(brush);
    CHECK(DROP(comp) == 0);
    CHECK(destroy(name) == S_OK && destroy(cls) == S_OK);
    puts("PASS theme_compositor");
    return 0;
}
