// SPDX-License-Identifier: MIT OR Apache-2.0
// Minimal macOS POSIX async process helper for `port-runner-cli`.
// Uses `posix_spawn` directly (never `/bin/sh -c`, never `system()`), tracks
// live child PIDs under a mutex so PID reuse cannot hit unrelated processes,
// and reaps detached children on a joinable background reaper thread so no
// zombie processes accumulate.

#define _DARWIN_C_SOURCE 1

#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#endif

#if defined(__APPLE__) && (!defined(TARGET_OS_IPHONE) || !TARGET_OS_IPHONE)
#define ASPF_CLI_MACOS 1
#include <mach-o/dyld.h>
#include <spawn.h>
#include "../../port-guest-mem/native/local_channels.h"
#else
#define ASPF_CLI_MACOS 0
#endif

#define ASPF_MAX_PACKED_STRS 16384u
#define ASPF_MAX_PACKED_BYTES (2u * 1024u * 1024u)
#define ASPF_MAX_TRACKED_PROCS 4096u
#define ASPF_KILL_REAP_ITERS 200
#define ASPF_REAP_SLEEP_NS 10000000L

typedef struct {
    pid_t pid;
    char *cleanup_path;
} aspf_detached_t;

static pthread_mutex_t g_proc_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_reaper_cv = PTHREAD_COND_INITIALIZER;
static pid_t *g_tracked = NULL;
static size_t g_tracked_len = 0;
#if ASPF_CLI_MACOS
static size_t g_tracked_cap = 0;
#endif
static aspf_detached_t *g_detached = NULL;
static size_t g_detached_len = 0;
static size_t g_detached_cap = 0;
static pthread_t g_reaper_thread;
static int g_reaper_running = 0;
static int g_reaper_joinable = 0;
static int g_reaper_stop = 0;

#if ASPF_CLI_MACOS
static uint32_t rd_u32_le(const uint8_t *p) {
    return (uint32_t)p[0]
        | ((uint32_t)p[1] << 8)
        | ((uint32_t)p[2] << 16)
        | ((uint32_t)p[3] << 24);
}
#endif

static char *dup_cstr_checked(const uint8_t *src, uint32_t len, int *err_out) {
    if (len > 0 && src == NULL) {
        *err_out = EINVAL;
        return NULL;
    }
    if (len > ASPF_MAX_PACKED_BYTES) {
        *err_out = E2BIG;
        return NULL;
    }
    if (len > 0 && memchr(src, 0, len) != NULL) {
        *err_out = EINVAL;
        return NULL;
    }
    char *out = (char *)malloc((size_t)len + 1u);
    if (out == NULL) {
        *err_out = ENOMEM;
        return NULL;
    }
    if (len > 0) {
        memcpy(out, src, len);
    }
    out[len] = '\0';
    return out;
}

#if ASPF_CLI_MACOS
static void free_strv(char **vec) {
    if (vec == NULL) {
        return;
    }
    for (size_t i = 0; vec[i] != NULL; i++) {
        free(vec[i]);
    }
    free(vec);
}

static char **unpack_strv(const uint8_t *buf, uint32_t len, int *err_out) {
    if (len == 0) {
        char **empty = (char **)calloc(1u, sizeof(char *));
        if (empty == NULL) {
            *err_out = ENOMEM;
        }
        return empty;
    }
    if (buf == NULL || len < 4u || len > ASPF_MAX_PACKED_BYTES) {
        *err_out = EINVAL;
        return NULL;
    }
    uint32_t count = rd_u32_le(buf);
    if (count > ASPF_MAX_PACKED_STRS) {
        *err_out = E2BIG;
        return NULL;
    }
    char **vec = (char **)calloc((size_t)count + 1u, sizeof(char *));
    if (vec == NULL) {
        *err_out = ENOMEM;
        return NULL;
    }
    uint32_t off = 4u;
    for (uint32_t i = 0; i < count; i++) {
        if (off > len || len - off < 4u) {
            *err_out = EINVAL;
            free_strv(vec);
            return NULL;
        }
        uint32_t slen = rd_u32_le(buf + off);
        off += 4u;
        if (slen > len - off) {
            *err_out = EINVAL;
            free_strv(vec);
            return NULL;
        }
        int e = 0;
        vec[i] = dup_cstr_checked(slen > 0 ? (buf + off) : (const uint8_t *)"", slen, &e);
        if (vec[i] == NULL) {
            *err_out = e;
            free_strv(vec);
            return NULL;
        }
        off += slen;
    }
    if (off != len) {
        *err_out = EINVAL;
        free_strv(vec);
        return NULL;
    }
    return vec;
}

