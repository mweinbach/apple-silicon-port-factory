#undef _WIN32_WINNT
#include "check.h"

struct input { const void *data; SIZE_T size; };
typedef HRESULT (WINAPI *pack_fn)(UINT, const struct input *, UINT, void **);
typedef HRESULT (WINAPI *unpack_fn)(const void *, SIZE_T, UINT, UINT, const UINT *, UINT, void **, UINT *);
typedef ULONG (WINAPI *release_fn)(void *);
typedef const BYTE *(WINAPI *bytes_fn)(void *);
typedef SIZE_T (WINAPI *size_fn)(void *);
#define SLOT(p,n,t) ((t)(*(void ***)(p))[n])
#define GET(m,t,name) ((t)(void *)GetProcAddress(m,#name))
#define SENTINEL ((void *)(UINT_PTR)0x1111)
static const DWORD ps4[] = {
    0x43425844,0x4e260eb1,0x229fa3ce,0x2c64d6b3,0xe8c71aea,
    1,56,1,36,0x52444853,12,0x40,3,0x0100003e
};
static const DWORD ps3[] = {0xffff0300,0xffff};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE old = LoadLibraryA("d3dcompiler_42.dll");
    CHECK(old && !GetProcAddress(old,"D3DCompressShaders") && !GetProcAddress(old,"D3DDecompressShaders"));
    HMODULE mods[] = { LoadLibraryA("d3dcompiler_43.dll"), LoadLibraryA("d3dcompiler_46.dll"), LoadLibraryA("d3dcompiler_47.dll") };
    struct input entries[] = {{ps4,sizeof(ps4)}, {ps3,sizeof(ps3)}};
    for (int i=0;i<3;++i) {
        pack_fn pack=GET(mods[i],pack_fn,D3DCompressShaders);
        unpack_fn unpack=GET(mods[(i+1)%3],unpack_fn,D3DDecompressShaders);
        CHECK(pack && unpack);
        void *archive=SENTINEL;
        CHECK(pack(2,entries,2,&archive)==E_FAIL && !archive);
        CHECK(pack(2,entries,1,&archive)==S_OK && archive);
        const BYTE *data=SLOT(archive,3,bytes_fn)(archive);
        SIZE_T size=SLOT(archive,4,size_fn)(archive);
        CHECK(size>76 && !memcmp(data,"BSCD\x01\0\x01\0",8) && !memcmp(data+32,"MSCF",4));
        UINT order[]={1,0,4}, total=0xaaaa;
        void *shaders[]={SENTINEL,SENTINEL,SENTINEL};
        CHECK(unpack(data,size-1,3,0,order,0,shaders,&total)==E_FAIL && shaders[0]==SENTINEL && total==0xaaaa);
        CHECK(unpack(data,size,3,0,order,1,shaders,&total)==E_FAIL && shaders[1]==SENTINEL && total==0xaaaa);
        CHECK(unpack(data,size,3,99,order,0,shaders,&total)==S_OK && total==2 && shaders[2]==SENTINEL);
        CHECK(shaders[0]!=SENTINEL && SLOT(shaders[0],4,size_fn)(shaders[0])==sizeof(ps3));
        CHECK(!memcmp(SLOT(shaders[0],3,bytes_fn)(shaders[0]),ps3,sizeof(ps3)));
        CHECK(shaders[1]!=SENTINEL && SLOT(shaders[1],4,size_fn)(shaders[1])>sizeof(ps4));
        const BYTE *dxbc=SLOT(shaders[1],3,bytes_fn)(shaders[1]);
        CHECK(!memcmp(dxbc,"DXBC",4) && !memcmp(dxbc+44,"SHDR",4));
        CHECK(!memcmp(dxbc+52,ps4+11,12) && !memcmp(dxbc+64,"ISGN",4) && !memcmp(dxbc+80,"OSGN",4));
        CHECK(!SLOT(shaders[0],2,release_fn)(shaders[0]));
        CHECK(!SLOT(shaders[1],2,release_fn)(shaders[1]));
        CHECK(!SLOT(archive,2,release_fn)(archive));
    }
    puts("PASS d3dx10_compress");
    return 0;
}
