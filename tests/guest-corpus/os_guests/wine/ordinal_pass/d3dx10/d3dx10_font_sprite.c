#undef _WIN32_WINNT
#include "check.h"
// The device captures atlas uploads. No display, GPU or external files.
struct font_desc {
    INT height;
    UINT width, weight, mips;
    BOOL italic;
    BYTE charset, precision, quality, family;
    char face[32];
};
struct box { UINT left, top, front, right, bottom, back; };
struct texture_desc { UINT width, height, mips, array, format, samples, quality, usage, bind, access, flags; };
struct color { float rgba[4]; };
struct item {
    float world[16], uv[2], span[2], color[4];
    void *texture;
    UINT index;
};
typedef HRESULT (WINAPI *font_fn)(void *, INT, UINT, UINT, UINT, BOOL, UINT, UINT, UINT, UINT,
    const char *, void **);
typedef HRESULT (WINAPI *sprite_fn)(void *, UINT, void **);
typedef HRESULT (WINAPI *glyph_fn)(void *, UINT, void **, RECT *, POINT *);
typedef DWORD (WINAPI *indices_fn)(HDC, const char *, INT, WORD *, DWORD);
typedef HRESULT (WINAPI *text_fn)(void *, const char *, INT);
typedef INT (WINAPI *draw_fn)(void *, void *, const char *, INT, RECT *, UINT, struct color);
typedef HDC (WINAPI *dc_fn)(void *);
typedef HRESULT (WINAPI *out_fn)(void *, void *);
typedef HRESULT (WINAPI *begin_fn)(void *, UINT);
typedef HRESULT (WINAPI *buffer_fn)(void *, struct item *, UINT);
typedef HRESULT (WINAPI *action_fn)(void *);
typedef ULONG (WINAPI *release_fn)(void *);
#define SLOT(p, n, type) ((type)(*(void ***)(p))[n])
#define GET(m, t, name) ((t)(void *)GetProcAddress(m, #name))
#define RELEASE(p) SLOT(p, 2, release_fn)(p)
#define BAD_CALL ((HRESULT)0x8876086c)
struct obj { void **table; ULONG refs; };
static ULONG WINAPI retain(struct obj *o) { return ++o->refs; }
static ULONG WINAPI release(struct obj *o) { return --o->refs; }
static void *object_methods[] = { NULL, (void *)retain, (void *)release };
static struct obj texture = {object_methods, 0}, view = {object_methods, 0};
static struct texture_desc image;
static UINT updates, covered, transparent_border;
static HRESULT WINAPI new_texture(void *dev, const struct texture_desc *desc, void *data, void **out) {
    (void)dev;
    if (!data || !desc || !out || texture.refs) return E_FAIL;
    image = *desc;
    *out = &texture;
    retain(&texture);
    return S_OK;
}
static HRESULT WINAPI new_view(void *dev, void *tex, void *desc, void **out) {
    (void)dev;
    if (tex != &texture || desc || !out || view.refs) return E_FAIL;
    *out = &view;
    retain(&view);
    return S_OK;
}

