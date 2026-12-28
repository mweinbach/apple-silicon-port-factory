/* Wine 12.0-rc2 dlls/d3dcompiler_{33..39} specs and vkd3d-utils/reflection.c.
 * Only guest SDK calls. No platform compiler, GPU, or external shader input. */
#undef _WIN32_WINNT
#define COBJMACROS
#define INITGUID
#include "check.h"
#include <d3d10_1.h>
#include <d3dcompiler.h>

typedef HRESULT (WINAPI *Reflect)(const void *, SIZE_T, REFIID, void **);
typedef HRESULT (WINAPI *Part)(const void *, SIZE_T, ID3DBlob **);
#define N(a) (sizeof(a) / sizeof((a)[0]))
#define LOAD(type, var, name) type var = (type)(void *)GetProcAddress(dll, name); CHECK(var)

/* Project fixture from dxil-metal/tests/native_dxbc/fixtures.rs guest_vs,
 * retargeted to vs_4_0 SHDR, with STAT (two declarations, mov and ret).
 * Signed with dxil-metal's build_container and checked with win32-rt. */
static const DWORD vs[] = {
    0x43425844, 0x74699393, 0x24d0c9bb, 0x499db6b6, 0xeed587e5, 1,
    0x00000154, 4, 48, 100, 152, 220,
    0x4e475349, 44, 1, 8, 32, 0,
    0, 3, 0, 0x00000f0f, 0x49534f50, 0x4e4f4954,
    0, 0x4e47534f, 44, 1, 8, 32,
    0, 1, 3, 0, 15, 0x505f5653,
    0x7469736f, 0x006e6f69, 0x52444853, 60, 0x00010040, 15,
    0x0300005f, 0x001010f2, 0, 0x04000067, 0x001020f2, 0,
    1, 0x05000036, 0x001020f2, 0, 0x00101e46, 0,
    0x0100003e, 0x54415453, 112, 2, 0, 0,
    2, 0, 0, 0, 1, 0,
    0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 1, 0,
    0, 0, 0, 0, 0, 0,
    0,
};
_Static_assert(sizeof(vs) == 340, "signed shader size");
_Static_assert(sizeof(D3D10_SHADER_DESC) == 120, "Win64 D3D10 descriptor");
_Static_assert(sizeof(D3D10_SIGNATURE_PARAMETER_DESC) == 32, "Win64 D3D10 signature");

