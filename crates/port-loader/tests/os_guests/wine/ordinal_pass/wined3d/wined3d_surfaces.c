// A float in argument 6 must come from the Win64 stack slot.
#undef _WIN32_WINNT
#include "check.h"
#define FN(type, name, ...) \
    type (__cdecl *name)(__VA_ARGS__) = (void *)GetProcAddress(lib, "wined3d_" #name); \
    CHECK(name)
typedef struct { UINT row,slice; BYTE *p; } mapped;
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib=LoadLibraryW(L"wined3d.dll");
    CHECK(lib);
    FN(void *,create,UINT);
    FN(void *,get_adapter,void *,UINT);
    FN(ULONG,decref,void *);
    FN(HRESULT,device_create,void *,void *,UINT,HWND,UINT,BYTE,const UINT *,UINT,void *,void **);
    FN(ULONG,device_decref,void *);
    FN(void *,device_get_immediate_context,void *);
    FN(HRESULT,texture_create,void *,const UINT *,UINT,UINT,UINT,const void *,void *,void *,void **);
    FN(ULONG,texture_decref,void *);
    FN(HRESULT,rendertarget_view_create_from_sub_resource,void *,UINT,void *,void *,void **);
    FN(ULONG,rendertarget_view_decref,void *);
    FN(HRESULT,device_context_set_rendertarget_views,void *,UINT,UINT,void **,BOOL);
    FN(HRESULT,device_context_set_depth_stencil_view,void *,void *);
    FN(HRESULT,device_clear,void *,UINT,const RECT *,UINT,const float *,float,UINT);
    FN(HRESULT,device_context_clear_rendertarget_view,void *,void *,const RECT *,UINT,const float *,float,UINT);
    FN(HRESULT,device_context_copy_sub_resource_region,void *,void *,UINT,UINT,UINT,UINT,void *,UINT,const UINT *,UINT);
    FN(HRESULT,device_context_blt,void *,void *,UINT,const RECT *,void *,UINT,const RECT *,UINT,const void *,UINT);
    FN(HRESULT,resource_map,void *,UINT,mapped *,const UINT *,UINT);
    FN(HRESULT,resource_unmap,void *,UINT);
    FN(void,device_context_reset_state,void *);
    UINT level=0x5000;
    void *root=create(2), *dev=NULL;
    CHECK(root && device_create(root,get_adapter(root,0),1,NULL,0,4,&level,1,NULL,&dev)==S_OK);
    void *ctx=device_get_immediate_context(dev);
    CHECK(ctx && decref(root)==1);
    const UINT td[]={3,118,0,0,0,0x20,13,4,4,1,0}, ds[]={3,75,0,0,0,0x40,13,4,4,1,0};
    const UINT rgba[]={3,58,0,0,0,0,14,4,4,1,0};
    void *tex=NULL,*depth=NULL,*other=NULL,*rtv=NULL,*dsv=NULL;
    CHECK(texture_create(dev,td,1,1,0,NULL,NULL,NULL,&tex)==S_OK);
    CHECK(texture_create(dev,ds,1,1,0,NULL,NULL,NULL,&depth)==S_OK);
    CHECK(texture_create(dev,rgba,1,1,0,NULL,NULL,NULL,&other)==S_OK);
    CHECK(rendertarget_view_create_from_sub_resource(tex,0,NULL,NULL,&rtv)==S_OK);
    CHECK(rendertarget_view_create_from_sub_resource(depth,0,NULL,NULL,&dsv)==S_OK);
    CHECK(device_context_set_rendertarget_views(ctx,0,1,&rtv,TRUE)==S_OK);
    CHECK(device_context_set_depth_stencil_view(ctx,dsv)==S_OK);
    float red[]={1,0,0,1};
    RECT area={0,0,2,4}, full={0,0,4,4}, smaller={1,1,2,2};
    CHECK(device_clear(dev,1,&area,7,red,0.5f,0xa1)==S_OK);
    CHECK(device_context_clear_rendertarget_view(ctx,dsv,&smaller,2,NULL,1.0f,0x55)==S_OK);
    mapped m={0};
    CHECK(resource_map(depth,0,&m,NULL,0x80000000)==S_OK);
    UINT v=0;
    memcpy(&v,m.p,4);
    CHECK(v==0xa1800000);
    memcpy(&v,m.p+m.row+4,4);
    CHECK(v==0xa1ffffff);
    CHECK(resource_unmap(depth,0)==S_OK);
    CHECK(device_context_blt(ctx,other,0,&full,tex,0,&full,0,NULL,1)==S_OK);
    UINT box[]={0,0,1,1,0,1};
    CHECK(FAILED(device_context_copy_sub_resource_region(ctx,other,0,0,0,0,tex,0,box,0)));
    CHECK(resource_map(other,0,&m,NULL,0x80000000)==S_OK);
    CHECK(m.p[0]==255 && m.p[1]==0 && m.p[2]==0 && m.p[3]==255 && m.p[8]==0);
    CHECK(resource_unmap(other,0)==S_OK);
    CHECK(device_context_blt(ctx,other,0,&full,tex,0,&full,0,NULL,4)==(HRESULT)0x8876086c);
    device_context_reset_state(ctx);
    CHECK(!rendertarget_view_decref(rtv) && !rendertarget_view_decref(dsv));
    CHECK(!texture_decref(tex) && !texture_decref(depth) && !texture_decref(other));
    CHECK(!device_decref(dev));
    puts("PASS wined3d_surfaces");
    return 0;
}
