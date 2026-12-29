import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { AppConfig, GeneralConfig, SafetyConfig } from "@/api/types";

export const DEFAULT_IGNORE_PATTERNS = [
  ".git",
  "Thumbs.db",
  "desktop.ini",
  "*.tmp",
  "~$*",
  ".DS_Store",
];

export function useAppConfigForm(
  savedConfig: AppConfig | null,
  onSave: (nextConfig: AppConfig, successMsg?: string) => Promise<boolean>,
) {
  const [general, setGeneral] = useState<GeneralConfig | null>(null);
  const [safety, setSafety] = useState<SafetyConfig | null>(null);
  const [saving, setSaving] = useState(false);
  const forceSyncRef = useRef(true);

  const isDirty = useMemo(() => {
    if (!savedConfig || !general || !safety) return false;
    return (
      JSON.stringify(savedConfig.general) !== JSON.stringify(general) ||
      JSON.stringify(savedConfig.safety) !== JSON.stringify(safety)
    );
  }, [savedConfig, general, safety]);

  const isDirtyRef = useRef(false);
  isDirtyRef.current = isDirty;

  useEffect(() => {
    if (!savedConfig) return;
    // Preserve unsaved user edits when background config reloads occur, unless explicitly synced.
    if (!isDirtyRef.current || forceSyncRef.current) {
      setGeneral(savedConfig.general);
      setSafety(savedConfig.safety);
      forceSyncRef.current = false;
    }
  }, [savedConfig]);

  const validationError = useMemo(() => {
    if (!general || !safety) return null;
    if (!Number.isInteger(general.poll_interval_seconds) || general.poll_interval_seconds < 30) {
      return "后台巡检间隔必须为不小于 30 的整数（秒）";
    }
    if (!Number.isInteger(general.git_timeout_seconds) || general.git_timeout_seconds < 5) {
      return "Git 命令超时时间必须为不小于 5 的整数（秒）";
    }
    if (!Number.isInteger(safety.max_file_size_mb) || safety.max_file_size_mb < 1) {
      return "单文件大小熔断阈值必须为大于 0 的整数（MB）";
    }
    if (
      !Number.isInteger(safety.max_delete_count_per_commit) ||
      safety.max_delete_count_per_commit < 0
    ) {
      return "单次最大删除文件数必须为非负整数";
    }
    return null;
  }, [general, safety]);

  const updateGeneral = useCallback((patch: Partial<GeneralConfig>) => {
    setGeneral((prev) => (prev ? { ...prev, ...patch } : prev));
  }, []);

  const updateSafety = useCallback((patch: Partial<SafetyConfig>) => {
    setSafety((prev) => (prev ? { ...prev, ...patch } : prev));
  }, []);

  const discard = useCallback(() => {
    if (!savedConfig) return;
    forceSyncRef.current = true;
    setGeneral(savedConfig.general);
    setSafety(savedConfig.safety);
  }, [savedConfig]);

  const requestSyncFromNextReload = useCallback(() => {
    forceSyncRef.current = true;
  }, []);

  const save = useCallback(async () => {
    if (!savedConfig || !general || !safety || validationError) return;
    const normalizedGeneral: GeneralConfig = {
      ...general,
      machine_name: general.machine_name?.trim() ? general.machine_name.trim() : null,
      git_path: general.git_path?.trim() ? general.git_path.trim() : null,
      commit_message_template: general.commit_message_template?.trim()
        ? general.commit_message_template.trim()
        : null,
    };
    setSaving(true);
    try {
      const ok = await onSave(
        {
          general: normalizedGeneral,
          safety,
          repos: savedConfig.repos,
        },
        "全局与安全设置已保存并热重载生效",
      );
      if (ok) {
        forceSyncRef.current = true;
        setGeneral(normalizedGeneral);
      }
    } finally {
      setSaving(false);
    }
  }, [savedConfig, general, safety, validationError, onSave]);

  return {
    general,
    safety,
    isDirty,
    saving,
    validationError,
    updateGeneral,
    updateSafety,
    discard,
    requestSyncFromNextReload,
    save,
  };
}
