// Command ordering, shader bytecode retrieval and texture views.
#undef _WIN32_WINNT
#include "check.h"
#define FN(type, name, ...) \
    type (__cdecl *name)(__VA_ARGS__) = (void *)GetProcAddress(lib, "wined3d_" #name); \
    CHECK(name)
#define INVALID ((HRESULT)0x8876086c)
typedef struct { const DWORD *code; SIZE_T size; } shader_desc;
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
    FN(HRESULT,query_create,void *,UINT,void *,void *,void **);
    FN(HRESULT,query_issue,void *,UINT);
    FN(HRESULT,query_get_data,void *,void *,UINT,UINT);
    FN(ULONG,query_decref,void *);
    FN(HRESULT,shader_create_vs,void *,const shader_desc *,void *,void *,void **);
    FN(HRESULT,shader_create_ps,void *,const shader_desc *,void *,void *,void **);
    FN(HRESULT,shader_get_byte_code,void *,void *,UINT *);
    FN(ULONG,shader_decref,void *);
    FN(void,device_context_set_shader,void *,UINT,void *);
    FN(void *,device_context_get_shader,void *,UINT);
    FN(HRESULT,texture_create,void *,const UINT *,UINT,UINT,UINT,const void *,void *,void *,void **);
    FN(void *,texture_acquire_identity_srv,void *);
    FN(ULONG,texture_decref,void *);
    FN(ULONG,shader_resource_view_incref,void *);
    FN(ULONG,shader_resource_view_decref,void *);
    FN(void,device_context_set_shader_resource_views,void *,UINT,UINT,UINT,void **);
    FN(void *,device_context_get_shader_resource_view,void *,UINT,UINT);
    FN(HRESULT,rendertarget_view_create_from_sub_resource,void *,UINT,void *,void *,void **);
    FN(ULONG,rendertarget_view_decref,void *);
    FN(HRESULT,device_context_set_rendertarget_views,void *,UINT,UINT,void **,BOOL);
    FN(void,device_context_get_viewports,void *,UINT *,float *);
    FN(void,device_context_reset_state,void *);
    UINT level=0x5000;
    void *root=create(2), *dev=NULL;
    CHECK(root && device_create(root,get_adapter(root,0),1,NULL,0,4,&level,1,NULL,&dev)==S_OK);
    void *ctx=device_get_immediate_context(dev);
    CHECK(ctx && decref(root)==1);
    void *q=NULL;
    CHECK(query_create(dev,8,NULL,NULL,&q)==S_OK);
    BYTE data[7]={9,9,9,9,9,9,9};
    CHECK(query_get_data(q,data+1,4,0)==INVALID && data[1]==9);
    CHECK(query_issue(q,2)==S_OK && query_get_data(q,data+1,4,0)==S_FALSE);
    CHECK(query_issue(q,1)==S_OK && query_get_data(q,data+1,6,0)==S_OK);
    CHECK(data[0]==9 && data[1]==1 && data[2]==0 && data[3]==0 && data[4]==0 && data[5]==9);
    CHECK(query_decref(q)==0);
    const DWORD code[]={0xfffe0101,1,0xc00f0000,0x90e40000,0xffff};
    const shader_desc desc={code,(SIZE_T)-1};
    void *vs=(void *)13;
    CHECK(shader_create_ps(dev,&desc,NULL,NULL,&vs)==INVALID && vs==(void *)13);
    CHECK(shader_create_vs(dev,&desc,NULL,NULL,&vs)==S_OK);
    UINT len=0;
    CHECK(shader_get_byte_code(vs,NULL,&len)==S_OK && len==sizeof(code));
    DWORD bytes[5]={17,17,17,17,17};
    len--;
    CHECK(shader_get_byte_code(vs,bytes,&len)==INVALID && bytes[0]==17 && len==19);
    len++;
    CHECK(shader_get_byte_code(vs,bytes,&len)==S_OK);
    for (unsigned i=0;i<5;i++) CHECK(bytes[i]==code[i]);
    device_context_set_shader(ctx,1,vs);
    CHECK(device_context_get_shader(ctx,1)==vs && shader_decref(vs)==1);
    const UINT td[]={3,118,0,0,0,0x28,1,16,8,1,0};
    void *tex=NULL, *rtv=NULL;
    CHECK(texture_create(dev,td,1,3,0,NULL,NULL,NULL,&tex)==S_OK);
    void *srv=texture_acquire_identity_srv(tex);
    CHECK(srv && shader_resource_view_incref(srv)==2 && shader_resource_view_decref(srv)==1);
    device_context_set_shader_resource_views(ctx,0,0,1,&srv);
    CHECK(device_context_get_shader_resource_view(ctx,0,0)==srv);
    CHECK(rendertarget_view_create_from_sub_resource(tex,1,NULL,NULL,&rtv)==S_OK);
    CHECK(device_context_set_rendertarget_views(ctx,0,1,&rtv,1)==S_OK);
    CHECK(!device_context_get_shader_resource_view(ctx,0,0));
    float viewport[6]={0};
    device_context_get_viewports(ctx,NULL,viewport);
    CHECK(viewport[2]==8.0f && viewport[3]==4.0f && viewport[5]==1.0f);
    CHECK(rendertarget_view_decref(rtv)==1 && texture_decref(tex)==1);
    device_context_reset_state(ctx);
    CHECK(!device_context_get_shader(ctx,1));
    CHECK(device_decref(dev)==0);
    puts("PASS wined3d_pipeline");
    return 0;
}
