#undef _WIN32_WINNT
#include "check.h"

/* Public x64 FH4 records, following Wine 12.0-rc2 dlls/msvcrt/handler4.c
 * (Copyright 2020 Piotr Caban, LGPL-2.1-or-later).
 * Both protected calls have a real Win64 unwind prologue. The IP map
 * enters state 1 (2 with WITH_DOUBLE). Exiting this state must invoke the cleanup before the
 * typed catch. The first candidate is an unrelated type. The second is a
 * const reference or a value at frame+32, with one continuation RVA.
 * Small FH4 unsigned integers are encoded as two times their value. */
#ifdef WITH_DOUBLE
// FH4 encodes a byte-distance to the preceding state. The second
// cleanup's unwind record spans five bytes, so the first record
// uses (5 << 2 | 3) << 1 = 46 to select it. Both actions must run.
#define UNWIND_TABLE(NAME)                                                                        \
    #NAME "_unwind:\n.byte 6, 8, 14\n.rva unwind_cleanup\n.byte 46\n.rva earlier_cleanup\n" #NAME \
          "_states:\n.byte 2, 0, 6\n" #NAME "_tries:\n.byte 2, 0, 4, 6\n.rva " #NAME "_handlers\n"
#else
#define UNWIND_TABLE(NAME)                                                                          \
    #NAME "_unwind:\n.byte 4, 8, 14\n.rva unwind_cleanup\n" #NAME "_states:\n.byte 2, 0, 4\n" #NAME \
          "_tries:\n.byte 2, 0, 2, 4\n.rva " #NAME "_handlers\n"
#endif
#define FH4_CALL(NAME, FLAGS)                                                                                \
    __asm__(                                                                                                 \
        ".text\n.p2align 4\n.globl " #NAME "\n.seh_proc " #NAME "\n" #NAME                                   \
        ":\n subq $104, %rsp\n.seh_stackalloc 104\n"                                                         \
        ".seh_handler cxx_dispatch, @unwind, @except\n.seh_endprologue\n"                                    \
        " callq invoke_throw\n xorl %eax,%eax\n jmp " #NAME "_ret\n" #NAME "_resume:\n movl $1,%eax\n" #NAME \
        "_ret:\n addq $104,%rsp\n retq\n"                                                                    \
        ".seh_handlerdata\n.rva " #NAME "_info\n.text\n.seh_endproc\n"                                       \
        ".section .rdata,\"dr\"\n.p2align 2\n" #NAME "_info:\n.byte 0x38\n.rva " #NAME                       \
        "_unwind\n.rva " #NAME "_tries\n.rva " #NAME "_states\n" UNWIND_TABLE(NAME) #NAME                    \
        "_handlers:\n.byte 4, 0x1f, 18\n.rva unrelated_type\n.byte 64\n.rva unexpected_catch\n.rva " #NAME   \
        "_resume\n"                                                                                          \
        ".byte 0x1f, " #FLAGS "\n.rva target_type\n.byte 64\n.rva typed_catch\n.rva " #NAME                  \
        "_resume\n.text\n")
FH4_CALL(catch_ref, 18);
FH4_CALL(catch_value, 0);
__asm__(".text\n.p2align 4\ncxx_dispatch:\n jmpq *fh4_handler(%rip)\n");

extern int catch_ref(void);
extern int catch_value(void);
FARPROC fh4_handler;
typedef struct {
    void *vt, *cache;
    char name[96];
} Type;
Type unrelated_type = {0, 0, ".?AVNotThrown@@"};
Type target_type;
typedef struct {
    void **vt;
    const char *msg;
    unsigned char owned;
} Object;

static EXCEPTION_RECORD **(*current)(void);
static void **(*current_context)(void);
static unsigned char (*uncaught)(void);
static const Type *(*typeid_of)(Object *);
static int (*is_type)(const Type *, EXCEPTION_POINTERS *);
static int (*can_destroy)(const void *);
static int (*filter)(EXCEPTION_POINTERS *, const Type *, unsigned, void **);
static HANDLE heap;
static volatile int stage, error_line, by_value;
static void *original, *original_message, *copied_message;
static const char *expected_type, *expected_text;
static FARPROC raise_fn;
static int shape;
static void *stream_obj;

