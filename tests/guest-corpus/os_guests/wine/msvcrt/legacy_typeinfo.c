// pre-140 Win64 exception text and module-rooted type_info names. The
// intentionally odd fields enforce packed access even for heap callbacks.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(symbol) ((void *)GetProcAddress(lib, symbol))
typedef const char *(__cdecl *Name)(const void *, void *);
typedef void(__cdecl *Release)(void *);
typedef void(__cdecl *Copy)(void *, const char *);
typedef const char *(__cdecl *What)(void *);
static void *word(const void *addr) {
    void *value;
    memcpy(&value, addr, sizeof(value));
    return value;
}
static uint32_t owned(const void *addr) {
    uint32_t value;
    memcpy(&value, addr, sizeof(value));
    return value;
}
static int module_names(HMODULE lib) {
    Name name = BIND("?name@type_info@@QEBAPEBDPEAU__type_info_node@@@Z");
    Name hidden = BIND("?_name_internal_method@type_info@@QEBAPEBDPEAU__type_info_node@@@Z");
    Name base = BIND("?_Name_base@type_info@@CAPEBDPEBV1@PEAU__type_info_node@@@Z");
    Name internal = BIND("?_Name_base_internal@type_info@@CAPEBDPEBV1@PEAU__type_info_node@@@Z");
    Release dtor = BIND("??1type_info@@UEAA@XZ");
    Release destroy = BIND("?_Type_info_dtor@type_info@@CAXPEAV1@@Z");
    Release drop = BIND("?_Type_info_dtor_internal@type_info@@CAXPEAV1@@Z");
    Release close = BIND("?_type_info_dtor_internal_method@type_info@@QEAAXXZ");
    Release clean = BIND("__clean_type_info_names_internal");
    CHECK(name && hidden && base && internal && dtor && destroy && drop && close && clean);
    unsigned char data[98], roots[34];
    memset(data, 0, sizeof(data));
    memset(roots, 0, sizeof(roots));
    data[0] = data[97] = 0xee;
    roots[0] = roots[33] = 0xab;
    unsigned char *left = data + 1, *right = data + 33, *third = data + 65;
    unsigned char *head = roots + 1, *other = roots + 17;
    memcpy(left + 16, ".?AVleft@@", 11);
    memcpy(right + 16, ".?AVright@@", 12);
    memcpy(third + 16, ".?AVthird@@", 12);
    const char *a = base(left, head);
    CHECK(a && !strcmp(a, "class left") && a == word(left + 8));
    CHECK(hidden(left, head) == a && name(left, other) == a && !word(other + 8));
    const char *b = internal(right, head);
    CHECK(b && !strcmp(b, "class right") && b == name(right, head));
    unsigned char *first = word(head + 8);
    CHECK(first && word(first) == b);
    unsigned char *second = word(first + 8);
    CHECK(second && word(second) == a && !word(second + 8));
    const char *c = hidden(third, other);
    CHECK(c && !strcmp(c, "class third") && name(third, other) == c);
    unsigned char copy[16];
    memcpy(copy, head, 16);
    clean(copy);
    CHECK(!memcmp(copy, head, 16) && word(left + 8) == a && word(right + 8) == b);
    destroy(left);
    CHECK(!word(left + 8) && word(head + 8) == first && !word(first + 8));
    clean(head);
    CHECK(!word(head + 8) && !word(right + 8) && word(third + 8) == c);
    CHECK(!strcmp(c, "class third"));
    clean(head);
    dtor(right);
    close(third);
    CHECK(!word(third + 8) && !word(other + 8));
    CHECK(base(left, other));
    drop(left);
    CHECK(!word(left + 8) && !word(other + 8));
    CHECK(hidden(left, head));
    dtor(left);
    CHECK(!word(left + 8) && !word(head + 8));
    clean(other);
    CHECK(data[0] == 0xee && data[97] == 0xee && roots[0] == 0xab && roots[33] == 0xab);
    return 0;
}

static void CALLBACK never_fire(void *p, BOOLEAN fired) {
    (void)p;
    (void)fired;
}
static int vc10(HMODULE lib) {
    Copy copy = BIND("?_Copy_str@exception@std@@AEAAXPEBD@Z");
    Release tidy = BIND("?_Tidy@exception@std@@AEAAXXZ");
    What what = BIND("?what@exception@std@@UEBAPEBDXZ");
    void **vt = BIND("??_7bad_cast@std@@6B@");
    CHECK(copy && tidy && what && vt);
    char msg[] = "cast failed";
    unsigned char storage[26], *object = storage + 1;
    memset(storage, 0xcd, sizeof(storage));
    memcpy(object, &vt, 8);
    copy(object, msg);
    msg[0] = '!';
    CHECK(word(object) == vt && owned(object + 16) == 1 && word(object + 8) != msg);
    CHECK(!strcmp(what(object), "cast failed"));
    tidy(object);
    CHECK(word(object) == vt && !word(object + 8) && !owned(object + 16));
    tidy(object);
    CHECK(storage[0] == 0xcd && storage[25] == 0xcd);
    unsigned long(__cdecl * index_of)(size_t) = BIND("?Log2@details@Concurrency@@YAK_K@Z");
    HANDLE(__cdecl * shared)(void) = BIND("?GetSharedTimerQueue@details@Concurrency@@YAPEAXXZ");
    CHECK(index_of && shared);
    CHECK(index_of(1) == 0 && index_of(9) == 3 && index_of(UINT64_C(1) << 49) == 49 &&
          index_of(SIZE_MAX) == 63);
    HANDLE queue = shared(), timer = NULL;
    CHECK(queue && shared() == queue);
    CHECK(CreateTimerQueueTimer(&timer, queue, never_fire, NULL, 60000, 0, 0));
    CHECK(ChangeTimerQueueTimer(queue, timer, 60000, 0));
    CHECK(DeleteTimerQueueTimer(queue, timer, INVALID_HANDLE_VALUE));
    CHECK(shared() == queue);
    return 0;
}
int main(void) {
    const WCHAR *names[] = {L"msvcr80.dll", L"msvcr90.dll", L"msvcr100.dll", L"msvcr110.dll",
                            L"msvcr120.dll"};
    for (unsigned i = 0; i < 5; ++i) {
        HMODULE lib = LoadLibraryW(names[i]);
        CHECK(lib);
        CHECK(!module_names(lib));
        if (i >= 2)
            CHECK(!vc10(lib));
        CHECK(FreeLibrary(lib));
    }
    puts("PASS legacy_typeinfo");
    return 0;
}
