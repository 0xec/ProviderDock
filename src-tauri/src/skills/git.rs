//! Git helpers used by install, update, and update checks.

use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_GIT_OUTPUT_BYTES: u64 = 1024 * 1024;

pub(super) fn run_git(args: &[&str], timeout_secs: u64) -> (bool, String, String) {
    use std::io::Read;
    let mut cmd = Command::new("git");
    cmd.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.symlinks=false",
        "-c",
        "http.followRedirects=false",
        "-c",
        "submodule.recurse=false",
    ])
    .args(args)
    .env("GIT_CONFIG_NOSYSTEM", "1")
    .env(
        "GIT_CONFIG_GLOBAL",
        if cfg!(windows) { "NUL" } else { "/dev/null" },
    )
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GCM_INTERACTIVE", "never")
    .env("GIT_ALLOW_PROTOCOL", "https:http:git");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = match cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return (false, String::new(), e.to_string()),
    };

    // Drain stdout and stderr concurrently with a hard size cap to prevent OOM and pipe deadlocks.
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stdout_pipe {
            let _ = p.take(MAX_GIT_OUTPUT_BYTES).read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stderr_pipe {
            let _ = p.take(MAX_GIT_OUTPUT_BYTES).read_to_end(&mut buf);
        }
        buf
    });

    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) => {
                if start.elapsed().as_secs() >= timeout_secs {
                    #[cfg(unix)]
                    {
                        let pid = child.id();
                        let _ = Command::new("/bin/kill")
                            .args(["-KILL", &format!("-{pid}")])
                            .status();
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    // Detach reader threads instead of blocking indefinitely if a grandchild held a pipe open.
                    drop(stdout_handle);
                    drop(stderr_handle);
                    return (false, String::new(), "git command timed out".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => break Err(e),
        }
    };
    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    let stderr_bytes = stderr_handle.join().unwrap_or_default();
    match status {
        Ok(st) => (
            st.success(),
            String::from_utf8_lossy(&stdout_bytes).trim().to_string(),
            String::from_utf8_lossy(&stderr_bytes).trim().to_string(),
        ),
        Err(e) => (false, String::new(), e.to_string()),
    }
}

pub(super) fn has_no_symlink_components(root: &Path, target: &Path) -> bool {
    let Ok(rel) = target.strip_prefix(root) else {
        return false;
    };
    let mut cur = root.to_path_buf();
    if cur
        .symlink_metadata()
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(true)
    {
        return false;
    }
    for comp in rel.components() {
        if matches!(comp, std::path::Component::CurDir) {
            continue;
        }
        cur.push(comp);
        match cur.symlink_metadata() {
            Ok(m) if !m.file_type().is_symlink() => {}
            _ => return false,
        }
    }
    true
}

fn has_regular_skill_md(dir: &Path) -> bool {
    for name in ["SKILL.md", "skill.md"] {
        if let Ok(m) = dir.join(name).symlink_metadata() {
            if m.file_type().is_file() {
                return true;
            }
        }
    }
    false
}

pub(super) fn find_skill_subpath(repo_dir: &Path, skill_id: &str) -> String {
    let candidates = [
        format!("skills/{}", skill_id),
        format!(".agents/skills/{}", skill_id),
        format!(".claude/skills/{}", skill_id),
        skill_id.to_string(),
        ".".to_string(),
    ];
    for rel in candidates.iter() {
        let dir = if rel == "." {
            repo_dir.to_path_buf()
        } else {
            repo_dir.join(rel)
        };
        if has_no_symlink_components(repo_dir, &dir) && has_regular_skill_md(&dir) {
            return rel.clone();
        }
    }
    // Search recursively. The depth cap keeps a hostile repo (tens of thousands
    // of nested directories) from exhausting the stack and aborting the whole
    // process; legitimate skills never nest anywhere near this deep.
    const MAX_WALK_DEPTH: usize = 32;
    fn walk(dir: &Path, skill_id: &str, depth: usize) -> Option<PathBuf> {
        if depth > MAX_WALK_DEPTH {
            return None;
        }
        let entries = std::fs::read_dir(dir).ok()?;
        for e in entries.flatten() {
            let ft = match e.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let p = e.path();
            if p.file_name().map(|n| n == ".git").unwrap_or(false) {
                continue;
            }
            if p.file_name()
                .map(|n| n.to_string_lossy() == skill_id)
                .unwrap_or(false)
                && has_regular_skill_md(&p)
            {
                return Some(p);
            }
            if let Some(f) = walk(&p, skill_id, depth + 1) {
                return Some(f);
            }
        }
        None
    }
    if let Some(found) = walk(repo_dir, skill_id, 0) {
        if let Ok(rel) = found.strip_prefix(repo_dir) {
            return rel.to_string_lossy().replace('\\', "/");
        }
    }
    String::new()
}

pub(super) fn resolve_remote_head(repo_dir: &Path) -> String {
    for args in [
        vec![
            "-C",
            &*repo_dir.to_string_lossy().to_string(),
            "rev-parse",
            "@{u}",
        ],
        vec![
            "-C",
            &*repo_dir.to_string_lossy().to_string(),
            "rev-parse",
            "origin/HEAD",
        ],
        vec![
            "-C",
            &*repo_dir.to_string_lossy().to_string(),
            "rev-parse",
            "origin/main",
        ],
        vec![
            "-C",
            &*repo_dir.to_string_lossy().to_string(),
            "rev-parse",
            "origin/master",
        ],
    ] {
        let (ok, out, _) = run_git(&args, 15);
        if ok && !out.is_empty() {
            return out;
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::run_git;

    #[test]
    fn git_allow_protocol_permits_https_http_git_and_blocks_file() {
        for url in [
            "https://127.0.0.1:1/repo.git",
            "http://127.0.0.1:1/repo.git",
            "git://127.0.0.1:1/repo.git",
        ] {
            let (ok, _out, err) = run_git(&["ls-remote", "--", url], 5);
            assert!(!ok);
            assert!(
                !err.contains("not allowed"),
                "expected protocol to be allowed for {url}, got: {err}"
            );
        }
        let (ok, _out, err) = run_git(&["ls-remote", "--", "file:///nonexistent"], 5);
        assert!(!ok);
        assert!(
            err.contains("not allowed"),
            "expected file protocol to be blocked, got: {err}"
        );
    }
}
