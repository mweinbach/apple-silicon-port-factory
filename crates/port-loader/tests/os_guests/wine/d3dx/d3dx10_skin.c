// ID3DX10SkinInfo independent Win64 call shapes for all twenty slots.
// No mesh, renderer, device, shader or window is needed.
#undef _WIN32_WINNT
#include "check.h"
typedef struct Skin {
    void **methods;
} Skin;
typedef struct Matrix {
    float cells[4][4];
} Matrix;
typedef struct Channel {
    UINT source, destination;
    BOOL normal;
} Channel;
typedef HRESULT(WINAPI *Create)(Skin **);
typedef HRESULT(WINAPI *Query)(Skin *, const GUID *, void **);
typedef UINT(WINAPI *Count)(Skin *);
typedef HRESULT(WINAPI *Change)(Skin *, UINT);
typedef HRESULT(WINAPI *Remap)(Skin *, UINT, const UINT *);
typedef HRESULT(WINAPI *Add)(Skin *, UINT, UINT, const UINT *, const float *);
typedef UINT(WINAPI *Size)(Skin *, UINT);
typedef HRESULT(WINAPI *GetRange)(Skin *, UINT, UINT, UINT, UINT *, float *);
typedef HRESULT(WINAPI *Find)(Skin *, UINT, UINT, UINT *);
typedef HRESULT(WINAPI *SetFloat)(Skin *, UINT, UINT, float);
typedef HRESULT(WINAPI *GetFloat)(Skin *, UINT, UINT, float *);
typedef HRESULT(WINAPI *Apply)(Skin *, UINT, UINT, const void *, UINT, void *, UINT, const Matrix *,
                               const Matrix *, const Channel *, UINT);
#define METHOD(slot, fn) ((fn)(s->methods[slot]))
#define IDENTITY                                                   \
    {                                                              \
        {                                                          \
            {1, 0, 0, 0}, {0, 1, 0, 0}, {0, 0, 1, 0}, {0, 0, 0, 1} \
        }                                                          \
    }
