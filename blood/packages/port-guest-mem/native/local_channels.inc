// SPDX-License-Identifier: MIT OR Apache-2.0
// Local endpoints are scoped to a runner process family. No TCP listeners.
// All arguments refer to host-owned buffers or previously imported handles.
#include "local_channels.h"
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/stat.h>
#include <sys/file.h>
#include <sys/time.h>
#include <poll.h>
#include <pthread.h>
#include <fcntl.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

enum { IPC_MAX_EXPORT = 128, IPC_EXIT = 1, IPC_PIPE = 2 };
typedef struct {
    uint64_t h;
    int type;
    int fd;
    uint32_t access;
} ipc_export;
static _Thread_local int ipc_transfer[IPC_MAX_EXPORT];
static _Thread_local size_t ipc_transfer_len;
static _Thread_local struct {
    size_t count;
    ipc_export objects[IPC_MAX_EXPORT];
} ipc_batch;
static char ipc_scope[64];
static int ipc_family_fd = -1;
static pthread_once_t ipc_once = PTHREAD_ONCE_INIT;
static int ipc_exit_writer = -1;
static pthread_mutex_t ipc_exit_mu = PTHREAD_MUTEX_INITIALIZER;
static ipc_export ipc_incoming[IPC_MAX_EXPORT];
static size_t ipc_count;

static void ipc_finish(void) {
    // Keep the namespace valid across child exit, server stop and restart.
    // An empty directory may still be in use by another family member.
    if (ipc_family_fd >= 0) {
        if (!flock(ipc_family_fd, LOCK_EX | LOCK_NB))
            (void)rmdir(ipc_scope);
        close(ipc_family_fd);
        ipc_family_fd = -1;
    }
}

static void ipc_setup(void) {
    const char *root = getenv("ASPF_LOCAL_FAMILY");
    struct stat st;
    const size_t base_len = sizeof("/tmp/aspf-") - 1;
    if (root && strlen(root) == sizeof("/tmp/aspf-XXXXXX") - 1 &&
        !memcmp(root, "/tmp/aspf-", base_len) && !strchr(root + base_len, '/') && !lstat(root, &st) &&
        S_ISDIR(st.st_mode) && (st.st_mode & 0777) == 0700 && st.st_uid == geteuid()) {
        memcpy(ipc_scope, root, strlen(root) + 1);
        const char *s = getenv("ASPF_LOCAL_HANDLES");
        while (s && *s && ipc_count < IPC_MAX_EXPORT) {
            unsigned long long h;
            int type, fd, n = 0;
            unsigned int access;
            int scanned = sscanf(s, "%llx:%d:%d:%x;%n", &h, &type, &fd, &access, &n);
            if (scanned != 4 || !n || fd < 3 || (type != IPC_EXIT && type != IPC_PIPE))
                break;
            if (fstat(fd, &st) || !S_ISSOCK(st.st_mode))
                break;
            int family = 0;
            socklen_t sl = sizeof(family);
            if (getsockopt(fd, SOL_SOCKET, SO_TYPE, &family, &sl) || family != SOCK_STREAM)
                break;
            fcntl(fd, F_SETFD, FD_CLOEXEC);
            ipc_incoming[ipc_count++] = (ipc_export){h, type, fd, access};
            s += n;
        }
    } else {
        char pattern[] = "/tmp/aspf-XXXXXX";
        if (!mkdtemp(pattern))
            return;
        memcpy(ipc_scope, pattern, sizeof(pattern));
    }
    // Each statically linked shard can instantiate this native unit. All
    // of them must discover the same scope before the first CreateProcess,
    // including a root whose first operation is RpcServerListen.
    ipc_family_fd = open(ipc_scope, O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW);
    if (ipc_family_fd < 0 || flock(ipc_family_fd, LOCK_SH | LOCK_NB)) {
        if (ipc_family_fd >= 0)
            close(ipc_family_fd);
        *ipc_scope = 0;
        return;
    }
    if (!root || strcmp(root, ipc_scope))
        (void)setenv("ASPF_LOCAL_FAMILY", ipc_scope, 1);
    atexit(ipc_finish);
}
static int ipc_address(struct sockaddr_un *addr, int channel, const uint8_t *name, uint64_t n) {
    pthread_once(&ipc_once, ipc_setup);
    if (!*ipc_scope || !name || !n || n > 4096)
        return 0;
    // Only derived identifiers appear in the socket directory. Never append
    // a guest-controlled path component to a host path.
    uint64_t v = UINT64_C(14695981039346656037);
    for (size_t i = 0; i < n; i++)
        v = (v ^ name[i]) * UINT64_C(1099511628211);
    memset(addr, 0, sizeof(*addr));
    addr->sun_family = AF_UNIX;
    int len = snprintf(addr->sun_path, sizeof(addr->sun_path), "%s/%c_%016llx", ipc_scope,
                       channel ? 'r' : 'p', (unsigned long long)v);
    return len > 0 && (size_t)len < sizeof(addr->sun_path);
}
static int ipc_non_sigpipe(int fd) {
    if (fd < 0)
        return fd;
    fcntl(fd, F_SETFD, FD_CLOEXEC);
#ifdef SO_NOSIGPIPE
    int on = 1;
    setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &on, sizeof(on));
