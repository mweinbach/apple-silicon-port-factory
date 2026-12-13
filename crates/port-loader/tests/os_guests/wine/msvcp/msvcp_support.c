// Win64 return registers, iterator proxy layout and allocation callbacks.
#undef _WIN32_WINNT
#include "check.h"
#define RESOLVE(T, N, S, ...)                                   \
    T(WINAPI *N)(__VA_ARGS__) = (void *)GetProcAddress(dll, S); \
    CHECK(N != NULL)
#define LIMIT(M, T) "?" M "@?$numeric_limits@" T "@std@@SA" T "XZ"
#define REAL(T, S, U, F, EXP)                 \
    do {                                      \
        RESOLVE(T, value, LIMIT(F, S), void); \
        T x = value();                        \
        U bits = 0;                           \
        memcpy(&bits, &x, sizeof bits);       \
        CHECK(bits == (EXP));                 \
    } while (0)
#define INTEGER(T, S, F, EXP)                 \
    do {                                      \
        RESOLVE(T, value, LIMIT(F, S), void); \
        CHECK(value() == (EXP));              \
    } while (0)

static int numeric(HMODULE dll, int version) {
    REAL(float, "M", uint32_t, "min", 0x00800000);
    REAL(float, "M", uint32_t, "max", 0x7f7fffff);
    REAL(float, "M", uint32_t, "denorm_min", 1);
    REAL(float, "M", uint32_t, "infinity", 0x7f800000);
    REAL(float, "M", uint32_t, "signaling_NaN", 0x7f800001);
    REAL(double, "N", uint64_t, "quiet_NaN", UINT64_C(0x7ff8000000000000));
    REAL(double, "N", uint64_t, "epsilon", UINT64_C(0x3cb0000000000000));
    REAL(double, "O", uint64_t, "round_error", UINT64_C(0x3fe0000000000000));
    REAL(double, "O", uint64_t, "signaling_NaN", UINT64_C(0x7ff0000000000001));
    INTEGER(int8_t, "D", "min", INT8_MIN);
    INTEGER(uint16_t, "G", "max", UINT16_MAX);
    INTEGER(int32_t, "J", "min", INT32_MIN);
    INTEGER(uint8_t, "_N", "max", 1);
    if (version >= 80) {
        INTEGER(uint64_t, "_K", "max", UINT64_MAX);
        INTEGER(int64_t, "_J", "min", INT64_MIN);
        INTEGER(uint16_t, "_W", "max", UINT16_MAX);
        const int *bits = (void *)GetProcAddress(dll, "?digits@?$numeric_limits@O@std@@2HB");
        const int *dec = (void *)GetProcAddress(dll, "?min_exponent10@?$numeric_limits@N@std@@2HB");
        const BYTE *flag = (void *)GetProcAddress(dll, "?is_signed@?$numeric_limits@D@std@@2_NB");
        CHECK(bits && *bits == 53 && dec && *dec == -307 && flag && *flag == 1);
    }
    if (version == 100) {
        REAL(double, "N", uint64_t, "lowest", UINT64_C(0xffefffffffffffff));
        INTEGER(int64_t, "_J", "lowest", INT64_MIN);
    }
    return 0;
}

typedef void(WINAPI *new_handler)(void);
typedef new_handler(WINAPI *new_setter)(new_handler);
static new_setter set_handler;
static volatile unsigned callbacks;
static void WINAPI retry(void) {
    if (set_handler(NULL) == retry)
        ++callbacks;
}

static int allocation(HMODULE dll, int version, HMODULE crt) {
    set_handler = (void *)GetProcAddress(dll, "?set_new_handler@std@@YAP6AXXZP6AXXZ@Z");
    int(WINAPI * invoke)(size_t) = (void *)GetProcAddress(crt, "_callnewh");
    CHECK(set_handler && invoke);
    callbacks = 0;
    new_handler old = set_handler(retry);
    CHECK(set_handler(retry) == retry);
    if (version <= 100) {
        RESOLVE(new_handler, reset, "?set_new_handler@std@@YAP6AXXZH@Z", int);
        CHECK(reset(0) == retry);
        CHECK(!set_handler(retry));
    } else if (version != 140) {
        RESOLVE(new_handler, get, "?get_new_handler@std@@YAP6AXXZXZ", void);
        CHECK(get() == retry);
    }
    CHECK(invoke(17) == 1 && callbacks == 1);
    CHECK(invoke(17) == 0 && callbacks == 1);
    CHECK(!set_handler(old));
    return 0;
}

