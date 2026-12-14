#undef _WIN32_WINNT
#include "check.h"
#include <winevt.h>

#define IMPORT(name) __typeof__(&name) p##name = (void *)GetProcAddress(w, #name); CHECK(p##name)

static DWORD load_u32(const BYTE *p) {
    DWORD v;
    memcpy(&v, p, sizeof v);
    return v;
}

static EVT_VARIANT load_var(const BYTE *p) {
    EVT_VARIANT v;
    memcpy(&v, p, sizeof v);
    return v;
}

static LPCWSTR load_wptr(const BYTE *p) {
    LPCWSTR v;
    memcpy(&v, p, sizeof v);
    return v;
}

static BOOL wbuf_eq(const BYTE *p, LPCWSTR expected) {
    size_t len = wcslen(expected) + 1;
    return memcmp(p, expected, len * sizeof(WCHAR)) == 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE w = LoadLibraryA("wevtapi.dll");
    CHECK(w);

    IMPORT(EvtQuery);
    IMPORT(EvtNext);
    IMPORT(EvtClose);
    IMPORT(EvtOpenPublisherMetadata);
    IMPORT(EvtGetPublisherMetadataProperty);
    IMPORT(EvtSubscribe);
    IMPORT(EvtGetEventInfo);
    IMPORT(EvtGetQueryInfo);
    IMPORT(EvtFormatMessage);
    IMPORT(EvtGetObjectArraySize);
    IMPORT(EvtGetObjectArrayProperty);
    IMPORT(EvtOpenEventMetadataEnum);
    IMPORT(EvtNextEventMetadata);
    IMPORT(EvtGetEventMetadataProperty);
    IMPORT(EvtExportLog);
    IMPORT(EvtArchiveExportedLog);

    WCHAR temp[MAX_PATH], log[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(temp, L"evt", 0, log));
    CHECK(DeleteFileW(log));
    CHECK(pEvtExportLog(NULL, L"System", L"*", log, EvtExportLogChannelPath));
    CHECK(!pEvtArchiveExportedLog(NULL, log, 0, 1) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pEvtArchiveExportedLog(NULL, log, 0x409, 0));
    CHECK(pEvtArchiveExportedLog(NULL, log, 0, 0));
    HANDLE stream = CreateFileW(log, GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(stream != INVALID_HANDLE_VALUE);
    char content[4096] = {0};
    CHECK(ReadFile(stream, content, sizeof(content) - 1, &n, NULL) && n && CloseHandle(stream));
    CHECK(strstr(content, "<Message>The Event log service was started.</Message>"));
    CHECK(strstr(content, "<Level>Information</Level>"));
    CHECK(DeleteFileW(log));
    CHECK(!pEvtArchiveExportedLog(NULL, log, 0x409, 0));

    // 1. Direct query + EvtGetQueryInfo + EvtGetEventInfo on seeded System event 6005.
    EVT_HANDLE dq = pEvtQuery(NULL, L"System", NULL, EvtQueryChannelPath);
    CHECK(dq);
    DWORD used = 0;
    CHECK(!pEvtGetQueryInfo(dq, EvtQueryNames, 0, NULL, &used) &&
          GetLastError() == ERROR_INSUFFICIENT_BUFFER && used > sizeof(EVT_VARIANT));
    BYTE qbuf[256];
    memset(qbuf, 0xa5, sizeof qbuf);
    CHECK(used + 2 <= sizeof qbuf);
    CHECK(pEvtGetQueryInfo(dq, EvtQueryNames, used, (PEVT_VARIANT)(qbuf + 1), &used));
    CHECK(qbuf[0] == 0xa5 && qbuf[used + 1] == 0xa5);
    EVT_VARIANT v = load_var(qbuf + 1);
    CHECK(v.Type == (EvtVarTypeString | EVT_VARIANT_TYPE_ARRAY) && v.Count == 1);
    CHECK(wbuf_eq((const BYTE *)load_wptr((const BYTE *)v.StringArr), L"System"));

    CHECK(!pEvtGetQueryInfo(dq, EvtQueryStatuses, 0, NULL, &used) &&
          GetLastError() == ERROR_INSUFFICIENT_BUFFER && used == sizeof(EVT_VARIANT) + 4);
    memset(qbuf, 0x5a, sizeof qbuf);
    CHECK(pEvtGetQueryInfo(dq, EvtQueryStatuses, used, (PEVT_VARIANT)(qbuf + 1), &used));
    CHECK(qbuf[0] == 0x5a && qbuf[used + 1] == 0x5a);
    v = load_var(qbuf + 1);
    CHECK(v.Type == (EvtVarTypeUInt32 | EVT_VARIANT_TYPE_ARRAY) && v.Count == 1);
    CHECK(load_u32((const BYTE *)v.UInt32Arr) == ERROR_SUCCESS);
    CHECK(pEvtClose(dq));

    // 2. Structured XML QueryList with multiple Query IDs + tolerated missing channel.
    static const WCHAR xml_query[] =
        L"<QueryList>"
        L"<Query Id='5'><Select Path='System'>*</Select></Query>"
        L"<Query Id='9'><Select Path='System'>*[System[(EventID=6005)]]</Select>"
        L"<Select Path='WevtGuestMissing'>*</Select></Query>"
        L"</QueryList>";
    CHECK(!pEvtQuery(NULL, NULL, xml_query, EvtQueryChannelPath) &&
          GetLastError() == ERROR_EVT_CHANNEL_NOT_FOUND);
    CHECK(!pEvtQuery(NULL, NULL, L"<QueryList><Query Id='bad'><Select Path='System'>*</Select></Query></QueryList>",
                     EvtQueryChannelPath) &&
          GetLastError() == ERROR_EVT_INVALID_QUERY);

    EVT_HANDLE q = pEvtQuery(NULL, NULL, xml_query, EvtQueryChannelPath | EvtQueryTolerateQueryErrors);
    CHECK(q);
    CHECK(!pEvtGetQueryInfo(q, EvtQueryNames, 0, NULL, &used) &&
          GetLastError() == ERROR_INSUFFICIENT_BUFFER && used + 2 <= sizeof qbuf);
    memset(qbuf, 0xa5, sizeof qbuf);
    CHECK(pEvtGetQueryInfo(q, EvtQueryNames, used, (PEVT_VARIANT)(qbuf + 1), &used));
    CHECK(qbuf[0] == 0xa5 && qbuf[used + 1] == 0xa5);
    v = load_var(qbuf + 1);
    CHECK(v.Type == (EvtVarTypeString | EVT_VARIANT_TYPE_ARRAY) && v.Count == 3);
    const BYTE *ptrs = (const BYTE *)v.StringArr;
    CHECK(wbuf_eq((const BYTE *)load_wptr(ptrs), L"System"));
    CHECK(wbuf_eq((const BYTE *)load_wptr(ptrs + 8), L"System"));
    CHECK(wbuf_eq((const BYTE *)load_wptr(ptrs + 16), L"WevtGuestMissing"));

    CHECK(!pEvtGetQueryInfo(q, EvtQueryStatuses, 0, NULL, &used) &&
          GetLastError() == ERROR_INSUFFICIENT_BUFFER && used == sizeof(EVT_VARIANT) + 12);
    memset(qbuf, 0x3c, sizeof qbuf);
    CHECK(pEvtGetQueryInfo(q, EvtQueryStatuses, used, (PEVT_VARIANT)(qbuf + 1), &used));
    CHECK(qbuf[0] == 0x3c && qbuf[used + 1] == 0x3c);
    v = load_var(qbuf + 1);
    CHECK(v.Type == (EvtVarTypeUInt32 | EVT_VARIANT_TYPE_ARRAY) && v.Count == 3);
    const BYTE *st_arr = (const BYTE *)v.UInt32Arr;
    CHECK(load_u32(st_arr) == ERROR_SUCCESS &&
          load_u32(st_arr + 4) == ERROR_SUCCESS &&
          load_u32(st_arr + 8) == ERROR_EVT_CHANNEL_NOT_FOUND);

    // Pull event 6005 and inspect EvtGetEventInfo (Path + QueryIDs [5, 9]).
    EVT_HANDLE ev = NULL;
    DWORD returned = 0;
    CHECK(pEvtNext(q, 1, &ev, 0, 0, &returned) && returned == 1 && ev);
    CHECK(!pEvtGetEventInfo(ev, EvtEventPath, 0, NULL, &used) &&
          GetLastError() == ERROR_INSUFFICIENT_BUFFER && used + 2 <= sizeof qbuf);
    memset(qbuf, 0xc3, sizeof qbuf);
    CHECK(pEvtGetEventInfo(ev, EvtEventPath, used, (PEVT_VARIANT)(qbuf + 1), &used));
    CHECK(qbuf[0] == 0xc3 && qbuf[used + 1] == 0xc3);
    v = load_var(qbuf + 1);
    CHECK(v.Type == EvtVarTypeString && wbuf_eq((const BYTE *)v.StringVal, L"System"));

    CHECK(!pEvtGetEventInfo(ev, EvtEventQueryIDs, 0, NULL, &used) &&
          GetLastError() == ERROR_INSUFFICIENT_BUFFER && used == sizeof(EVT_VARIANT) + 8);
    memset(qbuf, 0x66, sizeof qbuf);
    CHECK(pEvtGetEventInfo(ev, EvtEventQueryIDs, used, (PEVT_VARIANT)(qbuf + 1), &used));
    CHECK(qbuf[0] == 0x66 && qbuf[used + 1] == 0x66);
    v = load_var(qbuf + 1);
    CHECK(v.Type == (EvtVarTypeUInt32 | EVT_VARIANT_TYPE_ARRAY) && v.Count == 2);
    CHECK(load_u32((const BYTE *)v.UInt32Arr) == 5 &&
          load_u32((const BYTE *)v.UInt32Arr + 4) == 9);

    // Invalid handles & parameters on EvtGetEventInfo / EvtGetQueryInfo.
    CHECK(!pEvtGetEventInfo(q, EvtEventPath, 0, NULL, &used) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pEvtGetEventInfo(ev, EvtEventPropertyIdEND, 0, NULL, &used) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pEvtGetEventInfo(ev, EvtEventPath, 16, NULL, &used) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pEvtGetQueryInfo(ev, EvtQueryNames, 0, NULL, &used) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pEvtGetQueryInfo(q, EvtQueryPropertyIdEND, 0, NULL, &used) && GetLastError() == ERROR_INVALID_PARAMETER);

    // 3. Subscription handle with EvtGetQueryInfo.
    HANDLE sig = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(sig);
    CHECK(!pEvtSubscribe(NULL, sig, L"WevtGuestMissingSub", NULL, NULL, NULL, NULL,
                         EvtSubscribeToFutureEvents) &&
          GetLastError() == ERROR_EVT_CHANNEL_NOT_FOUND);
    EVT_HANDLE sub = pEvtSubscribe(NULL, sig, L"WevtGuestMissingSub", NULL, NULL, NULL, NULL,
                                   EvtSubscribeToFutureEvents | EvtSubscribeTolerateQueryErrors);
    CHECK(sub);
    CHECK(pEvtGetQueryInfo(sub, EvtQueryStatuses, sizeof qbuf - 2, (PEVT_VARIANT)(qbuf + 1), &used));
    v = load_var(qbuf + 1);
    CHECK(v.Count == 1 && load_u32((const BYTE *)v.UInt32Arr) == ERROR_EVT_CHANNEL_NOT_FOUND);
    CHECK(pEvtClose(sub) && CloseHandle(sig));

    // 4. EvtFormatMessage (9-arg Win64 ABI, WCHAR counts, odd-aligned buffers, honest errors).
    EVT_HANDLE pm = pEvtOpenPublisherMetadata(NULL, L"EventLog", NULL, 0, 0);
    CHECK(pm);
    CHECK(!pEvtFormatMessage(pm, ev, 0, 0, NULL, EvtFormatMessageEvent, 0, NULL, &used) &&
          GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    static const WCHAR expected_msg[] = L"The Event log service was started.";
    CHECK(used == wcslen(expected_msg) + 1);
    BYTE fbuf[2048];
    memset(fbuf, 0xee, sizeof fbuf);
    CHECK(pEvtFormatMessage(pm, ev, 0, 0, NULL, EvtFormatMessageEvent, used, (LPWSTR)(fbuf + 1), &used));
    CHECK(fbuf[0] == 0xee && fbuf[used * 2 + 1] == 0xee);
    CHECK(wbuf_eq(fbuf + 1, expected_msg));

    WCHAR wbuf[1024];
    CHECK(pEvtFormatMessage(NULL, ev, 0, 0, NULL, EvtFormatMessageLevel, 1024, wbuf, &used));
    CHECK(wcscmp(wbuf, L"Information") == 0 && used == wcslen(L"Information") + 1);
    CHECK(pEvtFormatMessage(NULL, ev, 0, 0, NULL, EvtFormatMessageOpcode, 1024, wbuf, &used));
    CHECK(wcscmp(wbuf, L"Info") == 0);
    CHECK(pEvtFormatMessage(pm, ev, 0, 0, NULL, EvtFormatMessageChannel, 1024, wbuf, &used));
    CHECK(wcscmp(wbuf, L"System") == 0);
    CHECK(pEvtFormatMessage(pm, ev, 0, 0, NULL, EvtFormatMessageProvider, 1024, wbuf, &used));
    CHECK(wcscmp(wbuf, L"EventLog") == 0);

    CHECK(!pEvtFormatMessage(pm, ev, 0, 0, NULL, EvtFormatMessageTask, 1024, wbuf, &used) &&
          GetLastError() == ERROR_EVT_MESSAGE_NOT_FOUND);
    CHECK(!pEvtFormatMessage(NULL, ev, 0, 0, NULL, EvtFormatMessageKeyword, 1024, wbuf, &used) &&
          GetLastError() == ERROR_EVT_MESSAGE_NOT_FOUND);
    CHECK(!pEvtFormatMessage(pm, ev, 100, 0, NULL, EvtFormatMessageId, 1024, wbuf, &used) &&
          GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pEvtFormatMessage(pm, NULL, 100, 0, NULL, EvtFormatMessageId, 1024, wbuf, &used) &&
          GetLastError() == ERROR_EVT_MESSAGE_ID_NOT_FOUND);

    CHECK(pEvtFormatMessage(pm, ev, 0, 0, NULL, EvtFormatMessageXml, 1024, wbuf, &used));
    CHECK(wcsstr(wbuf, L"<RenderingInfo Culture='en-US'>") != NULL);
    CHECK(wcsstr(wbuf, L"<Message>The Event log service was started.</Message>") != NULL);
    CHECK(wcsstr(wbuf, L"<Level>Information</Level>") != NULL);
    CHECK(wcsstr(wbuf, L"<Opcode>Info</Opcode>") != NULL);
    CHECK(wcsstr(wbuf, L"<Channel>System</Channel>") != NULL);
    CHECK(wcsstr(wbuf, L"<Provider>EventLog</Provider>") != NULL);

    // 5. EvtGetObjectArraySize & EvtGetObjectArrayProperty via publisher metadata.
    EVT_HANDLE core_pm = pEvtOpenPublisherMetadata(NULL, L"Microsoft-Windows-Eventlog", NULL, 0, 0);
    CHECK(core_pm);
    EVT_VARIANT hv;
    memset(&hv, 0, sizeof hv);
    CHECK(pEvtGetPublisherMetadataProperty(core_pm, EvtPublisherMetadataChannelReferences, 0, sizeof hv, &hv, &used));
    CHECK(hv.Type == EvtVarTypeEvtHandle && hv.EvtHandleVal != NULL);
    EVT_HANDLE chans = hv.EvtHandleVal;
    DWORD count = 0;
    CHECK(pEvtGetObjectArraySize(chans, &count) && count >= 6);
    BOOL found_system = FALSE;
    for (DWORD i = 0; i < count; i++) {
        CHECK(!pEvtGetObjectArrayProperty(chans, EvtPublisherMetadataChannelReferencePath, i, 0, 0, NULL, &used) &&
              GetLastError() == ERROR_INSUFFICIENT_BUFFER && used + 2 <= sizeof qbuf);
        memset(qbuf, 0x99, sizeof qbuf);
        CHECK(pEvtGetObjectArrayProperty(chans, EvtPublisherMetadataChannelReferencePath, i, 0, used,
                                         (PEVT_VARIANT)(qbuf + 1), &used));
        CHECK(qbuf[0] == 0x99 && qbuf[used + 1] == 0x99);
        v = load_var(qbuf + 1);
        CHECK(v.Type == EvtVarTypeString);
        if (wbuf_eq((const BYTE *)v.StringVal, L"System")) {
            found_system = TRUE;
            EVT_VARIANT idv = {0}, flv = {0};
            CHECK(pEvtGetObjectArrayProperty(chans, EvtPublisherMetadataChannelReferenceID, i, 0, sizeof idv, &idv, &used));
            CHECK(idv.Type == EvtVarTypeUInt32 && idv.UInt32Val == 8);
            CHECK(pEvtGetObjectArrayProperty(chans, EvtPublisherMetadataChannelReferenceFlags, i, 0, sizeof flv, &flv, &used));
            CHECK(flv.Type == EvtVarTypeUInt32 && flv.UInt32Val == 0);
        }
    }
    CHECK(found_system);
    CHECK(!pEvtGetObjectArrayProperty(chans, EvtPublisherMetadataChannelReferenceIndex, count, 0, sizeof hv, &hv, &used) &&
          GetLastError() == ERROR_INVALID_INDEX);
    CHECK(!pEvtGetObjectArrayProperty(chans, EvtPublisherMetadataLevelName, 0, 0, sizeof hv, &hv, &used) &&
          GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pEvtClose(chans));

    // Imported channel reference for "EventLog" -> "System" with EvtChannelReferenceImported.
    CHECK(pEvtGetPublisherMetadataProperty(pm, EvtPublisherMetadataChannelReferences, 0, sizeof hv, &hv, &used));
    EVT_HANDLE el_chans = hv.EvtHandleVal;
    CHECK(el_chans && pEvtGetObjectArraySize(el_chans, &count) && count >= 1);
    EVT_VARIANT flv = {0};
    CHECK(pEvtGetObjectArrayProperty(el_chans, EvtPublisherMetadataChannelReferenceFlags, 0, 0, sizeof flv, &flv, &used));
    CHECK(flv.Type == EvtVarTypeUInt32 && flv.UInt32Val == EvtChannelReferenceImported);
    CHECK(pEvtClose(el_chans));

    // Empty Levels array (no invented metadata).
    CHECK(pEvtGetPublisherMetadataProperty(core_pm, EvtPublisherMetadataLevels, 0, sizeof hv, &hv, &used));
    EVT_HANDLE lvls = hv.EvtHandleVal;
    count = 99;
    CHECK(lvls && pEvtGetObjectArraySize(lvls, &count) && count == 0);
    CHECK(!pEvtGetObjectArrayProperty(lvls, EvtPublisherMetadataLevelName, 0, 0, sizeof hv, &hv, &used) &&
          GetLastError() == ERROR_INVALID_INDEX);
    CHECK(pEvtClose(lvls));

    // 6. EvtOpenEventMetadataEnum / EvtNextEventMetadata / EvtGetEventMetadataProperty.
    CHECK(!pEvtOpenEventMetadataEnum(pm, 1) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pEvtOpenEventMetadataEnum(NULL, 0) && GetLastError() == ERROR_INVALID_HANDLE);
    EVT_HANDLE em = pEvtOpenEventMetadataEnum(pm, 0);
    CHECK(em);
    CHECK(!pEvtNextEventMetadata(em, 1) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pEvtNextEventMetadata(em, 0) && GetLastError() == ERROR_NO_MORE_ITEMS);
    CHECK(!pEvtGetEventMetadataProperty(pm, EventMetadataEventID, 0, sizeof hv, &hv, &used) &&
          GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pEvtGetEventMetadataProperty(em, EventMetadataEventID, 1, sizeof hv, &hv, &used) &&
          GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(pEvtClose(em));
    CHECK(pEvtClose(core_pm));
    CHECK(pEvtClose(pm));
    CHECK(pEvtClose(ev));
    CHECK(pEvtClose(q));

    puts("PASS services_wevt_more");
    return 0;
}
