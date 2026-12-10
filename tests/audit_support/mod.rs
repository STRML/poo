//! Isolated CLI fixtures shared by the audit failure matrix.
#![allow(dead_code)]

use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

pub struct Sandbox {
    pub root: PathBuf,
    pub home: PathBuf,
    pub state: PathBuf,
    pub repo: PathBuf,
    pub dev: PathBuf,
}

impl Sandbox {
    pub fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("poo-audit-{}-{name}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let home = root.join("home");
        let dev = home.join("dev");
        let repo = dev.join("repo");
        let state = root.join("poo/state");
        for dir in [
            &dev,
            &state,
            &root.join("poo/config"),
            &root.join("tmp"),
            &root.join("bin"),
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(
            root.join("poo/config/config.toml"),
            r#"
roots = ["~/dev"]
[scan]
min_item_bytes = 1
hot_minutes = 0
landed_idle_hours = 0
worktree_idle_hours = 0
[hooks]
notify = false
[backup]
auto_prune_days = 2
[[schedule]]
id = "nightly"
plan = "stale"
every = "1d"
notify = false
[[schedule]]
id = "guard"
plan = "emergency"
every = "15m"
when_free_below = "100%"
target_free = "100%"
notify = false
"#,
        )
        .unwrap();
        Self {
            root,
            home,
            state,
            repo,
            dev,
        }
    }

    pub fn cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_poo"));
        let path = std::env::var_os("PATH").unwrap();
        let path = std::env::join_paths(
            std::iter::once(self.root.join("bin")).chain(std::env::split_paths(&path)),
        )
        .unwrap();
        cmd.env("PATH", path);
        cmd.current_dir(&self.home)
            .env("HOME", &self.home)
            .env("POO_HOME", self.root.join("poo"))
            .env("TMPDIR", self.root.join("tmp"))
            .env("POO_CLEAN_ONLY_UNDER", &self.home)
            .env("POO_ISOLATED", "1")
            .env("POO_NO_GH", "1")
            .env("POO_NO_TELEMETRY", "1")
            .env("POO_NO_UPDATE_CHECK", "1")
            .env_remove("POO_CONFIG_DIR")
            .env_remove("POO_STATE_DIR")
            .env_remove("POO_CORE_DIR")
            .env_remove("POO_READ_ONLY");
        cmd
    }

    pub fn json(&self, args: &[&str]) -> Value {
        let out = self.cmd().args(args).arg("--json").output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{args:?}: {}", describe(&out));
        output_json(&out)
    }

    pub fn scan(&self) {
        self.json(&["scan", "--root", self.dev.to_str().unwrap()]);
    }

    pub fn wrap_git(&self, script: &str) {
        let path = self.root.join("bin/git");
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    pub fn item(&self, path: &Path) -> Value {
        let report = self.json(&["ls", "-n", "0"]);
        report["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["path"] == json!(path))
            .unwrap_or_else(|| panic!("{path:?} missing from {report}"))
            .clone()
    }

    pub fn clean(&self, item: &Value, force: bool) -> Value {
        let mut args = vec!["clean", item["id"].as_str().unwrap(), "--yes"];
        if force {
            args.push("--include-in-use");
        }
        self.json(&args)
    }

    pub fn history(&self) -> Vec<Value> {
        self.json(&["history", "--all"])["history"]
            .as_array()
            .unwrap()
            .clone()
    }

    pub fn snapshots(&self) -> Vec<(String, Value)> {
        fs::read_dir(self.state.join("runs"))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let run = serde_json::from_slice(&fs::read(entry.path()).unwrap()).unwrap();
                (entry.file_name().into_string().unwrap(), run)
            })
            .collect()
    }

    pub fn init_repo(&self, remote: bool) {
        fs::create_dir(&self.repo).unwrap();
        self.git(&self.repo, &["init", "-q"]);
        self.commit(&self.repo, "base.txt");
        if remote {
            self.git(
                &self.repo,
                &[
                    "remote",
                    "add",
                    "origin",
                    self.root.join("remote.git").to_str().unwrap(),
                ],
            );
            self.remote_ref("main", "HEAD");
            self.git(
                &self.repo,
                &[
                    "symbolic-ref",
                    "refs/remotes/origin/HEAD",
                    "refs/remotes/origin/main",
                ],
            );
        }
    }

    pub fn remote_ref(&self, branch: &str, head: &str) {
        self.git(
            &self.repo,
            &["update-ref", &format!("refs/remotes/origin/{branch}"), head],
        );
    }

    pub fn worktree(&self) -> PathBuf {
        let parent = self.dev.join(".claude/worktrees");
        fs::create_dir_all(&parent).unwrap();
        let wt = parent.join("feature");
        self.git(
            &self.repo,
            &[
                "worktree",
                "add",
                "-qb",
                "feature",
                wt.to_str().unwrap(),
                "main",
            ],
        );
        wt
    }

    pub fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=poo test",
                "-c",
                "user.email=poo@example.invalid",
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .env("HOME", &self.home)
            .env("POO_HOME", self.root.join("poo"))
            .env("TMPDIR", self.root.join("tmp"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", describe(&out));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    pub fn commit(&self, dir: &Path, name: &str) -> String {
        fs::write(dir.join(name), vec![b'x'; 8192]).unwrap();
        self.git(dir, &["add", "--", name]);
        self.git(dir, &["commit", "-qm", name]);
        self.git(dir, &["rev-parse", "HEAD"])
    }

    pub fn squash(&self, head: &str) {
        self.git(&self.repo, &["merge", "--squash", head]);
        self.git(&self.repo, &["commit", "-qm", "squashed feature"]);
        self.remote_ref("main", "HEAD");
    }

    pub fn build(&self, project: &Path) -> PathBuf {
        fs::create_dir_all(project).unwrap();
        if !project.join("package.json").exists() {
            fs::write(project.join("package.json"), "{}").unwrap();
        }
        let build = project.join("node_modules");
        fs::create_dir(&build).unwrap();
        fs::write(build.join("blob"), vec![b'x'; 65536]).unwrap();
        for path in [
            project,
            &build,
            &build.join("blob"),
            &project.join("package.json"),
        ] {
            age(path, 45);
        }
        build
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // Every clean spawns the detached `poo gc` reaper (src/delete.rs), which can still be
        // writing state here. `poo gc` waits for a reaper already at work; then retry the
        // removal instead of panicking in drop. Best effort: a late reaper can recreate the root.
        let _ = self.cmd().arg("gc").output();
        for _ in 0..20 {
            if fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        eprintln!("left temp sandbox behind: {}", self.root.display());
    }
}

pub fn age(path: &Path, days: u64) {
    let when = SystemTime::now() - Duration::from_secs(days * 86400);
    fs::File::open(path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_accessed(when).set_modified(when))
        .unwrap();
}

pub fn describe(out: &Output) -> String {
    format!(
        "{}\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

pub fn output_json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", describe(out)))
}
