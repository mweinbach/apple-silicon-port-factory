// Verified SHCORE and SHLWAPI ordinal-only helpers: flag translation, long
// stream strings, PE resource streams, CLSID registry key, COM back-reference
// release, code-page string allocation, shared-memory size, and timer queues.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

#define CORE_SLOT(n, type) ((type)(void *)GetProcAddress(core, MAKEINTRESOURCEA(n)))
#define LW_SLOT(n, type) ((type)(void *)GetProcAddress(light, MAKEINTRESOURCEA(n)))

typedef struct com_obj {
    void **vt;
} com_obj;

typedef HRESULT (WINAPI *mode_flags_fn)(DWORD, BOOL, DWORD *, DWORD *, DWORD *);
typedef HRESULT (WINAPI *stream_read_str_long_fn)(void *, LPWSTR *);
typedef HRESULT (WINAPI *stream_write_str_long_fn)(void *, LPCWSTR);
typedef HRESULT (WINAPI *stream_mod_res_fn)(HMODULE, LPCWSTR, LPCWSTR, void **);
typedef HRESULT (WINAPI *stream_dll_res_fn)(LPCWSTR, LPCWSTR, LPCWSTR, void **);
typedef HRESULT (WINAPI *reg_clsid_key_fn)(const GUID *, LPCWSTR, BOOL, BOOL, HKEY *);
typedef HRESULT (WINAPI *remove_back_refs_fn)(void *);
typedef HRESULT (WINAPI *u2a_alloc_fn)(UINT, LPCWSTR, LPSTR *);
typedef HRESULT (WINAPI *a2u_alloc_fn)(UINT, LPCSTR, LPWSTR *);
typedef HANDLE (WINAPI *alloc_shared_fn)(LPCVOID, DWORD, DWORD);
typedef LPVOID (WINAPI *lock_shared_fn)(HANDLE, DWORD);
typedef LPVOID (WINAPI *lock_shared_ex_fn)(HANDLE, DWORD, BOOL);
typedef DWORD (WINAPI *get_size_shared_fn)(LPVOID);
typedef BOOL (WINAPI *unlock_shared_fn)(LPVOID);
typedef BOOL (WINAPI *free_shared_fn)(HANDLE, DWORD);
typedef HANDLE (WINAPI *create_tq_fn)(void);
typedef BOOL (WINAPI *delete_tq_fn)(HANDLE);
typedef BOOL (WINAPI *change_tqt_fn)(HANDLE, HANDLE, ULONG, ULONG);

typedef void *(WINAPI *create_mem_stream_fn)(const BYTE *, UINT);
typedef HRESULT (WINAPI *istream_read_fn)(void *, void *, ULONG);
typedef HRESULT (WINAPI *istream_reset_fn)(void *);
typedef HRESULT (WINAPI *istream_size_fn)(void *, ULARGE_INTEGER *);
typedef ULONG (WINAPI *release_fn)(void *);
typedef void (WINAPI *task_free_fn)(void *);
typedef LSTATUS (WINAPI *reg_close_fn)(HKEY);
typedef LSTATUS (WINAPI *reg_delete_key_w_fn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *reg_set_val_w_fn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *reg_query_val_w_fn)(HKEY, LPCWSTR, DWORD *, DWORD *, BYTE *, DWORD *);

static const GUID iid_iunknown = {
    0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}
};
static const GUID iid_back_refs = {
    0x321a6a6a, 0xd61f, 0x4bf3, {0x97, 0xae, 0x14, 0xbe, 0x29, 0x86, 0xbb, 0x36}
};
static const GUID test_clsid = {
    0x9b6d3c11, 0x4e7a, 0x4c29, {0x81, 0x34, 0x6f, 0x2a, 0x5d, 0x0e, 0x71, 0x42}
};

typedef struct guest_backref {
    void **vt;
    LONG refs;
    LONG calls;
    BOOL support_iface;
    HRESULT hr_out;
} guest_backref;

