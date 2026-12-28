// Exercise mixed Win64 float slots and verify DrawPrimitiveUP payloads.
#undef _WIN32_WINNT
#include "check.h"
#define INVALIDCALL ((HRESULT)0x8876086c)
#define METHOD(object, index, type) ((type)(*(void ***)(object))[index])
typedef HRESULT (WINAPI *create_fn)(void *,void **);
typedef HRESULT (WINAPI *create_render_fn)(void *,UINT,UINT,DWORD,BOOL,DWORD,void **);
typedef HRESULT (WINAPI *simple_fn)(void *);
typedef ULONG (WINAPI *release_fn)(void *);
typedef HRESULT (WINAPI *set_float_fn)(void *,float);
typedef float (WINAPI *get_float_fn)(void *);
typedef HRESULT (WINAPI *draw_line_fn)(void *,const float *,DWORD,DWORD);
typedef HRESULT (WINAPI *begin_sprite_fn)(void *,DWORD);
typedef HRESULT (WINAPI *draw_sprite_fn)(void *,void *,const RECT *,const float *,const float *,DWORD);
typedef HRESULT (WINAPI *get_desc_fn)(void *,DWORD *);
typedef struct { void **vt; LONG refs; DWORD fvf, calls; void *bound; float first[3], uv[2]; DWORD color; } device;
static ULONG WINAPI retain(device *d) { return ++d->refs; }
static ULONG WINAPI release(device *d) { return --d->refs; }
static HRESULT WINAPI caps(device *d,DWORD *out) { (void)d; memset(out,0,304); out[60] = 1; return S_OK; }
static HRESULT WINAPI level_desc(device *d,UINT level,DWORD *out) { (void)d;
    if (level) return E_FAIL;
    memset(out,0,32);
    out[0]=21; out[6]=32; out[7]=16;
    return S_OK;
}
static HRESULT WINAPI fvf(device *d,DWORD code) { d->fvf=code; return S_OK; }
static HRESULT WINAPI texture(device *d,DWORD stage,void *p) {
    if(stage) return E_FAIL;
    d->bound=p; return S_OK;
}
static HRESULT WINAPI submit(device *d,UINT kind,UINT count,const BYTE *p,UINT stride) {
    if(!p) return E_FAIL;
    if(d->fvf==0x142) {
        if(kind!=4 || count!=2 || stride!=24 || !d->bound) return E_FAIL;
        memcpy(d->uv,p+16,8);
    } else if(d->fvf!=0x42 || kind!=4 || count!=2 || stride!=16 || d->bound) return E_FAIL;
    memcpy(d->first,p,12);
    memcpy(&d->color,p+12,4);
    d->calls++;
    return S_OK;
}
static HRESULT WINAPI state_block(device *d,UINT type,void **out) {
    if(type!=1) return E_FAIL;
    retain(d); *out=d; return S_OK;
}
static HRESULT WINAPI apply(device *d) { d->fvf=0; d->bound=NULL; return S_OK; }
static HRESULT WINAPI viewport(device *d, DWORD *p) { (void)d;
    const DWORD vp[6]={0,0,128,128,0,0x3f800000}; memcpy(p,vp,24); return S_OK;
}
static HRESULT WINAPI transform(device *d,DWORD index,const float *m) { (void)d;
    if(!m || (index!=2 && index!=3 && index!=256)) return E_FAIL;
    return S_OK;
}
static HRESULT WINAPI rs(device *d,DWORD key,DWORD value) { (void)d; (void)value; return key ? S_OK : E_FAIL; }
static HRESULT WINAPI tss(device *d,DWORD stage,DWORD key,DWORD value) { (void)d; (void)value; return stage<2 && key ? S_OK : E_FAIL; }
static HRESULT WINAPI shader(device *d,void *p) { (void)d; return p ? E_FAIL : S_OK; }

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"d3dx9_36.dll");
    CHECK(dll);
    create_fn line = (create_fn)(void *)GetProcAddress(dll,"D3DXCreateLine");
    create_fn sprite = (create_fn)(void *)GetProcAddress(dll,"D3DXCreateSprite");
    create_render_fn render = (create_render_fn)(void *)GetProcAddress(dll,"D3DXCreateRenderToSurface");
    CHECK(line && sprite && render);
    void *slots[119] = {[1]=(void *)retain,[2]=(void *)release,[5]=(void *)apply,[7]=(void *)caps,
        [17]=(void *)level_desc,[44]=(void *)transform,[48]=(void *)viewport,[57]=(void *)rs,
        [59]=(void *)state_block,[65]=(void *)texture,[67]=(void *)tss,[83]=(void *)submit,[89]=(void *)fvf,
        [92]=(void *)shader,[107]=(void *)shader};
    device dev = {.vt=slots,.refs=1}, tex = {.vt=slots,.refs=1};
    void *object=(void *)0x4321;
    CHECK(line(NULL,&object)==INVALIDCALL && object==(void *)0x4321);
    CHECK(line(&dev,&object)==S_OK && dev.refs==2);
    CHECK(METHOD(object,12,get_float_fn)(object)==1.0f);
    CHECK(METHOD(object,11,set_float_fn)(object,4.0f)==S_OK);
    CHECK(METHOD(object,11,set_float_fn)(object,-1.0f)==INVALIDCALL);
    CHECK(METHOD(object,12,get_float_fn)(object)==4.0f);
    CHECK(METHOD(object,4,simple_fn)(object)==S_OK);
    CHECK(METHOD(object,4,simple_fn)(object)==INVALIDCALL);
    const float points[4]={1,4,9,4};
    CHECK(METHOD(object,5,draw_line_fn)(object,points,2,0xff00ffcc)==S_OK);
    CHECK(dev.calls==1 && dev.first[0]==1 && dev.first[1]==2 && dev.color==0xff00ffcc);
    CHECK(METHOD(object,17,simple_fn)(object)==S_OK && dev.refs==2 && !dev.fvf);
    CHECK(METHOD(object,2,release_fn)(object)==0 && dev.refs==1);

    CHECK(sprite(&dev,&object)==S_OK);
    CHECK(METHOD(object,8,begin_sprite_fn)(object,3)==S_OK);
    RECT src={8,8,24,16}; float pos[]={10,11,0},center[]={2,1,0};
    CHECK(METHOD(object,9,draw_sprite_fn)(object,&tex,&src,center,pos,0xffabc123)==S_OK);
    CHECK(tex.refs==2 && dev.calls==1);
    CHECK(METHOD(object,10,simple_fn)(object)==S_OK && tex.refs==1 && dev.calls==2);
    CHECK(dev.first[0]==8 && dev.first[1]==10 && dev.color==0xffabc123 && dev.uv[0]==0.25f && dev.uv[1]==0.5f);
    CHECK(METHOD(object,11,simple_fn)(object)==S_OK && dev.calls==2);
    CHECK(METHOD(object,10,simple_fn)(object)==INVALIDCALL);
    CHECK(METHOD(object,2,release_fn)(object)==0 && dev.refs==1);

    CHECK(render(&dev,11,12,21,TRUE,75,&object)==S_OK);
    DWORD desc[6]={0,0,0,0,0,0x11223344};
    CHECK(METHOD(object,4,get_desc_fn)(object,desc)==S_OK);
    CHECK(desc[0]==11 && desc[1]==12 && desc[2]==21 && desc[3]==TRUE && desc[4]==75 && desc[5]==0x11223344);
    CHECK(METHOD(object,2,release_fn)(object)==0 && dev.refs==1);
    puts("PASS d3dx9_draw");
    return 0;
}
