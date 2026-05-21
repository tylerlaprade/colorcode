#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
    tools: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let base =
            std::env::temp_dir().join(format!("colorcode-{name}-{}-{id}", std::process::id()));
        let root = base.join("repo");
        let tools = base.join("tools");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&tools).unwrap();

        let fixture = Self { root, tools };
        fixture.git(["init", "--quiet"]);
        fixture.git(["config", "user.name", "ColorcodeTest"]);
        fixture.git(["config", "user.email", "test@colorcode.local"]);
        fixture.git(["config", "commit.gpgsign", "false"]);
        fixture
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.root.join(rel)).unwrap()
    }

    fn git<I, S>(&self, args: I) -> Output
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = Command::new("git");
        command.current_dir(&self.root).args(args);
        assert_success(command.output().unwrap())
    }

    fn colorcode<I, S>(&self, args: I) -> Output
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = Command::new(colorcode_bin());
        command.current_dir(&self.root).args(args);
        assert_success(command.output().unwrap())
    }

    fn colorcode_failure<I, S>(&self, args: I) -> Output
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = Command::new(colorcode_bin());
        command.current_dir(&self.root).args(args);
        let output = command.output().unwrap();
        assert!(
            !output.status.success(),
            "expected failure, got success:\n{}",
            format_output(&output)
        );
        output
    }

    fn initial_commit(&self, files: &[(&str, &str)]) {
        for (path, content) in files {
            self.write(path, content);
        }
        self.git(["add", "."]);
        self.git(["commit", "--quiet", "-m", "initial"]);
    }

    fn compile_c(&self, name: &str, source: &str) -> PathBuf {
        let source_path = self.tools.join(format!("{name}.c"));
        let binary_path = self.tools.join(name);
        fs::write(&source_path, source).unwrap();

        let mut command = Command::new("cc");
        command
            .arg("-O2")
            .arg("-o")
            .arg(&binary_path)
            .arg(&source_path);
        assert_success(command.output().unwrap());
        binary_path
    }

    fn status(&self) -> String {
        stdout(self.colorcode(["status"]))
    }

    fn patch(&self, color: &str) -> String {
        stdout(self.colorcode(["patch", color]))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if std::env::var_os("COLORCODE_KEEP_TEST_DIRS").is_none() {
            let _ = fs::remove_dir_all(self.root.parent().unwrap());
        }
    }
}

fn colorcode_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_colorcode"))
}

fn assert_success(output: Output) -> Output {
    assert!(
        output.status.success(),
        "command failed:\n{}",
        format_output(&output)
    );
    output
}

fn stdout(output: Output) -> String {
    String::from_utf8(output.stdout).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn format_output(output: &Output) -> String {
    format!(
        "status: {}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn assert_contains(haystack: &str, needle: &str) {
    assert!(
        haystack.contains(needle),
        "expected to find:\n{needle}\n\nin:\n{haystack}"
    );
}

fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if path.exists() {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for {}", path.display());
}

fn preload_var() -> &'static str {
    if cfg!(target_os = "macos") {
        "DYLD_INSERT_LIBRARIES"
    } else {
        "LD_PRELOAD"
    }
}

fn platform_lib_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "libcolorcode.dylib"
    } else {
        "libcolorcode.so"
    }
}

#[test]
fn init_env_status_and_reset_are_repeatable() {
    let fixture = Fixture::new("init-env-reset");
    fixture.initial_commit(&[("tracked.txt", "base\n")]);

    fixture.colorcode(["init"]);

    assert!(fixture.root.join(".colorcode").is_dir());
    assert!(
        fixture
            .root
            .join(".colorcode")
            .join(platform_lib_name())
            .is_file()
    );
    assert_contains(
        &fs::read_to_string(fixture.root.join(".git/info/exclude")).unwrap(),
        ".colorcode/",
    );
    assert_eq!(stdout(fixture.git(["status", "--short"])), "");

    let env_output = stdout(fixture.colorcode(["env", "blue"]));
    assert_contains(&env_output, "export COLORCODE_COLOR='blue'");
    assert_contains(&env_output, "export COLORCODE_REPO='");
    assert_contains(&env_output, &format!("export {}='", preload_var()));
    assert_contains(&env_output, platform_lib_name());

    assert_eq!(fixture.status(), "No colorcode snapshots.\n");
    fixture.colorcode(["reset", "blue"]);
    fixture.colorcode(["reset"]);
    assert_eq!(fixture.status(), "No colorcode snapshots.\n");
}

