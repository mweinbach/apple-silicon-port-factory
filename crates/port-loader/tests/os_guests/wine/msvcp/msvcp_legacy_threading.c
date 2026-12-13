// Win64 VC11/12 threading ABI, checked against Wine 12.0-rc2
// dlls/msvcp90/misc.c (Copyright 2010 Piotr Caban for CodeWeavers)
// and dlls/msvcp120/tests/msvcp120.c. SPDX-License-Identifier: LGPL-2.1-or-later
#undef _WIN32_WINNT
#include "check.h"

#define LOAD(type, name, key)                              \
    type name = (type)(uintptr_t)GetProcAddress(dll, key); \
    CHECK(name != NULL)

typedef struct {
    unsigned flags;
    uintptr_t cs[7];
    unsigned owner, count;
} Mtx;
typedef struct {
    int64_t sec;
    int nsec;
} Deadline;
typedef struct {
    HANDLE handle;
    unsigned id;
} Thread;
typedef struct Pad Pad;
struct Pad {
    unsigned (**methods)(Pad *);
    void *cnd;
    Mtx *mtx;
    unsigned char launched;
};
_Static_assert(sizeof(Mtx) == 72 && sizeof(Pad) == 32, "Win64 layouts required");

typedef int (*InitMtx)(Mtx **, int);
typedef void (*DestroyMtx)(Mtx **);
typedef int (*MtxOp)(Mtx **);
typedef int (*MtxTimed)(Mtx **, const Deadline *);
typedef void *(*GetCs)(Mtx **);
typedef int (*InitCnd)(void **);
typedef void (*DestroyCnd)(void **);
typedef int (*CndTimed)(void **, Mtx **, const Deadline *);
typedef void (*Register)(void **, Mtx **, int *);
typedef void (*Flush)(void);
typedef void (*DoCall)(void *);
typedef void (*OnceEx)(int *, void (*)(void *), void *);
typedef Pad *(*PadCtor)(Pad *);
typedef void (*PadDtor)(Pad *);
typedef void (*Launch)(Pad *, Thread *);

static int observed, count;
static void observe_zero(void *flag) {
    observed = *(const int *)flag;
    ++count;
}
static void invoke(void *this_ptr) {
    ((void **)this_ptr)[1] = this_ptr;
}
static PadDtor release_pad;
static unsigned worker(Pad *p) {
    release_pad(p);
    return 42;
}

static int run(HMODULE dll) {
    LOAD(InitMtx, init, "_Mtx_init");
    LOAD(DestroyMtx, destroy, "_Mtx_destroy");
    LOAD(MtxOp, owns, "_Mtx_current_owns");
    LOAD(MtxOp, lock, "_Mtx_lock");
    LOAD(MtxOp, try_lock, "_Mtx_trylock");
    LOAD(MtxTimed, timed, "_Mtx_timedlock");
    LOAD(GetCs, get_cs, "_Mtx_getconcrtcs");
    LOAD(InitCnd, init_cnd, "_Cnd_init");
    LOAD(DestroyCnd, destroy_cnd, "_Cnd_destroy");
    LOAD(CndTimed, wait_cnd, "_Cnd_timedwait");
    LOAD(Register, register_exit, "_Cnd_register_at_thread_exit");
    LOAD(Flush, flush, "_Cnd_do_broadcast_at_thread_exit");
    LOAD(OnceEx, once, "_Call_onceEx");
    LOAD(DoCall, do_call, "_Do_call");
    LOAD(PadCtor, ctor, "??0_Pad@std@@QEAA@XZ");
    LOAD(PadDtor, dtor, "??1_Pad@std@@QEAA@XZ");
    LOAD(Launch, launch, "?_Launch@_Pad@std@@QEAAXPEAU_Thrd_imp_t@@@Z");
    LOAD(PadDtor, release, "?_Release@_Pad@std@@QEAAXXZ");

    struct {
        unsigned char bytes[10];
    } slot;
    memset(&slot, 0xad, sizeof slot);
    Mtx **arg = (Mtx **)(void *)(slot.bytes + 1);
    Mtx *mtx;
    CHECK(!init(arg, 5));
    memcpy(&mtx, slot.bytes + 1, sizeof mtx);
    CHECK(slot.bytes[0] == 0xad && slot.bytes[9] == 0xad);
    CHECK(mtx->flags == 5 && mtx->owner == UINT32_MAX && !mtx->count);
    CHECK(get_cs(arg) == mtx->cs);
    CHECK(!lock(arg) && owns(arg));
    CHECK(mtx->owner == GetCurrentThreadId() && mtx->count == 1);
    Deadline past = {0, 0};
    CHECK(try_lock(arg) == 3 && timed(arg, &past) == 2);
    void *cnd;
    CHECK(!init_cnd(&cnd));
    CHECK(wait_cnd(&cnd, arg, &past) == 2);
    CHECK(owns(arg) && mtx->count == 1);
    int ready = 0;
    register_exit(&cnd, arg, &ready);
    CHECK(!ready);
    flush();
    CHECK(ready == 1 && !owns(arg) && !mtx->count);
    destroy_cnd(&cnd);
    destroy(arg);

    int flag = 0;
    observed = -1;
    count = 0;
    once(&flag, observe_zero, &flag);
    once(&flag, observe_zero, &flag);
    CHECK(flag == 1 && observed == 0 && count == 1);
    void (*slot_zero)(void *) = invoke;
    void *callable[] = {&slot_zero, NULL};
    do_call(callable);
    CHECK(callable[1] == callable);

    Pad pad;
    memset(&pad, 0xa5, sizeof pad);
    CHECK(ctor(&pad) == &pad);
    CHECK(!pad.launched && pad.mtx->count == 1 && owns(&pad.mtx));
    unsigned (*go)(Pad *) = worker;
    release_pad = release;
    pad.methods = &go;
    Thread thread = {0};
    launch(&pad, &thread);
    CHECK(pad.launched && owns(&pad.mtx) && pad.mtx->count == 1);
    CHECK(thread.handle && thread.id && thread.id != GetCurrentThreadId());
    CHECK(WaitForSingleObject(thread.handle, 5000) == WAIT_OBJECT_0);
    DWORD result = 0;
    CHECK(GetExitCodeThread(thread.handle, &result) && result == 42);
    CHECK(CloseHandle(thread.handle));
    dtor(&pad);
    return 0;
}

int main(void) {
    HMODULE vc11 = LoadLibraryA("msvcp110.dll");
    HMODULE vc12 = LoadLibraryA("msvcp120.dll");
    CHECK(vc11 && vc12);
    CHECK(!run(vc11) && !run(vc12));
    puts("VC11 and VC12 mutex, condition, call_once and thread handoff passed");
    puts("PASS msvcp_legacy_threading");
    return 0;
}
