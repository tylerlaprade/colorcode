# colorcode

**Linux only.** `colorcode` attributes git worktree changes to individual
agents when several Claude Code instances, or any parallel processes, edit
the same repository at the same time.

It tracks changes below file level. If two agents edit different functions
in the same file, each agent can still produce a patch and commit only its
own hunks.

> macOS is **not** supported. See [Why not macOS?](#why-not-macos) below.

## How It Works

`colorcode` has two parts:

- A native C interposition library, compiled as `.colorcode/libcolorcode.so`.
- A Rust CLI that initializes the library, prints tracking environment
  variables, shows status, emits patches, and commits one color's work.

The library is loaded into tracked subprocesses via `LD_PRELOAD`. It
intercepts file-writing operations and stores snapshots under
`.colorcode/<color>/`.

For each color and file:

- `pre/<path>` is saved once, the first time that color observes the file
  before writing or renaming over it.
- `post/<path>` is overwritten after each completed write or rename.
- `diff(pre, post)` is that color's patch.

This captures the common edit pattern used by tools such as formatters and
`sed -i`: read the original file, write a temp file, then rename the temp
file over the original.

## Install

Install with cargo. This puts `colorcode` on your `PATH` at
`~/.cargo/bin/colorcode`:

```sh
cargo install --path .
```

Verify:

```sh
colorcode --help
```

Agents need to invoke `colorcode wrap <color> -- <cmd>` from inside the
tracked repo, so the binary needs to be on `PATH` — running it from
`./target/release/` won't work outside the colorcode source tree.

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
colorcode shell-init
```

## Recommended Setup

Add one line to `~/.bashrc` (or `~/.zshrc`):

```sh
eval "$(colorcode shell-init)"
```

That defines shell functions `claude` and `codex` that:

1. Detect whether you're inside a git repo. If not, run the agent unwrapped.
2. Run `colorcode init` for that repo if it isn't already initialized.
3. Launch the agent through `colorcode wrap` with a unique color per shell
   process (`claude-<pid>-<unix-timestamp>`, similarly for codex).

After sourcing once, launch agents the same way you always have:

```sh
claude
codex
```

Every parallel tab gets its own color automatically. Inspect with
`colorcode status`, commit a color's hunks with
`colorcode commit <color> -m ...`.

To use a meaningful color suffix instead of the auto-generated one, set
`COLORCODE_NAME` before launching:

```sh
COLORCODE_NAME=ui-tests claude
# color becomes claude-ui-tests
```

## Manual Use

If you'd rather not source `shell-init`, the same thing by hand:

```sh
colorcode init                       # once per repo
eval "$(colorcode env blue)"         # taint this shell with color "blue"
claude                               # inherits the env, gets tracked
```

Or wrap a single command without touching the shell:

```sh
colorcode wrap blue -- cargo fmt
```

Inspect, commit, reset:

```sh
colorcode status
colorcode patch blue
colorcode commit blue -m "message"
colorcode reset blue                 # forget one color
colorcode reset                      # forget all
```

## What's Captured

`libcolorcode.so` is loaded into every process that inherits
`LD_PRELOAD=.colorcode/libcolorcode.so`. It interposes libc's `open`,
`open64`, `openat`, `close`, `rename`, `renameat`, and `renameat2`. Any
write or atomic rename to a path inside the tracked repo is snapshotted.

What slips through:

- **setuid/setgid binaries** have `LD_PRELOAD` stripped by the dynamic
  loader. Doesn't affect normal agent workflows.
- **Statically-linked binaries** that don't link against glibc can't be
  interposed — there's nothing to wrap. Most Go binaries fall here; most
  Node/Bun/Python/Ruby tooling does not.
- **Programs that issue syscalls directly**, bypassing libc wrappers,
  aren't caught either. Rare in JS/Node tooling, sometimes seen in Go.
- **Snap-confined apps** (Ubuntu's snap installs) have their env scrubbed
  at the snap launcher level. Install agents via tar/npm/curl instead.

## Initialization

`colorcode init`:

1. Creates `.colorcode/`.
2. Adds `.colorcode/` to `.git/info/exclude`.
3. Writes the embedded C source to a temp file.
4. Compiles it with `cc`.
5. Deletes the temp source file.

The source tree is not needed by users after the Rust binary is built.
They only need the `colorcode` binary and a C compiler for
`colorcode init`.

## Commit Behavior

`colorcode commit <color>` temporarily rewrites the worktree so it can
commit only the selected color's patch:

1. Generate the selected color's patch.
2. Back up dirty tracked files and untracked files.
3. Reset tracked files to `HEAD` and remove untracked files.
4. Apply the selected color's patch.
5. Run `git add -A` and `git commit` with author
   `colorcode-<color> <color@colorcode.local>`.
6. Restore the backed-up dirty files.

This is intentionally hunk-oriented. Do not replace this with file-level
staging.

## Why not macOS?

The original design targeted both macOS and Linux. On macOS this no longer
works in practice.

Apple's **hardened runtime** code-signing flag instructs the dynamic linker
to ignore `DYLD_INSERT_LIBRARIES` unless the binary carries the
`com.apple.security.cs.allow-dyld-environment-variables` entitlement. Both
the official Claude Code binary (signed by Anthropic) and the official
Codex binary (signed by OpenAI) ship with hardened runtime enabled and
without that entitlement.

Empirically verified: launching either agent under `colorcode wrap` and
having it perform Write, Edit, and Bash-tool file operations resulted in
**zero** captured snapshots. The kernel strips `DYLD_INSERT_LIBRARIES` at
exec time, so `libcolorcode.dylib` is never loaded into the agent's
process and the interposition mechanism never activates. The agent's own
`COLORCODE_COLOR` and `COLORCODE_REPO` env vars come through fine — only
the DYLD family is stripped, exactly as the hardened-runtime spec
describes.

No shell wrapper, settings file, or env-variable trick gets around this.
The only fixes are re-signing the binaries (violates terms, defeats the
hardening) or disabling system-wide AMFI enforcement (nuclear). Neither is
reasonable for an end-user tool.

If your agents run on Linux, none of these protections apply and colorcode
behaves as designed.

## Development

Run:

```sh
cargo fmt --check
cargo check
cargo test
cargo build --release
```

After changing `src/libcolorcode.c`, run an end-to-end smoke test in a
temporary git repository. Verify that:

- `colorcode init` compiles the platform library.
- `colorcode wrap <color> -- <cmd>` captures snapshots.
- `colorcode status` reports the expected file and line counts.
- `colorcode patch <color>` emits a git-apply-able patch.
- `colorcode commit <color> -m ...` commits only that color's hunks and
  restores unrelated dirty files.
