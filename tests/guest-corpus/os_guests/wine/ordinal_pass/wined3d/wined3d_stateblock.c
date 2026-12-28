// Public Wine 12 stateblock_state offsets under LLP64.
#undef _WIN32_WINNT
#include "check.h"
#define FN(type, name, ...) \
    type (__cdecl *name)(__VA_ARGS__) = (void *)GetProcAddress(lib, "wined3d_" #name); \
    CHECK(name)
static UINT word(const BYTE *base, size_t pos) {
    UINT v;
    memcpy(&v,base+pos,sizeof(v));
    return v;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib=LoadLibraryW(L"wined3d.dll");
    CHECK(lib);
    FN(void *,create,UINT);
    FN(void *,get_adapter,void *,UINT);
    FN(ULONG,decref,void *);
    FN(HRESULT,device_create,void *,void *,UINT,HWND,UINT,BYTE,const UINT *,UINT,void *,void **);
    FN(ULONG,device_decref,void *);
    FN(HRESULT,stateblock_create,void *,void *,UINT,void **);
    FN(ULONG,stateblock_decref,void *);
    FN(const BYTE *,stateblock_get_state,void *);
    FN(void,stateblock_capture,void *,void *);
    FN(void,stateblock_apply,void *,void *);
    FN(void,stateblock_reset,void *);
    FN(void,stateblock_set_render_state,void *,UINT,UINT);
    FN(void,stateblock_set_sampler_state,void *,UINT,UINT,UINT);
    FN(HRESULT,stateblock_set_vs_consts_f,void *,UINT,UINT,const void *);
    FN(HRESULT,stateblock_get_vs_consts_f,void *,UINT,UINT,void *);
    FN(HRESULT,stateblock_set_light_enable,void *,UINT,BOOL);
    FN(HRESULT,stateblock_get_light,void *,UINT,void *,BOOL *);
    FN(HRESULT,device_validate_device,void *,const void *,UINT *);
    UINT level=0x5000;
    void *root=create(2),*dev=NULL,*primary=NULL,*pixel=NULL;
    CHECK(root && !device_create(root,get_adapter(root,0),1,NULL,0,4,&level,1,NULL,&dev));
    CHECK(decref(root)==1);
    CHECK(!stateblock_create(dev,NULL,5,&primary));
    const BYTE *s=stateblock_get_state(primary);
    CHECK(s && word(s,8744+7*4)==1 && word(s,8744+137*4)==1);
    CHECK(word(s,11448+256*64+60)==0x3f800000);
    CHECK(!stateblock_create(dev,primary,2,&pixel));
    stateblock_set_render_state(primary,7,0);
    stateblock_set_render_state(primary,137,0);
    stateblock_apply(pixel,primary);
    CHECK(word(s,8744+7*4)==1 && word(s,8744+137*4)==0);
    stateblock_set_render_state(primary,7,0);
    stateblock_capture(pixel,primary);
    stateblock_set_render_state(primary,7,1);
    stateblock_apply(pixel,primary);
    CHECK(word(s,8744+7*4)==0);
    UINT data[]={0x7fc01234,0x80000000,3,4};
    CHECK(!stateblock_set_vs_consts_f(primary,255,1,data));
    CHECK(FAILED(stateblock_set_vs_consts_f(primary,255,2,data)));
    BYTE dst[18];
    memset(dst,0xcc,sizeof(dst));
    CHECK(!stateblock_get_vs_consts_f(primary,255,1,dst+1));
    CHECK(!memcmp(data,dst+1,16) && dst[0]==0xcc && dst[17]==0xcc);
    BOOL enabled=-1;
    UINT light[26];
    CHECK(FAILED(stateblock_get_light(primary,1234,light,&enabled)) && enabled==-1);
    CHECK(!stateblock_set_light_enable(primary,1234,TRUE));
    CHECK(!stateblock_get_light(primary,1234,light,&enabled));
    CHECK(enabled==128 && light[0]==3 && light[18]==0x3f800000);
    UINT n=0;
    CHECK(!device_validate_device(dev,s,&n) && n==1);
    stateblock_set_sampler_state(primary,19,6,0);
    n=77;
    CHECK(device_validate_device(dev,s,&n)==(HRESULT)0x88760822 && n==77);
    stateblock_reset(primary);
    CHECK(stateblock_get_state(primary)==s && word(s,8744+7*4)==1);
    CHECK(!stateblock_decref(pixel) && !stateblock_decref(primary));
    CHECK(!device_decref(dev));
    puts("PASS wined3d_stateblock");
    return 0;
}
