#undef _WIN32_WINNT
#include "check.h"
#include <stdlib.h>

/* Win64 VCRT frame and ThrowInfo layouts from Wine 12.0-rc2
 * dlls/msvcrt/{except.c,cppexcept.h,cxx.h}, Copyright 2000-2001 Jon Griffiths,
 * 2002 Alexandre Julliard, 2012 Piotr Caban for CodeWeavers, LGPL-2.1-or-later. */
#define GET(dll, var, ret, args, name)                  \
    ret(*var) args = (void *)GetProcAddress(dll, name); \
    CHECK(var)
typedef void (*handler)(void);
typedef void (*translator)(unsigned, EXCEPTION_POINTERS *);
typedef void *(*allocate)(size_t);
typedef void (*deallocate)(void *);
static void on_error(void) {}
static void on_seh(unsigned code, EXCEPTION_POINTERS *ep) {
    (void)code;
    (void)ep;
}

static int handlers(HMODULE vc, HMODULE uc) {
    GET(vc, get_pure, handler, (void), "_get_purecall_handler");
    GET(uc, set_pure, handler, (handler), "_set_purecall_handler");
    GET(vc, set_unex, handler, (handler), "set_unexpected");
    GET(uc, get_unex, handler, (void), "_get_unexpected");
    GET(vc, get_unex_vc, handler, (void), "_get_unexpected");
    GET(vc, set_trans, translator, (translator), "_set_se_translator");
    GET(uc, reset_trans, translator, (translator), "_set_se_translator");
    handler save = set_pure(on_error);
    CHECK(get_pure() == on_error && set_pure(save) == on_error && get_pure() == save);
    save = set_unex(on_error);
    CHECK(get_unex() == on_error && get_unex_vc() == on_error);
    CHECK(set_unex(save) == on_error && get_unex_vc() == save);
    translator old = set_trans(on_seh);
    CHECK(reset_trans(old) == on_seh);
    return 0;
}

