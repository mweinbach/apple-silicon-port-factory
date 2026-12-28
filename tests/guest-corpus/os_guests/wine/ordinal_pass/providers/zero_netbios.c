#include "check.h"
#include <stddef.h>

#define ZERO_NCBNAMSZ 16
#define ZERO_MAX_LANA 0xfe
#define ZERO_NAMETYPE_COMPUTER 4
#define ZERO_NERR_SUCCESS 0u
#define ZERO_NERR_NETWORK_ERROR 2136u
#define ZERO_NERR_NAME_NOT_FOUND 2273u
#define ZERO_NERR_ALREADY_EXISTS 2276u
#define ZERO_NERR_DELETE_LATER 2298u

/* NetBIOS 3.0 commands and return codes (nb30.h). */
#define ZERO_NCBCALL 0x10u
#define ZERO_NCBLISTEN 0x11u
#define ZERO_NCBADDNAME 0x30u
#define ZERO_NCBRESET 0x32u
#define ZERO_NCBSSTAT 0x34u
#define ZERO_NCBENUM 0x37u
#define ZERO_ASYNCH 0x80u

#define ZERO_LISTEN_OUTSTANDING 0x01u

#define ZERO_NRC_GOODRET 0x00u
#define ZERO_NRC_BUFLEN 0x01u
#define ZERO_NRC_ILLCMD 0x03u
#define ZERO_NRC_CMDTMO 0x05u
#define ZERO_NRC_BADDR 0x07u
#define ZERO_NRC_CMDCAN 0x0bu
#define ZERO_NRC_NOCALL 0x14u
#define ZERO_NRC_BRIDGE 0x23u
#define ZERO_NRC_ENVNOTDEF 0x34u
#define ZERO_NRC_INVADDRESS 0x39u

typedef struct {
    UCHAR length;
    UCHAR lana[ZERO_MAX_LANA + 1];
} ZERO_LANA_ENUM;

typedef struct {
    UCHAR ncb_command;
    UCHAR ncb_retcode;
    UCHAR ncb_lsn;
    UCHAR ncb_num;
    PUCHAR ncb_buffer;
    WORD ncb_length;
    UCHAR ncb_callname[ZERO_NCBNAMSZ];
    UCHAR ncb_name[ZERO_NCBNAMSZ];
    UCHAR ncb_rto;
    UCHAR ncb_sto;
    void (CALLBACK *ncb_post)(void *);
    UCHAR ncb_lana_num;
    UCHAR ncb_cmd_cplt;
    UCHAR ncb_reserve[18];
    HANDLE ncb_event;
} ZERO_NCB;

typedef struct {
    UCHAR sess_name;
    UCHAR num_sess;
    UCHAR rcv_dg_outstanding;
    UCHAR rcv_any_outstanding;
} ZERO_SESSION_HEADER;

typedef struct {
    UCHAR lsn;
    UCHAR state;
    UCHAR local_name[ZERO_NCBNAMSZ];
    UCHAR remote_name[ZERO_NCBNAMSZ];
    UCHAR rcvs_outstanding;
    UCHAR sends_outstanding;
} ZERO_SESSION_BUFFER;

_Static_assert(sizeof(ZERO_LANA_ENUM) == 256, "LANA_ENUM size");
_Static_assert(offsetof(ZERO_LANA_ENUM, length) == 0, "LANA_ENUM length offset");
_Static_assert(offsetof(ZERO_LANA_ENUM, lana) == 1, "LANA_ENUM lana offset");
_Static_assert(sizeof(ZERO_NCB) == 96, "Win64 NCB size");
_Static_assert(offsetof(ZERO_NCB, ncb_retcode) == 1, "NCB ncb_retcode offset");
_Static_assert(offsetof(ZERO_NCB, ncb_buffer) == 8, "NCB ncb_buffer offset");
_Static_assert(offsetof(ZERO_NCB, ncb_name) == 34, "NCB ncb_name offset");
_Static_assert(offsetof(ZERO_NCB, ncb_post) == 56, "NCB ncb_post offset");
_Static_assert(offsetof(ZERO_NCB, ncb_cmd_cplt) == 65, "NCB ncb_cmd_cplt offset");
_Static_assert(offsetof(ZERO_NCB, ncb_event) == 88, "NCB ncb_event offset");
_Static_assert(sizeof(ZERO_SESSION_HEADER) == 4, "SESSION_HEADER size");
_Static_assert(sizeof(ZERO_SESSION_BUFFER) == 36, "SESSION_BUFFER size");

