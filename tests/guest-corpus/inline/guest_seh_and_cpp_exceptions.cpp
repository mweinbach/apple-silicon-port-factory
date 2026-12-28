
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <stdexcept>
#include <string>
#include <vector>

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        std::fprintf(stderr, "FAIL: %s (line %d, err=%lu)\n", (msg), __LINE__, (unsigned long)GetLastError()); \
        std::fflush(stderr); \
        ExitProcess(1); \
    } \
} while (0)

static const DWORD kCustomExcCode = 0xE0420001u;
static volatile LONG g_custom_hits = 0;
static volatile ULONG_PTR g_custom_arg0 = 0;
static volatile ULONG_PTR g_custom_arg1 = 0;

static void *g_fault_page = nullptr;
static volatile LONG g_av_hits = 0;

static LONG CALLBACK corpus_veh(PEXCEPTION_POINTERS info) {
    DWORD code = info->ExceptionRecord->ExceptionCode;
    if (code == kCustomExcCode) {
        InterlockedIncrement(&g_custom_hits);
        if (info->ExceptionRecord->NumberParameters >= 2) {
            g_custom_arg0 = info->ExceptionRecord->ExceptionInformation[0];
            g_custom_arg1 = info->ExceptionRecord->ExceptionInformation[1];
        }
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    if (code == EXCEPTION_ACCESS_VIOLATION && g_fault_page != nullptr) {
        ULONG_PTR addr = info->ExceptionRecord->ExceptionInformation[1];
        uintptr_t base = reinterpret_cast<uintptr_t>(g_fault_page);
        if (addr >= base && addr < base + 4096) {
            DWORD old_prot = 0;
            if (VirtualProtect(g_fault_page, 4096, PAGE_READWRITE, &old_prot)) {
                InterlockedIncrement(&g_av_hits);
                return EXCEPTION_CONTINUE_EXECUTION;
            }
        }
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

struct BaseErr {
    int code;
    explicit BaseErr(int c) : code(c) {}
    virtual ~BaseErr() = default;
    virtual int kind() const { return 1; }
};

struct DerivedErr : BaseErr {
    std::string detail;
    DerivedErr(int c, std::string d) : BaseErr(c), detail(std::move(d)) {}
    int kind() const override { return 2; }
};

struct RaiiLog {
    std::vector<int> *log;
    int id;
    RaiiLog(std::vector<int> *l, int i) : log(l), id(i) {}
    ~RaiiLog() { log->push_back(id); }
};

__attribute__((noinline)) static void level2_throw(std::vector<int> *log) {
    RaiiLog guard2(log, 2);
    throw DerivedErr(77, "deep-unwind");
}

__attribute__((noinline)) static void level1_call(std::vector<int> *log) {
    RaiiLog guard1(log, 1);
    level2_throw(log);
}

__attribute__((noinline)) static void rethrow_helper() {
    try {
        throw std::runtime_error("rethrow-payload");
    } catch (...) {
        throw;
    }
}

static DWORD WINAPI worker_cpp_throw(LPVOID lp) {
    int *out = reinterpret_cast<int *>(lp);
    try {
        throw std::runtime_error("worker-exc");
    } catch (const std::exception &e) {
        if (std::strcmp(e.what(), "worker-exc") == 0) {
            *out = 1234;
        }
    }
    return 0;
}

int main() {
    /* 1. Vectored Exception Handler + continuable RaiseException */
    PVOID veh = AddVectoredExceptionHandler(1, corpus_veh);
    CHECK(veh != nullptr, "AddVectoredExceptionHandler");

    ULONG_PTR params[2] = { 0x11223344u, 0x55667788u };
    RaiseException(kCustomExcCode, 0, 2, params);
    CHECK(g_custom_hits == 1, "VEH caught RaiseException");
    CHECK(g_custom_arg0 == 0x11223344u && g_custom_arg1 == 0x55667788u, "VEH received exact params");
    std::printf("CORPUS_EXC: veh_raise_exception ok\n");

    /* 2. Access violation trap on PAGE_NOACCESS healed by VEH + VirtualProtect */
    g_fault_page = VirtualAlloc(nullptr, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    CHECK(g_fault_page != nullptr, "VirtualAlloc PAGE_NOACCESS");
    volatile uint32_t *p = reinterpret_cast<volatile uint32_t *>(g_fault_page);
    *p = 0xCAFEBABEu;
    uint32_t readback = *p;
    CHECK(g_av_hits == 1, "VEH caught AV once");
    CHECK(readback == 0xCAFEBABEu, "healed page holds written value");
    VirtualFree(g_fault_page, 0, MEM_RELEASE);
    g_fault_page = nullptr;
    CHECK(RemoveVectoredExceptionHandler(veh) != 0, "RemoveVectoredExceptionHandler");
    std::printf("CORPUS_EXC: veh_av_page_heal ok\n");

    /* 3. C++ polymorphic throw/catch + LIFO RAII stack unwinding */
    std::vector<int> dtor_order;
    bool caught_derived = false;
    try {
        RaiiLog guard0(&dtor_order, 0);
        level1_call(&dtor_order);
    } catch (const BaseErr &e) {
        caught_derived = (e.code == 77 && e.kind() == 2);
    }
    CHECK(caught_derived, "caught DerivedErr as const BaseErr&");
    CHECK(dtor_order.size() == 3 && dtor_order[0] == 2 && dtor_order[1] == 1 && dtor_order[2] == 0,
          "RAII destructors ran in exact LIFO order 2,1,0");
    std::printf("CORPUS_EXC: cpp_throw_catch_raii ok\n");

    /* 4. C++ catch(...) + rethrow + worker thread exception */
    bool caught_rethrow = false;
    try {
        rethrow_helper();
    } catch (const std::runtime_error &e) {
        caught_rethrow = (std::strcmp(e.what(), "rethrow-payload") == 0);
    }
    CHECK(caught_rethrow, "rethrow preserved std::runtime_error payload");

    int worker_out = 0;
    HANDLE th = CreateThread(nullptr, 0, worker_cpp_throw, &worker_out, 0, nullptr);
    CHECK(th != nullptr, "CreateThread worker_cpp_throw");
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0, "join worker_cpp_throw");
    CloseHandle(th);
    CHECK(worker_out == 1234, "C++ exception handled cleanly in worker thread");
    std::printf("CORPUS_EXC: cpp_rethrow_and_thread ok\n");
    std::printf("CORPUS_EXC: PASS ALL\n");
    std::fflush(stdout);
    return 0;
}