static int thunks(HMODULE vc) {
    GET(vc, module, HMODULE, (LPCWSTR), "__vcrt_GetModuleHandleW");
    GET(vc, filename, DWORD, (HMODULE, LPWSTR, DWORD), "__vcrt_GetModuleFileNameW");
    GET(vc, load, HMODULE, (LPCWSTR, HANDLE, DWORD), "__vcrt_LoadLibraryExW");
    GET(vc, initialize, BOOL, (CRITICAL_SECTION *, DWORD, DWORD), "__vcrt_InitializeCriticalSectionEx");
    GET(vc, undec, char *, (char *, const char *, int, allocate, deallocate, unsigned short), "__unDName");
    GET(vc, undec_ex, char *, (char *, const char *, int, allocate, deallocate, void *, unsigned long),
        "__unDNameEx");
    GET(vc, adjust, void *, (void *, const void *), "__AdjustPointer");
    GET(vc, as_void, void *, (void *), "__RTCastToVoid");
    GET(vc, save_jump, int, (void *, void *), "__intrinsic_setjmpex");
    unsigned long long jump[32] __attribute__((aligned(16))) = {0};
    CHECK(save_jump(jump, vc) == 0 && jump[0] == (uintptr_t)vc && jump[2] && jump[10]);
    wchar_t full[MAX_PATH], alt[MAX_PATH];
    DWORD n = GetModuleFileNameW(NULL, full, MAX_PATH);
    CHECK(n && n < MAX_PATH && module(NULL) == GetModuleHandleW(NULL));
    CHECK(filename(NULL, alt, MAX_PATH) == n && !wcscmp(alt, full));
    CHECK(filename(NULL, alt, 3) == 3 && GetLastError() == ERROR_INSUFFICIENT_BUFFER && !alt[2]);
    CHECK(!load(L"kernel32.dll", (HANDLE)1, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    HMODULE kernel = load(L"kernel32.dll", NULL, 0);
    CHECK(kernel && kernel == module(L"kernel32.dll"));
    FreeLibrary(kernel);
    CRITICAL_SECTION cs;
    CHECK(initialize(&cs, 0x123, 0) && cs.LockCount == -1 && cs.SpinCount == 0x123);
    EnterCriticalSection(&cs);
    CHECK(cs.RecursionCount == 1);
    LeaveCriticalSection(&cs);
    DeleteCriticalSection(&cs);
    const char *name = "?foo@ns@@YAXH@Z";
    char buf[40];
    CHECK(undec(buf, name, sizeof buf, malloc, free, 0) == buf && !strcmp(buf, "void __cdecl ns::foo(int)"));
    CHECK(undec_ex(buf, name, sizeof buf, malloc, free, NULL, 0x1000) == buf && !strcmp(buf, "ns::foo"));
    DWORD locator[] = {1, 8, 0, 0, 0, 0};
    void *vtable[] = {locator, NULL};
    void *vfptr = vtable + 1;
    unsigned char odd[17];
    memcpy(odd + 9, &vfptr, 8);
    CHECK(!as_void(NULL) && as_void(odd + 9) == odd + 1);
    unsigned char offsets[13], table[9], object[49];
    int pmd[3] = {-3, 8, 4}, displacement = 24;
    void *vt = table + 1;
    memcpy(offsets + 1, pmd, sizeof pmd);
    memcpy(table + 5, &displacement, sizeof displacement);
    memcpy(object + 9, &vt, sizeof vt);
    CHECK(adjust(object + 1, offsets + 1) == object + 30);
    CHECK(!adjust(NULL, offsets + 1));
    return 0;
}

typedef struct {
    void *vtable, *cache;
    char name[24];
} type_desc;
static type_desc descriptor = {NULL, NULL, ".?AVPayload@@"};
static int info[4], rows[2], ty[7];
static unsigned int original = 0x99ccffee;
static volatile int visits;
static void destroy(unsigned int *object) {
    if (object != &original)
        visits = -100;
    else {
        ++visits;
        ++*object;
    }
}
#define RVA(p) ((int)((uintptr_t)(p) - base))

static int exceptions(HMODULE vc, HMODULE uc) {
    GET(vc, create, void *, (void *, const void *), "_CreateFrameInfo");
    GET(vc, unlink_node, void, (void *), "_FindAndUnlinkFrame");
    GET(vc, can_destroy, int, (const void *), "_IsExceptionObjectToBeDestroyed");
    GET(vc, query, unsigned, (void), "__CxxQueryExceptionSize");
    GET(vc, enter_vc, int, (EXCEPTION_POINTERS *, void *), "__CxxRegisterExceptionObject");
    GET(uc, enter_uc, int, (EXCEPTION_POINTERS *, void *), "__CxxRegisterExceptionObject");
    GET(vc, leave_vc, void, (void *, int), "__CxxUnregisterExceptionObject");
    GET(uc, leave_uc, void, (void *, int), "__CxxUnregisterExceptionObject");
    GET(vc, detect, int, (EXCEPTION_POINTERS *), "__CxxDetectRethrow");
    GET(vc, dispose, void, (EXCEPTION_RECORD *, BOOLEAN), "__DestructExceptionObject");
    GET(vc, is_type, int, (type_desc *, EXCEPTION_POINTERS *), "_is_exception_typeof");
    GET(vc, filter, int, (EXCEPTION_POINTERS *, type_desc *, unsigned, void **), "__CxxExceptionFilter");
    GET(uc, current, EXCEPTION_RECORD **, (void), "__current_exception");
    GET(vc, context, CONTEXT **, (void), "__current_exception_context");
    uintptr_t base = (uintptr_t)GetModuleHandleW(NULL);
    CHECK(base && (uintptr_t)destroy > base && (uintptr_t)destroy - base <= INT32_MAX);
    info[1] = RVA(destroy);
    info[3] = RVA(rows);
    rows[0] = 1;
    rows[1] = RVA(ty);
    ty[0] = 1;
    ty[1] = RVA(&descriptor);
    ty[3] = -1;
    ty[5] = sizeof original;
    EXCEPTION_RECORD rec = {0};
    rec.ExceptionCode = 0xe06d7363;
    rec.NumberParameters = 4;
    rec.ExceptionInformation[0] = 0x19930520;
    rec.ExceptionInformation[1] = (uintptr_t)&original;
    rec.ExceptionInformation[2] = (uintptr_t)info;
    rec.ExceptionInformation[3] = base;
    CONTEXT a = {0}, b = {0};
    EXCEPTION_POINTERS first = {&rec, &a}, second = {&rec, &b};
    unsigned char odd[34], nested[32];
    memset(odd, 0xcc, sizeof odd);
    void *frame = odd + 1;
    CHECK(query() == sizeof info && !*current() && !*context());
    CHECK(create(frame, &original) == frame && !can_destroy(&original));
    unlink_node(frame);
    CHECK(can_destroy(&original) && enter_vc(&first, frame) == 1);
    CHECK(*current() == &rec && *context() == &a && !can_destroy(&original));
    CHECK(enter_uc(&second, nested) == 1 && *context() == &b);
    type_desc other = {NULL, NULL, ".?AVOther@@"}, same = descriptor;
    CHECK(is_type(&same, &first) && !is_type(&other, &first));
    void *dest = &rec;
    CHECK(!filter(&first, &other, 8, &dest) && dest == &rec);
    CHECK(filter(&first, &same, 8, &dest) == 1 && dest == &original);
    dest = NULL;
    CHECK(filter(&first, &same, 0, &dest) == 1 && (uintptr_t)dest == original);
    EXCEPTION_RECORD copy = rec;
    EXCEPTION_POINTERS incoming = {&copy, &b};
    CHECK(detect(&incoming) && incoming.ExceptionRecord == &rec);
    leave_vc(nested, 0);
    CHECK(!visits && *current() == &rec && *context() == &a);
    leave_uc(frame, 0);
    CHECK(visits == 1 && original == 0x99ccffef && !*current() && !*context());
    CHECK(can_destroy(&original) && odd[0] == 0xcc && odd[33] == 0xcc);
    CHECK(enter_vc(&second, frame) == 1);
    leave_vc(frame, 1);
    CHECK(visits == 1 && !*current() && !*context());
    dispose(&rec, TRUE);
    CHECK(visits == 2 && original == 0x99ccfff0);
    rec.NumberParameters = 3;
    dispose(&rec, FALSE);
    CHECK(visits == 2 && !filter(&first, &same, 8, &dest));
    return 0;
}

int main(void) {
    HMODULE vc = LoadLibraryW(L"vcruntime140.dll"), uc = LoadLibraryW(L"ucrtbase.dll");
    CHECK(vc && uc);
    CHECK(!handlers(vc, uc));
    CHECK(!thunks(vc));
    CHECK(!exceptions(vc, uc));
    puts("PASS vcruntime");
    return 0;
}
