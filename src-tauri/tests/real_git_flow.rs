use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sync_tool::app::config::RepoConfig;
use sync_tool::app::sync_service::{SyncContext, execute_linear_sync};
use sync_tool::domain::model::{CommitStrategy, ConflictStrategy, RepoStatusKind};
use sync_tool::domain::ports::GitPort;
use sync_tool::domain::safety::SafetyRules;
use sync_tool::domain::strategy::ClockSnapshot;
use sync_tool::infra::git_cli::GitCliAdapter;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempWorkspace {
    root: PathBuf,
}

impl TempWorkspace {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "sync-tool-real-git-{label}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("create temp workspace");
        Self { root }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn git_cmd(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "core.quotepath=false"])
        .args(args)
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {:?} failed in {}:\nstdout: {}\nstderr: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn init_bare_remote(path: &Path) {
    fs::create_dir_all(path).expect("create bare dir");
    git_cmd(path, &["init", "--bare", "-b", "main"]);
}

fn apply_isolated_test_git_config(repo_dir: &Path, user_name: &str, user_email: &str) {
    let empty_hooks = repo_dir.join(".git").join("sync-tool-empty-hooks");
    let _ = fs::create_dir_all(&empty_hooks);
    let hooks_str = empty_hooks.to_string_lossy().to_string();
    git_cmd(repo_dir, &["config", "--local", "user.name", user_name]);
    git_cmd(repo_dir, &["config", "--local", "user.email", user_email]);
    git_cmd(repo_dir, &["config", "--local", "commit.gpgsign", "false"]);
    git_cmd(repo_dir, &["config", "--local", "tag.gpgsign", "false"]);
    git_cmd(repo_dir, &["config", "--local", "core.autocrlf", "false"]);
    git_cmd(
        repo_dir,
        &["config", "--local", "core.hooksPath", &hooks_str],
    );
}

fn init_local_repo(path: &Path, remote_path: &Path, user_name: &str, user_email: &str) {
    fs::create_dir_all(path).expect("create local dir");
    git_cmd(path, &["init", "-b", "main"]);
    apply_isolated_test_git_config(path, user_name, user_email);
    let remote_str = remote_path.to_string_lossy().to_string();
    git_cmd(path, &["remote", "add", "origin", &remote_str]);
}

fn clone_local_repo(remote_path: &Path, dst: &Path, user_name: &str, user_email: &str) {
    let parent = dst.parent().expect("clone parent");
    let remote_str = remote_path.to_string_lossy().to_string();
    let dst_str = dst.to_string_lossy().to_string();
    git_cmd(
        parent,
        &[
            "-c",
            "core.autocrlf=false",
            "clone",
            "-b",
            "main",
            &remote_str,
            &dst_str,
        ],
    );
    apply_isolated_test_git_config(dst, user_name, user_email);
}

fn make_repo_cfg(name: &str, path: &Path) -> RepoConfig {
    RepoConfig {
        name: name.into(),
        path: path.to_path_buf(),
        remote: "origin".into(),
        branch: "main".into(),
        strategy: CommitStrategy::Session,
        idle_commit_minutes: 25,
        max_session_minutes: 120,
        schedule_times: vec![],
        remind_dirty_minutes: 60,
        conflict_strategy: ConflictStrategy::BackupBranch,
        commit_message_template: None,
    }
}

fn make_clock() -> ClockSnapshot {
    ClockSnapshot {
        now: Instant::now(),
        year: 2026,
        month: 12,
        day: 29,
        hour: 21,
        minute: 15,
        second: 0,
    }
}

