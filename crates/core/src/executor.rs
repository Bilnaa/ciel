use anyhow::{anyhow, bail, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;
use walkdir::WalkDir;

#[derive(Debug, Clone)]
pub struct Executor {
    root: PathBuf,
    /// Extra folders the workspace is allowed to touch, besides its root (T3 Code's
    /// trackedFolders). Absolute paths only.
    extra_roots: Vec<PathBuf>,
    read_only: bool,
    no_exec: bool,
}

impl Executor {
    pub fn new(root: PathBuf, read_only: bool, no_exec: bool) -> Result<Self> {
        let canonical = std::fs::canonicalize(&root)?;
        Ok(Self {
            root: canonical,
            extra_roots: Vec::new(),
            read_only,
            no_exec,
        })
    }

    /// Replace the linked folders. Paths that do not exist (or live inside the root) are
    /// ignored; the caller may pass whatever the hub/stored state says.
    pub fn set_extra_roots(&mut self, folders: &[String]) {
        self.extra_roots = folders
            .iter()
            .filter_map(|f| std::fs::canonicalize(f).ok())
            .filter(|p| *p != self.root && !p.starts_with(&self.root))
            .collect();
        self.extra_roots.sort();
        self.extra_roots.dedup();
    }

    /// The linked folders, as absolute paths.
    pub fn extra_roots(&self) -> Vec<String> {
        self.extra_roots
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect()
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn is_no_exec(&self) -> bool {
        self.no_exec
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn safe_path(&self, rel: &str) -> Result<PathBuf> {
        let req = Path::new(rel);
        if req.is_absolute() {
            return self.resolve_linked(req);
        }
        let mut candidate = self.root.clone();
        for comp in req.components() {
            match comp {
                Component::CurDir => {}
                Component::Normal(part) => candidate.push(part),
                Component::ParentDir => {
                    if !candidate.pop() || !candidate.starts_with(&self.root) {
                        bail!("path escapes workspace root: {rel}");
                    }
                }
                _ => bail!("invalid path component in: {rel}"),
            }
        }
        if candidate.exists() {
            let canon = std::fs::canonicalize(&candidate)?;
            if !canon.starts_with(&self.root) {
                bail!("symlink escapes workspace root: {rel}");
            }
            return Ok(canon);
        }
        if !candidate.starts_with(&self.root) {
            bail!("path escapes workspace root: {rel}");
        }
        Ok(candidate)
    }

    /// An absolute path is accepted only when it resolves inside the workspace root or one
    /// of its linked folders (symlinks followed). A path that does not exist yet (a file
    /// about to be written) is checked through its parent directory.
    fn resolve_linked(&self, req: &Path) -> Result<PathBuf> {
        if let Ok(canon) = std::fs::canonicalize(req) {
            return self.ensure_tracked(canon, req);
        }
        let parent = req
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| anyhow!("invalid path: {}", req.display()))?;
        let canon_parent = std::fs::canonicalize(parent).map_err(|_| {
            anyhow!(
                "path outside the workspace and its linked folders: {}",
                req.display()
            )
        })?;
        self.ensure_tracked(canon_parent.clone(), req)?;
        let name = req
            .file_name()
            .ok_or_else(|| anyhow!("invalid path: {}", req.display()))?;
        Ok(canon_parent.join(name))
    }

    fn ensure_tracked(&self, canon: PathBuf, original: &Path) -> Result<PathBuf> {
        let inside =
            canon.starts_with(&self.root) || self.extra_roots.iter().any(|r| canon.starts_with(r));
        if inside {
            Ok(canon)
        } else {
            bail!(
                "path outside the workspace and its linked folders: {}",
                original.display()
            )
        }
    }

    pub async fn execute(&self, op: &str, args: &Value) -> Result<Value> {
        match op {
            "ls" => self.op_ls(args),
            "repos" => self.op_repos(),
            "read" => self.op_read(args),
            "write" => self.op_write(args),
            "patch" => self.op_patch(args),
            "search" => self.op_search(args),
            "exec" => self.op_exec(args).await,
            "git_diff" => self.op_git_diff(args).await,
            "git_status" => self.op_git_status().await,
            other => bail!("unknown operation: {other}"),
        }
    }

    fn op_ls(&self, args: &Value) -> Result<Value> {
        let rel = args.get("path").and_then(Value::as_str).unwrap_or(".");
        let depth = args
            .get("depth")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .clamp(1, 5) as usize;
        let base = self.safe_path(rel)?;
        let mut entries = Vec::new();
        for entry in WalkDir::new(&base)
            .min_depth(1)
            .max_depth(depth)
            .sort_by_file_name()
        {
            let entry = match entry {
                Ok(e) => e,
                Err(_) => continue,
            };
            let name = entry.file_name().to_string_lossy();
            if name == ".git" || name == "target" || name == "node_modules" {
                continue;
            }
            let rel_path = entry
                .path()
                .strip_prefix(&self.root)
                .unwrap_or(entry.path())
                .to_string_lossy()
                .to_string();
            let kind = if entry.file_type().is_dir() {
                "dir"
            } else {
                "file"
            };
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            entries.push(json!({ "path": rel_path, "type": kind, "size": size }));
            if entries.len() >= 500 {
                break;
            }
        }
        Ok(json!({ "entries": entries }))
    }

    /// Repositories of the workspace, the way T3 Code's folder scan finds them: if the root
    /// is itself a repository it is the only one, otherwise the direct subfolders are listed
    /// with their kind (`git` / `plain`) so nobody has to add them by hand.
    fn op_repos(&self) -> Result<Value> {
        let name_of = |p: &std::path::Path| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default()
        };
        if self.root.join(".git").exists() {
            return Ok(json!({ "repositories": [{
                "name": name_of(&self.root),
                "path": self.root.to_string_lossy(),
                "state": "git",
            }] }));
        }
        let mut repos = Vec::new();
        for entry in std::fs::read_dir(&self.root)?.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            if name.starts_with('.') || name == "node_modules" || name == "target" {
                continue;
            }
            let path = entry.path();
            let state = if path.join(".git").exists() {
                "git"
            } else {
                "plain"
            };
            repos.push(json!({
                "name": name,
                "path": path.to_string_lossy(),
                "state": state,
            }));
        }
        repos.sort_by(|a, b| {
            a["name"]
                .as_str()
                .unwrap_or_default()
                .to_lowercase()
                .cmp(&b["name"].as_str().unwrap_or_default().to_lowercase())
        });
        Ok(json!({ "repositories": repos }))
    }

    fn op_read(&self, args: &Value) -> Result<Value> {
        let rel = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing 'path'"))?;
        let offset = args
            .get("offset")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(200)
            .clamp(1, 2000) as usize;
        let target = self.safe_path(rel)?;
        let text = std::fs::read_to_string(&target)?;
        let lines: Vec<&str> = text.lines().collect();
        let total = lines.len();
        let start = (offset - 1).min(total);
        let end = (start + limit).min(total);
        let numbered: Vec<String> = lines[start..end]
            .iter()
            .enumerate()
            .map(|(i, l)| format!("{}|{}", start + i + 1, l))
            .collect();
        Ok(json!({
            "path": rel,
            "total_lines": total,
            "offset": offset,
            "content": numbered.join("\n")
        }))
    }

    fn op_write(&self, args: &Value) -> Result<Value> {
        if self.read_only {
            bail!("workspace is read-only");
        }
        let rel = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing 'path'"))?;
        let content = args
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing 'content'"))?;
        let target = self.safe_path(rel)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, content)?;
        Ok(json!({ "path": rel, "bytes": content.len() }))
    }

    fn op_patch(&self, args: &Value) -> Result<Value> {
        if self.read_only {
            bail!("workspace is read-only");
        }
        let rel = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing 'path'"))?;
        let old_string = args
            .get("old_string")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing 'old_string'"))?;
        let new_string = args
            .get("new_string")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing 'new_string'"))?;
        let replace_all = args
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let target = self.safe_path(rel)?;
        let raw = std::fs::read_to_string(&target)?;
        let count = raw.matches(old_string).count();
        if count == 0 {
            bail!("old_string not found in {rel}");
        }
        if count > 1 && !replace_all {
            bail!("old_string matched {count} times in {rel}; set replace_all=true or provide more context");
        }
        let updated = if replace_all {
            raw.replace(old_string, new_string)
        } else {
            raw.replacen(old_string, new_string, 1)
        };
        std::fs::write(&target, &updated)?;
        Ok(json!({ "path": rel, "replacements": if replace_all { count } else { 1 } }))
    }

    fn op_search(&self, args: &Value) -> Result<Value> {
        let pattern = args
            .get("pattern")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing 'pattern'"))?;
        let rel = args.get("path").and_then(Value::as_str).unwrap_or(".");
        let base = self.safe_path(rel)?;
        let re = Regex::new(pattern)?;
        let mut matches = Vec::new();
        for entry in WalkDir::new(&base).into_iter().filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            name != ".git" && name != "target" && name != "node_modules"
        }) {
            let entry = match entry {
                Ok(e) if e.file_type().is_file() => e,
                _ => continue,
            };
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let rel_path = entry
                .path()
                .strip_prefix(&self.root)
                .unwrap_or(entry.path())
                .to_string_lossy()
                .to_string();
            for (idx, line) in text.lines().enumerate() {
                if re.is_match(line) {
                    matches.push(json!({
                        "path": rel_path,
                        "line": idx + 1,
                        "content": line.chars().take(240).collect::<String>()
                    }));
                    if matches.len() >= 100 {
                        return Ok(json!({ "matches": matches, "truncated": true }));
                    }
                }
            }
        }
        Ok(json!({ "matches": matches, "truncated": false }))
    }

    async fn op_exec(&self, args: &Value) -> Result<Value> {
        if self.no_exec {
            bail!("command execution is disabled for this workspace");
        }
        let command = args
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing 'command'"))?;
        let cwd_rel = args.get("cwd").and_then(Value::as_str).unwrap_or(".");
        let timeout_s = args
            .get("timeout")
            .and_then(Value::as_u64)
            .unwrap_or(60)
            .clamp(1, 600);
        let cwd = self.safe_path(cwd_rel)?;

        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", command]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-lc", command]);
            c
        };
        cmd.current_dir(cwd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);

        let child = cmd.stdin(Stdio::null()).spawn()?;
        #[cfg(unix)]
        let mut group = KillGroup(child.id());
        let waited =
            tokio::time::timeout(Duration::from_secs(timeout_s), child.wait_with_output()).await;
        let Ok(output) = waited else {
            bail!("command timed out after {timeout_s}s");
        };
        // Over: what it left in the background on purpose may stay.
        #[cfg(unix)]
        group.0.take();
        let output = output?;

        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        Ok(json!({
            "exit_code": output.status.code().unwrap_or(-1),
            "stdout": stdout,
            "stderr": stderr
        }))
    }

    async fn op_git_diff(&self, args: &Value) -> Result<Value> {
        let staged = args.get("staged").and_then(Value::as_bool).unwrap_or(false);
        let mut cmd = Command::new("git");
        cmd.current_dir(&self.root).arg("diff");
        if staged {
            cmd.arg("--staged");
        }
        let out = cmd.output().await?;
        Ok(json!({
            "exit_code": out.status.code().unwrap_or(-1),
            "diff": String::from_utf8_lossy(&out.stdout).to_string(),
            "stderr": String::from_utf8_lossy(&out.stderr).to_string()
        }))
    }

    async fn op_git_status(&self) -> Result<Value> {
        let out = Command::new("git")
            .current_dir(&self.root)
            .args(["status", "--short"])
            .output()
            .await?;
        Ok(json!({
            "exit_code": out.status.code().unwrap_or(-1),
            "status": String::from_utf8_lossy(&out.stdout).to_string()
        }))
    }
}

