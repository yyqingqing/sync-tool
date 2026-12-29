import { useEffect, useRef, useState } from "react";
import type { CommitStrategy, ConflictStrategy, RepoConfig, RepoInspection } from "@/api/types";
import { Button } from "@/components/ui/Button";
import { Modal } from "@/components/ui/Modal";
import { RepoBasicFields } from "./RepoBasicFields";
import {
  createDefaultRepoForm,
  type ExistingRepoRef,
  inferFolderName,
  normalizeScheduleSlots,
  sanitizeInactiveStrategyFields,
  validateRepoForm,
} from "./repoFormSchema";
import { StrategyPicker } from "./StrategyPicker";

interface RepoFormModalProps {
  open: boolean;
  editingRepo: RepoConfig | null;
  existingRepos: ExistingRepoRef[];
  onClose: () => void;
  onPickDirectory: () => Promise<string | null>;
  onInspectPath: (path: string) => Promise<RepoInspection>;
  onSubmit: (repo: RepoConfig, originalName?: string) => Promise<boolean>;
}

export function RepoFormModal({
  open,
  editingRepo,
  existingRepos,
  onClose,
  onPickDirectory,
  onInspectPath,
  onSubmit,
}: RepoFormModalProps) {
  const [form, setForm] = useState<RepoConfig>(createDefaultRepoForm);
  const [inspection, setInspection] = useState<RepoInspection | null>(null);
  const [inspecting, setInspecting] = useState(false);
  const [inspectError, setInspectError] = useState<string | null>(null);
  const [formError, setFormError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const inspectSeqRef = useRef(0);
  const sessionSeqRef = useRef(0);

  useEffect(() => {
    inspectSeqRef.current += 1;
    sessionSeqRef.current += 1;
    if (!open) {
      setInspecting(false);
      return;
    }
    setForm(
      editingRepo
        ? {
            ...editingRepo,
            schedule_times: normalizeScheduleSlots(editingRepo.schedule_times),
          }
        : createDefaultRepoForm(),
    );
    setInspection(null);
    setInspecting(false);
    setInspectError(null);
    setFormError(null);
    return () => {
      inspectSeqRef.current += 1;
      sessionSeqRef.current += 1;
    };
  }, [open, editingRepo]);

  const patchForm = (patch: Partial<RepoConfig>) => {
    if (patch.path !== undefined) {
      inspectSeqRef.current += 1;
      setInspection(null);
      setInspectError(null);
      setInspecting(false);
    }
    setForm((prev) => ({ ...prev, ...patch }));
  };

  const runInspection = async (targetPath: string, autoFill: boolean) => {
    const trimmed = targetPath.trim();
    if (!trimmed) return;
    const seq = ++inspectSeqRef.current;
    setInspecting(true);
    setInspectError(null);
    try {
      const result = await onInspectPath(trimmed);
      if (seq !== inspectSeqRef.current) return;
      setInspection(result);
      if (autoFill && result.is_git_repo) {
        setForm((prev) => ({
          ...prev,
          name: prev.name.trim() ? prev.name : inferFolderName(trimmed),
          remote: result.remotes.includes("origin") ? "origin" : (result.remotes[0] ?? prev.remote),
          branch: result.current_branch ?? prev.branch,
        }));
      }
    } catch (err: unknown) {
      if (seq !== inspectSeqRef.current) return;
      setInspection(null);
      setInspectError(err instanceof Error ? err.message : "探测目录失败");
    } finally {
      if (seq === inspectSeqRef.current) {
        setInspecting(false);
      }
    }
  };

  const handleBrowse = async () => {
    const session = sessionSeqRef.current;
    const picked = await onPickDirectory();
    if (!picked || session !== sessionSeqRef.current) return;
    setForm((prev) => ({
      ...prev,
      path: picked,
      name: prev.name.trim() ? prev.name : inferFolderName(picked),
    }));
    setFormError(null);
    await runInspection(picked, !editingRepo);
  };

  const handleSave = async () => {
    const err = validateRepoForm(form, existingRepos, editingRepo?.name);
    if (err) {
      setFormError(err);
      return;
    }
    const session = sessionSeqRef.current;
    setFormError(null);
    setSubmitting(true);
    try {
      const sanitized = sanitizeInactiveStrategyFields(form, editingRepo);
      const normalized: RepoConfig = {
        ...sanitized,
        name: sanitized.name.trim(),
        path: sanitized.path.trim(),
        remote: sanitized.remote.trim(),
        branch: sanitized.branch.trim(),
        commit_message_template: sanitized.commit_message_template?.trim()
          ? sanitized.commit_message_template.trim()
          : null,
      };
      const ok = await onSubmit(normalized, editingRepo?.name);
      if (ok && session === sessionSeqRef.current) {
        onClose();
      }
    } finally {
      if (session === sessionSeqRef.current) {
        setSubmitting(false);
      }
    }
  };

  return (
    <Modal
      open={open}
      closeDisabled={submitting}
      onClose={onClose}
      title={editingRepo ? `编辑仓库 · ${editingRepo.name}` : "添加受管仓库"}
      subtitle="选择任意本地 Git 仓库目录并指定线性同步策略，保存后即刻热重载生效"
      footer={
        <>
          <Button variant="secondary" onClick={onClose} disabled={submitting}>
            取消
          </Button>
          <Button variant="primary" loading={submitting} onClick={handleSave}>
            {editingRepo ? "保存更改" : "添加并开始同步"}
          </Button>
        </>
      }
    >
      <div className="space-y-4">
        <RepoBasicFields
          form={form}
          inspecting={inspecting}
          inspection={inspection}
          inspectError={inspectError}
          onPatch={patchForm}
          onBrowse={handleBrowse}
          onReinspect={() => runInspection(form.path, !editingRepo)}
        />

        <div className="space-y-2">
          <span className="text-[13.5px] font-medium text-ink">线性提交策略</span>
          <StrategyPicker
            strategy={form.strategy}
            idleCommitMinutes={form.idle_commit_minutes}
            maxSessionMinutes={form.max_session_minutes}
            scheduleTimes={form.schedule_times}
            remindDirtyMinutes={form.remind_dirty_minutes}
            onStrategyChange={(strategy: CommitStrategy) => patchForm({ strategy })}
            onIdleCommitChange={(idle_commit_minutes) => patchForm({ idle_commit_minutes })}
            onMaxSessionChange={(max_session_minutes) => patchForm({ max_session_minutes })}
            onScheduleTimesChange={(schedule_times) => patchForm({ schedule_times })}
            onRemindDirtyChange={(remind_dirty_minutes) => patchForm({ remind_dirty_minutes })}
          />
        </div>

        <div className="grid grid-cols-2 gap-4">
          <label className="block">
            <span className="text-[13px] font-medium text-ink">冲突兜底策略</span>
            <select
              value={form.conflict_strategy}
              onChange={(e) => patchForm({ conflict_strategy: e.target.value as ConflictStrategy })}
              className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 text-[13.5px] text-ink focus:border-accent focus:outline-none"
            >
              <option value="backup_branch">备份至 conflict/ 分支并保持主分支干净（推荐）</option>
              <option value="pause">还原现场并暂停自动同步，等待人工处理</option>
            </select>
          </label>

          <label className="block">
            <span className="text-[13px] font-medium text-ink">单仓 Commit 模板覆盖（可选）</span>
            <input
              type="text"
              value={form.commit_message_template ?? ""}
              placeholder="留空则沿用全局模板"
              onChange={(e) => patchForm({ commit_message_template: e.target.value || null })}
              className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 font-mono text-[13px] text-ink focus:border-accent focus:outline-none"
            />
          </label>
        </div>

        {formError ? (
          <p className="rounded-lg border border-status-danger-border bg-status-danger-bg px-3 py-2 text-[13px] text-status-danger">
            {formError}
          </p>
        ) : null}
      </div>
    </Modal>
  );
}
