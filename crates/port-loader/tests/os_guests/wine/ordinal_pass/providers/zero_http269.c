// Dynamic Win64 guest regression for mf.dll!MFCreateHttpSchemePlugin and
// mf.dll!MFCreateSecureHttpSchemePlugin:
//   - Genuine guest-local loopback HTTP/1.1 (ws2_32) and HTTPS/TLS (ws2_32 +
//     crypt32 PFXImportCertStore + secur32 Schannel AcceptSecurityContext /
//     DecryptMessage / EncryptMessage), zero external network access.
//   - Strict default WebPKI certificate validation on HTTPS plus authentic
//     MFNETSOURCE_SSLCERTIFICATE_MANAGER / IMFSSLCertificateManager override
//     (GetCertificatePolicy + OnServerCertificate inspecting exact server DER).
//   - IMFByteStream (read-only capabilities, exact payload, Content-Type,
//     Effective URL, Last-Modified FILETIME blob, absent Origin Name) and
//     IMFMediaSource resolution (WAV) for both HTTP and HTTPS.
//   - Negative & adversarial coverage: NULL/guard-page/unaligned/aliasing
//     parameters, wrong schemes, external hosts, remote redirect & HTTPS->HTTP
//     downgrade rejection, HTTP error status mapping, cross-instance End/Cancel,
//     and hostile callback reentry.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define PAGE_STRIDE 0x4000u
#define MF_VERSION_VAL 0x00020070u

#define MF_RESOLUTION_MEDIASOURCE_VAL 0x00000001u
#define MF_RESOLUTION_BYTESTREAM_VAL  0x00000002u
#define MF_RESOLUTION_IGNORE_EXT_VAL  0x00000010u
#define MF_RESOLUTION_KEEP_ALIVE_VAL  0x00000020u
#define MF_RESOLUTION_WRITE_VAL       0x00020000u

#define MF_OBJECT_MEDIASOURCE_VAL 0u
#define MF_OBJECT_BYTESTREAM_VAL  1u
#define MF_OBJECT_INVALID_VAL     2u

#define MFBYTESTREAM_IS_READABLE_VAL 0x00000001u
#define MFBYTESTREAM_IS_WRITABLE_VAL 0x00000002u
#define MFBYTESTREAM_IS_SEEKABLE_VAL 0x00000004u

#define HR_OK                         ((HRESULT)0x00000000L)
#define HR_NOTIMPL                    ((HRESULT)0x80004001L)
#define HR_NOINTERFACE                ((HRESULT)0x80004002L)
#define HR_POINTER                    ((HRESULT)0x80004003L)
#define HR_ACCESSDENIED               ((HRESULT)0x80070005L)
#define HR_INVALIDARG                 ((HRESULT)0x80070057L)
#define HR_WINHTTP_INVALID_CA         ((HRESULT)0x80072F0DL)
#define HR_NS_FILE_NOT_FOUND          ((HRESULT)0xC00D001AL)
#define HR_NS_CONNECTION_FAILURE      ((HRESULT)0xC00D0029L)
#define HR_MF_UNEXPECTED              ((HRESULT)0xC00D36BBL)
#define HR_MF_UNSUPPORTED_SCHEME      ((HRESULT)0xC00D36C3L)
#define HR_MF_ATTRIBUTENOTFOUND       ((HRESULT)0xC00D36E6L)
#define HR_MF_MUTUALLY_EXCLUSIVE      ((HRESULT)0xC00D36F1L)

// Minimal Winsock2 Win64 ABI definitions (loaded dynamically from ws2_32.dll).
typedef uintptr_t G_SOCKET;
#define G_INVALID_SOCKET ((G_SOCKET)(~(uintptr_t)0))
#define G_AF_INET        2
#define G_SOCK_STREAM    1
#define G_IPPROTO_TCP    6

typedef struct G_SOCKADDR_IN {
    uint16_t sin_family;
    uint16_t sin_port;
    uint8_t  sin_addr[4];
    uint8_t  sin_zero[8];
} G_SOCKADDR_IN;

typedef int      (WINAPI *PFN_WSAStartup)(WORD, void *);
typedef int      (WINAPI *PFN_WSACleanup)(void);
typedef G_SOCKET (WINAPI *PFN_socket)(int, int, int);
typedef int      (WINAPI *PFN_bind)(G_SOCKET, const void *, int);
typedef int      (WINAPI *PFN_listen)(G_SOCKET, int);
typedef G_SOCKET (WINAPI *PFN_accept)(G_SOCKET, void *, int *);
typedef int      (WINAPI *PFN_connect)(G_SOCKET, const void *, int);
typedef int      (WINAPI *PFN_getsockname)(G_SOCKET, void *, int *);
typedef int      (WINAPI *PFN_recv)(G_SOCKET, char *, int, int);
typedef int      (WINAPI *PFN_send)(G_SOCKET, const char *, int, int);
typedef int      (WINAPI *PFN_closesocket)(G_SOCKET);

typedef struct Ws2Api {
    PFN_WSAStartup  WSAStartup;
    PFN_WSACleanup  WSACleanup;
    PFN_socket      socket;
    PFN_bind        bind;
    PFN_listen      listen;
    PFN_accept      accept;
    PFN_connect     connect;
    PFN_getsockname getsockname;
    PFN_recv        recv;
    PFN_send        send;
    PFN_closesocket closesocket;
} Ws2Api;

// Minimal Crypt32 & Schannel Win64 ABI definitions.
typedef struct G_CRYPT_DATA_BLOB {
    DWORD cbData;
    BYTE *pbData;
} G_CRYPT_DATA_BLOB;

typedef struct G_SecHandle {
    uintptr_t dwLower;
    uintptr_t dwUpper;
} G_SecHandle;

typedef struct G_SecBuffer {
    uint32_t cbBuffer;
    uint32_t BufferType;
    void    *pvBuffer;
} G_SecBuffer;

typedef struct G_SecBufferDesc {
    uint32_t     ulVersion;
    uint32_t     cBuffers;
    G_SecBuffer *pBuffers;
} G_SecBufferDesc;

typedef struct G_SecPkgContext_StreamSizes {
    uint32_t cbHeader;
    uint32_t cbTrailer;
    uint32_t cbMaximumMessage;
    uint32_t cBuffers;
    uint32_t cbBlockSize;
} G_SecPkgContext_StreamSizes;

#define G_SEC_E_OK                  ((LONG)0x00000000L)
#define G_SEC_I_CONTINUE_NEEDED     ((LONG)0x00090312L)
#define G_SEC_E_INCOMPLETE_MESSAGE  ((LONG)0x80090318L)
#define G_SECPKG_CRED_INBOUND       1u
#define G_SCHANNEL_CRED_VERSION     4u
#define G_ASC_REQ_STREAM            0x00010000u
#define G_ASC_REQ_CONFIDENTIALITY   0x00000010u
#define G_ASC_REQ_EXTENDED_ERROR    0x00008000u
#define G_SECBUFFER_EMPTY           0u
#define G_SECBUFFER_DATA            1u
#define G_SECBUFFER_TOKEN           2u
#define G_SECBUFFER_EXTRA           5u
#define G_SECBUFFER_STREAM_TRAILER  6u
#define G_SECBUFFER_STREAM_HEADER   7u
#define G_SECPKG_ATTR_STREAM_SIZES  4u

typedef void * (WINAPI *PFN_PFXImportCertStore)(const G_CRYPT_DATA_BLOB *, LPCWSTR, DWORD);
typedef const void * (WINAPI *PFN_CertEnumCertificatesInStore)(void *, const void *);
typedef BOOL   (WINAPI *PFN_CertFreeCertificateContext)(const void *);
typedef BOOL   (WINAPI *PFN_CertCloseStore)(void *, DWORD);

typedef LONG (WINAPI *PFN_AcquireCredentialsHandleA)(
    const char *, const char *, uint32_t, void *, void *, void *, void *, G_SecHandle *, void *);
typedef LONG (WINAPI *PFN_AcceptSecurityContext)(
    G_SecHandle *, G_SecHandle *, G_SecBufferDesc *, uint32_t, uint32_t,
    G_SecHandle *, G_SecBufferDesc *, uint32_t *, void *);
typedef LONG (WINAPI *PFN_QueryContextAttributesA)(G_SecHandle *, uint32_t, void *);
typedef LONG (WINAPI *PFN_DecryptMessage)(G_SecHandle *, G_SecBufferDesc *, uint32_t, uint32_t *);
typedef LONG (WINAPI *PFN_EncryptMessage)(G_SecHandle *, uint32_t, G_SecBufferDesc *, uint32_t);
typedef LONG (WINAPI *PFN_DeleteSecurityContext)(G_SecHandle *);
typedef LONG (WINAPI *PFN_FreeCredentialsHandle)(G_SecHandle *);

typedef struct TlsApi {
    PFN_AcquireCredentialsHandleA AcquireCredentialsHandleA;
    PFN_AcceptSecurityContext     AcceptSecurityContext;
    PFN_QueryContextAttributesA   QueryContextAttributesA;
    PFN_DecryptMessage            DecryptMessage;
    PFN_EncryptMessage            EncryptMessage;
    PFN_DeleteSecurityContext     DeleteSecurityContext;
    PFN_FreeCredentialsHandle     FreeCredentialsHandle;
} TlsApi;

// MF & Propsys APIs.
typedef HRESULT (WINAPI *PFN_MFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PFN_MFShutdown)(void);
typedef HRESULT (WINAPI *PFN_MFCreateSchemePlugin)(const GUID *, void **);
typedef HRESULT (WINAPI *PFN_PSCreateMemoryPropertyStore)(const GUID *, void **);

typedef HRESULT (STDMETHODCALLTYPE *PFN_Slot0)(void *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_GetStringLength)(void *, const GUID *, UINT32 *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_GetString)(void *, const GUID *, LPWSTR, UINT32, UINT32 *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_GetBlobSize)(void *, const GUID *, UINT32 *);
typedef HRESULT (STDMETHODCALLTYPE *PFN_GetBlob)(void *, const GUID *, BYTE *, UINT32, UINT32 *);

typedef struct G_PROPERTYKEY {
    GUID  fmtid;
    DWORD pid;
} G_PROPERTYKEY;