static int tracked_add_locked(pid_t pid) {
    if (g_tracked_len >= ASPF_MAX_TRACKED_PROCS) {
        return ENOMEM;
    }
    if (g_tracked_len == g_tracked_cap) {
        size_t next = g_tracked_cap == 0 ? 16u : g_tracked_cap * 2u;
        if (next > ASPF_MAX_TRACKED_PROCS) {
            next = ASPF_MAX_TRACKED_PROCS;
        }
        pid_t *grown = (pid_t *)realloc(g_tracked, next * sizeof(pid_t));
        if (grown == NULL) {
            return ENOMEM;
        }
        g_tracked = grown;
        g_tracked_cap = next;
    }
    g_tracked[g_tracked_len++] = pid;
    return 0;
}
#endif

static int tracked_contains_locked(pid_t pid) {
    for (size_t i = 0; i < g_tracked_len; i++) {
        if (g_tracked[i] == pid) {
            return 1;
        }
    }
    return 0;
}

static int tracked_remove_locked(pid_t pid) {
    for (size_t i = 0; i < g_tracked_len; i++) {
        if (g_tracked[i] == pid) {
            g_tracked[i] = g_tracked[g_tracked_len - 1u];
            g_tracked_len--;
            return 1;
        }
    }
    return 0;
}

static void sweep_detached_locked(void) {
    size_t i = 0;
    while (i < g_detached_len) {
        int st = 0;
        pid_t r = waitpid(g_detached[i].pid, &st, WNOHANG);
        if (r > 0 || (r < 0 && errno == ECHILD)) {
            if (g_detached[i].cleanup_path != NULL) {
                (void)unlink(g_detached[i].cleanup_path);
                free(g_detached[i].cleanup_path);
            }
            g_detached[i] = g_detached[g_detached_len - 1u];
            g_detached_len--;
        } else {
            i++;
        }
    }
}

static void *reaper_thread_main(void *arg) {
    (void)arg;
    pthread_mutex_lock(&g_proc_mu);
    for (;;) {
        sweep_detached_locked();
        if (g_detached_len == 0 || g_reaper_stop) {
            break;
        }
        struct timeval tv;
        gettimeofday(&tv, NULL);
        struct timespec ts;
        ts.tv_sec = tv.tv_sec;
        ts.tv_nsec = (long)tv.tv_usec * 1000L + ASPF_REAP_SLEEP_NS;
        if (ts.tv_nsec >= 1000000000L) {
            ts.tv_sec += 1;
            ts.tv_nsec -= 1000000000L;
        }
        (void)pthread_cond_timedwait(&g_reaper_cv, &g_proc_mu, &ts);
    }
    g_reaper_running = 0;
    pthread_mutex_unlock(&g_proc_mu);
    return NULL;
}