#ifdef WITH_RTTI
typedef Object *(*dynamic_cast_fn)(Object *, int, const Type *, const Type *, int);
typedef Object *(*cast_void_fn)(Object *);
typedef const Type *(*typeid_fn)(Object *);
static Object good, no_vtable;
static const Type *good_type;
#endif

#define VERIFY(expr)               \
    do {                           \
        if (!(expr)) {             \
            error_line = __LINE__; \
            return 0;              \
        }                          \
    } while (0)

__attribute__((used, noinline)) void invoke_throw(void) {
    if (!raise_fn)
        return;
    if (shape == 1)
        ((void (*)(void))raise_fn)();
    else if (shape == 2)
        ((void (*)(int))raise_fn)(7);
    else if (shape == 3)
        ((void (*)(void *, int))raise_fn)(stream_obj, 2);
#ifdef WITH_RTTI
    else if (shape == 10)
        ((typeid_fn)raise_fn)(NULL);
    else if (shape == 11)
        ((dynamic_cast_fn)raise_fn)(&good, 0, good_type, &unrelated_type, 1);
    else if (shape == 12)
        ((typeid_fn)raise_fn)(&no_vtable);
    else if (shape == 13)
        ((dynamic_cast_fn)raise_fn)(&no_vtable, 0, good_type, &unrelated_type, 0);
    else if (shape == 14)
        ((cast_void_fn)raise_fn)(&no_vtable);
#endif
    else
        ((void (*)(const char *))raise_fn)(expected_text);
    error_line = __LINE__;
}

#ifdef WITH_DOUBLE
__attribute__((used, noinline)) void earlier_cleanup(void *code, void *frame) {
    if (!code || !frame || stage != 0 || !uncaught())
        error_line = __LINE__;
    stage = -1;
}
#endif
__attribute__((used, noinline)) void unwind_cleanup(void *code, void *frame) {
#ifdef WITH_DOUBLE
    if (!code || !frame || stage != -1 || !uncaught())
        error_line = __LINE__;
#else
    if (!code || !frame || stage != 0 || !uncaught())
        error_line = __LINE__;
#endif
    stage = 1;
}

__attribute__((used, noinline)) uintptr_t unexpected_catch(void *code, void *frame) {
    (void)code;
    (void)frame;
    error_line = __LINE__;
    return 0;
}

__attribute__((used, noinline)) uintptr_t typed_catch(void *code, unsigned char *frame) {
    VERIFY(code && frame && !error_line && stage == 1 && !uncaught());
    EXCEPTION_RECORD *r = *current();
    VERIFY(r && *current_context() && r->ExceptionCode == 0xe06d7363u && r->NumberParameters == 4);
    VERIFY(r->ExceptionInformation[0] == 0x19930520 && r->ExceptionInformation[2] != 0);
    Object *src = (Object *)r->ExceptionInformation[1];
    VERIFY(src && src->vt && src->msg && src->owned && !can_destroy(src));
    VERIFY(HeapValidate(heap, 0, src) && HeapValidate(heap, 0, src->msg));
    VERIFY(!strcmp(typeid_of(src)->name, expected_type));
#ifdef WITH_RTTI
    // Retain only the static RTTI and vtable of the first std::bad_alloc.
    // The source object and its message must both be gone after this catch.
    if (!good_type) {
        good_type = typeid_of(src);
        good = (Object){src->vt, "probe", 0};
    }
#endif
    EXCEPTION_POINTERS p = {r, *current_context()};
    VERIFY(is_type(&target_type, &p) == 1 && is_type(&unrelated_type, &p) == 0);
    void *ref = NULL;
    VERIFY(filter(&p, &target_type, 9, &ref) == 1 && ref == src);
    VERIFY(filter(&p, &unrelated_type, 9, &ref) == 0 && ref == src);
    original = src;
    original_message = (void *)src->msg;
    Object *caught = by_value ? (Object *)(frame + 32) : *(Object **)(frame + 32);
    VERIFY(caught && caught->vt && caught->msg && ((caught != src) == by_value));
    VERIFY(!strcmp(typeid_of(caught)->name, by_value ? target_type.name : expected_type));
    const char *(*what)(Object *) = (void *)caught->vt[1];
    VERIFY(what && what(caught) == caught->msg && !strcmp(what(caught), expected_text));
    if (shape == 2 && (!by_value || !strcmp(expected_type, target_type.name)))
        VERIFY(*(int *)((unsigned char *)caught + 24) == 7);
    if (shape == 3 && (!by_value || !strcmp(expected_type, target_type.name)))
        VERIFY(*(int *)((unsigned char *)caught + 24) == 1);
    if (by_value) {
        VERIFY(caught->msg != src->msg && caught->owned && HeapValidate(heap, 0, caught->msg));
        copied_message = (void *)caught->msg;
        void *(*destroy)(Object *, unsigned) = (void *)caught->vt[0];
        VERIFY(destroy && destroy(caught, 0) == caught);
        VERIFY(!HeapValidate(heap, 0, copied_message) && HeapValidate(heap, 0, src));
        VERIFY(!strcmp(src->msg, expected_text));
    }
    stage = 2;
    return 0;
}

