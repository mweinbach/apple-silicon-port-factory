// Win64 COM callback, Automation conversions, XMM slots and hidden return buffers.
#undef _WIN32_WINNT
#include "check.h"
#include <oleauto.h>

#define LOAD(name, ordinal)                                                    \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(ole, #name); \
    CHECK(p##name && (void *)p##name == (void *)GetProcAddress(ole, MAKEINTRESOURCEA(ordinal)))

static struct {
    IDispatch iface;
    LONG calls, errors;
    HRESULT status;
    LONG value;
} obj;

static HRESULT WINAPI invoke(IDispatch *self, DISPID id, REFIID iid, LCID lcid, WORD flags,
                             DISPPARAMS *params, VARIANT *res, EXCEPINFO *exc, UINT *bad) {
    const GUID zero = {0};
    ++obj.calls;
    if (self != &obj.iface || id != DISPID_VALUE || !iid || memcmp(iid, &zero, sizeof(zero)) ||
        lcid != 0x0409 || flags != DISPATCH_PROPERTYGET || !params || params->rgvarg ||
        params->rgdispidNamedArgs || params->cArgs || params->cNamedArgs || !res || V_VT(res) != VT_EMPTY ||
        exc || bad) {
        ++obj.errors;
        return E_INVALIDARG;
    }
    if (FAILED(obj.status))
        return obj.status;
    V_VT(res) = VT_I4;
    V_I4(res) = obj.value;
    return obj.status;
}

// Force nonzero data in the incoming ninth stack slot. Invoke must still see
// NULL for its ninth argument regardless of the caller's unused stack space.
__attribute__((naked)) static HRESULT caller(void *entry, IDispatch *self, LCID lcid, LONG *out) {
    __asm__("movq %rcx, %rax\n\t"
            "movq %rdx, %rcx\n\t"
            "movl %r8d, %edx\n\t"
            "movq %r9, %r8\n\t"
            "subq $0x48, %rsp\n\t"
            "movq $0x1234, 0x40(%rsp)\n\t"
            "callq *%rax\n\t"
            "addq $0x48, %rsp\n\t"
            "retq");
}

static double WINAPI mixed(LONG a, float b, double c, LONG d, double e) {
    return a * b + c - d + e;
}

static VARIANT WINAPI aggregate(VARIANT first, DECIMAL second) {
    VARIANT result = {0};
    V_VT(&result) = VT_UI8;
    V_UI8(&result) = V_VT(&first) == VT_I4 ? second.Lo64 + V_I4(&first) : 0;
    return result;
}

static int64_t WINAPI ninth(int64_t a, int64_t b, int64_t c, int64_t d, int64_t e, int64_t f, int64_t g,
                            int64_t h, int64_t i) {
    return (a + b + c + d + e + f + g + h) ^ i;
}

static int64_t WINAPI twelfth(int64_t a, int64_t b, int64_t c, int64_t d, int64_t e, int64_t f, int64_t g,
                              int64_t h, int64_t i, int64_t j, int64_t k, int64_t l) {
    return (a + b + c + d + e + f + g + h) ^ i ^ (j << 8) ^ (k << 16) ^ (l << 24);
}

int main(void) {
    HMODULE ole = LoadLibraryW(L"oleaut32.dll");
    CHECK(ole);
    LOAD(VarI1FromDisp, 252);
    LOAD(VarI2FromDisp, 55);
    LOAD(VarI4FromDisp, 65);
    LOAD(VarI8FromDisp, 340);
    LOAD(VarUI2FromDisp, 265);
    LOAD(VarUI4FromDisp, 278);
    LOAD(VarUI8FromDisp, 436);
    LOAD(VarR4FromDisp, 75);
    LOAD(VarR8FromDisp, 85);
    LOAD(VarCyFromDisp, 105);
    LOAD(VarDateFromDisp, 95);
    LOAD(VarBoolFromDisp, 126);
    LOAD(VarDecFromDisp, 198);
    LOAD(VarUI1FromDisp, 137);
    LOAD(VarBstrFromDisp, 115);
    LOAD(SysFreeString, 6);
    LOAD(VariantChangeTypeEx, 147);
    LOAD(DispCallFunc, 146);
    static IDispatchVtbl table = {.Invoke = invoke};
    obj.iface.lpVtbl = &table;
    obj.value = 301;
    LONG value = -1;
    CHECK(caller((void *)pVarI4FromDisp, &obj.iface, 0x409, &value) == S_OK && value == 301);
    CHECK(obj.calls == 1 && !obj.errors);
    BYTE small = 123;
    CHECK(pVarUI1FromDisp(&obj.iface, 0x409, &small) == DISP_E_OVERFLOW && small == 123);
    BSTR text = NULL;
    CHECK(pVarBstrFromDisp(&obj.iface, 0x409, 0, &text) == S_OK && text && !wcscmp(text, L"301"));
    pSysFreeString(text);
    VARIANT source = {0}, result = {0};
    V_VT(&source) = VT_DISPATCH;
    V_DISPATCH(&source) = &obj.iface;
    CHECK(pVariantChangeTypeEx(&result, &source, 0x409, VARIANT_NOVALUEPROP, VT_I4) == DISP_E_TYPEMISMATCH);
    CHECK(obj.calls == 3 && !obj.errors);
    CHECK(pVariantChangeTypeEx(&result, &source, 0x409, 0, VT_I4) == S_OK && V_I4(&result) == 301);
    obj.status = E_OUTOFMEMORY;
    CHECK(pVarI4FromDisp(&obj.iface, 0x409, &value) == DISP_E_TYPEMISMATCH && value == 301);
    CHECK(obj.calls == 5 && !obj.errors);

    // Resolve all sixteen new fixed slots by both name and ordinal, then
    // verify each different destination width through a guest IDispatch.
    obj.status = S_OK;
    obj.value = 42;
#define SCALAR(name, type, expected)                                                \
    do {                                                                            \
        type output = 0;                                                            \
        CHECK(p##name(&obj.iface, 0x409, &output) == S_OK && output == (expected)); \
    } while (0)
    SCALAR(VarI1FromDisp, CHAR, 42);
    SCALAR(VarI2FromDisp, SHORT, 42);
    SCALAR(VarI8FromDisp, LONGLONG, 42);
    SCALAR(VarUI1FromDisp, BYTE, 42);
    SCALAR(VarUI2FromDisp, USHORT, 42);
    SCALAR(VarUI4FromDisp, ULONG, 42);
    SCALAR(VarUI8FromDisp, ULONGLONG, 42);
    SCALAR(VarR4FromDisp, FLOAT, 42.0f);
    SCALAR(VarR8FromDisp, DOUBLE, 42.0);
    SCALAR(VarBoolFromDisp, VARIANT_BOOL, VARIANT_TRUE);
    SCALAR(VarDateFromDisp, DATE, 42.0);
#undef SCALAR
    CY money = {0};
    DECIMAL dec = {0};
    CHECK(pVarCyFromDisp(&obj.iface, 0x409, &money) == S_OK && money.int64 == 420000);
    CHECK(pVarDecFromDisp(&obj.iface, 0x409, &dec) == S_OK && !dec.sign && !dec.scale && !dec.Hi32 &&
          dec.Lo64 == 42);
    CHECK(obj.calls == 18 && !obj.errors);

    VARIANTARG args[12] = {0}, *ptrs[12];
    VARTYPE types[12] = {VT_I4, VT_R4, VT_R8, VT_I4, VT_R8};
    for (int i = 0; i < 12; ++i)
        ptrs[i] = args + i;
    V_I4(args) = 3;
    V_R4(args + 1) = 1.5f;
    V_R8(args + 2) = 2.25;
    V_I4(args + 3) = -4;
    V_R8(args + 4) = 7.25;
    CHECK(pDispCallFunc(NULL, (ULONG_PTR)mixed, CC_STDCALL, VT_R8, 5, types, ptrs, &result) == S_OK);
    CHECK(V_VT(&result) == VT_R8 && V_R8(&result) == 18.0);
    types[0] = VT_VARIANT;
    types[1] = VT_DECIMAL;
    V_VT(args) = VT_I4;
    V_DECIMAL(args + 1).Lo64 = 0x100000005ULL;
    CHECK(pDispCallFunc(NULL, (ULONG_PTR)aggregate, CC_CDECL, VT_VARIANT, 2, types, ptrs, &result) == S_OK);
    CHECK(V_VT(&result) == VT_UI8 && V_UI8(&result) == 0x100000008ULL);
    for (int i = 0; i < 12; ++i) {
        types[i] = VT_I8;
        V_I8(args + i) = i + 1;
    }
    V_I8(args + 8) = 0x1234567800000000LL;
    CHECK(pDispCallFunc(NULL, (ULONG_PTR)ninth, CC_STDCALL, VT_I8, 9, types, ptrs, &result) == S_OK);
    CHECK(V_VT(&result) == VT_I8 && V_I8(&result) == 0x1234567800000024LL);
    CHECK(pDispCallFunc(NULL, (ULONG_PTR)ninth, CC_STDCALL, VT_HRESULT, 9, types, ptrs, &result) ==
          E_INVALIDARG);
    CHECK(V_VT(&result) == VT_I8 && V_I8(&result) == 0x1234567800000024LL);
    CHECK(pDispCallFunc(NULL, (ULONG_PTR)twelfth, CC_STDCALL, VT_I8, 12, types, ptrs, &result) == S_OK);
    CHECK(V_VT(&result) == VT_I8 && V_I8(&result) == 0x123456780c0b0a24LL);
    CHECK(FreeLibrary(ole));
    puts("PASS oleaut_dispatch");
    return 0;
}
