#undef _WIN32_WINNT
#include "check.h"

/* Verify register return across the exception landing. No floating point
 * operation faults here. The CRT helper itself raises the software exception. */
static volatile LONG calls;
static volatile LONG saw_exception;
static volatile LONG saw_result;
static volatile LONG saw_control;

static LONG CALLBACK process_math_exception(EXCEPTION_POINTERS *info) {
    EXCEPTION_RECORD *ex = info->ExceptionRecord;
    CONTEXT *ctx = info->ContextRecord;
    if (ex->ExceptionCode != EXCEPTION_FLT_INVALID_OPERATION)
        return EXCEPTION_CONTINUE_SEARCH;
    ++calls;
    if (ex->NumberParameters == 1 && ex->ExceptionInformation[0]) {
        WORD operation = 0;
        memcpy(&operation, (const void *)ex->ExceptionInformation[0], sizeof(operation));
        if ((operation >> 5) == 5)
            ++saw_exception;
    }
    if (ctx->Xmm0.Low == UINT64_C(0xc018800000000000)) /* -6.125 */
        ++saw_result;
    if (ctx->MxCsr == 0x1f00 && ctx->FltSave.MxCsr == 0x1f00)
        ++saw_control;
    if (calls == 2)
        ctx->Xmm0.Low = UINT64_C(0x4022800000000000); /* +9.25 */
    return EXCEPTION_CONTINUE_EXECUTION;
}

int main(void) {
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(crt);
    double(__cdecl * math_except)(DWORD, int, double, double, DWORD, void *) =
        (void *)GetProcAddress(crt, "_except1");
    int(__cdecl * test_flags)(int) = (void *)GetProcAddress(crt, "fetestexcept");
    int(__cdecl * get_env)(uint32_t *) = (void *)GetProcAddress(crt, "fegetenv");
    int(__cdecl * set_env)(const uint32_t *) = (void *)GetProcAddress(crt, "fesetenv");
    CHECK(math_except && test_flags && get_env && set_env);
    uint32_t original[2], defaults[2] = {0};
    CHECK(!get_env(original) && !set_env(defaults));
    union {
        double d;
        uint64_t bits;
    } number;
    number.d = math_except(1, 20, 1.5, -0.125, 0x1f80, NULL);
    CHECK(number.bits == UINT64_C(0xfff0000000000000) && test_flags(31) == 4);
    number.d = math_except(0x12, 20, -8.0, -123.0, 0x1f80, NULL);
    CHECK(number.bits == UINT64_C(0x8000000000000000) && test_flags(31) == 7);
    CHECK(!set_env(defaults));
    PVOID registration = AddVectoredExceptionHandler(1, process_math_exception);
    CHECK(registration);
    number.d = math_except(8, 5, 37.75, -6.125, 0x1f00, NULL);
    CHECK(!set_env(defaults));
    CHECK(calls == 1 && number.bits == UINT64_C(0xc018800000000000));
    number.d = math_except(8, 5, 37.75, -6.125, 0x1f00, NULL);
    CHECK(!set_env(original));
    CHECK(RemoveVectoredExceptionHandler(registration) != 0);
    CHECK(calls == 2 && number.bits == UINT64_C(0x4022800000000000));
    CHECK(saw_exception == 2 && saw_result == 2 && saw_control == 2);
    CHECK(FreeLibrary(crt));
    puts("PASS ucrt_except1");
    return 0;
}
