// Decode TX_1, inspect a real CTAB parameter, change it through the FP
// bridge and verify shader output in a caller-owned padded texture.
#undef _WIN32_WINNT
#include "check.h"
#define SLOT(o,n,T) ((T)(*(void ***)(o))[n])
#define INVALIDCALL ((HRESULT)0x8876086c)
typedef HRESULT (WINAPI *create_fn)(const DWORD *,void **);
typedef HRESULT (WINAPI *fill_fn)(void *,void *);
typedef HRESULT (WINAPI *buffer_fn)(void *,void **);
typedef HRESULT (WINAPI *set_fn)(void *,const void *,float);
typedef HRESULT (WINAPI *defaults_fn)(void *);
typedef const void *(WINAPI *lookup_fn)(void *,const void *,LPCSTR);
typedef const void *(WINAPI *data_fn)(void *);
typedef ULONG (WINAPI *size_fn)(void *);
typedef struct {void **vt; DWORD data[6]; BOOL locked;} image;
typedef struct {INT pitch; void *bits;} mapping;
static UINT WINAPI levels(image *tex){(void)tex;return 1;}
static HRESULT WINAPI desc(image *tex,UINT level,DWORD *out){
    (void)tex;
    if(level) return E_FAIL;
    memset(out,0,32);
    out[0]=21; out[6]=2; out[7]=2;
    return S_OK;
}
static HRESULT WINAPI lock_rect(image *tex,UINT level,mapping *mapped,const RECT *rect,DWORD flags){
    if(tex->locked || level || rect || flags)return E_FAIL;
    mapped->pitch=12; mapped->bits=tex->data; tex->locked=TRUE;
    return S_OK;
}
static HRESULT WINAPI unlock(image *tex,UINT level){
    if(!tex->locked || level)return E_FAIL;
    tex->locked=FALSE; return S_OK;
}
int main(void){
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll=LoadLibraryA("d3dx9_24.dll");
    CHECK(dll);
    create_fn create=(create_fn)(void *)GetProcAddress(dll,"D3DXCreateTextureShader");
    fill_fn fill=(fill_fn)(void *)GetProcAddress(dll,"D3DXFillTextureTX");
    CHECK(create && fill);
    const DWORD code[]={0x54580100,0x0017fffe,0x42415443,
        28,48,0x54580100,1,28,0,0,52,2,1,56,72,
        0x637273,'x',0x30000,0x10001,1,0,0x3f200000,0,0,0,
        0x0012fffe,0x434c5846,2,
        0x10000003,1,0,3,0,0,4,0,
        0x10000001,1,0,2,0,0,4,3,0xffff};
    void *vt[21]={[13]=(void *)levels,[17]=(void *)desc,[19]=(void *)lock_rect,[20]=(void *)unlock};
    image tex={.vt=vt,.data={0,0,0xabcdef01,0,0,0x12345678}};
    void *obj=(void *)0x4321,*buf=NULL;
    CHECK(create(NULL,&obj)==INVALIDCALL && obj==(void *)0x4321);
    CHECK(create(code,&obj)==S_OK);
    CHECK(SLOT(obj,4,buffer_fn)(obj,&buf)==S_OK && SLOT(buf,4,size_fn)(buf)==16);
    const float *params=(const float *)SLOT(buf,3,data_fn)(buf);
    CHECK(params && params[0]==0.625f);
    const void *x=SLOT(obj,8,lookup_fn)(obj,NULL,"x");
    CHECK(x && !SLOT(obj,8,lookup_fn)(obj,NULL,"y"));
    CHECK(SLOT(obj,16,set_fn)(obj,x,1.0f)==S_OK && params[0]==1.0f);
    CHECK(fill(&tex,NULL)==INVALIDCALL && !tex.locked && !tex.data[0]);
    CHECK(fill(&tex,obj)==S_OK && !tex.locked);
    CHECK(tex.data[0]==0xff404000 && tex.data[1]==0xffbf4000 && tex.data[4]==0xffbfbf00);
    CHECK(tex.data[2]==0xabcdef01 && tex.data[5]==0x12345678);
    CHECK(SLOT(obj,10,defaults_fn)(obj)==S_OK && params[0]==0.625f);
    CHECK(!SLOT(obj,2,size_fn)(obj) && params[0]==0.625f && !SLOT(buf,2,size_fn)(buf));
    puts("PASS d3dx9_texture_shader");
    return 0;
}
