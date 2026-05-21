#define _GNU_SOURCE

#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <unistd.h>

#ifdef __APPLE__
#include <sys/param.h>
#include <sys/syscall.h>
#endif

#ifndef PATH_MAX
#define PATH_MAX 4096
#endif

#ifndef AT_FDCWD
#define AT_FDCWD -100
#endif

#define CC_MAX_FDS 8192

typedef struct {
    int used;
    char path[PATH_MAX];
} cc_fd_entry;

static int cc_initialized = 0;
static int cc_enabled = 0;
static int cc_ready = 0;
static char cc_repo[PATH_MAX];
static char cc_color[128];
static cc_fd_entry cc_fds[CC_MAX_FDS];
static volatile int cc_lock_word = 0;
static int cc_in_hook = 0;

__attribute__((constructor)) static void cc_constructor(void) {
    cc_ready = 1;
}

#ifndef __APPLE__
#include <dlfcn.h>

static int (*real_open_fn)(const char *, int, ...) = NULL;
static int (*real_open64_fn)(const char *, int, ...) = NULL;
static int (*real_openat_fn)(int, const char *, int, ...) = NULL;
static int (*real_close_fn)(int) = NULL;
static int (*real_rename_fn)(const char *, const char *) = NULL;
static int (*real_renameat_fn)(int, const char *, int, const char *) = NULL;
static int (*real_renameat2_fn)(int, const char *, int, const char *, unsigned int) = NULL;

static void cc_resolve_real(void) {
    if (!real_open_fn) {
        real_open_fn = (int (*)(const char *, int, ...))dlsym(RTLD_NEXT, "open");
    }
    if (!real_open64_fn) {
        real_open64_fn = (int (*)(const char *, int, ...))dlsym(RTLD_NEXT, "open64");
    }
    if (!real_openat_fn) {
        real_openat_fn = (int (*)(int, const char *, int, ...))dlsym(RTLD_NEXT, "openat");
    }
    if (!real_close_fn) {
        real_close_fn = (int (*)(int))dlsym(RTLD_NEXT, "close");
    }
    if (!real_rename_fn) {
        real_rename_fn = (int (*)(const char *, const char *))dlsym(RTLD_NEXT, "rename");
    }
    if (!real_renameat_fn) {
        real_renameat_fn = (int (*)(int, const char *, int, const char *))dlsym(RTLD_NEXT, "renameat");
    }
    if (!real_renameat2_fn) {
        real_renameat2_fn = (int (*)(int, const char *, int, const char *, unsigned int))dlsym(RTLD_NEXT, "renameat2");
    }
}
#endif

static void cc_lock(void) {
    while (__sync_lock_test_and_set(&cc_lock_word, 1)) {
    }
}

static void cc_unlock(void) {
    __sync_lock_release(&cc_lock_word);
}

static int cc_real_open_path(const char *path, int flags, mode_t mode, int has_mode) {
#ifdef __APPLE__
    (void)has_mode;
    return (int)syscall(SYS_open, path, flags, mode);
#else
    cc_resolve_real();
    if (!real_open_fn) {
        errno = ENOSYS;
        return -1;
    }
    if (has_mode) {
        return real_open_fn(path, flags, mode);
    }
    return real_open_fn(path, flags);
#endif
}

#ifndef __APPLE__
static int cc_real_open64_path(const char *path, int flags, mode_t mode, int has_mode) {
    cc_resolve_real();
    if (!real_open64_fn) {
        return cc_real_open_path(path, flags, mode, has_mode);
    }
    if (has_mode) {
        return real_open64_fn(path, flags, mode);
    }
    return real_open64_fn(path, flags);
}
#endif

static int cc_real_openat_path(int dirfd, const char *path, int flags, mode_t mode, int has_mode) {
#ifdef __APPLE__
    (void)has_mode;
    return (int)syscall(SYS_openat, dirfd, path, flags, mode);
#else
    cc_resolve_real();
    if (!real_openat_fn) {
        errno = ENOSYS;
        return -1;
    }
    if (has_mode) {
        return real_openat_fn(dirfd, path, flags, mode);
    }
    return real_openat_fn(dirfd, path, flags);
#endif
}

