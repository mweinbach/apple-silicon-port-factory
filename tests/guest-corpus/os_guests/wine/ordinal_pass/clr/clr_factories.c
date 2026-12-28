// A tiny in-process creator map. No external DLL or service is activated.
#undef _WIN32_WINNT
#include "check.h"
typedef UINT_PTR Str;
typedef HRESULT (*create_string)(LPCWSTR,UINT,Str *);
typedef HRESULT (*drop_string)(Str);
typedef HRESULT (*activate_fn)(Str,const GUID *,void **);
typedef HRESULT (*factory_fn)(void *,Str,void **);
typedef BYTE (*terminate_fn)(void *);
typedef void *(*register_fn)(void **,void **,void (*)(void));
typedef ULONG (*ref_fn)(void *);
typedef struct {
    void *create, *name, *trust;
    UINT_PTR *cache;
    LPCWSTR server;
} Entry;
typedef struct {
    void **vt;
    UINT live;
    UINT_PTR lock;
    Entry *table[4];
} Module;
#define LOAD(t,n) ((t)(void*)GetProcAddress(dll,n))
#define SLOT(o,i,t) ((t)(*(void ***)(o))[i])
static const GUID factory_id={0x35,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const GUID unknown_id={0,0,0,{0xc0,0,0,0,0,0,0,0x46}};
static const GUID inspectable={0xaf86e2e0,0xb12d,0x4c6a,{0x9c,0x5a,0xd7,0xaa,0x65,0x10,0x1e,0x90}};
static ULONG refs=1;
static ULONG WINAPI retain(void *obj) { (void)obj; return ++refs; }
static ULONG WINAPI release(void *obj) { (void)obj; return --refs; }
static HRESULT WINAPI query(void *p,const GUID *iid,void **out) {
    *out=NULL;
    if (memcmp(iid,&factory_id,16) && memcmp(iid,&unknown_id,16) && memcmp(iid,&inspectable,16)) {
        return E_NOINTERFACE;
    }
    *out=p;
    retain(p);
    return S_OK;
}
static void *vt[]={query,retain,release};
static void **factory=vt;
static UINT mode;
static HRESULT WINAPI creator(UINT *flags,Entry *entry,const GUID *iid,void **out) {
    if (entry->create!=(void*)creator || memcmp(iid,&factory_id,16)) return E_INVALIDARG;
    mode=*flags;
    *out=&factory;
    ++refs;
    return S_OK;
}
static LPCWSTR class_name(void){return L"Test.Registered";}
static UINT live(Module *m){return m->live;}
static Entry **begin(Module *m){return m->table;}
static Entry **middle(Module *m){return m->table+1;}
static Entry **end(Module *m){return m->table+3;}
static void *lock(Module *m){return &m->lock;}
static void on_exit(void){}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll=LoadLibraryA("vccorlib140.dll");
    HMODULE base=LoadLibraryA("combase.dll");
    CHECK(dll && base);
    create_string make=(create_string)(void*)GetProcAddress(base,"WindowsCreateString");
    drop_string drop=(drop_string)(void*)GetProcAddress(base,"WindowsDeleteString");
    activate_fn find=(activate_fn)(void*)GetProcAddress(base,"RoGetActivationFactory");
    factory_fn get=LOAD(factory_fn,"?GetActivationFactory@Details@Platform@@YAJPEAVModuleBase@1WRL@Microsoft@@PEAUHSTRING__@@PEAPEAUIActivationFactory@@@Z");
    terminate_fn terminate=LOAD(terminate_fn,"?TerminateModule@Details@Platform@@YA_NPEAVModuleBase@1WRL@Microsoft@@@Z");
    register_fn install=LOAD(register_fn,"?RegisterFactories@Details@Platform@@YAPE$AAVObject@2@PEAPEAVModuleBase@1WRL@Microsoft@@PEAPEAU__abi_Module@@P6AXXZ@Z");
    CHECK(make && drop && find && get && terminate && install);
    UINT_PTR cache[2]={0};
    Entry entry={creator,class_name,NULL,cache,NULL};
    void *methods[]={NULL,NULL,NULL,live,begin,middle,end,lock};
    Module m={methods,0,0,{NULL,NULL,&entry,NULL}};
    Str good,bad;
    CHECK(make(class_name(),15,&good)==S_OK);
    CHECK(make(L"Test.registered",15,&bad)==S_OK);
    void *obj=(void*)(UINT_PTR)1;
    CHECK(get(&m,0,&obj)==E_INVALIDARG && !obj);
    CHECK(get(&m,bad,&obj)==CLASS_E_CLASSNOTAVAILABLE && !obj);
    CHECK(get(&m,good,&obj)==S_OK && obj==&factory && mode==5 && refs==2);
    typedef void *(*encode_fn)(void *);
    HMODULE kernel=LoadLibraryA("kernel32.dll");
    encode_fn encode=(encode_fn)(void*)GetProcAddress(kernel,"EncodePointer");
    CHECK(encode);
    cache[0]=(UINT_PTR)encode(obj);
    m.live=1;
    CHECK(!terminate(&m) && cache[0] && refs==2);
    m.live=0;
    CHECK(terminate(&m) && !cache[0] && refs==1);
    void *current=&m,*abi=NULL;
    void *owner=install(&current,&abi,on_exit);
    CHECK(owner && current!=&m && abi && cache[1]);
    CHECK(find(good,&factory_id,&obj)==S_OK && obj==&factory && mode==6 && refs==2);
    CHECK(SLOT(obj,2,ref_fn)(obj)==1);
    CHECK(SLOT(owner,2,ref_fn)(owner)==0);
    CHECK(current==&m && !abi && !cache[1] && refs==1);
    CHECK(find(good,&factory_id,&obj)==REGDB_E_CLASSNOTREG && !obj);
    CHECK(drop(good)==S_OK && drop(bad)==S_OK);
    puts("PASS clr_factories");
    return 0;
}
