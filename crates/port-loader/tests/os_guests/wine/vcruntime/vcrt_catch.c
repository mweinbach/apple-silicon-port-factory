#undef _WIN32_WINNT
#include "check.h"

/* Win64 CatchableType / HandlerType metadata for callable catch helpers.
 * Wine 12.0-rc2 dlls/msvcrt/{cppexcept.h,cxx.h} and MSVC 14.16 ehdata.h.
 * Copyright 2002 Alexandre Julliard, 2012 Piotr Caban, LGPL-2.1-or-later. */
#define GET(dll, var, ret, args, name)                  \
    ret(*var) args = (void *)GetProcAddress(dll, name); \
    CHECK(var)
#define RVA(item) ((int)((uintptr_t)(item) - base))
typedef struct {
    void *vt, *cache;
    char name[40];
} type_desc;
typedef struct {
    unsigned props;
    int td, mdisp, pdisp, vdisp, size, ctor;
} catchable;
typedef struct {
    unsigned flags;
    int td, offset, fn, frame;
} handler;
typedef struct {
    unsigned flags;
    int dtor, aux, types;
} throw_info;
typedef struct {
    uintptr_t cookie;
    union {
        void *p;
        int i;
    };
    uintptr_t guard;
} buffer;
typedef void *(*oom_callback)(void);
static type_desc thrown = {NULL, NULL, ".?AVbad_alloc@std@@"};
static struct {
    uintptr_t marker;
    type_desc catch_desc;
} catching = {7, {NULL, NULL, ".?AVbad_alloc@std@@"}};
static catchable conv;
static int rows[2];
static throw_info ti;
static volatile int ctor_calls, oom_calls;
static int source = 222, different = 7;

static void copy(int *to, const int *from) {
    ++ctor_calls;
    *to = *from + 5;
}
static void copy_with_vbases(int *to, const int *from, int vb) {
    ++ctor_calls;
    *to = vb == 1 ? *from + 7 : 0;
}
static void *oom(void) {
    ++oom_calls;
    return &different;
}

int main(void) {
    HMODULE vc = LoadLibraryW(L"vcruntime140.dll"), uc = LoadLibraryW(L"ucrtbase.dll");
    CHECK(vc && uc);
    GET(uc, get_img, uintptr_t, (void), "_GetImageBase");
    GET(uc, get_throw, uintptr_t, (void), "_GetThrowImageBase");
    GET(uc, set_img, void, (uintptr_t), "_SetImageBase");
    GET(uc, set_throw, void, (uintptr_t), "_SetThrowImageBase");
    GET(vc, matches, int, (handler *, catchable *, throw_info *), "__TypeMatch");
    GET(vc, helper, int, (EXCEPTION_RECORD *, void *, handler *, catchable *), "__BuildCatchObjectHelper");
    GET(vc, build, void, (EXCEPTION_RECORD *, void *, handler *, catchable *), "__BuildCatchObject");
    GET(vc, set_oom, void, (oom_callback), "_SetWinRTOutOfMemoryExceptionCallback");
    GET(vc, platform, void *, (int *), "__GetPlatformExceptionInfo");
    GET(vc, enter, int, (EXCEPTION_POINTERS *, void *), "__CxxRegisterExceptionObject");
    GET(vc, leave, void, (void *, int), "__CxxUnregisterExceptionObject");
    uintptr_t old = get_img(), old_throw = get_throw();
    uintptr_t base = (uintptr_t)GetModuleHandleW(NULL);
    CHECK(base && (uintptr_t)&thrown > base && (uintptr_t)&thrown - base <= INT32_MAX);
    set_throw(base);
    set_img((uintptr_t)&catching);
    CHECK(get_throw() == base && get_img() == (uintptr_t)&catching);
    handler h = {0, 8, 8, 0, 0};
    conv = (catchable){1, RVA(&thrown), 0, -1, 0, 4, 0};
    rows[0] = 1;
    rows[1] = RVA(&conv);
    ti.types = RVA(rows);
    EXCEPTION_RECORD rec = {0};
    rec.ExceptionCode = 0xe06d7363;
    rec.NumberParameters = 4;
    rec.ExceptionInformation[0] = 0x19930520;
    rec.ExceptionInformation[1] = (uintptr_t)&source;
    rec.ExceptionInformation[2] = (uintptr_t)&ti;
    rec.ExceptionInformation[3] = base;
    buffer b = {0x1122, {.p = NULL}, 0x3344};
    void *frame = &b;
    CHECK(matches(&h, &conv, &ti));
    catching.catch_desc.name[4] = 'X';
    CHECK(!matches(&h, &conv, &ti));
    catching.catch_desc.name[4] = 'b';
    ti.flags = 4;
    CHECK(!matches(&h, &conv, &ti));
    h.flags = 4;
    CHECK(matches(&h, &conv, &ti));
    ti.flags = 0;
    h.flags = 0;
    CHECK(helper(&rec, &frame, &h, &conv) == 0 && b.i == source);
    conv.props = 2;
    CHECK(!matches(&h, &conv, &ti));
    h.flags = 8;
    CHECK(matches(&h, &conv, &ti));
    build(&rec, &frame, &h, &conv);
    CHECK(b.p == &source);
    h.flags = 0;
    conv.props = 0;
    conv.ctor = RVA(copy);
    b.i = 0;
    CHECK(helper(&rec, &frame, &h, &conv) == 1 && !ctor_calls && !b.i);
    build(&rec, &frame, &h, &conv);
    CHECK(ctor_calls == 1 && b.i == 227);
    conv.ctor = RVA(copy_with_vbases);
    conv.props = 4;
    CHECK(helper(&rec, &frame, &h, &conv) == 2 && ctor_calls == 1);
    build(&rec, &frame, &h, &conv);
    CHECK(ctor_calls == 2 && b.i == 229);
    h.flags = 0x80;
    conv.props = 0x10;
    conv.ctor = 0;
    catching.catch_desc.name[4] = 'X';
    CHECK(matches(&h, &conv, &ti));
    set_oom(oom);
    build(&rec, &frame, &h, &conv);
    set_oom(NULL);
    CHECK(oom_calls == 1 && b.p == &different && b.cookie == 0x1122 && b.guard == 0x3344);
    EXCEPTION_POINTERS ep = {&rec, NULL};
    unsigned char storage[32];
    int is_bad_alloc = -1;
    CHECK(!platform(&is_bad_alloc) && !is_bad_alloc);
    CHECK(enter(&ep, storage));
    CHECK(!platform(&is_bad_alloc) && is_bad_alloc);
    leave(storage, 1);
    void *prefix[] = {&different, NULL};
    void **object = prefix + 1;
    rec.ExceptionInformation[1] = (uintptr_t)&object;
    ti.flags = 16;
    CHECK(enter(&ep, storage));
    CHECK(platform(&is_bad_alloc) == &different && !is_bad_alloc);
    leave(storage, 1);
    set_img(old);
    set_throw(old_throw);
    CHECK(get_img() == old && get_throw() == old_throw);
    puts("PASS vcrt_catch");
    return 0;
}