static int cc_real_close_fd(int fd) {
#ifdef __APPLE__
    return (int)syscall(SYS_close, fd);
#else
    cc_resolve_real();
    if (!real_close_fn) {
        errno = ENOSYS;
        return -1;
    }
    return real_close_fn(fd);
#endif
}

static int cc_real_rename_path(const char *old_path, const char *new_path) {
#ifdef __APPLE__
    return (int)syscall(SYS_rename, old_path, new_path);
#else
    cc_resolve_real();
    if (!real_rename_fn) {
        errno = ENOSYS;
        return -1;
    }
    return real_rename_fn(old_path, new_path);
#endif
}

static int cc_real_renameat_path(int old_dirfd, const char *old_path, int new_dirfd, const char *new_path) {
#ifdef __APPLE__
    return (int)syscall(SYS_renameat, old_dirfd, old_path, new_dirfd, new_path);
#else
    cc_resolve_real();
    if (!real_renameat_fn) {
        errno = ENOSYS;
        return -1;
    }
    return real_renameat_fn(old_dirfd, old_path, new_dirfd, new_path);
#endif
}

static int cc_needs_mode(int flags) {
    if (flags & O_CREAT) {
        return 1;
    }
#ifdef O_TMPFILE
    if ((flags & O_TMPFILE) == O_TMPFILE) {
        return 1;
    }
#endif
    return 0;
}

static int cc_writes_file(int flags) {
    int access_mode = flags & O_ACCMODE;
    return access_mode == O_WRONLY || access_mode == O_RDWR;
}

static void cc_init(void) {
    const char *repo_env;
    const char *color_env;
    size_t len;

    if (cc_initialized) {
        return;
    }
    cc_initialized = 1;

#ifndef __APPLE__
    cc_resolve_real();
#endif

    repo_env = getenv("COLORCODE_REPO");
    color_env = getenv("COLORCODE_COLOR");
    if (!repo_env || !color_env || !repo_env[0] || !color_env[0]) {
        return;
    }
    if (strlen(repo_env) >= sizeof(cc_repo) || strlen(color_env) >= sizeof(cc_color)) {
        return;
    }

    strcpy(cc_repo, repo_env);
    len = strlen(cc_repo);
    while (len > 1 && cc_repo[len - 1] == '/') {
        cc_repo[len - 1] = '\0';
        len--;
    }

    strcpy(cc_color, color_env);
    cc_enabled = 1;
}

static int cc_append_component(char *out, size_t out_len, const char *component, size_t component_len) {
    size_t len = strlen(out);
    if (component_len == 0) {
        return 1;
    }
    if (len == 0) {
        if (component_len + 1 > out_len) {
            return 0;
        }
        memcpy(out, component, component_len);
        out[component_len] = '\0';
        return 1;
    }
    if (len + 1 + component_len + 1 > out_len) {
        return 0;
    }
    if (len > 1 || out[0] != '/') {
        out[len++] = '/';
    }
    memcpy(out + len, component, component_len);
    out[len + component_len] = '\0';
    return 1;
}

static void cc_pop_component(char *out) {
    size_t len = strlen(out);
    if (len <= 1) {
        out[0] = '/';
        out[1] = '\0';
        return;
    }
    while (len > 1 && out[len - 1] == '/') {
        out[--len] = '\0';
    }
    while (len > 1 && out[len - 1] != '/') {
        out[--len] = '\0';
    }
    if (len > 1) {
        out[len - 1] = '\0';
    } else {
        out[0] = '/';
        out[1] = '\0';
    }
}

static int cc_normalize_abs(const char *path, char *out, size_t out_len) {
    const char *p = path;

    if (!path || path[0] != '/' || out_len < 2) {
        return 0;
    }
    out[0] = '/';
    out[1] = '\0';

    while (*p) {
        const char *start;
        size_t len;
        while (*p == '/') {
            p++;
        }
        start = p;
        while (*p && *p != '/') {
            p++;
        }
        len = (size_t)(p - start);
        if (len == 0 || (len == 1 && start[0] == '.')) {
            continue;
        }
        if (len == 2 && start[0] == '.' && start[1] == '.') {
            cc_pop_component(out);
            continue;
        }
        if (!cc_append_component(out, out_len, start, len)) {
            return 0;
        }
    }
    return 1;
}

