// SPDX-License-Identifier: MIT OR Apache-2.0
// Private Windows metadata for an open object under the runner's C: root.
// This is never an OS ACL, a mode change, or a source of host permissions.
#if defined(__APPLE__)
#include <sys/file.h>
#include <sys/xattr.h>
#include <sys/stat.h>
#include <stdlib.h>
#include <string.h>
#include <fcntl.h>
#include <errno.h>
#include <unistd.h>

static const char aspf_dacl_attr[] = "org.port-factory.virtual-dacl";

static int aspf_dacl_error(int error) {
    switch (error) {
    case ENOENT:
    case ENOTDIR:
        return -2; // ERROR_FILE_NOT_FOUND
    case EACCES:
    case EPERM:
    case ELOOP:
        return -5; // ERROR_ACCESS_DENIED
    case ERANGE:
    case E2BIG:
        return -1338; // ERROR_INVALID_SECURITY_DESCR
    case ENOSPC:
        return -112; // ERROR_DISK_FULL
    default:
        return -50; // ERROR_NOT_SUPPORTED
    }
}

static int aspf_dacl_object(const struct stat *st) {
    return st->st_uid == geteuid() &&
           (S_ISDIR(st->st_mode) || (S_ISREG(st->st_mode) && st->st_nlink == 1));
}

static int aspf_dacl_get(int fd, uint8_t *data, size_t capacity) {
    ssize_t len = fgetxattr(fd, aspf_dacl_attr, data, capacity, 0, 0);
    if (len < 0)
        return errno == ENOATTR ? 0 : aspf_dacl_error(errno);
    // Only an absent attribute means that the guest default applies.
    return len < 8 || len > UINT16_MAX ? -1338 : (int)len;
}

// Re-open relative to a pinned root to avoid following a remapped parent
// while walking the directory chain. Recheck the source descriptor identity.
// depth 0 = object, depth 1 = immediate parent. 65536 marks the C: boundary.
static int aspf_dacl_open(int fd, const uint8_t *root, uint64_t len, uint32_t depth) {
    if (!root || !len || len >= PATH_MAX || memchr(root, 0, len))
        return -5;
    char target[PATH_MAX], root_in[PATH_MAX], base[PATH_MAX];
    memcpy(root_in, root, len);
    root_in[len] = 0;
    struct stat identity;
    if (fstat(fd, &identity) || !aspf_dacl_object(&identity) ||
        fcntl(fd, F_GETPATH, target) != 0 || !realpath(root_in, base))
        return -5;
    size_t count = strlen(base);
    if (count <= 1 || strncmp(target, base, count) || target[count] != '/')
        return -5;
    char *relative = target + count + 1;
    for (uint32_t i = 0; i < depth; ++i) {
        char *slash = strrchr(relative, '/');
        if (!slash)
            return 65536;
        *slash = 0;
    }
    // All components came from F_GETPATH. Deny symbolic links on subsequent
    // opens even if a racing rename replaces an intermediate directory.
    int rootfd = open(base, O_DIRECTORY | O_RDONLY | O_CLOEXEC | O_NOFOLLOW_ANY);
    if (rootfd < 0)
        return aspf_dacl_error(errno);
    int child = openat(rootfd, relative, O_RDONLY | O_CLOEXEC | O_NONBLOCK | O_NOFOLLOW_ANY);
    int err = errno;
    close(rootfd);
    if (child < 0)
        return aspf_dacl_error(err);
    struct stat current;
    if (fstat(child, &current) || !aspf_dacl_object(&current) || current.st_dev != identity.st_dev ||
        (depth ? !S_ISDIR(current.st_mode) : current.st_ino != identity.st_ino)) {
        close(child);
        return -5;
    }
    return child;
}
#endif

int32_t aspf_mem_guest_dacl(int32_t fd, const uint8_t *root, uint64_t root_len, uint32_t depth,
                            uint8_t *data, uint64_t capacity, uint64_t expected, uint64_t update) {
#if defined(__APPLE__)
    if (!data || capacity < UINT16_MAX || depth > 256 || expected > UINT16_MAX || update > UINT16_MAX ||
        expected + update > capacity || (update && (depth || update < 8)))
        return -87;
    int target = aspf_dacl_open(fd, root, root_len, depth);
    if (target < 0 || target == 65536)
        return target;
    int rc;
    if (!update) {
        rc = aspf_dacl_get(target, data, UINT16_MAX);
    } else if (flock(target, LOCK_EX | LOCK_NB)) {
        rc = -32; // ERROR_SHARING_VIOLATION
    } else {
        // Compare with the exact bytes checked by the guest ACL parser.
        // Reject a stale writer instead of silently discarding another grant.
        uint8_t *old = malloc(UINT16_MAX);
        rc = old ? aspf_dacl_get(target, old, UINT16_MAX) : -8;
        if (rc >= 0) {
            if ((uint64_t)rc != expected || (expected && memcmp(old, data, expected)))
                rc = -32;
            else if (fsetxattr(target, aspf_dacl_attr, data + expected, update, 0,
                               expected ? XATTR_REPLACE : XATTR_CREATE))
                rc = aspf_dacl_error(errno);
            else
                rc = 0;
        }
        free(old);
    }
    close(target);
    return rc;
#else
    (void)fd; (void)root; (void)root_len; (void)depth;
    (void)data; (void)capacity; (void)expected; (void)update;
    return -50;
#endif
}
