// Untyped standard heap, legacy share and NT handle lifetime.
#undef _WIN32_WINNT
#include "check.h"
typedef LONG (WINAPI *Kmt)(void *);
#define BIND(name) Kmt name = (Kmt)(void *)GetProcAddress(nt, "NtGdiDdDDI" #name); CHECK(name)
#define INVALID ((LONG)0xc000000d)
typedef struct { UINT handle; LUID luid; UINT sources; BOOL precise; } Info;
typedef struct { UINT count; Info *items; } List;
typedef struct { UINT adapter, pad, flags, device; UINT64 rest[6]; } Create;
#define OPEN_DEVICE() \
    BIND(EnumAdapters2); BIND(CloseAdapter); BIND(CreateDevice); BIND(DestroyDevice); \
    Info info = {0}; List list = {1,&info}; Create c = {0}; \
    CHECK(EnumAdapters2(&list) == 0 && list.count <= 1); \
    if (list.count != 0) { \
        c.adapter = info.handle; CHECK(CreateDevice(&c)==0 && c.device); \
    } else { \
        CHECK(CreateDevice(&c) == INVALID && !c.device); \
    }
#define CLOSE_DEVICE() do { CHECK(DestroyDevice(&c.device)==0); CHECK(CloseAdapter(&info.handle)==0); } while(0)
typedef LONG (WINAPI *Share)(UINT,const UINT *,const void *,DWORD,HANDLE *);
typedef struct { UINT type; SIZE_T bytes; UINT flags; } Standard;
typedef struct { UINT local; void *memory; void *driver; UINT size,source,flags;
    UINT64 gpu; UINT priority; UINT reserved[11]; } Alloc;
typedef struct { UINT device,resource,shared; void *runtime; UINT size;
    Standard *standard; UINT privateSize,count; Alloc *items; UINT flags; HANDLE opaque; } Make;
typedef struct { UINT device,resource; UINT *items; UINT count,flags; } Destroy;
typedef struct { UINT device,allocation,flags; void *address; } LockPacket;
typedef struct { UINT adapter,global; void *data; UINT size; } Runtime;
typedef struct { UINT device,resource; UINT *items; UINT count; UINT *values; } Property;
typedef struct { UINT device; HANDLE shared; void *data; UINT size,driver,other,count; } Query;
_Static_assert(sizeof(Alloc)==96 && sizeof(Standard)==24 && sizeof(Make)==72, "KMT allocation");
_Static_assert(sizeof(Destroy)==24 && sizeof(LockPacket)==24 && sizeof(Runtime)==24, "KMT lock");
_Static_assert(sizeof(Property)==32 && sizeof(Query)==40, "KMT queries");
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt=LoadLibraryW(L"win32u.dll");
    CHECK(nt);
    BIND(CreateAllocation2); BIND(DestroyAllocation2); BIND(Lock2); BIND(Unlock2);
    BIND(GetRuntimeData); BIND(QueryResourceInfoFromNtHandle);
    BIND(SetAllocationPriority); BIND(GetAllocationPriority); BIND(QueryAllocationResidency);
    Share share=(Share)(void*)GetProcAddress(nt,"NtGdiDdDDIShareObjects");
    CHECK(share && share(0,NULL,NULL,0,NULL)==INVALID);
    CHECK(CreateAllocation2(NULL)==INVALID && DestroyAllocation2(NULL)==INVALID);
    CHECK(Lock2(NULL)==INVALID && Unlock2(NULL)==INVALID);
    OPEN_DEVICE();
    if (list.count) {
        BYTE *memory=VirtualAlloc(NULL,4096,MEM_COMMIT|MEM_RESERVE,PAGE_READWRITE);
        CHECK(memory);
        BYTE runtime[4]={1,2,3,4};
        Standard standard={1,4095,0};
        Alloc item={0}; item.memory=memory; item.local=0xbaad;
        Make desc={0}; desc.device=c.device; desc.standard=&standard; desc.runtime=runtime;
        desc.size=4; desc.flags=0x10023; desc.items=&item; desc.count=1;
        CHECK(CreateAllocation2(&desc)==INVALID && item.local==0xbaad && !desc.resource);
        standard.bytes=4096;
        CHECK(CreateAllocation2(&desc)==0 && item.local && desc.resource && desc.shared);
        memset(runtime,0,sizeof(runtime));
        Runtime get={info.handle,desc.shared,runtime,3};
        CHECK(GetRuntimeData(&get)==INVALID && runtime[0]==0);
        get.size=4;
        CHECK(GetRuntimeData(&get)==0 && !memcmp(runtime,"\1\2\3\4",4));
        Destroy destroy={c.device,desc.resource,NULL,0,0};
        LockPacket lock={c.device,item.local,0,NULL};
        CHECK(Lock2(&lock)==0 && lock.address==memory);
        ((BYTE*)lock.address)[42]=0x57;
        CHECK(memory[42]==0x57);
        CHECK(DestroyAllocation2(&destroy)==(LONG)0xc01e0102);
        CHECK(Unlock2(&lock)==0 && Unlock2(&lock)==INVALID);
        UINT value=0x78000123;
        Property prop={c.device,desc.resource,NULL,0,&value};
        CHECK(SetAllocationPriority(&prop)==0);
        CHECK(QueryAllocationResidency(&prop)==0 && value==2);
        CHECK(GetAllocationPriority(&prop)==0 && value==0x78000123);
        CHECK(DestroyAllocation2(&destroy)==0 && GetRuntimeData(&get)==INVALID);
        desc.resource=0; desc.shared=0; desc.flags|=64;
        CHECK(CreateAllocation2(&desc)==0 && !desc.shared && desc.resource);
        HANDLE h=NULL;
        CHECK(share(1,&desc.resource,NULL,0,&h)==(LONG)0xc0000022 && !h);
        CHECK(share(1,&desc.resource,NULL,1,&h)==0 && h);
        destroy.resource=desc.resource;
        CHECK(DestroyAllocation2(&destroy)==0);
        Query query={0}; query.device=c.device; query.shared=h;
        CHECK(QueryResourceInfoFromNtHandle(&query)==0 && query.size==4 && query.count==1);
        CHECK(CloseHandle(h));
        query.count=0xbeef;
        CHECK(QueryResourceInfoFromNtHandle(&query)==(LONG)0xc0000008 && query.count==0xbeef);
        CHECK(VirtualFree(memory,0,MEM_RELEASE));
        CLOSE_DEVICE();
    }
    puts("PASS win32u_heaps");
    return 0;
}