#[test]
fn real_git_first_push_chinese_spaces_and_rename_with_template() {
    let ws = TempWorkspace::new("first-push");
    let remote = ws.path("remote.git");
    let local = ws.path("device-a");
    init_bare_remote(&remote);
    init_local_repo(&local, &remote, "Alice", "alice@example.com");

    let inspection = GitCliAdapter::inspect_path(&local, Duration::from_secs(15), None)
        .expect("inspect succeeds");
    assert!(inspection.path_exists);
    assert!(inspection.is_git_repo);
    assert_eq!(inspection.current_branch.as_deref(), Some("main"));
    assert!(!inspection.detached_head);
    assert_eq!(inspection.remotes, vec!["origin"]);
    assert!(inspection.has_user_name);
    assert!(inspection.has_user_email);

    let note_dir = local.join("第一章 笔记");
    fs::create_dir_all(&note_dir).expect("create subdir");
    fs::write(note_dir.join("架构 设计.md"), "# 初始架构\n").expect("write chinese note");

    let adapter = GitCliAdapter::new(&local, Duration::from_secs(15));
    let repo_cfg = make_repo_cfg("notes", &local);
    let safety = SafetyRules {
        max_file_size_mb: 50,
        max_delete_count_per_commit: 10,
    };

    let ctx = SyncContext {
        repo: &repo_cfg,
        safety: &safety,
        machine_name: "DeviceA",
        commit_template: Some("sync({{host}}): {{date}} {{summary}}"),
        include_commit_body: true,
        clock: make_clock(),
        allow_auto_commit: true,
    };

    let first_outcome = execute_linear_sync(&adapter, &ctx);
    assert_eq!(first_outcome.status, RepoStatusKind::Synced);
    assert!(first_outcome.committed);
    assert!(
        adapter
            .remote_branch_exists("origin", "main")
            .expect("remote branch exists after first push")
    );

    // Rename the Chinese spaced file and sync again.
    git_cmd(
        &local,
        &[
            "mv",
            "第一章 笔记/架构 设计.md",
            "第一章 笔记/新架构 终版.md",
        ],
    );
    let rename_outcome = execute_linear_sync(&adapter, &ctx);
    assert_eq!(rename_outcome.status, RepoStatusKind::Synced);
    assert!(rename_outcome.committed);

    let latest_msg = git_cmd(&local, &["log", "-1", "--format=%B"]);
    assert!(
        latest_msg.contains("sync(DeviceA): 2026-12-29"),
        "unexpected commit message: {latest_msg}"
    );
    assert!(
        latest_msg.contains("第一章 笔记/新架构 终版.md"),
        "expected unescaped chinese path in commit message: {latest_msg}"
    );
}

#[test]
fn real_git_dual_device_linear_ff_and_rebase_without_merge_commits() {
    let ws = TempWorkspace::new("dual-linear");
    let remote = ws.path("remote.git");
    let dev_a = ws.path("device-a");
    let dev_b = ws.path("device-b");

    init_bare_remote(&remote);
    init_local_repo(&dev_a, &remote, "Alice", "alice@example.com");
    fs::write(dev_a.join("索引.md"), "# 初始目录\n").expect("write seed");

    let safety = SafetyRules {
        max_file_size_mb: 50,
        max_delete_count_per_commit: 10,
    };
    let adapter_a = GitCliAdapter::new(&dev_a, Duration::from_secs(15));
    let cfg_a = make_repo_cfg("notes", &dev_a);

    let seed = execute_linear_sync(
        &adapter_a,
        &SyncContext {
            repo: &cfg_a,
            safety: &safety,
            machine_name: "DeviceA",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: true,
        },
    );
    assert_eq!(seed.status, RepoStatusKind::Synced);

    clone_local_repo(&remote, &dev_b, "Bob", "bob@example.com");
    let adapter_b = GitCliAdapter::new(&dev_b, Duration::from_secs(15));
    let cfg_b = make_repo_cfg("notes", &dev_b);

    // Device A pushes a new note; Device B fast-forward pulls it.
    fs::write(dev_a.join("设备A笔记.md"), "来自 A\n").expect("write A1");
    let out_a1 = execute_linear_sync(
        &adapter_a,
        &SyncContext {
            repo: &cfg_a,
            safety: &safety,
            machine_name: "DeviceA",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: true,
        },
    );
    assert_eq!(out_a1.status, RepoStatusKind::Synced);

    let out_b_ff = execute_linear_sync(
        &adapter_b,
        &SyncContext {
            repo: &cfg_b,
            safety: &safety,
            machine_name: "DeviceB",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: false,
        },
    );
    assert_eq!(out_b_ff.status, RepoStatusKind::Synced);
    assert!(dev_b.join("设备A笔记.md").exists());

    // Diverge cleanly on two different files: A commits & pushes, then B commits & linearly rebases.
    fs::write(dev_a.join("A2.md"), "A2\n").expect("write A2");
    let out_a2 = execute_linear_sync(
        &adapter_a,
        &SyncContext {
            repo: &cfg_a,
            safety: &safety,
            machine_name: "DeviceA",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: true,
        },
    );
    assert_eq!(out_a2.status, RepoStatusKind::Synced);

    fs::write(dev_b.join("B2.md"), "B2\n").expect("write B2");
    let out_b2 = execute_linear_sync(
        &adapter_b,
        &SyncContext {
            repo: &cfg_b,
            safety: &safety,
            machine_name: "DeviceB",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: true,
        },
    );
    assert_eq!(out_b2.status, RepoStatusKind::Synced);
    assert!(dev_b.join("A2.md").exists());
    assert!(dev_b.join("B2.md").exists());

    // Strictly linear history: zero merge commits.
    let merge_count = git_cmd(&dev_b, &["rev-list", "--merges", "--count", "HEAD"]);
    assert_eq!(merge_count.trim(), "0");
}