static int cc_join_abs(const char *base, const char *path, char *out, size_t out_len) {
    char combined[PATH_MAX];

    if (!path || !path[0]) {
        return 0;
    }
    if (path[0] == '/') {
        return cc_normalize_abs(path, out, out_len);
    }
    if (!base || !base[0]) {
        if (!getcwd(combined, sizeof(combined))) {
            return 0;
        }
        base = combined;
    }
    if (snprintf(combined, sizeof(combined), "%s/%s", base, path) >= (int)sizeof(combined)) {
        return 0;
    }
    return cc_normalize_abs(combined, out, out_len);
}

static int cc_fd_path(int fd, char *out, size_t out_len) {
#ifdef __APPLE__
    if (fcntl(fd, F_GETPATH, out) == -1) {
        return 0;
    }
    out[out_len - 1] = '\0';
    return 1;
#else
    char link_path[64];
    ssize_t n;
    snprintf(link_path, sizeof(link_path), "/proc/self/fd/%d", fd);
    n = readlink(link_path, out, out_len - 1);
    if (n < 0) {
        return 0;
    }
    out[n] = '\0';
    return out[0] == '/';
#endif
}

static int cc_resolve_path_at(int dirfd, const char *path, char *out, size_t out_len) {
    char base[PATH_MAX];

    if (!path) {
        return 0;
    }
    if (path[0] == '/') {
        return cc_join_abs(NULL, path, out, out_len);
    }
    if (dirfd == AT_FDCWD) {
        if (!getcwd(base, sizeof(base))) {
            return 0;
        }
    } else if (!cc_fd_path(dirfd, base, sizeof(base))) {
        return 0;
    }
    return cc_join_abs(base, path, out, out_len);
}

static int cc_rel_path(const char *abs_path, const char **rel_out) {
    size_t repo_len;
    const char *rel;

    cc_init();
    if (!cc_enabled || !abs_path || abs_path[0] != '/') {
        return 0;
    }
    repo_len = strlen(cc_repo);
    if (strncmp(abs_path, cc_repo, repo_len) != 0) {
        return 0;
    }
    if (abs_path[repo_len] != '/' && abs_path[repo_len] != '\0') {
        return 0;
    }
    rel = abs_path + repo_len;
    if (*rel == '/') {
        rel++;
    }
    if (!*rel) {
        return 0;
    }
    if (strcmp(rel, ".git") == 0 || strncmp(rel, ".git/", 5) == 0) {
        return 0;
    }
    if (strcmp(rel, ".colorcode") == 0 || strncmp(rel, ".colorcode/", 11) == 0) {
        return 0;
    }
    *rel_out = rel;
    return 1;
}

static int cc_trackable_path(const char *abs_path) {
    const char *rel;
    return cc_rel_path(abs_path, &rel);
}

static int cc_snapshot_path(const char *abs_path, const char *kind, char *out, size_t out_len) {
    const char *rel;

    if (!cc_rel_path(abs_path, &rel)) {
        return 0;
    }
    if (snprintf(out, out_len, "%s/.colorcode/%s/%s/%s", cc_repo, cc_color, kind, rel) >= (int)out_len) {
        return 0;
    }
    return 1;
}

static int cc_mkdirs_for_file(const char *path) {
    char tmp[PATH_MAX];
    char *p;

    if (strlen(path) >= sizeof(tmp)) {
        return 0;
    }
    strcpy(tmp, path);
    p = strrchr(tmp, '/');
    if (!p) {
        return 1;
    }
    *p = '\0';
    for (p = tmp + 1; *p; p++) {
        if (*p == '/') {
            *p = '\0';
            if (mkdir(tmp, 0700) == -1 && errno != EEXIST) {
                return 0;
            }
            *p = '/';
        }
    }
    if (mkdir(tmp, 0700) == -1 && errno != EEXIST) {
        return 0;
    }
    return 1;
}