static void enqueue_detached(pid_t pid, char *cleanup_path) {
    pthread_t to_join;
    int need_join = 0;
    pthread_mutex_lock(&g_proc_mu);
    sweep_detached_locked();
    int st = 0;
    pid_t r = waitpid(pid, &st, WNOHANG);
    if (r > 0 || (r < 0 && errno == ECHILD)) {
        pthread_mutex_unlock(&g_proc_mu);
        if (cleanup_path != NULL) {
            (void)unlink(cleanup_path);
            free(cleanup_path);
        }
        return;
    }
    if (g_detached_len == g_detached_cap) {
        size_t next = g_detached_cap == 0 ? 16u : g_detached_cap * 2u;
        aspf_detached_t *grown = (aspf_detached_t *)realloc(g_detached, next * sizeof(aspf_detached_t));
        if (grown == NULL) {
            pthread_mutex_unlock(&g_proc_mu);
            free(cleanup_path);
            return;
        }
        g_detached = grown;
        g_detached_cap = next;
    }
    g_detached[g_detached_len].pid = pid;
    g_detached[g_detached_len].cleanup_path = cleanup_path;
    g_detached_len++;
    if (g_reaper_running) {
        pthread_cond_signal(&g_reaper_cv);
    } else if (!g_reaper_stop) {
        if (g_reaper_joinable) {
            to_join = g_reaper_thread;
            g_reaper_joinable = 0;
            need_join = 1;
        }
        pthread_mutex_unlock(&g_proc_mu);
        if (need_join) {
            (void)pthread_join(to_join, NULL);
        }
        pthread_mutex_lock(&g_proc_mu);
        if (!g_reaper_running && !g_reaper_stop && g_detached_len > 0) {
            if (pthread_create(&g_reaper_thread, NULL, reaper_thread_main, NULL) == 0) {
                g_reaper_running = 1;
                g_reaper_joinable = 1;
            }
        }
    }
    pthread_mutex_unlock(&g_proc_mu);
}

int32_t aspf_cli_self_exe_path(uint8_t *buf, uint32_t cap, uint32_t *out_len) {
    if (out_len == NULL) {
        return EINVAL;
    }
    *out_len = 0;
#if ASPF_CLI_MACOS
    uint32_t raw_sz = 0;
    (void)_NSGetExecutablePath(NULL, &raw_sz);
    if (raw_sz == 0 || raw_sz > 65536u) {
        return ENAMETOOLONG;
    }
    char *raw = (char *)malloc(raw_sz);
    if (raw == NULL) {
        return ENOMEM;
    }
    if (_NSGetExecutablePath(raw, &raw_sz) != 0) {
        free(raw);
        return ERANGE;
    }
    char resolved[PATH_MAX];
    const char *src = realpath(raw, resolved);
    if (src == NULL) {
        src = raw;
    }
    size_t n = strlen(src);
    if (n > (size_t)cap || (n > 0 && buf == NULL)) {
        free(raw);
        return ERANGE;
    }
    if (n > 0) {
        memcpy(buf, src, n);
    }
    *out_len = (uint32_t)n;
    free(raw);
    return 0;
#else
    (void)buf;
    (void)cap;
    return ENOSYS;
#endif
}

int32_t aspf_cli_create_exit_file(uint8_t *buf, uint32_t cap, uint32_t *out_len) {
    if (out_len == NULL) {
        return EINVAL;
    }
    *out_len = 0;
    const char *tmp = getenv("TMPDIR");
    if (tmp == NULL || tmp[0] == '\0') {
        tmp = "/private/tmp";
    }
    size_t tlen = strlen(tmp);
    while (tlen > 1u && tmp[tlen - 1u] == '/') {
        tlen--;
    }
    const char *suffix = "/port-child-exit-XXXXXX";
    size_t slen = strlen(suffix);
    if (tlen + slen >= PATH_MAX) {
        return ENAMETOOLONG;
    }
    char tmpl[PATH_MAX];
    memcpy(tmpl, tmp, tlen);
    memcpy(tmpl + tlen, suffix, slen + 1u);
    int fd = mkstemp(tmpl);
    if (fd < 0) {
        return errno != 0 ? errno : EIO;
    }
    (void)fchmod(fd, 0600);
    (void)close(fd);
    size_t n = strlen(tmpl);
    if (n > (size_t)cap || (n > 0 && buf == NULL)) {
        (void)unlink(tmpl);
        return ERANGE;
    }
    memcpy(buf, tmpl, n);
    *out_len = (uint32_t)n;
    return 0;
}