#[test]
fn real_git_same_line_conflict_aborts_cleanly_and_pushes_backup_branch() {
    let ws = TempWorkspace::new("conflict");
    let remote = ws.path("remote.git");
    let dev_a = ws.path("device-a");
    let dev_b = ws.path("device-b");

    init_bare_remote(&remote);
    init_local_repo(&dev_a, &remote, "Alice", "alice@example.com");
    fs::write(dev_a.join("共享笔记.md"), "第一行原文\n").expect("write shared");

    let safety = SafetyRules {
        max_file_size_mb: 50,
        max_delete_count_per_commit: 10,
    };
    let adapter_a = GitCliAdapter::new(&dev_a, Duration::from_secs(15));
    let cfg_a = make_repo_cfg("notes", &dev_a);

    assert_eq!(
        execute_linear_sync(
            &adapter_a,
            &SyncContext {
                repo: &cfg_a,
                safety: &safety,
                machine_name: "DeviceA",
                commit_template: None,
                include_commit_body: true,
                clock: make_clock(),
                allow_auto_commit: true,
            },
        )
        .status,
        RepoStatusKind::Synced
    );

    clone_local_repo(&remote, &dev_b, "Bob", "bob@example.com");
    let adapter_b = GitCliAdapter::new(&dev_b, Duration::from_secs(15));
    let cfg_b = make_repo_cfg("notes", &dev_b);

    // Both devices modify the same line differently.
    fs::write(dev_a.join("共享笔记.md"), "第一行被设备A修改\n").expect("edit A");
    assert_eq!(
        execute_linear_sync(
            &adapter_a,
            &SyncContext {
                repo: &cfg_a,
                safety: &safety,
                machine_name: "DeviceA",
                commit_template: None,
                include_commit_body: true,
                clock: make_clock(),
                allow_auto_commit: true,
            },
        )
        .status,
        RepoStatusKind::Synced
    );

    fs::write(dev_b.join("共享笔记.md"), "第一行被设备B修改\n").expect("edit B");
    let conflict_out = execute_linear_sync(
        &adapter_b,
        &SyncContext {
            repo: &cfg_b,
            safety: &safety,
            machine_name: "DeviceB",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: true,
        },
    );

    assert_eq!(conflict_out.status, RepoStatusKind::Conflict);
    assert!(conflict_out.should_pause);
    assert!(!adapter_b.is_in_broken_git_state());

    let content_b = fs::read_to_string(dev_b.join("共享笔记.md")).expect("read file B");
    assert!(
        !content_b.contains("<<<<<<<"),
        "conflict markers must never be left in working tree"
    );
    assert_eq!(content_b.trim(), "第一行被设备B修改");

    let remote_heads = git_cmd(
        &remote,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    );
    let backup_branch = remote_heads
        .lines()
        .find(|b| b.starts_with("conflict/DeviceB-"))
        .expect("expected conflict backup branch on remote");
    let suffix = backup_branch.rsplit('-').next().expect("short sha suffix");
    assert_eq!(
        suffix.len(),
        7,
        "backup branch should end with 7-char short SHA: {backup_branch}"
    );
    assert!(
        suffix.bytes().all(|b| b.is_ascii_hexdigit()),
        "expected hex short SHA suffix in {backup_branch}"
    );
}