static void cc_copy_file(const char *src, const char *dst) {
    int in_fd = -1;
    int out_fd = -1;
    char buf[65536];
    ssize_t n;

    cc_in_hook++;
    in_fd = cc_real_open_path(src, O_RDONLY, 0, 0);
    if (in_fd < 0) {
        cc_in_hook--;
        return;
    }
    if (!cc_mkdirs_for_file(dst)) {
        cc_real_close_fd(in_fd);
        cc_in_hook--;
        return;
    }
    out_fd = cc_real_open_path(dst, O_WRONLY | O_CREAT | O_TRUNC, 0600, 1);
    if (out_fd < 0) {
        cc_real_close_fd(in_fd);
        cc_in_hook--;
        return;
    }
    while ((n = read(in_fd, buf, sizeof(buf))) > 0) {
        ssize_t off = 0;
        while (off < n) {
            ssize_t w = write(out_fd, buf + off, (size_t)(n - off));
            if (w <= 0) {
                cc_real_close_fd(out_fd);
                cc_real_close_fd(in_fd);
                cc_in_hook--;
                return;
            }
            off += w;
        }
    }
    cc_real_close_fd(out_fd);
    cc_real_close_fd(in_fd);
    cc_in_hook--;
}

static void cc_save_snapshot(const char *abs_path, const char *kind, int only_if_missing) {
    char snap_path[PATH_MAX];
    struct stat st;

    if (!cc_snapshot_path(abs_path, kind, snap_path, sizeof(snap_path))) {
        return;
    }
    if (only_if_missing && stat(snap_path, &st) == 0) {
        return;
    }
    if (stat(abs_path, &st) == -1 || !S_ISREG(st.st_mode)) {
        return;
    }
    cc_copy_file(abs_path, snap_path);
}

static void cc_save_pre(const char *abs_path) {
    cc_save_snapshot(abs_path, "pre", 1);
}

static void cc_save_post(const char *abs_path) {
    cc_save_snapshot(abs_path, "post", 0);
}

static void cc_discard_snapshots(const char *abs_path) {
    char snap_path[PATH_MAX];

    if (cc_snapshot_path(abs_path, "pre", snap_path, sizeof(snap_path))) {
        unlink(snap_path);
    }
    if (cc_snapshot_path(abs_path, "post", snap_path, sizeof(snap_path))) {
        unlink(snap_path);
    }
}

static void cc_track_fd(int fd, const char *abs_path) {
    if (fd < 0 || fd >= CC_MAX_FDS || !abs_path) {
        return;
    }
    cc_lock();
    cc_fds[fd].used = 1;
    strncpy(cc_fds[fd].path, abs_path, sizeof(cc_fds[fd].path) - 1);
    cc_fds[fd].path[sizeof(cc_fds[fd].path) - 1] = '\0';
    cc_unlock();
}

static int cc_untrack_fd(int fd, char *abs_path, size_t abs_path_len) {
    int found = 0;

    if (fd < 0 || fd >= CC_MAX_FDS) {
        return 0;
    }
    cc_lock();
    if (cc_fds[fd].used) {
        found = 1;
        strncpy(abs_path, cc_fds[fd].path, abs_path_len - 1);
        abs_path[abs_path_len - 1] = '\0';
        cc_fds[fd].used = 0;
        cc_fds[fd].path[0] = '\0';
    }
    cc_unlock();
    return found;
}

static int cc_open_common(const char *path, int flags, mode_t mode, int has_mode, int use_open64) {
    char abs_path[PATH_MAX];
    int should_track = 0;
    int fd;

    if (cc_ready && !cc_in_hook && cc_writes_file(flags) && cc_resolve_path_at(AT_FDCWD, path, abs_path, sizeof(abs_path)) && cc_trackable_path(abs_path)) {
        should_track = 1;
        cc_save_pre(abs_path);
    }

#ifndef __APPLE__
    if (use_open64) {
        fd = cc_real_open64_path(path, flags, mode, has_mode);
    } else
#else
    (void)use_open64;
#endif
    {
        fd = cc_real_open_path(path, flags, mode, has_mode);
    }

    if (fd >= 0 && should_track) {
        cc_track_fd(fd, abs_path);
    }
    return fd;
}

