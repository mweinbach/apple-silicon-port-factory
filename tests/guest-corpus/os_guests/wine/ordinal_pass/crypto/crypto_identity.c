// Guest identity snapshots, LSA ownership and package dispatch.
#undef _WIN32_WINNT
#include "check.h"
#include <ntsecapi.h>

typedef LONG (WINAPI *encode_fn)(LPCWSTR, LPCWSTR, LPCWSTR, void **);
typedef LONG (WINAPI *decode_fn)(void *, LPWSTR *, LPWSTR *, LPWSTR *);
typedef LONG (WINAPI *marshal_fn)(void *, ULONG *, BYTE **);
typedef LONG (WINAPI *unmarshal_fn)(ULONG, BYTE *, void **);
typedef void (WINAPI *release_fn)(void *);
typedef LONG (WINAPI *sign_fn)(void *, ULONG, void *, ULONG);
typedef LONG (WINAPI *connect_fn)(HANDLE *);
typedef LONG (WINAPI *close_fn)(HANDLE);
typedef LONG (WINAPI *lookup_fn)(HANDLE, LSA_STRING *, ULONG *);
typedef LONG (WINAPI *call_fn)(HANDLE, ULONG, void *, ULONG, void **, ULONG *, LONG *);
typedef LONG (WINAPI *enum_fn)(ULONG *, LUID **);
typedef LONG (WINAPI *data_fn)(LUID *, SECURITY_LOGON_SESSION_DATA **);
typedef struct {
    LSA_UNICODE_STRING user, domain, server;
    PSID sid;
} guest_user_data;
typedef LONG (WINAPI *user_fn)(LUID *, ULONG, guest_user_data **);
typedef LONG (WINAPI *free_fn)(void *);
typedef LONG (WINAPI *profiles_fn)(LPWSTR *, ULONG *);

#define API(lib, type, name) ((type)(void *)GetProcAddress(lib, #name))
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE sspi = LoadLibraryW(L"sspicli.dll");
    HMODULE sec = LoadLibraryW(L"secur32.dll");
    HMODULE alias = LoadLibraryW(L"security.dll");
    CHECK(sspi && sec && alias);
    encode_fn encode = API(sspi, encode_fn, SspiEncodeStringsAsAuthIdentity);
    decode_fn decode = API(sec, decode_fn, SspiEncodeAuthIdentityAsStrings);
    marshal_fn pack = API(sec, marshal_fn, SspiMarshalAuthIdentity);
    unmarshal_fn unpack = API(sspi, unmarshal_fn, SspiUnmarshalAuthIdentity);
    release_fn scrub = API(sspi, release_fn, SspiZeroAuthIdentity);
    release_fn release = API(sec, release_fn, SspiFreeAuthIdentity);
    release_fn local = API(sspi, release_fn, SspiLocalFree);
    sign_fn sign = API(alias, sign_fn, MakeSignature);
    profiles_fn profiles = API(sec, profiles_fn, SaslEnumerateProfilesW);
    free_fn free_ctx = API(sec, free_fn, FreeContextBuffer);
    CHECK(encode && decode && pack && unpack && scrub && release && local && sign && profiles && free_ctx);
    CHECK((ULONG)sign(NULL, 0, NULL, 0) == 0x80090301u);

    void *id = (void *)(uintptr_t)73, *clone = NULL;
    CHECK((ULONG)encode(NULL, NULL, NULL, &id) == 0x80090308u && (uintptr_t)id == 73);
    CHECK(!encode(L"guest", L"test", L"sample", &id) && id);
    BYTE *wire = NULL;
    ULONG bytes = 0;
    CHECK(!pack(id, &bytes, &wire) && bytes > 44 && wire);
    CHECK(!unpack(bytes, wire, &clone) && clone && clone != id);
    void *saved = clone;
    CHECK((ULONG)unpack(7, wire, &clone) == 0x80090308u && saved == clone);
    local(wire);
    scrub(id);
    LPWSTR user, domain, sample;
    CHECK(!decode(id, &user, &domain, &sample));
    CHECK(!wcscmp(user, L"guest") && !wcscmp(domain, L"test") && !*sample);
    local(user); local(domain); local(sample);
    release(id);
    CHECK(!decode(clone, &user, &domain, &sample));
    CHECK(!wcscmp(sample, L"sample"));
    local(user); local(domain); local(sample);
    release(clone);
    LPWSTR list;
    CHECK(!profiles(&list, &bytes) && bytes == 0 && list && !*list);
    CHECK(!free_ctx(list));

    connect_fn connect_lsa = API(sspi, connect_fn, LsaConnectUntrusted);
    close_fn close_lsa = API(sec, close_fn, LsaDeregisterLogonProcess);
    lookup_fn lookup = API(sec, lookup_fn, LsaLookupAuthenticationPackage);
    call_fn call = API(sspi, call_fn, LsaCallAuthenticationPackage);
    enum_fn sessions = API(sec, enum_fn, LsaEnumerateLogonSessions);
    data_fn details = API(sspi, data_fn, LsaGetLogonSessionData);
    free_fn free_lsa = API(sec, free_fn, LsaFreeReturnBuffer);
    CHECK(connect_lsa && close_lsa && lookup && call && sessions && details && free_lsa);
    HANDLE lsa;
    CHECK(!connect_lsa(&lsa) && lsa);
    LSA_STRING name = { 9, 9, "Negotiate!" };
    ULONG package = ~0u;
    CHECK(!lookup(lsa, &name, &package) && !package);
    LONG protocol = 77;
    void *reply = (void *)(uintptr_t)77;
    NEGOTIATE_CALLER_NAME_REQUEST req = { NegGetCallerName, { ~0u, -1 } };
    CHECK(!call(lsa, package, &req, sizeof(req), &reply, &bytes, &protocol));
    CHECK((ULONG)protocol == 0xc000005fu && !bytes && !reply);
    LUID *ids;
    SECURITY_LOGON_SESSION_DATA *data;
    CHECK(!sessions(&bytes, &ids) && bytes == 1 && ids);
    CHECK(!details(ids, &data) && data);
    CHECK(data->Size >= sizeof(*data) && !memcmp(&data->LogonId, ids, sizeof(*ids)));
    CHECK(data->AuthenticationPackage.Length == 18 && data->Sid);
    user_fn queries[] = {API(sec, user_fn, GetSecurityUserInfo), API(sspi, user_fn, GetSecurityUserInfo)};
    for (int i = 0; i < 2; i++) {
        guest_user_data *info = NULL;
        LUID missing = *ids;
        missing.LowPart ^= 1;
        CHECK(queries[i] && (ULONG)queries[i](&missing, 0, &info) == 0xc000005fu && !info);
        CHECK(!queries[i](i ? NULL : ids, 0, &info) && info);
        CHECK(info->user.Length == data->UserName.Length &&
              !memcmp(info->user.Buffer, data->UserName.Buffer, info->user.Length));
        CHECK(info->domain.Length == data->LogonDomain.Length &&
              !memcmp(info->domain.Buffer, data->LogonDomain.Buffer, info->domain.Length));
        CHECK(!info->server.Length && info->sid && !memcmp(info->sid, data->Sid, 12));
        CHECK(!free_lsa(info));
    }
    CHECK(!free_lsa(data) && !free_lsa(ids));
    CHECK(!close_lsa(lsa));
    CHECK((ULONG)close_lsa(lsa) == 0xc0000008u);
    puts("PASS crypto_identity");
    return 0;
}