#[test]
fn tracks_platform_write_and_rename_operations() {
    let fixture = Fixture::new("platform-ops");
    fixture.initial_commit(&[
        ("direct.txt", "direct=base\n"),
        ("at.txt", "at=base\n"),
        ("open64.txt", "open64=base\n"),
        ("ren2.txt", "ren2=base\n"),
    ]);
    fixture.colorcode(["init"]);

    let writer = fixture.compile_c(
        "platform_writer",
        r#"
#define _GNU_SOURCE
#define _LARGEFILE64_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

static int write_all(int fd, const char *text) {
    size_t len = strlen(text);
    while (len > 0) {
        ssize_t n = write(fd, text, len);
        if (n <= 0) return 1;
        text += n;
        len -= (size_t)n;
    }
    return 0;
}

static int replace_at(int dirfd, const char *tmp, const char *dst, const char *text) {
    int fd = openat(dirfd, tmp, O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd < 0) return 10;
    if (write_all(fd, text) != 0) return 11;
    if (close(fd) != 0) return 12;
    if (renameat(dirfd, tmp, dirfd, dst) != 0) return 13;
    return 0;
}

int main(void) {
    int fd = open("direct.txt", O_WRONLY | O_TRUNC);
    if (fd < 0) return 1;
    if (write_all(fd, "direct=tracked\n") != 0) return 2;
    if (close(fd) != 0) return 3;

    int dirfd = open(".", O_RDONLY);
    if (dirfd < 0) return 4;
    if (replace_at(dirfd, "at.txt.tmp", "at.txt", "at=tracked\n") != 0) return 5;
    if (close(dirfd) != 0) return 6;

#ifdef __linux__
    fd = open64("open64.txt", O_WRONLY | O_TRUNC);
    if (fd < 0) return 20;
    if (write_all(fd, "open64=tracked\n") != 0) return 21;
    if (close(fd) != 0) return 22;

    fd = open("ren2.txt.tmp", O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd < 0) return 23;
    if (write_all(fd, "ren2=tracked\n") != 0) return 24;
    if (close(fd) != 0) return 25;
    if (renameat2(AT_FDCWD, "ren2.txt.tmp", AT_FDCWD, "ren2.txt", 0) != 0) return 26;
#endif

    return 0;
}
"#,
    );

    fixture.colorcode([
        OsStr::new("wrap"),
        OsStr::new("green"),
        OsStr::new("--"),
        writer.as_os_str(),
    ]);

    let patch = fixture.patch("green");
    assert_contains(&patch, "--- a/direct.txt\n+++ b/direct.txt");
    assert_contains(&patch, "-direct=base\n+direct=tracked");
    assert_contains(&patch, "--- a/at.txt\n+++ b/at.txt");
    assert_contains(&patch, "-at=base\n+at=tracked");
    if cfg!(target_os = "linux") {
        assert_contains(&patch, "--- a/open64.txt\n+++ b/open64.txt");
        assert_contains(&patch, "-open64=base\n+open64=tracked");
        assert_contains(&patch, "--- a/ren2.txt\n+++ b/ren2.txt");
        assert_contains(&patch, "-ren2=base\n+ren2=tracked");
    }

    fixture.colorcode(["reset", "green"]);
    assert_eq!(fixture.status(), "No colorcode snapshots.\n");
}