static int cc_openat_common(int dirfd, const char *path, int flags, mode_t mode, int has_mode) {
    char abs_path[PATH_MAX];
    int should_track = 0;
    int fd;

    if (cc_ready && !cc_in_hook && cc_writes_file(flags) && cc_resolve_path_at(dirfd, path, abs_path, sizeof(abs_path)) && cc_trackable_path(abs_path)) {
        should_track = 1;
        cc_save_pre(abs_path);
    }

    fd = cc_real_openat_path(dirfd, path, flags, mode, has_mode);
    if (fd >= 0 && should_track) {
        cc_track_fd(fd, abs_path);
    }
    return fd;
}

static int cc_close_common(int fd) {
    char abs_path[PATH_MAX];
    int should_snapshot;
    int rc;

    if (!cc_ready || cc_in_hook) {
        return cc_real_close_fd(fd);
    }

    should_snapshot = cc_untrack_fd(fd, abs_path, sizeof(abs_path));
    rc = cc_real_close_fd(fd);
    if (should_snapshot && rc == 0) {
        cc_save_post(abs_path);
    }
    return rc;
}

static int cc_rename_common(const char *old_path, const char *new_path) {
    char old_abs[PATH_MAX];
    char new_abs[PATH_MAX];
    int old_trackable = 0;
    int new_trackable = 0;
    int rc;

    if (cc_ready && !cc_in_hook) {
        old_trackable = cc_resolve_path_at(AT_FDCWD, old_path, old_abs, sizeof(old_abs)) && cc_trackable_path(old_abs);
        new_trackable = cc_resolve_path_at(AT_FDCWD, new_path, new_abs, sizeof(new_abs)) && cc_trackable_path(new_abs);
        if (new_trackable) {
            cc_save_pre(new_abs);
        }
    }
    rc = cc_real_rename_path(old_path, new_path);
    if (cc_ready && !cc_in_hook && rc == 0) {
        if (new_trackable) {
            cc_save_post(new_abs);
        }
        if (old_trackable) {
            cc_discard_snapshots(old_abs);
        }
    }
    return rc;
}

static int cc_renameat_common(int old_dirfd, const char *old_path, int new_dirfd, const char *new_path) {
    char old_abs[PATH_MAX];
    char new_abs[PATH_MAX];
    int old_trackable = 0;
    int new_trackable = 0;
    int rc;

    if (cc_ready && !cc_in_hook) {
        old_trackable = cc_resolve_path_at(old_dirfd, old_path, old_abs, sizeof(old_abs)) && cc_trackable_path(old_abs);
        new_trackable = cc_resolve_path_at(new_dirfd, new_path, new_abs, sizeof(new_abs)) && cc_trackable_path(new_abs);
        if (new_trackable) {
            cc_save_pre(new_abs);
        }
    }
    rc = cc_real_renameat_path(old_dirfd, old_path, new_dirfd, new_path);
    if (cc_ready && !cc_in_hook && rc == 0) {
        if (new_trackable) {
            cc_save_post(new_abs);
        }
        if (old_trackable) {
            cc_discard_snapshots(old_abs);
        }
    }
    return rc;
}

#ifdef __APPLE__
static int colorcode_open(const char *path, int flags, ...) {
    mode_t mode = 0;
    int has_mode = cc_needs_mode(flags);
    if (has_mode) {
        va_list ap;
        va_start(ap, flags);
        mode = (mode_t)va_arg(ap, int);
        va_end(ap);
    }
    return cc_open_common(path, flags, mode, has_mode, 0);
}

static int colorcode_openat(int dirfd, const char *path, int flags, ...) {
    mode_t mode = 0;
    int has_mode = cc_needs_mode(flags);
    if (has_mode) {
        va_list ap;
        va_start(ap, flags);
        mode = (mode_t)va_arg(ap, int);
        va_end(ap);
    }
    return cc_openat_common(dirfd, path, flags, mode, has_mode);
}