typedef struct G_PROPVARIANT {
    uint16_t vt;
    uint16_t r1;
    uint16_t r2;
    uint16_t r3;
    uint64_t val0;
    uint64_t val1;
} G_PROPVARIANT;

#define G_VT_UNKNOWN 13u

static const GUID kIidUnknown = {
    0x00000000u, 0x0000u, 0x0000u,
    { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u }
};
static const GUID kIidMfAttributes = {
    0x2cd2d921u, 0xc447u, 0x44a7u,
    { 0xa1u, 0x3cu, 0x4au, 0xdau, 0xbfu, 0xc2u, 0x47u, 0xe3u }
};
static const GUID kIidMfAsyncCallback = {
    0xa27003cfu, 0x2354u, 0x4f2au,
    { 0x8du, 0x6au, 0xabu, 0x7cu, 0xffu, 0x15u, 0x43u, 0x7eu }
};
static const GUID kIidMfByteStream = {
    0xad4c1b00u, 0x4bf7u, 0x422fu,
    { 0x91u, 0x75u, 0x75u, 0x66u, 0x93u, 0xd9u, 0x13u, 0x0du }
};
static const GUID kIidMfSchemeHandler = {
    0x6d4c7b74u, 0x52a0u, 0x4bb7u,
    { 0xb0u, 0xdbu, 0x55u, 0xf2u, 0x9fu, 0x47u, 0xa6u, 0x68u }
};
static const GUID kIidMfMediaSource = {
    0x279a808du, 0xaec7u, 0x40c8u,
    { 0x9cu, 0x6bu, 0xa6u, 0xb4u, 0x92u, 0xc7u, 0x8au, 0x66u }
};
static const GUID kIidPropertyStore = {
    0x886d8eebu, 0x8cf2u, 0x4446u,
    { 0x8du, 0x02u, 0xcdu, 0xbau, 0x1du, 0xbdu, 0xcfu, 0x99u }
};
static const GUID kMfNetSourceSslCertMgr = {
    0x55e6cb27u, 0xe69bu, 0x4267u,
    { 0x94u, 0x0cu, 0x2du, 0x7eu, 0xc5u, 0xbbu, 0x8au, 0x0fu }
};
static const GUID kIidMfSslCertMgr = {
    0x61f7d887u, 0x1230u, 0x4a8bu,
    { 0xaeu, 0xbau, 0x8au, 0xd4u, 0x34u, 0xd1u, 0xa6u, 0x4du }
};
static const GUID kMfBytestreamOriginName = {
    0xfc358288u, 0x3cb6u, 0x460cu,
    { 0xa4u, 0x24u, 0xb6u, 0x68u, 0x12u, 0x60u, 0x37u, 0x5au }
};
static const GUID kMfBytestreamContentType = {
    0xfc358289u, 0x3cb6u, 0x460cu,
    { 0xa4u, 0x24u, 0xb6u, 0x68u, 0x12u, 0x60u, 0x37u, 0x5au }
};
static const GUID kMfBytestreamLastModified = {
    0xfc35828bu, 0x3cb6u, 0x460cu,
    { 0xa4u, 0x24u, 0xb6u, 0x68u, 0x12u, 0x60u, 0x37u, 0x5au }
};
static const GUID kMfBytestreamEffectiveUrl = {
    0x9afa0209u, 0x89d1u, 0x42afu,
    { 0x84u, 0x56u, 0x1du, 0xe6u, 0xb5u, 0x62u, 0xd6u, 0x91u }
};

// Deterministic 62-byte PCM WAV fixture.
static const BYTE kWavBytes[62] = {
    'R','I','F','F', 0x36,0x00,0x00,0x00, 'W','A','V','E',
    'J','U','N','K', 0x01,0x00,0x00,0x00, 'a', 0x00,
    'f','m','t',' ', 0x10,0x00,0x00,0x00,
    0x01,0x00, 0x01,0x00, 0x40,0x1F,0x00,0x00,
    0x80,0x3E,0x00,0x00, 0x02,0x00, 0x10,0x00,
    'd','a','t','a', 0x08,0x00,0x00,0x00,
    0x01,0x02,0x03,0x04,0x05,0x06,0x07,0x08
};

// Deterministic Ed25519 leaf cert (SAN=DNS:test.example.com, IP:127.0.0.1,
// valid 2020-01-01..2095-01-01) and matching PKCS#8 private key.
static const BYTE kTestLeafDer[] = {
    0x30,0x82,0x01,0x82,0x30,0x82,0x01,0x34,0xA0,0x03,0x02,0x01,0x02,0x02,0x02,0x10,
    0x01,0x30,0x05,0x06,0x03,0x2B,0x65,0x70,0x30,0x1E,0x31,0x1C,0x30,0x1A,0x06,0x03,
    0x55,0x04,0x03,0x0C,0x13,0x50,0x6F,0x72,0x74,0x46,0x61,0x63,0x74,0x6F,0x72,0x79,
    0x20,0x54,0x65,0x73,0x74,0x20,0x43,0x41,0x30,0x20,0x17,0x0D,0x32,0x30,0x30,0x31,
    0x30,0x31,0x30,0x30,0x30,0x30,0x30,0x30,0x5A,0x18,0x0F,0x32,0x30,0x39,0x35,0x30,
    0x31,0x30,0x31,0x30,0x30,0x30,0x30,0x30,0x30,0x5A,0x30,0x1B,0x31,0x19,0x30,0x17,
    0x06,0x03,0x55,0x04,0x03,0x0C,0x10,0x74,0x65,0x73,0x74,0x2E,0x65,0x78,0x61,0x6D,
    0x70,0x6C,0x65,0x2E,0x63,0x6F,0x6D,0x30,0x2A,0x30,0x05,0x06,0x03,0x2B,0x65,0x70,
    0x03,0x21,0x00,0x64,0x12,0x69,0x0A,0x76,0x96,0x67,0x9F,0x8D,0x7E,0x53,0xCE,0x59,
    0xA0,0x95,0x62,0x95,0xED,0xFE,0xBF,0xBA,0xD1,0xB8,0xCE,0x98,0x10,0x3C,0xE7,0xFE,
    0x3D,0x15,0x04,0xA3,0x81,0x96,0x30,0x81,0x93,0x30,0x09,0x06,0x03,0x55,0x1D,0x13,
    0x04,0x02,0x30,0x00,0x30,0x0E,0x06,0x03,0x55,0x1D,0x0F,0x01,0x01,0xFF,0x04,0x04,
    0x03,0x02,0x07,0x80,0x30,0x13,0x06,0x03,0x55,0x1D,0x25,0x04,0x0C,0x30,0x0A,0x06,
    0x08,0x2B,0x06,0x01,0x05,0x05,0x07,0x03,0x01,0x30,0x21,0x06,0x03,0x55,0x1D,0x11,
    0x04,0x1A,0x30,0x18,0x82,0x10,0x74,0x65,0x73,0x74,0x2E,0x65,0x78,0x61,0x6D,0x70,
    0x6C,0x65,0x2E,0x63,0x6F,0x6D,0x87,0x04,0x7F,0x00,0x00,0x01,0x30,0x1D,0x06,0x03,
    0x55,0x1D,0x0E,0x04,0x16,0x04,0x14,0x13,0xAF,0xD3,0x84,0xCA,0xC2,0x1E,0xC9,0x60,
    0x11,0xE3,0x10,0x7F,0x67,0x39,0x27,0xB5,0xCF,0x48,0x10,0x30,0x1F,0x06,0x03,0x55,
    0x1D,0x23,0x04,0x18,0x30,0x16,0x80,0x14,0xDE,0x3C,0xDD,0x00,0xB6,0xC3,0xE0,0x57,
    0x91,0xA7,0xBA,0x51,0x58,0xFA,0xD7,0xEC,0x4B,0x22,0x85,0x9C,0x30,0x05,0x06,0x03,
    0x2B,0x65,0x70,0x03,0x41,0x00,0x6E,0x85,0x65,0xC4,0x03,0x91,0xBC,0x68,0x8A,0x98,
    0xFD,0xC1,0xC0,0x3F,0x33,0xA2,0xEF,0x34,0x3F,0x39,0xB7,0x15,0x6B,0xFF,0xD3,0xEB,
    0xC9,0xB4,0xE1,0x7F,0xD7,0x3D,0x21,0xC1,0x27,0x5C,0xE9,0xE2,0xD5,0x0C,0xED,0xAF,
    0x45,0x39,0x22,0x06,0x8C,0x32,0x4C,0x68,0xFD,0xFB,0xF5,0x62,0xA9,0x6F,0x73,0x38,
    0xBA,0x01,0x47,0x14,0x74,0x03
};

static const BYTE kTestLeafKeyPkcs8[] = {
    0x30,0x2E,0x02,0x01,0x00,0x30,0x05,0x06,0x03,0x2B,0x65,0x70,0x04,0x22,0x04,0x20,
    0xA6,0xD8,0x4E,0xD4,0x73,0x80,0x73,0x52,0xB6,0x85,0x95,0x39,0xA7,0x4E,0x3C,0x72,
    0x3B,0x17,0xDC,0xB7,0x50,0x23,0xA5,0x51,0x8A,0x09,0x95,0x99,0xEB,0xE0,0x91,0x9A
};

// ============================================================================
// COM Interface Vtables & Guest Callbacks
// ============================================================================

typedef struct UnkVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
} UnkVtbl;

typedef struct UnkObj {
    const UnkVtbl *lpVtbl;
} UnkObj;

typedef struct SchemeHandlerVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *BeginCreateObject)(
        void *, LPCWSTR, DWORD, void *, void **, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndCreateObject)(void *, void *, DWORD *, void **);
    HRESULT (STDMETHODCALLTYPE *CancelObjectCreation)(void *, void *);
} SchemeHandlerVtbl;

typedef struct SchemeHandlerObj {
    const SchemeHandlerVtbl *lpVtbl;
} SchemeHandlerObj;