#[test]
fn real_git_not_ready_guards_and_file_size_fuse() {
    let ws = TempWorkspace::new("guards");
    let remote = ws.path("remote.git");
    let local = ws.path("device-a");

    init_bare_remote(&remote);
    init_local_repo(&local, &remote, "Alice", "alice@example.com");
    fs::write(local.join("init.md"), "seed\n").expect("write init");

    let adapter = GitCliAdapter::new(&local, Duration::from_secs(15));
    let cfg = make_repo_cfg("notes", &local);
    let tight_safety = SafetyRules {
        max_file_size_mb: 1,
        max_delete_count_per_commit: 10,
    };

    assert_eq!(
        execute_linear_sync(
            &adapter,
            &SyncContext {
                repo: &cfg,
                safety: &tight_safety,
                machine_name: "DeviceA",
                commit_template: None,
                include_commit_body: true,
                clock: make_clock(),
                allow_auto_commit: true,
            },
        )
        .status,
        RepoStatusKind::Synced
    );

    // 1. Switch to `dev` branch -> must return NotReady and NEVER checkout `main`.
    git_cmd(&local, &["checkout", "-b", "dev"]);
    let wrong_branch_out = execute_linear_sync(
        &adapter,
        &SyncContext {
            repo: &cfg,
            safety: &tight_safety,
            machine_name: "DeviceA",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: true,
        },
    );
    assert_eq!(wrong_branch_out.status, RepoStatusKind::NotReady);
    assert_eq!(
        git_cmd(&local, &["symbolic-ref", "--short", "HEAD"]).trim(),
        "dev"
    );

    // 2. Detached HEAD -> NotReady.
    git_cmd(&local, &["checkout", "--detach", "HEAD"]);
    let detached_out = execute_linear_sync(
        &adapter,
        &SyncContext {
            repo: &cfg,
            safety: &tight_safety,
            machine_name: "DeviceA",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: false,
        },
    );
    assert_eq!(detached_out.status, RepoStatusKind::NotReady);

    // 3. Switch back to `main`, clear local user.name -> NotReady.
    git_cmd(&local, &["checkout", "main"]);
    git_cmd(&local, &["config", "--local", "user.name", ""]);
    let no_id_out = execute_linear_sync(
        &adapter,
        &SyncContext {
            repo: &cfg,
            safety: &tight_safety,
            machine_name: "DeviceA",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: true,
        },
    );
    assert_eq!(no_id_out.status, RepoStatusKind::NotReady);

    // 4. Restore identity, drop a 2 MB binary file -> FuseTripped & paused without committing.
    git_cmd(&local, &["config", "--local", "user.name", "Alice"]);
    fs::write(local.join("huge.bin"), vec![0u8; 2 * 1024 * 1024]).expect("write 2MB file");
    let fuse_out = execute_linear_sync(
        &adapter,
        &SyncContext {
            repo: &cfg,
            safety: &tight_safety,
            machine_name: "DeviceA",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: true,
        },
    );
    assert_eq!(fuse_out.status, RepoStatusKind::FuseTripped);
    assert!(fuse_out.should_pause);
    assert!(!fuse_out.committed);
}

