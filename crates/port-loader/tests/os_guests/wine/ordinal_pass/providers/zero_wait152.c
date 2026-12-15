// Verified Win64 dynamic guest test for win32u!NtUserSetWaitForQueueAttach
// backed by win32u/wait152.rs + user32 queue/input attach consumers.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef MWMO_WAITFORQUEUEATTACH
#define MWMO_WAITFORQUEUEATTACH 0x00000008u
#endif

typedef BOOL  (WINAPI *SetWaitQueueAttachFn)(BOOL);
typedef BOOL  (WINAPI *ThreadMsgQueueAttachedFn)(DWORD);
typedef DWORD (WINAPI *MsgWaitExFn)(DWORD, const HANDLE *, DWORD, DWORD, DWORD);
typedef BOOL  (WINAPI *AttachThreadInputFn)(DWORD, DWORD, BOOL);
typedef BOOL  (WINAPI *IsGuiThreadFn)(BOOL);

typedef struct {
    AttachThreadInputFn attach_fn;
    IsGuiThreadFn       is_gui_fn;
    HANDLE              ready_ev;
    HANDLE              cmd_ev;
    HANDLE              done_ev;
    DWORD               peer_tid;
    DWORD               main_tid;
    volatile LONG       cmd; // 1 = attach(peer, main), 2 = detach(peer, main), 3 = exit
    volatile BOOL       last_ok;
} PeerCtx;

static DWORD WINAPI wait152_peer(LPVOID arg) {
    PeerCtx *ctx = (PeerCtx *)arg;
    ctx->peer_tid = GetCurrentThreadId();
    if (!ctx->is_gui_fn(TRUE)) {
        return 1;
    }
    SetEvent(ctx->ready_ev);
    for (;;) {
        if (WaitForSingleObject(ctx->cmd_ev, 10000) != WAIT_OBJECT_0) {
            return 2;
        }
        LONG op = ctx->cmd;
        if (op == 3) {
            SetEvent(ctx->done_ev);
            return 0;
        }
        Sleep(20);
        if (op == 1) {
            ctx->last_ok = ctx->attach_fn(ctx->peer_tid, ctx->main_tid, TRUE);
        } else if (op == 2) {
            ctx->last_ok = ctx->attach_fn(ctx->peer_tid, ctx->main_tid, FALSE);
        }
        SetEvent(ctx->done_ev);
    }
}