typedef struct ByteStreamVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetCapabilities)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetLength)(void *, uint64_t *);
    HRESULT (STDMETHODCALLTYPE *SetLength)(void *, uint64_t);
    HRESULT (STDMETHODCALLTYPE *GetCurrentPosition)(void *, uint64_t *);
    HRESULT (STDMETHODCALLTYPE *SetCurrentPosition)(void *, uint64_t);
    HRESULT (STDMETHODCALLTYPE *IsEndOfStream)(void *, BOOL *);
    HRESULT (STDMETHODCALLTYPE *Read)(void *, BYTE *, ULONG, ULONG *);
    HRESULT (STDMETHODCALLTYPE *BeginRead)(void *, BYTE *, ULONG, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndRead)(void *, void *, ULONG *);
    HRESULT (STDMETHODCALLTYPE *Write)(void *, const BYTE *, ULONG, ULONG *);
    HRESULT (STDMETHODCALLTYPE *BeginWrite)(void *, const BYTE *, ULONG, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndWrite)(void *, void *, ULONG *);
    HRESULT (STDMETHODCALLTYPE *Seek)(void *, DWORD, int64_t, DWORD, uint64_t *);
    HRESULT (STDMETHODCALLTYPE *Flush)(void *);
    HRESULT (STDMETHODCALLTYPE *Close)(void *);
} ByteStreamVtbl;

typedef struct ByteStreamObj {
    const ByteStreamVtbl *lpVtbl;
} ByteStreamObj;

typedef struct PropertyStoreVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetCount)(void *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetAt)(void *, DWORD, G_PROPERTYKEY *);
    HRESULT (STDMETHODCALLTYPE *GetValue)(void *, const G_PROPERTYKEY *, G_PROPVARIANT *);
    HRESULT (STDMETHODCALLTYPE *SetValue)(void *, const G_PROPERTYKEY *, const G_PROPVARIANT *);
    HRESULT (STDMETHODCALLTYPE *Commit)(void *);
} PropertyStoreVtbl;

typedef struct PropertyStoreObj {
    const PropertyStoreVtbl *lpVtbl;
} PropertyStoreObj;

typedef struct AsyncCallbackVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetParameters)(void *, DWORD *, DWORD *);
    HRESULT (STDMETHODCALLTYPE *Invoke)(void *, void *);
} AsyncCallbackVtbl;

typedef struct SslCertMgrVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const GUID *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetClientCertificate)(void *, LPCWSTR, BYTE **, DWORD *);
    HRESULT (STDMETHODCALLTYPE *BeginGetClientCertificate)(void *, LPCWSTR, void *, void *);
    HRESULT (STDMETHODCALLTYPE *EndGetClientCertificate)(void *, void *, BYTE **, DWORD *);
    HRESULT (STDMETHODCALLTYPE *GetCertificatePolicy)(void *, LPCWSTR, BOOL *, BOOL *);
    HRESULT (STDMETHODCALLTYPE *OnServerCertificate)(void *, LPCWSTR, BYTE *, DWORD, BOOL *);
} SslCertMgrVtbl;

static void *vslot(void *obj, size_t idx) {
    void **vtbl = *(void ***)obj;
    return vtbl[idx];
}

static uint16_t swap16(uint16_t v) {
    return (uint16_t)((v >> 8) | (v << 8));
}

// --- Async Capture Callback ---
typedef struct CaptureCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    HANDLE event;
    void *result;
} CaptureCallback;

static HRESULT STDMETHODCALLTYPE cap_qi(void *self, const GUID *riid, void **ppv) {
    CaptureCallback *cb = (CaptureCallback *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &kIidMfAsyncCallback, sizeof(GUID)) == 0) {
        InterlockedIncrement(&cb->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE cap_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((CaptureCallback *)self)->refs);
}
static ULONG STDMETHODCALLTYPE cap_release(void *self) {
    return (ULONG)InterlockedDecrement(&((CaptureCallback *)self)->refs);
}
static HRESULT STDMETHODCALLTYPE cap_params(void *self, DWORD *f, DWORD *q) {
    (void)self; (void)f; (void)q;
    return HR_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE cap_invoke(void *self, void *res) {
    CaptureCallback *cb = (CaptureCallback *)self;
    if (res) ((UnkObj *)res)->lpVtbl->AddRef(res);
    cb->result = res;
    SetEvent(cb->event);
    return HR_OK;
}
static const AsyncCallbackVtbl g_cap_vtbl = {
    cap_qi, cap_addref, cap_release, cap_params, cap_invoke
};

// --- Reentrant Callback (calls EndCreateObject inside Invoke) ---
typedef struct ReentrantCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    SchemeHandlerObj *handler;
    HANDLE event;
    HRESULT end_hr;
    DWORD kind;
    void *obj;
} ReentrantCallback;

static HRESULT STDMETHODCALLTYPE reen_qi(void *self, const GUID *riid, void **ppv) {
    ReentrantCallback *cb = (ReentrantCallback *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &kIidMfAsyncCallback, sizeof(GUID)) == 0) {
        InterlockedIncrement(&cb->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE reen_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((ReentrantCallback *)self)->refs);
}
static ULONG STDMETHODCALLTYPE reen_release(void *self) {
    return (ULONG)InterlockedDecrement(&((ReentrantCallback *)self)->refs);
}
static HRESULT STDMETHODCALLTYPE reen_invoke(void *self, void *res) {
    ReentrantCallback *cb = (ReentrantCallback *)self;
    cb->kind = MF_OBJECT_INVALID_VAL;
    cb->obj = NULL;
    cb->end_hr = cb->handler->lpVtbl->EndCreateObject(
        cb->handler, res, &cb->kind, &cb->obj);
    SetEvent(cb->event);
    return HR_OK;
}
static const AsyncCallbackVtbl g_reen_vtbl = {
    reen_qi, reen_addref, reen_release, cap_params, reen_invoke
};

// --- Hostile Callback (reentry mutations during AddRef / Invoke) ---
enum { HOSTILE_CORRUPT_VTBL = 1, HOSTILE_PROTECT_RO = 2, HOSTILE_RELEASE_OWNER = 3 };

typedef struct HostileCallback {
    const AsyncCallbackVtbl *lpVtbl;
    volatile LONG refs;
    int mode;
    void *target;
    HANDLE event;
} HostileCallback;