static int old_mutex(HMODULE dll) {
    RESOLVE(void *, make, "??0_Mutex@std@@QEAA@XZ", void *);
    RESOLVE(void, destroy, "??1_Mutex@std@@QEAA@XZ", void *);
    RESOLVE(void, enter, "?_Lock@_Mutex@std@@QEAAXXZ", void *);
    RESOLVE(void, leave, "?_Unlock@_Mutex@std@@QEAAXXZ", void *);
    BYTE bytes[10];
    memset(bytes, 0xcc, sizeof bytes);
    void *cell = bytes + 1;
    CHECK(make(cell) == cell);
    CRITICAL_SECTION *section;
    memcpy(&section, cell, sizeof section);
    CHECK(section != NULL);
    enter(cell);
    enter(cell);
    CHECK(section->RecursionCount == 2);
    leave(cell);
    CHECK(section->RecursionCount == 1);
    leave(cell);
    CHECK(section->RecursionCount == 0);
    destroy(cell);
    CHECK(bytes[0] == 0xcc && bytes[9] == 0xcc);
    return 0;
}

static void *ptr(BYTE *where) {
    void *value;
    memcpy(&value, where, sizeof value);
    return value;
}

static int containers(HMODULE dll) {
    RESOLVE(void *, init, "??0_Container_base12@std@@QEAA@XZ", void *);
    RESOLVE(void *, copy, "??0_Container_base12@std@@QEAA@AEBU01@@Z", void *, const void *);
    RESOLVE(void *, first, "?_Getpfirst@_Container_base12@std@@QEBAPEAPEAU_Iterator_base12@2@XZ",
            const void *);
    RESOLVE(void, exchange, "?_Swap_all@_Container_base12@std@@QEAAXAEAU12@@Z", void *, void *);
    RESOLVE(void, orphan, "?_Orphan_all@_Container_base12@std@@QEAAXXZ", void *);
    RESOLVE(void *, object, "??0_Runtime_object@details@Concurrency@@QEAA@XZ", void *);
    RESOLVE(void *, identify, "??0_Runtime_object@details@Concurrency@@QEAA@H@Z", void *, int);
    BYTE a[10], b[10], p[18], storage[18];
    memset(a, 0xa5, sizeof a);
    memset(b, 0xbc, sizeof b);
    memset(p, 0x15, sizeof p);
    memset(storage, 0x16, sizeof storage);
    BYTE *x = a + 1, *y = b + 1, *proxy = p + 1, *obj = storage + 1;
    CHECK(init(x) == x && !first(x));
    memcpy(x, &proxy, 8);
    memcpy(proxy, &x, 8);
    memcpy(proxy + 8, &x, 8);
    CHECK(copy(y, x) == y && !first(y));
    CHECK(first(x) == proxy + 8);
    exchange(x, y);
    CHECK(!ptr(x) && ptr(y) == proxy && ptr(proxy) == y);
    orphan(y);
    CHECK(first(y) == proxy + 8 && ptr(proxy + 8) == x);
    CHECK(a[0] == 0xa5 && a[9] == 0xa5 && b[0] == 0xbc && b[9] == 0xbc && p[0] == 0x15 && p[17] == 0x15);
    CHECK(identify(obj, -19) == obj);
    int(WINAPI * identity)(void *) = ptr(ptr(obj));
    CHECK(identity(obj) == -19);
    CHECK(object(obj) == obj);
    int last = identity(obj);
    CHECK(!(last & 1) && object(obj) == obj && identity(obj) == last + 2);
    CHECK(storage[0] == 0x16 && storage[17] == 0x16);
    return 0;
}

int main(void) {
    const char *libs[] = {"msvcp60.dll",  "msvcp80.dll",  "msvcp90.dll",  "msvcp100.dll",
                          "msvcp110.dll", "msvcp120.dll", "msvcp140.dll", "msvcp_win.dll"};
    int versions[] = {60, 80, 90, 100, 110, 120, 140, 141};
    HMODULE crt = LoadLibraryA("ucrtbase.dll");
    CHECK(crt != NULL);
    for (unsigned i = 0; i < 8; ++i) {
        int v = versions[i];
        HMODULE dll = LoadLibraryA(libs[i]);
        CHECK(dll != NULL);
        if (v <= 100)
            CHECK(!numeric(dll, v));
        if (v >= 80)
            CHECK(!allocation(dll, v, crt));
        if (v >= 80 && v <= 100)
            CHECK(!old_mutex(dll));
        if (v >= 100 && v <= 120)
            CHECK(!containers(dll));
        if (v >= 140) {
            RESOLVE(DWORD, text, "?_Winerror_message@std@@YAKKPEADK@Z", DWORD, char *, DWORD);
            char result[32];
            memset(result, 0x35, sizeof result);
            CHECK(!text(5, result + 1, 4) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
            CHECK(text(5, result + 1, 28) == 19);
            CHECK(!strcmp(result + 1, "Access is denied.\r\n") && result[0] == 0x35 && result[21] == 0x35);
        }
    }
    puts("msvcp_support ok");
    puts("PASS msvcp_support");
    return 0;
}
