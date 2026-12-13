// The exception originates in VC12, but the exception filter can belong to
// the caller's older CRT. Exercise both continuation choices across DLLs.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#if defined(__MINGW32__) && !defined(_MSC_VER)
#pragma push_macro("_CRT_PACKING")
#undef _CRT_PACKING
#define _CRT_PACKING 16
#endif
#include <fpieee.h>
#if defined(__MINGW32__) && !defined(_MSC_VER)
#pragma pop_macro("_CRT_PACKING")
#endif
_Static_assert(sizeof(_FPIEEE_RECORD) == 112, "_FPIEEE_RECORD");
_Static_assert(offsetof(_FPIEEE_RECORD, Result) == 80, "Result");
static int(__cdecl *filter)(DWORD, EXCEPTION_POINTERS *, int(__cdecl *)(_FPIEEE_RECORD *));
static volatile int calls, valid, changed, continued;
static int __cdecl inspect(_FPIEEE_RECORD *record) {
    ++calls;
    if (((uintptr_t)record & 15u) == 0 && record->Operation == _FpCodeSquareRoot &&
        record->Precision == _FpPrecision53 && record->RoundingMode == _FpRoundPlusInfinity &&
        record->Cause.InvalidOperation && record->Enable.InvalidOperation && !record->Enable.Overflow &&
        record->Operand1.OperandValid && record->Operand1.Format == _FpFormatFp64 &&
        record->Operand1.Value.Fp64Value == -2.25 && !record->Operand2.OperandValid &&
        record->Result.OperandValid && record->Result.Format == _FpFormatFp64 &&
        record->Result.Value.Fp64Value == 4.0)
        ++valid;
    record->Result.Value.Fp64Value = 0.75;
    return calls == 1 ? EXCEPTION_CONTINUE_SEARCH : EXCEPTION_CONTINUE_EXECUTION;
}
static LONG CALLBACK dispatch(EXCEPTION_POINTERS *ep) {
    DWORD code = ep->ExceptionRecord->ExceptionCode;
    if (code != EXCEPTION_FLT_INVALID_OPERATION)
        return EXCEPTION_CONTINUE_SEARCH;
    int action = filter(code, ep, inspect);
    if (calls == 1 && action == EXCEPTION_CONTINUE_SEARCH &&
        ep->ContextRecord->Xmm0.Low == UINT64_C(0x4010000000000000))
        ++continued;
    if (calls == 2 && action == EXCEPTION_CONTINUE_EXECUTION &&
        ep->ContextRecord->Xmm0.Low == UINT64_C(0x3fe8000000000000))
        ++changed;
    // The first exception is handled by this vectored handler itself.
    return EXCEPTION_CONTINUE_EXECUTION;
}
int main(void) {
    const WCHAR *dlls[] = {L"msvcrt.dll",   L"crtdll.dll",   L"msvcr80.dll", L"msvcr90.dll",
                           L"msvcr100.dll", L"msvcr110.dll", L"msvcr120.dll"};
    HMODULE v12 = LoadLibraryW(L"msvcr120.dll");
    CHECK(v12);
    double(__cdecl * exception)(DWORD, int, double, double, DWORD, void *) =
        (void *)GetProcAddress(v12, "_except1");
    int(__cdecl * save)(uint32_t *) = (void *)GetProcAddress(v12, "fegetenv");
    int(__cdecl * restore)(const uint32_t *) = (void *)GetProcAddress(v12, "fesetenv");
    CHECK(exception && save && restore);
    uint32_t original[2], masked[2] = {0x0008001f, 0};
    CHECK(!save(original));
    PVOID observer = AddVectoredExceptionHandler(1, dispatch);
    CHECK(observer);
    for (unsigned i = 0; i < sizeof(dlls) / sizeof(*dlls); ++i) {
        HMODULE h = LoadLibraryW(dlls[i]);
        CHECK(h);
        filter = (void *)GetProcAddress(h, "_fpieee_flt");
        CHECK(filter);
        calls = valid = changed = continued = 0;
        EXCEPTION_RECORD foreign = {0};
        CONTEXT context = {0};
        EXCEPTION_POINTERS ep = {&foreign, &context};
        foreign.ExceptionCode = EXCEPTION_FLT_INVALID_OPERATION;
        CHECK(filter(EXCEPTION_ACCESS_VIOLATION, &ep, inspect) == EXCEPTION_CONTINUE_SEARCH);
        CHECK(filter(foreign.ExceptionCode, NULL, inspect) == EXCEPTION_CONTINUE_SEARCH);
        CHECK(filter(foreign.ExceptionCode, &ep, NULL) == EXCEPTION_CONTINUE_SEARCH);
        CHECK(filter(foreign.ExceptionCode, &ep, inspect) == EXCEPTION_CONTINUE_SEARCH);
        CHECK(calls == 0);
        CHECK(!restore(masked));
        double a = exception(8, _FpCodeSquareRoot, -2.25, 4.0, 0x5f00, NULL);
        CHECK(!restore(masked));
        double b = exception(8, _FpCodeSquareRoot, -2.25, 4.0, 0x5f00, NULL);
        CHECK(!restore(original));
        CHECK(calls == 2 && valid == 2 && changed == 1 && continued == 1);
        CHECK(a == 4.0 && b == 0.75);
        CHECK(FreeLibrary(h));
    }
    CHECK(RemoveVectoredExceptionHandler(observer));
    CHECK(FreeLibrary(v12));
    puts("PASS legacy_ieee");
    return 0;
}
