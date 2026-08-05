# Agent Notes

**Linux only.** macOS code paths remain in `src/libcolorcode.c` and the
Rust CLI for historical reference, but the tool is known not to work on
modern macOS: Anthropic's and OpenAI's agent binaries ship with the
hardened runtime flag, which causes the kernel to strip
`DYLD_INSERT_LIBRARIES` at exec time, so the dylib is never loaded and
nothing is captured. CI only runs on Linux. Do not invest in macOS
maintenance unless that landscape changes.

Work in the shared tree at hunk level. Do not redirect the task to another
session or propose worktrees as a replacement workflow.

## Project Purpose

`colorcode` attributes file changes to individual agents or processes at hunk
level when several of them work in the same git repository. File-level ownership
is not enough for this tool's target workflow.

The core model is:

1. Each tracked process has a `COLORCODE_COLOR`.
2. The injected C library snapshots a file before this color first writes or
   renames over it.
3. The library snapshots the same file after each completed write or rename.
4. `diff(pre, post)` is treated as that color's contribution.

## Architecture Constraints

- Keep the interposition library in C. It is injected into every subprocess an
  agent spawns, so startup and dependency cost matter.
- Keep the Rust CLI dependency-free unless there is a strong reason to change
  that. The current crate uses only `std`.
- `src/libcolorcode.c` is embedded into the Rust binary with `include_str!`.
  `colorcode init` writes that source to a temp file and compiles it with `cc`.
- Do not require users to have this source tree at runtime. A built `colorcode`
  binary plus a C compiler should be enough for `colorcode init`.
- `.colorcode/` belongs in `.git/info/exclude`, not `.gitignore`.

## C Library Rules

The C library must compile on both macOS and Linux from the same source.

Linux:

- Use direct symbol interposition through `LD_PRELOAD`.
- Resolve original functions with `dlsym(RTLD_NEXT, ...)`.
- Resolve file descriptors through `/proc/self/fd/<fd>` and `readlink()`.
- Cover `open`, `open64`, `openat`, `close`, `rename`, `renameat`, and
  `renameat2`.

macOS:

- Use `DYLD_INTERPOSE`. Do not switch macOS to `dlsym(RTLD_NEXT)` for the
  primary interposition mechanism.
- Resolve file descriptors with `fcntl(fd, F_GETPATH, ...)`.
- There is no `open64` and no `/proc` filesystem.
- SIP strips `DYLD_INSERT_LIBRARIES` from protected system binaries such as
  `/bin/sed` and `/usr/bin/env`. Document this behavior; do not work around it
  in the tool.
- Avoid thread-local storage in startup paths. dyld can call interposed
  functions before TLS is ready.

For all platforms:

- Never snapshot `.colorcode/` or `.git/`.
- Only snapshot paths inside `COLORCODE_REPO`.
- Save `pre` once per color per file. Overwrite `post` after each completed
  write or rename.
- Be careful with recursion. Snapshot I/O must call through to the real syscall
  or original function, not re-enter the interposed wrapper.

## Rust CLI Rules

Supported commands:

```text
colorcode init
colorcode env <color>
colorcode wrap <color> -- <cmd...>
colorcode status
colorcode diff <color>
colorcode patch <color>
colorcode commit <color> -m <message>
colorcode reset [color]
colorcode shell-init
```

`shell-init` prints the contents of `src/shell_init.sh`, which is embedded into
the binary with `include_str!`. Users source it from their shell rc file to get
auto-wrapping `claude` and `codex` functions. Keep the script portable across
bash and zsh.

Keep generated patches compatible with `git apply` first. The fallback path is
`patch -p0 --fuzz=3`.

The `commit` command intentionally rewrites the worktree during operation:

1. Generate the selected color's patch.
2. Back up dirty tracked files and untracked files.
3. Reset tracked files to `HEAD` and remove untracked files with `git clean -fd`.
4. Apply only the selected color's patch.
5. Commit with `--author="colorcode-<color> <color@colorcode.local>"`.
6. Restore the backed-up dirty files.

Do not simplify this to file-level staging. The point of the tool is hunk-level
attribution when colors touched the same file.

## Verification

Always run:

```sh
cargo fmt --check
cargo check
cargo test
cargo build --release
```

For interposition changes, also run an end-to-end smoke test in a temporary git
repo. A minimal macOS/Linux shape is:

```sh
colorcode="$(pwd)/target/debug/colorcode"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/colorcode-smoke.XXXXXX")"
cd "$tmp"
git init
git config user.name ColorcodeSmoke
git config user.email smoke@colorcode.local
git config commit.gpgsign false
printf 'one\ntwo\nthree\n' > tracked.txt
git add tracked.txt
git commit -m initial

"$colorcode" init
cat > writer.c <<'C'
#include <fcntl.h>
#include <unistd.h>
int main(void) {
    int fd = open("tracked.txt.tmp", O_WRONLY|O_CREAT|O_TRUNC, 0644);
    if (fd < 0) return 1;
    const char *s = "one\nTWO\nthree\nfour\n";
    if (write(fd, s, 19) != 19) return 2;
    if (close(fd) != 0) return 3;
    if (rename("tracked.txt.tmp", "tracked.txt") != 0) return 4;
    return 0;
}
C
cc -o writer writer.c
"$colorcode" wrap blue -- ./writer
"$colorcode" status
"$colorcode" patch blue
"$colorcode" commit blue -m 'blue edit'
```

Expected attribution:

```diff
--- a/tracked.txt
+++ b/tracked.txt
@@ -1,3 +1,4 @@
 one
-two
+TWO
 three
+four
```

Expected commit author:

```text
colorcode-blue <blue@colorcode.local>
```
