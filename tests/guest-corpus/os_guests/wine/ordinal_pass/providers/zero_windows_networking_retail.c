// Dynamic Win64 guest test for verified retail Windows x64 windows.networking.dll
// ordinal-only export:
//   #1 (RVA 0x71670: MakeStreamSocketWithSocketHandle)
// Cross-checks strictly ordinal-only lookup, early argument/pointer/cap
// validation and upper-32-bit truncation of sessionKeyLength, non-closing
// hostname/Bluetooth/bad-pointer rejection, UDP/WSAENOTSOCK/WSAENOTCONN
// rejection with preserved ownership, unaligned guest inputs/outputs and GUIDs,
// real loopback IPv4 and IPv6 TCP StreamSocket metadata/control/SessionKey,
// honest E_NOTIMPL on RTT/Bandwidth stats, genuine-runtime IBuffer restriction,
// checked callback slot validation, strictly nonblocking ready/partial/wouldblock
// IOutputStream/IInputStream I/O, and socket closure via IClosable::Close and
// final Release.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

typedef uintptr_t TEST_SOCKET;
typedef void *TEST_HSTRING;

#define TEST_INVALID_SOCKET   ((TEST_SOCKET)(~(TEST_SOCKET)0))
#define TEST_AF_INET          2
#define TEST_AF_INET6         23
#define TEST_SOCK_STREAM      1
#define TEST_SOCK_DGRAM       2
#define TEST_IPPROTO_TCP      6
#define TEST_IPPROTO_UDP      17
#define TEST_SOL_SOCKET       0xffff
#define TEST_SO_TYPE          0x1008
#define TEST_TCP_NODELAY      1

#define HR_S_OK                     ((HRESULT)0x00000000L)
#define HR_E_NOTIMPL                ((HRESULT)0x80004001L)
#define HR_E_NOINTERFACE            ((HRESULT)0x80004002L)
#define HR_E_POINTER                ((HRESULT)0x80004003L)
#define HR_E_ILLEGAL_METHOD_CALL    ((HRESULT)0x8000000EL)
#define HR_RO_E_CLOSED              ((HRESULT)0x80000013L)
#define HR_E_INVALIDARG             ((HRESULT)0x80070057L)
#define HR_ERROR_NOT_SUPPORTED      ((HRESULT)0x80070032L)
#define HR_WSAEWOULDBLOCK           ((HRESULT)0x80072733L)
#define HR_WSAENOTSOCK              ((HRESULT)0x80072736L)
#define HR_WSAENOTCONN              ((HRESULT)0x80072749L)

typedef struct {
    uint16_t sin_family;
    uint16_t sin_port;
    uint8_t  sin_addr[4];
    uint8_t  sin_zero[8];
} TEST_SOCKADDR_IN;
_Static_assert(sizeof(TEST_SOCKADDR_IN) == 16, "SOCKADDR_IN size");

typedef struct {
    uint16_t sin6_family;
    uint16_t sin6_port;
    uint32_t sin6_flowinfo;
    uint8_t  sin6_addr[16];
    uint32_t sin6_scope_id;
} TEST_SOCKADDR_IN6;
_Static_assert(sizeof(TEST_SOCKADDR_IN6) == 28, "SOCKADDR_IN6 size");
_Static_assert(sizeof(GUID) == 16, "GUID size");

typedef struct {
    uint32_t    fd_count;
    uint32_t    fd_pad;
    TEST_SOCKET fd_array[1];
} TEST_FD_SET;
_Static_assert(offsetof(TEST_FD_SET, fd_array) == 8, "FD_SET Win64 alignment");

typedef struct {
    int32_t tv_sec;
    int32_t tv_usec;
} TEST_TIMEVAL;
_Static_assert(sizeof(TEST_TIMEVAL) == 8, "TIMEVAL size");

