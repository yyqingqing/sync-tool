import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import type {
  AppConfig,
  LogEntry,
  ManagedPathTarget,
  RepoInspection,
  RepoStatusSnapshot,
  RuntimeInfo,
} from "./types";

export function getRepoSnapshots(): Promise<RepoStatusSnapshot[]> {
  return invoke<RepoStatusSnapshot[]>("get_repo_snapshots");
}

export function getAppConfig(): Promise<AppConfig> {
  return invoke<AppConfig>("get_app_config");
}

export function getRuntimeInfo(): Promise<RuntimeInfo> {
  return invoke<RuntimeInfo>("get_runtime_info");
}

export function saveAppConfig(config: AppConfig): Promise<AppConfig> {
  return invoke<AppConfig>("save_app_config", { config });
}

export function reloadConfigFromDisk(): Promise<AppConfig> {
  return invoke<AppConfig>("reload_config_from_disk");
}

export function inspectRepoPath(path: string): Promise<RepoInspection> {
  return invoke<RepoInspection>("inspect_repo_path", { path });
}

export function syncAll(): Promise<void> {
  return invoke<void>("sync_all");
}

export function syncRepo(name: string): Promise<void> {
  return invoke<void>("sync_repo", { name });
}

export function setRepoPaused(name: string, paused: boolean): Promise<void> {
  return invoke<void>("set_repo_paused", { name, paused });
}

export function setAllPaused(paused: boolean): Promise<void> {
  return invoke<void>("set_all_paused", { paused });
}

export function getRecentLogs(limit = 300): Promise<LogEntry[]> {
  return invoke<LogEntry[]>("get_recent_logs", { limit });
}

export function openManagedPath(target: ManagedPathTarget): Promise<void> {
  return invoke<void>("open_managed_path", { target });
}

export function getAutostartEnabled(): Promise<boolean> {
  return invoke<boolean>("get_autostart_enabled");
}

export function setAutostartEnabled(enabled: boolean): Promise<boolean> {
  return invoke<boolean>("set_autostart_enabled", { enabled });
}

export function sendTestNotification(): Promise<void> {
  return invoke<void>("send_test_notification");
}

/** Open native Windows directory picker dialog for selecting a local Git repository folder. */
export async function pickRepoDirectory(): Promise<string | null> {
  const selected = await open({
    directory: true,
    multiple: false,
    title: "选择本地 Git 仓库目录",
  });
  if (typeof selected === "string" && selected.trim().length > 0) {
    return selected;
  }
  return null;
}