#if ASPF_CLI_MACOS
static int wire_stdio_action(
    posix_spawn_file_actions_t *actions,
    int target_fd,
    int req_fd,
    int null_flags,
    int *temp_dup_out
) {
    *temp_dup_out = -1;
    if (req_fd >= 0) {
        int src_fd = req_fd;
        if (src_fd <= 2) {
            int duped = fcntl(src_fd, F_DUPFD_CLOEXEC, 3);
            if (duped < 0) {
                return errno != 0 ? errno : EBADF;
            }
            *temp_dup_out = duped;
            src_fd = duped;
        }
        return posix_spawn_file_actions_adddup2(actions, src_fd, target_fd);
    }
    if (fcntl(target_fd, F_GETFD) != -1) {
        return posix_spawn_file_actions_addinherit_np(actions, target_fd);
    }
    return posix_spawn_file_actions_addopen(actions, target_fd, "/dev/null", null_flags, 0);
}
#endif

int32_t aspf_cli_spawn_argv(
    const uint8_t *exe,
    uint32_t exe_len,
    const uint8_t *packed_argv,
    uint32_t argv_len,
    const uint8_t *packed_envp,
    uint32_t envp_len,
    const uint8_t *cwd,
    uint32_t cwd_len,
    int32_t stdin_fd,
    int32_t stdout_fd,
    int32_t stderr_fd,
    int32_t *out_pid
) {
    if (out_pid == NULL || exe_len == 0) {
        return EINVAL;
    }
    *out_pid = 0;
#if ASPF_CLI_MACOS
    int err = 0;
    char *exe_c = dup_cstr_checked(exe, exe_len, &err);
    if (exe_c == NULL) {
        return err;
    }
    char *cwd_c = NULL;
    if (cwd_len > 0) {
        cwd_c = dup_cstr_checked(cwd, cwd_len, &err);
        if (cwd_c == NULL) {
            free(exe_c);
            return err;
        }
    }
    char **argv = unpack_strv(packed_argv, argv_len, &err);
    if (argv == NULL || argv[0] == NULL) {
        free_strv(argv);
        free(cwd_c);
        free(exe_c);
        return err != 0 ? err : EINVAL;
    }
    char **envp = unpack_strv(packed_envp, envp_len, &err);
    if (envp == NULL) {
        free_strv(argv);
        free(cwd_c);
        free(exe_c);
        return err != 0 ? err : EINVAL;
    }

    posix_spawnattr_t attr;
    posix_spawn_file_actions_t actions;
    int attr_ok = 0;
    int actions_ok = 0;
    int tmp_fds[3] = { -1, -1, -1 };

    err = posix_spawnattr_init(&attr);
    if (err == 0) {
        attr_ok = 1;
        sigset_t empty_mask;
        sigemptyset(&empty_mask);
        err = posix_spawnattr_setsigmask(&attr, &empty_mask);
    }
    if (err == 0) {
        err = posix_spawnattr_setflags(&attr, (short)(POSIX_SPAWN_CLOEXEC_DEFAULT | POSIX_SPAWN_SETSIGMASK));
    }
    if (err == 0) {
        err = posix_spawn_file_actions_init(&actions);
        if (err == 0) {
            actions_ok = 1;
        }
    }
    if (err == 0) {
        err = wire_stdio_action(&actions, STDIN_FILENO, (int)stdin_fd, O_RDONLY, &tmp_fds[0]);
    }
    if (err == 0) {
        err = wire_stdio_action(&actions, STDOUT_FILENO, (int)stdout_fd, O_WRONLY, &tmp_fds[1]);
    }
    if (err == 0) {
        err = wire_stdio_action(&actions, STDERR_FILENO, (int)stderr_fd, O_WRONLY, &tmp_fds[2]);
    }
    if (err == 0) {
        err = aspf_mem_child_actions(&actions, &envp);
    }
    if (err == 0 && cwd_c != NULL) {
        err = posix_spawn_file_actions_addchdir_np(&actions, cwd_c);
    }

    pid_t pid = 0;
    if (err == 0) {
        pthread_mutex_lock(&g_proc_mu);
        sweep_detached_locked();
        if (g_tracked_len >= ASPF_MAX_TRACKED_PROCS) {
            err = ENOMEM;
        } else {
            err = posix_spawn(&pid, exe_c, &actions, &attr, argv, envp);
            if (err == 0) {
                int terr = tracked_add_locked(pid);
                if (terr != 0) {
                    (void)kill(pid, SIGKILL);
                    int st = 0;
                    (void)waitpid(pid, &st, 0);
                    pid = 0;
                    err = terr;
                }
            }
        }
        pthread_mutex_unlock(&g_proc_mu);
    }

    for (int i = 0; i < 3; i++) {
        if (tmp_fds[i] >= 0) {
            (void)close(tmp_fds[i]);
        }
    }
    aspf_mem_child_actions_done(err == 0);
    if (actions_ok) {
        (void)posix_spawn_file_actions_destroy(&actions);
    }
    if (attr_ok) {
        (void)posix_spawnattr_destroy(&attr);
    }
    free_strv(envp);
    free_strv(argv);
    free(cwd_c);
    free(exe_c);

    if (err == 0) {
        *out_pid = (int32_t)pid;
    }
    return err;
#else
    (void)exe;
    (void)packed_argv;
    (void)argv_len;
    (void)packed_envp;
    (void)envp_len;
    (void)cwd;
    (void)cwd_len;
    (void)stdin_fd;
    (void)stdout_fd;
    (void)stderr_fd;
    return ENOSYS;
#endif
}