static int run_catches(FARPROC fn, int sign, const char *actual, const char *base, const char *message) {
    CHECK(fn);
    expected_type = actual;
    expected_text = message;
    shape = sign;
    raise_fn = fn;
    for (int mode = 0; mode < 3; ++mode) {
        stage = error_line = 0;
        by_value = mode != 0;
        strcpy(target_type.name, mode == 1 ? actual : base);
        original = original_message = copied_message = NULL;
        CHECK(!*current() && !*current_context() && !uncaught());
        int handled = by_value ? catch_value() : catch_ref();
        if (error_line)
            fprintf(stderr, "FH4 failed at %d, %s mode %d\n", error_line, actual, mode);
        CHECK(handled == 1 && !error_line && stage == 2);
        CHECK(!*current() && !*current_context() && !uncaught());
        CHECK(!HeapValidate(heap, 0, original) && !HeapValidate(heap, 0, original_message));
        CHECK(can_destroy(original));
    }
    printf("FH4 verified %s\n", actual);
    return 0;
}

#ifdef WITH_RTTI
static int rtti_cases(HMODULE dll) {
    typeid_fn identify = (void *)GetProcAddress(dll, "__RTtypeid");
    dynamic_cast_fn cast = (void *)GetProcAddress(dll, "__RTDynamicCast");
    cast_void_fn complete = (void *)GetProcAddress(dll, "__RTCastToVoid");
    CHECK(identify && cast && complete && good_type && good.vt);
    Type base = {0, 0, ".?AVexception@std@@"};
    CHECK(identify(&good) == good_type && !strcmp(good_type->name, ".?AVbad_alloc@std@@"));
    CHECK(complete(&good) == &good && !complete(NULL));
    CHECK(cast(&good, 0, good_type, &base, 0) == &good);
    CHECK(!cast(&good, 0, good_type, &unrelated_type, 0));
    CHECK(!cast(NULL, 0, good_type, &unrelated_type, 1));
    CHECK(!run_catches(GetProcAddress(dll, "__RTtypeid"), 10, ".?AVbad_typeid@std@@", base.name,
                       "Attempted a typeid of NULL pointer!"));
    CHECK(!run_catches(GetProcAddress(dll, "__RTDynamicCast"), 11, ".?AVbad_cast@std@@", base.name,
                       "Bad dynamic_cast!"));
    const char *derived = ".?AV__non_rtti_object@std@@", *parent = ".?AVbad_typeid@std@@";
    CHECK(!run_catches(GetProcAddress(dll, "__RTtypeid"), 12, derived, parent,
                       "Bad read pointer - no RTTI data!"));
    CHECK(!run_catches(GetProcAddress(dll, "__RTDynamicCast"), 13, derived, parent,
                       "Access violation - no RTTI data!"));
    CHECK(!run_catches(GetProcAddress(dll, "__RTCastToVoid"), 14, derived, parent,
                       "Access violation - no RTTI data!"));
    return 0;
}
#endif

