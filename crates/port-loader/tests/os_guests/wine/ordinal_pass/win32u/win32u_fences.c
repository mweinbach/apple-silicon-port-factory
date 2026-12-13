// WDK monitored fence, CPU event notification and two virtual queues.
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
typedef struct { UINT device, pad, type, flags; UINT64 initial; volatile UINT64 *cpu;
    UINT64 gpu, reserved[5]; UINT shared, pad2, local, pad3; } Sync;
typedef struct { UINT device,count; UINT *handles; UINT64 *values; HANDLE event; UINT flags; } Wait;
typedef struct { UINT device,count; UINT *handles; UINT64 *values; UINT flags; } Signal;
typedef struct { UINT device,node,affinity,flags; void *data; UINT size,hint,context; } Context;
typedef struct { UINT context,count; UINT *handles; UINT64 *values; UINT64 reserved[7]; } QWait;
typedef struct { UINT count; UINT *handles; UINT flags,n; UINT *contexts; HANDLE event;
    UINT64 reserved[7]; } EventAfter;
_Static_assert(sizeof(Sync)==96 && sizeof(Wait)==40 && sizeof(Signal)==32, "sync packets");
_Static_assert(sizeof(Context)==40 && sizeof(QWait)==80 && sizeof(EventAfter)==96, "queue packets");
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"win32u.dll");
    CHECK(nt);
    BIND(CreateSynchronizationObject2); BIND(DestroySynchronizationObject);
    BIND(SignalSynchronizationObjectFromCpu); BIND(WaitForSynchronizationObjectFromCpu);
    BIND(CreateContextVirtual); BIND(DestroyContext);
    BIND(WaitForSynchronizationObjectFromGpu); BIND(SignalSynchronizationObjectFromGpu2);
    CHECK(CreateSynchronizationObject2(NULL)==INVALID);
    CHECK(SignalSynchronizationObjectFromCpu(NULL)==INVALID);
    CHECK(WaitForSynchronizationObjectFromCpu(NULL)==INVALID);
    CHECK(WaitForSynchronizationObjectFromGpu(NULL)==INVALID);
    CHECK(SignalSynchronizationObjectFromGpu2(NULL)==INVALID);
    CHECK(CreateContextVirtual(NULL)==INVALID);
    OPEN_DEVICE();
    if (list.count) {
        Sync f = {0}; f.device=c.device; f.type=5; f.initial=0x100000002ull;
        f.flags=2; f.local=0x1234;
        CHECK(CreateSynchronizationObject2(&f)==INVALID && f.local==0x1234 && !f.cpu);
        f.flags=1;
        CHECK(CreateSynchronizationObject2(&f)==0 && f.cpu && *f.cpu==f.initial && !f.gpu);
        CHECK(f.local && f.shared && f.local!=f.shared);
        HANDLE e = CreateEventW(NULL,FALSE,FALSE,NULL);
        HANDLE done = CreateEventW(NULL,FALSE,FALSE,NULL);
        CHECK(e && done);
        UINT64 target = f.initial + 4;
        Wait wait = { c.device,1,&f.local,&target,e,0 };
        CHECK(WaitForSynchronizationObjectFromCpu(&wait)==0);
        Context a={0}, b={0}; a.device=b.device=c.device;
        CHECK(CreateContextVirtual(&a)==0 && CreateContextVirtual(&b)==0);
        CHECK(a.context && b.context && a.context!=b.context);
        QWait q = {a.context,1,&f.local,&target,{0}};
        CHECK(WaitForSynchronizationObjectFromGpu(&q)==0);
        UINT queues[] = {a.context,a.context};
        EventAfter after = {0,NULL,2,2,queues,done,{0}};
        CHECK(SignalSynchronizationObjectFromGpu2(&after)==INVALID);
        queues[1]=b.context;
        CHECK(SignalSynchronizationObjectFromGpu2(&after)==0);
        UINT64 value=f.initial-1;
        Signal signal = {c.device,1,&f.local,&value,0};
        CHECK(SignalSynchronizationObjectFromCpu(&signal)==INVALID && *f.cpu==f.initial);
        value=target-1;
        CHECK(SignalSynchronizationObjectFromCpu(&signal)==0 && *f.cpu==value);
        CHECK(WaitForSingleObject(e,0)==WAIT_TIMEOUT && WaitForSingleObject(done,0)==WAIT_TIMEOUT);
        value=target;
        CHECK(SignalSynchronizationObjectFromCpu(&signal)==0 && *f.cpu==target);
        CHECK(WaitForSingleObject(e,0)==0 && WaitForSingleObject(done,0)==0);
        value=1; signal.flags=4;
        CHECK(SignalSynchronizationObjectFromCpu(&signal)==0 && *f.cpu==1);
        CHECK(DestroySynchronizationObject(&f.local)==0);
        CHECK(SignalSynchronizationObjectFromCpu(&signal)==INVALID);
        CHECK(DestroyContext(&a.context)==0 && DestroyContext(&b.context)==0);
        CHECK(DestroyContext(&a.context)==INVALID);
        CHECK(CloseHandle(done) && CloseHandle(e));
        CLOSE_DEVICE();
    }
    puts("PASS win32u_fences");
    return 0;
}