#[test]
fn real_git_offline_commit_then_reconnect_pushes_linearly_without_duplicate_commit() {
    let ws = TempWorkspace::new("offline-reconnect");
    let remote = ws.path("remote.git");
    let remote_offline = ws.path("remote-offline.git");
    let local = ws.path("device-a");

    init_bare_remote(&remote);
    init_local_repo(&local, &remote, "Alice", "alice@example.com");

    let cfg = make_repo_cfg("notes", &local);
    let safety = SafetyRules {
        max_file_size_mb: 50,
        max_delete_count_per_commit: 10,
    };
    let adapter = GitCliAdapter::new(&local, Duration::from_secs(15));

    // Initial commit & push while online.
    fs::write(local.join("base.md"), "initial\n").expect("write base");
    let init_out = execute_linear_sync(
        &adapter,
        &SyncContext {
            repo: &cfg,
            safety: &safety,
            machine_name: "DeviceA",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: true,
        },
    );
    assert_eq!(init_out.status, RepoStatusKind::Synced);
    assert!(init_out.committed);

    // Simulate network outage by temporarily moving the bare remote away.
    fs::rename(&remote, &remote_offline).expect("move remote offline");
    fs::write(local.join("offline-note.md"), "written while offline\n").expect("write offline");

    let offline_out = execute_linear_sync(
        &adapter,
        &SyncContext {
            repo: &cfg,
            safety: &safety,
            machine_name: "DeviceA",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: true,
        },
    );
    assert_eq!(offline_out.status, RepoStatusKind::OfflinePending);
    assert!(offline_out.committed);
    assert!(offline_out.working_tree_clean);

    // Restore remote and run background poll (no new auto-commit needed).
    fs::rename(&remote_offline, &remote).expect("restore remote");
    let reconnect_out = execute_linear_sync(
        &adapter,
        &SyncContext {
            repo: &cfg,
            safety: &safety,
            machine_name: "DeviceA",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: false,
        },
    );
    assert_eq!(reconnect_out.status, RepoStatusKind::Synced);
    assert!(!reconnect_out.committed);

    let remote_commits = git_cmd(&remote, &["rev-list", "--count", "refs/heads/main"]);
    assert_eq!(remote_commits.trim(), "2");
    let merges = git_cmd(&remote, &["rev-list", "--merges", "refs/heads/main"]);
    assert!(merges.trim().is_empty());
}

#[test]
fn real_git_unborn_local_fast_forwards_from_existing_remote() {
    let ws = TempWorkspace::new("unborn-ff");
    let remote = ws.path("remote.git");
    let dev_a = ws.path("device-a");
    let dev_b = ws.path("device-b");

    init_bare_remote(&remote);
    init_local_repo(&dev_a, &remote, "Alice", "alice@example.com");
    fs::write(dev_a.join("welcome.md"), "hello from remote\n").expect("write welcome");

    let safety = SafetyRules {
        max_file_size_mb: 50,
        max_delete_count_per_commit: 10,
    };
    let adapter_a = GitCliAdapter::new(&dev_a, Duration::from_secs(15));
    let cfg_a = make_repo_cfg("notes", &dev_a);
    assert_eq!(
        execute_linear_sync(
            &adapter_a,
            &SyncContext {
                repo: &cfg_a,
                safety: &safety,
                machine_name: "DeviceA",
                commit_template: None,
                include_commit_body: true,
                clock: make_clock(),
                allow_auto_commit: true,
            },
        )
        .status,
        RepoStatusKind::Synced
    );

    // Device B has an initialized unborn `main` pointing to the remote with 0 local commits.
    init_local_repo(&dev_b, &remote, "Bob", "bob@example.com");
    let adapter_b = GitCliAdapter::new(&dev_b, Duration::from_secs(15));
    let cfg_b = make_repo_cfg("notes", &dev_b);
    let out_b = execute_linear_sync(
        &adapter_b,
        &SyncContext {
            repo: &cfg_b,
            safety: &safety,
            machine_name: "DeviceB",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: false,
        },
    );
    assert_eq!(out_b.status, RepoStatusKind::Synced);
    assert!(dev_b.join("welcome.md").exists());
}

#[test]
fn real_git_rejects_subdirectory_and_bare_repo_in_inspect() {
    let ws = TempWorkspace::new("toplevel-guard");
    let remote = ws.path("remote.git");
    let local = ws.path("monorepo");
    let sub = local.join("notes-subdir");

    init_bare_remote(&remote);
    init_local_repo(&local, &remote, "Alice", "alice@example.com");
    fs::create_dir_all(&sub).expect("create subdir");

    let root_info = GitCliAdapter::new(&local, Duration::from_secs(15))
        .inspect()
        .expect("inspect root");
    assert!(root_info.is_git_repo);

    let sub_info = GitCliAdapter::new(&sub, Duration::from_secs(15))
        .inspect()
        .expect("inspect subdir");
    assert!(
        !sub_info.is_git_repo,
        "subdirectory of parent repo must not be accepted as a standalone repo"
    );

    let bare_info = GitCliAdapter::new(&remote, Duration::from_secs(15))
        .inspect()
        .expect("inspect bare");
    assert!(
        !bare_info.is_git_repo,
        "bare repository must not be accepted as a working-tree repo"
    );
}

