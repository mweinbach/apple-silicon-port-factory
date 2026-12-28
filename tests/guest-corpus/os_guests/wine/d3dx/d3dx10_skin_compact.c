// D3DX10 skin permutations, XMM3 compact scaling, overlapping slot-19 input.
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

static int concentrated(Create create) {
    Skin *s = NULL;
    CHECK(create(&s) == S_OK && s);
    CHECK(METHOD(6, Change)(s, 1) == S_OK && METHOD(8, Change)(s, 4) == S_OK);
    const UINT v = 0;
    const float w[] = {.125f, .25f, .5f, .125f};
    for (UINT b = 0; b < 4; b++)
        CHECK(METHOD(11, Add)(s, b, 1, &v, w + b) == S_OK);
    // The documented maximum is the largest vertex count across the bones.
    // A larger Compact limit is ignored. The threshold and scale still apply.
    CHECK(METHOD(5, Count)(s) == 1);
    CHECK(METHOD(18, SetFloat)(s, 2, 2, .1f) == S_OK);
    for (UINT b = 0; b < 4; b++)
        CHECK(METHOD(13, Size)(s, b) == 1);
    CHECK(METHOD(18, SetFloat)(s, 2, 1, .125f) == S_OK);
    float f = -1;
    CHECK(METHOD(13, Size)(s, 0) == 0 && METHOD(13, Size)(s, 3) == 0);
    CHECK(METHOD(17, GetFloat)(s, 1, 0, &f) == S_OK && f == 1.f / 3.f);
    CHECK(METHOD(17, GetFloat)(s, 2, 0, &f) == S_OK && f == 2.f / 3.f);
    CHECK(METHOD(18, SetFloat)(s, 1, 2, 0.f) == S_OK);
    CHECK(METHOD(13, Size)(s, 1) == 0 && METHOD(17, GetFloat)(s, 2, 0, &f) == S_OK && f == 1.f);
    CHECK(METHOD(2, Count)(s) == 0);
    return 0;
}

