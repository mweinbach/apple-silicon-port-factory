#undef _WIN32_WINNT
#include "check.h"
#include <dde.h>
#include <ddeml.h>

#define APIS(X)                                                                                          \
    X(DdeInitializeA)                                                                                    \
    X(DdeInitializeW) X(DdeUninitialize) X(DdeGetLastError) X(DdeCreateStringHandleA)                    \
        X(DdeCreateStringHandleW) X(DdeKeepStringHandle) X(DdeFreeStringHandle) X(DdeQueryStringA)       \
            X(DdeGetData) X(DdeCreateDataHandle) X(DdeFreeDataHandle) X(DdeAddData) X(DdeNameService)    \
                X(DdeConnect) X(DdeDisconnect) X(DdeSetUserHandle) X(DdeQueryConvInfo)                   \
                    X(DdeClientTransaction) X(DdeConnectList) X(DdeQueryNextServer) X(DdeDisconnectList) \
                        X(DdeAbandonTransaction) X(DdeEnableCallback) X(DdePostAdvise) X(DdeReconnect)   \
                            X(PeekMessageW) X(IsWindowUnicode) X(IsWindow)
#define DECLARE(name) static __typeof__(&name) p##name;
#define LOAD(name)                                                    \
    p##name = (__typeof__(&name))(void *)GetProcAddress(user, #name); \
    CHECK(p##name);
APIS(DECLARE)

static DWORD server, client, active_id;
static HSZ service, topic, item, alias;
static HCONV server_conv, client_conv;
static int failure, registrations, confirmations, disconnects, completions;
static int requests, executes, pokes, advises, updates, block;
#define VERIFY(expr)                \
    do {                            \
        if (!(expr)) {              \
            if (!failure)           \
                failure = __LINE__; \
            return NULL;            \
        }                           \
    } while (0)

static int payload(HDDEDATA data, const char *text) {
    BYTE buf[64];
    const DWORD size = (DWORD)strlen(text) + 1;
    return pDdeGetData(data, buf, sizeof(buf), 0) == size && !memcmp(buf, text, size);
}

static HDDEDATA CALLBACK server_proc(UINT type, UINT fmt, HCONV conv, HSZ a, HSZ b, HDDEDATA data,
                                     ULONG_PTR x, ULONG_PTR y) {
    if (type == XTYP_REGISTER || type == XTYP_UNREGISTER) {
        VERIFY(a == service && b != a && !conv);
        return NULL;
    }
    if (type == XTYP_CONNECT || type == XTYP_CONNECT_CONFIRM || type == XTYP_WILDCONNECT) {
        const CONVCONTEXT *ctx = (const CONVCONTEXT *)x;
        VERIFY(ctx && ctx->cb == sizeof(*ctx) && ctx->iCodePage == CP_WINUNICODE);
        VERIFY(!fmt && !data && !y);
        if (type == XTYP_WILDCONNECT) {
            HSZPAIR pairs[2] = {{service, topic}, {0, 0}};
            return pDdeCreateDataHandle(server, (BYTE *)pairs, sizeof(pairs), 0, NULL, 0, 0);
        }
        VERIFY(a == topic && b == service);
        if (type == XTYP_CONNECT) {
            VERIFY(!conv);
            return (HDDEDATA)TRUE;
        }
        VERIFY(conv);
        ++confirmations;
        server_conv = conv;
        return NULL;
    }
    if (type == XTYP_DISCONNECT) {
        VERIFY(!a && !b && !data && !fmt);
        ++disconnects;
        return NULL;
    }
    VERIFY(a == topic && conv == server_conv);
    if (type == XTYP_EXECUTE) {
        VERIFY(!b && !fmt && payload(data, "[Test]"));
        ++executes;
        return (HDDEDATA)DDE_FACK;
    }
    VERIFY(b == item && fmt == CF_TEXT);
    if (type == XTYP_REQUEST) {
        ++requests;
        if (block) {
            block = 0;
            return CBR_BLOCK;
        }
        return pDdeCreateDataHandle(server, (BYTE *)"answer", 7, 0, b, fmt, 0);
    }
    if (type == XTYP_POKE) {
        VERIFY(payload(data, "input"));
        VERIFY(!pDdeFreeDataHandle(data) && pDdeGetLastError(server) == DMLERR_BUSY);
        ++pokes;
        return (HDDEDATA)(DDE_FACK | 0x19);
    }
    if ((type & ~(XTYPF_NODATA | XTYPF_ACKREQ)) == XTYP_ADVSTART) {
        ++advises;
        return (HDDEDATA)TRUE;
    }
    if (type == XTYP_ADVREQ) {
        VERIFY(x == 0 || x == CADV_LATEACK);
        return pDdeCreateDataHandle(server, (BYTE *)"update", 7, 0, b, fmt, 0);
    }
    VERIFY(type == XTYP_ADVSTOP);
    return NULL;
}

static HDDEDATA CALLBACK client_proc(UINT type, UINT fmt, HCONV conv, HSZ a, HSZ b, HDDEDATA data,
                                     ULONG_PTR x, ULONG_PTR y) {
    if (type == XTYP_REGISTER) {
        char text[80];
        VERIFY(a == service && b != a && !conv && !data && !fmt);
        VERIFY(pDdeQueryStringA(client, b, text, sizeof(text), 0) == strlen("DDE.Service") + 20);
        VERIFY(!strncmp(text, "DDE.Service(0x", strlen("DDE.Service(0x")));
        VERIFY(pDdeKeepStringHandle(client, b));
        alias = b;
        ++registrations;
    } else if (type == XTYP_UNREGISTER) {
        VERIFY(a == service && b == alias);
        --registrations;
    } else if (type == XTYP_DISCONNECT) {
        VERIFY(conv == client_conv && !a && !b && !y);
        ++disconnects;
    } else if (type == XTYP_XACT_COMPLETE) {
        CONVINFO ci = {0};
        ci.cb = sizeof(ci);
        VERIFY(x == active_id && conv == client_conv && a == topic && b == item);
        VERIFY(payload(data, "answer"));
        VERIFY(pDdeQueryConvInfo(conv, (DWORD)x, &ci) == sizeof(ci));
        VERIFY(ci.hUser == UINT64_C(0xff0000abcdacce55) && ci.wType == XTYP_REQUEST);
        ++completions;
    } else {
        VERIFY(type == XTYP_ADVDATA && conv == client_conv && a == topic && b == item);
        VERIFY(payload(data, "update"));
        ++updates;
        return (HDDEDATA)DDE_FACK;
    }
    return NULL;
}

static void pump(void) {
    MSG msg;
    (void)pPeekMessageW(&msg, NULL, 0, 0, PM_NOREMOVE);
}

int main(void) {
    HMODULE user = LoadLibraryW(L"user32.dll");
    CHECK(user);
    APIS(LOAD)
    CHECK(!pDdeInitializeW(&client, client_proc, APPCMD_CLIENTONLY, 0));
    CHECK(!pDdeInitializeA(&server, server_proc, 0, 0));
    service = pDdeCreateStringHandleA(server, "DDE.Service", 0);
    item = pDdeCreateStringHandleA(server, "value", 0);
    topic = pDdeCreateStringHandleA(server, "page", 0);
    CHECK(item && topic && service);
    CHECK(pDdeCreateStringHandleW(client, L"DDE.Service", 0) == service);
    CHECK(pDdeCreateStringHandleW(client, L"value", 0) == item);
    CHECK(pDdeCreateStringHandleW(client, L"page", 0) == topic);
    CHECK(!pDdeConnect(client, service, topic, NULL));
    CHECK(pDdeGetLastError(client) == DMLERR_NO_CONV_ESTABLISHED);
    CHECK(pDdeNameService(server, service, NULL, DNS_REGISTER));
    CHECK(!failure && registrations == 1 && alias);
    CHECK(!pDdeNameService(server, service, NULL, DNS_REGISTER));
    CHECK(pDdeGetLastError(server) == DMLERR_DLL_USAGE);
    client_conv = pDdeConnect(client, alias, topic, NULL);
    CHECK(!failure && client_conv && client_conv != server_conv && confirmations == 1);

    CONVINFO info = {0};
    BYTE area[sizeof(info) + 2];
    memset(area, 0x9d, sizeof(area));
    info.cb = sizeof(info);
    memcpy(area + 1, &info, sizeof(info));
    CHECK(pDdeSetUserHandle(client_conv, QID_SYNC, UINT64_C(0x12345678decafbad)));
    CHECK(pDdeQueryConvInfo(client_conv, QID_SYNC, (CONVINFO *)(area + 1)) == sizeof(info));
    memcpy(&info, area + 1, sizeof(info));
    CHECK(area[0] == 0x9d && area[sizeof(area) - 1] == 0x9d);
    CHECK(info.hUser == UINT64_C(0x12345678decafbad));
    CHECK(info.hszServiceReq == alias && info.hszSvcPartner == service && info.hszTopic == topic);
    CHECK(info.wConvst == XST_CONNECTED && info.wStatus & ST_CLIENT);
    CHECK(pIsWindowUnicode(info.hwnd) && pIsWindow(info.hwndPartner) && !pIsWindowUnicode(info.hwndPartner));
    CHECK(pDdeQueryConvInfo(info.hConvPartner, QID_SYNC, &info) == sizeof(info));
    CHECK(!(info.wStatus & ST_CLIENT));

    DWORD status = 0xdeadbeef;
    CHECK(!pDdeClientTransaction(NULL, 0, client_conv, NULL, CF_TEXT, XTYP_REQUEST, 1000, &status));
    CHECK(status == 0xdeadbeef && pDdeGetLastError(client) == DMLERR_INVALIDPARAMETER);
    HDDEDATA reply = pDdeClientTransaction(NULL, 0, client_conv, item, CF_TEXT, XTYP_REQUEST, 1000, &status);
    CHECK(!failure && status == 0 && requests == 1 && payload(reply, "answer"));
    CHECK(!pDdeAddData(reply, (BYTE *)"!", 1, 0));
    CHECK(pDdeGetLastError(client) == DMLERR_INVALIDPARAMETER && pDdeFreeDataHandle(reply));
    HDDEDATA input = pDdeCreateDataHandle(client, (BYTE *)"input", 6, 0, item, CF_TEXT, HDATA_APPOWNED);
    CHECK(input && pDdeClientTransaction((BYTE *)input, UINT32_MAX, client_conv, item, CF_TEXT, XTYP_POKE,
                                         1000, &status));
    CHECK(!failure && pokes == 1 && status == (DDE_FACK | 0x19) && pDdeFreeDataHandle(input));
    CHECK(pDdeClientTransaction((BYTE *)L"[Test]", sizeof(L"[Test]"), client_conv, NULL, 0, XTYP_EXECUTE,
                                1000, &status));
    CHECK(!failure && executes == 1 && status == DDE_FACK);

    CHECK(pDdeEnableCallback(server, server_conv, EC_DISABLE));
    CHECK(
        pDdeClientTransaction(NULL, 0, client_conv, item, CF_TEXT, XTYP_REQUEST, TIMEOUT_ASYNC, &active_id));
    pump();
    CHECK(active_id && !completions && pDdeEnableCallback(server, server_conv, EC_QUERYWAITING));
    CHECK(pDdeAbandonTransaction(client, client_conv, active_id));
    CHECK(!pDdeEnableCallback(server, server_conv, EC_QUERYWAITING));
    CHECK(pDdeEnableCallback(server, server_conv, EC_ENABLEALL));
    block = 1;
    CHECK(
        pDdeClientTransaction(NULL, 0, client_conv, item, CF_TEXT, XTYP_REQUEST, TIMEOUT_ASYNC, &active_id));
    CHECK(pDdeSetUserHandle(client_conv, active_id, UINT64_C(0xff0000abcdacce55)));
    pump();
    CHECK(!completions && pDdeEnableCallback(server, server_conv, EC_QUERYWAITING));
    CHECK(pDdeEnableCallback(server, server_conv, EC_ENABLEALL));
    pump();
    CHECK(!failure && completions == 1 && requests == 3);
    CHECK(!pDdeAbandonTransaction(client, client_conv, active_id));
    CHECK(pDdeGetLastError(client) == DMLERR_UNFOUND_QUEUE_ID);
    CHECK(pDdeClientTransaction(NULL, 0, client_conv, item, CF_TEXT, XTYP_ADVSTART | XTYPF_ACKREQ, 1000,
                                &status));
    CHECK(pDdePostAdvise(server, topic, item));
    CHECK(pDdePostAdvise(server, topic, item));
    pump();
    CHECK(!failure && advises == 1 && updates == 2);
    CHECK(pDdeDisconnect(server_conv));
    CHECK(disconnects == 1);
    client_conv = pDdeReconnect(client_conv);
    CHECK(!failure && client_conv && confirmations == 2 && advises == 2);
    CHECK(pDdeClientTransaction(NULL, 0, client_conv, item, CF_TEXT, XTYP_ADVSTOP, 1000, &status));
    CHECK(pDdeDisconnect(client_conv) && disconnects == 2);

    HCONVLIST list = pDdeConnectList(client, NULL, NULL, NULL, NULL);
    CHECK(list && (client_conv = pDdeQueryNextServer(list, NULL)) != NULL);
    CHECK(!pDdeQueryNextServer(list, client_conv));
    list = pDdeConnectList(client, service, topic, list, NULL);
    CHECK(list && pDdeQueryNextServer(list, NULL) == client_conv);
    CHECK(pDdeDisconnectList(list) && disconnects == 3);
    CHECK(pDdeNameService(server, NULL, NULL, DNS_UNREGISTER));
    CHECK(!failure && !registrations && pDdeFreeStringHandle(client, alias));
    CHECK(pDdeUninitialize(server) && pDdeUninitialize(client));
    puts("USER32 DDEML conversations, callbacks, async transactions and advises ok");
    puts("PASS user32_conversation");
    return 0;
}
