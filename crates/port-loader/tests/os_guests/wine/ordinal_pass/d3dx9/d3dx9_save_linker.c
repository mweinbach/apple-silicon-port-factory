// Check the retired SDK 24-41 fragment linker and save a cropped guest surface.
#undef _WIN32_WINNT
#include "check.h"
#define INVALIDCALL ((HRESULT)0x8876086c)
typedef HRESULT (WINAPI *linker_fn)(void *, UINT, void **);
typedef HRESULT (WINAPI *linker_ex_fn)(void *, UINT, DWORD, void **);
typedef HRESULT (WINAPI *save_w_fn)(LPCWSTR, DWORD, void *, void *, const RECT *);
typedef HRESULT (WINAPI *save_a_fn)(LPCSTR, DWORD, void *, void *, const RECT *);
typedef HRESULT (WINAPI *get_device_fn)(void *, void **);
typedef ULONG (WINAPI *release_fn)(void *);
typedef struct { void **vt; ULONG refs; DWORD pixels[3]; BOOL locked; } fixture;
typedef struct { INT pitch; void *pixels; } mapping;

static ULONG WINAPI retain(fixture *s) { return ++s->refs; }
static ULONG WINAPI drop_ref(fixture *s) { return --s->refs; }
static HRESULT WINAPI describe(fixture *s, DWORD *out) { (void)s;
    const DWORD desc[8] = {21, 1, 0, 2, 0, 0, 2, 1};
    memcpy(out, desc, sizeof(desc));
    return S_OK;
}
static HRESULT WINAPI lock_rect(fixture *s, mapping *map, const RECT *rect, DWORD flags) {
    if(s->locked || flags != 0x10 || rect) return E_FAIL;
    s->locked = TRUE;
    map->pitch = sizeof(s->pixels);
    map->pixels = s->pixels;
    return S_OK;
}
static HRESULT WINAPI unlock_rect(fixture *s) {
    if(!s->locked) return E_FAIL;
    s->locked = FALSE;
    return S_OK;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE first = LoadLibraryA("d3dx9_24.dll"), last = LoadLibraryA("d3dx9_41.dll");
    HMODULE next = LoadLibraryA("d3dx9_42.dll"), current = LoadLibraryA("d3dx9_43.dll");
    CHECK(first && last && next && current);
    linker_fn create = (linker_fn)(void *)GetProcAddress(first, "D3DXCreateFragmentLinker");
    linker_ex_fn ex = (linker_ex_fn)(void *)GetProcAddress(last, "D3DXCreateFragmentLinkerEx");
    CHECK(create && ex && !GetProcAddress(first, "D3DXCreateFragmentLinkerEx"));
    CHECK(!GetProcAddress(next, "D3DXCreateFragmentLinker") && !GetProcAddress(current, "D3DXCreateFragmentLinkerEx"));
    void *table[17] = {[1]=(void *)retain,[2]=(void *)drop_ref,[12]=(void *)describe,
                       [13]=(void *)lock_rect,[14]=(void *)unlock_rect};
    fixture state = {table, 1, {0xffffffff, 0x11447788, 0xcafebabe}, FALSE};
    void *linker = (void *)0x1234, *device = NULL;
    CHECK(create(NULL, 0, &linker) == INVALIDCALL && linker == (void *)0x1234);
    CHECK(ex(&state, 1024, 0, &linker) == S_OK && state.refs == 2);
    void **vt = *(void ***)linker;
    CHECK(((get_device_fn)vt[3])(linker, NULL) == INVALIDCALL);
    CHECK(((get_device_fn)vt[3])(linker, &device) == S_OK && device == &state && state.refs == 3);
    CHECK(drop_ref(device) == 2 && ((release_fn)vt[2])(linker) == 0 && state.refs == 1);

    save_w_fn save = (save_w_fn)(void *)GetProcAddress(first, "D3DXSaveSurfaceToFileW");
    save_a_fn save_a = (save_a_fn)(void *)GetProcAddress(current, "D3DXSaveSurfaceToFileA");
    CHECK(save && save_a && save_a(NULL, 4, &state, NULL, NULL) == INVALIDCALL);
    WCHAR temp[MAX_PATH], file[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(temp, L"d9s", 0, file));
    RECT crop = {1, 0, 2, 1};
    HRESULT hr = save(file, 4, &state, NULL, &crop);
    HRESULT rejected = save(file, 4, NULL, NULL, NULL);
    HANDLE fd = CreateFileW(file, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    DWORD bytes[34], got = 0;
    BOOL read = fd != INVALID_HANDLE_VALUE && ReadFile(fd, bytes, sizeof(bytes), &got, NULL);
    if(fd != INVALID_HANDLE_VALUE) CloseHandle(fd);
    CHECK(DeleteFileW(file));
    CHECK(hr == S_OK && rejected == INVALIDCALL && !state.locked && read && got == 132);
    CHECK(!memcmp(bytes, "DDS ", 4) && bytes[3] == 1 && bytes[4] == 1 && bytes[32] == state.pixels[1]);
    CHECK(state.pixels[2] == 0xcafebabe);
    puts("PASS d3dx9_save_linker");
    return 0;
}