static int remap(Create create, UINT scale) {
    Skin *s = NULL;
    CHECK(create(&s) == S_OK && s);
    CHECK(METHOD(6, Change)(s, 6) == S_OK && METHOD(8, Change)(s, 4) == S_OK);
    const UINT ids[4][3] = {{4, 0, 2}, {1, 4, 5}, {3, 1, 5}, {2, 4, 0}};
    const float w[4][3] = {{.5f, .375f, .25f}, {.25f, .125f, .5f}, {.75f, .125f, .5f}, {.5f, .25f, .625f}};
    BYTE temp[46];
    for (UINT b = 0; b < 4; b++) {
        memcpy(temp + 1, ids[b], 12);
        memcpy(temp + 13, w[b], 12);
        CHECK(METHOD(11, Add)(s, b, 3, (UINT *)(temp + 1), (float *)(temp + 13)) == S_OK);
    }
    const UINT vertices[] = {4, 2, 1, 5, 0, 4, 2}, bones[] = {1, 3, 0, 1}, invalid[] = {2, 6};
    memset(temp, 0xcd, sizeof temp);
    memcpy(temp + 1, vertices, sizeof vertices);
    memcpy(temp + 29, bones, sizeof bones);
    CHECK(METHOD(7, Remap)(s, 2, invalid) == E_INVALIDARG && METHOD(3, Count)(s) == 6);
    CHECK(METHOD(7, Remap)(s, 7, (UINT *)(temp + 1)) == S_OK);
    CHECK(METHOD(10, Remap)(s, 4, (UINT *)(temp + 29)) == S_OK);
    CHECK(temp[0] == 0xcd && temp[45] == 0xcd);
    CHECK(METHOD(3, Count)(s) == 7 && METHOD(4, Count)(s) == 4 && METHOD(5, Count)(s) == 5);
    CHECK(METHOD(13, Size)(s, 0) == 4 && METHOD(13, Size)(s, 3) == 4);
    float f = 0;
    CHECK(METHOD(16, SetFloat)(s, 0, 0, .375f) == S_OK);
    CHECK(METHOD(17, GetFloat)(s, 3, 0, &f) == S_OK && f == .25f);
    CHECK(METHOD(16, SetFloat)(s, 0, 0, .25f) == S_OK);
    CHECK(METHOD(18, SetFloat)(s, 2, 3, .125f) == E_INVALIDARG);
    CHECK(METHOD(18, SetFloat)(s, 2, scale, .125f) == S_OK);

    // Expected grouped weights use destination-to-source permutations.
    const float low = scale == 1 ? .5f : .25f;
    const float a = scale == 0 ? .25f : 1.f / 3.f, b = scale == 0 ? .5f : 2.f / 3.f;
    const float c = scale == 1 ? 2.f / 3.f : .5f, d = scale == 1 ? 1.f / 3.f : .25f;
    const float expected[4][7] = {{0, 0, low, .5f, 0, 0, 0},
                                  {a, c, 0, 0, .625f, a, c},
                                  {b, d, 0, 0, .375f, b, d},
                                  {0, 0, low, .5f, 0, 0, 0}};
    for (UINT bone = 0; bone < 4; bone++) {
        UINT count = METHOD(13, Size)(s, bone);
        CHECK(count == (bone == 0 || bone == 3 ? 2u : 5u));
        memset(temp, 0xce, sizeof temp);
        CHECK(METHOD(14, GetRange)(s, bone, 0, count, (UINT *)(temp + 1), (float *)(temp + 21)) == S_OK);
        UINT mask = 0;
        for (UINT i = 0; i < count; i++) {
            UINT v = 99, found = 99;
            float value = -1;
            memcpy(&v, temp + 1 + 4 * i, 4);
            memcpy(&value, temp + 21 + 4 * i, 4);
            CHECK(v < 7 && !(mask & (1u << v)) && value > 0 && value == expected[bone][v]);
            CHECK(METHOD(15, Find)(s, bone, v, &found) == S_OK && found == i);
            mask |= 1u << v;
        }
        CHECK(temp[0] == 0xce && temp[41] == 0xce && temp[45] == 0xce);
    }
    // Input and output alias with different strides. Normals use the
    // ordinary matrices because slot 9's inverse-transpose pointer is NULL.
    BYTE records[224], channels[25];
    memset(records, 0xcd, sizeof records);
    for (UINT i = 0; i < 7; i++) {
        float p[] = {(float)i, 2, 3}, n[] = {1, 2, 0};
        memcpy(records + 1 + 29 * i + 1, p, 12);
        memcpy(records + 1 + 29 * i + 14, n, 12);
    }
    BYTE shadow[sizeof records];
    memcpy(shadow, records, sizeof records);
    Channel fields[] = {{1, 15, FALSE}, {14, 0, TRUE}};
    memcpy(channels + 1, fields, sizeof fields);
    Matrix m[] = {IDENTITY, IDENTITY, IDENTITY, IDENTITY};
    for (UINT i = 0; i < 4; i++)
        m[i].cells[3][0] = (float)(1u << i);
    CHECK(METHOD(19, Apply)(s, 0, 7, records + 1, 29, records + 3, 31, m, NULL, (Channel *)(channels + 1),
                            2) == S_OK);
    for (UINT i = 0; i < 7; i++) {
        float x = 0, total = 0, position[3], normal[3];
        for (UINT j = 0; j < 4; j++) {
            total += expected[j][i];
            x += expected[j][i] * ((float)i + (float)(1u << j));
        }
        BYTE *base = records + 3 + 31 * i;
        memcpy(normal, base, sizeof normal);
        memcpy(position, base + 15, sizeof position);
        const float wanted[6] = {total, 2 * total, 0, x, 2 * total, 3 * total};
        for (UINT k = 0; k < 6; k++) {
            float actual = k < 3 ? normal[k] : position[k - 3], error = actual - wanted[k];
            CHECK(error >= -.00001f && error <= .00001f);
        }
        CHECK(!memcmp(base + 12, shadow + 3 + 31 * i + 12, 3));
        CHECK(!memcmp(base + 27, shadow + 3 + 31 * i + 27, 4));
    }
    CHECK(!memcmp(records, shadow, 3) && !memcmp(records + 220, shadow + 220, 4));
    CHECK(METHOD(2, Count)(s) == 0);
    return 0;
}
int main(void) {
    HMODULE lib = LoadLibraryW(L"d3dx10_43.dll");
    CHECK(lib);
    Create create = (void *)GetProcAddress(lib, "D3DX10CreateSkinInfo");
    CHECK(create);
    for (UINT scale = 0; scale < 3; scale++)
        CHECK(remap(create, scale) == 0);
    CHECK(concentrated(create) == 0);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx10_skin_compact");
    return 0;
}