static int colorcode_close(int fd) {
    return cc_close_common(fd);
}

static int colorcode_rename(const char *old_path, const char *new_path) {
    return cc_rename_common(old_path, new_path);
}

static int colorcode_renameat(int old_dirfd, const char *old_path, int new_dirfd, const char *new_path) {
    return cc_renameat_common(old_dirfd, old_path, new_dirfd, new_path);
}

#define DYLD_INTERPOSE(_replacement, _replacee) \
    __attribute__((used)) static struct {       \
        const void *replacement;                \
        const void *replacee;                   \
    } _interpose_##_replacee                    \
        __attribute__((section("__DATA,__interpose"))) = { (const void *)(unsigned long)&_replacement, (const void *)(unsigned long)&_replacee };

DYLD_INTERPOSE(colorcode_open, open)
DYLD_INTERPOSE(colorcode_openat, openat)
DYLD_INTERPOSE(colorcode_close, close)
DYLD_INTERPOSE(colorcode_rename, rename)
DYLD_INTERPOSE(colorcode_renameat, renameat)

#else
int open(const char *path, int flags, ...) {
    mode_t mode = 0;
    int has_mode = cc_needs_mode(flags);
    if (has_mode) {
        va_list ap;
        va_start(ap, flags);
        mode = (mode_t)va_arg(ap, int);
        va_end(ap);
    }
    if (cc_in_hook) {
        return cc_real_open_path(path, flags, mode, has_mode);
    }
    return cc_open_common(path, flags, mode, has_mode, 0);
}

int open64(const char *path, int flags, ...) {
    mode_t mode = 0;
    int has_mode = cc_needs_mode(flags);
    if (has_mode) {
        va_list ap;
        va_start(ap, flags);
        mode = (mode_t)va_arg(ap, int);
        va_end(ap);
    }
    if (cc_in_hook) {
        return cc_real_open64_path(path, flags, mode, has_mode);
    }
    return cc_open_common(path, flags, mode, has_mode, 1);
}

int openat(int dirfd, const char *path, int flags, ...) {
    mode_t mode = 0;
    int has_mode = cc_needs_mode(flags);
    if (has_mode) {
        va_list ap;
        va_start(ap, flags);
        mode = (mode_t)va_arg(ap, int);
        va_end(ap);
    }
    if (cc_in_hook) {
        return cc_real_openat_path(dirfd, path, flags, mode, has_mode);
    }
    return cc_openat_common(dirfd, path, flags, mode, has_mode);
}

int close(int fd) {
    return cc_close_common(fd);
}

int rename(const char *old_path, const char *new_path) {
    return cc_rename_common(old_path, new_path);
}

int renameat(int old_dirfd, const char *old_path, int new_dirfd, const char *new_path) {
    return cc_renameat_common(old_dirfd, old_path, new_dirfd, new_path);
}

int renameat2(int old_dirfd, const char *old_path, int new_dirfd, const char *new_path, unsigned int flags) {
    char old_abs[PATH_MAX];
    char new_abs[PATH_MAX];
    int old_trackable = 0;
    int new_trackable = 0;
    int rc;

    if (cc_ready && !cc_in_hook) {
        old_trackable = cc_resolve_path_at(old_dirfd, old_path, old_abs, sizeof(old_abs)) && cc_trackable_path(old_abs);
        new_trackable = cc_resolve_path_at(new_dirfd, new_path, new_abs, sizeof(new_abs)) && cc_trackable_path(new_abs);
        if (new_trackable) {
            cc_save_pre(new_abs);
        }
    }

    cc_resolve_real();
    if (!real_renameat2_fn) {
        errno = ENOSYS;
        return -1;
    }
    rc = real_renameat2_fn(old_dirfd, old_path, new_dirfd, new_path, flags);
    if (cc_ready && !cc_in_hook && rc == 0) {
        if (new_trackable) {
            cc_save_post(new_abs);
        }
        if (old_trackable) {
            cc_discard_snapshots(old_abs);
        }
    }
    return rc;
}
#endif
