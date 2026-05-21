use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;

const C_SOURCE: &str = include_str!("libcolorcode.c");
const SHELL_INIT: &str = include_str!("shell_init.sh");

type AnyError = Box<dyn Error>;
type AnyResult<T> = Result<T, AnyError>;

#[derive(Clone, Copy)]
enum PatchStyle {
    GitApply,
    PatchP0,
}

#[derive(Default)]
struct DiffStats {
    added: usize,
    deleted: usize,
    binary: bool,
}

struct FileChange {
    rel: PathBuf,
    stats: DiffStats,
}

enum BackupKind {
    File { backup: PathBuf, mode: u32 },
    Symlink { target: PathBuf },
    Deleted,
}

struct BackupEntry {
    rel: PathBuf,
    kind: BackupKind,
}

fn main() {
    match run() {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            eprintln!("colorcode: {err}");
            std::process::exit(1);
        }
    }
}

fn run() -> AnyResult<i32> {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let Some(command) = args.first().and_then(|arg| arg.to_str()) else {
        print_help();
        return Ok(1);
    };

    match command {
        "init" => {
            ensure_arg_count(command, &args, 1)?;
            cmd_init()?;
            Ok(0)
        }
        "env" => {
            ensure_arg_count(command, &args, 2)?;
            cmd_env(color_os_arg(&args[1])?)?;
            Ok(0)
        }
        "wrap" => cmd_wrap(&args[1..]),
        "status" => {
            ensure_arg_count(command, &args, 1)?;
            cmd_status()?;
            Ok(0)
        }
        "diff" | "patch" => {
            ensure_arg_count(command, &args, 2)?;
            cmd_patch(color_os_arg(&args[1])?)?;
            Ok(0)
        }
        "commit" => {
            cmd_commit(&args[1..])?;
            Ok(0)
        }
        "reset" => {
            cmd_reset(args.get(1).map(color_os_arg).transpose()?)?;
            Ok(0)
        }
        "shell-init" => {
            ensure_arg_count(command, &args, 1)?;
            print!("{SHELL_INIT}");
            Ok(0)
        }
        "-h" | "--help" | "help" => {
            print_help();
            Ok(0)
        }
        other => Err(format!("unknown command `{other}`").into()),
    }
}

fn print_help() {
    eprintln!(
        "Usage:
  colorcode init
  colorcode env <color>
  colorcode wrap <color> -- <cmd...>
  colorcode status
  colorcode diff <color>
  colorcode patch <color>
  colorcode commit <color> -m <message>
  colorcode reset [color]
  colorcode shell-init

macOS note:
  System Integrity Protection strips DYLD_INSERT_LIBRARIES from protected
  system binaries such as /bin/sed and /usr/bin/env. Homebrew tools, node,
  python, and user-built binaries are unaffected."
    );
}

fn ensure_arg_count(command: &str, args: &[OsString], expected: usize) -> AnyResult<()> {
    if args.len() != expected {
        return Err(format!("`{command}` expected {} argument(s)", expected - 1).into());
    }
    Ok(())
}

fn color_os_arg(arg: &OsString) -> AnyResult<String> {
    let Some(color) = arg.to_str() else {
        return Err("color must be valid UTF-8".into());
    };
    color_arg(color)
}

fn color_arg(color: &str) -> AnyResult<String> {
    if color.is_empty() {
        return Err("color must not be empty".into());
    }
    if !color
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return Err("color may only contain letters, numbers, '.', '-', and '_'".into());
    }
    Ok(color.to_string())
}

fn repo_root() -> AnyResult<PathBuf> {
    let output = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()?;
    if !output.status.success() {
        return Err("not inside a git repository".into());
    }
    let text = String::from_utf8(output.stdout)?;
    Ok(PathBuf::from(text.trim_end()))
}

fn git_path(repo: &Path, path: &str) -> AnyResult<PathBuf> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--git-path", path])
        .output()?;
    if !output.status.success() {
        return Err(command_error("git rev-parse --git-path", &output).into());
    }
    let raw = String::from_utf8(output.stdout)?;
    let path = PathBuf::from(raw.trim_end());
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(repo.join(path))
    }
}

fn platform_lib_filename() -> AnyResult<&'static str> {
    if cfg!(target_os = "macos") {
        Ok("libcolorcode.dylib")
    } else if cfg!(target_os = "linux") {
        Ok("libcolorcode.so")
    } else {
        Err("colorcode only supports macOS and Linux".into())
    }
}

