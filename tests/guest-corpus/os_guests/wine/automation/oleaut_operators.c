// Win64 guest probe for oleaut32 binary VARIANT operators and Invoke slot 9.
// Build with the same include path as crates/port-loader/tests/os_guests.
#undef _WIN32_WINNT
#include "check.h"
#include <oleauto.h>

typedef HRESULT(WINAPI *binary_op)(VARIANT *, VARIANT *, VARIANT *);
static unsigned invocations;

static HRESULT WINAPI get_default(IDispatch *object, DISPID id, REFIID iid, LCID lcid, WORD flags,
                                  DISPPARAMS *params, VARIANT *result, EXCEPINFO *error, UINT *argument) {
    IID zero = {0};
    if (!object || id != DISPID_VALUE || !iid || memcmp(iid, &zero, sizeof(zero)) ||
        lcid != LOCALE_USER_DEFAULT || flags != DISPATCH_PROPERTYGET || !params || params->cArgs ||
        params->cNamedArgs || params->rgvarg || params->rgdispidNamedArgs || !result || error || argument)
        return E_INVALIDARG;
    ++invocations;
    V_VT(result) = VT_I4;
    V_I4(result) = 39;
    return S_OK;
}

int main(void) {
    static const struct {
        const char *name;
        WORD ordinal;
        LONG expected;
    } entries[] = {
        {"VarAdd", 141, 9},  {"VarAnd", 142, 2}, {"VarDiv", 143, 2}, {"VarEqv", 152, -6}, {"VarImp", 154, -5},
        {"VarMul", 156, 18}, {"VarOr", 157, 7},  {"VarSub", 159, 3}, {"VarXor", 167, 5},
    };
    HMODULE ole = LoadLibraryW(L"oleaut32.dll");
    CHECK(ole && sizeof(VARIANT) == 24);
    VARIANT a = {0}, b = {0}, result = {0};
    V_VT(&a) = V_VT(&b) = VT_I4;
    V_I4(&a) = 6;
    V_I4(&b) = 3;
    for (size_t i = 0; i < sizeof(entries) / sizeof(*entries); ++i) {
        FARPROC by_name = GetProcAddress(ole, entries[i].name);
        CHECK(by_name && by_name == GetProcAddress(ole, MAKEINTRESOURCEA(entries[i].ordinal)));
        binary_op f = (void *)by_name;
        BYTE buf[74];
        memset(buf, 0xa5, sizeof(buf));
        memcpy(buf + 1, &a, sizeof(a));
        memcpy(buf + 25, &b, sizeof(b));
        CHECK(f((void *)(buf + 1), (void *)(buf + 25), (void *)(buf + 49)) == S_OK);
        CHECK(!memcmp(buf + 1, &a, 24) && !memcmp(buf + 25, &b, 24));
        CHECK(buf[0] == 0xa5 && buf[73] == 0xa5);
        memcpy(&result, buf + 49, 24);
        if (entries[i].ordinal == 143) {
            CHECK(V_VT(&result) == VT_R8 && V_R8(&result) == entries[i].expected);
            V_I4(&b) = 0;
            CHECK(f(&a, &b, &result) == DISP_E_DIVBYZERO && V_VT(&result) == VT_EMPTY);
            V_I4(&b) = 3;
        } else {
            CHECK(V_VT(&result) == VT_I4 && V_I4(&result) == entries[i].expected);
        }
    }
    binary_op add = (void *)GetProcAddress(ole, "VarAdd");
    void *vtable[7] = {NULL, NULL, NULL, NULL, NULL, NULL, (void *)get_default};
    void **dispatch = vtable;
    V_VT(&a) = VT_DISPATCH;
    V_DISPATCH(&a) = (IDispatch *)&dispatch;
    CHECK(add(&a, &b, &result) == S_OK);
    CHECK(invocations == 1 && V_VT(&result) == VT_I4 && V_I4(&result) == 42);
    V_VT(&b) = VT_NULL;
    CHECK(add(&a, &b, &result) == S_OK && V_VT(&result) == VT_NULL && invocations == 1);
    V_VT(&a) = V_VT(&b) = VT_UI1;
    V_UI1(&a) = V_UI1(&b) = 255;
    CHECK(add(&a, &b, &b) == S_OK && V_VT(&b) == VT_I2 && V_I2(&b) == 510);
    CHECK(FreeLibrary(ole));
    puts("PASS oleaut_operators");
    return 0;
}
