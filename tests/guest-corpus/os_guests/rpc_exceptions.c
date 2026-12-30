// Verify that synchronous exceptions raised inside rpcrt4 exports expose a
// consistent export call site in both ExceptionAddress and ContextRecord->Rip,
// unwind cleanly through enclosing __finally/__except frames, and return to
// the caller on unchanged EXCEPTION_CONTINUE_EXECUTION from a VEH.
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>

static volatile unsigned frames, filters, aborted;
static volatile DWORD seen;
static void *volatile fault_pc;
static void *volatile saved_pc;

static int examine(EXCEPTION_POINTERS *p) {
    EXCEPTION_RECORD *e = p->ExceptionRecord;
    ++filters;
    seen = e->ExceptionCode;
    fault_pc = e->ExceptionAddress;
    saved_pc = p->ContextRecord ? (void *)(uintptr_t)p->ContextRecord->Rip : NULL;
    if (!p->ContextRecord || !e->ExceptionAddress || fault_pc != saved_pc) aborted++;
    return EXCEPTION_EXECUTE_HANDLER;
}

static RPC_MESSAGE bad_msg = {.DataRepresentation = NDR_LOCAL_DATA_REPRESENTATION, .BufferLength = 0};

__attribute__((noinline)) static void escalate(int which) {
    __try {
        if (which == 0) RpcRaiseException(RPC_X_BAD_STUB_DATA);
        else if (which == 1) NdrServerCall2(NULL);
        else if (which == 2) NdrServerCallAll(NULL);
        else if (which == 3) NdrServerCall2(&bad_msg);
        else RaiseException(0xe1d20001u, 0, 0, NULL);
    } __finally {
        if (AbnormalTermination()) ++frames;
        else ++aborted;
    }
}

__attribute__((noinline)) static int capture(int i) {
    __try {
        escalate(i);
    } __except (examine(GetExceptionInformation())) {
        return 1;
    }
    return 0;
}

static volatile DWORD veh_target_code;
static volatile unsigned veh_hits;
static void *volatile veh_expected_addr;

static LONG CALLBACK continue_export(EXCEPTION_POINTERS *ep) {
    if (veh_target_code && ep->ExceptionRecord->ExceptionCode == veh_target_code) {
        if (ep->ExceptionRecord->ExceptionAddress == veh_expected_addr &&
            ep->ContextRecord->Rip == (uintptr_t)veh_expected_addr) {
            veh_hits++;
        }
        veh_target_code = 0;
        ep->ContextRecord->Rax = 0x42;
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

int main(void) {
    HMODULE rpc = GetModuleHandleA("rpcrt4.dll");
    CHECK(rpc != NULL);
    void *fn_raise = (void *)GetProcAddress(rpc, "RpcRaiseException");
    void *fn_call2 = (void *)GetProcAddress(rpc, "NdrServerCall2");
    void *fn_callall = (void *)GetProcAddress(rpc, "NdrServerCallAll");
    CHECK(fn_raise && fn_call2 && fn_callall);

    void *expected_pc[] = {fn_raise, fn_call2, fn_callall, fn_call2, NULL};
    DWORD expected_code[] = {
        RPC_X_BAD_STUB_DATA,
        RPC_S_INVALID_ARG,
        RPC_S_INVALID_ARG,
        RPC_X_BAD_STUB_DATA,
        0xe1d20001u,
    };

    for (unsigned i = 0; i < 5; ++i) {
        fault_pc = NULL;
        saved_pc = NULL;
        int caught = capture((int)i);
        if (caught != 1 || frames != i + 1 || filters != i + 1 || aborted != 0 ||
            seen != expected_code[i] || (expected_pc[i] && fault_pc != expected_pc[i])) {
            fprintf(stderr, "case=%u caught=%d finally=%u filters=%u bad=%u code=%lx rec=%p ctx=%p exp=%p\n",
                    i, caught, frames, filters, aborted, (unsigned long)seen,
                    fault_pc, saved_pc, expected_pc[i]);
        }
        CHECK(caught == 1 && frames == i + 1 && filters == i + 1 && aborted == 0);
        CHECK(seen == expected_code[i]);
        if (expected_pc[i]) CHECK(fault_pc == expected_pc[i]);
    }

    // Continuing at the synthetic export entry with unchanged RIP/RSP must
    // return cleanly to the caller rather than re-entering the export.
    void *veh = AddVectoredExceptionHandler(1, continue_export);
    CHECK(veh != NULL);
    veh_expected_addr = fn_raise;
    veh_target_code = 0xe1d20002u;
    typedef uintptr_t(RPC_ENTRY * RaiseRetFn)(DWORD);
    uintptr_t resumed_rax = ((RaiseRetFn)fn_raise)(0xe1d20002u);
    CHECK(RemoveVectoredExceptionHandler(veh) != 0);
    CHECK(veh_hits == 1 && resumed_rax == 0x42);

    puts("PASS rpc_exceptions");
    return 0;
}