int32_t aspf_cli_poll_child(int32_t pid_in, int32_t *out_status) {
    if (out_status != NULL) {
        *out_status = 0;
    }
    if (pid_in <= 0) {
        return 2;
    }
    pid_t pid = (pid_t)pid_in;
    pthread_mutex_lock(&g_proc_mu);
    sweep_detached_locked();
    if (!tracked_contains_locked(pid)) {
        pthread_mutex_unlock(&g_proc_mu);
        return 2;
    }
    int st = 0;
    pid_t r;
    do {
        r = waitpid(pid, &st, WNOHANG);
    } while (r < 0 && errno == EINTR);
    if (r == 0) {
        pthread_mutex_unlock(&g_proc_mu);
        return 0;
    }
    (void)tracked_remove_locked(pid);
    pthread_mutex_unlock(&g_proc_mu);
    if (r > 0) {
        if (out_status != NULL) {
            *out_status = (int32_t)st;
        }
        return 1;
    }
    return 2;
}

static int32_t signal_tracked_child(int32_t pid_in, int sig) {
#if ASPF_CLI_MACOS
    if (pid_in <= 0) {
        return -38;
    }
    pid_t pid = (pid_t)pid_in;
    pthread_mutex_lock(&g_proc_mu);
    sweep_detached_locked();
    if (!tracked_contains_locked(pid)) {
        pthread_mutex_unlock(&g_proc_mu);
        return -38;
    }
    // Check whether the child already exited without reaping it (preserving
    // its exit status for `aspf_cli_poll_child`), while keeping `g_proc_mu`
    // held across `kill` so the PID cannot be reaped and reused in between.
    // On macOS/XNU, `waitid(..., WEXITED | WNOHANG | WNOWAIT)` can still
    // report a stopped child with `si_code == CLD_STOPPED`, so only treat
    // terminal `CLD_{EXITED,KILLED,DUMPED}` states as exited.
    siginfo_t si;
    memset(&si, 0, sizeof(si));
    int wr;
    do {
        wr = waitid(P_PID, (id_t)pid, &si, WEXITED | WNOHANG | WNOWAIT);
    } while (wr < 0 && errno == EINTR);
    int child_exited = (wr == 0 && si.si_pid == pid &&
                        (si.si_code == CLD_EXITED ||
                         si.si_code == CLD_KILLED ||
                         si.si_code == CLD_DUMPED)) ||
                       (wr < 0 && errno == ECHILD);
    if (child_exited) {
        pthread_mutex_unlock(&g_proc_mu);
        return -38;
    }
    int32_t rc = 0;
    if (kill(pid, sig) != 0) {
        int e = errno;
        rc = (e == ESRCH || e == EINVAL || e == ENOSYS) ? -38 : (int32_t)e;
    }
    pthread_mutex_unlock(&g_proc_mu);
    return rc;
#else
    (void)pid_in;
    (void)sig;
    return -38;
#endif
}