#endif
    return fd;
}
static int ipc_listener(int ch, const uint8_t *name, size_t n, int queue) {
    struct sockaddr_un sa;
    if (!ipc_address(&sa, ch, name, n))
        return -1;
    int fd = ipc_non_sigpipe(socket(AF_UNIX, SOCK_STREAM, 0));
    if (fd < 0)
        return -1;
    if (bind(fd, (struct sockaddr *)&sa, sizeof(sa)) < 0) {
        close(fd);
        return -1;
    }
    if (ch && fcntl(fd, F_SETFL, O_NONBLOCK) < 0) {
        unlink(sa.sun_path);
        close(fd);
        return -1;
    }
    if (listen(fd, queue) < 0) {
        unlink(sa.sun_path);
        close(fd);
        return -1;
    }
    return fd;
}
// Remove only the listener's own name. A successful export closes the
// sender's descriptor without unlinking the receiver's inherited endpoint.
static void ipc_release_listener(int fd) {
    struct sockaddr_un sa;
    socklen_t size = sizeof(sa);
    if (!getsockname(fd, (struct sockaddr *)&sa, &size) && sa.sun_family == AF_UNIX && sa.sun_path[0]) {
        sa.sun_path[sizeof(sa.sun_path) - 1] = 0;
        unlink(sa.sun_path);
    }
    close(fd);
}
static int ipc_dial(int ch, const uint8_t *name, size_t n) {
    struct sockaddr_un sa;
    if (!ipc_address(&sa, ch, name, n))
        return -1;
    int fd = ipc_non_sigpipe(socket(AF_UNIX, SOCK_STREAM, 0));
    if (fd < 0)
        return -1;
    if (connect(fd, (struct sockaddr *)&sa, sizeof(sa)) < 0) {
        close(fd);
        return -1;
    }
    return fd;
}
static int ipc_io(int fd, void *bytes, size_t n, int write_data, int exact) {
    size_t done = 0;
    do {
        ssize_t cnt;
        if (write_data) {
#ifdef MSG_NOSIGNAL
            cnt = send(fd, (uint8_t *)bytes + done, n - done, MSG_NOSIGNAL);
#else
            cnt = send(fd, (uint8_t *)bytes + done, n - done, 0);
#endif
        } else
            cnt = recv(fd, (uint8_t *)bytes + done, n - done, 0);
        if (cnt < 0 && errno == EINTR)
            continue;
        if (cnt <= 0)
            return done ? (int)done : -1;
        done += (size_t)cnt;
    } while ((write_data || exact) && done < n);
    return (int)done;
}
// Exit is signalled once, with a full DWORD. Each holder reads via MSG_PEEK
// so multiple waits or GetExitCodeProcess calls need no shared file offset.
static int ipc_parent_fd(void) {
    pthread_mutex_lock(&ipc_exit_mu);
    static int reader = -1;
    if (reader < 0) {
        int pair[2];
        if (socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0) {
            reader = ipc_non_sigpipe(pair[0]);
            ipc_exit_writer = ipc_non_sigpipe(pair[1]);
        }
    }
    pthread_mutex_unlock(&ipc_exit_mu);
    return reader;
}

