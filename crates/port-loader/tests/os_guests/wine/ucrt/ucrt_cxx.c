#undef _WIN32_WINNT
#include "check.h"

// C++ ABI boundary test with no C++ runtime dependency and no actual throw.
#define FN(ret, slot, export, args)                         \
    ret(*slot) args = (void *)GetProcAddress(crt, #export); \
    CHECK(slot)
#pragma pack(push, 1)
typedef struct {
    const char *cache;
    char decorated[40];
} Data;
typedef struct {
    void *vtable;
    Data data;
} Descriptor;
typedef struct {
    const char *what;
    unsigned char owned;
    unsigned char pad[7];
} Message;
typedef struct {
    int flags, descriptor, offsets[3], size, copy;
} Conversion;
typedef struct {
    int attrs, dtor, forward, table;
} Info;
typedef struct {
    unsigned flags;
    int descriptor, offset, handler, frame;
} Handler;
typedef struct {
    char pad;
    Descriptor desc;
    Info info;
    int row[2];
    Conversion ty;
} Image;
typedef struct {
    void **vt;
    uint32_t refs;
} Interface;
#pragma pack(pop)
static Image image;
static volatile int oom_count, ctor_count, vbases;
static uint32_t oom_object;
static void *oom(void) {
    ++oom_count;
    return &oom_object;
}
static void *ctor(void *dest, const void *src, int vb) {
    ++ctor_count;
    vbases = vb;
    unsigned temp;
    memcpy(&temp, src, 4);
    temp += 123;
    memcpy(dest, &temp, 4);
    return dest;
}
static uint32_t add_ref(Interface *this_) {
    return ++this_->refs;
}
static uint32_t release(Interface *this_) {
    return --this_->refs;
}

int main(void) {
    HMODULE crt = LoadLibraryA("ucrtbase.dll");
    HANDLE heap = GetProcessHeap();
    CHECK(crt && heap);
    FN(const char *, name, __std_type_info_name, (Data *, SLIST_HEADER *));
    FN(void, destroy_names, __std_type_info_destroy_list, (SLIST_HEADER *));
    FN(int, compare, __std_type_info_compare, (Data *, Data *));
    FN(uintptr_t, hash, __std_type_info_hash, (Data *));
    FN(void, copy_message, __std_exception_copy, (Message *, Message *));
    FN(void, destroy_message, __std_exception_destroy, (Message *));
    FN(uintptr_t, get_image, _GetImageBase, (void));
    FN(uintptr_t, get_throw, _GetThrowImageBase, (void));
    FN(void, set_image, _SetImageBase, (uintptr_t));
    FN(void, set_throw, _SetThrowImageBase, (uintptr_t));
    FN(int, match, __TypeMatch, (Handler *, Conversion *, Info *));
    FN(int, build_helper, __BuildCatchObjectHelper, (EXCEPTION_RECORD *, void *, Handler *, Conversion *));
    FN(void, build, __BuildCatchObject, (EXCEPTION_RECORD *, void *, Handler *, Conversion *));
    FN(int, filter, __CxxExceptionFilter, (EXCEPTION_POINTERS *, Descriptor *, unsigned, void *));
    FN(int, is_type, _is_exception_typeof, (Descriptor *, EXCEPTION_POINTERS *));
    FN(void, set_oom, _SetWinRTOutOfMemoryExceptionCallback, (void *));
    FN(void, destroy_object, __DestructExceptionObject, (EXCEPTION_RECORD *, unsigned char));
    FN(EXCEPTION_RECORD **, current, __current_exception, (void));
    FN(CONTEXT **, current_ctx, __current_exception_context, (void));
    FN(int, register_obj, __CxxRegisterExceptionObject, (EXCEPTION_POINTERS *, void *));
    FN(void, unregister_obj, __CxxUnregisterExceptionObject, (void *, int));
    FN(void *, platform, __GetPlatformExceptionInfo, (int *));
    FN(unsigned, info_size, __CxxQueryExceptionSize, (void));
    CHECK(info_size() == sizeof(Info));

    SLIST_HEADER list;
    InitializeSListHead(&list);
    strcpy(image.desc.data.decorated, ".?AVBuffer@io@@");
    const char *n = name(&image.desc.data, &list);
    CHECK(n && n == image.desc.data.cache && !strcmp(n, "class io::Buffer"));
    CHECK(name(&image.desc.data, &list) == n && QueryDepthSList(&list) == 1);
    void *allocation = (void *)((uintptr_t)n - 16);
    CHECK(HeapValidate(heap, 0, allocation));
    destroy_names(&list);
    CHECK(!QueryDepthSList(&list) && !HeapValidate(heap, 0, allocation));
    destroy_names(&list);
    image.desc.data.cache = NULL;
    Descriptor other = image.desc;
    CHECK(hash(&image.desc.data) == hash(&other.data) && !compare(&image.desc.data, &other.data));
    other.data.decorated[4] = 'C';
    CHECK(hash(&image.desc.data) != hash(&other.data) && compare(&image.desc.data, &other.data) < 0);
    other = image.desc;
    unsigned char message[18] = {0};
    Message src = {"temporary", 1, {0}};
    Message *dst = (Message *)(message + 1);
    copy_message(&src, dst);
    const char *copied = dst->what;
    CHECK(copied != src.what && dst->owned && !strcmp(copied, src.what) && HeapValidate(heap, 0, copied));
    destroy_message(dst);
    CHECK(!dst->what && !dst->owned && !HeapValidate(heap, 0, copied));
    src.owned = 0;
    copy_message(&src, dst);
    CHECK(dst->what == src.what && !dst->owned);
    destroy_message(dst);
    CHECK(!dst->what && !dst->owned);
    puts("UCRT_CXX: names and ownership");

    uintptr_t before_image = get_image(), before_throw = get_throw();
    uintptr_t ib = (uintptr_t)GetModuleHandleA(NULL);
    CHECK(ib && (uintptr_t)&image - ib < 0x7fffffff && (uintptr_t)ctor - ib < 0x7fffffff);
    uintptr_t catcher = (uintptr_t)&other - 5;
    set_image(catcher);
    set_throw(ib);
    CHECK(get_image() == catcher && get_throw() == ib);
    image.info = (Info){7, 0, 0, (int)((uintptr_t)image.row - ib)};
    image.row[0] = 1;
    image.row[1] = (int)((uintptr_t)&image.ty - ib);
    image.ty = (Conversion){2, (int)((uintptr_t)&image.desc - ib), {2, -1, 0}, 4, 0};
    Handler h = {0, 5, -4, 0, 0};
    for (unsigned i = 0; i <= 15; ++i) {
        h.flags = i;
        CHECK(match(&h, &image.ty, &image.info) == (i == 15));
    }
    other.data.decorated[4] = 'C';
    CHECK(!match(&h, &image.ty, &image.info));
    other = image.desc;
    h.descriptor = 0;
    CHECK(match(&h, NULL, NULL) == 1);
    h.descriptor = 5;
    image.info.attrs = 0;
    unsigned char source[12] = {0};
    unsigned expected = 0x8040;
    memcpy(source + 3, &expected, 4);
    EXCEPTION_RECORD rec = {0};
    rec.ExceptionCode = 0xe06d7363;
    rec.NumberParameters = 4;
    rec.ExceptionInformation[0] = 0x19930520;
    rec.ExceptionInformation[1] = (uintptr_t)(source + 1);
    rec.ExceptionInformation[2] = (uintptr_t)&image.info;
    rec.ExceptionInformation[3] = ib;
    EXCEPTION_POINTERS ep = {&rec, NULL};
    CHECK(is_type(&other, &ep) == 1);
    unsigned char output[12];
    memset(output, 0xa5, sizeof output);
    void *frame = output + 5;
    h.flags = 0;
    image.ty.flags = 0;
    CHECK(!build_helper(&rec, &frame, &h, &image.ty));
    CHECK(!memcmp(output + 1, &expected, 4) && output[0] == 0xa5 && output[5] == 0xa5);
    image.ty.copy = (int)((uintptr_t)ctor - ib);
    for (int i = 0; i <= 1; ++i) {
        image.ty.flags = i * 4;
        memset(output, 0xa5, sizeof output);
        ctor_count = 0;
        vbases = -1;
        CHECK(build_helper(&rec, &frame, &h, &image.ty) == i + 1);
        CHECK(!ctor_count && output[1] == 0xa5);
        build(&rec, &frame, &h, &image.ty);
        unsigned value;
        memcpy(&value, output + 1, 4);
        CHECK(ctor_count == 1 && vbases == i && value == expected + 123);
        CHECK(filter(&ep, &other, 0, output + 1) == 1 && ctor_count == 2 && vbases == i);
        CHECK(output[0] == 0xa5 && output[5] == 0xa5);
    }
    puts("UCRT_CXX: type matching and constructors");

    void *converted = NULL;
    h.flags = 0x80000008u;
    image.ty.copy = 0;
    image.ty.flags = 16;
    image.ty.offsets[0] = 0;
    set_oom(oom);
    build(&rec, &converted, &h, &image.ty);
    CHECK(!oom_count && converted == source + 1);
    h.flags |= 0x80;
    build(&rec, &converted, &h, &image.ty);
    CHECK(oom_count == 1 && converted == &oom_object);
    set_oom(NULL);
    build(&rec, &converted, &h, &image.ty);
    CHECK(oom_count == 1 && converted == source + 1);
    strcpy(image.desc.data.decorated, ".?AVbad_alloc@std@@");
    uintptr_t reg[4];
    EXCEPTION_RECORD *old = *current();
    CONTEXT *ctx = *current_ctx();
    CHECK(register_obj(&ep, reg) == 1 && *current() == &rec);
    int is_bad_alloc = -1;
    CHECK(!platform(&is_bad_alloc) && is_bad_alloc == 1);
    unregister_obj(reg, 1);
    CHECK(*current() == old && *current_ctx() == ctx);
    other = image.desc;
    void *vt[] = {NULL, add_ref, release};
    Interface iface = {vt, 1};
    Interface *iface_ptr = &iface;
    rec.ExceptionInformation[1] = (uintptr_t)&iface_ptr;
    image.ty.flags = 9;
    image.ty.size = 8;
    image.info.attrs = 0x10;
    CHECK(filter(&ep, &other, 8, &converted) == 1 && converted == &iface_ptr && iface.refs == 1);
    CHECK(filter(&ep, &other, 0, &converted) == 1 && converted == &iface && iface.refs == 2);
    destroy_object(&rec, 1);
    CHECK(iface.refs == 1);
    set_image(before_image);
    set_throw(before_throw);
    puts("PASS ucrt_cxx");
    return 0;
}
