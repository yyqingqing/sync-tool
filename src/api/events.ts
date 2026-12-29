import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { AppConfig, RepoStatusSnapshot } from "./types";

export const EVENT_SNAPSHOTS_UPDATED = "sync://snapshots-updated";
export const EVENT_CONFIG_RELOADED = "sync://config-reloaded";

export function onSnapshotsUpdated(
  handler: (snapshots: RepoStatusSnapshot[]) => void,
): Promise<UnlistenFn> {
  return listen<RepoStatusSnapshot[]>(EVENT_SNAPSHOTS_UPDATED, (event) => {
    handler(event.payload);
  });
}

export function onConfigReloaded(handler: (config: AppConfig) => void): Promise<UnlistenFn> {
  return listen<AppConfig>(EVENT_CONFIG_RELOADED, (event) => {
    handler(event.payload);
  });
}