static void ipc_discard_batch(int launched) {
    for (size_t i = 0; i < ipc_batch.count; ++i) {
        ipc_export *o = &ipc_batch.objects[i];
        if (o->type == IPC_PIPE) {
            if (launched)
                close(o->fd);
            else
                ipc_release_listener(o->fd);
        }
    }
    ipc_batch.count = 0;
}
int aspf_mem_child_actions(posix_spawn_file_actions_t *actions, char ***envp) {
    pthread_once(&ipc_once, ipc_setup);
    if (!*ipc_scope)
        return ipc_batch.count ? ENOMEM : 0;
    size_t n = 0;
    while ((*envp)[n])
        ++n;
    // Reserve two entries and a trailing null; the caller releases each
    // string separately even when a later spawn action fails.
    char **out = realloc(*envp, (n + 3) * sizeof(*out));
    if (!out)
        return ENOMEM;
    *envp = out;
    char buf[IPC_MAX_EXPORT * 64 + 32] = "ASPF_LOCAL_HANDLES=";
    size_t pos = strlen(buf);
    for (size_t i = 0; i < ipc_batch.count; ++i) {
        ipc_export *o = &ipc_batch.objects[i];
        int dest = -1;
#if defined(__APPLE__)
        dest = fcntl(o->fd, F_DUPFD_CLOEXEC, 10);
        if (dest < 0)
            return errno;
        ipc_transfer[ipc_transfer_len++] = dest;
        int err = posix_spawn_file_actions_adddup2(actions, o->fd, dest);
        if (err)
            return err;
#else
        return ENOTSUP;
#endif
        int len = snprintf(buf + pos, sizeof(buf) - pos, "%llx:%d:%d:%x;", (unsigned long long)o->h,
                           o->type, dest, o->access);
        if (len <= 0 || (size_t)len >= sizeof(buf) - pos)
            return EOVERFLOW;
        pos += (size_t)len;
    }
    if (asprintf(&out[n], "ASPF_LOCAL_FAMILY=%s", ipc_scope) < 0) {
        out[n] = NULL;
        return ENOMEM;
    }
    out[n + 1] = strdup(buf);
    out[n + 2] = NULL;
    if (!out[n + 1])
        return ENOMEM;
    return 0;
}
void aspf_mem_child_actions_done(int launched) {
    while (ipc_transfer_len)
        close(ipc_transfer[--ipc_transfer_len]);
    ipc_discard_batch(launched);
}

