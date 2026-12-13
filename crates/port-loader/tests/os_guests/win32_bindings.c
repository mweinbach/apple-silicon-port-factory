// Exercise actual Win64 import resolution, the JIT/AOT call bridge, and caller-owned
// storage. In particular these calls cannot be replaced by direct host Rust calls.
#include "check.h"

#define BIND(module, result, symbol, ...) \
    result (WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(module, #symbol); \
    CHECK(symbol != NULL)
#define ORD(module, symbol, number) \
    CHECK((void *)symbol == (void *)GetProcAddress(module, MAKEINTRESOURCEA(number)))

// Win64 only defines the low bits of a narrow argument. Tail-call the real
// export with a deliberately non-canonical first register and the original RDX.
__attribute__((naked)) static HRESULT dirty_first_argument(void *entry, int64_t *out, DWORD bits) {
    __asm__("movq %rcx, %rax\n\t"
            "movl %r8d, %ecx\n\t"
            "jmp *%rax");
}

static int automation(void) {
    HMODULE ole = LoadLibraryW(L"oleaut32.dll");
    CHECK(ole);
    BIND(ole, HRESULT, VarI4FromR8, double, LONG *);
    BIND(ole, HRESULT, VarI8FromI1, signed char, int64_t *);
    BIND(ole, HRESULT, VarI8FromUI2, USHORT, int64_t *);
    BIND(ole, HRESULT, VarR8Round, double, int, double *);
    BIND(ole, HRESULT, VarUI1FromI4, LONG, BYTE *);
    ORD(ole, VarI4FromR8, 61);
    ORD(ole, VarI8FromI1, 342);
    ORD(ole, VarI8FromUI2, 343);
    LONG integer = -1;
    CHECK(VarI4FromR8(2.5, &integer) == S_OK && integer == 2);
    CHECK(VarI4FromR8(-3.5, &integer) == S_OK && integer == -4);
    int64_t large = 0;
    CHECK(dirty_first_argument((void *)VarI8FromI1, &large, 0x123456ff) == S_OK && large == -1);
    CHECK(dirty_first_argument((void *)VarI8FromUI2, &large, 0x1234ffff) == S_OK && large == 65535);
    double rounded = -1;
    CHECK(VarR8Round(13.875, 2, &rounded) == S_OK && rounded == 13.88);
    BYTE byte = 0x5a;
    CHECK(VarUI1FromI4(256, &byte) == DISP_E_OVERFLOW && byte == 0x5a);
    CHECK(FreeLibrary(ole));
    return 0;
}

static int openmp(void) {
    // vcomp90 forwards these to the same implementation as vcomp140. The
    // chunk size is in the fifth Win64 argument slot on the guest stack.
    const WCHAR *dlls[] = {L"vcomp.dll", L"vcomp90.dll", L"vcomp100.dll", L"vcomp110.dll",
                           L"vcomp120.dll", L"vcomp140.dll"};
    for (unsigned i = 0; i < sizeof(dlls) / sizeof(*dlls); ++i) {
        HMODULE vcomp = LoadLibraryW(dlls[i]);
        CHECK(vcomp);
        BIND(vcomp, void, _vcomp_for_dynamic_init_i8, DWORD, uint64_t, uint64_t, int64_t, uint64_t);
        BIND(vcomp, int, _vcomp_for_dynamic_next_i8, uint64_t *, uint64_t *);
        const uint64_t first = 0x100000003ULL, last = first + 24;
        _vcomp_for_dynamic_init_i8(0x62, first, last, 3, 4);
        uint64_t lo = 0, hi = 0;
        CHECK(_vcomp_for_dynamic_next_i8(&lo, &hi) && lo == first && hi == first + 9);
        CHECK(_vcomp_for_dynamic_next_i8(&lo, &hi) && lo == first + 12 && hi == first + 21);
        CHECK(_vcomp_for_dynamic_next_i8(&lo, &hi) && lo == last && hi == last);
        CHECK(!_vcomp_for_dynamic_next_i8(&lo, &hi) && lo == last && hi == last);
        CHECK(FreeLibrary(vcomp));
    }
    return 0;
}

static int bitmap_and_path(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    BIND(nt, void, RtlInitializeBitMap, void *, ULONG *, ULONG);
    BIND(nt, ULONG, RtlFindClearBitsAndSet, const void *, ULONG, ULONG);
    BIND(nt, ULONG, RtlFindSetBitsAndClear, const void *, ULONG, ULONG);
    BIND(nt, ULONG, RtlNumberOfSetBits, const void *);
    ULONG words[] = {0, 0, 0xfffffffcu};
    BYTE map[18];
    memset(map, 0x7e, sizeof(map));
    RtlInitializeBitMap(map + 1, words, 66);
    CHECK(RtlNumberOfSetBits(map + 1) == 0);
    CHECK(RtlFindClearBitsAndSet(map + 1, 35, 31) == 31);
    CHECK(words[0] == 0x80000000u && words[1] == 0xffffffffu && words[2] == 0xffffffffu);
    CHECK(RtlFindSetBitsAndClear(map + 1, 35, 32) == 31);
    CHECK(!words[0] && !words[1] && words[2] == 0xfffffffcu);
    CHECK(map[0] == 0x7e && map[17] == 0x7e);
    HMODULE shell = LoadLibraryW(L"shlwapi.dll");
    CHECK(shell);
    BIND(shell, WCHAR *, PathBuildRootW, WCHAR *, int);
    BIND(shell, int, PathGetDriveNumberW, const WCHAR *);
    BIND(shell, BOOL, PathAddExtensionW, WCHAR *, const WCHAR *);
    BIND(shell, BOOL, PathRenameExtensionW, WCHAR *, const WCHAR *);
    WCHAR path[MAX_PATH] = {0};
    CHECK(PathBuildRootW(path, 4) == path && !wcscmp(path, L"E:\\"));
    CHECK(PathGetDriveNumberW(path) == 4);
    memcpy(path + 3, L"save", sizeof(L"save"));
    CHECK(PathAddExtensionW(path, L".tmp") && !PathAddExtensionW(path, L".raw"));
    CHECK(PathRenameExtensionW(path, L".dat") && !wcscmp(path, L"E:\\save.dat"));
    CHECK(FreeLibrary(shell));
    return 0;
}

static int graphics(void) {
    HMODULE gdi = LoadLibraryW(L"gdiplus.dll");
    CHECK(gdi);
    BIND(gdi, int, GdiplusStartup, ULONG_PTR *, const void *, void *);
    BIND(gdi, void, GdiplusShutdown, ULONG_PTR);
    BIND(gdi, int, GdipCreatePen1, UINT, float, UINT, void **);
    BIND(gdi, int, GdipSetPenUnit, void *, UINT);
    BIND(gdi, int, GdipGetPenUnit, void *, UINT *);
    BIND(gdi, int, GdipGetPenWidth, void *, float *);
    BIND(gdi, int, GdipDeletePen, void *);
    BIND(gdi, int, GdipCreateAdjustableArrowCap, float, float, BOOL, void **);
    BIND(gdi, int, GdipSetCustomLineCapStrokeCaps, void *, UINT, UINT);
    BIND(gdi, int, GdipGetCustomLineCapStrokeCaps, void *, UINT *, UINT *);
    BIND(gdi, int, GdipDeleteCustomLineCap, void *);
    BIND(gdi, int, GdipCreateBitmapFromScan0, int, int, int, int, BYTE *, void **);
    BIND(gdi, int, GdipGetEncoderParameterListSize, void *, const GUID *, UINT *);
    BIND(gdi, int, GdipGetEncoderParameterList, void *, const GUID *, UINT, void *);
    BIND(gdi, int, GdipDisposeImage, void *);
    ORD(gdi, GdipGetCustomLineCapStrokeCaps, 241);
    ORD(gdi, GdipGetEncoderParameterList, 249);
    ORD(gdi, GdipSetPenUnit, 560);
    struct { UINT version; void *debug; BOOL suppress_thread, suppress_codecs; } input = {1, NULL, 0, 0};
    ULONG_PTR token;
    CHECK(!GdiplusStartup(&token, &input, NULL));
    void *pen = NULL, *arrow = NULL, *image = NULL;
    UINT first = 0, second = 0;
    float width = 0;
    CHECK(!GdipCreatePen1(0xff00ff00u, 3.25f, 2, &pen));
    CHECK(!GdipSetPenUnit(pen, 3) && GdipSetPenUnit(pen, 1) == 2);
    CHECK(!GdipGetPenUnit(pen, &first) && first == 3);
    CHECK(!GdipGetPenWidth(pen, &width) && width == 3.25f);
    CHECK(!GdipDeletePen(pen));
    CHECK(!GdipCreateAdjustableArrowCap(6, 4, TRUE, &arrow));
    CHECK(!GdipSetCustomLineCapStrokeCaps(arrow, 1, 2));
    CHECK(!GdipGetCustomLineCapStrokeCaps(arrow, &first, &second) && first == 1 && second == 2);
    CHECK(!GdipDeleteCustomLineCap(arrow));

    const GUID jpeg = {0x557cf401, 0x1a04, 0x11d3, {0x9a, 0x73, 0, 0, 0xf8, 0x1e, 0xf3, 0x2e}};
    const GUID quality = {0x1d5be4b5, 0xfa4a, 0x452d, {0x9c, 0xdd, 0x5d, 0xb3, 0x51, 0x05, 0xe7, 0xeb}};
    CHECK(!GdipCreateBitmapFromScan0(2, 2, 0, 0x26200a, NULL, &image));
    UINT size = 0;
    CHECK(!GdipGetEncoderParameterListSize(image, &jpeg, &size));
    struct { UINT count; GUID id; UINT values, type; UINT *range; } params;
    CHECK(size >= 48 && size < 4096);
    BYTE *storage = malloc(size + 2);
    CHECK(storage);
    memset(storage, 0x7b, size + 2);
    CHECK(GdipGetEncoderParameterList(image, &jpeg, size - 1, storage + 1) == 5);
    CHECK(storage[1] == 0x7b);
    CHECK(!GdipGetEncoderParameterList(image, &jpeg, size, storage + 1));
    // On Win64 the first record starts 8 bytes into EncoderParameters.
    memcpy(&params.count, storage + 1, 4);
    memcpy(&params.id, storage + 9, sizeof(GUID));
    memcpy(&params.values, storage + 25, 4);
    memcpy(&params.type, storage + 29, 4);
    memcpy(&params.range, storage + 33, sizeof(params.range));
    CHECK(params.count == 1 && !memcmp(&params.id, &quality, 16));
    CHECK(params.values == 1 && params.type == 6);
    CHECK((uintptr_t)params.range - (uintptr_t)(storage + 1) <= size - 8);
    UINT range[2];
    memcpy(range, params.range, sizeof(range));
    CHECK(range[0] == 0 && range[1] == 100);
    CHECK(storage[0] == 0x7b && storage[size + 1] == 0x7b);
    free(storage);
    CHECK(!GdipDisposeImage(image));
    GdiplusShutdown(token);
    CHECK(FreeLibrary(gdi));
    return 0;
}

typedef void (WINAPI *error_handler)(const WCHAR *, const WCHAR *, const WCHAR *, UINT, uintptr_t);
static volatile unsigned local_calls, global_calls, wrong_arguments;

static void WINAPI local_error(const WCHAR *expr, const WCHAR *fn, const WCHAR *file,
                               UINT line, uintptr_t reserved) {
    local_calls++;
    if (!expr || !fn || !file || wcscmp(expr, L"expr") || wcscmp(fn, L"fn") ||
        wcscmp(file, L"file") || line != 37 || reserved != 0x123456789abcdef0ULL)
        wrong_arguments++;
}

static void WINAPI global_error(const WCHAR *expr, const WCHAR *fn, const WCHAR *file,
                                UINT line, uintptr_t reserved) {
    global_calls++;
    if (expr || fn || file || line || reserved) wrong_arguments++;
}

static int invalid_parameter_callbacks(void) {
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(crt);
    BIND(crt, error_handler, _set_invalid_parameter_handler, error_handler);
    BIND(crt, error_handler, _set_thread_local_invalid_parameter_handler, error_handler);
    BIND(crt, void, _invalid_parameter, const WCHAR *, const WCHAR *, const WCHAR *, UINT, uintptr_t);
    BIND(crt, int, memcpy_s, void *, size_t, const void *, size_t);
    BIND(crt, int, mbstowcs_s, size_t *, WCHAR *, size_t, const char *, size_t);
    BIND(crt, int *, _errno, void);
    error_handler old_global = _set_invalid_parameter_handler(global_error);
    error_handler old_local = _set_thread_local_invalid_parameter_handler(local_error);
    _invalid_parameter(L"expr", L"fn", L"file", 37, 0x123456789abcdef0ULL);
    CHECK(local_calls == 1 && !global_calls && !wrong_arguments);
    CHECK(_set_thread_local_invalid_parameter_handler(NULL) == local_error);
    BYTE buf[4] = {1, 2, 3, 4};
    CHECK(memcpy_s(buf, sizeof(buf), NULL, 1) == 22 && *_errno() == 22);
    CHECK(!buf[0] && !buf[1] && !buf[2] && !buf[3]);
    CHECK(local_calls == 1 && global_calls == 1 && !wrong_arguments);
    // A bad five-argument conversion re-enters guest code, then a valid
    // conversion must still see the correct stack argument and destination.
    size_t converted = 99;
    WCHAR text[4] = {0x5555, 0x5555, 0x5555, 0x5555};
    CHECK(mbstowcs_s(&converted, text, 0, "ab", 2) == 22 && *_errno() == 22);
    // UCRT validates the destination and size pair before initializing either output.
    CHECK(converted == 99 && text[0] == 0x5555);
    CHECK(mbstowcs_s(&converted, text, 4, "abc", 2) == 0 && converted == 3);
    CHECK(text[0] == L'a' && text[1] == L'b' && !text[2] && text[3] == 0x5555);
    CHECK(local_calls == 1 && global_calls == 2 && !wrong_arguments);
    CHECK(_set_invalid_parameter_handler(old_global) == global_error);
    CHECK(_set_thread_local_invalid_parameter_handler(old_local) == NULL);
    CHECK(FreeLibrary(crt));
    return 0;
}

static int shell_stream(void) {
    HMODULE core = LoadLibraryW(L"shcore.dll");
    HMODULE shell = LoadLibraryW(L"shlwapi.dll");
    CHECK(core && shell);
    BIND(core, void *, SHCreateMemStream, const BYTE *, UINT);
    BIND(core, HRESULT, IStream_Read, void *, void *, ULONG);
    BIND(shell, HRESULT, IStream_Write, void *, const void *, ULONG);
    BIND(shell, HRESULT, IStream_Size, void *, uint64_t *);
    BIND(shell, HRESULT, IStream_Reset, void *);
    BIND(core, void, IUnknown_AtomicRelease, void **);
    ORD(shell, IStream_Write, 212);
    ORD(shell, IStream_Reset, 213);
    ORD(shell, IStream_Size, 214);
    void *stream = SHCreateMemStream(NULL, 0);
    CHECK(stream);
    BYTE sent[] = {0x55, 0x80, 0, 0xff}, received[5] = {0};
    CHECK(IStream_Write(stream, sent, sizeof(sent)) == S_OK);
    uint64_t length = 0;
    CHECK(IStream_Size(stream, &length) == S_OK && length == sizeof(sent));
    CHECK(IStream_Reset(stream) == S_OK);
    CHECK(IStream_Read(stream, received, sizeof(received)) == E_FAIL);
    CHECK(!memcmp(sent, received, sizeof(sent)) && !received[4]);
    CHECK(IStream_Reset(stream) == S_OK);
    CHECK(IStream_Read(stream, received, sizeof(sent)) == S_OK);
    IUnknown_AtomicRelease(&stream);
    CHECK(!stream);
    CHECK(FreeLibrary(shell) && FreeLibrary(core));
    return 0;
}

// The last two subauthorities and the result pointer occupy three separate
// eight-byte Win64 stack slots, even though the subauthorities are DWORDs.
static int sid_stack_slots(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(adv && nt);
    BIND(nt, LONG, RtlAllocateAndInitializeSid, const BYTE *, BYTE, DWORD, DWORD, DWORD,
         DWORD, DWORD, DWORD, DWORD, DWORD, void **);
    BIND(adv, BOOL, AllocateAndInitializeSid, const BYTE *, BYTE, DWORD, DWORD, DWORD,
         DWORD, DWORD, DWORD, DWORD, DWORD, void **);
    BIND(nt, ULONG, RtlFreeSid, void *);
    BIND(adv, void *, FreeSid, void *);
    BIND(adv, BOOL, IsValidSid, const void *);
    BIND(adv, DWORD, GetLengthSid, const void *);
    const BYTE authority[] = {0, 0, 0, 0, 0, 5};
    const DWORD parts[] = {21, 222, 333, 444, 555, 666, 0x89abcdefu, 0xfedcba98u};
    for (unsigned via_nt = 0; via_nt < 2; via_nt++) {
        BYTE result[sizeof(void *) + 2];
        memset(result, 0x78, sizeof(result));
        void **out = (void **)(result + 1);
        if (via_nt) {
            CHECK(RtlAllocateAndInitializeSid(authority, 8, 21, 222, 333, 444, 555, 666,
                                              parts[6], parts[7], out) == 0);
        } else {
            CHECK(AllocateAndInitializeSid(authority, 8, 21, 222, 333, 444, 555, 666,
                                            parts[6], parts[7], out));
        }
        BYTE *sid;
        memcpy(&sid, result + 1, sizeof(sid));
        CHECK(result[0] == 0x78 && result[sizeof(result)-1] == 0x78);
        CHECK(sid && IsValidSid(sid) && GetLengthSid(sid) == 40);
        CHECK(sid[0] == 1 && sid[1] == 8 && !memcmp(sid + 2, authority, 6));
        CHECK(!memcmp(sid + 8, parts, sizeof(parts)));
        if (via_nt) CHECK(RtlFreeSid(sid) == 0);
        else CHECK(FreeSid(sid) == NULL);
    }
    CHECK(FreeLibrary(adv));
    return 0;
}

static int socket_security(void) {
    // An unconnected UDP socket suffices. No external traffic or credentials.
    HMODULE fw = LoadLibraryW(L"fwpuclnt.dll");
    HMODULE ws = LoadLibraryW(L"ws2_32.dll");
    CHECK(fw && ws);
    BIND(ws, int, WSAStartup, WORD, void *);
    BIND(ws, int, WSACleanup, void);
    BIND(ws, int, WSAGetLastError, void);
    BIND(ws, uintptr_t, socket, int, int, int);
    BIND(ws, int, closesocket, uintptr_t);
    BIND(fw, int, WSASetSocketSecurity, uintptr_t, const void *, ULONG, void *, void *);
    BYTE wsa[512] = {0};
    CHECK(WSAStartup(0x0202, wsa) == 0);
    const uintptr_t s = socket(2, 2, 17); // AF_INET, SOCK_DGRAM, IPPROTO_UDP
    CHECK(s != UINTPTR_MAX);
    DWORD settings[] = {0, 1}; // SOCKET_SECURITY_PROTOCOL_DEFAULT, GUARANTEE_ENCRYPTION
    CHECK(WSASetSocketSecurity(s, settings, 7, NULL, NULL) == -1);
    CHECK(WSAGetLastError() == 10040); // WSAEMSGSIZE
    CHECK(WSASetSocketSecurity(s, settings, sizeof(settings), NULL, NULL) == -1);
    CHECK(WSAGetLastError() == 10045); // WSAEOPNOTSUPP, no IPsec provider
    CHECK(closesocket(s) == 0);
    CHECK(WSASetSocketSecurity(s, settings, sizeof(settings), NULL, NULL) == -1);
    CHECK(WSAGetLastError() == 10038); // WSAENOTSOCK
    CHECK(WSACleanup() == 0);
    CHECK(FreeLibrary(ws) && FreeLibrary(fw));
    return 0;
}

static int versioned_input(void) {
    HMODULE old = LoadLibraryW(L"xinput1_3.dll");
    HMODULE current = LoadLibraryW(L"xinput1_4.dll");
    HMODULE compact = LoadLibraryW(L"xinput9_1_0.dll");
    CHECK(old && current && compact && old != current && current != compact);
    CHECK(GetProcAddress(old, "XInputGetDSoundAudioDeviceGuids"));
    CHECK(!GetProcAddress(current, "XInputGetDSoundAudioDeviceGuids"));
    CHECK(GetProcAddress(current, "XInputGetAudioDeviceIds"));
    CHECK(!GetProcAddress(old, "XInputGetAudioDeviceIds"));
    CHECK(!GetProcAddress(compact, "XInputGetKeystroke"));
    BIND(current, DWORD, XInputGetState, DWORD, void *);
    ORD(current, XInputGetState, 2);
    BYTE state[16] = {0};
    CHECK(XInputGetState(4, state) == 160); // invalid controller slot
    CHECK(FreeLibrary(compact) && FreeLibrary(current) && FreeLibrary(old));
    return 0;
}

int main(void) {
    CHECK(automation() == 0);
    CHECK(openmp() == 0);
    CHECK(bitmap_and_path() == 0);
    CHECK(graphics() == 0);
    CHECK(invalid_parameter_callbacks() == 0);
    CHECK(shell_stream() == 0);
    CHECK(sid_stack_slots() == 0);
    CHECK(socket_security() == 0);
    CHECK(versioned_input() == 0);
    puts("PASS win32_bindings");
    return 0;
}
