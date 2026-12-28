#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
/* Match __declspec(align(16)) on MSVC. With GNU struct packing the default
 * pack(8) would put the Result at 64 instead of the Windows x64 offset 80. */
#if defined(__MINGW32__) && !defined(_MSC_VER)
#pragma push_macro("_CRT_PACKING")
#undef _CRT_PACKING
#define _CRT_PACKING 16
#endif
#include <fpieee.h>
#if defined(__MINGW32__) && !defined(_MSC_VER)
#pragma pop_macro("_CRT_PACKING")
#endif
_Static_assert(sizeof(_FPIEEE_VALUE) == 32, "_FPIEEE_VALUE");
_Static_assert(offsetof(_FPIEEE_RECORD, Result) == 80, "_FPIEEE_RECORD.Result");
_Static_assert(sizeof(_FPIEEE_RECORD) == 112, "_FPIEEE_RECORD");

static int(__cdecl *filter)(DWORD, EXCEPTION_POINTERS *, int(__cdecl *)(_FPIEEE_RECORD *));
static volatile LONG calls;
static volatile LONG correct;
static volatile LONG dispositions;

static int __cdecl process_record(_FPIEEE_RECORD *record) {
    ++calls;
    if (((uintptr_t)record & 15u) == 0 && record->Operation == _FpCodeSquareRoot &&
        record->Precision == _FpPrecision53 && record->RoundingMode == _FpRoundPlusInfinity &&
        record->Cause.InvalidOperation && record->Enable.InvalidOperation && !record->Enable.Overflow &&
        !record->Status.ZeroDivide && record->Operand1.OperandValid &&
        record->Operand1.Format == _FpFormatFp64 && record->Operand1.Value.Fp64Value == 37.75 &&
        !record->Operand2.OperandValid && record->Result.OperandValid &&
        record->Result.Format == _FpFormatFp64 && record->Result.Value.Fp64Value == -6.125)
        ++correct;
    record->Result.Value.Fp64Value = 9.25;
    return calls == 1 ? EXCEPTION_CONTINUE_EXECUTION : EXCEPTION_CONTINUE_SEARCH;
}

static LONG CALLBACK process_exception(EXCEPTION_POINTERS *info) {
    DWORD code = info->ExceptionRecord->ExceptionCode;
    if (code != EXCEPTION_FLT_INVALID_OPERATION)
        return EXCEPTION_CONTINUE_SEARCH;
    int action = filter(code, info, process_record);
    if (calls == 1 && action == EXCEPTION_CONTINUE_EXECUTION &&
        info->ContextRecord->Xmm0.Low == UINT64_C(0x4022800000000000))
        ++dispositions;
    if (calls == 2 && action == EXCEPTION_CONTINUE_SEARCH &&
        info->ContextRecord->Xmm0.Low == UINT64_C(0xc018800000000000))
        ++dispositions;
    /* Deliberately handle the second event ourselves after checking decline. */
    return EXCEPTION_CONTINUE_EXECUTION;
}

int main(void) {
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(crt);
    double(__cdecl * math_except)(DWORD, int, double, double, DWORD, void *) =
        (void *)GetProcAddress(crt, "_except1");
    int(__cdecl * get_env)(uint32_t *) = (void *)GetProcAddress(crt, "fegetenv");
    int(__cdecl * set_env)(const uint32_t *) = (void *)GetProcAddress(crt, "fesetenv");
    filter = (void *)GetProcAddress(crt, "_fpieee_flt");
    CHECK(math_except && filter && get_env && set_env);
    CHECK(filter(EXCEPTION_ACCESS_VIOLATION, NULL, process_record) == EXCEPTION_CONTINUE_SEARCH);
    CHECK(filter(EXCEPTION_FLT_INVALID_OPERATION, NULL, process_record) == EXCEPTION_CONTINUE_SEARCH);
    uint32_t original[2], defaults[2] = {0};
    CHECK(!get_env(original) && !set_env(defaults));
    PVOID registration = AddVectoredExceptionHandler(1, process_exception);
    CHECK(registration);
    double first = math_except(8, _FpCodeSquareRoot, 37.75, -6.125, 0x5f00, NULL);
    CHECK(!set_env(defaults));
    double second = math_except(8, _FpCodeSquareRoot, 37.75, -6.125, 0x5f00, NULL);
    CHECK(!set_env(original));
    CHECK(RemoveVectoredExceptionHandler(registration) != 0);
    CHECK(calls == 2 && correct == 2 && dispositions == 2);
    CHECK(first == 9.25 && second == -6.125);
    CHECK(FreeLibrary(crt));
    puts("PASS ucrt_fpieee");
    return 0;
}