#[test]
fn commit_applies_one_color_and_restores_unrelated_dirty_files() {
    let fixture = Fixture::new("commit-restore");
    fixture.initial_commit(&[
        ("tracked.txt", "one\ntwo\nthree\n"),
        ("notes.txt", "notes=base\n"),
    ]);
    fixture.colorcode(["init"]);

    let writer = fixture.compile_c(
        "atomic_writer",
        r#"
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

int main(void) {
    const char *text = "one\nTWO\nthree\nfour\n";
    int fd = open("tracked.txt.tmp", O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd < 0) return 1;
    if (write(fd, text, strlen(text)) != (ssize_t)strlen(text)) return 2;
    if (close(fd) != 0) return 3;
    if (rename("tracked.txt.tmp", "tracked.txt") != 0) return 4;
    return 0;
}
"#,
    );

    fixture.colorcode([
        OsStr::new("wrap"),
        OsStr::new("blue"),
        OsStr::new("--"),
        writer.as_os_str(),
    ]);
    fixture.write("notes.txt", "notes=dirty\n");
    fixture.write("scratch.txt", "scratch\n");

    let expected_patch = "\
--- a/tracked.txt
+++ b/tracked.txt
@@ -1,3 +1,4 @@
 one
-two
+TWO
 three
+four
";
    assert_eq!(fixture.patch("blue"), expected_patch);
    assert_eq!(stdout(fixture.colorcode(["diff", "blue"])), expected_patch);

    fixture.colorcode(["commit", "blue", "-m", "blue edit"]);

    assert_eq!(
        stdout(fixture.git(["show", "-s", "--format=%an <%ae>|%s", "HEAD"])),
        "colorcode-blue <blue@colorcode.local>|blue edit\n"
    );
    assert_eq!(
        stdout(fixture.git(["show", "HEAD:tracked.txt"])),
        "one\nTWO\nthree\nfour\n"
    );
    assert_eq!(fixture.read("notes.txt"), "notes=dirty\n");
    assert_eq!(fixture.read("scratch.txt"), "scratch\n");
    assert_eq!(
        stdout(fixture.git(["status", "--short"])),
        " M notes.txt\n?? scratch.txt\n"
    );
}

#[test]
fn concurrent_claude_and_codex_hunks_commit_separately() {
    let fixture = Fixture::new("concurrent-hunks");
    fixture.initial_commit(&[(
        "shared.txt",
        "fn alpha() {\n    return \"base\";\n}\n\nfn beta() {\n    return \"base\";\n}\n",
    )]);
    fixture.colorcode(["init"]);

    let writer = fixture.compile_c(
        "agent_writer",
        r#"
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

static int write_all(int fd, const char *text) {
    size_t len = strlen(text);
    while (len > 0) {
        ssize_t n = write(fd, text, len);
        if (n <= 0) return 1;
        text += n;
        len -= (size_t)n;
    }
    return 0;
}

static int atomic_write(const char *tmp, const char *dst, const char *body) {
    int fd = open(tmp, O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd < 0) return 2;
    if (write_all(fd, body) != 0) return 3;
    if (close(fd) != 0) return 4;
    if (rename(tmp, dst) != 0) return 5;
    return 0;
}

int main(int argc, char **argv) {
    if (argc != 2) return 10;
    if (strcmp(argv[1], "claude") == 0) {
        usleep(100000);
        return atomic_write("shared.txt.claude.tmp", "shared.txt",
            "fn alpha() {\n    return \"claude\";\n}\n\nfn beta() {\n    return \"base\";\n}\n");
    }
    if (strcmp(argv[1], "codex") == 0) {
        usleep(250000);
        return atomic_write("shared.txt.codex.tmp", "shared.txt",
            "fn alpha() {\n    return \"claude\";\n}\n\nfn beta() {\n    return \"codex\";\n}\n");
    }
    return 11;
}
"#,
    );

    let mut claude = Command::new(colorcode_bin());
    claude
        .current_dir(&fixture.root)
        .args(["wrap", "claude", "--"])
        .arg(&writer)
        .arg("claude")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut codex = Command::new(colorcode_bin());
    codex
        .current_dir(&fixture.root)
        .args(["wrap", "codex", "--"])
        .arg(&writer)
        .arg("codex")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let claude_output = claude.spawn().unwrap();
    let codex_output = codex.spawn().unwrap();
    assert_success(claude_output.wait_with_output().unwrap());
    assert_success(codex_output.wait_with_output().unwrap());

    let status = fixture.status();
    assert_contains(&status, "claude: 1 file(s), +1 -1");
    assert_contains(&status, "shared.txt +1 -1 shared with codex");
    assert_contains(&status, "codex: 1 file(s), +1 -1");
    assert_contains(&status, "shared.txt +1 -1 shared with claude");

    assert_eq!(
        fixture.patch("claude"),
        "\
--- a/shared.txt
+++ b/shared.txt
@@ -1,5 +1,5 @@
 fn alpha() {
-    return \"base\";
+    return \"claude\";
 }
 
 fn beta() {
"
    );
    assert_eq!(
        fixture.patch("codex"),
        "\
--- a/shared.txt
+++ b/shared.txt
@@ -3,5 +3,5 @@
 }
 
 fn beta() {
-    return \"base\";
+    return \"codex\";
 }
"
    );

    fixture.colorcode(["commit", "claude", "-m", "claude alpha edit"]);
    assert_eq!(
        stdout(fixture.git(["show", "-s", "--format=%an <%ae>|%s", "HEAD"])),
        "colorcode-claude <claude@colorcode.local>|claude alpha edit\n"
    );
    assert_eq!(
        stdout(fixture.git(["status", "--short"])),
        " M shared.txt\n"
    );

    fixture.colorcode(["commit", "codex", "-m", "codex beta edit"]);
    assert_eq!(
        stdout(fixture.git(["log", "--format=%an <%ae>|%s", "--max-count=3"])),
        "colorcode-codex <codex@colorcode.local>|codex beta edit\ncolorcode-claude <claude@colorcode.local>|claude alpha edit\nColorcodeTest <test@colorcode.local>|initial\n"
    );
    assert_eq!(
        fixture.read("shared.txt"),
        "fn alpha() {\n    return \"claude\";\n}\n\nfn beta() {\n    return \"codex\";\n}\n"
    );
    assert_eq!(stdout(fixture.git(["status", "--short"])), "");
}