typedef UCHAR (WINAPI *netbios_fn)(ZERO_NCB *);
typedef DWORD (WINAPI *nb_reset_fn)(UCHAR);
typedef DWORD (WINAPI *nb_get_adapters_fn)(ZERO_LANA_ENUM *, WORD);
typedef DWORD (WINAPI *nb_add_name_fn)(const char *, UCHAR, UCHAR *);
typedef DWORD (WINAPI *nb_del_name_fn)(const char *, UCHAR);
typedef DWORD (WINAPI *nb_call_fn)(UCHAR, LPCWSTR, LPCWSTR, UCHAR *);
typedef DWORD (WINAPI *nb_hangup_fn)(UCHAR, UCHAR);
typedef DWORD (WINAPI *nb_send_fn)(UCHAR, UCHAR, const char *, WORD);
typedef DWORD (WINAPI *nb_recv_fn)(UCHAR, UCHAR, BYTE *, WORD, HANDLE, WORD *);
typedef DWORD (WINAPI *str_to_nb_fn)(char *, LPCWSTR, DWORD, DWORD);
typedef DWORD (WINAPI *nb_status_fn)(DWORD);

#define BIND(ty, var, sym) ty var = (ty)(void *)GetProcAddress(net, #sym); CHECK(var)

static int wait_for_listen(netbios_fn pNetbios, UCHAR lana) {
    BYTE sstat_buf[sizeof(ZERO_SESSION_HEADER) + 8 * sizeof(ZERO_SESSION_BUFFER)];
    for (int attempt = 0; attempt < 200; ++attempt) {
        ZERO_NCB ncb;
        memset(&ncb, 0, sizeof(ncb));
        ncb.ncb_command = ZERO_NCBSSTAT;
        ncb.ncb_lana_num = lana;
        ncb.ncb_buffer = sstat_buf;
        ncb.ncb_length = (WORD)sizeof(sstat_buf);
        memcpy(ncb.ncb_name, "*               ", ZERO_NCBNAMSZ);
        if (pNetbios(&ncb) == ZERO_NRC_GOODRET) {
            ZERO_SESSION_HEADER hdr;
            memcpy(&hdr, sstat_buf, sizeof(hdr));
            for (UCHAR i = 0; i < hdr.num_sess; ++i) {
                ZERO_SESSION_BUFFER sb;
                memcpy(
                    &sb,
                    sstat_buf + sizeof(ZERO_SESSION_HEADER) + i * sizeof(ZERO_SESSION_BUFFER),
                    sizeof(sb));
                if (sb.state == ZERO_LISTEN_OUTSTANDING) {
                    return 1;
                }
            }
        }
        Sleep(5);
    }
    return 0;
}

typedef struct {
    netbios_fn pNetbios;
    nb_send_fn pSend;
    nb_recv_fn pRecv;
    nb_hangup_fn pHangup;
    UCHAR lana;
    char srv_nb[ZERO_NCBNAMSZ];
    char expected_cli_nb[ZERO_NCBNAMSZ];
    HANDLE srv_ev;
    HANDLE hangup_go;
    UCHAR lsn;
    UCHAR caller_name[ZERO_NCBNAMSZ];
    int ok;
    int fail_step;
} paired_server_ctx_t;

