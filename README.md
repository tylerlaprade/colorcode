# colorcode

`colorcode` attributes git worktree changes to individual agents when several
Claude Code instances, or any parallel processes, edit the same repository at
the same time.

It tracks changes below file level. If two agents edit different functions in
the same file, each agent can still produce a patch and commit only its own
hunks.

## How It Works

`colorcode` has two parts:

- A native C interposition library, compiled as `.colorcode/libcolorcode.dylib`
  on macOS or `.colorcode/libcolorcode.so` on Linux.
- A Rust CLI that initializes the library, prints tracking environment variables,
  shows status, emits patches, and commits one color's work.

The library is loaded into tracked subprocesses with `DYLD_INSERT_LIBRARIES` on
macOS or `LD_PRELOAD` on Linux. It intercepts file-writing operations and stores
snapshots under `.colorcode/<color>/`.

For each color and file:

- `pre/<path>` is saved once, the first time that color observes the file before
  writing or renaming over it.
- `post/<path>` is overwritten after each completed write or rename.
- `diff(pre, post)` is that color's patch.

This captures the common edit pattern used by tools such as formatters and
`sed -i`: read the original file, write a temp file, then rename the temp file
over the original.

## Install

Install with cargo. This puts `colorcode` on your `PATH` at `~/.cargo/bin/colorcode`:

```sh
cargo install --path .
```

Verify:

```sh
colorcode --help
```

Agents need to invoke `colorcode wrap <color> -- <cmd>` from inside the tracked
repo, so the binary needs to be on `PATH` — running it from `./target/release/`
won't work outside the colorcode source tree.

## Commands

```sh
colorcode init
colorcode env <color>
colorcode wrap <color> -- <cmd...>
colorcode status
colorcode diff <color>
colorcode patch <color>
colorcode commit <color> -m "message"
colorcode reset [color]
```

## Typical Workflow

From the git repository you want to track:

```sh
colorcode init
eval "$(colorcode env blue)"
```

Run tracked commands normally in that shell. For one command only, use:

```sh
colorcode wrap blue -- cargo fmt
```

Inspect tracked work:

```sh
colorcode status
colorcode patch blue
```

Commit only one color's hunks:

```sh
colorcode commit blue -m "message"
```

Clear tracking data:

```sh
colorcode reset blue
colorcode reset
```

## Live Claude and Codex Sessions

Run `colorcode init` once in the git repository you want to track:

```sh
colorcode init
```

For live Claude or Codex sessions, the reliable macOS pattern is to make the
agent run file-changing commands through `colorcode wrap`:

```sh
colorcode wrap claude-ui -- ./your-writing-command
```

```sh
colorcode wrap codex-tests -- ./your-writing-command
```

For example, a live prompt can tell the agent:

```text
Run this exact command once: colorcode wrap codex-tests -- cargo fmt
```

or:

```text
Run this exact command once using your shell tool:
colorcode wrap claude-ui -- ./scripts/update-fixture
```

Launching the root agent with `colorcode wrap claude -- claude`,
`colorcode wrap codex -- codex`, or `eval "$(colorcode env <color>)"` can track
non-SIP child processes that inherit the injection environment. It is not enough
for every live edit path on macOS: Claude and Codex native edit/apply-patch
paths may bypass this C interposition layer, and their shell tools can route
through SIP-protected `/bin/zsh`, which strips `DYLD_INSERT_LIBRARIES`.

If attribution matters for a live session, instruct the agent to avoid native
file-edit tools for that change and to run the writing command through
`colorcode wrap <color> -- ...` instead. Then inspect and commit normally:

```sh
colorcode status
colorcode patch codex-tests
colorcode commit codex-tests -m "codex tests"
```

Use unique colors for parallel tabs if you want separate attribution, such as
`claude-ui`, `claude-tests`, `codex-fix`, and `codex-review`.

## Initialization

`colorcode init`:

1. Creates `.colorcode/`.
2. Adds `.colorcode/` to `.git/info/exclude`.
3. Writes the embedded C source to a temp file.
4. Compiles it with `cc`.
5. Deletes the temp source file.

The source tree is not needed by users after the Rust binary is built. They only
need the `colorcode` binary and a C compiler for `colorcode init`.

## Commit Behavior

`colorcode commit <color>` temporarily rewrites the worktree so it can commit
only the selected color's patch:

1. Generate the selected color's patch.
2. Back up dirty tracked files and untracked files.
3. Reset tracked files to `HEAD` and remove untracked files.
4. Apply the selected color's patch.
5. Run `git add -A` and `git commit` with author
   `colorcode-<color> <color@colorcode.local>`.
6. Restore the backed-up dirty files.

This is intentionally hunk-oriented. Do not replace this with file-level
staging.

## Platform Notes

macOS:

- Uses `DYLD_INTERPOSE` in the C library.
- Uses `DYLD_INSERT_LIBRARIES` to load the compiled dylib.
- Resolves file descriptors with `fcntl(fd, F_GETPATH, ...)`.
- System Integrity Protection strips `DYLD_INSERT_LIBRARIES` from protected
  system binaries such as `/bin/sed` and `/usr/bin/env`. Homebrew tools, node,
  python, and user-built binaries are unaffected.

Linux:

- Uses `LD_PRELOAD` symbol interposition.
- Resolves original functions with `dlsym(RTLD_NEXT, ...)`.
- Resolves file descriptors through `/proc/self/fd/<fd>`.
- Also intercepts `open64`, `renameat`, and `renameat2`.

## Development

Run:

```sh
cargo fmt --check
cargo check
cargo test
cargo build --release
```

After changing `src/libcolorcode.c`, run an end-to-end smoke test in a temporary
git repository. Verify that:

- `colorcode init` compiles the platform library.
- `colorcode wrap <color> -- <cmd>` captures snapshots.
- `colorcode status` reports the expected file and line counts.
- `colorcode patch <color>` emits a git-apply-able patch.
- `colorcode commit <color> -m ...` commits only that color's hunks and restores
  unrelated dirty files.
