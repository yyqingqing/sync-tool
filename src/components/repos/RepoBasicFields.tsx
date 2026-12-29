import { FolderSearch, RefreshCw } from "lucide-react";
import { useId } from "react";
import type { RepoConfig, RepoInspection } from "@/api/types";
import { Button } from "@/components/ui/Button";
import { RepoInspectionPanel } from "./RepoInspectionPanel";

interface RepoBasicFieldsProps {
  form: RepoConfig;
  inspecting: boolean;
  inspection: RepoInspection | null;
  inspectError: string | null;
  onPatch: (patch: Partial<RepoConfig>) => void;
  onBrowse: () => void;
  onReinspect: () => void;
}

export function RepoBasicFields({
  form,
  inspecting,
  inspection,
  inspectError,
  onPatch,
  onBrowse,
  onReinspect,
}: RepoBasicFieldsProps) {
  const pathInputId = useId();
  return (
    <>
      <div className="space-y-2">
        <label htmlFor={pathInputId} className="block text-[13.5px] font-medium text-ink">
          本地仓库目录
        </label>
        <div className="flex items-center gap-2">
          <input
            id={pathInputId}
            type="text"
            value={form.path}
            placeholder="例如 D:\Notes\my-knowledge-base"
            onChange={(e) => onPatch({ path: e.target.value })}
            className="h-9 flex-1 rounded-lg border border-border bg-surface px-3 font-mono text-[13px] text-ink focus:border-accent focus:outline-none"
          />
          <Button variant="secondary" onClick={onBrowse}>
            <FolderSearch className="h-4 w-4" />
            <span>选择文件夹</span>
          </Button>
          <Button
            variant="ghost"
            disabled={!form.path.trim() || inspecting}
            onClick={onReinspect}
            title="重新探测该目录的 Git 元信息"
            aria-label="重新探测该目录的 Git 元信息"
          >
            <RefreshCw className={`h-4 w-4 ${inspecting ? "animate-spin" : ""}`} />
          </Button>
        </div>
        <RepoInspectionPanel
          inspecting={inspecting}
          inspection={inspection}
          inspectError={inspectError}
          strategy={form.strategy}
          expectedRemote={form.remote}
          expectedBranch={form.branch}
        />
      </div>

      <div className="grid grid-cols-3 gap-3">
        <label className="block">
          <span className="text-[13px] font-medium text-ink">仓库名称</span>
          <input
            type="text"
            value={form.name}
            placeholder="例如 notes"
            onChange={(e) => onPatch({ name: e.target.value })}
            className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 text-[13.5px] text-ink focus:border-accent focus:outline-none"
          />
        </label>
        <label className="block">
          <span className="text-[13px] font-medium text-ink">远端名称 (remote)</span>
          <input
            type="text"
            list="detected-remotes"
            value={form.remote}
            onChange={(e) => onPatch({ remote: e.target.value })}
            className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 font-mono text-[13px] text-ink focus:border-accent focus:outline-none"
          />
          <datalist id="detected-remotes">
            {(inspection?.remotes ?? ["origin"]).map((remote) => (
              <option key={remote} value={remote} />
            ))}
          </datalist>
        </label>
        <label className="block">
          <span className="text-[13px] font-medium text-ink">目标分支 (branch)</span>
          <input
            type="text"
            value={form.branch}
            onChange={(e) => onPatch({ branch: e.target.value })}
            className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 font-mono text-[13px] text-ink focus:border-accent focus:outline-none"
          />
        </label>
      </div>
    </>
  );
}
