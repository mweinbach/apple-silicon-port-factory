// Input and output storage is private to this guest. The device is never displayed.
#undef _WIN32_WINNT
#include "check.h"
#define INVALIDCALL ((HRESULT)0x8876086c)
#define METHOD(obj,slot,type) ((type)(*(void ***)(obj))[slot])
typedef struct { void **v; UINT refs,size; BOOL busy; BYTE bytes[257]; } object;
typedef HRESULT (WINAPI *generate_fn)(void *,const DWORD *,const float *,const float *,UINT,DWORD,void **);
typedef HRESULT (WINAPI *simple_fn)(void *,const DWORD *,const float *,const float *,void **);
typedef DWORD (WINAPI *query_fn)(void *);
typedef HRESULT (WINAPI *change_fn)(void *,UINT);
typedef HRESULT (WINAPI *clone_fn)(void *,DWORD,DWORD,void *,DWORD *,float *,void **);
typedef HRESULT (WINAPI *history_fn)(void *,DWORD *);
static object source,device,storage[8];
static float points[4][5]={{0},{2},{0,1},{2,1}};
static WORD faces[6]={0,1,2,2,1,3};
static DWORD attrs[2];
static const DWORD adj[6]={~0u,1,~0u,0,~0u,~0u};

static DWORD WINAPI add(object *obj) { return ++obj->refs; }
static DWORD WINAPI drop(object *obj) { return --obj->refs; }
static HRESULT WINAPI get_device(object *obj,void **out) { (void)obj; add(&device); *out=&device; return S_OK; }
static DWORD WINAPI nf(object *obj) { (void)obj; return 2; }
static DWORD WINAPI nv(object *obj) { (void)obj; return 4; }
static DWORD WINAPI stride(object *obj) { (void)obj; return 20; }
static DWORD WINAPI options(object *obj) { (void)obj; return 0x220; }
static HRESULT WINAPI decl(object *obj,void *out) {
    static const BYTE layout[]={0,0,0,0,2,0,0,0, 0,0,12,0,1,0,5,0, 255,0,0,0,17,0,0,0};
    (void)obj;memcpy(out,layout,sizeof(layout));return S_OK;
}
static HRESULT WINAPI vertices(object *obj,DWORD flags,void **out) { (void)obj;(void)flags;*out=points;return S_OK; }
static HRESULT WINAPI indices(object *obj,DWORD flags,void **out) { (void)obj;(void)flags;*out=faces;return S_OK; }
static HRESULT WINAPI attributes(object *obj,DWORD flags,void **out) { (void)obj;(void)flags;*out=attrs;return S_OK; }
static HRESULT WINAPI done(object *obj) { (void)obj;return S_OK; }
static HRESULT WINAPI lock(object *obj,UINT off,UINT len,void **out,DWORD flags) {
    (void)flags;
    if(off||len||obj->busy) return E_FAIL;
    obj->busy=TRUE;*out=obj->bytes+1;return S_OK;
}
static HRESULT WINAPI unlock(object *obj) {
    if(!obj->busy) return E_FAIL;
    obj->busy=FALSE;return S_OK;
}
static HRESULT WINAPI buffer(object *obj,UINT size,DWORD usage,DWORD format,DWORD pool,void **out,void *shared) {
    (void)obj;(void)usage;(void)format;
    if(!size||size>256||shared||pool!=1) return E_FAIL;
    for(UINT i=0;i<8;i++) if(!storage[i].refs) {
        storage[i].refs=1;storage[i].size=size;*out=storage+i;return S_OK;
    }
    return E_OUTOFMEMORY;
}
static HRESULT WINAPI declaration(object *obj,const void *elements,void **out) {
    if(!elements) return E_FAIL;
    return get_device(obj,out);
}
static void setup(void) {
    static void *mesh[26],*methods[87],*buffers[13];
    mesh[1]=methods[1]=buffers[1]=add;mesh[2]=methods[2]=buffers[2]=drop;
    mesh[4]=nf;mesh[5]=nv;mesh[7]=decl;mesh[8]=stride;mesh[9]=options;mesh[10]=get_device;
    mesh[15]=vertices;mesh[17]=indices;mesh[24]=attributes;mesh[16]=mesh[18]=mesh[25]=done;
    methods[26]=methods[27]=buffer;methods[86]=declaration;buffers[11]=lock;buffers[12]=unlock;
    device.v=methods;source.v=mesh;device.refs=source.refs=1;
    for(UINT i=0;i<8;i++) storage[i].v=buffers;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    setup();
    HMODULE early=LoadLibraryA("d3dx9_24.dll"),last=LoadLibraryA("d3dx9_43.dll");
    CHECK(early && last);
    simple_fn simplify=(simple_fn)(void *)GetProcAddress(early,"D3DXCreateSPMesh");
    generate_fn generate=(generate_fn)(void *)GetProcAddress(last,"D3DXGeneratePMesh");
    CHECK(simplify && generate);
    void *sp=(void *)7,*pm=(void *)8,*clone=NULL;
    CHECK(simplify(&source,NULL,NULL,NULL,&sp)==INVALIDCALL && sp==(void *)7);
    CHECK(generate(&source,adj,NULL,NULL,1,0,&pm)==INVALIDCALL && pm==(void *)8);
    CHECK(simplify(&source,adj,NULL,NULL,&sp)==S_OK && sp);
    CHECK(METHOD(sp,3,query_fn)(sp)==2 && METHOD(sp,16,query_fn)(sp)==4);
    CHECK(METHOD(sp,13,change_fn)(sp,1)==S_OK && METHOD(sp,4,query_fn)(sp)==3);
    CHECK(METHOD(sp,14,change_fn)(sp,4)==INVALIDCALL);
    DWORD order[4]={99,99,99,99};
    CHECK(METHOD(sp,11,clone_fn)(sp,0x220,0x102,&device,order,NULL,&clone)==S_OK && clone);
    for(UINT i=0;i<4;i++) CHECK(order[i]<4);
    CHECK(METHOD(clone,29,query_fn)(clone)==1 && METHOD(clone,28,query_fn)(clone)==2);
    CHECK(!METHOD(sp,2,query_fn)(sp));
    CHECK(generate(&source,adj,NULL,NULL,3,1,&pm)==S_OK && pm);
    CHECK(METHOD(pm,30,query_fn)(pm)==4 && METHOD(pm,31,query_fn)(pm)==3);
    CHECK(METHOD(pm,27,change_fn)(pm,3)==S_OK && METHOD(pm,4,query_fn)(pm)==1);
    DWORD history[4]={99,99,99,99};
    CHECK(METHOD(pm,38,history_fn)(pm,history)==S_OK && history[3]<3);
    CHECK(METHOD(pm,26,change_fn)(pm,2)==S_OK && METHOD(pm,5,query_fn)(pm)==4);
    CHECK(!METHOD(pm,2,query_fn)(pm) && !METHOD(clone,2,query_fn)(clone));
    CHECK(source.refs==1 && device.refs==1);
    for(UINT i=0;i<8;i++) CHECK(!storage[i].refs && !storage[i].busy);
    puts("PASS d3dx9_progressive_mesh");
    return 0;
}