#[test]
fn real_git_stash_conflict_unmerged_index_never_auto_commits() {
    let ws = TempWorkspace::new("stash-uu");
    let remote = ws.path("remote.git");
    let local = ws.path("device-a");

    init_bare_remote(&remote);
    init_local_repo(&local, &remote, "Alice", "alice@example.com");
    fs::write(local.join("shared.md"), "line 1\n").expect("write base");

    let adapter = GitCliAdapter::new(&local, Duration::from_secs(15));
    let cfg = make_repo_cfg("notes", &local);
    let safety = SafetyRules {
        max_file_size_mb: 50,
        max_delete_count_per_commit: 10,
    };
    assert_eq!(
        execute_linear_sync(
            &adapter,
            &SyncContext {
                repo: &cfg,
                safety: &safety,
                machine_name: "DeviceA",
                commit_template: None,
                include_commit_body: true,
                clock: make_clock(),
                allow_auto_commit: true,
            },
        )
        .status,
        RepoStatusKind::Synced
    );

    // Create a stash conflict (`UU` unmerged index entry with NO MERGE_HEAD / REBASE_HEAD).
    fs::write(local.join("shared.md"), "stash edit\n").expect("write stash edit");
    git_cmd(&local, &["stash", "push", "-m", "wip"]);
    fs::write(local.join("shared.md"), "committed edit\n").expect("write committed edit");
    git_cmd(&local, &["add", "-A"]);
    git_cmd(&local, &["commit", "-m", "commit conflicting line"]);
    let _ = Command::new("git")
        .current_dir(&local)
        .args(["stash", "pop"])
        .output();

    assert!(
        !adapter.is_in_broken_git_state(),
        "stash conflict creates no *_HEAD marker; unmerged index parser must catch it"
    );
    let commits_before = git_cmd(&local, &["rev-list", "--count", "HEAD"]);

    let outcome = execute_linear_sync(
        &adapter,
        &SyncContext {
            repo: &cfg,
            safety: &safety,
            machine_name: "DeviceA",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: true,
        },
    );
    assert_eq!(outcome.status, RepoStatusKind::Conflict);
    assert!(!outcome.committed);
    assert_eq!(
        git_cmd(&local, &["rev-list", "--count", "HEAD"]),
        commits_before,
        "conflict markers must never be auto-committed"
    );
}

#[test]
fn real_git_stage_all_skips_empty_diff_and_commits_via_stdin() {
    let ws = TempWorkspace::new("stdin-empty");
    let remote = ws.path("remote.git");
    let local = ws.path("device-a");

    init_bare_remote(&remote);
    init_local_repo(&local, &remote, "Alice", "alice@example.com");

    let adapter = GitCliAdapter::new(&local, Duration::from_secs(15));
    // First commit via stdin with multiline Unicode message.
    fs::write(local.join("first.md"), "hello\n").expect("write first");
    let created = adapter
        .stage_all_and_commit("sync: 新增 first.md\n\n新增:\n- first.md\n- 引号 \"test\" & 换行")
        .expect("initial stdin commit");
    assert!(created);

    // Calling stage_all_and_commit when working tree is clean must return Ok(false), not error.
    let empty_again = adapter
        .stage_all_and_commit("sync: should not happen")
        .expect("empty staged diff returns Ok(false)");
    assert!(!empty_again);

    let msg = git_cmd(&local, &["log", "-1", "--pretty=%B"]);
    assert!(msg.contains("引号 \"test\" & 换行"));
    let count = git_cmd(&local, &["rev-list", "--count", "HEAD"]);
    assert_eq!(count.trim(), "1");
}