fn platform_preload_var() -> AnyResult<&'static str> {
    if cfg!(target_os = "macos") {
        Ok("DYLD_INSERT_LIBRARIES")
    } else if cfg!(target_os = "linux") {
        Ok("LD_PRELOAD")
    } else {
        Err("colorcode only supports macOS and Linux".into())
    }
}

fn cmd_init() -> AnyResult<()> {
    let repo = repo_root()?;
    let colorcode_dir = repo.join(".colorcode");
    fs::create_dir_all(&colorcode_dir)?;
    add_to_info_exclude(&repo)?;

    let tmp_source = env::temp_dir().join(format!("colorcode-lib-{}.c", std::process::id()));
    fs::write(&tmp_source, C_SOURCE)?;
    let lib_path = colorcode_dir.join(platform_lib_filename()?);

    let mut command = Command::new("cc");
    if cfg!(target_os = "macos") {
        command.args(["-dynamiclib", "-fPIC", "-O2", "-o"]);
    } else {
        command.args(["-shared", "-fPIC", "-O2", "-o"]);
    }
    command.arg(&lib_path).arg(&tmp_source);
    if cfg!(target_os = "linux") {
        command.arg("-ldl");
    }

    let output = command.output();
    let remove_result = fs::remove_file(&tmp_source);
    let output = output?;
    if let Err(err) = remove_result {
        eprintln!("colorcode: warning: failed to remove temp source: {err}");
    }
    if !output.status.success() {
        return Err(command_error("cc", &output).into());
    }

    println!("initialized {}", colorcode_dir.display());
    Ok(())
}

fn add_to_info_exclude(repo: &Path) -> AnyResult<()> {
    let exclude = git_path(repo, "info/exclude")?;
    if let Some(parent) = exclude.parent() {
        fs::create_dir_all(parent)?;
    }
    let existing = fs::read_to_string(&exclude).unwrap_or_default();
    let has_entry = existing
        .lines()
        .map(str::trim)
        .any(|line| line == ".colorcode" || line == ".colorcode/");
    if !has_entry {
        let mut next = existing;
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(".colorcode/\n");
        fs::write(exclude, next)?;
    }
    Ok(())
}

fn cmd_env(color: String) -> AnyResult<()> {
    let repo = repo_root()?;
    let lib = repo.join(".colorcode").join(platform_lib_filename()?);
    if !lib.exists() {
        return Err(format!("{} is missing; run `colorcode init` first", lib.display()).into());
    }

    let preload_var = platform_preload_var()?;
    let preload_value = preload_value(preload_var, &lib);

    println!("export COLORCODE_COLOR={}", sh_quote(&color));
    println!(
        "export COLORCODE_REPO={}",
        sh_quote(&repo.display().to_string())
    );
    println!("export {preload_var}={}", sh_quote(&preload_value));
    Ok(())
}

fn cmd_wrap(args: &[OsString]) -> AnyResult<i32> {
    if args.len() < 3 {
        return Err("usage: colorcode wrap <color> -- <cmd...>".into());
    }
    let color = color_os_arg(&args[0])?;
    if args[1] != "--" {
        return Err("usage: colorcode wrap <color> -- <cmd...>".into());
    }

    let repo = repo_root()?;
    let lib = repo.join(".colorcode").join(platform_lib_filename()?);
    if !lib.exists() {
        return Err(format!("{} is missing; run `colorcode init` first", lib.display()).into());
    }
    let preload_var = platform_preload_var()?;
    let preload_value = preload_value(preload_var, &lib);

    let mut command = Command::new(&args[2]);
    command.args(&args[3..]);
    command.env("COLORCODE_COLOR", color);
    command.env("COLORCODE_REPO", repo);
    command.env(preload_var, preload_value);
    command
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    let status = command.status()?;
    if let Some(code) = status.code() {
        Ok(code)
    } else {
        #[cfg(unix)]
        {
            Ok(128 + status.signal().unwrap_or(1))
        }
        #[cfg(not(unix))]
        {
            Ok(1)
        }
    }
}

fn preload_value(var: &str, lib: &Path) -> String {
    let lib = lib.display().to_string();
    match env::var(var) {
        Ok(existing) if !existing.is_empty() => format!("{existing}:{lib}"),
        _ => lib,
    }
}

fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn cmd_status() -> AnyResult<()> {
    let repo = repo_root()?;
    let agents = collect_agent_changes(&repo)?;
    if agents.is_empty() {
        println!("No colorcode snapshots.");
        return Ok(());
    }

    let mut owners: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    for (color, changes) in &agents {
        for change in changes {
            owners
                .entry(change.rel.clone())
                .or_default()
                .push(color.clone());
        }
    }

    for (color, changes) in agents {
        let added: usize = changes.iter().map(|change| change.stats.added).sum();
        let deleted: usize = changes.iter().map(|change| change.stats.deleted).sum();
        println!("{color}: {} file(s), +{added} -{deleted}", changes.len());
        for change in changes {
            let shared = owners
                .get(&change.rel)
                .into_iter()
                .flatten()
                .filter(|owner| *owner != &color)
                .cloned()
                .collect::<Vec<_>>();
            let suffix = if shared.is_empty() {
                String::new()
            } else {
                format!(" shared with {}", shared.join(", "))
            };
            if change.stats.binary {
                println!("  {} binary{}", change.rel.display(), suffix);
            } else {
                println!(
                    "  {} +{} -{}{}",
                    change.rel.display(),
                    change.stats.added,
                    change.stats.deleted,
                    suffix
                );
            }
        }
    }
    Ok(())
}

fn collect_agent_changes(repo: &Path) -> AnyResult<BTreeMap<String, Vec<FileChange>>> {
    let root = repo.join(".colorcode");
    let mut agents = BTreeMap::new();
    if !root.is_dir() {
        return Ok(agents);
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(color) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let post_root = path.join("post");
        if !post_root.is_dir() {
            continue;
        }
        let mut post_files = Vec::new();
        collect_files(&post_root, &mut post_files)?;
        post_files.sort();

        let mut changes = Vec::new();
        for post in post_files {
            let rel = post.strip_prefix(&post_root)?.to_path_buf();
            let pre = path.join("pre").join(&rel);
            let stats = diff_stats(if pre.exists() { Some(&pre) } else { None }, &post)?;
            if stats.added != 0 || stats.deleted != 0 || stats.binary {
                changes.push(FileChange { rel, stats });
            }
        }
        if !changes.is_empty() {
            agents.insert(color, changes);
        }
    }
    Ok(agents)
}

fn cmd_patch(color: String) -> AnyResult<()> {
    let repo = repo_root()?;
    let patch = generate_patch(&repo, &color, PatchStyle::GitApply)?;
    print!("{patch}");
    Ok(())
}

fn generate_patch(repo: &Path, color: &str, style: PatchStyle) -> AnyResult<String> {
    let color_root = repo.join(".colorcode").join(color);
    let post_root = color_root.join("post");
    let pre_root = color_root.join("pre");
    if !post_root.is_dir() {
        return Ok(String::new());
    }

    let mut post_files = Vec::new();
    collect_files(&post_root, &mut post_files)?;
    post_files.sort();

    let mut patch = String::new();
    for post in post_files {
        let rel = post.strip_prefix(&post_root)?;
        let pre = pre_root.join(rel);
        let old_exists = pre.exists();
        if old_exists && fs::read(&pre)? == fs::read(&post)? {
            continue;
        }

        let rel_label = rel.to_string_lossy();
        let (old_label, new_label) = match (old_exists, style) {
            (true, PatchStyle::GitApply) => (format!("a/{rel_label}"), format!("b/{rel_label}")),
            (true, PatchStyle::PatchP0) => (rel_label.to_string(), rel_label.to_string()),
            (false, PatchStyle::GitApply) => ("/dev/null".to_string(), format!("b/{rel_label}")),
            (false, PatchStyle::PatchP0) => ("/dev/null".to_string(), rel_label.to_string()),
        };
        let old_path = if old_exists {
            pre.as_path()
        } else {
            Path::new("/dev/null")
        };
        let output = Command::new("diff")
            .arg("-u")
            .arg("--label")
            .arg(old_label)
            .arg("--label")
            .arg(new_label)
            .arg(old_path)
            .arg(&post)
            .output()?;
        match output.status.code() {
            Some(0) => {}
            Some(1) => patch.push_str(&String::from_utf8_lossy(&output.stdout)),
            _ => return Err(command_error("diff", &output).into()),
        }
    }
    Ok(patch)
}

