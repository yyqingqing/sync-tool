import { useMemo } from "react";
import type { GeneralConfig } from "@/api/types";
import { Switch } from "@/components/ui/Switch";

const TEMPLATE_TOKENS = ["{{host}}", "{{date}}", "{{time}}", "{{count}}", "{{summary}}"];

interface CommitTemplateSectionProps {
  general: GeneralConfig;
  previewHost: string;
  onUpdate: (patch: Partial<GeneralConfig>) => void;
}

function renderTemplatePreview(
  template: string | null,
  machineName: string,
  includeBody: boolean,
): string {
  const raw = template?.trim() ? template.trim() : "sync({{host}}): {{summary}}";
  const subject = raw
    .replaceAll("{{host}}", machineName)
    .replaceAll("{{date}}", "2026-12-29")
    .replaceAll("{{time}}", "21:30:00")
    .replaceAll("{{count}}", "3")
    .replaceAll("{{summary}}", "汇总 3 处变更（+1 ~2）");

  if (!includeBody) return subject;
  return `${subject}\n\n新增:\n- 1-4 传输与熔断.md\n\n修改:\n- 1-1 节点层.md\n- README.md`;
}

export function CommitTemplateSection({
  general,
  previewHost,
  onUpdate,
}: CommitTemplateSectionProps) {
  const commitPreview = useMemo(
    () =>
      renderTemplatePreview(
        general.commit_message_template,
        previewHost,
        general.include_commit_body,
      ),
    [general.commit_message_template, general.include_commit_body, previewHost],
  );

  const appendToken = (token: string) => {
    const base = general.commit_message_template ?? "sync({{host}}): {{summary}}";
    onUpdate({ commit_message_template: `${base} ${token}`.trim() });
  };

  return (
    <section className="rounded-xl border border-border bg-surface p-5">
      <h2 className="text-[15.5px] font-semibold text-ink">Commit 消息规范与实时预览</h2>
      <div className="mt-3 space-y-3">
        <label className="block">
          <span className="text-[13px] font-medium text-ink">全局 Commit 标题模板（可选）</span>
          <input
            type="text"
            value={general.commit_message_template ?? ""}
            placeholder="sync({{host}}): {{summary}}"
            onChange={(e) => onUpdate({ commit_message_template: e.target.value || null })}
            className="mt-1 h-9 w-full rounded-lg border border-border bg-surface px-3 font-mono text-[13px] text-ink focus:border-accent focus:outline-none"
          />
        </label>

        <div className="flex flex-wrap items-center gap-1.5 text-[12.5px]">
          <span className="text-ink-muted">点击插入变量：</span>
          {TEMPLATE_TOKENS.map((token) => (
            <button
              key={token}
              type="button"
              onClick={() => appendToken(token)}
              className="rounded-md border border-border bg-surface-subtle px-2 py-0.5 font-mono text-[12px] text-ink-secondary hover:bg-surface-hover cursor-pointer"
            >
              {token}
            </button>
          ))}
        </div>

        <Switch
          checked={general.include_commit_body}
          onChange={(checked) => onUpdate({ include_commit_body: checked })}
          label="在 Commit 正文附带分类文件明细"
          description="按新增 / 修改 / 重命名 / 删除分组列出文件，方便 git log 回溯"
        />

        <div className="rounded-lg bg-surface-subtle p-3.5">
          <div className="text-[12.5px] font-medium text-ink-muted">效果预览</div>
          <pre className="mt-1.5 whitespace-pre-wrap font-mono text-[12.5px] leading-relaxed text-ink select-text">
            {commitPreview}
          </pre>
        </div>
      </div>
    </section>
  );
}