static HRESULT STDMETHODCALLTYPE host_qi(void *self, const GUID *riid, void **ppv) {
    HostileCallback *cb = (HostileCallback *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &kIidMfAsyncCallback, sizeof(GUID)) == 0) {
        InterlockedIncrement(&cb->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE host_addref(void *self) {
    HostileCallback *cb = (HostileCallback *)self;
    ULONG r = (ULONG)InterlockedIncrement(&cb->refs);
    if (cb->mode == HOSTILE_CORRUPT_VTBL) {
        cb->lpVtbl = (const AsyncCallbackVtbl *)cb->target;
    } else if (cb->mode == HOSTILE_PROTECT_RO) {
        DWORD old = 0;
        VirtualProtect(cb->target, PAGE_STRIDE, PAGE_READONLY, &old);
    } else if (cb->mode == HOSTILE_RELEASE_OWNER && cb->target) {
        SchemeHandlerObj *doomed = (SchemeHandlerObj *)cb->target;
        cb->target = NULL;
        doomed->lpVtbl->Release(doomed);
    }
    return r;
}
static ULONG STDMETHODCALLTYPE host_release(void *self) {
    return (ULONG)InterlockedDecrement(&((HostileCallback *)self)->refs);
}
static HRESULT STDMETHODCALLTYPE host_invoke(void *self, void *res) {
    HostileCallback *cb = (HostileCallback *)self;
    (void)res;
    if (cb->event) SetEvent(cb->event);
    return HR_OK;
}
static const AsyncCallbackVtbl g_host_vtbl = {
    host_qi, host_addref, host_release, cap_params, host_invoke
};

// --- Guest IMFSSLCertificateManager ---
typedef struct GuestSslMgr {
    const SslCertMgrVtbl *lpVtbl;
    volatile LONG refs;
    BOOL override_auto;
    BOOL accept_cert;
    volatile LONG policy_calls;
    volatile LONG cert_calls;
    volatile LONG cert_matched;
} GuestSslMgr;

static HRESULT STDMETHODCALLTYPE ssl_qi(void *self, const GUID *riid, void **ppv) {
    GuestSslMgr *m = (GuestSslMgr *)self;
    if (!ppv) return HR_POINTER;
    *ppv = NULL;
    if (!riid) return HR_POINTER;
    if (memcmp(riid, &kIidUnknown, sizeof(GUID)) == 0
        || memcmp(riid, &kIidMfSslCertMgr, sizeof(GUID)) == 0) {
        InterlockedIncrement(&m->refs);
        *ppv = self;
        return HR_OK;
    }
    return HR_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE ssl_addref(void *self) {
    return (ULONG)InterlockedIncrement(&((GuestSslMgr *)self)->refs);
}
static ULONG STDMETHODCALLTYPE ssl_release(void *self) {
    return (ULONG)InterlockedDecrement(&((GuestSslMgr *)self)->refs);
}
static HRESULT STDMETHODCALLTYPE ssl_get_cli(void *s, LPCWSTR u, BYTE **b, DWORD *c) {
    (void)s; (void)u; (void)b; (void)c;
    return HR_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE ssl_beg_cli(void *s, LPCWSTR u, void *cb, void *st) {
    (void)s; (void)u; (void)cb; (void)st;
    return HR_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE ssl_end_cli(void *s, void *r, BYTE **b, DWORD *c) {
    (void)s; (void)r; (void)b; (void)c;
    return HR_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE ssl_get_policy(
    void *self, LPCWSTR url, BOOL *pfOverride, BOOL *pfClient) {
    GuestSslMgr *m = (GuestSslMgr *)self;
    (void)url;
    InterlockedIncrement(&m->policy_calls);
    if (pfOverride) *pfOverride = m->override_auto;
    if (pfClient) *pfClient = FALSE;
    return HR_OK;
}
static HRESULT STDMETHODCALLTYPE ssl_on_cert(
    void *self, LPCWSTR url, BYTE *pbData, DWORD cbData, BOOL *pfIsGood) {
    GuestSslMgr *m = (GuestSslMgr *)self;
    (void)url;
    InterlockedIncrement(&m->cert_calls);
    BOOL matched = (pbData != NULL
        && cbData == (DWORD)sizeof(kTestLeafDer)
        && memcmp(pbData, kTestLeafDer, sizeof(kTestLeafDer)) == 0);
    if (matched) InterlockedIncrement(&m->cert_matched);
    if (pfIsGood) *pfIsGood = (m->accept_cert && matched) ? TRUE : FALSE;
    return HR_OK;
}
static const SslCertMgrVtbl g_ssl_vtbl = {
    ssl_qi, ssl_addref, ssl_release,
    ssl_get_cli, ssl_beg_cli, ssl_end_cli,
    ssl_get_policy, ssl_on_cert
};

// ============================================================================
// DER / PKCS#12 Builder (for guest-local Schannel TLS server cert+key)
// ============================================================================

static size_t der_write_len(BYTE *dst, size_t len) {
    if (len < 0x80u) {
        dst[0] = (BYTE)len;
        return 1u;
    } else if (len < 0x100u) {
        dst[0] = 0x81u;
        dst[1] = (BYTE)len;
        return 2u;
    } else {
        dst[0] = 0x82u;
        dst[1] = (BYTE)(len >> 8);
        dst[2] = (BYTE)(len & 0xFFu);
        return 3u;
    }
}

static size_t der_wrap(BYTE *dst, BYTE tag, const BYTE *val, size_t vlen) {
    dst[0] = tag;
    size_t lsz = der_write_len(dst + 1, vlen);
    memcpy(dst + 1 + lsz, val, vlen);
    return 1u + lsz + vlen;
}

static size_t build_test_pfx(BYTE *out_buf) {
    static const BYTE oid_data[] = { 0x2A,0x86,0x48,0x86,0xF7,0x0D,0x01,0x07,0x01 };
    static const BYTE oid_key_bag[] = { 0x2A,0x86,0x48,0x86,0xF7,0x0D,0x01,0x0C,0x0A,0x01,0x01 };
    static const BYTE oid_cert_bag[] = { 0x2A,0x86,0x48,0x86,0xF7,0x0D,0x01,0x0C,0x0A,0x01,0x03 };
    static const BYTE oid_x509[] = { 0x2A,0x86,0x48,0x86,0xF7,0x0D,0x01,0x09,0x16,0x01 };
    static const BYTE ver3[] = { 0x03 };

    BYTE b1[1024], b2[1024], b3[1024], b4[1024];
    size_t n1, n2, n3, n4;

    // keyBag: SEQUENCE { OID_KEY_BAG, [0] PKCS8 }
    n1 = der_wrap(b1, 0x06, oid_key_bag, sizeof(oid_key_bag));
    n1 += der_wrap(b1 + n1, 0xA0, kTestLeafKeyPkcs8, sizeof(kTestLeafKeyPkcs8));
    BYTE key_bag[128];
    size_t key_bag_len = der_wrap(key_bag, 0x30, b1, n1);

    // certBag: SEQUENCE { OID_CERT_BAG, [0] SEQUENCE { OID_X509, [0] OCTET_STRING(cert) } }
    n1 = der_wrap(b1, 0x04, kTestLeafDer, sizeof(kTestLeafDer));
    n2 = der_wrap(b2, 0xA0, b1, n1);
    n3 = der_wrap(b3, 0x06, oid_x509, sizeof(oid_x509));
    memcpy(b3 + n3, b2, n2);
    n3 += n2;
    n4 = der_wrap(b4, 0x30, b3, n3);
    n1 = der_wrap(b1, 0x06, oid_cert_bag, sizeof(oid_cert_bag));
    n1 += der_wrap(b1 + n1, 0xA0, b4, n4);
    BYTE cert_bag[640];
    size_t cert_bag_len = der_wrap(cert_bag, 0x30, b1, n1);

    // SafeContents: SEQUENCE { key_bag, cert_bag }
    memcpy(b1, key_bag, key_bag_len);
    memcpy(b1 + key_bag_len, cert_bag, cert_bag_len);
    n2 = der_wrap(b2, 0x30, b1, key_bag_len + cert_bag_len);

    // ContentInfo(OID_DATA, [0] OCTET_STRING(SafeContents))
    n3 = der_wrap(b3, 0x04, b2, n2);
    n4 = der_wrap(b4, 0xA0, b3, n3);
    n1 = der_wrap(b1, 0x06, oid_data, sizeof(oid_data));
    memcpy(b1 + n1, b4, n4);
    n1 += n4;
    n2 = der_wrap(b2, 0x30, b1, n1);

    // AuthenticatedSafe: SEQUENCE { ci_safe }
    n3 = der_wrap(b3, 0x30, b2, n2);

    // authSafe ContentInfo(OID_DATA, [0] OCTET_STRING(AuthenticatedSafe))
    n4 = der_wrap(b4, 0x04, b3, n3);
    n1 = der_wrap(b1, 0xA0, b4, n4);
    n2 = der_wrap(b2, 0x06, oid_data, sizeof(oid_data));
    memcpy(b2 + n2, b1, n1);
    n2 += n1;
    n3 = der_wrap(b3, 0x30, b2, n2);

    // PFX: SEQUENCE { INTEGER(3), authSafe }
    n1 = der_wrap(b1, 0x02, ver3, sizeof(ver3));
    memcpy(b1 + n1, b3, n3);
    n1 += n3;
    return der_wrap(out_buf, 0x30, b1, n1);
}

// ============================================================================
// Guest-Local Loopback HTTP & HTTPS Servers
// ============================================================================

static int send_all(const Ws2Api *ws, G_SOCKET sock, const BYTE *buf, size_t len) {
    size_t sent = 0;
    while (sent < len) {
        int n = ws->send(sock, (const char *)(buf + sent), (int)(len - sent), 0);
        if (n <= 0) return 0;
        sent += (size_t)n;
    }
    return 1;
}

typedef struct HttpServerCtx {
    const Ws2Api *ws;
    G_SOCKET listen_sock;
    int max_conns;
} HttpServerCtx;

static DWORD WINAPI plain_http_server_thread(void *arg) {
    HttpServerCtx *ctx = (HttpServerCtx *)arg;
    const Ws2Api *ws = ctx->ws;
    for (int i = 0; i < ctx->max_conns; ++i) {
        G_SOCKET cli = ws->accept(ctx->listen_sock, NULL, NULL);
        if (cli == G_INVALID_SOCKET) break;
        char req[2048];
        size_t req_len = 0;
        req[0] = '\0';
        while (req_len + 1 < sizeof(req) && strstr(req, "\r\n\r\n") == NULL) {
            int n = ws->recv(cli, req + req_len, (int)(sizeof(req) - 1 - req_len), 0);
            if (n <= 0) break;
            req_len += (size_t)n;
            req[req_len] = '\0';
        }
        if (req_len > 0) {
            if (strncmp(req, "GET /redir ", 11) == 0) {
                const char *r =
                    "HTTP/1.1 302 Found\r\nLocation: /clip.wav\r\n"
                    "Content-Length: 0\r\nConnection: close\r\n\r\n";
                send_all(ws, cli, (const BYTE *)r, strlen(r));
            } else if (strncmp(req, "GET /clip.wav ", 14) == 0) {
                const char *hdr =
                    "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\n"
                    "Last-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\n"
                    "Content-Length: 62\r\nConnection: close\r\n\r\n";
                send_all(ws, cli, (const BYTE *)hdr, strlen(hdr));
                send_all(ws, cli, kWavBytes, sizeof(kWavBytes));
            } else if (strncmp(req, "GET /chunked ", 13) == 0) {
                const char *r =
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-guest-chunked\r\n"
                    "Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                    "5\r\nHello\r\n6\r\n World\r\n0\r\n\r\n";
                send_all(ws, cli, (const BYTE *)r, strlen(r));
            } else if (strncmp(req, "GET /missing ", 13) == 0) {
                const char *r =
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                send_all(ws, cli, (const BYTE *)r, strlen(r));
            } else if (strncmp(req, "GET /denied ", 12) == 0) {
                const char *r =
                    "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                send_all(ws, cli, (const BYTE *)r, strlen(r));
            } else if (strncmp(req, "GET /escape ", 12) == 0) {
                const char *r =
                    "HTTP/1.1 302 Found\r\nLocation: http://outside.invalid/clip.wav\r\n"
                    "Content-Length: 0\r\nConnection: close\r\n\r\n";
                send_all(ws, cli, (const BYTE *)r, strlen(r));
            }
        }
        ws->closesocket(cli);
    }
    return 0;
}

typedef struct TlsServerCtx {
    const Ws2Api *ws;
    const TlsApi *tls;
    G_SOCKET listen_sock;
    G_SecHandle srv_cred;
    int max_conns;
} TlsServerCtx;

static DWORD WINAPI tls_http_server_thread(void *arg) {
    TlsServerCtx *ctx = (TlsServerCtx *)arg;
    const Ws2Api *ws = ctx->ws;
    const TlsApi *tls = ctx->tls;

    for (int i = 0; i < ctx->max_conns; ++i) {
        G_SOCKET cli = ws->accept(ctx->listen_sock, NULL, NULL);
        if (cli == G_INVALID_SOCKET) break;

        G_SecHandle srv_ctx = { 0, 0 };
        int started = 0;
        int hs_done = 0;
        int ok = 1;
        BYTE rx[16384];
        size_t rx_len = 0;
        int need_more = 1;

        while (!hs_done && ok) {
            if (rx_len == 0 || need_more) {
                if (rx_len >= sizeof(rx)) { ok = 0; break; }
                int n = ws->recv(cli, (char *)(rx + rx_len), (int)(sizeof(rx) - rx_len), 0);
                if (n <= 0) { ok = 0; break; }
                rx_len += (size_t)n;
                need_more = 0;
            }
            BYTE out_buf[8192];
            G_SecBuffer in_bufs[2] = {
                { (uint32_t)rx_len, G_SECBUFFER_TOKEN, rx },
                { 0u, G_SECBUFFER_EMPTY, NULL }
            };
            G_SecBufferDesc in_d = { 0u, 2u, in_bufs };
            G_SecBuffer out_b = { (uint32_t)sizeof(out_buf), G_SECBUFFER_TOKEN, out_buf };
            G_SecBufferDesc out_d = { 0u, 1u, &out_b };
            uint32_t attr = 0;
            LONG st = tls->AcceptSecurityContext(
                &ctx->srv_cred,
                started ? &srv_ctx : NULL,
                &in_d,
                G_ASC_REQ_STREAM | G_ASC_REQ_CONFIDENTIALITY | G_ASC_REQ_EXTENDED_ERROR,
                0u,
                &srv_ctx,
                &out_d,
                &attr,
                NULL);
            if (st == G_SEC_E_INCOMPLETE_MESSAGE) {
                need_more = 1;
                continue;
            }
            if (st != G_SEC_E_OK && st != G_SEC_I_CONTINUE_NEEDED) {
                ok = 0;
                break;
            }
            started = 1;
            if (out_b.cbBuffer > 0u) {
                if (!send_all(ws, cli, out_buf, out_b.cbBuffer)) {
                    ok = 0;
                    break;
                }
            }
            if (in_bufs[1].BufferType == G_SECBUFFER_EXTRA && in_bufs[1].cbBuffer > 0u) {
                size_t extra = in_bufs[1].cbBuffer;
                if (extra <= rx_len) {
                    memmove(rx, rx + (rx_len - extra), extra);
                    rx_len = extra;
                } else {
                    rx_len = 0;
                }
            } else {
                rx_len = 0;
            }
            if (st == G_SEC_E_OK) hs_done = 1;
        }

        if (ok && hs_done) {
            char plain[4096];
            size_t plain_len = 0;
            plain[0] = '\0';
            need_more = (rx_len == 0);
            while (strstr(plain, "\r\n\r\n") == NULL && plain_len + 1 < sizeof(plain)) {
                if (rx_len == 0 || need_more) {
                    if (rx_len >= sizeof(rx)) { ok = 0; break; }
                    int n = ws->recv(cli, (char *)(rx + rx_len), (int)(sizeof(rx) - rx_len), 0);
                    if (n <= 0) { ok = 0; break; }
                    rx_len += (size_t)n;
                    need_more = 0;
                }
                G_SecBuffer dec_bufs[4] = {
                    { (uint32_t)rx_len, G_SECBUFFER_DATA, rx },
                    { 0u, G_SECBUFFER_EMPTY, NULL },
                    { 0u, G_SECBUFFER_EMPTY, NULL },
                    { 0u, G_SECBUFFER_EMPTY, NULL }
                };
                G_SecBufferDesc dec_d = { 0u, 4u, dec_bufs };
                LONG ds = tls->DecryptMessage(&srv_ctx, &dec_d, 0u, NULL);
                if (ds == G_SEC_E_INCOMPLETE_MESSAGE) {
                    need_more = 1;
                    continue;
                }
                if (ds != G_SEC_E_OK) { ok = 0; break; }
                size_t extra_len = 0;
                const BYTE *extra_ptr = NULL;
                for (int b = 0; b < 4; ++b) {
                    if (dec_bufs[b].BufferType == G_SECBUFFER_DATA && dec_bufs[b].cbBuffer > 0u) {
                        size_t take = dec_bufs[b].cbBuffer;
                        if (take > sizeof(plain) - 1 - plain_len) {
                            take = sizeof(plain) - 1 - plain_len;
                        }
                        memcpy(plain + plain_len, dec_bufs[b].pvBuffer, take);
                        plain_len += take;
                        plain[plain_len] = '\0';
                    } else if (dec_bufs[b].BufferType == G_SECBUFFER_EXTRA && dec_bufs[b].cbBuffer > 0u) {
                        extra_ptr = (const BYTE *)dec_bufs[b].pvBuffer;
                        extra_len = dec_bufs[b].cbBuffer;
                    }
                }
                if (extra_ptr && extra_len > 0) {
                    memmove(rx, extra_ptr, extra_len);
                    rx_len = extra_len;
                } else {
                    rx_len = 0;
                }
            }

            if (ok && plain_len > 0) {
                BYTE resp[512];
                size_t resp_len = 0;
                if (strncmp(plain, "GET /downgrade ", 15) == 0) {
                    const char *r =
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:80/clip.wav\r\n"
                        "Content-Length: 0\r\nConnection: close\r\n\r\n";
                    resp_len = strlen(r);
                    memcpy(resp, r, resp_len);
                } else {
                    const char *hdr =
                        "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\n"
                        "Last-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\n"
                        "Content-Length: 62\r\nConnection: close\r\n\r\n";
                    size_t hlen = strlen(hdr);
                    memcpy(resp, hdr, hlen);
                    memcpy(resp + hlen, kWavBytes, sizeof(kWavBytes));
                    resp_len = hlen + sizeof(kWavBytes);
                }

                G_SecPkgContext_StreamSizes ss = { 5u, 64u, 16384u, 4u, 1u };
                tls->QueryContextAttributesA(&srv_ctx, G_SECPKG_ATTR_STREAM_SIZES, &ss);

                BYTE wire[1024];
                memcpy(wire + ss.cbHeader, resp, resp_len);
                G_SecBuffer enc_bufs[4] = {
                    { ss.cbHeader, G_SECBUFFER_STREAM_HEADER, wire },
                    { (uint32_t)resp_len, G_SECBUFFER_DATA, wire + ss.cbHeader },
                    { ss.cbTrailer, G_SECBUFFER_STREAM_TRAILER, wire + ss.cbHeader + resp_len },
                    { 0u, G_SECBUFFER_EMPTY, NULL }
                };
                G_SecBufferDesc enc_d = { 0u, 4u, enc_bufs };
                if (tls->EncryptMessage(&srv_ctx, 0u, &enc_d, 0u) == G_SEC_E_OK) {
                    size_t total = (size_t)enc_bufs[0].cbBuffer
                        + (size_t)enc_bufs[1].cbBuffer
                        + (size_t)enc_bufs[2].cbBuffer;
                    send_all(ws, cli, wire, total);
                }
            }
        }

        if (started) tls->DeleteSecurityContext(&srv_ctx);
        ws->closesocket(cli);
    }
    return 0;
}

static G_SOCKET bind_loopback_listener(const Ws2Api *ws, uint16_t *out_port) {
    G_SOCKET s = ws->socket(G_AF_INET, G_SOCK_STREAM, G_IPPROTO_TCP);
    if (s == G_INVALID_SOCKET) return G_INVALID_SOCKET;
    G_SOCKADDR_IN sa;
    memset(&sa, 0, sizeof(sa));
    sa.sin_family = G_AF_INET;
    sa.sin_addr[0] = 127;
    sa.sin_addr[3] = 1;
    if (ws->bind(s, &sa, (int)sizeof(sa)) != 0 || ws->listen(s, 8) != 0) {
        ws->closesocket(s);
        return G_INVALID_SOCKET;
    }
    G_SOCKADDR_IN bound;
    memset(&bound, 0, sizeof(bound));
    int blen = (int)sizeof(bound);
    if (ws->getsockname(s, &bound, &blen) != 0) {
        ws->closesocket(s);
        return G_INVALID_SOCKET;
    }
    *out_port = swap16(bound.sin_port);
    return s;
}

static PropertyStoreObj *make_ssl_props(
    PFN_PSCreateMemoryPropertyStore pCreateProps, GuestSslMgr *mgr) {
    void *ps_raw = NULL;
    if (pCreateProps(&kIidPropertyStore, &ps_raw) != HR_OK || !ps_raw) return NULL;
    PropertyStoreObj *ps = (PropertyStoreObj *)ps_raw;
    G_PROPERTYKEY key;
    key.fmtid = kMfNetSourceSslCertMgr;
    key.pid = 0;
    G_PROPVARIANT pv;
    memset(&pv, 0, sizeof(pv));
    pv.vt = G_VT_UNKNOWN;
    pv.val0 = (uint64_t)(uintptr_t)mgr;
    if (ps->lpVtbl->SetValue(ps, &key, &pv) != HR_OK) {
        ps->lpVtbl->Release(ps);
        return NULL;
    }
    return ps;
}

int main(void) {
    HMODULE mfplat = LoadLibraryW(L"mfplat.dll");
    HMODULE mf = LoadLibraryW(L"mf.dll");
    HMODULE propsys = LoadLibraryW(L"propsys.dll");
    HMODULE ws2 = LoadLibraryW(L"ws2_32.dll");
    HMODULE crypt32 = LoadLibraryW(L"crypt32.dll");
    HMODULE secur32 = LoadLibraryW(L"secur32.dll");
    CHECK(mfplat && mf && propsys && ws2 && crypt32 && secur32);

    PFN_MFStartup pMFStartup = (PFN_MFStartup)GetProcAddress(mfplat, "MFStartup");
    PFN_MFShutdown pMFShutdown = (PFN_MFShutdown)GetProcAddress(mfplat, "MFShutdown");
    PFN_MFCreateSchemePlugin pCreateHttp =
        (PFN_MFCreateSchemePlugin)GetProcAddress(mf, "MFCreateHttpSchemePlugin");
    PFN_MFCreateSchemePlugin pCreateSecureHttp =
        (PFN_MFCreateSchemePlugin)GetProcAddress(mf, "MFCreateSecureHttpSchemePlugin");
    PFN_PSCreateMemoryPropertyStore pCreateProps =
        (PFN_PSCreateMemoryPropertyStore)GetProcAddress(propsys, "PSCreateMemoryPropertyStore");
    CHECK(pMFStartup && pMFShutdown && pCreateHttp && pCreateSecureHttp && pCreateProps);

    Ws2Api ws;
    ws.WSAStartup  = (PFN_WSAStartup)GetProcAddress(ws2, "WSAStartup");
    ws.WSACleanup  = (PFN_WSACleanup)GetProcAddress(ws2, "WSACleanup");
    ws.socket      = (PFN_socket)GetProcAddress(ws2, "socket");
    ws.bind        = (PFN_bind)GetProcAddress(ws2, "bind");
    ws.listen      = (PFN_listen)GetProcAddress(ws2, "listen");
    ws.accept      = (PFN_accept)GetProcAddress(ws2, "accept");
    ws.connect     = (PFN_connect)GetProcAddress(ws2, "connect");
    ws.getsockname = (PFN_getsockname)GetProcAddress(ws2, "getsockname");
    ws.recv        = (PFN_recv)GetProcAddress(ws2, "recv");
    ws.send        = (PFN_send)GetProcAddress(ws2, "send");
    ws.closesocket = (PFN_closesocket)GetProcAddress(ws2, "closesocket");
    CHECK(ws.WSAStartup && ws.WSACleanup && ws.socket && ws.bind && ws.listen
        && ws.accept && ws.connect && ws.getsockname && ws.recv && ws.send && ws.closesocket);

    PFN_PFXImportCertStore pPFXImport =
        (PFN_PFXImportCertStore)GetProcAddress(crypt32, "PFXImportCertStore");
    PFN_CertEnumCertificatesInStore pCertEnum =
        (PFN_CertEnumCertificatesInStore)GetProcAddress(crypt32, "CertEnumCertificatesInStore");
    PFN_CertFreeCertificateContext pCertFree =
        (PFN_CertFreeCertificateContext)GetProcAddress(crypt32, "CertFreeCertificateContext");
    PFN_CertCloseStore pCertClose =
        (PFN_CertCloseStore)GetProcAddress(crypt32, "CertCloseStore");
    CHECK(pPFXImport && pCertEnum && pCertFree && pCertClose);

    TlsApi tls;
    tls.AcquireCredentialsHandleA =
        (PFN_AcquireCredentialsHandleA)GetProcAddress(secur32, "AcquireCredentialsHandleA");
    tls.AcceptSecurityContext =
        (PFN_AcceptSecurityContext)GetProcAddress(secur32, "AcceptSecurityContext");
    tls.QueryContextAttributesA =
        (PFN_QueryContextAttributesA)GetProcAddress(secur32, "QueryContextAttributesA");
    tls.DecryptMessage = (PFN_DecryptMessage)GetProcAddress(secur32, "DecryptMessage");
    tls.EncryptMessage = (PFN_EncryptMessage)GetProcAddress(secur32, "EncryptMessage");
    tls.DeleteSecurityContext =
        (PFN_DeleteSecurityContext)GetProcAddress(secur32, "DeleteSecurityContext");
    tls.FreeCredentialsHandle =
        (PFN_FreeCredentialsHandle)GetProcAddress(secur32, "FreeCredentialsHandle");
    CHECK(tls.AcquireCredentialsHandleA && tls.AcceptSecurityContext
        && tls.QueryContextAttributesA && tls.DecryptMessage && tls.EncryptMessage
        && tls.DeleteSecurityContext && tls.FreeCredentialsHandle);

    BYTE wsa_data[512];
    memset(wsa_data, 0, sizeof(wsa_data));
    CHECK(ws.WSAStartup(0x0202u, wsa_data) == 0);
    CHECK(pMFStartup(MF_VERSION_VAL, 0u) == HR_OK);

    // Guard pages (0x4000 stride).
    BYTE *pair = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair && ro_page);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    BYTE *noaccess = pair + PAGE_STRIDE;

    // ========================================================================
    // 1. Factory ABI, unaligned/canary, guard-page, self-alias QI checks
    // ========================================================================
    PFN_MFCreateSchemePlugin factories[2] = { pCreateHttp, pCreateSecureHttp };
    for (int f = 0; f < 2; ++f) {
        PFN_MFCreateSchemePlugin fn = factories[f];
        CHECK(fn(&kIidMfSchemeHandler, NULL) == HR_INVALIDARG);
        CHECK(fn(&kIidMfSchemeHandler, (void **)ro_page) == HR_POINTER);
        CHECK(fn(&kIidMfSchemeHandler, (void **)(noaccess - 4)) == HR_POINTER);

        void *out = (void *)(uintptr_t)0x1234u;
        CHECK(fn(NULL, &out) == HR_POINTER && out == NULL);
        out = (void *)(uintptr_t)0x1234u;
        CHECK(fn((const GUID *)(noaccess - 8), &out) == HR_POINTER && out == NULL);
        out = (void *)(uintptr_t)0x1234u;
        CHECK(fn(&kIidMfAttributes, &out) == HR_NOINTERFACE && out == NULL);

        BYTE iid_raw[18];
        memset(iid_raw, 0xAA, sizeof(iid_raw));
        memcpy(iid_raw + 1, &kIidMfSchemeHandler, sizeof(GUID));
        BYTE out_raw[10];
        memset(out_raw, 0xCC, sizeof(out_raw));
        CHECK(fn((const GUID *)(iid_raw + 1), (void **)(out_raw + 1)) == HR_OK);
        CHECK(out_raw[0] == 0xCCu && out_raw[9] == 0xCCu);
        void *h_raw = NULL;
        memcpy(&h_raw, out_raw + 1, sizeof(void *));
        CHECK(h_raw != NULL);
        SchemeHandlerObj *h = (SchemeHandlerObj *)h_raw;

        // Self-alias QueryInterface (riid == ppv)
        BYTE alias[18];
        memset(alias, 0x55, sizeof(alias));
        memcpy(alias + 1, &kIidUnknown, sizeof(GUID));
        CHECK(h->lpVtbl->QueryInterface(h, (const GUID *)(alias + 1), (void **)(alias + 1)) == HR_OK);
        void *unk = NULL;
        memcpy(&unk, alias + 1, sizeof(void *));
        CHECK(unk == h_raw);
        CHECK(((UnkObj *)unk)->lpVtbl->Release(unk) == 1u);
        CHECK(h->lpVtbl->Release(h) == 0u);
    }

    // ========================================================================
    // 2. Guest-local HTTP loopback server + MFCreateHttpSchemePlugin
    // ========================================================================
    uint16_t http_port = 0;
    G_SOCKET http_listen = bind_loopback_listener(&ws, &http_port);
    CHECK(http_listen != G_INVALID_SOCKET && http_port != 0);

    // 7 requests: /redir -> /clip.wav (2), /chunked (1), /clip.wav mediasource (1),
    // /missing (1), /denied (1), /escape (1), plus 1 hostile-owner /clip.wav = 8.
    HttpServerCtx http_srv_ctx = { &ws, http_listen, 8 };
    HANDLE http_thread = CreateThread(NULL, 0, plain_http_server_thread, &http_srv_ctx, 0, NULL);
    CHECK(http_thread != NULL);

    void *http_h_raw = NULL, *http_other_raw = NULL;
    CHECK(pCreateHttp(&kIidMfSchemeHandler, &http_h_raw) == HR_OK && http_h_raw != NULL);
    CHECK(pCreateHttp(&kIidMfSchemeHandler, &http_other_raw) == HR_OK && http_other_raw != NULL);
    SchemeHandlerObj *http_h = (SchemeHandlerObj *)http_h_raw;
    SchemeHandlerObj *http_other = (SchemeHandlerObj *)http_other_raw;

    CaptureCallback cap_cb;
    cap_cb.lpVtbl = &g_cap_vtbl;
    cap_cb.refs = 1;
    cap_cb.event = CreateEventW(NULL, FALSE, FALSE, NULL);
    cap_cb.result = NULL;
    CHECK(cap_cb.event != NULL);

    // Negative synchronous checks on HttpSchemePlugin.
    wchar_t http_wav_url[128], http_redir_url[128], http_chunk_url[128];
    wchar_t http_miss_url[128], http_deny_url[128], http_esc_url[128];
    swprintf(http_wav_url, 128, L"http://127.0.0.1:%u/clip.wav", (unsigned)http_port);
    swprintf(http_redir_url, 128, L"http://127.0.0.1:%u/redir", (unsigned)http_port);
    swprintf(http_chunk_url, 128, L"httpd://127.0.0.1:%u/chunked", (unsigned)http_port);
    swprintf(http_miss_url, 128, L"http://127.0.0.1:%u/missing", (unsigned)http_port);
    swprintf(http_deny_url, 128, L"http://127.0.0.1:%u/denied", (unsigned)http_port);
    swprintf(http_esc_url, 128, L"http://127.0.0.1:%u/escape", (unsigned)http_port);

    void *cookie_tmp = (void *)(uintptr_t)0x99u;
    CHECK(http_h->lpVtbl->BeginCreateObject(
        http_h, NULL, MF_RESOLUTION_BYTESTREAM_VAL, NULL, &cookie_tmp, &cap_cb, NULL) == HR_POINTER);
    CHECK(cookie_tmp == NULL);
    CHECK(http_h->lpVtbl->BeginCreateObject(
        http_h, http_wav_url, MF_RESOLUTION_BYTESTREAM_VAL, NULL, NULL, NULL, NULL) == HR_POINTER);
    CHECK(http_h->lpVtbl->BeginCreateObject(
        http_h, http_wav_url, MF_RESOLUTION_BYTESTREAM_VAL | MF_RESOLUTION_MEDIASOURCE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_MUTUALLY_EXCLUSIVE);
    CHECK(http_h->lpVtbl->BeginCreateObject(
        http_h, http_wav_url, MF_RESOLUTION_IGNORE_EXT_VAL | MF_RESOLUTION_KEEP_ALIVE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_MUTUALLY_EXCLUSIVE);
    CHECK(http_h->lpVtbl->BeginCreateObject(
        http_h, http_wav_url, MF_RESOLUTION_BYTESTREAM_VAL | MF_RESOLUTION_WRITE_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_INVALIDARG);
    CHECK(http_h->lpVtbl->BeginCreateObject(
        http_h, L"https://127.0.0.1:443/clip.wav", MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_UNSUPPORTED_SCHEME);
    CHECK(http_h->lpVtbl->BeginCreateObject(
        http_h, L"file:///C:/clip.wav", MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_UNSUPPORTED_SCHEME);
    CHECK(http_h->lpVtbl->BeginCreateObject(
        http_h, L"http://example.invalid/clip.wav", MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_UNSUPPORTED_SCHEME);
    CHECK(http_h->lpVtbl->CancelObjectCreation(http_h, NULL) == HR_POINTER);

    // 2a. Redirect /redir -> /clip.wav as IMFByteStream + attributes + read-only caps.
    void *cookie_obj = NULL;
    CHECK(http_h->lpVtbl->BeginCreateObject(
        http_h, http_redir_url, MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, &cookie_obj, &cap_cb, NULL) == HR_OK);
    CHECK(cookie_obj != NULL);
    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    CHECK(cap_cb.result != NULL);
    void *res1 = cap_cb.result;
    cap_cb.result = NULL;

    // Cross-instance EndCreateObject & CancelObjectCreation + overlapping outs.
    DWORD kind = MF_OBJECT_INVALID_VAL;
    void *obj = NULL;
    CHECK(http_other->lpVtbl->EndCreateObject(http_other, res1, &kind, &obj) == HR_MF_UNEXPECTED);
    CHECK(http_other->lpVtbl->CancelObjectCreation(http_other, cookie_obj) == HR_MF_UNEXPECTED);
    CHECK(http_h->lpVtbl->CancelObjectCreation(http_h, cookie_obj) == HR_MF_UNEXPECTED);
    {
        BYTE ov[16];
        CHECK(http_h->lpVtbl->EndCreateObject(
            http_h, res1, (DWORD *)ov, (void **)(ov + 2)) == HR_INVALIDARG);
    }

    CHECK(http_h->lpVtbl->EndCreateObject(http_h, res1, &kind, &obj) == HR_OK);
    CHECK(kind == MF_OBJECT_BYTESTREAM_VAL && obj != NULL);
    // Second EndCreateObject fails with MF_E_UNEXPECTED and resets its own out-params.
    DWORD dup_kind = MF_OBJECT_BYTESTREAM_VAL;
    void *dup_obj = (void *)(uintptr_t)0x1234u;
    CHECK(http_h->lpVtbl->EndCreateObject(http_h, res1, &dup_kind, &dup_obj) == HR_MF_UNEXPECTED);
    CHECK(dup_kind == MF_OBJECT_INVALID_VAL && dup_obj == NULL);
    ((UnkObj *)cookie_obj)->lpVtbl->Release(cookie_obj);
    ((UnkObj *)res1)->lpVtbl->Release(res1);

    // Inspect IMFByteStream capabilities, read-only Write rejection, payload, IMFAttributes.
    void *bs_raw = NULL;
    CHECK(((UnkObj *)obj)->lpVtbl->QueryInterface(obj, &kIidMfByteStream, &bs_raw) == HR_OK);
    ByteStreamObj *bs = (ByteStreamObj *)bs_raw;
    DWORD caps = 0;
    CHECK(bs->lpVtbl->GetCapabilities(bs, &caps) == HR_OK);
    CHECK((caps & MFBYTESTREAM_IS_READABLE_VAL) != 0u);
    CHECK((caps & MFBYTESTREAM_IS_SEEKABLE_VAL) != 0u);
    CHECK((caps & MFBYTESTREAM_IS_WRITABLE_VAL) == 0u);
    uint64_t bs_len = 0;
    CHECK(bs->lpVtbl->GetLength(bs, &bs_len) == HR_OK && bs_len == sizeof(kWavBytes));
    BYTE got_wav[62];
    ULONG got_n = 0;
    CHECK(bs->lpVtbl->Read(bs, got_wav, (ULONG)sizeof(got_wav), &got_n) == HR_OK);
    CHECK(got_n == (ULONG)sizeof(kWavBytes) && memcmp(got_wav, kWavBytes, sizeof(kWavBytes)) == 0);
    ULONG wr_n = 0;
    CHECK(bs->lpVtbl->Write(bs, kWavBytes, 4u, &wr_n) < 0);

    void *attrs = NULL;
    CHECK(bs->lpVtbl->QueryInterface(bs, &kIidMfAttributes, &attrs) == HR_OK && attrs != NULL);
    UINT32 slen = 0;
    wchar_t sval[256];
    UINT32 swr = 0;
    CHECK(((PFN_GetStringLength)vslot(attrs, 11))(attrs, &kMfBytestreamEffectiveUrl, &slen) == HR_OK);
    CHECK(((PFN_GetString)vslot(attrs, 12))(attrs, &kMfBytestreamEffectiveUrl, sval, 256u, &swr) == HR_OK);
    CHECK(wcscmp(sval, http_wav_url) == 0);
    CHECK(((PFN_GetString)vslot(attrs, 12))(attrs, &kMfBytestreamContentType, sval, 256u, &swr) == HR_OK);
    CHECK(wcscmp(sval, L"audio/wav") == 0);
    CHECK(((PFN_GetStringLength)vslot(attrs, 11))(attrs, &kMfBytestreamOriginName, &slen)
        == HR_MF_ATTRIBUTENOTFOUND);
    UINT32 lm_sz = 0;
    BYTE lm_blob[8];
    CHECK(((PFN_GetBlobSize)vslot(attrs, 14))(attrs, &kMfBytestreamLastModified, &lm_sz) == HR_OK
        && lm_sz == 8u);
    CHECK(((PFN_GetBlob)vslot(attrs, 15))(attrs, &kMfBytestreamLastModified, lm_blob, 8u, &lm_sz) == HR_OK);
    ((UnkObj *)attrs)->lpVtbl->Release(attrs);
    bs->lpVtbl->Release(bs);
    ((UnkObj *)obj)->lpVtbl->Release(obj);

    // 2b. Chunked response over httpd:// scheme normalization.
    CHECK(http_h->lpVtbl->BeginCreateObject(
        http_h, http_chunk_url, MF_RESOLUTION_BYTESTREAM_VAL, NULL, NULL, &cap_cb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    res1 = cap_cb.result; cap_cb.result = NULL;
    CHECK(http_h->lpVtbl->EndCreateObject(http_h, res1, &kind, &obj) == HR_OK);
    CHECK(kind == MF_OBJECT_BYTESTREAM_VAL && obj != NULL);
    ((UnkObj *)res1)->lpVtbl->Release(res1);
    CHECK(((UnkObj *)obj)->lpVtbl->QueryInterface(obj, &kIidMfByteStream, &bs_raw) == HR_OK);
    bs = (ByteStreamObj *)bs_raw;
    BYTE chunk_got[16];
    got_n = 0;
    CHECK(bs->lpVtbl->Read(bs, chunk_got, 11u, &got_n) == HR_OK);
    CHECK(got_n == 11u && memcmp(chunk_got, "Hello World", 11u) == 0);
    bs->lpVtbl->Release(bs);
    ((UnkObj *)obj)->lpVtbl->Release(obj);

    // 2c. Reentrant EndCreateObject inside Invoke resolving WAV to IMFMediaSource.
    ReentrantCallback rcb;
    rcb.lpVtbl = &g_reen_vtbl;
    rcb.refs = 1;
    rcb.handler = http_h;
    rcb.event = CreateEventW(NULL, FALSE, FALSE, NULL);
    rcb.end_hr = HR_MF_UNEXPECTED;
    rcb.kind = MF_OBJECT_INVALID_VAL;
    rcb.obj = NULL;
    CHECK(rcb.event != NULL);
    CHECK(http_h->lpVtbl->BeginCreateObject(
        http_h, http_wav_url, MF_RESOLUTION_MEDIASOURCE_VAL, NULL, NULL, &rcb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(rcb.event, 5000u) == WAIT_OBJECT_0);
    CHECK(rcb.end_hr == HR_OK && rcb.kind == MF_OBJECT_MEDIASOURCE_VAL && rcb.obj != NULL);
    void *media_src = NULL;
    CHECK(((UnkObj *)rcb.obj)->lpVtbl->QueryInterface(rcb.obj, &kIidMfMediaSource, &media_src) == HR_OK
        && media_src != NULL);
    CHECK(((PFN_Slot0)vslot(media_src, 12))(media_src) == HR_OK); // Shutdown
    ((UnkObj *)media_src)->lpVtbl->Release(media_src);
    ((UnkObj *)rcb.obj)->lpVtbl->Release(rcb.obj);
    CloseHandle(rcb.event);

    // 2d. HTTP error mappings (404, 403) and remote redirect escape rejection.
    const wchar_t *err_urls[3] = { http_miss_url, http_deny_url, http_esc_url };
    const HRESULT err_hrs[3] = { HR_NS_FILE_NOT_FOUND, HR_ACCESSDENIED, HR_NS_CONNECTION_FAILURE };
    for (int i = 0; i < 3; ++i) {
        CHECK(http_h->lpVtbl->BeginCreateObject(
            http_h, err_urls[i], MF_RESOLUTION_BYTESTREAM_VAL, NULL, NULL, &cap_cb, NULL) == HR_OK);
        CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
        res1 = cap_cb.result; cap_cb.result = NULL;
        kind = MF_OBJECT_BYTESTREAM_VAL;
        obj = (void *)(uintptr_t)0x1234u;
        CHECK(http_h->lpVtbl->EndCreateObject(http_h, res1, &kind, &obj) == err_hrs[i]);
        CHECK(kind == MF_OBJECT_INVALID_VAL && obj == NULL);
        ((UnkObj *)res1)->lpVtbl->Release(res1);
    }

    // 2e. Hostile callback reentry checks.
    {
        HostileCallback h1 = { &g_host_vtbl, 1, HOSTILE_CORRUPT_VTBL, noaccess, NULL };
        CHECK(http_h->lpVtbl->BeginCreateObject(
            http_h, http_wav_url, MF_RESOLUTION_BYTESTREAM_VAL, NULL, NULL, &h1, NULL) == HR_POINTER);
        h1.lpVtbl = &g_host_vtbl;

        void *cookie_page = VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(cookie_page != NULL);
        HostileCallback h2 = { &g_host_vtbl, 1, HOSTILE_PROTECT_RO, cookie_page, NULL };
        CHECK(http_h->lpVtbl->BeginCreateObject(
            http_h, http_wav_url, MF_RESOLUTION_BYTESTREAM_VAL, NULL, (void **)cookie_page, &h2, NULL)
            == HR_POINTER);
        VirtualFree(cookie_page, 0u, MEM_RELEASE);

        void *doomed_raw = NULL;
        CHECK(pCreateHttp(&kIidMfSchemeHandler, &doomed_raw) == HR_OK && doomed_raw != NULL);
        SchemeHandlerObj *doomed = (SchemeHandlerObj *)doomed_raw;
        HostileCallback h3 = {
            &g_host_vtbl, 1, HOSTILE_RELEASE_OWNER, doomed, CreateEventW(NULL, FALSE, FALSE, NULL)
        };
        CHECK(h3.event != NULL);
        CHECK(doomed->lpVtbl->BeginCreateObject(
            doomed, http_wav_url, MF_RESOLUTION_BYTESTREAM_VAL, NULL, NULL, &h3, NULL) == HR_OK);
        CHECK(WaitForSingleObject(h3.event, 5000u) == WAIT_OBJECT_0);
        // Wait for worker thread to finish releasing its references to stack-allocated h3.
        for (int spin = 0; spin < 500 && InterlockedCompareExchange(&h3.refs, 1, 1) != 1; ++spin) {
            Sleep(10u);
        }
        CHECK(InterlockedCompareExchange(&h3.refs, 1, 1) == 1);
        CloseHandle(h3.event);
    }

    CHECK(WaitForSingleObject(http_thread, 5000u) == WAIT_OBJECT_0);
    CloseHandle(http_thread);
    ws.closesocket(http_listen);
    http_other->lpVtbl->Release(http_other);
    http_h->lpVtbl->Release(http_h);

    // ========================================================================
    // 3. Guest-local HTTPS (Schannel TLS) server + MFCreateSecureHttpSchemePlugin
    // ========================================================================
    BYTE pfx_bytes[1024];
    size_t pfx_len = build_test_pfx(pfx_bytes);
    CHECK(pfx_len > 0 && pfx_len < sizeof(pfx_bytes));
    G_CRYPT_DATA_BLOB pfx_blob = { (DWORD)pfx_len, pfx_bytes };
    void *pfx_store = pPFXImport(&pfx_blob, L"", 0u);
    CHECK(pfx_store != NULL);
    const void *srv_cert = pCertEnum(pfx_store, NULL);
    CHECK(srv_cert != NULL);

    BYTE sch_cred[0x50];
    memset(sch_cred, 0, sizeof(sch_cred));
    uint32_t ver = G_SCHANNEL_CRED_VERSION;
    uint32_t c_creds = 1u;
    const void *pa_cred[1] = { srv_cert };
    const void *const *pa_ptr = pa_cred;
    memcpy(sch_cred + 0x00, &ver, sizeof(ver));
    memcpy(sch_cred + 0x04, &c_creds, sizeof(c_creds));
    memcpy(sch_cred + 0x08, &pa_ptr, sizeof(pa_ptr));

    G_SecHandle srv_cred = { 0, 0 };
    CHECK(tls.AcquireCredentialsHandleA(
        NULL, "Microsoft Unified Security Protocol Provider", G_SECPKG_CRED_INBOUND,
        NULL, sch_cred, NULL, NULL, &srv_cred, NULL) == G_SEC_E_OK);

    uint16_t tls_port = 0;
    G_SOCKET tls_listen = bind_loopback_listener(&ws, &tls_port);
    CHECK(tls_listen != G_INVALID_SOCKET && tls_port != 0);

    // 5 HTTPS connections:
    //  1) default strict WebPKI (rejected)
    //  2) SSL cert mgr reject (*pfIsGood = FALSE)
    //  3) SSL cert mgr accept -> IMFByteStream
    //  4) SSL cert mgr accept -> httpsd:// IMFMediaSource
    //  5) SSL cert mgr accept -> /downgrade (rejected)
    TlsServerCtx tls_srv_ctx = { &ws, &tls, tls_listen, srv_cred, 5 };
    HANDLE tls_thread = CreateThread(NULL, 0, tls_http_server_thread, &tls_srv_ctx, 0, NULL);
    CHECK(tls_thread != NULL);

    void *sec_h_raw = NULL;
    CHECK(pCreateSecureHttp(&kIidMfSchemeHandler, &sec_h_raw) == HR_OK && sec_h_raw != NULL);
    SchemeHandlerObj *sec_h = (SchemeHandlerObj *)sec_h_raw;

    wchar_t https_wav_url[128], httpsd_wav_url[128], https_down_url[128];
    swprintf(https_wav_url, 128, L"https://127.0.0.1:%u/clip.wav", (unsigned)tls_port);
    swprintf(httpsd_wav_url, 128, L"httpsd://127.0.0.1:%u/clip.wav", (unsigned)tls_port);
    swprintf(https_down_url, 128, L"https://127.0.0.1:%u/downgrade", (unsigned)tls_port);

    // Negative scheme / host checks on SecureHttpSchemePlugin.
    CHECK(sec_h->lpVtbl->BeginCreateObject(
        sec_h, L"http://127.0.0.1:80/clip.wav", MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_UNSUPPORTED_SCHEME);
    CHECK(sec_h->lpVtbl->BeginCreateObject(
        sec_h, L"https://example.invalid/clip.wav", MF_RESOLUTION_BYTESTREAM_VAL,
        NULL, NULL, &cap_cb, NULL) == HR_MF_UNSUPPORTED_SCHEME);

    // 3a. Default strict WebPKI rejects self-signed loopback cert.
    CHECK(sec_h->lpVtbl->BeginCreateObject(
        sec_h, https_wav_url, MF_RESOLUTION_BYTESTREAM_VAL, NULL, NULL, &cap_cb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    res1 = cap_cb.result; cap_cb.result = NULL;
    CHECK(sec_h->lpVtbl->EndCreateObject(sec_h, res1, &kind, &obj) == HR_WINHTTP_INVALID_CA);
    CHECK(kind == MF_OBJECT_INVALID_VAL && obj == NULL);
    ((UnkObj *)res1)->lpVtbl->Release(res1);

    // 3b. IMFSSLCertificateManager returning *pfIsGood = FALSE rejects connection.
    GuestSslMgr rej_mgr = { &g_ssl_vtbl, 1, TRUE, FALSE, 0, 0, 0 };
    PropertyStoreObj *rej_props = make_ssl_props(pCreateProps, &rej_mgr);
    CHECK(rej_props != NULL);
    CHECK(sec_h->lpVtbl->BeginCreateObject(
        sec_h, https_wav_url, MF_RESOLUTION_BYTESTREAM_VAL, rej_props, NULL, &cap_cb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    res1 = cap_cb.result; cap_cb.result = NULL;
    CHECK(sec_h->lpVtbl->EndCreateObject(sec_h, res1, &kind, &obj) == HR_WINHTTP_INVALID_CA);
    CHECK(rej_mgr.policy_calls == 1 && rej_mgr.cert_calls == 1 && rej_mgr.cert_matched == 1);
    ((UnkObj *)res1)->lpVtbl->Release(res1);
    rej_props->lpVtbl->Release(rej_props);

    // 3c. IMFSSLCertificateManager verifying exact DER bytes -> IMFByteStream succeeds.
    GuestSslMgr ok_mgr = { &g_ssl_vtbl, 1, TRUE, TRUE, 0, 0, 0 };
    PropertyStoreObj *ok_props = make_ssl_props(pCreateProps, &ok_mgr);
    CHECK(ok_props != NULL);
    CHECK(sec_h->lpVtbl->BeginCreateObject(
        sec_h, https_wav_url, MF_RESOLUTION_BYTESTREAM_VAL, ok_props, NULL, &cap_cb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    res1 = cap_cb.result; cap_cb.result = NULL;
    CHECK(sec_h->lpVtbl->EndCreateObject(sec_h, res1, &kind, &obj) == HR_OK);
    CHECK(kind == MF_OBJECT_BYTESTREAM_VAL && obj != NULL);
    CHECK(ok_mgr.cert_matched == 1);
    ((UnkObj *)res1)->lpVtbl->Release(res1);

    CHECK(((UnkObj *)obj)->lpVtbl->QueryInterface(obj, &kIidMfByteStream, &bs_raw) == HR_OK);
    bs = (ByteStreamObj *)bs_raw;
    memset(got_wav, 0, sizeof(got_wav));
    got_n = 0;
    CHECK(bs->lpVtbl->Read(bs, got_wav, (ULONG)sizeof(got_wav), &got_n) == HR_OK);
    CHECK(got_n == (ULONG)sizeof(kWavBytes) && memcmp(got_wav, kWavBytes, sizeof(kWavBytes)) == 0);
    CHECK(bs->lpVtbl->QueryInterface(bs, &kIidMfAttributes, &attrs) == HR_OK && attrs != NULL);
    CHECK(((PFN_GetString)vslot(attrs, 12))(attrs, &kMfBytestreamEffectiveUrl, sval, 256u, &swr) == HR_OK);
    CHECK(wcscmp(sval, https_wav_url) == 0);
    ((UnkObj *)attrs)->lpVtbl->Release(attrs);
    bs->lpVtbl->Release(bs);
    ((UnkObj *)obj)->lpVtbl->Release(obj);

    // 3d. httpsd:// -> IMFMediaSource over TLS.
    CHECK(sec_h->lpVtbl->BeginCreateObject(
        sec_h, httpsd_wav_url, MF_RESOLUTION_MEDIASOURCE_VAL, ok_props, NULL, &cap_cb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    res1 = cap_cb.result; cap_cb.result = NULL;
    CHECK(sec_h->lpVtbl->EndCreateObject(sec_h, res1, &kind, &obj) == HR_OK);
    CHECK(kind == MF_OBJECT_MEDIASOURCE_VAL && obj != NULL);
    CHECK(ok_mgr.cert_matched == 2);
    ((UnkObj *)res1)->lpVtbl->Release(res1);
    media_src = NULL;
    CHECK(((UnkObj *)obj)->lpVtbl->QueryInterface(obj, &kIidMfMediaSource, &media_src) == HR_OK
        && media_src != NULL);
    CHECK(((PFN_Slot0)vslot(media_src, 12))(media_src) == HR_OK); // Shutdown
    ((UnkObj *)media_src)->lpVtbl->Release(media_src);
    ((UnkObj *)obj)->lpVtbl->Release(obj);

    // 3e. HTTPS -> HTTP downgrade redirect rejected with NS_E_CONNECTION_FAILURE.
    CHECK(sec_h->lpVtbl->BeginCreateObject(
        sec_h, https_down_url, MF_RESOLUTION_BYTESTREAM_VAL, ok_props, NULL, &cap_cb, NULL) == HR_OK);
    CHECK(WaitForSingleObject(cap_cb.event, 5000u) == WAIT_OBJECT_0);
    res1 = cap_cb.result; cap_cb.result = NULL;
    CHECK(sec_h->lpVtbl->EndCreateObject(sec_h, res1, &kind, &obj) == HR_NS_CONNECTION_FAILURE);
    ((UnkObj *)res1)->lpVtbl->Release(res1);

    CHECK(WaitForSingleObject(tls_thread, 5000u) == WAIT_OBJECT_0);
    CloseHandle(tls_thread);
    ws.closesocket(tls_listen);
    ok_props->lpVtbl->Release(ok_props);
    sec_h->lpVtbl->Release(sec_h);
    tls.FreeCredentialsHandle(&srv_cred);
    pCertFree(srv_cert);
    pCertClose(pfx_store, 0u);

    CloseHandle(cap_cb.event);
    VirtualFree(pair, 0u, MEM_RELEASE);
    VirtualFree(ro_page, 0u, MEM_RELEASE);
    CHECK(pMFShutdown() == HR_OK);
    ws.WSACleanup();
    puts("PASS zero_http269");
    return 0;
}