static int reflection(Reflect reflect) {
    ID3D10ShaderReflection *r = NULL;
    ID3D10ShaderReflection1 *r1 = NULL;
    IUnknown *a = NULL, *b = NULL;
    void *other = NULL;
    DWORD damaged[N(vs)];
    memcpy(damaged, vs, sizeof(vs));
    damaged[1] ^= 1;
    CHECK(reflect(damaged, sizeof(vs), &IID_ID3D10ShaderReflection, &other) == E_INVALIDARG && !other);
    CHECK(reflect(vs, sizeof(vs)-1, &IID_ID3D10ShaderReflection, &other) == E_INVALIDARG && !other);
    CHECK(reflect(vs, sizeof(vs), &IID_ID3D11ShaderReflection, &other) == E_NOINTERFACE && !other);
    CHECK(reflect(vs, sizeof(vs), &IID_ID3D10ShaderReflection, (void **)&r) == S_OK && r);

    struct { D3D10_SHADER_DESC d; DWORD guard[16]; } desc;
    struct { D3D10_SIGNATURE_PARAMETER_DESC p; DWORD guard[4]; } sig;
    memset(&desc, 0xa5, sizeof(desc));
    memset(&sig, 0xa5, sizeof(sig));
    CHECK(ID3D10ShaderReflection_GetDesc(r, &desc.d) == S_OK);
    CHECK(desc.d.Version == 0x10040 && desc.d.InputParameters == 1 && desc.d.OutputParameters == 1);
    CHECK(desc.d.InstructionCount == 2 && desc.d.DclCount == 2 && !desc.d.BoundResources);
    CHECK(ID3D10ShaderReflection_GetInputParameterDesc(r, 0, &sig.p) == S_OK);
    CHECK(sig.p.SemanticName && !strcmp(sig.p.SemanticName, "POSITION") && sig.p.Mask == 15);
    CHECK(sig.p.ComponentType == D3D10_REGISTER_COMPONENT_FLOAT32 && !sig.p.Register);
    CHECK(ID3D10ShaderReflection_QueryInterface(r, &IID_ID3D10ShaderReflection1, (void **)&r1) == S_OK && r1);
    CHECK(r1->lpVtbl->GetOutputParameterDesc(r1, 0, &sig.p) == S_OK);
    CHECK(sig.p.SemanticName && !strcmp(sig.p.SemanticName, "SV_Position"));
    CHECK(sig.p.SystemValueType == D3D10_NAME_POSITION && sig.p.Mask == 15);
    CHECK(FAILED(r1->lpVtbl->GetOutputParameterDesc(r1, 1, &sig.p)));
    for (size_t i = 0; i < N(desc.guard); i++) CHECK(desc.guard[i] == 0xa5a5a5a5);
    for (size_t i = 0; i < N(sig.guard); i++) CHECK(sig.guard[i] == 0xa5a5a5a5);
    CHECK(ID3D10ShaderReflection_QueryInterface(r, &IID_IUnknown, (void **)&a) == S_OK && a);
    CHECK(r1->lpVtbl->QueryInterface(r1, &IID_IUnknown, (void **)&b) == S_OK && b == a);
    IUnknown_Release(a);
    IUnknown_Release(b);
    r1->lpVtbl->Release(r1);
    CHECK(ID3D10ShaderReflection_Release(r) == 0);

    r1 = NULL;
    CHECK(reflect(vs, sizeof(vs), &IID_ID3D10ShaderReflection1, (void **)&r1) == S_OK && r1);
    UINT n = 99;
    BOOL flag = TRUE;
    CHECK(r1->lpVtbl->GetMovInstructionCount(r1, &n) == S_OK && n == 1);
    CHECK(r1->lpVtbl->GetMovcInstructionCount(r1, &n) == S_OK && n == 0);
    CHECK(r1->lpVtbl->IsLevel9Shader(r1, &flag) == S_OK && flag == FALSE);
    flag = TRUE;
    CHECK(r1->lpVtbl->IsSampleFrequencyShader(r1, &flag) == S_OK && flag == FALSE);
    CHECK(r1->lpVtbl->Release(r1) == 0);
    return 0;
}

static int check_text(ID3DBlob *blob, const char *first, const char *second, const char *absent) {
    CHECK(blob);
    SIZE_T n = ID3D10Blob_GetBufferSize(blob);
    const char *p = ID3D10Blob_GetBufferPointer(blob);
    CHECK(p && n && n < 65536 && !p[n-1]);
    CHECK(strstr(p, first) && (!second || strstr(p, second)) && (!absent || !strstr(p, absent)));
    CHECK(ID3D10Blob_Release(blob) == 0);
    return 0;
}

