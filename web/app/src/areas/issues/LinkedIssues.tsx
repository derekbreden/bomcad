import { useId, useMemo, useState, type FormEvent } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link2, ListChecks, Plus } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { issuesApi, type LinkedEntityKind } from "../../api/issuesClient";
import { RecordLink, useOpenRecord } from "../../components/RecordLink";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { CreateIssueModal } from "./IssueModals";
import { formatIssueStatusLabel, statusCategoryColor } from "./issueLabels";

type LinkableRecordKind = Exclude<LinkedEntityKind, "url">;

interface LinkedIssuesProps {
  /** The record the issues are linked to. */
  kind: LinkableRecordKind;
  id: string;
  /** What the record is called; a new issue's link carries it. */
  label?: string;
  /** Runs before an issue opens, e.g. to close the drawer this section sits in. */
  onOpenIssue?: () => void;
  testId?: string;
}

/** The issues linked to one record, with ways to raise a new one or link an existing one. */
export function LinkedIssues({ kind, id, label, onOpenIssue, testId }: LinkedIssuesProps) {
  const queryClient = useQueryClient();
  const { activeTenant, liveAuthenticated, pushToast, reportApiError } = useAppState();
  const caps = useCapabilities();
  const openRecord = useOpenRecord();
  const canWrite = !caps.is_agent && caps.can_write_draft;
  const recordId = id.trim();
  const enabled = liveAuthenticated && Boolean(recordId);
  const datalistId = useId();

  const [createOpen, setCreateOpen] = useState(false);
  const [linkOpen, setLinkOpen] = useState(false);
  const [linkKey, setLinkKey] = useState("");
  const [linking, setLinking] = useState(false);

  const linkedQuery = useQuery({
    queryKey: ["issues", activeTenant, "linked", kind, recordId],
    queryFn: () =>
      issuesApi.listIssues(activeTenant, { linked_entity_kind: kind, linked_entity_id: recordId, limit: 50 }),
    enabled,
    retry: false,
  });
  const projectsQuery = useQuery({
    queryKey: ["issues", activeTenant, "projects"],
    queryFn: () => issuesApi.listProjects(activeTenant),
    enabled,
    retry: false,
  });

  const issues = useMemo(() => linkedQuery.data?.items ?? [], [linkedQuery.data]);
  const projects = useMemo(
    () => (Array.isArray(projectsQuery.data) ? projectsQuery.data : []).filter((p) => !p.archived),
    [projectsQuery.data],
  );
  const defaultProjectKey = issues[0]?.project_key ?? projects[0]?.key ?? "";

  const membersQuery = useQuery({
    queryKey: ["tenant-members", activeTenant],
    queryFn: () => bomcadApi.listTenantMembers(activeTenant),
    enabled: enabled && createOpen,
    retry: false,
  });
  const sprintsQuery = useQuery({
    queryKey: ["issues", activeTenant, "sprints", defaultProjectKey],
    queryFn: () => issuesApi.listSprints(activeTenant, defaultProjectKey),
    enabled: enabled && createOpen && Boolean(defaultProjectKey),
    retry: false,
  });
  const candidatesQuery = useQuery({
    queryKey: ["issues", activeTenant, "link-candidates"],
    queryFn: () => issuesApi.listIssues(activeTenant, { limit: 100 }),
    enabled: enabled && linkOpen,
    retry: false,
  });

  const statusNames = useMemo(() => {
    const map = new Map<string, string>();
    for (const project of projects) {
      for (const status of project.workflow.statuses) {
        if (!map.has(status.key)) map.set(status.key, status.name);
      }
    }
    return map;
  }, [projects]);

  const candidates = useMemo(() => {
    const linkedKeys = new Set(issues.map((i) => i.key));
    return (candidatesQuery.data?.items ?? []).filter(
      (i) => !linkedKeys.has(i.key) && i.status_category !== "done",
    );
  }, [candidatesQuery.data, issues]);

  if (!enabled) return null;

  const refresh = () => queryClient.invalidateQueries({ queryKey: ["issues", activeTenant] });

  const handleLink = async (ev: FormEvent) => {
    ev.preventDefault();
    const key = linkKey.trim().toUpperCase();
    if (!key) return;
    setLinking(true);
    try {
      await issuesApi.addLink(activeTenant, key, {
        target: { kind: "domain_entity", entity_kind: kind, entity_id: recordId, label: label?.trim() || null },
      });
      await refresh();
      pushToast({ tone: "ok", title: `Linked ${key} to ${recordId}` });
      setLinkKey("");
      setLinkOpen(false);
    } catch (err) {
      reportApiError(`Link ${key}`, err);
    } finally {
      setLinking(false);
    }
  };

  const openIssue = (key: string) => {
    onOpenIssue?.();
    openRecord("issue", key);
  };

  return (
    <section className="card linked-issues" data-testid={testId ?? `linked-issues-${kind}`}>
      <div className="card-header">
        <h3 className="card-title">
          <ListChecks size={14} />
          <span>Tickets</span>
          {issues.length > 0 && <span className="badge badge-neutral mono">{issues.length}</span>}
        </h3>
        {canWrite && (
          <div className="linked-issues-actions">
            <button
              type="button"
              className="btn btn-xs"
              data-testid="linked-issues-link-btn"
              aria-expanded={linkOpen}
              onClick={() => setLinkOpen((open) => !open)}
            >
              <Link2 size={12} />
              <span>Link ticket</span>
            </button>
            {projects.length > 0 && (
              <button
                type="button"
                className="btn btn-xs"
                data-testid="linked-issues-new-btn"
                onClick={() => setCreateOpen(true)}
              >
                <Plus size={12} />
                <span>New ticket</span>
              </button>
            )}
          </div>
        )}
      </div>

      {linkOpen && canWrite && (
        <form className="linked-issues-form" onSubmit={(ev) => void handleLink(ev)}>
          <input
            className="input mono"
            list={datalistId}
            value={linkKey}
            onChange={(ev) => setLinkKey(ev.target.value.toUpperCase())}
            placeholder="ENG-12"
            aria-label="Ticket key"
            data-testid="linked-issues-key-input"
            autoFocus
          />
          <datalist id={datalistId}>
            {candidates.map((c) => (
              <option key={c.key} value={c.key}>
                {c.title}
              </option>
            ))}
          </datalist>
          <button
            type="submit"
            className="btn btn-primary btn-xs"
            disabled={linking || !linkKey.trim()}
            data-testid="linked-issues-link-submit"
          >
            {linking ? "Linking…" : "Link"}
          </button>
          <button type="button" className="btn btn-ghost btn-xs" onClick={() => setLinkOpen(false)}>
            Cancel
          </button>
        </form>
      )}

      {linkedQuery.isLoading ? (
        <div className="linked-issues-empty">Loading tickets…</div>
      ) : issues.length === 0 ? (
        <div className="linked-issues-empty">No tickets linked.</div>
      ) : (
        <ul className="linked-issue-list">
          {issues.map((issue) => (
            <li
              key={issue.key}
              className="linked-issue-row"
              data-testid={`linked-issue-${issue.key}`}
              onClick={() => openIssue(issue.key)}
            >
              <RecordLink kind="issue" id={issue.key} onOpen={onOpenIssue} />
              <span className="linked-issue-title" title={issue.title}>
                {issue.title}
              </span>
              <span className="linked-issue-status">
                <span
                  className="linked-issue-dot"
                  style={{ background: statusCategoryColor(issue.status_category, issue.status) }}
                />
                {formatIssueStatusLabel(issue.status, statusNames)}
              </span>
            </li>
          ))}
        </ul>
      )}

      <CreateIssueModal
        open={createOpen}
        tenant={activeTenant}
        projects={projects}
        defaultProjectKey={defaultProjectKey}
        sprints={Array.isArray(sprintsQuery.data) ? sprintsQuery.data : []}
        members={membersQuery.data?.members ?? []}
        defaultLink={{ kind, id: recordId, label }}
        onClose={() => setCreateOpen(false)}
        onCreated={() => void refresh()}
      />
    </section>
  );
}
