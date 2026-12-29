export type CommitStrategy = "session" | "scheduled" | "assist";

export type ConflictStrategy = "backup_branch" | "pause";

export type RepoStatusKind =
  | "synced"
  | "dirty"
  | "syncing"
  | "offline_pending"
  | "conflict"
  | "fuse_tripped"
  | "not_ready"
  | "paused"
  | "error";

export interface RepoStatusSnapshot {
  name: string;
  path: string;
  remote: string;
  branch: string;
  strategy: CommitStrategy;
  strategy_label: string;
  status: RepoStatusKind;
  paused: boolean;
  detail: string;
  last_sync_at: string | null;
}

export interface RepoInspection {
  path_exists: boolean;
  is_git_repo: boolean;
  current_branch: string | null;
  detached_head: boolean;
  remotes: string[];
  has_user_name: boolean;
  has_user_email: boolean;
}

export interface GeneralConfig {
  poll_interval_seconds: number;
  git_timeout_seconds: number;
  sync_on_lock: boolean;
  sync_on_sleep_or_shutdown: boolean;
  pull_on_unlock_or_wake: boolean;
  machine_name: string | null;
  git_path: string | null;
  commit_message_template: string | null;
  include_commit_body: boolean;
  catch_up_missed_schedule: boolean;
  notifications_enabled: boolean;
}

export interface SafetyConfig {
  max_file_size_mb: number;
  max_delete_count_per_commit: number;
  ignore_patterns: string[];
}

export interface RepoConfig {
  name: string;
  path: string;
  remote: string;
  branch: string;
  strategy: CommitStrategy;
  idle_commit_minutes: number;
  max_session_minutes: number;
  schedule_times: string[];
  remind_dirty_minutes: number;
  conflict_strategy: ConflictStrategy;
  commit_message_template: string | null;
}

export interface AppConfig {
  general: GeneralConfig;
  safety: SafetyConfig;
  repos: RepoConfig[];
}

export interface LogEntry {
  timestamp: string;
  level: string;
  target: string;
  message: string;
}

export interface RuntimeInfo {
  config_path: string;
  state_path: string;
  log_dir: string;
  effective_machine_name: string;
  app_version: string;
}

export type ManagedPathTarget =
  | { kind: "config_file" }
  | { kind: "config_dir" }
  | { kind: "log_dir" }
  | { kind: "repo_dir"; name: string };

export interface ApiError {
  code: string;
  message: string;
}