static const GUID G_IID_IUnknown = {
    0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_IInspectable = {
    0xaf86e2e0, 0xb12d, 0x4c6a, { 0x9c, 0x5a, 0xd7, 0xaa, 0x65, 0x10, 0x1e, 0x90 }
};
static const GUID G_IID_IAgileObject = {
    0x94ea2b94, 0xe9cc, 0x49e0, { 0xc0, 0xff, 0xee, 0x64, 0xca, 0x8f, 0x5b, 0x90 }
};
static const GUID G_IID_IClosable = {
    0x30d5a829, 0x7fa4, 0x4026, { 0x83, 0xbb, 0xd7, 0x5b, 0xae, 0x4e, 0xa9, 0x9e }
};
static const GUID G_IID_IAsyncInfo = {
    0x00000036, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_IStreamSocket = {
    0x69a22cf3, 0xfc7b, 0x4857, { 0xaf, 0x38, 0xf6, 0xe7, 0xde, 0x6a, 0x5b, 0x49 }
};
static const GUID G_IID_IStreamSocketControl = {
    0xfe25adf1, 0x92ab, 0x4af3, { 0x99, 0x92, 0x0f, 0x4c, 0x85, 0xe3, 0x6c, 0xc4 }
};
static const GUID G_IID_IStreamSocketInformation = {
    0x3b80ae30, 0x5e68, 0x4205, { 0x88, 0xf0, 0xdc, 0x85, 0xd2, 0xe2, 0x5d, 0xed }
};
static const GUID G_IID_IHostName = {
    0xbf8ecaad, 0xed96, 0x49a7, { 0x90, 0x84, 0xd4, 0x16, 0xca, 0xe8, 0x8d, 0xcb }
};
static const GUID G_IID_IBuffer = {
    0x905a0fe0, 0xbc53, 0x11df, { 0x8c, 0x49, 0x00, 0x1e, 0x4f, 0xc6, 0x86, 0xda }
};
static const GUID G_IID_IBufferFactory = {
    0x71af914d, 0xc10f, 0x484b, { 0xbc, 0x50, 0x14, 0xbc, 0x62, 0x3b, 0x3a, 0x27 }
};
static const GUID G_IID_IBufferByteAccess = {
    0x905a0fef, 0xbc53, 0x11df, { 0x8c, 0x49, 0x00, 0x1e, 0x4f, 0xc6, 0x86, 0xda }
};
static const GUID G_IID_Unknown = {
    0x11112222, 0x3333, 0x4444, { 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc }
};

/* --- WinSock & WinRT dynamic prototypes --- */
typedef int         (WINAPI *fn_WSAStartup)(WORD, void *);
typedef int         (WINAPI *fn_WSACleanup)(void);
typedef TEST_SOCKET (WINAPI *fn_socket)(int, int, int);
typedef int         (WINAPI *fn_bind)(TEST_SOCKET, const void *, int);
typedef int         (WINAPI *fn_listen)(TEST_SOCKET, int);
typedef int         (WINAPI *fn_connect)(TEST_SOCKET, const void *, int);
typedef TEST_SOCKET (WINAPI *fn_accept)(TEST_SOCKET, void *, int *);
typedef int         (WINAPI *fn_getsockname)(TEST_SOCKET, void *, int *);
typedef int         (WINAPI *fn_getpeername)(TEST_SOCKET, void *, int *);
typedef int         (WINAPI *fn_getsockopt)(TEST_SOCKET, int, int, void *, int *);
typedef int         (WINAPI *fn_send)(TEST_SOCKET, const void *, int, int);
typedef int         (WINAPI *fn_recv)(TEST_SOCKET, void *, int, int);
typedef int         (WINAPI *fn_select)(int, TEST_FD_SET *, TEST_FD_SET *, TEST_FD_SET *, const TEST_TIMEVAL *);
typedef int         (WINAPI *fn_closesocket)(TEST_SOCKET);
typedef int         (WINAPI *fn_WSAGetLastError)(void);

typedef HRESULT (WINAPI *fn_WindowsCreateString)(LPCWSTR, UINT32, TEST_HSTRING *);
typedef HRESULT (WINAPI *fn_WindowsDeleteString)(TEST_HSTRING);
typedef LPCWSTR (WINAPI *fn_WindowsGetStringRawBuffer)(TEST_HSTRING, UINT32 *);
typedef void    (WINAPI *fn_CoTaskMemFree)(void *);
typedef HRESULT (WINAPI *fn_DllGetActivationFactory)(TEST_HSTRING, void **);
typedef HRESULT (WINAPI *fn_SetSocketMediaStreamingMode)(BOOL);

typedef HRESULT (WINAPI *fn_MakeStreamSocket)(
    TEST_SOCKET, UINT32, const BYTE *, LPCWSTR, LPCWSTR, void **);
typedef HRESULT (WINAPI *fn_MakeStreamSocket64)(
    TEST_SOCKET, UINT64, const BYTE *, LPCWSTR, LPCWSTR, void **);

/* --- COM vtable invocation helpers --- */
typedef HRESULT (WINAPI *com_qi_fn)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *com_addref_fn)(void *);
typedef ULONG   (WINAPI *com_release_fn)(void *);
typedef HRESULT (WINAPI *com_get_iids_fn)(void *, ULONG *, GUID **);
typedef HRESULT (WINAPI *com_get_rcn_fn)(void *, TEST_HSTRING *);
typedef HRESULT (WINAPI *com_get_trust_fn)(void *, int32_t *);
typedef HRESULT (WINAPI *com_get_ptr_fn)(void *, void **);
typedef HRESULT (WINAPI *com_get_hstr_fn)(void *, TEST_HSTRING *);
typedef HRESULT (WINAPI *com_get_u8_fn)(void *, uint8_t *);
typedef HRESULT (WINAPI *com_get_u32_fn)(void *, uint32_t *);
typedef HRESULT (WINAPI *com_get_i32_fn)(void *, int32_t *);
typedef HRESULT (WINAPI *com_put_u32_fn)(void *, uint32_t);
typedef HRESULT (WINAPI *com_put_ptr_fn)(void *, void *);
typedef HRESULT (WINAPI *com_void_fn)(void *);
typedef HRESULT (WINAPI *com_buf_create_fn)(void *, uint32_t, void **);
typedef HRESULT (WINAPI *com_write_async_fn)(void *, void *, void **);
typedef HRESULT (WINAPI *com_read_async_fn)(void *, void *, uint32_t, uint32_t, void **);
typedef HRESULT (WINAPI *com_connect_async_fn)(void *, void *, TEST_HSTRING, void **);
typedef HRESULT (WINAPI *com_upgrade_ssl_fn)(void *, int32_t, void *, void **);

static void *vtbl_slot(void *obj, size_t idx) {
    void **vtbl = *(void ***)obj;
    return vtbl[idx];
}

static HRESULT call_qi(void *obj, const GUID *iid, void **out) {
    return ((com_qi_fn)vtbl_slot(obj, 0))(obj, iid, out);
}

static ULONG call_release(void *obj) {
    return ((com_release_fn)vtbl_slot(obj, 2))(obj);
}

/* --- Guest COM completion callback for WinRT async operations --- */
typedef struct TestCompletedHandler TestCompletedHandler;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(TestCompletedHandler *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(TestCompletedHandler *);
    ULONG   (WINAPI *Release)(TestCompletedHandler *);
    HRESULT (WINAPI *Invoke)(TestCompletedHandler *, void *, uint32_t);
} TestCompletedHandlerVtbl;

struct TestCompletedHandler {
    const TestCompletedHandlerVtbl *vtbl;
    LONG     refs;
    uint32_t calls;
    void    *last_op;
    uint32_t last_status;
};

static HRESULT WINAPI handler_qi(TestCompletedHandler *self, const GUID *iid, void **out) {
    if (!out) return HR_E_POINTER;
    *out = NULL;
    if (!iid) return HR_E_POINTER;
    if (memcmp(iid, &G_IID_IUnknown, sizeof(GUID)) == 0 ||
        memcmp(iid, &G_IID_IAgileObject, sizeof(GUID)) == 0) {
        InterlockedIncrement(&self->refs);
        *out = self;
        return HR_S_OK;
    }
    return HR_E_NOINTERFACE;
}

static ULONG WINAPI handler_addref(TestCompletedHandler *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI handler_release(TestCompletedHandler *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI handler_invoke(TestCompletedHandler *self, void *op, uint32_t status) {
    self->calls++;
    self->last_op = op;
    self->last_status = status;
    return HR_S_OK;
}

static const TestCompletedHandlerVtbl G_HANDLER_VTBL = {
    handler_qi,
    handler_addref,
    handler_release,
    handler_invoke,
};

/* --- Guest-crafted fake IBuffer to verify zero untrusted COM dispatch --- */
typedef struct FakeBuffer {
    void *const *vtbl;
    uint32_t calls;
} FakeBuffer;

static HRESULT WINAPI fake_buf_trap(FakeBuffer *self) {
    self->calls++;
    return HR_S_OK;
}

static void *const G_FAKE_BUF_VTBL[9] = {
    (void *)fake_buf_trap,
    (void *)fake_buf_trap,
    (void *)fake_buf_trap,
    (void *)fake_buf_trap,
    (void *)fake_buf_trap,
    (void *)fake_buf_trap,
    (void *)fake_buf_trap,
    (void *)fake_buf_trap,
    (void *)fake_buf_trap,
};

static uint16_t be16(uint16_t v) {
    return (uint16_t)((v >> 8) | (v << 8));
}

static int wait_readable(fn_select p_select, TEST_SOCKET sock) {
    TEST_FD_SET rfds;
    rfds.fd_count = 1;
    rfds.fd_pad = 0;
    rfds.fd_array[0] = sock;
    TEST_TIMEVAL tv = { 1, 0 };
    return p_select(0, &rfds, NULL, NULL, &tv) == 1;
}

static int make_loopback_pair_v4(
    fn_socket p_socket,
    fn_bind p_bind,
    fn_listen p_listen,
    fn_connect p_connect,
    fn_accept p_accept,
    fn_getsockname p_getsockname,
    fn_closesocket p_closesocket,
    TEST_SOCKET *out_client,
    TEST_SOCKET *out_accepted,
    uint16_t *out_client_port,
    uint16_t *out_server_port
) {
    TEST_SOCKET srv = p_socket(TEST_AF_INET, TEST_SOCK_STREAM, TEST_IPPROTO_TCP);
    if (srv == TEST_INVALID_SOCKET) return 0;

    TEST_SOCKADDR_IN sa;
    memset(&sa, 0, sizeof(sa));
    sa.sin_family = TEST_AF_INET;
    sa.sin_addr[0] = 127;
    sa.sin_addr[3] = 1;
    if (p_bind(srv, &sa, sizeof(sa)) != 0) return 0;
    if (p_listen(srv, 1) != 0) return 0;

    TEST_SOCKADDR_IN listen_sa;
    memset(&listen_sa, 0, sizeof(listen_sa));
    int listen_len = (int)sizeof(listen_sa);
    if (p_getsockname(srv, &listen_sa, &listen_len) != 0) return 0;
    uint16_t sport = be16(listen_sa.sin_port);
    if (sport == 0) return 0;

    TEST_SOCKET cli = p_socket(TEST_AF_INET, TEST_SOCK_STREAM, TEST_IPPROTO_TCP);
    if (cli == TEST_INVALID_SOCKET) return 0;
    if (p_connect(cli, &listen_sa, sizeof(listen_sa)) != 0) return 0;

    TEST_SOCKADDR_IN peer_sa;
    int peer_len = (int)sizeof(peer_sa);
    TEST_SOCKET acc = p_accept(srv, &peer_sa, &peer_len);
    p_closesocket(srv);
    if (acc == TEST_INVALID_SOCKET) return 0;

    TEST_SOCKADDR_IN cli_sa;
    int cli_len = (int)sizeof(cli_sa);
    if (p_getsockname(cli, &cli_sa, &cli_len) != 0) return 0;
    uint16_t cport = be16(cli_sa.sin_port);
    if (cport == 0) return 0;

    *out_client = cli;
    *out_accepted = acc;
    *out_client_port = cport;
    *out_server_port = sport;
    return 1;
}

static int make_loopback_pair_v6(
    fn_socket p_socket,
    fn_bind p_bind,
    fn_listen p_listen,
    fn_connect p_connect,
    fn_accept p_accept,
    fn_getsockname p_getsockname,
    fn_closesocket p_closesocket,
    TEST_SOCKET *out_client,
    TEST_SOCKET *out_accepted,
    uint16_t *out_client_port,
    uint16_t *out_server_port
) {
    TEST_SOCKET srv = p_socket(TEST_AF_INET6, TEST_SOCK_STREAM, TEST_IPPROTO_TCP);
    if (srv == TEST_INVALID_SOCKET) return 0;

    TEST_SOCKADDR_IN6 sa;
    memset(&sa, 0, sizeof(sa));
    sa.sin6_family = TEST_AF_INET6;
    sa.sin6_addr[15] = 1; /* ::1 */
    if (p_bind(srv, &sa, sizeof(sa)) != 0) return 0;
    if (p_listen(srv, 1) != 0) return 0;

    TEST_SOCKADDR_IN6 listen_sa;
    memset(&listen_sa, 0, sizeof(listen_sa));
    int listen_len = (int)sizeof(listen_sa);
    if (p_getsockname(srv, &listen_sa, &listen_len) != 0) return 0;
    uint16_t sport = be16(listen_sa.sin6_port);
    if (sport == 0) return 0;

    TEST_SOCKET cli = p_socket(TEST_AF_INET6, TEST_SOCK_STREAM, TEST_IPPROTO_TCP);
    if (cli == TEST_INVALID_SOCKET) return 0;
    if (p_connect(cli, &listen_sa, sizeof(listen_sa)) != 0) return 0;

    TEST_SOCKADDR_IN6 peer_sa;
    int peer_len = (int)sizeof(peer_sa);
    TEST_SOCKET acc = p_accept(srv, &peer_sa, &peer_len);
    p_closesocket(srv);
    if (acc == TEST_INVALID_SOCKET) return 0;

    TEST_SOCKADDR_IN6 cli_sa;
    int cli_len = (int)sizeof(cli_sa);
    if (p_getsockname(cli, &cli_sa, &cli_len) != 0) return 0;
    uint16_t cport = be16(cli_sa.sin6_port);
    if (cport == 0) return 0;

    *out_client = cli;
    *out_accepted = acc;
    *out_client_port = cport;
    *out_server_port = sport;
    return 1;
}

static void *create_winrt_buffer(
    fn_WindowsCreateString p_create_str,
    fn_WindowsDeleteString p_delete_str,
    fn_DllGetActivationFactory p_storage_af,
    uint32_t capacity
) {
    const WCHAR cls[] = L"Windows.Storage.Streams.Buffer";
    TEST_HSTRING hcls = NULL;
    if (p_create_str(cls, (UINT32)(sizeof(cls) / sizeof(cls[0]) - 1), &hcls) != HR_S_OK) {
        return NULL;
    }
    void *af = NULL;
    HRESULT hr = p_storage_af(hcls, &af);
    p_delete_str(hcls);
    if (hr != HR_S_OK || !af) return NULL;

    void *bf = NULL;
    hr = call_qi(af, &G_IID_IBufferFactory, &bf);
    call_release(af);
    if (hr != HR_S_OK || !bf) return NULL;

    void *buf = NULL;
    hr = ((com_buf_create_fn)vtbl_slot(bf, 6))(bf, capacity, &buf);
    call_release(bf);
    if (hr != HR_S_OK) return NULL;
    return buf;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ws2 = LoadLibraryW(L"ws2_32.dll");
    HMODULE combase = LoadLibraryW(L"combase.dll");
    HMODULE net = LoadLibraryW(L"windows.networking.dll");
    HMODULE storage = LoadLibraryW(L"windows.storage.dll");
    CHECK(k32 && ws2 && combase && net && storage);
    CHECK(is_port_builtin(k32) && is_port_builtin(ws2) && is_port_builtin(combase));
    CHECK(is_port_builtin(net) && is_port_builtin(storage));

    GET(ws2, fn_WSAStartup, WSAStartup);
    GET(ws2, fn_WSACleanup, WSACleanup);
    GET(ws2, fn_socket, socket);
    GET(ws2, fn_bind, bind);
    GET(ws2, fn_listen, listen);
    GET(ws2, fn_connect, connect);
    GET(ws2, fn_accept, accept);
    GET(ws2, fn_getsockname, getsockname);
    GET(ws2, fn_getpeername, getpeername);
    GET(ws2, fn_getsockopt, getsockopt);
    GET(ws2, fn_send, send);
    GET(ws2, fn_recv, recv);
    GET(ws2, fn_select, select);
    GET(ws2, fn_closesocket, closesocket);
    GET(ws2, fn_WSAGetLastError, WSAGetLastError);

    GET(combase, fn_WindowsCreateString, WindowsCreateString);
    GET(combase, fn_WindowsDeleteString, WindowsDeleteString);
    GET(combase, fn_WindowsGetStringRawBuffer, WindowsGetStringRawBuffer);
    GET(combase, fn_CoTaskMemFree, CoTaskMemFree);
    GET(storage, fn_DllGetActivationFactory, DllGetActivationFactory);
    GET(net, fn_SetSocketMediaStreamingMode, SetSocketMediaStreamingMode);

    void *noaccess = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    void *readonly = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    void *rw_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(noaccess && readonly && rw_page);

    /* 1. Ordinal #1 resolves strictly by ordinal, never by literal "#1". */
    fn_MakeStreamSocket pOrd1 = (fn_MakeStreamSocket)(void *)GetProcAddress(net, MAKEINTRESOURCEA(1));
    CHECK(pOrd1 != NULL);
    CHECK((void *)pOrd1 != (void *)pSetSocketMediaStreamingMode);
    CHECK(GetProcAddress(net, "#1") == NULL);
    fn_MakeStreamSocket64 pOrd1_64 = (fn_MakeStreamSocket64)(void *)pOrd1;

    BYTE wsa_data[512];
    memset(wsa_data, 0, sizeof(wsa_data));
    CHECK(pWSAStartup(0x0202, wsa_data) == 0);

    /* 2. Early parameter, pointer, cap, and WinSock validation. */
    CHECK(pOrd1(0, 0, NULL, NULL, NULL, NULL) == HR_E_INVALIDARG);

    void *sentinel = (void *)(uintptr_t)0x1234ULL;
    void *out = sentinel;
    CHECK(pOrd1(TEST_INVALID_SOCKET, 0, NULL, NULL, NULL, &out) == HR_E_INVALIDARG);
    CHECK(out == sentinel);

    out = sentinel;
    CHECK(pOrd1(123, 4, NULL, NULL, NULL, &out) == HR_E_INVALIDARG);
    CHECK(out == sentinel);

    out = sentinel;
    CHECK(pOrd1((TEST_SOCKET)0xdeadbeefULL, 0, NULL, NULL, NULL, &out) == HR_WSAENOTSOCK);
    CHECK(out == NULL);

    /* Bad pointers, >1 MiB key, invalid/Bluetooth hostnames fail BEFORE taking socket ownership. */
    TEST_SOCKET cli0 = TEST_INVALID_SOCKET, acc0 = TEST_INVALID_SOCKET;
    uint16_t cp0 = 0, sp0 = 0;
    CHECK(make_loopback_pair_v4(psocket, pbind, plisten, pconnect, paccept, pgetsockname,
                                pclosesocket, &cli0, &acc0, &cp0, &sp0));
    CHECK(pOrd1(cli0, 0, NULL, NULL, NULL, (void **)readonly) == HR_E_POINTER);

    const BYTE dummy_key[4] = { 1, 2, 3, 4 };
    out = sentinel;
    CHECK(pOrd1(cli0, (1u << 20) + 1u, dummy_key, NULL, NULL, &out) == HR_E_INVALIDARG);
    CHECK(out == NULL);
    out = sentinel;
    CHECK(pOrd1(cli0, 16u, (const BYTE *)noaccess, NULL, NULL, &out) == HR_E_POINTER);
    CHECK(out == NULL);
    out = sentinel;
    CHECK(pOrd1(cli0, 0, NULL, (LPCWSTR)noaccess, NULL, &out) == HR_E_POINTER);
    CHECK(out == NULL);
    out = sentinel;
    CHECK(pOrd1(cli0, 0, NULL, NULL, (LPCWSTR)noaccess, &out) == HR_E_POINTER);
    CHECK(out == NULL);
    out = sentinel;
    CHECK(pOrd1(cli0, 0, NULL, L"bad host name", NULL, &out) == HR_E_INVALIDARG);
    CHECK(out == NULL);
    out = sentinel;
    CHECK(pOrd1(cli0, 0, NULL, L"(01:23:45:67:89:ab)", NULL, &out) == HR_ERROR_NOT_SUPPORTED);
    CHECK(out == NULL);

    /* Socket must still be open and connected after early validation failures. */
    TEST_SOCKADDR_IN verify_peer;
    int verify_len = (int)sizeof(verify_peer);
    CHECK(pgetpeername(cli0, &verify_peer, &verify_len) == 0);
    CHECK(pclosesocket(cli0) == 0);
    CHECK(pclosesocket(acc0) == 0);

    /* Connected UDP loopback socket is rejected with ERROR_NOT_SUPPORTED and closed. */
    TEST_SOCKET udp_srv = psocket(TEST_AF_INET, TEST_SOCK_DGRAM, TEST_IPPROTO_UDP);
    CHECK(udp_srv != TEST_INVALID_SOCKET);
    TEST_SOCKADDR_IN udp_sa;
    memset(&udp_sa, 0, sizeof(udp_sa));
    udp_sa.sin_family = TEST_AF_INET;
    udp_sa.sin_addr[0] = 127;
    udp_sa.sin_addr[3] = 1;
    CHECK(pbind(udp_srv, &udp_sa, sizeof(udp_sa)) == 0);
    int udp_len = (int)sizeof(udp_sa);
    CHECK(pgetsockname(udp_srv, &udp_sa, &udp_len) == 0);
    TEST_SOCKET udp_cli = psocket(TEST_AF_INET, TEST_SOCK_DGRAM, TEST_IPPROTO_UDP);
    CHECK(udp_cli != TEST_INVALID_SOCKET);
    CHECK(pconnect(udp_cli, &udp_sa, sizeof(udp_sa)) == 0);
    out = sentinel;
    CHECK(pOrd1(udp_cli, 0, NULL, NULL, NULL, &out) == HR_ERROR_NOT_SUPPORTED);
    CHECK(out == NULL);
    uint32_t stype = 0;
    int stype_len = (int)sizeof(stype);
    CHECK(pgetsockopt(udp_cli, TEST_SOL_SOCKET, TEST_SO_TYPE, &stype, &stype_len) == -1);
    CHECK(pWSAGetLastError() == 10038); /* WSAENOTSOCK */
    CHECK(pclosesocket(udp_srv) == 0);

    /* An unbound socket fails getsockname before getpeername. */
    TEST_SOCKET unconn = psocket(TEST_AF_INET, TEST_SOCK_STREAM, TEST_IPPROTO_TCP);
    CHECK(unconn != TEST_INVALID_SOCKET);
    out = sentinel;
    CHECK(pOrd1(unconn, 0, NULL, NULL, NULL, &out) == HRESULT_FROM_WIN32(10022));
    CHECK(out == NULL);
    stype_len = (int)sizeof(stype);
    CHECK(pgetsockopt(unconn, TEST_SOL_SOCKET, TEST_SO_TYPE, &stype, &stype_len) == -1);
    CHECK(pWSAGetLastError() == 10038); /* WSAENOTSOCK */

    /* 3. Positive IPv4 loopback test with intentionally unaligned inputs/outputs/GUIDs. */
    TEST_SOCKET cli = TEST_INVALID_SOCKET, acc = TEST_INVALID_SOCKET;
    uint16_t cli_port = 0, srv_port = 0;
    CHECK(make_loopback_pair_v4(psocket, pbind, plisten, pconnect, paccept, pgetsockname,
                                pclosesocket, &cli, &acc, &cli_port, &srv_port));

    const WCHAR host_lit[] = L"localhost";
    const WCHAR svc_lit[] = L"https";
    BYTE raw_host[1 + sizeof(host_lit)];
    BYTE raw_svc[1 + sizeof(svc_lit)];
    raw_host[0] = 0xAA;
    raw_svc[0] = 0xBB;
    memcpy(raw_host + 1, host_lit, sizeof(host_lit));
    memcpy(raw_svc + 1, svc_lit, sizeof(svc_lit));

    const BYTE raw_key[6] = { 0x99, 0xde, 0xad, 0xbe, 0xef, 0x42 };
    BYTE raw_out[sizeof(void *) + 3];
    memset(raw_out, 0xCC, sizeof(raw_out));
    void **unaligned_out = (void **)(void *)(raw_out + 1);

    CHECK(pOrd1(cli, 5u, raw_key + 1, (LPCWSTR)(const void *)(raw_host + 1),
                (LPCWSTR)(const void *)(raw_svc + 1), unaligned_out) == HR_S_OK);
    void *stream_sock = NULL;
    memcpy(&stream_sock, unaligned_out, sizeof(stream_sock));
    CHECK(stream_sock != NULL);

    /* Verify TCP_NODELAY was set on the real underlying WinSock socket. */
    uint32_t nodelay = 0;
    int nodelay_len = (int)sizeof(nodelay);
    CHECK(pgetsockopt(cli, TEST_IPPROTO_TCP, TEST_TCP_NODELAY, &nodelay, &nodelay_len) == 0);
    CHECK(nodelay != 0u);

    /* Output pointer validation on QI and IInspectable. */
    CHECK(call_qi(stream_sock, &G_IID_IClosable, (void **)readonly) == HR_E_POINTER);
    void *qi_tmp = NULL;
    CHECK(call_qi(stream_sock, (const GUID *)noaccess, &qi_tmp) == HR_E_POINTER);
    CHECK(((com_get_rcn_fn)vtbl_slot(stream_sock, 4))(stream_sock, (TEST_HSTRING *)readonly) == HR_E_POINTER);

    /* IInspectable metadata & unaligned GUID QI checks. */
    TEST_HSTRING rcn = NULL;
    CHECK(((com_get_rcn_fn)vtbl_slot(stream_sock, 4))(stream_sock, &rcn) == HR_S_OK);
    UINT32 rcn_len = 0;
    LPCWSTR rcn_w = pWindowsGetStringRawBuffer(rcn, &rcn_len);
    CHECK(rcn_w != NULL && wcscmp(rcn_w, L"Windows.Networking.Sockets.StreamSocket") == 0);
    CHECK(pWindowsDeleteString(rcn) == HR_S_OK);

    int32_t trust = -1;
    CHECK(((com_get_trust_fn)vtbl_slot(stream_sock, 5))(stream_sock, &trust) == HR_S_OK);
    CHECK(trust == 0);

    ULONG iid_count = 0;
    GUID *iids = NULL;
    CHECK(((com_get_iids_fn)vtbl_slot(stream_sock, 3))(stream_sock, &iid_count, &iids) == HR_S_OK);
    CHECK(iid_count == 2u && iids != NULL);
    CHECK(memcmp(&iids[0], &G_IID_IStreamSocket, sizeof(GUID)) == 0);
    CHECK(memcmp(&iids[1], &G_IID_IClosable, sizeof(GUID)) == 0);
    pCoTaskMemFree(iids);

    BYTE raw_guid[sizeof(GUID) + 2];
    raw_guid[0] = 0x55;
    memcpy(raw_guid + 1, &G_IID_IClosable, sizeof(GUID));
    void *closable = NULL;
    CHECK(call_qi(stream_sock, (const GUID *)(const void *)(raw_guid + 1), &closable) == HR_S_OK);
    CHECK(closable != NULL);

    void *bad_qi = sentinel;
    CHECK(call_qi(stream_sock, &G_IID_Unknown, &bad_qi) == HR_E_NOINTERFACE);
    CHECK(bad_qi == NULL);

    void *insp = NULL;
    CHECK(call_qi(stream_sock, &G_IID_IInspectable, &insp) == HR_S_OK && insp != NULL);
    call_release(insp);

    void *agile = NULL;
    CHECK(call_qi(stream_sock, &G_IID_IAgileObject, &agile) == HR_S_OK);
    CHECK(agile != NULL);
    call_release(agile);

    /* IStreamSocketControl defaults (unaligned outputs) + post-connect rejection. */
    void *ctrl = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(stream_sock, 6))(stream_sock, &ctrl) == HR_S_OK);
    CHECK(ctrl != NULL);
    void *ctrl_qi = NULL;
    CHECK(call_qi(ctrl, &G_IID_IStreamSocketControl, &ctrl_qi) == HR_S_OK);
    call_release(ctrl_qi);
    CHECK(((com_get_u8_fn)vtbl_slot(ctrl, 6))(ctrl, (uint8_t *)readonly) == HR_E_POINTER);

    BYTE raw_u32[sizeof(uint32_t) + 3];
    memset(raw_u32, 0xEE, sizeof(raw_u32));
    uint8_t b = 0;
    CHECK(((com_get_u8_fn)vtbl_slot(ctrl, 6))(ctrl, &b) == HR_S_OK && b == 1u);
    CHECK(((com_get_u8_fn)vtbl_slot(ctrl, 8))(ctrl, &b) == HR_S_OK && b == 0u);
    CHECK(((com_get_u32_fn)vtbl_slot(ctrl, 10))(ctrl, (uint32_t *)(void *)(raw_u32 + 1)) == HR_S_OK);
    uint32_t out_buf_sz = 99u;
    memcpy(&out_buf_sz, raw_u32 + 1, sizeof(out_buf_sz));
    CHECK(out_buf_sz == 0u);
    CHECK(((com_get_i32_fn)vtbl_slot(ctrl, 12))(ctrl, (int32_t *)(void *)(raw_u32 + 1)) == HR_S_OK);
    int32_t qos = 99;
    memcpy(&qos, raw_u32 + 1, sizeof(qos));
    CHECK(qos == 0);
    CHECK(((com_get_u8_fn)vtbl_slot(ctrl, 14))(ctrl, &b) == HR_S_OK && b == 0x80u);
    CHECK(((com_put_u32_fn)vtbl_slot(ctrl, 7))(ctrl, 0u) == HR_E_ILLEGAL_METHOD_CALL);
    CHECK(((com_put_u32_fn)vtbl_slot(ctrl, 15))(ctrl, 64u) == HR_E_ILLEGAL_METHOD_CALL);

    /* IStreamSocketInformation: real loopback addresses/ports, E_NOTIMPL stats, SessionKey. */
    void *info = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(stream_sock, 7))(stream_sock, &info) == HR_S_OK);
    CHECK(info != NULL);
    void *info_qi = NULL;
    CHECK(call_qi(info, &G_IID_IStreamSocketInformation, &info_qi) == HR_S_OK);
    call_release(info_qi);

    void *local_addr = NULL, *remote_host = NULL, *remote_addr = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(info, 6))(info, &local_addr) == HR_S_OK && local_addr != NULL);
    CHECK(((com_get_ptr_fn)vtbl_slot(info, 8))(info, &remote_host) == HR_S_OK && remote_host != NULL);
    CHECK(((com_get_ptr_fn)vtbl_slot(info, 9))(info, &remote_addr) == HR_S_OK && remote_addr != NULL);

    void *hn_check = NULL;
    CHECK(call_qi(local_addr, &G_IID_IHostName, &hn_check) == HR_S_OK);
    call_release(hn_check);

    TEST_HSTRING h_la = NULL, h_rh = NULL, h_ra = NULL;
    CHECK(((com_get_hstr_fn)vtbl_slot(local_addr, 7))(local_addr, &h_la) == HR_S_OK);
    CHECK(((com_get_hstr_fn)vtbl_slot(remote_host, 7))(remote_host, &h_rh) == HR_S_OK);
    CHECK(((com_get_hstr_fn)vtbl_slot(remote_addr, 7))(remote_addr, &h_ra) == HR_S_OK);
    CHECK(wcscmp(pWindowsGetStringRawBuffer(h_la, NULL), L"127.0.0.1") == 0);
    CHECK(wcscmp(pWindowsGetStringRawBuffer(h_ra, NULL), L"127.0.0.1") == 0);
    CHECK(wcscmp(pWindowsGetStringRawBuffer(h_rh, NULL), L"localhost") == 0);
    pWindowsDeleteString(h_la);
    pWindowsDeleteString(h_rh);
    pWindowsDeleteString(h_ra);
    call_release(local_addr);
    call_release(remote_host);
    call_release(remote_addr);

    WCHAR expected_cport[16], expected_sport[16];
    swprintf(expected_cport, 16, L"%u", (unsigned)cli_port);
    swprintf(expected_sport, 16, L"%u", (unsigned)srv_port);

    CHECK(((com_get_hstr_fn)vtbl_slot(info, 7))(info, (TEST_HSTRING *)readonly) == HR_E_POINTER);
    TEST_HSTRING h_lp = NULL, h_rs = NULL, h_rp = NULL;
    CHECK(((com_get_hstr_fn)vtbl_slot(info, 7))(info, &h_lp) == HR_S_OK);
    CHECK(((com_get_hstr_fn)vtbl_slot(info, 10))(info, &h_rs) == HR_S_OK);
    CHECK(((com_get_hstr_fn)vtbl_slot(info, 11))(info, &h_rp) == HR_S_OK);
    CHECK(wcscmp(pWindowsGetStringRawBuffer(h_lp, NULL), expected_cport) == 0);
    CHECK(wcscmp(pWindowsGetStringRawBuffer(h_rp, NULL), expected_sport) == 0);
    CHECK(wcscmp(pWindowsGetStringRawBuffer(h_rs, NULL), L"https") == 0);
    pWindowsDeleteString(h_lp);
    pWindowsDeleteString(h_rs);
    pWindowsDeleteString(h_rp);

    /* Honest E_NOTIMPL on RTT (16 B) and Bandwidth (40 B); no fabricated stats. */
    BYTE raw_rtt[16 + 2];
    BYTE raw_bw[40 + 2];
    memset(raw_rtt, 0xFF, sizeof(raw_rtt));
    memset(raw_bw, 0xFF, sizeof(raw_bw));
    CHECK(((com_put_ptr_fn)vtbl_slot(info, 12))(info, raw_rtt + 1) == HR_E_NOTIMPL);
    CHECK(((com_put_ptr_fn)vtbl_slot(info, 13))(info, raw_bw + 1) == HR_E_NOTIMPL);
    for (size_t i = 0; i < 16; ++i) CHECK(raw_rtt[1 + i] == 0xFF);
    for (size_t i = 0; i < 40; ++i) CHECK(raw_bw[1 + i] == 0xFF);
    CHECK(((com_put_ptr_fn)vtbl_slot(info, 12))(info, NULL) == HR_E_POINTER);
    CHECK(((com_put_ptr_fn)vtbl_slot(info, 12))(info, readonly) == HR_E_POINTER);
    CHECK(((com_put_ptr_fn)vtbl_slot(info, 13))(info, NULL) == HR_E_POINTER);
    CHECK(((com_put_ptr_fn)vtbl_slot(info, 13))(info, readonly) == HR_E_POINTER);
    int32_t prot = 77;
    CHECK(((com_get_i32_fn)vtbl_slot(info, 14))(info, &prot) == HR_S_OK && prot == 0);

    /* SessionKey IBuffer matches the 5 bytes passed into ordinal #1. */
    void *key_buf = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(info, 15))(info, &key_buf) == HR_S_OK && key_buf != NULL);
    void *key_ibuf = NULL;
    CHECK(call_qi(key_buf, &G_IID_IBuffer, &key_ibuf) == HR_S_OK);
    call_release(key_ibuf);
    uint32_t key_len = 0;
    CHECK(((com_get_u32_fn)vtbl_slot(key_buf, 7))(key_buf, &key_len) == HR_S_OK && key_len == 5u);
    void *key_bba = NULL;
    CHECK(call_qi(key_buf, &G_IID_IBufferByteAccess, &key_bba) == HR_S_OK && key_bba != NULL);
    BYTE *key_bytes = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(key_bba, 3))(key_bba, (void **)&key_bytes) == HR_S_OK);
    CHECK(key_bytes != NULL && memcmp(key_bytes, raw_key + 1, 5) == 0);
    call_release(key_bba);
    call_release(key_buf);
    call_release(info);

    /* 4. Untrusted buffer rejection, nonblocking ready/partial/wouldblock I/O, checked callbacks. */
    void *in_stream = NULL, *out_stream = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(stream_sock, 8))(stream_sock, &in_stream) == HR_S_OK && in_stream != NULL);
    CHECK(((com_get_ptr_fn)vtbl_slot(stream_sock, 9))(stream_sock, &out_stream) == HR_S_OK && out_stream != NULL);

    FakeBuffer fake_buf = { G_FAKE_BUF_VTBL, 0 };
    void *bad_op = sentinel;
    CHECK(((com_write_async_fn)vtbl_slot(out_stream, 6))(out_stream, &fake_buf, &bad_op) == HR_E_INVALIDARG);
    CHECK(bad_op == NULL && fake_buf.calls == 0u);
    bad_op = sentinel;
    CHECK(((com_read_async_fn)vtbl_slot(in_stream, 6))(in_stream, &fake_buf, 8u, 0u, &bad_op) == HR_E_INVALIDARG);
    CHECK(bad_op == NULL && fake_buf.calls == 0u);
    CHECK(((com_write_async_fn)vtbl_slot(out_stream, 6))(out_stream, noaccess, &bad_op) == HR_E_POINTER);

    void *rx_buf = create_winrt_buffer(pWindowsCreateString, pWindowsDeleteString,
                                       pDllGetActivationFactory, 32u);
    CHECK(rx_buf != NULL);
    CHECK(((com_read_async_fn)vtbl_slot(in_stream, 6))(in_stream, rx_buf, (16u << 20) + 1u, 0u, &bad_op)
          == HR_E_INVALIDARG);

    /* Non-ready ReadAsync returns immediately with WSAEWOULDBLOCK (never blocks). */
    void *wb_op = NULL;
    CHECK(((com_read_async_fn)vtbl_slot(in_stream, 6))(in_stream, rx_buf, 16u, 0u, &wb_op) == HR_S_OK);
    CHECK(wb_op != NULL);
    void *wb_info = NULL;
    CHECK(call_qi(wb_op, &G_IID_IAsyncInfo, &wb_info) == HR_S_OK && wb_info != NULL);
    int32_t wb_status = 0;
    HRESULT wb_err = 0;
    CHECK(((com_get_i32_fn)vtbl_slot(wb_info, 7))(wb_info, &wb_status) == HR_S_OK && wb_status == 3);
    CHECK(((com_get_i32_fn)vtbl_slot(wb_info, 8))(wb_info, &wb_err) == HR_S_OK && wb_err == HR_WSAEWOULDBLOCK);
    void *wb_res = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(wb_op, 10))(wb_op, &wb_res) == HR_WSAEWOULDBLOCK);

    /* Unchecked / malformed callback slots rejected safely before dispatch. */
    CHECK(((com_put_ptr_fn)vtbl_slot(wb_op, 8))(wb_op, noaccess) == HR_E_POINTER);
    CHECK(((com_put_ptr_fn)vtbl_slot(wb_op, 6))(wb_op, noaccess) == HR_E_POINTER);
    void *null_vtbl_obj = NULL;
    CHECK(((com_put_ptr_fn)vtbl_slot(wb_op, 8))(wb_op, &null_vtbl_obj) == HR_E_POINTER);
    void *nonexec_vtbl[4] = { (void *)handler_qi, (void *)handler_addref, (void *)handler_release, rw_page };
    void **nonexec_handler = nonexec_vtbl;
    CHECK(((com_put_ptr_fn)vtbl_slot(wb_op, 8))(wb_op, &nonexec_handler) == HR_E_POINTER);
    void *null_invoke_vtbl[4] = { (void *)handler_qi, (void *)handler_addref, (void *)handler_release, NULL };
    void **null_invoke_handler = null_invoke_vtbl;
    CHECK(((com_put_ptr_fn)vtbl_slot(wb_op, 8))(wb_op, &null_invoke_handler) == HR_E_NOTIMPL);

    /* Valid guest callback receives AsyncStatus::Error (3) for WSAEWOULDBLOCK op. */
    TestCompletedHandler wbh = { &G_HANDLER_VTBL, 1, 0, NULL, 0 };
    CHECK(((com_put_ptr_fn)vtbl_slot(wb_op, 8))(wb_op, &wbh) == HR_S_OK);
    CHECK(wbh.calls == 1u && wbh.last_op == wb_op && wbh.last_status == 3u);
    call_release(wb_info);
    call_release(wb_op);
    CHECK(wbh.refs == 1);

    /* Real loopback write + guest completion callback. */
    void *tx_buf = create_winrt_buffer(pWindowsCreateString, pWindowsDeleteString,
                                       pDllGetActivationFactory, 32u);
    CHECK(tx_buf != NULL);
    void *tx_bba = NULL;
    CHECK(call_qi(tx_buf, &G_IID_IBufferByteAccess, &tx_bba) == HR_S_OK && tx_bba != NULL);
    BYTE *tx_ptr = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(tx_bba, 3))(tx_bba, (void **)&tx_ptr) == HR_S_OK && tx_ptr != NULL);
    const char tx_msg[] = "winrt-loopback-tx";
    const uint32_t tx_len = (uint32_t)(sizeof(tx_msg) - 1);
    memcpy(tx_ptr, tx_msg, tx_len);
    call_release(tx_bba);
    CHECK(((com_put_u32_fn)vtbl_slot(tx_buf, 8))(tx_buf, tx_len) == HR_S_OK);

    void *write_op = NULL;
    CHECK(((com_write_async_fn)vtbl_slot(out_stream, 6))(out_stream, tx_buf, &write_op) == HR_S_OK);
    CHECK(write_op != NULL);
    CHECK(((com_get_u32_fn)vtbl_slot(write_op, 10))(write_op, (uint32_t *)readonly) == HR_E_POINTER);
    TestCompletedHandler wh = { &G_HANDLER_VTBL, 1, 0, NULL, 0 };
    CHECK(((com_put_ptr_fn)vtbl_slot(write_op, 8))(write_op, &wh) == HR_S_OK);
    CHECK(wh.calls == 1u && wh.last_op == write_op && wh.last_status == 1u);
    uint32_t bytes_written = 0;
    CHECK(((com_get_u32_fn)vtbl_slot(write_op, 10))(write_op, &bytes_written) == HR_S_OK);
    CHECK(bytes_written == tx_len);
    call_release(write_op);
    CHECK(wh.refs == 1);
    call_release(tx_buf);

    /* Peer receives the exact bytes sent through IOutputStream. */
    char peer_rx[32];
    memset(peer_rx, 0, sizeof(peer_rx));
    uint32_t peer_got = 0;
    while (peer_got < tx_len) {
        int n = precv(acc, peer_rx + peer_got, (int)(tx_len - peer_got), 0);
        CHECK(n > 0);
        peer_got += (uint32_t)n;
    }
    CHECK(memcmp(peer_rx, tx_msg, tx_len) == 0);

    /* FlushAsync invokes guest completion callback and yields TRUE. */
    void *flush_op = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(out_stream, 7))(out_stream, &flush_op) == HR_S_OK && flush_op != NULL);
    TestCompletedHandler fh = { &G_HANDLER_VTBL, 1, 0, NULL, 0 };
    CHECK(((com_put_ptr_fn)vtbl_slot(flush_op, 6))(flush_op, &fh) == HR_S_OK);
    CHECK(fh.calls == 1u && fh.last_op == flush_op && fh.last_status == 1u);
    uint8_t flushed = 0;
    CHECK(((com_get_u8_fn)vtbl_slot(flush_op, 8))(flush_op, &flushed) == HR_S_OK && flushed == 1u);
    call_release(flush_op);
    CHECK(fh.refs == 1);

    /* Immediately ready partial read: peer sends 5 bytes, caller asks for 24 -> gets 5 without blocking. */
    const char partial_msg[] = "hello";
    const uint32_t partial_len = 5u;
    CHECK(psend(acc, partial_msg, (int)partial_len, 0) == (int)partial_len);
    CHECK(wait_readable(pselect, cli));

    void *read_op = NULL;
    CHECK(((com_read_async_fn)vtbl_slot(in_stream, 6))(in_stream, rx_buf, 24u, 0u, &read_op) == HR_S_OK);
    CHECK(read_op != NULL);
    TestCompletedHandler rh = { &G_HANDLER_VTBL, 1, 0, NULL, 0 };
    CHECK(((com_put_ptr_fn)vtbl_slot(read_op, 8))(read_op, &rh) == HR_S_OK);
    CHECK(rh.calls == 1u && rh.last_op == read_op && rh.last_status == 1u);
    void *res_buf = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(read_op, 10))(read_op, &res_buf) == HR_S_OK && res_buf == rx_buf);
    uint32_t res_len = 0;
    CHECK(((com_get_u32_fn)vtbl_slot(res_buf, 7))(res_buf, &res_len) == HR_S_OK && res_len == partial_len);
    void *rx_bba = NULL;
    CHECK(call_qi(res_buf, &G_IID_IBufferByteAccess, &rx_bba) == HR_S_OK && rx_bba != NULL);
    BYTE *rx_ptr = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(rx_bba, 3))(rx_bba, (void **)&rx_ptr) == HR_S_OK && rx_ptr != NULL);
    CHECK(memcmp(rx_ptr, partial_msg, partial_len) == 0);
    call_release(rx_bba);
    call_release(res_buf);
    call_release(read_op);
    CHECK(rh.refs == 1);
    call_release(rx_buf);

    /* Connected-state rejection on ConnectAsync & honest E_NOTIMPL on UpgradeToSslAsync. */
    void *dummy_op = sentinel;
    CHECK(((com_connect_async_fn)vtbl_slot(stream_sock, 11))(stream_sock, NULL, NULL, &dummy_op)
          == HR_E_ILLEGAL_METHOD_CALL);
    CHECK(dummy_op == NULL);
    dummy_op = sentinel;
    CHECK(((com_upgrade_ssl_fn)vtbl_slot(stream_sock, 14))(stream_sock, 0, NULL, &dummy_op)
          == HR_E_NOTIMPL);
    CHECK(dummy_op == NULL);

    /* 5. IClosable::Close() closes the owned WinSock socket (peer sees EOF) & transitions to RO_E_CLOSED. */
    CHECK(((com_void_fn)vtbl_slot(closable, 6))(closable) == HR_S_OK);
    CHECK(((com_void_fn)vtbl_slot(closable, 6))(closable) == HR_S_OK);
    char eof_buf[4];
    CHECK(precv(acc, eof_buf, (int)sizeof(eof_buf), 0) == 0);
    CHECK(((com_put_u32_fn)vtbl_slot(ctrl, 7))(ctrl, 0u) == HR_RO_E_CLOSED);
    CHECK(((com_get_ptr_fn)vtbl_slot(out_stream, 7))(out_stream, &dummy_op) == HR_RO_E_CLOSED);

    call_release(in_stream);
    call_release(out_stream);
    call_release(ctrl);
    call_release(closable);
    call_release(stream_sock);
    CHECK(pclosesocket(acc) == 0);

    /* 6. IPv6 (::1) loopback + upper-32-bit garbage in sessionKeyLength + NULL host/service
     *    defaults + bidirectional IPv6 I/O + socket closure on final Release. */
    TEST_SOCKET cli6 = TEST_INVALID_SOCKET, acc6 = TEST_INVALID_SOCKET;
    uint16_t cp6 = 0, sp6 = 0;
    CHECK(make_loopback_pair_v6(psocket, pbind, plisten, pconnect, paccept, pgetsockname,
                                pclosesocket, &cli6, &acc6, &cp6, &sp6));
    void *sock6 = NULL;
    CHECK(pOrd1_64(cli6, 0x1234567800000000ULL, NULL, NULL, NULL, &sock6) == HR_S_OK);
    CHECK(sock6 != NULL);

    nodelay = 0;
    nodelay_len = (int)sizeof(nodelay);
    CHECK(pgetsockopt(cli6, TEST_IPPROTO_TCP, TEST_TCP_NODELAY, &nodelay, &nodelay_len) == 0);
    CHECK(nodelay != 0u);

    void *info6 = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(sock6, 7))(sock6, &info6) == HR_S_OK && info6 != NULL);
    void *la6 = NULL, *rh6 = NULL, *ra6 = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(info6, 6))(info6, &la6) == HR_S_OK && la6 != NULL);
    CHECK(((com_get_ptr_fn)vtbl_slot(info6, 8))(info6, &rh6) == HR_S_OK && rh6 != NULL);
    CHECK(((com_get_ptr_fn)vtbl_slot(info6, 9))(info6, &ra6) == HR_S_OK && ra6 != NULL);
    TEST_HSTRING h_la6 = NULL, h_rh6 = NULL, h_ra6 = NULL;
    CHECK(((com_get_hstr_fn)vtbl_slot(la6, 7))(la6, &h_la6) == HR_S_OK);
    CHECK(((com_get_hstr_fn)vtbl_slot(rh6, 7))(rh6, &h_rh6) == HR_S_OK);
    CHECK(((com_get_hstr_fn)vtbl_slot(ra6, 7))(ra6, &h_ra6) == HR_S_OK);
    CHECK(wcscmp(pWindowsGetStringRawBuffer(h_la6, NULL), L"::1") == 0);
    CHECK(wcscmp(pWindowsGetStringRawBuffer(h_ra6, NULL), L"::1") == 0);
    CHECK(wcscmp(pWindowsGetStringRawBuffer(h_rh6, NULL), L"::1") == 0);
    pWindowsDeleteString(h_la6);
    pWindowsDeleteString(h_rh6);
    pWindowsDeleteString(h_ra6);
    call_release(la6);
    call_release(rh6);
    call_release(ra6);

    WCHAR expected_cp6[16], expected_sp6[16];
    swprintf(expected_cp6, 16, L"%u", (unsigned)cp6);
    swprintf(expected_sp6, 16, L"%u", (unsigned)sp6);
    TEST_HSTRING h_lp6 = NULL, h_rs6 = NULL;
    CHECK(((com_get_hstr_fn)vtbl_slot(info6, 7))(info6, &h_lp6) == HR_S_OK);
    CHECK(((com_get_hstr_fn)vtbl_slot(info6, 10))(info6, &h_rs6) == HR_S_OK);
    CHECK(wcscmp(pWindowsGetStringRawBuffer(h_lp6, NULL), expected_cp6) == 0);
    CHECK(wcscmp(pWindowsGetStringRawBuffer(h_rs6, NULL), expected_sp6) == 0);
    pWindowsDeleteString(h_lp6);
    pWindowsDeleteString(h_rs6);

    void *key6 = sentinel;
    CHECK(((com_get_ptr_fn)vtbl_slot(info6, 15))(info6, &key6) == HR_S_OK);
    CHECK(key6 == NULL);

    void *in6 = NULL, *out6 = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(sock6, 8))(sock6, &in6) == HR_S_OK && in6 != NULL);
    CHECK(((com_get_ptr_fn)vtbl_slot(sock6, 9))(sock6, &out6) == HR_S_OK && out6 != NULL);

    const char v6_tx[] = "ipv6-tx";
    void *tx6_buf = create_winrt_buffer(pWindowsCreateString, pWindowsDeleteString,
                                        pDllGetActivationFactory, 16u);
    CHECK(tx6_buf != NULL);
    void *tx6_bba = NULL;
    CHECK(call_qi(tx6_buf, &G_IID_IBufferByteAccess, &tx6_bba) == HR_S_OK && tx6_bba != NULL);
    BYTE *tx6_ptr = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(tx6_bba, 3))(tx6_bba, (void **)&tx6_ptr) == HR_S_OK);
    memcpy(tx6_ptr, v6_tx, 7);
    call_release(tx6_bba);
    CHECK(((com_put_u32_fn)vtbl_slot(tx6_buf, 8))(tx6_buf, 7u) == HR_S_OK);

    void *w6_op = NULL;
    CHECK(((com_write_async_fn)vtbl_slot(out6, 6))(out6, tx6_buf, &w6_op) == HR_S_OK);
    uint32_t w6_written = 0;
    CHECK(((com_get_u32_fn)vtbl_slot(w6_op, 10))(w6_op, &w6_written) == HR_S_OK && w6_written == 7u);
    call_release(w6_op);
    call_release(tx6_buf);

    char v6_peer[16];
    uint32_t v6_got = 0;
    while (v6_got < 7u) {
        int n = precv(acc6, v6_peer + v6_got, (int)(7u - v6_got), 0);
        CHECK(n > 0);
        v6_got += (uint32_t)n;
    }
    CHECK(memcmp(v6_peer, v6_tx, 7) == 0);

    const char v6_rx[] = "ipv6-rx";
    CHECK(psend(acc6, v6_rx, 7, 0) == 7);
    CHECK(wait_readable(pselect, cli6));
    void *rx6_buf = create_winrt_buffer(pWindowsCreateString, pWindowsDeleteString,
                                        pDllGetActivationFactory, 16u);
    CHECK(rx6_buf != NULL);
    void *r6_op = NULL;
    CHECK(((com_read_async_fn)vtbl_slot(in6, 6))(in6, rx6_buf, 16u, 1u, &r6_op) == HR_S_OK);
    void *r6_res = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(r6_op, 10))(r6_op, &r6_res) == HR_S_OK && r6_res == rx6_buf);
    uint32_t r6_len = 0;
    CHECK(((com_get_u32_fn)vtbl_slot(r6_res, 7))(r6_res, &r6_len) == HR_S_OK && r6_len == 7u);
    void *rx6_bba = NULL;
    CHECK(call_qi(r6_res, &G_IID_IBufferByteAccess, &rx6_bba) == HR_S_OK);
    BYTE *rx6_ptr = NULL;
    CHECK(((com_get_ptr_fn)vtbl_slot(rx6_bba, 3))(rx6_bba, (void **)&rx6_ptr) == HR_S_OK);
    CHECK(memcmp(rx6_ptr, v6_rx, 7) == 0);
    call_release(rx6_bba);
    call_release(r6_res);
    call_release(r6_op);
    call_release(rx6_buf);

    call_release(in6);
    call_release(out6);
    call_release(info6);
    call_release(sock6);
    CHECK(precv(acc6, eof_buf, (int)sizeof(eof_buf), 0) == 0);
    CHECK(pclosesocket(acc6) == 0);

    CHECK(pWSACleanup() == 0);
    CHECK(VirtualFree(noaccess, 0, MEM_RELEASE));
    CHECK(VirtualFree(readonly, 0, MEM_RELEASE));
    CHECK(VirtualFree(rw_page, 0, MEM_RELEASE));

    puts("PASS zero_windows_networking_retail");
    return 0;
}