fn diff_stats(old: Option<&PathBuf>, new: &Path) -> AnyResult<DiffStats> {
    let old_path = old
        .map(PathBuf::as_path)
        .unwrap_or_else(|| Path::new("/dev/null"));
    let output = Command::new("diff")
        .arg("-u")
        .arg("--label")
        .arg("old")
        .arg("--label")
        .arg("new")
        .arg(old_path)
        .arg(new)
        .output()?;
    match output.status.code() {
        Some(0) => Ok(DiffStats::default()),
        Some(1) => {
            let text = String::from_utf8_lossy(&output.stdout);
            if text.starts_with("Binary files ") {
                return Ok(DiffStats {
                    added: 0,
                    deleted: 0,
                    binary: true,
                });
            }
            let mut stats = DiffStats::default();
            for line in text.lines() {
                if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
                    continue;
                }
                if line.starts_with('+') {
                    stats.added += 1;
                } else if line.starts_with('-') {
                    stats.deleted += 1;
                }
            }
            Ok(stats)
        }
        _ => Err(command_error("diff", &output).into()),
    }
}

fn collect_files(root: &Path, files: &mut Vec<PathBuf>) -> AnyResult<()> {
    if !root.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect_files(&path, files)?;
        } else if file_type.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

fn cmd_commit(args: &[OsString]) -> AnyResult<()> {
    if args.len() < 3 {
        return Err("usage: colorcode commit <color> -m <message>".into());
    }
    let color = color_os_arg(&args[0])?;
    let mut message = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].to_str() {
            Some("-m") | Some("--message") => {
                i += 1;
                let Some(value) = args.get(i) else {
                    return Err("missing commit message after -m".into());
                };
                let Some(value) = value.to_str() else {
                    return Err("commit message must be valid UTF-8".into());
                };
                message = Some(value.to_string());
            }
            Some(other) => return Err(format!("unexpected commit argument `{other}`").into()),
            None => return Err("commit arguments must be valid UTF-8".into()),
        }
        i += 1;
    }
    let Some(message) = message else {
        return Err("commit requires -m <message>".into());
    };

    let repo = repo_root()?;
    let patch = generate_patch(&repo, &color, PatchStyle::GitApply)?;
    if patch.trim().is_empty() {
        return Err(format!("no tracked changes for `{color}`").into());
    }

    let backup_dir = repo
        .join(".colorcode")
        .join("tmp")
        .join(format!("commit-{}", std::process::id()));
    if backup_dir.exists() {
        fs::remove_dir_all(&backup_dir)?;
    }
    fs::create_dir_all(&backup_dir)?;
    let backup = backup_dirty_files(&repo, &backup_dir)?;

    let result = perform_commit(&repo, &backup_dir, &color, &message, &patch);
    if result.is_err() {
        let _ = run_git(&repo, &["checkout", "HEAD", "--", "."]);
        let _ = run_git(&repo, &["clean", "-fd"]);
    }
    let restore_result = restore_backup(&repo, &backup);
    let cleanup_result = fs::remove_dir_all(&backup_dir);

    match (result, restore_result, cleanup_result) {
        (Err(err), _, _) => Err(err),
        (Ok(_), Err(err), _) => Err(err),
        (Ok(_), Ok(_), Err(err)) => {
            Err(format!("commit succeeded but cleanup failed: {err}").into())
        }
        (Ok(_), Ok(_), Ok(_)) => Ok(()),
    }
}

fn perform_commit(
    repo: &Path,
    backup_dir: &Path,
    color: &str,
    message: &str,
    patch: &str,
) -> AnyResult<()> {
    let patch_file = backup_dir.join("agent.patch");
    fs::write(&patch_file, patch)?;

    run_git(repo, &["checkout", "HEAD", "--", "."])?;
    run_git(repo, &["clean", "-fd"])?;

    let apply = Command::new("git")
        .arg("-C")
        .arg(repo)
        .arg("apply")
        .arg(&patch_file)
        .output()?;
    if !apply.status.success() {
        let p0_patch = generate_patch(repo, color, PatchStyle::PatchP0)?;
        run_patch_p0(repo, &p0_patch).map_err(|fallback| {
            format!(
                "git apply failed:\n{}\npatch fallback failed:\n{}",
                command_error("git apply", &apply),
                fallback
            )
        })?;
    }

    run_git(repo, &["add", "-A"])?;
    let author = format!("colorcode-{color} <{color}@colorcode.local>");
    let commit = Command::new("git")
        .arg("-C")
        .arg(repo)
        .arg("commit")
        .arg(format!("--author={author}"))
        .arg("-m")
        .arg(message)
        .output()?;
    if !commit.status.success() {
        return Err(command_error("git commit", &commit).into());
    }
    io::stdout().write_all(&commit.stdout)?;
    io::stderr().write_all(&commit.stderr)?;
    Ok(())
}

