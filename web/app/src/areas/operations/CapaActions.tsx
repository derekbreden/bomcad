import { Plus, Trash2 } from "lucide-react";
import type { QualityCorrectiveActionDto } from "../../types/domain";

type Kind = NonNullable<QualityCorrectiveActionDto["action_type"]>;
export type ActionDraft = Pick<QualityCorrectiveActionDto, "action_id" | "description"> & {
  owner?: string;
  due_date?: string;
};

export function blankAction(kind: Kind, rows: ActionDraft[] = []): ActionDraft {
  const prefix = kind === "corrective" ? "CA" : "PA";
  let number = rows.length + 1;
  while (rows.some((row) => row.action_id.trim() === `${prefix}-${number}`)) number++;
  return { action_id: `${prefix}-${number}`, description: "" };
}

interface ActionList {
  kind: Kind;
  rows: ActionDraft[];
  owner: string;
  target: string;
}

export function plannedActions({ kind, rows, owner, target }: ActionList): QualityCorrectiveActionDto[] {
  return rows.filter((row) => row.description.trim()).map((row) => ({
    action_type: kind,
    action_id: row.action_id.trim(),
    description: row.description.trim(),
    owner: row.owner?.trim() || owner.trim(),
    due_date: row.due_date || target,
  }));
}

export function CapaActions({ kind, rows, owner, target, onChange }: ActionList & {
  onChange: (rows: ActionDraft[]) => void;
}) {
  const title = kind === "corrective" ? "Corrective" : "Preventive";
  const update = (index: number, patch: Partial<ActionDraft>) =>
    onChange(rows.map((row, i) => i === index ? { ...row, ...patch } : row));

  return (
    <section
      data-testid={`capa-${kind}-actions-section`}
      style={{ gridColumn: "1 / -1", display: "grid", gap: 10, borderTop: "1px solid var(--border-hairline)", paddingTop: 12 }}
    >
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
        <strong>{title} actions</strong>
        <button
          type="button"
          className="btn"
          aria-label={`Add ${kind} action`}
          data-testid={`capa-add-${kind}-action-btn`}
          onClick={() => onChange([...rows, blankAction(kind, rows)])}
        >
          <Plus size={13} /> Add action
        </button>
      </div>
      {rows.map((row, index) => {
        const id = `capa-${kind}-${index}`;
        const name = `${title} action ${index + 1}`;
        return (
          <div key={index} role="group" aria-label={name} style={{ display: "grid", gap: 6 }}>
            <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
              <input
                aria-label={name}
                className="input"
                placeholder={kind === "corrective" ? "What will fix the problem?" : "How will you prevent a repeat?"}
                data-testid={`capa-${kind}-desc-${index}`}
                value={row.description}
                onChange={(e) => update(index, { description: e.target.value })}
              />
              {rows.length > 1 && (
                <button
                  type="button" className="btn-icon" aria-label={`Remove ${name}`}
                  onClick={() => onChange(rows.filter((_, i) => i !== index))}
                >
                  <Trash2 size={13} />
                </button>
              )}
            </div>
            <div className="form-line-grid">
              <div className="field">
                <label htmlFor={`${id}-owner`}>Owner</label>
                <input
                  id={`${id}-owner`} className="input" value={row.owner ?? owner}
                  onChange={(e) => update(index, { owner: e.target.value })}
                />
              </div>
              <div className="field">
                <label htmlFor={`${id}-due`}>Due</label>
                <input
                  id={`${id}-due`} className="input" type="date" value={row.due_date ?? target}
                  onChange={(e) => update(index, { due_date: e.target.value })}
                />
              </div>
              <div className="field">
                <label htmlFor={`${id}-id`}>Action ID</label>
                <input
                  id={`${id}-id`} className="input mono" value={row.action_id}
                  onChange={(e) => update(index, { action_id: e.target.value })}
                />
              </div>
            </div>
          </div>
        );
      })}
    </section>
  );
}