static void trigger_peer(PeerCtx *ctx, LONG cmd) {
    ResetEvent(ctx->done_ev);
    ctx->last_ok = FALSE;
    ctx->cmd = cmd;
    SetEvent(ctx->cmd_ev);
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u && u32);
    CHECK(is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserSetWaitForQueueAttach, SetWaitQueueAttachFn);
    BIND(w32u, NtUserMsgWaitForMultipleObjectsEx, MsgWaitExFn);
    BIND(w32u, NtUserThreadMessageQueueAttached, ThreadMsgQueueAttachedFn);
    BIND(u32,  AttachThreadInput, AttachThreadInputFn);
    BIND(u32,  IsGUIThread, IsGuiThreadFn);
    BIND(u32,  MsgWaitForMultipleObjectsEx, MsgWaitExFn);
    BIND(u32,  IsThreadMessageQueueAttached, ThreadMsgQueueAttachedFn);

    // 1. Strict boolean validation: only 0 and 1 succeed; other values return
    //    FALSE without modifying LastError.
    const BOOL bad_vals[5] = { 2, -1, 0x100, 0x7FFFFFFF, (BOOL)0x80000000u };
    for (int i = 0; i < 5; i++) {
        SetLastError(0x13572468u);
        CHECK(NtUserSetWaitForQueueAttach(bad_vals[i]) == FALSE);
        CHECK(GetLastError() == 0x13572468u);
    }

    // Valid 0/1 succeed, initialize GUI queue, and preserve LastError.
    SetLastError(0x24681357u);
    CHECK(NtUserSetWaitForQueueAttach(TRUE) == TRUE);
    CHECK(GetLastError() == 0x24681357u);
    CHECK(IsGUIThread(FALSE) == TRUE);

    SetLastError(0xCAFE0152u);
    CHECK(NtUserSetWaitForQueueAttach(2) == FALSE);
    CHECK(GetLastError() == 0xCAFE0152u);

    SetLastError(0xBEEF0152u);
    CHECK(NtUserSetWaitForQueueAttach(FALSE) == TRUE);
    CHECK(GetLastError() == 0xBEEF0152u);

    // Spawn peer thread with a live Win32 message queue.
    PeerCtx ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.attach_fn = AttachThreadInput;
    ctx.is_gui_fn = IsGUIThread;
    ctx.main_tid  = GetCurrentThreadId();
    ctx.ready_ev  = CreateEventW(NULL, TRUE, FALSE, NULL);
    ctx.cmd_ev    = CreateEventW(NULL, FALSE, FALSE, NULL);
    ctx.done_ev   = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE unsig  = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ctx.ready_ev && ctx.cmd_ev && ctx.done_ev && unsig);

    HANDLE peer_th = CreateThread(NULL, 0, wait152_peer, &ctx, 0, NULL);
    CHECK(peer_th != NULL);
    CHECK(WaitForSingleObject(ctx.ready_ev, 5000) == WAIT_OBJECT_0);
    CHECK(ctx.peer_tid != 0 && ctx.peer_tid != ctx.main_tid);

    // 2. Disabled (bit 10 = 0): AttachThreadInput does NOT wake MsgWait,
    //    but latches bit 9; enabling bit 10 reveals the latched transition,
    //    disabling suppresses without clearing, and query clears bit 9.
    CHECK(NtUserThreadMessageQueueAttached(0) == FALSE);
    CHECK(AttachThreadInput(ctx.peer_tid, ctx.main_tid, TRUE) == TRUE);
    CHECK(MsgWaitForMultipleObjectsEx(0, NULL, 20, 0, 0) == WAIT_TIMEOUT);

    CHECK(NtUserSetWaitForQueueAttach(-1) == FALSE);
    CHECK(MsgWaitForMultipleObjectsEx(0, NULL, 0, 0, 0) == WAIT_TIMEOUT);

    CHECK(NtUserSetWaitForQueueAttach(TRUE) == TRUE);
    CHECK(MsgWaitForMultipleObjectsEx(0, NULL, 0, 0, 0) == WAIT_OBJECT_0);

    CHECK(NtUserSetWaitForQueueAttach(FALSE) == TRUE);
    CHECK(MsgWaitForMultipleObjectsEx(0, NULL, 0, 0, 0) == WAIT_TIMEOUT);

    CHECK(NtUserSetWaitForQueueAttach(TRUE) == TRUE);
    CHECK(MsgWaitForMultipleObjectsEx(0, NULL, 0, 0, 0) == WAIT_OBJECT_0);

    CHECK(NtUserThreadMessageQueueAttached(0) == TRUE);
    CHECK(MsgWaitForMultipleObjectsEx(0, NULL, 0, 0, 0) == WAIT_TIMEOUT);

    // 3. Duplicate attach (1 -> 2) and partial detach (2 -> 1) do NOT wake.
    CHECK(AttachThreadInput(ctx.peer_tid, ctx.main_tid, TRUE) == TRUE);
    CHECK(MsgWaitForMultipleObjectsEx(0, NULL, 20, 0, 0) == WAIT_TIMEOUT);
    CHECK(AttachThreadInput(ctx.peer_tid, ctx.main_tid, FALSE) == TRUE);
    CHECK(MsgWaitForMultipleObjectsEx(0, NULL, 20, 0, 0) == WAIT_TIMEOUT);

    // 4. Final detach (1 -> 0) from peer wakes blocking NtUserMsgWaitForMultipleObjectsEx.
    CHECK(NtUserSetWaitForQueueAttach(TRUE) == TRUE);
    trigger_peer(&ctx, 2);
    CHECK(NtUserMsgWaitForMultipleObjectsEx(1, &unsig, 3000, 0, 0) == WAIT_OBJECT_0 + 1);
    CHECK(WaitForSingleObject(ctx.done_ev, 5000) == WAIT_OBJECT_0);
    CHECK(ctx.last_ok == TRUE);
    CHECK(NtUserThreadMessageQueueAttached(0) == FALSE);
    CHECK(MsgWaitForMultipleObjectsEx(0, NULL, 0, 0, 0) == WAIT_TIMEOUT);

    // 5. New attach (0 -> 1) from peer wakes blocking MsgWaitForMultipleObjectsEx.
    CHECK(NtUserSetWaitForQueueAttach(TRUE) == TRUE);
    trigger_peer(&ctx, 1);
    CHECK(MsgWaitForMultipleObjectsEx(1, &unsig, 3000, 0, 0) == WAIT_OBJECT_0 + 1);
    CHECK(WaitForSingleObject(ctx.done_ev, 5000) == WAIT_OBJECT_0);
    CHECK(ctx.last_ok == TRUE);
    CHECK(IsThreadMessageQueueAttached(ctx.peer_tid) == TRUE);
    CHECK(MsgWaitForMultipleObjectsEx(0, NULL, 0, 0, 0) == WAIT_TIMEOUT);

    CHECK(AttachThreadInput(ctx.peer_tid, ctx.main_tid, FALSE) == TRUE);
    CHECK(NtUserThreadMessageQueueAttached(0) == FALSE);

    // 6. MWMO_WAITFORQUEUEATTACH (0x8) wakes even when bit 10 was 0 and
    //    clears the enable on return, leaving future transitions latched.
    CHECK(NtUserSetWaitForQueueAttach(FALSE) == TRUE);
    trigger_peer(&ctx, 1);
    CHECK(NtUserMsgWaitForMultipleObjectsEx(0, NULL, 3000, 0, MWMO_WAITFORQUEUEATTACH) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(ctx.done_ev, 5000) == WAIT_OBJECT_0);
    CHECK(ctx.last_ok == TRUE);
    CHECK(NtUserThreadMessageQueueAttached(0) == TRUE);
    CHECK(AttachThreadInput(ctx.peer_tid, ctx.main_tid, FALSE) == TRUE);
    CHECK(MsgWaitForMultipleObjectsEx(0, NULL, 0, 0, 0) == WAIT_TIMEOUT);
    CHECK(NtUserSetWaitForQueueAttach(TRUE) == TRUE);
    CHECK(MsgWaitForMultipleObjectsEx(0, NULL, 0, 0, 0) == WAIT_OBJECT_0);
    CHECK(NtUserThreadMessageQueueAttached(0) == FALSE);
    CHECK(NtUserSetWaitForQueueAttach(FALSE) == TRUE);

    // Cleanly stop peer thread and release handles.
    trigger_peer(&ctx, 3);
    CHECK(WaitForSingleObject(ctx.done_ev, 5000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(peer_th, 5000) == WAIT_OBJECT_0);
    CHECK(CloseHandle(peer_th));
    CHECK(CloseHandle(unsig));
    CHECK(CloseHandle(ctx.done_ev));
    CHECK(CloseHandle(ctx.cmd_ev));
    CHECK(CloseHandle(ctx.ready_ev));

    puts("PASS zero_wait152");
    return 0;
}