/// Kills a command's process group when dropped, on a timeout or an unmount. The shell dies with
/// `kill_on_drop`; what it started has to go too, or it keeps changing files.
#[cfg(unix)]
struct KillGroup(Option<u32>);

#[cfg(unix)]
impl Drop for KillGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", "--", &format!("-{pid}")])
                .stderr(Stdio::null())
                .status();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A command that timed out is reported as failed, so nothing it started may go on.
    #[cfg(unix)]
    #[tokio::test]
    async fn timed_out_command_stops_its_children() {
        let dir = std::env::temp_dir().join(format!("ciel-kill-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let exec = Executor::new(dir.clone(), false, false).unwrap();
        let args = json!({"command": "(sleep 2; touch late.txt) & wait", "timeout": 1});
        assert!(exec.execute("exec", &args).await.is_err());
        tokio::time::sleep(Duration::from_millis(1800)).await;
        assert!(!dir.join("late.txt").exists());
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn test_executor_roundtrip() {
        let dir = std::env::temp_dir().join(format!("ciel-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let exec = Executor::new(dir.clone(), false, false).unwrap();

        assert!(exec.safe_path("../outside").is_err());
        assert!(exec.safe_path("/etc/passwd").is_err());

        exec.execute(
            "write",
            &json!({"path": "hello.txt", "content": "hello world\n"}),
        )
        .await
        .unwrap();
        exec.execute(
            "patch",
            &json!({"path": "hello.txt", "old_string": "world", "new_string": "hermes"}),
        )
        .await
        .unwrap();
        let read = exec
            .execute("read", &json!({"path": "hello.txt"}))
            .await
            .unwrap();
        assert!(read["content"].as_str().unwrap().contains("hello hermes"));

        let search = exec
            .execute("search", &json!({"pattern": "hermes"}))
            .await
            .unwrap();
        assert_eq!(search["matches"].as_array().unwrap().len(), 1);

        let out = exec
            .execute("exec", &json!({"command": "echo ok"}))
            .await
            .unwrap();
        assert_eq!(out["exit_code"], 0);
        assert!(out["stdout"].as_str().unwrap().contains("ok"));

        std::fs::remove_dir_all(&dir).ok();
    }
    /// A linked folder (T3's trackedFolders) is reachable by absolute path; everything
    /// else stays off-limits.
    #[tokio::test]
    async fn test_linked_folder_access() {
        let base = std::env::temp_dir().join(format!("hd-linked-{}", uuid::Uuid::new_v4()));
        let root = base.join("root");
        let linked = base.join("linked");
        let outside = base.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&linked).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(linked.join("notes.md"), "linked content\n").unwrap();
        std::fs::write(outside.join("secret.txt"), "nope\n").unwrap();

        let mut exec = Executor::new(root.clone(), false, false).unwrap();
        // Before linking, the absolute path is refused.
        assert!(exec
            .execute(
                "read",
                &json!({"path": linked.join("notes.md").to_string_lossy()})
            )
            .await
            .is_err());

        exec.set_extra_roots(&[linked.to_string_lossy().to_string()]);

        let read = exec
            .execute(
                "read",
                &json!({"path": linked.join("notes.md").to_string_lossy()}),
            )
            .await
            .unwrap();
        assert!(read["content"].as_str().unwrap().contains("linked content"));

        // Writing a new file and running inside the linked folder work too.
        exec.execute(
            "write",
            &json!({"path": linked.join("new.txt").to_string_lossy(), "content": "ok\n"}),
        )
        .await
        .unwrap();
        let out = exec
            .execute(
                "exec",
                &json!({"command": "cat new.txt", "cwd": linked.to_string_lossy()}),
            )
            .await
            .unwrap();
        assert!(out["stdout"].as_str().unwrap().contains("ok"));

        // Outside stays refused, and the root still works relatively.
        assert!(exec
            .execute(
                "read",
                &json!({"path": outside.join("secret.txt").to_string_lossy()}),
            )
            .await
            .is_err());
        assert!(exec
            .execute("read", &json!({"path": "../outside/secret.txt"}))
            .await
            .is_err());
        exec.execute("write", &json!({"path": "in-root.txt", "content": "x"}))
            .await
            .unwrap();

        // A folder that does not exist is silently ignored.
        let mut exec2 = Executor::new(root.clone(), false, false).unwrap();
        exec2.set_extra_roots(&[base.join("ghost").to_string_lossy().to_string()]);
        assert!(exec2.extra_roots().is_empty());

        std::fs::remove_dir_all(&base).ok();
    }
    /// `repos` lists what the workspace root contains the way T3 Code's folder scan does.
    #[tokio::test]
    async fn test_repos_scan() {
        let base = std::env::temp_dir().join(format!("hd-repos-{}", uuid::Uuid::new_v4()));
        let root = base.join("workspace");
        std::fs::create_dir_all(root.join("servers/backend/.git")).unwrap();
        std::fs::create_dir_all(root.join("landing")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/x")).unwrap();
        std::fs::write(root.join("README.md"), "doc\n").unwrap();

        let exec = Executor::new(root.clone(), false, false).unwrap();
        let out = exec.execute("repos", &json!({})).await.unwrap();
        let names: Vec<(&str, &str)> = out["repositories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["name"].as_str().unwrap(), r["state"].as_str().unwrap()))
            .collect();
        assert_eq!(names, vec![("landing", "plain"), ("servers", "plain")]);

        // A root that is itself a repository is the only entry.
        let bare = base.join("single");
        std::fs::create_dir_all(bare.join(".git")).unwrap();
        std::fs::create_dir_all(bare.join("src")).unwrap();
        let exec = Executor::new(bare.clone(), false, false).unwrap();
        let out = exec.execute("repos", &json!({})).await.unwrap();
        let repos = out["repositories"].as_array().unwrap();
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0]["state"], "git");
        assert_eq!(repos[0]["name"], "single");

        std::fs::remove_dir_all(&base).ok();
    }
}