static HRESULT WINAPI br_qi(guest_backref *self, const GUID *riid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (!memcmp(riid, &iid_iunknown, sizeof(GUID)) ||
        (self->support_iface && !memcmp(riid, &iid_back_refs, sizeof(GUID)))) {
        self->refs++;
        *out = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI br_addref(guest_backref *self) {
    return (ULONG)(++self->refs);
}

static ULONG WINAPI br_release(guest_backref *self) {
    return (ULONG)(--self->refs);
}

static HRESULT WINAPI br_remove(guest_backref *self) {
    self->calls++;
    return self->hr_out;
}

static void *br_vtable[4] = {
    (void *)br_qi,
    (void *)br_addref,
    (void *)br_release,
    (void *)br_remove,
};

static VOID CALLBACK timer_signal_cb(PVOID ctx, BOOLEAN fired) {
    if (fired && ctx) {
        SetEvent((HANDLE)ctx);
    }
}

static int write_resource_dll(WCHAR *path, const BYTE *payload, DWORD payload_len) {
    static ULONGLONG words[0x2000 / 8];
    memset(words, 0, sizeof(words));
    BYTE *img = (BYTE *)words;
    IMAGE_DOS_HEADER *dos = (IMAGE_DOS_HEADER *)img;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 0x80;

    IMAGE_NT_HEADERS64 *nt = (IMAGE_NT_HEADERS64 *)(img + dos->e_lfanew);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);
    nt->FileHeader.Characteristics =
        IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_LARGE_ADDRESS_AWARE;
    nt->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt->OptionalHeader.SizeOfInitializedData = 0x1000;
    nt->OptionalHeader.ImageBase = 0x180000000ULL;
    nt->OptionalHeader.MajorOperatingSystemVersion = 6;
    nt->OptionalHeader.MajorSubsystemVersion = 6;
    nt->OptionalHeader.Subsystem = IMAGE_SUBSYSTEM_WINDOWS_GUI;
    nt->OptionalHeader.SectionAlignment = 0x1000;
    nt->OptionalHeader.FileAlignment = 0x200;
    nt->OptionalHeader.SizeOfImage = sizeof(words);
    nt->OptionalHeader.SizeOfHeaders = 0x200;
    nt->OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_RESOURCE].VirtualAddress = 0x1000;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_RESOURCE].Size = 0x1000;

    IMAGE_SECTION_HEADER *rsrc = IMAGE_FIRST_SECTION(nt);
    memcpy(rsrc->Name, ".rsrc", 5);
    rsrc->Misc.VirtualSize = rsrc->SizeOfRawData = 0x1000;
    rsrc->VirtualAddress = 0x1000;
    rsrc->PointerToRawData = 0x1000;
    rsrc->Characteristics = IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ;

    IMAGE_RESOURCE_DIRECTORY *root = (void *)(img + 0x1000);
    root->NumberOfIdEntries = 1;
    IMAGE_RESOURCE_DIRECTORY_ENTRY *e_type = (void *)(root + 1);
    e_type->Id = 10; // RT_RCDATA
    e_type->OffsetToData = 0x80000000u | 0x20u;

    IMAGE_RESOURCE_DIRECTORY *names = (void *)(img + 0x1020);
    names->NumberOfIdEntries = 1;
    IMAGE_RESOURCE_DIRECTORY_ENTRY *e_name = (void *)(names + 1);
    e_name->Id = 77;
    e_name->OffsetToData = 0x80000000u | 0x40u;

    IMAGE_RESOURCE_DIRECTORY *langs = (void *)(img + 0x1040);
    langs->NumberOfIdEntries = 1;
    IMAGE_RESOURCE_DIRECTORY_ENTRY *e_lang = (void *)(langs + 1);
    e_lang->Id = 0x0409;
    e_lang->OffsetToData = 0x60u;

    IMAGE_RESOURCE_DATA_ENTRY *data = (void *)(img + 0x1060);
    data->OffsetToData = 0x1100;
    data->Size = payload_len;
    memcpy(img + 0x1100, payload, payload_len);

    WCHAR temp[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n && n < MAX_PATH - 16);
    CHECK(GetTempFileNameW(temp, L"shr", 0, path));
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(f, img, sizeof(words), &written, NULL) && written == sizeof(words));
    CHECK(CloseHandle(f));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE core = LoadLibraryW(L"shcore.dll");
    HMODULE light = LoadLibraryW(L"shlwapi.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(core && light && ole && adv && is_port_builtin(core) && is_port_builtin(light));

    // Resolve all 14 verified ordinal-only exports and verify anonymous visibility.
    mode_flags_fn mode_core = CORE_SLOT(104, mode_flags_fn);
    stream_read_str_long_fn read_long = CORE_SLOT(107, stream_read_str_long_fn);
    stream_write_str_long_fn write_long = CORE_SLOT(108, stream_write_str_long_fn);
    stream_mod_res_fn mod_res = CORE_SLOT(109, stream_mod_res_fn);
    stream_dll_res_fn dll_res = CORE_SLOT(110, stream_dll_res_fn);
    reg_clsid_key_fn clsid_key = CORE_SLOT(120, reg_clsid_key_fn);
    remove_back_refs_fn remove_br = CORE_SLOT(141, remove_back_refs_fn);
    u2a_alloc_fn u2a_alloc = CORE_SLOT(152, u2a_alloc_fn);
    a2u_alloc_fn a2u_alloc = CORE_SLOT(153, a2u_alloc_fn);
    alloc_shared_fn alloc_shared = CORE_SLOT(182, alloc_shared_fn);
    lock_shared_ex_fn lock_shared_ex = CORE_SLOT(183, lock_shared_ex_fn);
    lock_shared_fn lock_shared = CORE_SLOT(184, lock_shared_fn);
    get_size_shared_fn size_shared = CORE_SLOT(185, get_size_shared_fn);
    unlock_shared_fn unlock_shared = CORE_SLOT(186, unlock_shared_fn);
    free_shared_fn free_shared = CORE_SLOT(187, free_shared_fn);

    create_tq_fn create_tq = LW_SLOT(261, create_tq_fn);
    delete_tq_fn delete_tq = LW_SLOT(262, delete_tq_fn);
    change_tqt_fn change_tqt = LW_SLOT(264, change_tqt_fn);
    mode_flags_fn mode_lw = LW_SLOT(486, mode_flags_fn);

    create_mem_stream_fn create_mem = (create_mem_stream_fn)(void *)GetProcAddress(core, "SHCreateMemStream");
    istream_read_fn s_read = (istream_read_fn)(void *)GetProcAddress(core, "IStream_Read");
    istream_reset_fn s_reset = (istream_reset_fn)(void *)GetProcAddress(core, "IStream_Reset");
    istream_size_fn s_size = (istream_size_fn)(void *)GetProcAddress(core, "IStream_Size");
    task_free_fn task_free = (task_free_fn)(void *)GetProcAddress(ole, "CoTaskMemFree");
    reg_close_fn reg_close = (reg_close_fn)(void *)GetProcAddress(adv, "RegCloseKey");
    reg_delete_key_w_fn reg_del = (reg_delete_key_w_fn)(void *)GetProcAddress(adv, "RegDeleteKeyW");
    reg_set_val_w_fn reg_set = (reg_set_val_w_fn)(void *)GetProcAddress(adv, "RegSetValueExW");
    reg_query_val_w_fn reg_query = (reg_query_val_w_fn)(void *)GetProcAddress(adv, "RegQueryValueExW");

    CHECK(mode_core && read_long && write_long && mod_res && dll_res && clsid_key);
    CHECK(remove_br && u2a_alloc && a2u_alloc && alloc_shared && lock_shared_ex && lock_shared);
    CHECK(size_shared && unlock_shared && free_shared && create_tq && delete_tq && change_tqt && mode_lw);
    CHECK(create_mem && s_read && s_reset && s_size && task_free && reg_close && reg_del && reg_set && reg_query);

    // Anonymous ordinal-only visibility checks.
    static const char *const hidden_core[] = {
        "ModeToCreateFileFlags", "#104",
        "IStream_ReadStrLong", "#107",
        "IStream_WriteStrLong", "#108",
        "SHCreateStreamOnModuleResourceW", "#109",
        "SHCreateStreamOnDllResourceW", "#110",
        "SHRegGetCLSIDKey", "#120",
        "IUnknown_RemoveBackReferences", "#141",
        "SHUnicodeToAnsiCPAlloc", "#152",
        "SHAnsiToUnicodeCPAlloc", "#153",
        "SHGetSizeShared", "#185",
    };
    for (size_t i = 0; i < sizeof(hidden_core) / sizeof(hidden_core[0]); ++i) {
        CHECK(!GetProcAddress(core, hidden_core[i]));
    }
    static const char *const hidden_lw[] = {
        "SHCreateTimerQueue", "#261",
        "SHDeleteTimerQueue", "#262",
        "SHChangeTimerQueueTimer", "#264",
        "ModeToCreateFileFlags", "#486",
    };
    for (size_t i = 0; i < sizeof(hidden_lw) / sizeof(hidden_lw[0]); ++i) {
        CHECK(!GetProcAddress(light, hidden_lw[i]));
    }

    // 1. ModeToCreateFileFlags (shcore #104 & shlwapi #486) with unaligned outputs.
    BYTE fbuf[18];
    memset(fbuf, 0x5a, sizeof(fbuf));
    DWORD *p_acc = (DWORD *)(fbuf + 1);
    DWORD *p_shr = (DWORD *)(fbuf + 7);
    DWORD *p_dsp = (DWORD *)(fbuf + 13);
    DWORD acc = 0, shr = 0, dsp = 0;
    CHECK(mode_core(0x00000020u, FALSE, p_acc, p_shr, p_dsp) == S_OK); // STGM_READ | STGM_SHARE_DENY_WRITE
    memcpy(&acc, p_acc, 4); memcpy(&shr, p_shr, 4); memcpy(&dsp, p_dsp, 4);
    CHECK(acc == GENERIC_READ && shr == FILE_SHARE_READ && dsp == OPEN_EXISTING);
    CHECK(fbuf[0] == 0x5a && fbuf[5] == 0x5a && fbuf[6] == 0x5a && fbuf[17] == 0x5a);
    CHECK(mode_lw(0x00001012u, FALSE, p_acc, p_shr, p_dsp) == S_OK); // STGM_READWRITE | STGM_SHARE_EXCLUSIVE | STGM_CREATE
    memcpy(&acc, p_acc, 4); memcpy(&shr, p_shr, 4); memcpy(&dsp, p_dsp, 4);
    CHECK(acc == (GENERIC_READ | GENERIC_WRITE) && shr == 0 && dsp == CREATE_ALWAYS);
    CHECK(mode_core(0x00000001u, TRUE, p_acc, p_shr, p_dsp) == S_OK); // STGM_WRITE, bCreate=TRUE
    memcpy(&acc, p_acc, 4); memcpy(&shr, p_shr, 4); memcpy(&dsp, p_dsp, 4);
    CHECK(acc == (GENERIC_READ | GENERIC_WRITE) && shr == (FILE_SHARE_READ | FILE_SHARE_WRITE) && dsp == CREATE_NEW);
    CHECK(mode_core(0x00000003u, FALSE, p_acc, p_shr, p_dsp) == E_INVALIDARG);
    CHECK(mode_lw(0x00000050u, FALSE, p_acc, p_shr, p_dsp) == E_INVALIDARG);
    CHECK(mode_core(0x00000100u, FALSE, p_acc, p_shr, p_dsp) == E_INVALIDARG);
    CHECK(mode_lw(0x00002000u, FALSE, p_acc, p_shr, p_dsp) == E_INVALIDARG);
    CHECK(mode_core(0x00010000u, FALSE, p_acc, p_shr, p_dsp) == E_INVALIDARG); // STGM_TRANSACTED
    CHECK(mode_lw(0x00020000u, FALSE, p_acc, p_shr, p_dsp) == E_INVALIDARG); // STGM_CONVERT
    CHECK(mode_core(0x00040000u, FALSE, p_acc, p_shr, p_dsp) == E_INVALIDARG); // STGM_PRIORITY
    CHECK(mode_lw(0x04000000u, FALSE, p_acc, p_shr, p_dsp) == E_INVALIDARG); // STGM_DELETEONRELEASE
    CHECK(mode_core(0x80000000u, FALSE, p_acc, p_shr, p_dsp) == E_INVALIDARG);
    memcpy(&acc, p_acc, 4); memcpy(&shr, p_shr, 4); memcpy(&dsp, p_dsp, 4);
    CHECK(acc == (GENERIC_READ | GENERIC_WRITE) && shr == (FILE_SHARE_READ | FILE_SHARE_WRITE) && dsp == CREATE_NEW);
    CHECK(mode_core(0u, FALSE, NULL, p_shr, p_dsp) == E_POINTER);

    // 2. IStream_WriteStrLong (#108) & IStream_ReadStrLong (#107).
    com_obj *stream = (com_obj *)create_mem(NULL, 0);
    CHECK(stream);
    BYTE unaligned_w[16] = {0xcc, 'O', 0, 'K', 0, '!', 0, 0, 0};
    CHECK(write_long(stream, (LPCWSTR)(unaligned_w + 1)) == S_OK);
    CHECK(write_long(stream, NULL) == S_OK);
    CHECK(s_reset(stream) == S_OK);
    BYTE wire[14] = {0};
    CHECK(s_read(stream, wire, 14) == S_OK);
    static const BYTE expected_wire[14] = {3, 0, 0, 0, 'O', 0, 'K', 0, '!', 0, 0, 0, 0, 0};
    CHECK(!memcmp(wire, expected_wire, 14));
    CHECK(s_reset(stream) == S_OK);

    BYTE out_slot[sizeof(LPWSTR) + 2];
    memset(out_slot, 0xdd, sizeof(out_slot));
    LPWSTR *u_out = (LPWSTR *)(out_slot + 1);
    CHECK(read_long(stream, u_out) == S_OK);
    LPWSTR s1 = NULL;
    memcpy(&s1, u_out, sizeof(s1));
    CHECK(s1 && !wcscmp(s1, L"OK!") && out_slot[0] == 0xdd && out_slot[sizeof(LPWSTR) + 1] == 0xdd);
    task_free(s1);
    CHECK(read_long(stream, u_out) == S_OK);
    memcpy(&s1, u_out, sizeof(s1));
    CHECK(s1 && s1[0] == 0);
    task_free(s1);
    CHECK(FAILED(read_long(stream, u_out)));
    memcpy(&s1, u_out, sizeof(s1));
    CHECK(!s1);
    CHECK(read_long(stream, NULL) == E_POINTER);
    CHECK(((release_fn)stream->vt[2])(stream) == 0);

    // Verify >65535 WCHAR long string roundtrip.
    const DWORD long_n = 66000;
    WCHAR *big_in = (WCHAR *)malloc((long_n + 1) * sizeof(WCHAR));
    CHECK(big_in);
    for (DWORD i = 0; i < long_n; ++i) big_in[i] = (WCHAR)(L'A' + (i % 26));
    big_in[long_n] = 0;
    com_obj *lstream = (com_obj *)create_mem(NULL, 0);
    CHECK(lstream && write_long(lstream, big_in) == S_OK && s_reset(lstream) == S_OK);
    LPWSTR big_out = NULL;
    CHECK(read_long(lstream, &big_out) == S_OK && big_out);
    CHECK(!wmemcmp(big_out, big_in, long_n + 1));
    task_free(big_out);
    free(big_in);
    CHECK(((release_fn)lstream->vt[2])(lstream) == 0);

    // 3. SHCreateStreamOnModuleResourceW (#109) & SHCreateStreamOnDllResourceW (#110).
    static const BYTE res_payload[] = "GUEST-RSRC-STREAM-109-110";
    WCHAR dll_path[MAX_PATH] = {0};
    CHECK(write_resource_dll(dll_path, res_payload, sizeof(res_payload) - 1) == 0);

    HMODULE data_mod = LoadLibraryExW(dll_path, NULL, LOAD_LIBRARY_AS_DATAFILE);
    CHECK(data_mod);
    BYTE s_slot[sizeof(void *) + 2];
    memset(s_slot, 0xee, sizeof(s_slot));
    void **u_stream = (void **)(s_slot + 1);
    CHECK(mod_res(data_mod, MAKEINTRESOURCEW(77), MAKEINTRESOURCEW(10), u_stream) == S_OK);
    CHECK(s_slot[0] == 0xee && s_slot[sizeof(void *) + 1] == 0xee);
    com_obj *rs1 = NULL;
    memcpy(&rs1, u_stream, sizeof(rs1));
    CHECK(rs1 && FreeLibrary(data_mod));
    ULARGE_INTEGER rsize = {0};
    BYTE rbuf[64] = {0};
    CHECK(s_size(rs1, &rsize) == S_OK && rsize.QuadPart == sizeof(res_payload) - 1);
    CHECK(s_read(rs1, rbuf, sizeof(res_payload) - 1) == S_OK);
    CHECK(!memcmp(rbuf, res_payload, sizeof(res_payload) - 1));
    CHECK(((release_fn)rs1->vt[2])(rs1) == 0);

    com_obj *rs2 = NULL;
    CHECK(dll_res(dll_path, MAKEINTRESOURCEW(77), MAKEINTRESOURCEW(10), (void **)&rs2) == S_OK && rs2);
    CHECK(DeleteFileW(dll_path));
    memset(rbuf, 0, sizeof(rbuf));
    CHECK(s_read(rs2, rbuf, sizeof(res_payload) - 1) == S_OK);
    CHECK(!memcmp(rbuf, res_payload, sizeof(res_payload) - 1));
    CHECK(((release_fn)rs2->vt[2])(rs2) == 0);
    CHECK(mod_res(NULL, MAKEINTRESOURCEW(77), MAKEINTRESOURCEW(10), NULL) == E_POINTER);
    CHECK(dll_res(L"missing_res_9c7a.dll", MAKEINTRESOURCEW(77), MAKEINTRESOURCEW(10), (void **)&rs2) < 0 && !rs2);

    // 4. SHRegGetCLSIDKey (#120).
    HKEY hk = NULL;
    CHECK(clsid_key(&test_clsid, L"ProbeSub", TRUE, TRUE, &hk) == S_OK && hk);
    DWORD reg_v = 0x13572468u;
    CHECK(reg_set(hk, L"Flag", 0, REG_DWORD, (const BYTE *)&reg_v, sizeof(reg_v)) == ERROR_SUCCESS);
    CHECK(reg_close(hk) == ERROR_SUCCESS);
    hk = NULL;
    CHECK(clsid_key(&test_clsid, L"ProbeSub", TRUE, FALSE, &hk) == S_OK && hk);
    DWORD reg_type = 0, reg_read = 0, reg_cb = sizeof(reg_read);
    CHECK(reg_query(hk, L"Flag", NULL, &reg_type, (BYTE *)&reg_read, &reg_cb) == ERROR_SUCCESS);
    CHECK(reg_type == REG_DWORD && reg_read == 0x13572468u);
    CHECK(reg_close(hk) == ERROR_SUCCESS);
    reg_del(HKEY_CURRENT_USER, L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\CLSID\\{9B6D3C11-4E7A-4C29-8134-6F2A5D0E7142}\\ProbeSub");
    reg_del(HKEY_CURRENT_USER, L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\CLSID\\{9B6D3C11-4E7A-4C29-8134-6F2A5D0E7142}");

    // 5. IUnknown_RemoveBackReferences (#141).
    guest_backref br_ok = {br_vtable, 1, 0, TRUE, S_OK};
    guest_backref br_err = {br_vtable, 1, 0, TRUE, E_FAIL};
    guest_backref br_plain = {br_vtable, 1, 0, FALSE, S_OK};
    CHECK(remove_br(NULL) == S_OK);
    CHECK(remove_br(&br_ok) == S_OK && br_ok.calls == 1 && br_ok.refs == 1);
    CHECK(remove_br(&br_err) == E_FAIL && br_err.calls == 1 && br_err.refs == 1);
    CHECK(remove_br(&br_plain) == S_OK && br_plain.calls == 0 && br_plain.refs == 1);

    // 6. SHUnicodeToAnsiCPAlloc (#152) & SHAnsiToUnicodeCPAlloc (#153).
    static const WCHAR w_euro[] = {L'A', 0x20ac, 0};
    BYTE a_slot[sizeof(LPSTR) + 2];
    memset(a_slot, 0x33, sizeof(a_slot));
    LPSTR *u_a = (LPSTR *)(a_slot + 1);
    CHECK(u2a_alloc(1252, w_euro, u_a) == S_OK);
    CHECK(a_slot[0] == 0x33 && a_slot[sizeof(LPSTR) + 1] == 0x33);
    LPSTR a_str = NULL;
    memcpy(&a_str, u_a, sizeof(a_str));
    CHECK(a_str && (BYTE)a_str[0] == 'A' && (BYTE)a_str[1] == 0x80 && a_str[2] == 0);

    LPWSTR w_back = NULL;
    CHECK(a2u_alloc(1252, a_str, &w_back) == S_OK && w_back);
    CHECK(w_back[0] == L'A' && w_back[1] == 0x20ac && w_back[2] == 0);
    task_free(a_str);
    task_free(w_back);

    CHECK(u2a_alloc(CP_UTF8, w_euro, NULL) == E_POINTER);
    CHECK(u2a_alloc(CP_UTF8, NULL, &a_str) == E_INVALIDARG && !a_str);
    CHECK(a2u_alloc(CP_UTF8, "x", NULL) == E_POINTER);
    CHECK(a2u_alloc(CP_UTF8, NULL, &w_back) == E_INVALIDARG && !w_back);

    // 7. SHGetSizeShared (#185).
    CHECK(size_shared(NULL) == 0);
    DWORD pid = GetCurrentProcessId();
    HANDLE sh = alloc_shared("shared185", 9, pid);
    CHECK(sh);
    LPVOID rw = lock_shared(sh, pid);
    LPVOID ro = lock_shared_ex(sh, pid, FALSE);
    CHECK(rw && ro && size_shared(rw) == 9 && size_shared(ro) == 9);
    CHECK(unlock_shared(ro) && unlock_shared(rw) && free_shared(sh, pid));

    // 8. SHCreateTimerQueue (#261), SHChangeTimerQueueTimer (#264), SHDeleteTimerQueue (#262).
    CHECK(!delete_tq(NULL));
    CHECK(!change_tqt(NULL, NULL, 10, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    HANDLE tq = create_tq();
    CHECK(tq);
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev);
    HANDLE tmr = NULL;
    CHECK(CreateTimerQueueTimer(&tmr, tq, timer_signal_cb, ev, 5000, 0, 0) && tmr);
    CHECK(change_tqt(tq, tmr, 5, 0));
    CHECK(WaitForSingleObject(ev, 5000) == WAIT_OBJECT_0);
    BOOL del_ok = delete_tq(tq);
    CHECK(del_ok || GetLastError() == ERROR_IO_PENDING);
    CHECK(!change_tqt(tq, tmr, 5, 0) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!delete_tq(tq) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(CloseHandle(ev));

    CHECK(FreeLibrary(adv) && FreeLibrary(ole) && FreeLibrary(light) && FreeLibrary(core));
    puts("PASS properties");
    return 0;
}