#[test]
fn real_git_assist_mode_never_auto_commits_and_pushes_manual_commit() {
    let ws = TempWorkspace::new("assist-mode");
    let remote = ws.path("remote.git");
    let local = ws.path("device-a");

    init_bare_remote(&remote);
    init_local_repo(&local, &remote, "Alice", "alice@example.com");
    fs::write(local.join("lib.rs"), "pub fn v1() {}\n").expect("write v1");
    git_cmd(&local, &["add", "-A"]);
    git_cmd(&local, &["commit", "-m", "initial manual commit"]);
    git_cmd(&local, &["push", "-u", "origin", "main"]);

    let adapter = GitCliAdapter::new(&local, Duration::from_secs(15));
    let mut cfg = make_repo_cfg("code", &local);
    cfg.strategy = CommitStrategy::Assist;
    let safety = SafetyRules {
        max_file_size_mb: 50,
        max_delete_count_per_commit: 10,
    };

    // Uncommitted edit under assist mode (`allow_auto_commit = false`) must NEVER be auto-committed.
    fs::write(local.join("lib.rs"), "pub fn v2() {}\n").expect("edit v2");
    let dirty_out = execute_linear_sync(
        &adapter,
        &SyncContext {
            repo: &cfg,
            safety: &safety,
            machine_name: "DeviceA",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: false,
        },
    );
    assert_eq!(dirty_out.status, RepoStatusKind::Dirty);
    assert!(!dirty_out.committed);
    assert_eq!(
        git_cmd(&local, &["rev-list", "--count", "HEAD"]).trim(),
        "1"
    );

    // Once user commits manually, assist sync pushes cleanly to remote.
    git_cmd(&local, &["add", "-A"]);
    git_cmd(&local, &["commit", "-m", "feat: add v2"]);
    let push_out = execute_linear_sync(
        &adapter,
        &SyncContext {
            repo: &cfg,
            safety: &safety,
            machine_name: "DeviceA",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: false,
        },
    );
    assert_eq!(push_out.status, RepoStatusKind::Synced);
    assert!(!push_out.committed);
    assert_eq!(
        git_cmd(&remote, &["rev-list", "--count", "refs/heads/main"]).trim(),
        "2"
    );
}

#[test]
fn real_git_mass_deletion_fuse_trips_and_preserves_working_tree() {
    let ws = TempWorkspace::new("mass-delete");
    let remote = ws.path("remote.git");
    let local = ws.path("device-a");

    init_bare_remote(&remote);
    init_local_repo(&local, &remote, "Alice", "alice@example.com");
    for i in 1..=4 {
        fs::write(local.join(format!("doc-{i}.md")), format!("content {i}\n")).expect("write doc");
    }

    let adapter = GitCliAdapter::new(&local, Duration::from_secs(15));
    let cfg = make_repo_cfg("notes", &local);
    let strict_safety = SafetyRules {
        max_file_size_mb: 50,
        max_delete_count_per_commit: 2,
    };

    assert_eq!(
        execute_linear_sync(
            &adapter,
            &SyncContext {
                repo: &cfg,
                safety: &strict_safety,
                machine_name: "DeviceA",
                commit_template: None,
                include_commit_body: true,
                clock: make_clock(),
                allow_auto_commit: true,
            },
        )
        .status,
        RepoStatusKind::Synced
    );

    // Delete 3 files (> limit 2) -> must trip safety fuse, pause, and NOT commit or push deletions.
    for i in 1..=3 {
        fs::remove_file(local.join(format!("doc-{i}.md"))).expect("remove doc");
    }
    let fuse_out = execute_linear_sync(
        &adapter,
        &SyncContext {
            repo: &cfg,
            safety: &strict_safety,
            machine_name: "DeviceA",
            commit_template: None,
            include_commit_body: true,
            clock: make_clock(),
            allow_auto_commit: true,
        },
    );
    assert_eq!(fuse_out.status, RepoStatusKind::FuseTripped);
    assert!(fuse_out.should_pause);
    assert!(!fuse_out.committed);
    assert_eq!(
        git_cmd(&remote, &["rev-list", "--count", "refs/heads/main"]).trim(),
        "1"
    );
}