static DWORD WINAPI paired_server_proc(LPVOID param) {
    paired_server_ctx_t *ctx = (paired_server_ctx_t *)param;
    ctx->ok = 0;
    ctx->fail_step = 0;

    ZERO_NCB listen_ncb;
    memset(&listen_ncb, 0, sizeof(listen_ncb));
    listen_ncb.ncb_command = ZERO_NCBLISTEN;
    listen_ncb.ncb_lana_num = ctx->lana;
    memcpy(listen_ncb.ncb_name, ctx->srv_nb, ZERO_NCBNAMSZ);
    memcpy(listen_ncb.ncb_callname, "*               ", ZERO_NCBNAMSZ);
    listen_ncb.ncb_rto = 6; /* 3s bounded listen */

    UCHAR lrc = ctx->pNetbios(&listen_ncb);
    if (lrc != ZERO_NRC_GOODRET || listen_ncb.ncb_retcode != ZERO_NRC_GOODRET ||
        listen_ncb.ncb_cmd_cplt != ZERO_NRC_GOODRET || listen_ncb.ncb_lsn < 1) {
        ctx->fail_step = 1;
        return 0;
    }
    ctx->lsn = listen_ncb.ncb_lsn;
    memcpy(ctx->caller_name, listen_ncb.ncb_callname, ZERO_NCBNAMSZ);
    if (memcmp(ctx->caller_name, ctx->expected_cli_nb, ZERO_NCBNAMSZ) != 0) {
        ctx->fail_step = 2;
        return 0;
    }

    BYTE rx_guard[32];
    BYTE cnt_guard[4] = {0xcc, 0x00, 0x00, 0xcc};
    memset(rx_guard, 0xbb, sizeof(rx_guard));

    /* Invalid EventHandle & null parameters rejected without losing peer data. */
    if (ctx->pRecv(ctx->lana, ctx->lsn, rx_guard + 1, 4, INVALID_HANDLE_VALUE, (WORD *)(cnt_guard + 1)) != ERROR_INVALID_HANDLE) {
        ctx->fail_step = 3;
        return 0;
    }
    if (ctx->pRecv(ctx->lana, ctx->lsn, NULL, 4, NULL, (WORD *)(cnt_guard + 1)) != ERROR_INVALID_PARAMETER) {
        ctx->fail_step = 4;
        return 0;
    }
    if (ctx->pRecv(ctx->lana, ctx->lsn, rx_guard + 1, 4, NULL, NULL) != ERROR_INVALID_PARAMETER) {
        ctx->fail_step = 5;
        return 0;
    }

    /* Partial receive (4 of 10 bytes -> NRC_INCOMP -> NERR_NetworkError) + continuation. */
    if (ctx->pRecv(ctx->lana, ctx->lsn, rx_guard + 1, 4, ctx->srv_ev, (WORD *)(cnt_guard + 1)) != ZERO_NERR_NETWORK_ERROR) {
        ctx->fail_step = 6;
        return 0;
    }
    WORD got = 0;
    memcpy(&got, cnt_guard + 1, sizeof(got));
    if (got != 4 || memcmp(rx_guard + 1, "ABCD", 4) != 0 ||
        WaitForSingleObject(ctx->srv_ev, 0) != WAIT_OBJECT_0) {
        ctx->fail_step = 7;
        return 0;
    }

    if (!ResetEvent(ctx->srv_ev)) {
        ctx->fail_step = 8;
        return 0;
    }
    if (ctx->pRecv(ctx->lana, ctx->lsn, rx_guard + 1, 16, ctx->srv_ev, (WORD *)(cnt_guard + 1)) != ZERO_NERR_SUCCESS) {
        ctx->fail_step = 9;
        return 0;
    }
    memcpy(&got, cnt_guard + 1, sizeof(got));
    if (got != 6 || memcmp(rx_guard + 1, "EFGHIJ", 6) != 0 ||
        WaitForSingleObject(ctx->srv_ev, 0) != WAIT_OBJECT_0 ||
        cnt_guard[0] != 0xcc || cnt_guard[3] != 0xcc) {
        ctx->fail_step = 10;
        return 0;
    }

    /* Zero-length frame receive succeeds cleanly. */
    if (ctx->pRecv(ctx->lana, ctx->lsn, rx_guard + 1, 0, NULL, (WORD *)(cnt_guard + 1)) != ZERO_NERR_SUCCESS) {
        ctx->fail_step = 11;
        return 0;
    }
    memcpy(&got, cnt_guard + 1, sizeof(got));
    if (got != 0) {
        ctx->fail_step = 12;
        return 0;
    }

    /* Send reply back to client endpoint over server LSN. */
    if (ctx->pSend(ctx->lana, ctx->lsn, "srv-reply", 9) != ZERO_NERR_SUCCESS) {
        ctx->fail_step = 13;
        return 0;
    }

    /* Block waiting for delayed cross-thread send from client. */
    if (!ResetEvent(ctx->srv_ev)) {
        ctx->fail_step = 14;
        return 0;
    }
    if (ctx->pRecv(ctx->lana, ctx->lsn, rx_guard + 1, 16, ctx->srv_ev, (WORD *)(cnt_guard + 1)) != ZERO_NERR_SUCCESS) {
        ctx->fail_step = 15;
        return 0;
    }
    memcpy(&got, cnt_guard + 1, sizeof(got));
    if (got != 9 || memcmp(rx_guard + 1, "async-msg", 9) != 0 ||
        WaitForSingleObject(ctx->srv_ev, 0) != WAIT_OBJECT_0) {
        ctx->fail_step = 16;
        return 0;
    }

    /* Peer hangup wakes blocked receive with NRC_SCLOSED -> NERR_NetworkError. */
    if (!ResetEvent(ctx->srv_ev)) {
        ctx->fail_step = 17;
        return 0;
    }
    if (ctx->pRecv(ctx->lana, ctx->lsn, rx_guard + 1, 16, ctx->srv_ev, (WORD *)(cnt_guard + 1)) != ZERO_NERR_NETWORK_ERROR) {
        ctx->fail_step = 18;
        return 0;
    }
    memcpy(&got, cnt_guard + 1, sizeof(got));
    if (got != 0 || WaitForSingleObject(ctx->srv_ev, 0) != WAIT_OBJECT_0) {
        ctx->fail_step = 19;
        return 0;
    }
    if (ctx->pSend(ctx->lana, ctx->lsn, "x", 1) != ZERO_NERR_NETWORK_ERROR) {
        ctx->fail_step = 20;
        return 0;
    }

    /* Hold server LSN until main thread verifies NERR_DeleteLater, then hang up. */
    if (WaitForSingleObject(ctx->hangup_go, 5000) != WAIT_OBJECT_0) {
        ctx->fail_step = 21;
        return 0;
    }
    if (ctx->pHangup(ctx->lana, ctx->lsn) != ZERO_NERR_SUCCESS) {
        ctx->fail_step = 22;
        return 0;
    }
    if (ctx->pHangup(ctx->lana, ctx->lsn) != ZERO_NERR_NETWORK_ERROR) {
        ctx->fail_step = 23;
        return 0;
    }

    ctx->ok = 1;
    return 0;
}