static void WINAPI update(void *dev, void *tex, UINT level, const struct box *box,
        const BYTE *data, UINT pitch, UINT depth) {
    (void)dev; (void)depth;
    if (tex != &texture || !box || !data || pitch != (box->right - box->left) * 4) return;
    ++updates;
    if (!level) {
        transparent_border = !data[3];
        for (UINT y = 0; y < box->bottom - box->top; ++y) {
            for (UINT x = 3; x < pitch; x += 4)
                covered += !!data[y * pitch + x];
        }
    }
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    void *methods[101] = {0};
    methods[1] = (void *)retain;
    methods[2] = (void *)release;
    methods[34] = (void *)update;
    methods[73] = (void *)new_texture;
    methods[75] = (void *)new_view;
    struct obj device = { methods, 1 };
    HMODULE dx = LoadLibraryA("d3dx10_43.dll");
    HMODULE legacy = LoadLibraryA("d3dx10_38.dll");
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    CHECK(dx && legacy && gdi);
    font_fn create = GET(legacy, font_fn, D3DX10CreateFontA);
    sprite_fn sprite_create = GET(dx, sprite_fn, D3DX10CreateSprite);
    indices_fn indices = GET(gdi, indices_fn, GetGlyphIndicesA);
    CHECK(create && sprite_create && indices);
    CHECK(GetProcAddress(legacy, "D3DX10CreateFontIndirectA"));
    CHECK(GetProcAddress(dx, "D3DX10CreateFontIndirectW"));
    CHECK(GetProcAddress(dx, "D3DX10CreateFontW"));
    void *font = (void *)(UINT_PTR)0x1234;
    CHECK(create(NULL, 12, 0, 700, 2, TRUE, 0, 0, 4, 2, "Arial", &font) == BAD_CALL);
    CHECK((UINT_PTR)font == 0x1234);
    CHECK(create(&device, 12, 0, 700, 2, TRUE, 0, 0, 4, 2, "Arial", &font) == S_OK);
    CHECK(font && device.refs == 2);
    BYTE data[58];
    memset(data, 0xc9, sizeof(data));
    CHECK(SLOT(font, 4, out_fn)(font, data + 1) == S_OK && data[0] == 0xc9 && data[57] == 0xc9);
    struct font_desc desc;
    memcpy(&desc, data + 1, sizeof(desc));
    CHECK(desc.height == 12 && desc.weight == 700 && desc.italic && desc.mips == 2);
    CHECK(desc.quality == 4 && desc.family == 2 && !strcmp(desc.face, "Arial"));
    HDC dc = SLOT(font, 8, dc_fn)(font);
    CHECK(dc && SLOT(font, 12, text_fn)(font, NULL, -1) == BAD_CALL);
    CHECK(SLOT(font, 12, text_fn)(font, NULL, 0) == S_OK);
    CHECK(SLOT(font, 12, text_fn)(font, "A", -1) == S_OK);

    WORD id = 0;
    CHECK(indices(dc, "A", 1, &id, 0) == 1);
    RECT rect;
    POINT origin;
    void *srv = NULL;
    CHECK(SLOT(font, 9, glyph_fn)(font, id, &srv, &rect, &origin) == S_OK);
    CHECK(srv == &view && image.format == 28 && image.mips == 2 && image.bind == 8);
    CHECK(image.width == image.height && rect.right - rect.left > 2 && rect.bottom - rect.top > 2);
    CHECK(updates == 2 && covered && transparent_border);
    CHECK(RELEASE(srv) == 1);
    CHECK(SLOT(font, 9, glyph_fn)(font, id, &srv, NULL, NULL) == S_OK && updates == 2);
    rect = (RECT){3, 4, 200, 60};
    struct color white = {{1, 1, 1, 1}};
    INT height = SLOT(font, 14, draw_fn)(font, NULL, "Measured", -1, &rect, DT_CALCRECT, white);
    CHECK(height > 0 && rect.bottom - rect.top == height && rect.right > rect.left);
    CHECK(!RELEASE(font) && texture.refs == 0 && view.refs == 1 && device.refs == 1);

    void *sprite = NULL;
    CHECK(sprite_create(NULL, 0, &sprite) == BAD_CALL);
    CHECK(sprite_create(&device, 0, &sprite) == S_OK && sprite && device.refs == 2);
    float matrix[16];
    CHECK(SLOT(sprite, 10, out_fn)(sprite, matrix) == S_OK);
    for (int i = 0; i < 16; ++i) CHECK(matrix[i] == (float)(!(i % 5)));
    matrix[12] = 8.75f;
    CHECK(SLOT(sprite, 9, out_fn)(sprite, matrix) == S_OK);
    matrix[12] = 0.0f;
    CHECK(SLOT(sprite, 8, out_fn)(sprite, matrix) == S_OK && matrix[12] == 8.75f);
    CHECK(SLOT(sprite, 7, action_fn)(sprite) == E_FAIL);
    CHECK(SLOT(sprite, 3, begin_fn)(sprite, 0) == S_OK);
    CHECK(SLOT(sprite, 3, begin_fn)(sprite, 0) == E_FAIL);
    CHECK(SLOT(sprite, 5, action_fn)(sprite) == S_OK);
    CHECK(SLOT(sprite, 7, action_fn)(sprite) == S_OK);
    CHECK(SLOT(sprite, 3, begin_fn)(sprite, 0x10) == S_OK);
    struct item item = {0};
    item.texture = srv;
    CHECK(SLOT(sprite, 4, buffer_fn)(sprite, &item, 1) == S_OK && view.refs == 2);
    CHECK(!RELEASE(sprite) && view.refs == 1 && device.refs == 1);
    CHECK(!RELEASE(srv));
    puts("PASS d3dx10_font_sprite");
    return 0;
}
