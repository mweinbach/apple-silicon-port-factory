#undef _WIN32_WINNT
#include "check.h"
typedef struct { ULONG first, count; } head;
typedef struct { ULONG next, type; UINT64 address, size; ULONG args[4]; } item;
typedef BYTE (WINAPI *free_t)(head *,item *);
typedef BYTE (WINAPI *push_t)(head *,item *,void **);
typedef BYTE (WINAPI *flush_t)(head *);
typedef item *(WINAPI *pop_t)(head *);
typedef item *(WINAPI *take_t)(head *,BYTE *);
typedef SIZE_T (WINAPI *size_t_fn)(ULONG);
typedef LONG (WINAPI *init_t)(ULONG,void *,SIZE_T,SIZE_T *);
typedef void *(WINAPI *get_t)(void *,ULONG);
typedef LONG (WINAPI *selector_t)(HANDLE,void *,ULONG,ULONG *);
typedef LONG (WINAPI *redirect_t)(ULONG,ULONG *);
typedef LONG (WINAPI *ids_t)(ULONGLONG *,ULONG *,ULONG *,BYTE *);
#define RESOLVE(type, local, symbol) type local = (type)(void *)GetProcAddress(nt,#symbol); CHECK(local)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
    RESOLVE(free_t,put,RtlWow64PushCrossProcessWorkOntoFreeList);
    RESOLVE(pop_t,pop,RtlWow64PopCrossProcessWorkFromFreeList);
    RESOLVE(push_t,push,RtlWow64PushCrossProcessWorkOntoWorkList);
    RESOLVE(take_t,take,RtlWow64PopAllCrossProcessWorkFromWorkList);
    RESOLVE(flush_t,flush,RtlWow64RequestCrossProcessHeavyFlush);
    struct {head spare, pending; UINT64 reserved[4]; item items[2];} l = {0};
    CHECK(put(&l.spare,l.items) && put(&l.spare,l.items+1));
    void *out = (void *)17;
    for (int i=1;i>=0;--i) {
        item *node = pop(&l.spare);
        CHECK(node == l.items+i && !node->next && push(&l.pending,node,&out) && !out);
    }
    CHECK(!pop(&l.spare) && l.spare.count == 4 && flush(&l.pending));
    BYTE flag = 0;
    CHECK(take(&l.pending,&flag) == l.items + 1 && flag && l.pending.count == 4);
    CHECK(l.items[1].next == (BYTE *)l.items - (BYTE *)&l.pending && !l.items[0].next);
    CHECK(!take(&l.pending,&flag) && !flag && l.pending.count == 4);
    RESOLVE(size_t_fn,size,AlpcGetHeaderSize);
    RESOLVE(init_t,init,AlpcInitializeMessageAttribute);
    RESOLVE(get_t,get,AlpcGetMessageAttribute);
    BYTE attrs[164];
    memset(attrs,0xcd,sizeof(attrs));
    SIZE_T need = 0;
    CHECK(size(0xfe000000)==160);
    CHECK((ULONG)init(0xfe000000,attrs+1,159,&need)==0xc0000023 && need == 160 && attrs[1]==0xcd);
    CHECK(!init(0xfe000000,attrs+1,160,&need) && attrs[9] == 0xcd);
    CHECK(get(attrs+1,0x40000000) == attrs+33 && !get(attrs+1,0x60000000));
    RESOLVE(selector_t,select_entry,RtlWow64GetThreadSelectorEntry);
    RESOLVE(redirect_t,redirect,RtlWow64EnableFsRedirectionEx);
    ULONG info[3] = {0x23,0,0}, count=17;
    CHECK((ULONG)redirect(1,&count)==0xc0000002 && count==17);
    CHECK(!select_entry(GetCurrentThread(),info,sizeof(info),&count));
    CHECK(count == 8 && info[1]==0xffff && info[2]==0x00cffb00);
    RESOLVE(ids_t,uuids,NtAllocateUuids);
    BYTE seed[7] = {0};
    ULONGLONG a,b;
    ULONG seq;
    CHECK((ULONG)uuids(&a,&count,&seq,seed)==0x40020056);
    CHECK((ULONG)uuids(&b,&count,&seq,seed)==0x40020056 && b > a && count==1);
    CHECK(seq < 0x4000 && (seed[0]&1) && !seed[6]);
    puts("PASS nt_local_lists");
    return 0;
}
