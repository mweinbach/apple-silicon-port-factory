/* SPDX-License-Identifier: Apache-2.0 OR MIT */
#ifndef ASPF_WS2_INTERNAL_H
#define ASPF_WS2_INTERNAL_H

#include "ws2_posix.h"

#include <stddef.h>
#include <stdint.h>

void aspf_ws2_int_set_err(int32_t *out_errno, int32_t err);

#ifdef __APPLE__

#include <pthread.h>
#include <stdatomic.h>

#define ASPF_WS2_FREE_END UINT32_MAX
#define ASPF_WS2_MAX_SLOTS 0x3FFFFFFEu
#define ASPF_WS2_MAX_GEN   0x7FFFFFFEu
#define ASPF_WS2_TAG_OP    (1ULL << 63)

typedef struct {
    void *ptr;
    uint32_t gen;
    uint32_t next_free;
} ws2_slot_t;

typedef struct {
    ws2_slot_t *slots;
    size_t cap;
    uint32_t free_head;
    uint64_t tag;
} ws2_tbl_t;

typedef struct {
    pthread_mutex_t mu;
    uint32_t refs;          /* protected by g_tbl_mu */
    uint8_t closed;         /* protected by mu */
    uint8_t nonblocking;    /* protected by mu */
    uint8_t listening;      /* protected by mu */
    uint8_t connecting;     /* protected by mu */
    uint8_t bound;          /* protected by mu */
    uint8_t connected;      /* protected by mu */
    uint8_t udp_connreset;  /* protected by mu; default 1 (TRUE) */
    uint8_t udp_netreset;   /* protected by mu; default 1 (TRUE) */
    int32_t rcv_timeout_ms; /* protected by mu; 0 = infinite */
    int32_t snd_timeout_ms; /* protected by mu; 0 = infinite */
    int fd;
    int wake_r;
    int wake_w;
    int af;
    int socktype;
    int proto;
} ws2_sock_t;

typedef struct {
    pthread_mutex_t mu;
    pthread_cond_t cv;
    pthread_t tid;
    uint32_t refs;   /* protected by g_tbl_mu */
    uint8_t started;
    uint8_t done;
    uint8_t canceled;
    uint8_t suppress_signal;
    uint8_t already_connected;
    ws2_sock_t *sock;
    ws2_sock_t *secondary_sock;
    int wake_r;
    int wake_w;
    uint32_t req_flags;
    uint32_t send_base_offset;
    int32_t want_ctrl;
    uint64_t signal_slot_va;
    uint8_t *data;
    uint32_t data_cap;
    uint32_t data_len;
    uint8_t name[ASPF_WS2_MAX_NAME_CAP];
    uint32_t name_cap;
    uint32_t name_len;
    uint8_t ctrl[ASPF_WS2_MAX_CTRL_CAP];
    uint32_t ctrl_len;
    uint32_t out_flags;
    int32_t out_errno;
} ws2_op_t;

void aspf_ws2_int_event_signal_slot(_Atomic uint32_t *slot);
void aspf_ws2_int_event_reset_slot(_Atomic uint32_t *slot);

ws2_sock_t *aspf_ws2_int_sock_acquire(uint64_t handle);
ws2_sock_t *aspf_ws2_int_sock_detach(uint64_t handle);
void aspf_ws2_int_sock_unref(ws2_sock_t *sock);
int aspf_ws2_int_sock_is_closed(ws2_sock_t *sock);

ws2_op_t *aspf_ws2_int_op_alloc(void);
uint64_t aspf_ws2_int_op_insert(ws2_op_t *op);
void aspf_ws2_int_op_unref(ws2_op_t *op);

int aspf_ws2_int_fd_setup(int fd);
int aspf_ws2_int_make_pipe(int *out_r, int *out_w);
void aspf_ws2_int_wake_fd(int wfd);

#endif /* __APPLE__ */

#endif /* ASPF_WS2_INTERNAL_H */
