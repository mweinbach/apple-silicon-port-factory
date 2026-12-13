#undef _WIN32_WINNT
#include "check.h"
typedef BOOL (WINAPI *create_fn)(PVOID *);
typedef BOOL (WINAPI *delete_fn)(PVOID);
typedef BOOL (WINAPI *set_fn)(PVOID,ULONG,PVOID,ULONG);
typedef BOOL (WINAPI *query_fn)(PVOID,ULONG,PVOID,ULONG,PULONG);
typedef BOOL (WINAPI *event_fn)(PVOID,PHANDLE);
typedef BOOL (WINAPI *dequeue_fn)(PVOID,DWORD,PVOID *);
typedef BOOL (WINAPI *enter_fn)(PUMS_SCHEDULER_STARTUP_INFO);
typedef PVOID (WINAPI *current_fn)(void);
typedef BOOL (WINAPI *affinity_fn)(HANDLE,const GROUP_AFFINITY *,PGROUP_AFFINITY);
typedef DWORD (WINAPI *apc_fn)(PAPCFUNC,HANDLE,ULONG_PTR,DWORD);

static current_fn current;
static delete_fn delete_ctx, delete_list;
static volatile int scheduler_ok;
static volatile ULONG_PTR apc_seen;

static VOID WINAPI apc(ULONG_PTR data) { apc_seen=data; }

static VOID WINAPI scheduler(UMS_SCHEDULER_REASON reason, ULONG_PTR payload, PVOID arg) {
    PVOID ctx=current();
    scheduler_ok=(reason==UmsSchedulerStartup && !payload && ctx &&
        !delete_ctx(ctx) && !delete_list(arg) && GetLastError()==ERROR_BUSY);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE k=LoadLibraryA("kernel32.dll"), base=LoadLibraryA("kernelbase.dll");
    CHECK(k && base);
    create_fn create_ctx=(create_fn)(void *)GetProcAddress(k,"CreateUmsThreadContext");
    create_fn create_list=(create_fn)(void *)GetProcAddress(k,"CreateUmsCompletionList");
    delete_ctx=(delete_fn)(void *)GetProcAddress(k,"DeleteUmsThreadContext");
    delete_list=(delete_fn)(void *)GetProcAddress(k,"DeleteUmsCompletionList");
    set_fn set=(set_fn)(void *)GetProcAddress(k,"SetUmsThreadInformation");
    query_fn query=(query_fn)(void *)GetProcAddress(k,"QueryUmsThreadInformation");
    event_fn get_event=(event_fn)(void *)GetProcAddress(k,"GetUmsCompletionListEvent");
    dequeue_fn dequeue=(dequeue_fn)(void *)GetProcAddress(k,"DequeueUmsCompletionListItems");
    enter_fn enter=(enter_fn)(void *)GetProcAddress(k,"EnterUmsSchedulingMode");
    current=(current_fn)(void *)GetProcAddress(k,"GetCurrentUmsThread");
    apc_fn queue=(apc_fn)(void *)GetProcAddress(base,"QueueUserAPC2");
    affinity_fn affinity=(affinity_fn)(void *)GetProcAddress(base,"SetProcessGroupAffinity");
    CHECK(create_ctx && create_list && delete_ctx && delete_list && set && query);
    CHECK(get_event && dequeue && enter && current && queue && affinity);
    PVOID ctx=NULL, list=NULL, saved=(PVOID)0x33;
    HANDLE event=NULL;
    ULONG size=0;
    CHECK(create_ctx(&ctx) && create_list(&list));
    CHECK(set(ctx,UmsThreadUserContext,&list,sizeof(list)));
    CHECK(!query(ctx,UmsThreadUserContext,&saved,7,&size) && saved==(PVOID)0x33 && size==8);
    CHECK(query(ctx,UmsThreadUserContext,&saved,8,&size) && saved==list);
    CHECK(get_event(list,&event) && WaitForSingleObject(event,0)==WAIT_TIMEOUT);
    CHECK(!dequeue(list,0,&saved) && GetLastError()==ERROR_TIMEOUT && saved==list);
    UMS_SCHEDULER_STARTUP_INFO info={UMS_VERSION,list,scheduler,list};
    CHECK(!current() && enter(&info) && scheduler_ok && !current());
    CHECK(delete_ctx(ctx) && !delete_ctx(ctx) && delete_list(list));
    CHECK(!queue(apc,GetCurrentThread(),1,1) && GetLastError()==ERROR_NOT_SUPPORTED);
    CHECK(queue(apc,GetCurrentThread(),0x11,0) && !apc_seen);
    CHECK(SleepEx(0,TRUE)==WAIT_IO_COMPLETION && apc_seen==0x11);
    GROUP_AFFINITY mask={0},old={0};
    DWORD_PTR sys;
    CHECK(GetProcessAffinityMask(GetCurrentProcess(),&mask.Mask,&sys));
    CHECK(affinity(GetCurrentProcess(),&mask,&old) && old.Mask==mask.Mask);
    mask.Group=1; old.Mask=1;
    CHECK(!affinity(GetCurrentProcess(),&mask,&old) && old.Mask==1);
    puts("PASS kernel_scheduling");
    return 0;
}