fn run_patch_p0(repo: &Path, patch: &str) -> AnyResult<()> {
    let mut child = Command::new("patch")
        .current_dir(repo)
        .arg("-p0")
        .arg("-N")
        .arg("--fuzz=3")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .as_mut()
        .ok_or("failed to open patch stdin")?
        .write_all(patch.as_bytes())?;
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(command_error("patch -p0", &output).into());
    }
    Ok(())
}

fn backup_dirty_files(repo: &Path, backup_dir: &Path) -> AnyResult<Vec<BackupEntry>> {
    let mut paths = BTreeSet::new();
    for path in git_nul_paths(repo, &["diff", "--name-only", "-z", "HEAD", "--"])? {
        if should_backup_path(&path) {
            paths.insert(path);
        }
    }
    for path in git_nul_paths(repo, &["ls-files", "--others", "--exclude-standard", "-z"])? {
        if should_backup_path(&path) {
            paths.insert(path);
        }
    }

    let files_root = backup_dir.join("files");
    let mut entries = Vec::new();
    for rel in paths {
        let abs = repo.join(&rel);
        match fs::symlink_metadata(&abs) {
            Ok(meta) if meta.file_type().is_symlink() => {
                entries.push(BackupEntry {
                    rel,
                    kind: BackupKind::Symlink {
                        target: fs::read_link(abs)?,
                    },
                });
            }
            Ok(meta) if meta.file_type().is_file() => {
                let backup = files_root.join(&rel);
                if let Some(parent) = backup.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(&abs, &backup)?;
                entries.push(BackupEntry {
                    rel,
                    kind: BackupKind::File {
                        backup,
                        mode: meta.permissions().mode(),
                    },
                });
            }
            Ok(_) => return Err(format!("cannot back up non-file path {}", rel.display()).into()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => entries.push(BackupEntry {
                rel,
                kind: BackupKind::Deleted,
            }),
            Err(err) => return Err(err.into()),
        }
    }
    Ok(entries)
}

fn restore_backup(repo: &Path, backup: &[BackupEntry]) -> AnyResult<()> {
    for entry in backup {
        let dest = repo.join(&entry.rel);
        match &entry.kind {
            BackupKind::File { backup, mode } => {
                remove_path_if_exists(&dest)?;
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(backup, &dest)?;
                fs::set_permissions(&dest, fs::Permissions::from_mode(*mode))?;
            }
            BackupKind::Symlink { target } => {
                remove_path_if_exists(&dest)?;
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)?;
                }
                symlink(target, &dest)?;
            }
            BackupKind::Deleted => {
                remove_path_if_exists(&dest)?;
            }
        }
    }
    Ok(())
}

fn remove_path_if_exists(path: &Path) -> AnyResult<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_dir() => fs::remove_dir_all(path)?,
        Ok(_) => fs::remove_file(path)?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

fn should_backup_path(path: &Path) -> bool {
    let mut components = path.components();
    !matches!(
        components.next().map(|component| component.as_os_str().to_string_lossy()),
        Some(name) if name == ".colorcode" || name == ".git"
    )
}

fn git_nul_paths(repo: &Path, args: &[&str]) -> AnyResult<Vec<PathBuf>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(command_error("git", &output).into());
    }
    let mut paths = Vec::new();
    for chunk in output.stdout.split(|byte| *byte == 0) {
        if chunk.is_empty() {
            continue;
        }
        #[cfg(unix)]
        paths.push(PathBuf::from(OsString::from_vec(chunk.to_vec())));
        #[cfg(not(unix))]
        paths.push(PathBuf::from(String::from_utf8(chunk.to_vec())?));
    }
    Ok(paths)
}

fn run_git(repo: &Path, args: &[&str]) -> AnyResult<()> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(command_error("git", &output).into());
    }
    Ok(())
}

fn cmd_reset(color: Option<String>) -> AnyResult<()> {
    let repo = repo_root()?;
    let root = repo.join(".colorcode");
    if let Some(color) = color {
        let target = root.join(color);
        if target.exists() {
            fs::remove_dir_all(target)?;
        }
        return Ok(());
    }
    if !root.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

fn command_error(command: &str, output: &std::process::Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut message = format!("`{command}` exited with {}", output.status);
    if !stdout.trim().is_empty() {
        message.push_str("\nstdout:\n");
        message.push_str(stdout.trim_end());
    }
    if !stderr.trim().is_empty() {
        message.push_str("\nstderr:\n");
        message.push_str(stderr.trim_end());
    }
    message
}
