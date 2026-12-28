// Exercise the SDK 25 clone slot, shared parameter storage, compiler
// bytecode and an SDK 43 pass routed through a guest state callback.
#undef _WIN32_WINNT
#include "check.h"
#define INVALIDCALL ((HRESULT)0x8876086c)
#define SLOT(obj,n,T) ((T)(*(void ***)(obj))[n])
typedef HRESULT (WINAPI *create_fn)(void *,const void *,UINT,const void *,void *,DWORD,void *,void **,void **);
typedef HRESULT (WINAPI *create_compiler_fn)(const char *,UINT,const void *,void *,DWORD,void **,void **);
typedef HRESULT (WINAPI *pool_fn)(void **);
typedef HRESULT (WINAPI *compile_fn)(void *,DWORD,void **,void **);
typedef HRESULT (WINAPI *clone_fn)(void *,void *,void **);
typedef ULONG (WINAPI *release_fn)(void *);
typedef const void *(WINAPI *ptr_fn)(void *);
typedef DWORD (WINAPI *size_fn)(void *);
typedef HRESULT (WINAPI *set_float_fn)(void *,const void *,float);
typedef HRESULT (WINAPI *get_float_fn)(void *,const void *,float *);
typedef HRESULT (WINAPI *set_int_fn)(void *,const void *,int);
typedef HRESULT (WINAPI *begin_fn)(void *,UINT *,DWORD);
typedef HRESULT (WINAPI *begin_pass_fn)(void *,UINT);
typedef HRESULT (WINAPI *simple_fn)(void *);
typedef HRESULT (WINAPI *raw_fn)(void *,const void *,const void *,UINT,UINT);
typedef struct {void **vt; LONG refs; DWORD key,value,calls;} device;
static ULONG WINAPI retain(device *d){return ++d->refs;}
static ULONG WINAPI release(device *d){return --d->refs;}
static HRESULT WINAPI apply(device *d,DWORD key,DWORD value){
    d->key=key; d->value=value; d->calls++;
    return S_OK;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE early=LoadLibraryW(L"d3dx9_25.dll"),current=LoadLibraryA("d3dx9_43.dll");
    CHECK(early && current);
    create_fn create25=(create_fn)(void *)GetProcAddress(early,"D3DXCreateEffect");
    create_fn create43=(create_fn)(void *)GetProcAddress(current,"D3DXCreateEffect");
    create_compiler_fn compiler=(create_compiler_fn)(void *)GetProcAddress(early,"D3DXCreateEffectCompiler");
    pool_fn make_pool=(pool_fn)(void *)GetProcAddress(current,"D3DXCreateEffectPool");
    CHECK(create25 && create43 && compiler && make_pool);
    void *vt[119]={[1]=(void *)retain,[2]=(void *)release,[57]=(void *)apply};
    device d={.vt=vt,.refs=1};
    const char src[]="#define TEST 19\nshared int Value=TEST; float Width=1; technique Draw {pass First{AlphaRef=<Value>;}}";
    void *c=NULL,*pool=NULL,*old=NULL,*effect=NULL,*clone=NULL,*blob=NULL,*errors=NULL;
    CHECK(make_pool(NULL)==INVALIDCALL && make_pool(&pool)==S_OK);
    CHECK(compiler(src,sizeof(src),NULL,NULL,0,&c,&errors)==S_OK && c && !errors);
    CHECK(SLOT(c,59,compile_fn)(c,0,&blob,&errors)==S_OK && blob && !errors);
    CHECK(!SLOT(c,2,release_fn)(c));
    const DWORD *words=(const DWORD *)SLOT(blob,3,ptr_fn)(blob);
    DWORD len=SLOT(blob,4,size_fn)(blob);
    CHECK(words && len>32 && words[0]==0xfeff0901);
    CHECK(create25(&d,src,sizeof(src),NULL,NULL,0,pool,&old,NULL)==S_OK && d.refs==2);
    CHECK(SLOT(old,76,clone_fn)(old,&d,&clone)==S_OK && d.refs==3);
    CHECK(!SLOT(clone,2,release_fn)(clone) && d.refs==2);
    CHECK(create43(&d,words,len,NULL,NULL,0,pool,&effect,NULL)==S_OK && d.refs==3);
    CHECK(!SLOT(blob,2,release_fn)(blob));
    CHECK(SLOT(effect,30,set_float_fn)(effect,"Width",2.75f)==S_OK);
    float f=-1.0f;
    CHECK(SLOT(effect,31,get_float_fn)(effect,"Missing",&f)==INVALIDCALL && f==-1);
    CHECK(SLOT(effect,31,get_float_fn)(effect,"Width",&f)==S_OK && f==2.75f);
    CHECK(SLOT(effect,78,raw_fn)(effect,"Width",&f,2,4)==INVALIDCALL);
    CHECK(SLOT(effect,64,begin_pass_fn)(effect,0)==INVALIDCALL);
    UINT passes=99;
    CHECK(SLOT(effect,63,begin_fn)(effect,&passes,1)==S_OK && passes==1);
    CHECK(SLOT(effect,64,begin_pass_fn)(effect,1)==INVALIDCALL && !d.calls);
    CHECK(SLOT(effect,64,begin_pass_fn)(effect,0)==S_OK && d.calls==1 && d.key==24 && d.value==19);
    CHECK(SLOT(old,26,set_int_fn)(old,"Value",44)==S_OK);
    CHECK(SLOT(effect,65,simple_fn)(effect)==S_OK && d.calls==2 && d.value==44);
    CHECK(SLOT(effect,66,simple_fn)(effect)==S_OK && SLOT(effect,67,simple_fn)(effect)==S_OK);
    CHECK(!SLOT(old,2,release_fn)(old) && !SLOT(effect,2,release_fn)(effect) && d.refs==1);
    CHECK(!SLOT(pool,2,release_fn)(pool));
    puts("PASS d3dx9_effect");
    return 0;
}
