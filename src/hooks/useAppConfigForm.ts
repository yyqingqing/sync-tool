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

/** Mirrors Rust `sanitize_branch_token` so live commit previews match actual commits. */
export function sanitizeMachineName(input: string): string {
  const cleaned = input.replace(/[^a-zA-Z0-9_-]/g, "-").replace(/^-+|-+$/g, "");
  return cleaned.length > 0 ? cleaned : "PC";
}

function normalizeIgnorePatterns(patterns: string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of patterns) {
    const trimmed = raw.trim();
    if (!trimmed || trimmed === "*") continue;
    const key = trimmed.toLowerCase();
    if (!seen.has(key)) {
      seen.add(key);
      out.push(trimmed);
    }
  }
  return out;
}

export function useAppConfigForm(
  savedConfig: AppConfig | null,
  onSave: (nextConfig: AppConfig, successMsg?: string) => Promise<boolean>,
) {
  const [general, setGeneral] = useState<GeneralConfig | null>(null);
  const [safety, setSafety] = useState<SafetyConfig | null>(null);
  const [saving, setSaving] = useState(false);

  const isDirty = useMemo(() => {
    if (!savedConfig || !general || !safety) return false;
    return (
      JSON.stringify(savedConfig.general) !== JSON.stringify(general) ||
      JSON.stringify(savedConfig.safety) !== JSON.stringify(safety)
    );
  }, [savedConfig, general, safety]);

  const isDirtyRef = useRef(false);
  useEffect(() => {
    isDirtyRef.current = isDirty;
  }, [isDirty]);

  const initializedRef = useRef(false);
  useEffect(() => {
    if (!savedConfig) return;
    // Sync on initial load or when the user has no unsaved edits.
    if (!initializedRef.current || !isDirtyRef.current) {
      initializedRef.current = true;
      setGeneral(savedConfig.general);
      setSafety(savedConfig.safety);
    }
  }, [savedConfig]);

  const validationError = useMemo(() => {
    if (!general || !safety) return null;
    if (
      !Number.isSafeInteger(general.poll_interval_seconds) ||
      general.poll_interval_seconds < 30 ||
      general.poll_interval_seconds > 86400
    ) {
      return "后台巡检间隔必须为 30 ~ 86400 之间的整数（秒）";
    }
    if (
      !Number.isSafeInteger(general.git_timeout_seconds) ||
      general.git_timeout_seconds < 5 ||
      general.git_timeout_seconds > 600
    ) {
      return "Git 命令超时时间必须为 5 ~ 600 之间的整数（秒）";
    }
    if (
      !Number.isSafeInteger(safety.max_file_size_mb) ||
      safety.max_file_size_mb < 1 ||
      safety.max_file_size_mb > 10240
    ) {
      return "单文件大小熔断阈值必须为 1 ~ 10240 之间的整数（MB）";
    }
    if (
      !Number.isSafeInteger(safety.max_delete_count_per_commit) ||
      safety.max_delete_count_per_commit < 0 ||
      safety.max_delete_count_per_commit > 100000
    ) {
      return "单次最大删除文件数必须为 0 ~ 100000 之间的整数";
    }
    return null;
  }, [general, safety]);

  const updateGeneral = useCallback((patch: Partial<GeneralConfig>) => {
    setGeneral((prev) => (prev ? { ...prev, ...patch } : prev));
  }, []);

  const updateSafety = useCallback((patch: Partial<SafetyConfig>) => {
    setSafety((prev) => (prev ? { ...prev, ...patch } : prev));
  }, []);

  const resetTo = useCallback((cfg: AppConfig) => {
    initializedRef.current = true;
    isDirtyRef.current = false;
    setGeneral(cfg.general);
    setSafety(cfg.safety);
  }, []);

  const discard = useCallback(() => {
    if (!savedConfig) return;
    resetTo(savedConfig);
  }, [savedConfig, resetTo]);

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
    const normalizedSafety: SafetyConfig = {
      ...safety,
      ignore_patterns: normalizeIgnorePatterns(safety.ignore_patterns),
    };
    setSaving(true);
    try {
      const ok = await onSave(
        {
          general: normalizedGeneral,
          safety: normalizedSafety,
          repos: savedConfig.repos,
        },
        "全局与安全设置已保存并热重载生效",
      );
      if (ok) {
        isDirtyRef.current = false;
        setGeneral(normalizedGeneral);
        setSafety(normalizedSafety);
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
    resetTo,
    save,
  };
}