int32_t aspf_cli_suspend_child(int32_t pid_in) {
    return signal_tracked_child(pid_in, SIGSTOP);
}

int32_t aspf_cli_resume_child(int32_t pid_in) {
    return signal_tracked_child(pid_in, SIGCONT);
}

int32_t aspf_cli_kill_child(int32_t pid_in) {
    if (pid_in <= 0) {
        return EINVAL;
    }
    pid_t pid = (pid_t)pid_in;
    pthread_mutex_lock(&g_proc_mu);
    int was_tracked = tracked_remove_locked(pid);
    pthread_mutex_unlock(&g_proc_mu);
    if (!was_tracked) {
        return 0;
    }
    if (kill(pid, SIGKILL) != 0 && errno != ESRCH) {
        int e = errno;
        enqueue_detached(pid, NULL);
        return e;
    }
    for (int i = 0; i < ASPF_KILL_REAP_ITERS; i++) {
        int st = 0;
        pid_t r = waitpid(pid, &st, WNOHANG);
        if (r > 0 || (r < 0 && errno == ECHILD)) {
            return 0;
        }
        struct timespec ts;
        ts.tv_sec = 0;
        ts.tv_nsec = 1000000L;
        (void)nanosleep(&ts, NULL);
    }
    enqueue_detached(pid, NULL);
    return 0;
}

int32_t aspf_cli_detach_child(int32_t pid_in, const uint8_t *cleanup_path, uint32_t cleanup_len) {
    int err = 0;
    char *cpath = NULL;
    if (cleanup_len > 0) {
        cpath = dup_cstr_checked(cleanup_path, cleanup_len, &err);
        if (cpath == NULL) {
            return err;
        }
    }
    if (pid_in <= 0) {
        if (cpath != NULL) {
            (void)unlink(cpath);
            free(cpath);
        }
        return 0;
    }
    pid_t pid = (pid_t)pid_in;
    pthread_mutex_lock(&g_proc_mu);
    int was_tracked = tracked_remove_locked(pid);
    pthread_mutex_unlock(&g_proc_mu);
    if (!was_tracked) {
        if (cpath != NULL) {
            (void)unlink(cpath);
            free(cpath);
        }
        return 0;
    }
    enqueue_detached(pid, cpath);
    return 0;
}

void aspf_cli_reap_detached(void) {
    pthread_t to_join;
    int need_join = 0;
    pthread_mutex_lock(&g_proc_mu);
    if (g_reaper_running) {
        g_reaper_stop = 1;
        pthread_cond_broadcast(&g_reaper_cv);
    }
    if (g_reaper_joinable) {
        to_join = g_reaper_thread;
        g_reaper_joinable = 0;
        need_join = 1;
    }
    pthread_mutex_unlock(&g_proc_mu);
    if (need_join) {
        (void)pthread_join(to_join, NULL);
    }
    pthread_mutex_lock(&g_proc_mu);
    sweep_detached_locked();
    g_reaper_stop = 0;
    pthread_mutex_unlock(&g_proc_mu);
}