// Prepare one export, or look up a family-scoped endpoint. The opaque id
// returned to Blood is fd+1, so zero is always an invalid transport.
// This is a local-only, same-login channel. Kernel peer credentials
// authenticate both ends. Never use a credential or a pointer from a frame.
static int ipc_verify_peer(int fd, int deadline_required) {
#if defined(__APPLE__)
    uid_t uid;
    gid_t gid;
    if (getpeereid(fd, &uid, &gid) || uid != geteuid())
        return 0;
#else
    (void)fd;
    return 0;
#endif
    if (!deadline_required)
        return 1;
    struct timeval deadline = {15, 0};
    return !setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &deadline, sizeof(deadline)) &&
           !setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &deadline, sizeof(deadline));
}
enum {
    IPC_RESET_EXPORTS = 0,
    IPC_EXPORT_PROCESS = 1,
    IPC_IMPORT_COUNT = 2,
    IPC_IMPORTED_HANDLE = 3,
    IPC_IMPORTED_TYPE = 4,
    IPC_IMPORTED_ACCESS = 5,
    IPC_IMPORTED_FD = 6,
    IPC_PUBLISH_EXIT = 7,
    IPC_PEEK_EXIT = 8,
    IPC_ACCEPT_PIPE = 10,
    IPC_UNLINK_LISTENER = 11,
    IPC_CLOSE = 12,
    IPC_POLL = 13,
    IPC_FINISH = 14,
    IPC_ACCEPT_RPC = 20
};
enum { IPC_EXPORT_PIPE = 1, IPC_FIND_PIPE = 2, IPC_DIAL_PIPE = 3, IPC_LISTEN_RPC = 4, IPC_DIAL_RPC = 5 };
int32_t aspf_mem_local_name(uint32_t op, uint64_t key, uint32_t flags, const uint8_t *name,
                            uint64_t len) {
    int fd;
    switch (op) {
    case IPC_EXPORT_PIPE:
        if (ipc_batch.count >= IPC_MAX_EXPORT)
            return -1;
        fd = ipc_listener(0, name, len, 1);
        if (fd < 0)
            return -1;
        ipc_batch.objects[ipc_batch.count++] = (ipc_export){key, IPC_PIPE, fd, flags};
        return 1;
    case IPC_FIND_PIPE: {
        struct sockaddr_un sa;
        if (!ipc_address(&sa, 0, name, len))
            return 0;
        struct stat st;
        return !lstat(sa.sun_path, &st) && S_ISSOCK(st.st_mode);
    }
    case IPC_DIAL_PIPE: {
        int peer = ipc_dial(0, name, len);
        if (peer < 0)
            return 0;
        if (!ipc_verify_peer(peer, 0)) {
            close(peer);
            return 0;
        }
        return peer + 1;
    }
    case IPC_LISTEN_RPC:
        return ipc_listener(1, name, len, 8) + 1;
    case IPC_DIAL_RPC: {
        int peer = ipc_dial(1, name, len);
        if (peer < 0)
            return 0;
        if (!ipc_verify_peer(peer, 1)) {
            close(peer);
            return 0;
        }
        return peer + 1;
    }
    default:
        return -1;
    }
}
uint64_t aspf_mem_local_handle(uint32_t op, uint64_t a, uint64_t b) {
    int fd;
    // Ordinary images without a child launch, inherited object, or explicit
    // listener need no filesystem namespace at all.
    if (op == IPC_IMPORT_COUNT && !getenv("ASPF_LOCAL_HANDLES"))
        return 0;
    if (op != IPC_FINISH && op != IPC_PUBLISH_EXIT && op != IPC_RESET_EXPORTS)
        pthread_once(&ipc_once, ipc_setup);
    switch (op) {
    case IPC_RESET_EXPORTS:
        ipc_discard_batch(0);
        return 0;
    case IPC_EXPORT_PROCESS:
        if (ipc_batch.count >= IPC_MAX_EXPORT || (fd = ipc_parent_fd()) < 0)
            return 0;
        ipc_batch.objects[ipc_batch.count++] = (ipc_export){a, IPC_EXIT, fd, (uint32_t)b};
        return 1;
    case IPC_IMPORT_COUNT:
        return ipc_count;
    case IPC_IMPORTED_HANDLE:
        return a < ipc_count ? ipc_incoming[a].h : 0;
    case IPC_IMPORTED_TYPE:
        return a < ipc_count ? (uint32_t)ipc_incoming[a].type : 0;
    case IPC_IMPORTED_ACCESS:
        return a < ipc_count ? ipc_incoming[a].access : 0;
    case IPC_IMPORTED_FD:
        return a < ipc_count ? (uint64_t)ipc_incoming[a].fd + 1 : 0;
    case IPC_PUBLISH_EXIT:
        pthread_mutex_lock(&ipc_exit_mu);
        if (ipc_exit_writer >= 0) {
            uint32_t code = (uint32_t)a;
            (void)ipc_io(ipc_exit_writer, &code, 4, 1, 1);
            close(ipc_exit_writer);
            ipc_exit_writer = -1;
        }
        pthread_mutex_unlock(&ipc_exit_mu);
        return 0;
    case IPC_PEEK_EXIT: {
        fd = (int)a - 1;
        if (fd < 0)
            return 0;
        uint32_t code = 0;
        ssize_t count = recv(fd, &code, 4, MSG_PEEK | MSG_DONTWAIT);
        if (count < 0 && (errno == EAGAIN || errno == EINTR))
            return 259;
        return count == 4 ? code : 0xc0000001;
    }
    case IPC_ACCEPT_PIPE:
        do {
            fd = accept((int)a - 1, NULL, NULL);
        } while (fd < 0 && errno == EINTR);
        if (ipc_non_sigpipe(fd) < 0)
            return 0;
        if (!ipc_verify_peer(fd, 0)) {
            close(fd);
            return 0;
        }
        return (uint64_t)fd + 1;
    case IPC_FINISH:
        // The CLI can take its fast exit without running atexit handlers.
        ipc_finish();
        return 0;
    case IPC_UNLINK_LISTENER:
        if (a)
            ipc_release_listener((int)a - 1);
        return 0;
    case IPC_CLOSE:
        if (a)
            close((int)a - 1);
        return 0;
    case IPC_POLL: {
        struct pollfd item = {(int)a - 1, POLLIN, 0};
        int n;
        do {
            n = poll(&item, 1, (int)b);
        } while (n == -1 && errno == EINTR);
        return n > 0 && (item.revents & (POLLIN | POLLHUP | POLLERR));
    }
    case IPC_ACCEPT_RPC: {
        // Nonblocking service pump. The caller releases its shard and
        // returns to the runner between polls, including on shutdown.
        struct pollfd pfd = {(int)a - 1, POLLIN, 0};
        // Pin the socket during poll and accept. The guest worker also checks
        // the listening generation before dispatching to a server.
        int pinned = fcntl(pfd.fd, F_DUPFD_CLOEXEC, 3);
        if (pinned < 0)
            return 0;
        pfd.fd = pinned;
        if (poll(&pfd, 1, (int)b) != 1 || !(pfd.revents & POLLIN)) {
            close(pinned);
            return 0;
        }
        int peer = ipc_non_sigpipe(accept(pfd.fd, NULL, NULL));
        close(pinned);
        if (peer < 0)
            return 0;
        if (fcntl(peer, F_SETFL, 0) < 0 || !ipc_verify_peer(peer, 1)) {
            close(peer);
            return 0;
        }
        return (uint64_t)peer + 1;
    }
    default:
        return 0;
    }
}
int32_t aspf_mem_local_read(uint64_t id, uint32_t exact, uint8_t *buf, uint64_t len) {
    if (!id || len > INT32_MAX)
        return -1;
    return ipc_io((int)id - 1, buf, len, 0, exact != 0);
}
int32_t aspf_mem_local_write(uint64_t id, const uint8_t *buf, uint64_t len) {
    if (!id || len > INT32_MAX)
        return -1;
    return ipc_io((int)id - 1, (void *)buf, len, 1, 1);
}