int main(void) {
    HMODULE crt = LoadLibraryA("ucrtbase.dll");
    HMODULE vcr = LoadLibraryA("vcruntime140_1.dll");
    HMODULE rtti = LoadLibraryA("vcruntime140.dll");
    HMODULE cpp = LoadLibraryA("msvcp140.dll");
    CHECK(crt && vcr && cpp && rtti);
    heap = GetProcessHeap();
    fh4_handler = GetProcAddress(vcr, "__CxxFrameHandler4");
    current = (void *)GetProcAddress(crt, "__current_exception");
    current_context = (void *)GetProcAddress(crt, "__current_exception_context");
    uncaught = (void *)GetProcAddress(crt, "__uncaught_exception");
    typeid_of = (void *)GetProcAddress(rtti, "__RTtypeid");
    is_type = (void *)GetProcAddress(crt, "_is_exception_typeof");
    can_destroy = (void *)GetProcAddress(crt, "_IsExceptionObjectToBeDestroyed");
    filter = (void *)GetProcAddress(crt, "__CxxExceptionFilter");
    CHECK(heap && fh4_handler && current && current_context && uncaught && typeid_of && is_type &&
          can_destroy && filter);
    CHECK(!catch_ref() && !catch_value() && !stage && !error_line);
#define CASE(sym, sig, actual, base, msg) \
    CHECK(!run_catches(GetProcAddress(cpp, sym), sig, ".?AV" actual "@std@@", ".?AV" base "@std@@", msg))
    CASE("?_Xbad_alloc@std@@YAXXZ", 1, "bad_alloc", "exception", "bad allocation");
    CASE("?_Xbad_function_call@std@@YAXXZ", 1, "bad_function_call", "exception", "bad function call");
    CASE("?_Xinvalid_argument@std@@YAXPEBD@Z", 0, "invalid_argument", "logic_error", "bad argument");
    CASE("?_Xlength_error@std@@YAXPEBD@Z", 0, "length_error", "logic_error", "length exceeded");
    CASE("?_Xout_of_range@std@@YAXPEBD@Z", 0, "out_of_range", "logic_error", "out of range");
    CASE("?_Xruntime_error@std@@YAXPEBD@Z", 0, "runtime_error", "exception", "runtime");
    CASE("?_Xoverflow_error@std@@YAXPEBD@Z", 0, "overflow_error", "runtime_error", "overflow");
    CASE("?_Xregex_error@std@@YAXW4error_type@regex_constants@1@@Z", 2, "regex_error", "runtime_error",
         "regex_error(error_badbrace)");
#ifdef WITH_RTTI
    CHECK(!rtti_cases(rtti));
    fh4_handler = GetProcAddress(crt, "__CxxFrameHandler4");
    CHECK(fh4_handler && !rtti_cases(crt));
    puts("UCRT_FH4_RTTI: PASS ALL");
#endif
#ifdef WITH_IOS
    unsigned char stream[0x48] = {0};
    stream_obj = stream;
    void *(*ctor)(void *) = (void *)GetProcAddress(cpp, "??0ios_base@std@@IEAA@XZ");
    void (*init)(void *) = (void *)GetProcAddress(cpp, "?_Init@ios_base@std@@IEAAXXZ");
    void (*mask)(void *, int) = (void *)GetProcAddress(cpp, "?exceptions@ios_base@std@@QEAAXH@Z");
    void (*dtor)(void *) = (void *)GetProcAddress(cpp, "??1ios_base@std@@UEAA@XZ");
    CHECK(ctor && init && mask && dtor && ctor(stream) == stream);
    init(stream);
    mask(stream, 2);
    CASE("?clear@ios_base@std@@QEAAXH@Z", 3, "failure@ios_base", "runtime_error", "failbit is set");
    dtor(stream);
#endif
#ifdef WITH_DOUBLE
    puts("UCRT_FH4_DOUBLE: PASS ALL");
#else
    puts("UCRT_FH4: PASS ALL");
#endif
    puts("PASS ucrt_fh4");
    return 0;
}
