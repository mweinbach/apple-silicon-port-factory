#undef _WIN32_WINNT
#include "check.h"
// Process receives mutable, borrowed loader bytes. The compiler factory
// snapshots macro names and values before returning to the caller.
typedef HRESULT (WINAPI *preprocessor_fn)(const char *, void *, void *, void **, void **, void **);
typedef HRESULT (WINAPI *compiler_fn)(const char *, void *, void *, const char *, const char *,
    UINT, UINT, void **, void **, void **);
typedef HRESULT (WINAPI *process_fn)(void *, const void *, SIZE_T);
typedef HRESULT (WINAPI *create_fn)(void *, void **);
typedef HRESULT (WINAPI *destroy_fn)(void *);
typedef ULONG (WINAPI *release_fn)(void *);
typedef const char *(WINAPI *data_fn)(void *);
typedef SIZE_T (WINAPI *length_fn)(void *);
#define SLOT(p,n,t) ((t)(*(void ***)(p))[n])
#define SENTINEL ((void *)(UINT_PTR)0x4444)
static const char source[] = "cbuffer Name { float Value; }";
static const char invalid[] = "#error rejected_by_probe\n";

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    const char *dlls[] = { "d3dx10_33.dll", "d3dx10_43.dll", "d3dx11_42.dll", "d3dx11_43.dll" };
    for (unsigned n = 0; n < 4; ++n) {
        HMODULE h = LoadLibraryA(dlls[n]);
        CHECK(h);
        preprocessor_fn preprocess = (preprocessor_fn)(void *)GetProcAddress(h, n < 2 ?
            "D3DX10CreateAsyncShaderPreprocessProcessor" : "D3DX11CreateAsyncShaderPreprocessProcessor");
        compiler_fn compiler = (compiler_fn)(void *)GetProcAddress(h, n < 2 ?
            "D3DX10CreateAsyncCompilerProcessor" : "D3DX11CreateAsyncCompilerProcessor");
        CHECK(preprocess && compiler);
        char value[] = "Frozen";
        const char *defs[] = {"Name", value, NULL, NULL};
        void *proc = SENTINEL, *text = SENTINEL, *errors = SENTINEL;
        CHECK(preprocess(NULL, defs, NULL, &text, &text, &proc) == E_INVALIDARG);
        CHECK(proc == SENTINEL && text == SENTINEL);
        CHECK(preprocess("input.fx", defs, NULL, &text, &errors, &proc) == S_OK && proc);
        value[0] = 'B';
        CHECK(SLOT(proc, 1, create_fn)(proc, NULL) == E_FAIL);
        CHECK(SLOT(proc, 0, process_fn)(proc, source, sizeof(source)) == S_OK);
        CHECK(text && !errors && SLOT(proc, 1, create_fn)(proc, NULL) == S_OK);
        const char *bytes = SLOT(text, 3, data_fn)(text);
        CHECK(bytes && strstr(bytes, "cbuffer Frozen"));
        CHECK(!SLOT(text, 2, release_fn)(text));

        CHECK(SLOT(proc, 0, process_fn)(proc, invalid, sizeof(invalid)) == E_FAIL);
        CHECK(!text && errors);
        CHECK(strstr(SLOT(errors, 3, data_fn)(errors), "rejected_by_probe"));
        CHECK(!SLOT(errors, 2, release_fn)(errors));
        CHECK(SLOT(proc, 2, destroy_fn)(proc) == S_OK);

        CHECK(compiler(NULL, NULL, NULL, NULL, NULL, 0, 0, &text, NULL, &proc) == E_INVALIDARG);
        if (n >= 2) continue;
        CHECK(compiler(NULL, defs, NULL, NULL, "fx_4_0", 0, 0, &text, &errors, &proc) == S_OK);
        CHECK(SLOT(proc, 0, process_fn)(proc, source, sizeof(source)) == S_OK && text && !errors);
        bytes = SLOT(text, 3, data_fn)(text);
        SIZE_T length = SLOT(text, 4, length_fn)(text);
        CHECK(length > 44 && !memcmp(bytes, "DXBC", 4) && !memcmp(bytes + 36, "FX10", 4));
        CHECK(SLOT(proc, 2, destroy_fn)(proc) == S_OK);
        CHECK(!SLOT(text, 2, release_fn)(text));
    }
    puts("PASS d3dx10_processors");
    return 0;
}
