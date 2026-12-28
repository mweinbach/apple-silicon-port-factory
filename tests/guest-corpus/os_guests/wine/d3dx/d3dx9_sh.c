#undef _WIN32_WINNT
#include "check.h"

typedef float *(WINAPI *product_fn)(float *, const float *, const float *);

static int near_value(float a, float b) {
    float d = a - b;
    return d > -0.000001f && d < 0.000001f;
}

static int check_sh(const char *dll) {
    HMODULE mod = LoadLibraryA(dll);
    CHECK(mod);
    for (int order = 5; order <= 6; ++order) {
        int n = order * order;
        const char *name = order == 5 ? "D3DXSHMultiply5" : "D3DXSHMultiply6";
        product_fn product = (void *)GetProcAddress(mod, name);
        CHECK(product);
        float a[36] = {0}, b[36] = {0}, y[37];
        for (int i = 0; i < 37; ++i)
            y[i] = 42;
        a[1] = b[order == 5 ? 9 : 16] = 1;
        CHECK(product(y, a, b) == y);
        for (int i = 0; i < 37; ++i) {
            float expected = i < n ? 0.0f : 42.0f;
            if (i == (order == 5 ? 8 : 15))
                expected = order == 5 ? 0.22617902f : 0.23032944f;
            if (i == n - 3)
                expected = order == 5 ? -0.04352817f : -0.03472347f;
            if (i == n - 1)
                expected = order == 5 ? -0.23032944f : -0.23293210f;
            CHECK(near_value(y[i], expected));
        }
        memset(a, 0, sizeof(a));
        a[n - 1] = 1;
        CHECK(product(y, a, a) == y);
        CHECK(near_value(y[0], 0.28209479f));
        CHECK(near_value(y[6], order == 5 ? -0.22937568f : -0.24260890f));
        CHECK(near_value(y[20], order == 5 ? 0.10652531f : 0.13019760f));
        CHECK(y[n] == 42.0f);
    }
    CHECK(FreeLibrary(mod));
    return 0;
}

int main(void) {
    CHECK(!check_sh("d3dx9_43.dll"));
    CHECK(!check_sh("d3dx10_43.dll"));
    CHECK(!check_sh("d3dx9_32.dll"));
    CHECK(!check_sh("d3dx10_33.dll"));
    puts("SH products OK");
    puts("PASS d3dx9_sh");
    return 0;
}
