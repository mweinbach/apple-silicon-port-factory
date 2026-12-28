// Exercise both mixed XMM arguments and Win64 stack slots beyond argument 16.
// The source and output buffers below live only in this guest.
#undef _WIN32_WINNT
#include "check.h"

#define INVALIDCALL ((HRESULT)0x8876086c)
#define METHOD(obj,slot,type) ((type)(*(void ***)(obj))[slot])
typedef struct { void **v; UINT refs,size; BOOL busy; BYTE bytes[257]; } object;
typedef HRESULT (WINAPI *create_fn)(void *,UINT,float,UINT,UINT,float,UINT,const DWORD *,
        const DWORD *,const float *,void *,float,void *,DWORD,void **,void **,void **,float *,UINT *);
typedef HRESULT (WINAPI *partition_fn)(void *,UINT,float,UINT,const DWORD *,const DWORD *,const float *,
        void *,float,void *,DWORD,void **,void **,void **,void **,float *,UINT *);
typedef DWORD (WINAPI *query_fn)(void *);
typedef void *(WINAPI *pointer_fn)(void *);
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
    HMODULE early=LoadLibraryA("d3dx9_24.dll"),first=LoadLibraryA("d3dx9_25.dll"),last=LoadLibraryA("d3dx9_43.dll");
    CHECK(early && first && last && !GetProcAddress(early,"D3DXUVAtlasCreate"));
    create_fn create=(create_fn)(void *)GetProcAddress(first,"D3DXUVAtlasCreate");
    partition_fn partition=(partition_fn)(void *)GetProcAddress(last,"D3DXUVAtlasPartition");
    CHECK(create && partition);
    // Globals are in the guest PE above 4 GiB. A truncated tail pointer
    // cannot update these outputs. Sentinels catch over-wide writes.
    static struct {
        ULONGLONG left;
        void *remap;
        DWORD guard1;
        float stretch;
        DWORD guard2;
        UINT count;
        DWORD guard3;
    } outputs={0x0123456789abcdefULL,NULL,0x1234,-2.f,0x4567,99,0x789a};
    void *mesh=(void *)7,*labels=NULL,*edges=NULL;
    CHECK(((UINT_PTR)&outputs>>32)!=0);
    CHECK(create(&source,0,0.f,256,128,2.f,0,adj,NULL,NULL,NULL,0.f,NULL,0,&mesh,&labels,&outputs.remap,&outputs.stretch,(UINT *)&outputs.stretch)==INVALIDCALL);
    CHECK(mesh==(void *)7 && !labels && !outputs.remap && outputs.stretch==-2.f && outputs.count==99);
    CHECK(create(&source,0,-1.f,256,128,2.f,0,adj,NULL,NULL,NULL,0.f,NULL,0,&mesh,&labels,&outputs.remap,&outputs.stretch,&outputs.count)==INVALIDCALL);
    CHECK(mesh==(void *)7 && !labels && !outputs.remap && outputs.stretch==-2.f && outputs.count==99);
    CHECK(create(&source,0,0.f,256,128,2.f,0,adj,NULL,NULL,NULL,0.f,NULL,0,&mesh,&labels,&outputs.remap,&outputs.stretch,&outputs.count)==S_OK);
    CHECK(mesh && labels && outputs.remap && outputs.stretch==0.f && outputs.count==1);
    CHECK(METHOD(mesh,4,query_fn)(mesh)==2 && METHOD(mesh,5,query_fn)(mesh)==4);
    CHECK(METHOD(labels,4,query_fn)(labels)==8 && METHOD(outputs.remap,4,query_fn)(outputs.remap)==16);
    DWORD *ids=METHOD(labels,3,pointer_fn)(labels);
    CHECK(ids && ids[0]==0 && ids[1]==0);
    BOOL found=FALSE;
    for(UINT i=0;i<8;i++) if(storage[i].refs && storage[i].size==80) {
        float uv[4][5];memcpy(uv,storage[i].bytes+1,sizeof(uv));found=TRUE;
        for(UINT v=0;v<4;v++) CHECK(uv[v][3]>=0.f && uv[v][3]<=1.f && uv[v][4]>=0.f && uv[v][4]<=1.f);
        CHECK(uv[0][3]!=uv[1][3] || uv[0][4]!=uv[1][4]);
    }
    CHECK(found && !METHOD(mesh,2,query_fn)(mesh) && !METHOD(labels,2,query_fn)(labels) && !METHOD(outputs.remap,2,query_fn)(outputs.remap));
    outputs.count=99;
    CHECK(partition(&source,1,0.f,0,adj,adj,NULL,NULL,0.f,NULL,0,&mesh,NULL,NULL,&edges,&outputs.stretch,&outputs.count)==S_OK);
    CHECK(outputs.count==1 && edges && METHOD(edges,4,query_fn)(edges)==24 && !memcmp(METHOD(edges,3,pointer_fn)(edges),adj,sizeof(adj)));
    CHECK(!METHOD(mesh,2,query_fn)(mesh) && !METHOD(edges,2,query_fn)(edges));
    CHECK(outputs.left==0x0123456789abcdefULL && outputs.guard1==0x1234 && outputs.guard2==0x4567 && outputs.guard3==0x789a);
    CHECK(source.refs==1 && device.refs==1);
    for(UINT i=0;i<8;i++) CHECK(!storage[i].refs && !storage[i].busy);
    puts("PASS d3dx9_uv_atlas");
    return 0;
}