static int exercise(HMODULE dll, unsigned version) {
    static const char *const absent[] = {
        "D3DCompile", "D3DCompile2", "D3DCompileFromFile", "D3DDisassemble", "D3DGetDebugInfo",
        "D3DPreprocess", "D3DReflect", "D3DReflectLibrary", "D3DCreateBlob", "D3DGetBlobPart",
        "D3DSetBlobPart", "D3DStripShader", "D3DReadFileToBlob", "D3DWriteBlobToFile", "D3DAssemble",
        "D3DDisassemble10Effect", "D3DReturnFailure2"
    };
    FARPROC effect = GetProcAddress(dll, "D3DDisassembleEffect");
    FARPROC mute = GetProcAddress(dll, "DebugSetMute");
    CHECK(effect && mute && effect != mute);
    CHECK(!!GetProcAddress(dll, "D3DReturnFailure1") == (version >= 38));
    for (size_t i = 0; i < N(absent); ++i) {
        SetLastError(0);
        CHECK(!GetProcAddress(dll, absent[i]) && GetLastError() == ERROR_PROC_NOT_FOUND);
    }
    LOAD(pD3DPreprocess, preprocess, "D3DPreprocessFromMemory");
    LOAD(pD3DCompile, compile, "D3DCompileFromMemory");
    LOAD(pD3DDisassemble, disassemble, "D3DDisassembleCode");
    LOAD(Part, debug, "D3DGetCodeDebugInfo");
    LOAD(Reflect, reflect, "D3DReflectCode");
    static const D3D_SHADER_MACRO defs[] = {{"COEFF", "2468"}, {NULL, NULL}};
    static const char src[] = "#ifdef COEFF\nfloat gain = COEFF;\n#else\n#error missing_macro\n#endif\n";
    static const char bad[] = "#error intentional_failure\n";
    ID3DBlob *code = NULL, *err = NULL;
    CHECK(preprocess(NULL, 0, NULL, NULL, NULL, &code, &err) == E_INVALIDARG && !code && !err);
    CHECK(preprocess(src, sizeof(src)-1, "old.hlsl", defs, NULL, &code, &err) == S_OK && !err);
    CHECK(!check_text(code, "gain", "2468", "COEFF"));
    code = NULL;
    CHECK(compile(NULL, 0, NULL, NULL, NULL, "main", "vs_4_0", 0, 0, &code, &err) == E_INVALIDARG);
    CHECK(!code && !err);
    CHECK(compile(bad, sizeof(bad)-1, "old.hlsl", NULL, NULL, "main", "vs_4_0", 0, 0, &code, &err) == E_FAIL);
    CHECK(!code && !check_text(err, "intentional_failure", NULL, NULL));
    CHECK(debug(vs, sizeof(vs), &code) == E_FAIL && !code);
    CHECK(disassemble(vs, sizeof(vs), 0, "legacy_marker", &code) == S_OK);
    CHECK(!check_text(code, "vs_4_0", "legacy_marker", NULL));

    static const char *const parts[] = {
        "D3DGetInputSignatureBlob", "D3DGetOutputSignatureBlob", "D3DGetInputAndOutputSignatureBlob"
    };
    for (unsigned i = 0; i < N(parts); ++i) {
        LOAD(Part, extract, parts[i]);
        code = NULL;
        CHECK(FAILED(extract(NULL, 0, &code)) && !code);
        CHECK(extract(vs, sizeof(vs), &code) == S_OK && code);
        const BYTE *p = ID3D10Blob_GetBufferPointer(code);
        DWORD count = i == 2 ? 2 : 1;
        SIZE_T size = ID3D10Blob_GetBufferSize(code);
        CHECK(p && size == 32 + count*56 && !memcmp(p, "DXBC", 4));
        DWORD header[10];
        memcpy(header, p, sizeof(header));
        CHECK(header[6] == size && header[7] == count);
        for (DWORD j = 0; j < count; ++j) {
            CHECK(header[8+j] == 32 + count*4 + j*52);
            CHECK(!memcmp(p + header[8+j], vs + vs[8+(i == 1 ? 1 : j)]/4, 52));
        }
        CHECK(ID3D10Blob_Release(code) == 0);
    }
    return reflection(reflect);
}

int main(void) {
    HMODULE modules[7];
    for (unsigned i = 0; i < N(modules); ++i) {
        char name[] = "d3dcompiler_33.dll";
        name[13] += i;
        modules[i] = LoadLibraryA(name);
        CHECK(modules[i]);
        for (unsigned j = 0; j < i; ++j) CHECK(modules[i] != modules[j]);
        if (exercise(modules[i], 33 + i)) { fprintf(stderr, "Failed in %s\n", name); return 1; }
    }
    for (unsigned i = 0; i < N(modules); ++i) CHECK(FreeLibrary(modules[i]));
    puts("PASS d3dcompiler_legacy");
    return 0;
}
