//! Git helpers used by install, update, and update checks.

use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) fn run_git(args: &[&str], timeout_secs: u64) -> (bool, String, String) {
    use std::io::Read;
    let mut cmd = Command::new("git");
    cmd.args(args);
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

    // Drain stdout and stderr concurrently to avoid pipe-buffer deadlock.
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = stdout_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = stderr_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) => {
                if start.elapsed().as_secs() >= timeout_secs {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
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
        if dir.join("SKILL.md").exists() || dir.join("skill.md").exists() {
            return rel.clone();
        }
    }
    // Search recursively.
    fn walk(dir: &Path, skill_id: &str) -> Option<PathBuf> {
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
                && (p.join("SKILL.md").exists() || p.join("skill.md").exists())
            {
                return Some(p);
            }
            if let Some(f) = walk(&p, skill_id) {
                return Some(f);
            }
        }
        None
    }
    if let Some(found) = walk(repo_dir, skill_id) {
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