#[test]
fn overlapping_open_file_writes_do_not_commit_a_reversed_second_patch() {
    let fixture = Fixture::new("overlap-reverse");
    fixture.initial_commit(&[("shared.txt", "alpha=base\nbeta=base\n")]);
    fixture.colorcode(["init"]);

    let writer = fixture.compile_c(
        "pwrite_writer",
        r#"
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

static int mark_ready(const char *color) {
    char path[128];
    snprintf(path, sizeof(path), ".colorcode/ready.%s", color);
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd < 0) return 1;
    if (write(fd, "1", 1) != 1) return 2;
    if (close(fd) != 0) return 3;
    return 0;
}

int main(int argc, char **argv) {
    if (argc != 2) return 10;
    int fd = open("shared.txt", O_RDWR);
    if (fd < 0) return 2;
    if (mark_ready(argv[1]) != 0) return 12;
    while (access(".colorcode/go.flag", F_OK) != 0) usleep(1000);
    if (strcmp(argv[1], "claude") == 0) {
        if (pwrite(fd, "clde", 4, 6) != 4) return 3;
    } else if (strcmp(argv[1], "codex") == 0) {
        if (pwrite(fd, "codx", 4, 16) != 4) return 4;
    } else {
        return 11;
    }
    usleep(200000);
    if (close(fd) != 0) return 5;
    return 0;
}
"#,
    );

    let mut claude = Command::new(colorcode_bin());
    claude
        .current_dir(&fixture.root)
        .args(["wrap", "claude", "--"])
        .arg(&writer)
        .arg("claude")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut codex = Command::new(colorcode_bin());
    codex
        .current_dir(&fixture.root)
        .args(["wrap", "codex", "--"])
        .arg(&writer)
        .arg("codex")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let claude_child = claude.spawn().unwrap();
    let codex_child = codex.spawn().unwrap();
    wait_for(&fixture.root.join(".colorcode/ready.claude"));
    wait_for(&fixture.root.join(".colorcode/ready.codex"));
    fs::write(fixture.root.join(".colorcode/go.flag"), "go").unwrap();
    assert_success(claude_child.wait_with_output().unwrap());
    assert_success(codex_child.wait_with_output().unwrap());

    let claude_patch = fixture.patch("claude");
    let codex_patch = fixture.patch("codex");
    assert_eq!(claude_patch, codex_patch);
    assert_contains(
        &claude_patch,
        "-alpha=base\n-beta=base\n+alpha=clde\n+beta=codx",
    );

    fixture.colorcode(["commit", "claude", "-m", "claude direct edit"]);
    let failed = fixture.colorcode_failure(["commit", "codex", "-m", "codex direct edit"]);
    assert_contains(&stderr(&failed), "patch fallback failed");

    assert_eq!(
        stdout(fixture.git(["log", "--format=%an <%ae>|%s", "--max-count=2"])),
        "colorcode-claude <claude@colorcode.local>|claude direct edit\nColorcodeTest <test@colorcode.local>|initial\n"
    );
    assert_eq!(fixture.read("shared.txt"), "alpha=clde\nbeta=codx\n");
    assert_eq!(stdout(fixture.git(["status", "--short"])), "");
}