typedef struct {
    netbios_fn pNetbios;
    UCHAR lana;
    char srv_nb[ZERO_NCBNAMSZ];
    UCHAR rc;
    UCHAR retcode;
    UCHAR cmd_cplt;
} reset_listen_ctx_t;

static DWORD WINAPI reset_listen_proc(LPVOID param) {
    reset_listen_ctx_t *ctx = (reset_listen_ctx_t *)param;
    ZERO_NCB ncb;
    memset(&ncb, 0, sizeof(ncb));
    ncb.ncb_command = ZERO_NCBLISTEN;
    ncb.ncb_lana_num = ctx->lana;
    memcpy(ncb.ncb_name, ctx->srv_nb, ZERO_NCBNAMSZ);
    memcpy(ncb.ncb_callname, "*               ", ZERO_NCBNAMSZ);
    ncb.ncb_rto = 6;
    ctx->rc = ctx->pNetbios(&ncb);
    ctx->retcode = ncb.ncb_retcode;
    ctx->cmd_cplt = ncb.ncb_cmd_cplt;
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE net = LoadLibraryA("netapi32.dll");
    CHECK(net && is_port_builtin(net));

    BIND(netbios_fn, pNetbios, Netbios);
    BIND(nb_reset_fn, pReset, NetpNetBiosReset);
    BIND(nb_get_adapters_fn, pGetAdapters, NetpNetBiosGetAdapterNumbers);
    BIND(nb_add_name_fn, pAddName, NetpNetBiosAddName);
    BIND(nb_del_name_fn, pDelName, NetpNetBiosDelName);
    BIND(nb_call_fn, pCall, NetpNetBiosCall);
    BIND(nb_hangup_fn, pHangup, NetpNetBiosHangup);
    BIND(nb_send_fn, pSend, NetpNetBiosSend);
    BIND(nb_recv_fn, pRecv, NetpNetBiosReceive);
    BIND(str_to_nb_fn, pStrToNb, NetpStringToNetBiosName);
    BIND(nb_status_fn, pStatusToApi, NetpNetBiosStatusToApiStatus);

    CHECK(pStatusToApi(0x00) == ZERO_NERR_SUCCESS);
    CHECK(pStatusToApi(0x0d) == ZERO_NERR_ALREADY_EXISTS);
    CHECK(pStatusToApi(0x0f) == ZERO_NERR_DELETE_LATER);
    CHECK(pStatusToApi(0x14) == ZERO_NERR_NAME_NOT_FOUND);
    CHECK(pStatusToApi(0x23) == ZERO_NERR_NETWORK_ERROR);

    CHECK(pGetAdapters(NULL, (WORD)sizeof(ZERO_LANA_ENUM)) == ERROR_INVALID_PARAMETER);
    /* Direct Netbios validation: NULL NCB, unsupported LANA, ASYNCH rejected. */
    CHECK(pNetbios(NULL) == ZERO_NRC_INVADDRESS);
    ZERO_NCB ncb;
    memset(&ncb, 0, sizeof(ncb));
    ncb.ncb_command = ZERO_NCBRESET;
    ncb.ncb_lana_num = 77;
    CHECK(pNetbios(&ncb) == ZERO_NRC_BRIDGE);
    CHECK(ncb.ncb_retcode == ZERO_NRC_BRIDGE && ncb.ncb_cmd_cplt == ZERO_NRC_BRIDGE);

    memset(&ncb, 0, sizeof(ncb));
    ncb.ncb_command = (UCHAR)(ZERO_NCBRESET | ZERO_ASYNCH);
    ncb.ncb_lana_num = 0;
    CHECK(pNetbios(&ncb) == ZERO_NRC_ILLCMD);

    /* Adapter enumeration via NetpNetBiosGetAdapterNumbers and Netbios(NCBENUM). */
    BYTE small_buf[255];
    memset(small_buf, 0x5a, sizeof(small_buf));
    CHECK(pGetAdapters((ZERO_LANA_ENUM *)small_buf, (WORD)sizeof(small_buf)) == ZERO_NERR_NETWORK_ERROR);
    CHECK(small_buf[0] == 0x5a && small_buf[254] == 0x5a);

    BYTE enum_storage[sizeof(ZERO_LANA_ENUM) + 2];
    memset(enum_storage, 0xa5, sizeof(enum_storage));
    CHECK(pGetAdapters((ZERO_LANA_ENUM *)(enum_storage + 1), (WORD)sizeof(ZERO_LANA_ENUM)) == ZERO_NERR_SUCCESS);
    CHECK(enum_storage[0] == 0xa5 && enum_storage[sizeof(ZERO_LANA_ENUM) + 1] == 0xa5);
    CHECK(enum_storage[1] >= 1);
    UCHAR lana = enum_storage[2];
    CHECK(lana == 0);

    memset(&ncb, 0, sizeof(ncb));
    ncb.ncb_command = ZERO_NCBENUM;
    ncb.ncb_buffer = NULL;
    ncb.ncb_length = (WORD)sizeof(ZERO_LANA_ENUM);
    CHECK(pNetbios(&ncb) == ZERO_NRC_BADDR);

    ncb.ncb_buffer = small_buf;
    ncb.ncb_length = (WORD)sizeof(small_buf);
    CHECK(pNetbios(&ncb) == ZERO_NRC_BUFLEN);

    memset(enum_storage, 0xa5, sizeof(enum_storage));
    ncb.ncb_buffer = enum_storage + 1;
    ncb.ncb_length = (WORD)sizeof(ZERO_LANA_ENUM);
    CHECK(pNetbios(&ncb) == ZERO_NRC_GOODRET);
    CHECK(enum_storage[1] >= 1 && enum_storage[2] == 0);

    /* Invalid LANA fails with NERR_NetworkError; pre-reset AddName fails NRC_ENVNOTDEF. */
    CHECK(pReset(77) == ZERO_NERR_NETWORK_ERROR);
    CHECK(pAddName("PRERESET", lana, NULL) == ZERO_NERR_NETWORK_ERROR);
    memset(&ncb, 0, sizeof(ncb));
    ncb.ncb_command = ZERO_NCBADDNAME;
    ncb.ncb_lana_num = lana;
    memcpy(ncb.ncb_name, "PRERESET       \0", ZERO_NCBNAMSZ);
    CHECK(pNetbios(&ncb) == ZERO_NRC_ENVNOTDEF);
    CHECK(pReset(lana) == ZERO_NERR_SUCCESS);

    /* Name table add/dup/invalid/delete handling with unaligned output byte. */
    CHECK(pAddName(NULL, lana, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pAddName("", lana, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pAddName("*WILD", lana, NULL) == ERROR_INVALID_PARAMETER);

    char srv_nb[ZERO_NCBNAMSZ];
    char cli_nb[ZERO_NCBNAMSZ];
    CHECK(pStrToNb(srv_nb, L"ZEROSRV", ZERO_NAMETYPE_COMPUTER, 0x03) == ZERO_NERR_SUCCESS);
    CHECK(pStrToNb(cli_nb, L"ZEROCLI", ZERO_NAMETYPE_COMPUTER, 0x00) == ZERO_NERR_SUCCESS);

    BYTE num_guard[3] = {0x99, 0x00, 0x99};
    CHECK(pAddName(srv_nb, lana, num_guard + 1) == ZERO_NERR_SUCCESS);
    CHECK(num_guard[0] == 0x99 && num_guard[2] == 0x99 && num_guard[1] >= 2);
    CHECK(pAddName(srv_nb, lana, NULL) == ZERO_NERR_ALREADY_EXISTS);
    CHECK(pAddName(cli_nb, lana, NULL) == ZERO_NERR_SUCCESS);

    /* Short NUL-terminated name add and delete round-trip. */
    CHECK(pAddName("TEMPNAME", lana, NULL) == ZERO_NERR_SUCCESS);
    CHECK(pDelName("TEMPNAME", lana) == ZERO_NERR_SUCCESS);
    CHECK(pDelName("TEMPNAME", lana) == ERROR_INVALID_PARAMETER);

    /* Negative session call checks: calling without a listener MUST fail NRC_NOCALL. */
    BYTE lsn_guard[3] = {0x77, 0xee, 0x77};
    CHECK(pCall(lana, L"NOSUCHHOST", L"ZEROCLI", lsn_guard + 1) == ZERO_NERR_NAME_NOT_FOUND);
    CHECK(lsn_guard[1] == 0);
    CHECK(pCall(lana, L"ZEROSRV", L"NOSUCHSENDER", lsn_guard + 1) == ERROR_INVALID_PARAMETER);
    CHECK(pCall(lana, L"ZEROSRV", L"ZEROCLI", NULL) == ERROR_INVALID_PARAMETER);
    lsn_guard[1] = 0xee;
    CHECK(pCall(lana, L"ZEROSRV", L"ZEROCLI", lsn_guard + 1) == ZERO_NERR_NAME_NOT_FOUND);
    CHECK(lsn_guard[1] == 0);
    memset(&ncb, 0, sizeof(ncb));
    ncb.ncb_command = ZERO_NCBCALL;
    ncb.ncb_lana_num = lana;
    memcpy(ncb.ncb_name, cli_nb, ZERO_NCBNAMSZ);
    memcpy(ncb.ncb_callname, srv_nb, ZERO_NCBNAMSZ);
    CHECK(pNetbios(&ncb) == ZERO_NRC_NOCALL);

    /* Unmatched synchronous NCBLISTEN is bounded and times out with NRC_CMDTMO. */
    memset(&ncb, 0, sizeof(ncb));
    ncb.ncb_command = ZERO_NCBLISTEN;
    ncb.ncb_lana_num = lana;
    memcpy(ncb.ncb_name, srv_nb, ZERO_NCBNAMSZ);
    memcpy(ncb.ncb_callname, "*               ", ZERO_NCBNAMSZ);
    ncb.ncb_rto = 1;
    CHECK(pNetbios(&ncb) == ZERO_NRC_CMDTMO);
    CHECK(ncb.ncb_retcode == ZERO_NRC_CMDTMO && ncb.ncb_cmd_cplt == ZERO_NRC_CMDTMO);

    /* Positive cross-thread paired exchange via synchronous Netbios(NCBLISTEN) + NetpNetBiosCall. */
    HANDLE srv_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE cli_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE hangup_go = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(srv_ev != NULL && cli_ev != NULL && hangup_go != NULL);

    paired_server_ctx_t srv_ctx;
    memset(&srv_ctx, 0, sizeof(srv_ctx));
    srv_ctx.pNetbios = pNetbios;
    srv_ctx.pSend = pSend;
    srv_ctx.pRecv = pRecv;
    srv_ctx.pHangup = pHangup;
    srv_ctx.lana = lana;
    memcpy(srv_ctx.srv_nb, srv_nb, ZERO_NCBNAMSZ);
    memcpy(srv_ctx.expected_cli_nb, cli_nb, ZERO_NCBNAMSZ);
    srv_ctx.srv_ev = srv_ev;
    srv_ctx.hangup_go = hangup_go;

    HANDLE srv_th = CreateThread(NULL, 0, paired_server_proc, &srv_ctx, 0, NULL);
    CHECK(srv_th != NULL);
    CHECK(wait_for_listen(pNetbios, lana));

    WCHAR call_w[] = L"zerosrv";
    WCHAR send_w[] = L"zerocli";
    BYTE call_raw[sizeof(call_w) + 1];
    BYTE send_raw[sizeof(send_w) + 1];
    memcpy(call_raw + 1, call_w, sizeof(call_w));
    memcpy(send_raw + 1, send_w, sizeof(send_w));
    CHECK(pCall(lana, (LPCWSTR)(call_raw + 1), (LPCWSTR)(send_raw + 1), lsn_guard + 1) == ZERO_NERR_SUCCESS);
    CHECK(lsn_guard[0] == 0x77 && lsn_guard[2] == 0x77);
    UCHAR cli_lsn = lsn_guard[1];
    CHECK(cli_lsn >= 1);

    /* Send framed messages from client LSN -> received on distinct server LSN (no self-echo). */
    CHECK(pSend(lana, cli_lsn, NULL, 4) == ERROR_INVALID_PARAMETER);
    CHECK(pSend(lana, 200, "x", 1) == ZERO_NERR_NETWORK_ERROR);
    CHECK(pSend(lana, cli_lsn, "ABCDEFGHIJ", 10) == ZERO_NERR_SUCCESS);
    CHECK(pSend(lana, cli_lsn, "", 0) == ZERO_NERR_SUCCESS);

    /* Client receives server's reply on cli_lsn, proving peer-to-peer routing. */
    BYTE cli_rx[32];
    BYTE cli_cnt[4] = {0xdd, 0x00, 0x00, 0xdd};
    memset(cli_rx, 0xaa, sizeof(cli_rx));
    CHECK(pRecv(lana, cli_lsn, cli_rx + 1, 16, cli_ev, (WORD *)(cli_cnt + 1)) == ZERO_NERR_SUCCESS);
    WORD got = 0;
    memcpy(&got, cli_cnt + 1, sizeof(got));
    CHECK(got == 9 && memcmp(cli_rx + 1, "srv-reply", 9) == 0);
    CHECK(cli_cnt[0] == 0xdd && cli_cnt[3] == 0xdd);
    CHECK(WaitForSingleObject(cli_ev, 0) == WAIT_OBJECT_0);

    /* Delayed cross-thread send wakes server's blocking receive. */
    Sleep(25);
    CHECK(pSend(lana, cli_lsn, "async-msg", 9) == ZERO_NERR_SUCCESS);

    /* Deleting ZEROSRV while server session is active defers removal until server hangup. */
    CHECK(pDelName(srv_nb, lana) == ZERO_NERR_DELETE_LATER);
    CHECK(pAddName(srv_nb, lana, NULL) == ZERO_NERR_ALREADY_EXISTS);
    UCHAR extra_lsn = 0;
    CHECK(pCall(lana, L"ZEROSRV", L"ZEROCLI", &extra_lsn) == ZERO_NERR_NAME_NOT_FOUND);

    /* Client hangup wakes server's blocked receive with NRC_SCLOSED. */
    Sleep(20);
    CHECK(pHangup(lana, cli_lsn) == ZERO_NERR_SUCCESS);
    CHECK(pHangup(lana, cli_lsn) == ZERO_NERR_NETWORK_ERROR);
    CHECK(pSend(lana, cli_lsn, "z", 1) == ZERO_NERR_NETWORK_ERROR);

    /* Release server hangup and confirm distinct LSNs + deferred name purge. */
    CHECK(SetEvent(hangup_go));
    CHECK(WaitForSingleObject(srv_th, 5000) == WAIT_OBJECT_0);
    CHECK(CloseHandle(srv_th));
    CHECK(srv_ctx.ok == 1 && srv_ctx.fail_step == 0);
    CHECK(srv_ctx.lsn >= 1 && srv_ctx.lsn != cli_lsn);
    CHECK(pAddName(srv_nb, lana, NULL) == ZERO_NERR_SUCCESS);

    /* Cross-thread reset wakes a blocked synchronous NCBLISTEN with NRC_CMDCAN. */
    reset_listen_ctx_t rl_ctx;
    memset(&rl_ctx, 0, sizeof(rl_ctx));
    rl_ctx.pNetbios = pNetbios;
    rl_ctx.lana = lana;
    memcpy(rl_ctx.srv_nb, srv_nb, ZERO_NCBNAMSZ);
    HANDLE rl_th = CreateThread(NULL, 0, reset_listen_proc, &rl_ctx, 0, NULL);
    CHECK(rl_th != NULL);
    CHECK(wait_for_listen(pNetbios, lana));
    CHECK(pReset(lana) == ZERO_NERR_SUCCESS);
    CHECK(WaitForSingleObject(rl_th, 5000) == WAIT_OBJECT_0);
    CHECK(CloseHandle(rl_th));
    CHECK(rl_ctx.rc == ZERO_NRC_CMDCAN && rl_ctx.retcode == ZERO_NRC_CMDCAN && rl_ctx.cmd_cplt == ZERO_NRC_CMDCAN);
    CHECK(pDelName(srv_nb, lana) == ERROR_INVALID_PARAMETER);

    CHECK(CloseHandle(hangup_go));
    CHECK(CloseHandle(cli_ev));
    CHECK(CloseHandle(srv_ev));

    puts("PASS zero_netbios");
    return 0;
}