static const GUID iid = {0x420bd604, 0x1c76, 0x4a34, {0xa4, 0x66, 0xe4, 0x5d, 6, 0x58, 0xa3, 0x2c}};
static const GUID other = {0x11eaa540, 0xf9a6, 0x4d49, {0xae, 0x6a, 0xe1, 0x92, 0x21, 0xf7, 0x0c, 0xc4}};
int main(void) {
    HMODULE lib = LoadLibraryW(L"d3dx10_43.dll");
    CHECK(lib);
    Create create = (void *)GetProcAddress(lib, "D3DX10CreateSkinInfo");
    CHECK(create && create(NULL) == E_INVALIDARG);
    BYTE raw[10];
    memset(raw, 0xcc, sizeof raw);
    CHECK(create((Skin **)(raw + 1)) == S_OK);
    Skin *s;
    memcpy(&s, raw + 1, 8);
    CHECK(s && raw[0] == 0xcc && raw[9] == 0xcc);
    void *view = NULL;
    CHECK(METHOD(0, Query)(s, &iid, &view) == S_OK && view == s);
    CHECK(METHOD(1, Count)(s) == 3 && METHOD(2, Count)(s) == 2 && METHOD(2, Count)(s) == 1);
    CHECK(METHOD(0, Query)(s, &other, &view) == E_NOINTERFACE && !view);
    CHECK(!METHOD(3, Count)(s) && !METHOD(4, Count)(s) && !METHOD(5, Count)(s));
    CHECK(METHOD(6, Change)(s, 3) == S_OK && METHOD(8, Change)(s, 2) == S_OK);
    UINT indices[] = {0, 1, 2};
    float weights[] = {1, .25f, .5f}, second[] = {.75f, .5f};
    CHECK(METHOD(11, Add)(s, 0, 3, indices, weights) == S_OK);
    CHECK(METHOD(11, Add)(s, 1, 2, indices + 1, second) == S_OK);
    CHECK(METHOD(11, Add)(s, 1, 2, indices + 1, second) == E_INVALIDARG);
    CHECK(METHOD(3, Count)(s) == 3 && METHOD(4, Count)(s) == 2 && METHOD(5, Count)(s) == 3);
    CHECK(METHOD(13, Size)(s, 0) == 3 && METHOD(13, Size)(s, 1) == 2);
    UINT found = 99;
    CHECK(METHOD(15, Find)(s, 1, 0, &found) == E_INVALIDARG && found == 99);
    CHECK(METHOD(15, Find)(s, 1, 2, &found) == S_OK && found == 1);
    float f = 0;
    CHECK(METHOD(16, SetFloat)(s, 0, 1, .5f) == S_OK);
    CHECK(METHOD(16, SetFloat)(s, 0, 1, 2.f) == E_INVALIDARG);
    CHECK(METHOD(17, GetFloat)(s, 0, 1, &f) == S_OK && f == .5f);
    CHECK(METHOD(16, SetFloat)(s, 0, 1, .25f) == S_OK);
    BYTE lists[18];
    memset(lists, 0xcd, sizeof lists);
    CHECK(METHOD(14, GetRange)(s, 0, 2, 2, (UINT *)(lists + 1), (float *)(lists + 9)) == E_INVALIDARG);
    CHECK(lists[1] == 0xcd && lists[9] == 0xcd);
    CHECK(METHOD(14, GetRange)(s, 0, 1, 2, (UINT *)(lists + 1), (float *)(lists + 9)) == S_OK);
    CHECK(!memcmp(lists + 1, indices + 1, 8) && !memcmp(lists + 9, weights + 1, 8) && lists[17] == 0xcd);
    Matrix transforms[] = {IDENTITY, IDENTITY}, inverse[] = {IDENTITY, IDENTITY};
    transforms[0].cells[3][0] = 4;
    transforms[1].cells[3][1] = 8;
    inverse[0].cells[0][0] = 2;
    inverse[0].cells[1][1] = .5f;
    Channel channels[] = {{1, 15, FALSE}, {14, 0, TRUE}};
    BYTE src[89], dst[64], descriptors[25];
    memset(src, 0xac, sizeof src);
    memset(dst, 0xcd, sizeof dst);
    memcpy(descriptors + 1, channels, sizeof channels);
    for (UINT i = 0; i < 3; i++) {
        float pos[] = {(float)i, 2, 3}, normal[] = {1, 2, 0};
        memcpy(src + 1 + 29 * i + 1, pos, 12);
        memcpy(src + 1 + 29 * i + 14, normal, 12);
    }
    CHECK(METHOD(19, Apply)(s, 1, 2, src + 1, 29, dst + 1, 26, transforms, inverse, channels, 2) ==
          E_INVALIDARG);
    CHECK(dst[1] == 0xcd && dst[16] == 0xcd);
    CHECK(METHOD(19, Apply)(s, 1, 2, src + 1, 29, dst + 1, 31, transforms, inverse,
                            (Channel *)(descriptors + 1), 2) == S_OK);
    // Vertex 1 uses (1/4, 3/4), vertex 2 uses (1/2, 1/2). Thus
    // position 2 = ((6,2,3)+(2,10,3))/2, normal 2 = ((2,1,0)+(1,2,0))/2.
    float points[][3] = {{2, 8, 3}, {4, 6, 3}}, directions[][3] = {{1.25f, 1.75f, 0}, {1.5f, 1.5f, 0}};
    for (UINT i = 0; i < 2; i++) {
        CHECK(!memcmp(dst + 1 + 31 * i, directions[i], 12));
        CHECK(!memcmp(dst + 1 + 31 * i + 15, points[i], 12));
        CHECK(dst[1 + 31 * i + 12] == 0xcd && dst[1 + 31 * i + 27] == 0xcd);
    }
    CHECK(dst[0] == 0xcd && dst[63] == 0xcd);
    CHECK(METHOD(18, SetFloat)(s, 2, 3, .25f) == E_INVALIDARG);
    CHECK(METHOD(18, SetFloat)(s, 2, 1, .25f) == S_OK);
    CHECK(METHOD(13, Size)(s, 0) == 2 && METHOD(13, Size)(s, 1) == 2);
    CHECK(METHOD(17, GetFloat)(s, 1, 0, &f) == S_OK && f == 1.f);
    UINT vertices[] = {2, 1, 2, 0}, bones[] = {1, 0, 1}, bad[] = {0, 3};
    CHECK(METHOD(7, Remap)(s, 2, bad) == E_INVALIDARG);
    CHECK(METHOD(7, Remap)(s, 4, vertices) == S_OK);
    CHECK(METHOD(10, Remap)(s, 3, bones) == S_OK);
    CHECK(METHOD(3, Count)(s) == 4 && METHOD(4, Count)(s) == 3 && METHOD(5, Count)(s) == 3);
    CHECK(METHOD(9, Change)(s, 1) == S_OK && METHOD(4, Count)(s) == 2);
    CHECK(METHOD(12, Change)(s, 0) == S_OK && METHOD(13, Size)(s, 0) == 0 && METHOD(13, Size)(s, 1) == 3);
    CHECK(METHOD(2, Count)(s) == 0);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx10_skin");
    return 0;
}
