import { useServerStatus } from "../../api/useServerStatus";
import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, Check, Lock, Plus, UserPlus, Users } from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import { canonicalRoleKey, formatRoleLabel, memberRoles, normalizeRoleList } from "../../lib/memberRoles";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { TenantMemberDto } from "../../types/domain";

export interface TeamMembersModalProps {
  open: boolean;
  onClose: () => void;
}

export function TeamMembersModal({ open, onClose }: TeamMembersModalProps) {
  const queryClient = useQueryClient();
  const caps = useCapabilities();
  const { activeTenant, activeTenantObj, liveAuthenticated, pushToast, reportApiError } =
    useAppState();
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";

  const hosted = useServerStatus(open).data?.hosted === true;
  const [link, setLink] = useState<{email: string; url: string} | null>(null);
  const membersQuery = useQuery({
    queryKey: ["tenant-members", activeTenant],
    queryFn: () => bomcadApi.listTenantMembers(activeTenant),
    enabled: open && liveAuthenticated,
    retry: false,
  });

  const members: TenantMemberDto[] = membersQuery.data?.members ?? [];
  const canManage = caps.can_manage_members && membersQuery.data?.can_manage !== false;
  const availableRoles: string[] = useMemo(() => {
    const raw =
      membersQuery.data?.available_roles && membersQuery.data.available_roles.length > 0
        ? membersQuery.data.available_roles
        : memberRoles;
    return normalizeRoleList(raw);
  }, [membersQuery.data?.available_roles]);

  // Add new member form state
  const [newEmail, setNewEmail] = useState("");
  const [newName, setNewName] = useState("");
  const [newRoles, setNewRoles] = useState<string[]>([]);
  const [newPassword, setNewPassword] = useState("");
  const [adding, setAdding] = useState(false);

  // Inline member role editor state
  const [editingUserId, setEditingUserId] = useState<string | null>(null);
  const [editRoles, setEditRoles] = useState<string[]>([]);
  const [editActive, setEditActive] = useState(true);
  const [busyUserId, setBusyUserId] = useState<string | null>(null);

  useEffect(() => {
    if (!open) {
      setEditingUserId(null);
      setNewEmail("");
      setNewName("");
      setNewPassword("");
      setNewRoles([]);
    }
  }, [open]);

  const toggleRole = (list: string[], setList: (next: string[]) => void, role: string) => {
    const canon = canonicalRoleKey(role);
    const normalized = normalizeRoleList(list);
    if (normalized.includes(canon)) {
      setList(normalized.filter((r) => r !== canon));
    } else {
      setList([...normalized, canon]);
    }
  };

  const handleAddMember = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canManage || newRoles.length === 0) return;
    const email = newEmail.trim();
    if (!email) {
      pushToast({ tone: "warn", title: "Enter an email address for the team member" });
      return;
    }
    const rolesToSave = normalizeRoleList(newRoles);
    setAdding(true);
    try {
      const res = await bomcadApi.addTenantMember(activeTenant, {
        email,
        display_name: newName.trim() || undefined,
        roles: rolesToSave,
        role: rolesToSave[0],
        password: hosted ? undefined : newPassword.trim() || undefined,
        allowed_companies: activeCompany ? [activeCompany] : undefined,
      });
      setLink(res.invitation ? { email, url: window.location.origin + "/#access=" + res.invitation } : null);
      await queryClient.invalidateQueries({ queryKey: ["tenant-members", activeTenant] });
      pushToast({
        tone: "ok",
        title: `Added ${res.member.display_name || res.member.email}`,
        detail: normalizeRoleList(res.member.roles).map(formatRoleLabel).join(", "),
      });
      setNewEmail("");
      setNewName("");
      setNewPassword("");
      setNewRoles([]);
    } catch (err) {
      reportApiError("Add team member", err);
    } finally {
      setAdding(false);
    }
  };

  const startEditMember = (m: TenantMemberDto) => {
    if (!canManage) return;
    const rawRoles = m.roles.length > 0 ? m.roles : m.role ? [m.role] : ["auditor"];
    const normalized = normalizeRoleList(rawRoles);
    setEditingUserId(m.user_id);
    setEditRoles(normalized.length > 0 ? normalized : ["auditor"]);
    setEditActive(m.is_active);
  };

  const handleSaveMember = async (userId: string) => {
    if (!canManage) return;
    const rolesToSave = normalizeRoleList(editRoles);
    if (rolesToSave.length === 0) {
      pushToast({ tone: "warn", title: "Select at least one role for this team member" });
      return;
    }
    setBusyUserId(userId);
    try {
      await bomcadApi.updateTenantMember(activeTenant, userId, {
        roles: rolesToSave,
        role: rolesToSave[0],
        is_active: editActive,
      });
      await queryClient.invalidateQueries({ queryKey: ["tenant-members", activeTenant] });
      setEditingUserId(null);
      pushToast({ tone: "ok", title: "Updated team member roles" });
    } catch (err) {
      reportApiError("Update team member", err);
    } finally {
      setBusyUserId(null);
    }
  };

  const handleRemoveMember = async (member: TenantMemberDto) => {
    if (!canManage) return;
    setBusyUserId(member.user_id);
    try {
      await bomcadApi.removeTenantMember(activeTenant, member.user_id);
      await queryClient.invalidateQueries({ queryKey: ["tenant-members", activeTenant] });
      pushToast({
        tone: "ok",
        title: `Removed ${member.display_name || member.email} from workspace`,
      });
    } catch (err) {
      reportApiError("Remove team member", err);
    } finally {
      setBusyUserId(null);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Team members"
      subtitle={activeTenantObj?.legal_name}
      variant="modal"
      width="lg"
      testId="team-members-modal"
      footer={
        <div style={{ display: "flex", justifyContent: "flex-end" }}>
          <button type="button" className="btn btn-primary" onClick={onClose}>
            Done
          </button>
        </div>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 16 }}>
        {!canManage && !membersQuery.isLoading && !membersQuery.isError && (
          <div className="banner banner-info" data-testid="team-readonly-banner">
            <Lock size={15} style={{ flexShrink: 0 }} />
            <span>
              An administrator can add people or change their roles.
            </span>
          </div>
        )}

        {/* Add Team Member Form */}
        <form
          onSubmit={(e) => void handleAddMember(e)}
          data-testid="add-team-member-form"
          style={{
            border: "1px solid var(--border-hairline)",
            borderRadius: "var(--radius-md)",
            padding: 12,
            background: "var(--bg-panel)",
            display: "flex",
            flexDirection: "column",
            gap: 10,
            opacity: canManage ? 1 : 0.65,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 650, fontSize: "var(--text-sm)" }}>
            <UserPlus size={14} style={{ color: "var(--accent-ink)" }} />
            <span>Add a team member</span>
          </div>
          <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(170px, 1fr))", gap: 8 }}>
            <label className="form-field">
              <span>Email</span>
              <input
                type="email"
                required
                className="input"
                placeholder="reviewer@company.com"
                disabled={!canManage}
                value={newEmail}
                onChange={(e) => setNewEmail(e.target.value)}
                data-testid="team-add-email-input"
              />
            </label>
            <label className="form-field">
              <span>Display name</span>
              <input
                className="input"
                placeholder="Alex Rivera"
                disabled={!canManage}
                value={newName}
                onChange={(e) => setNewName(e.target.value)}
                data-testid="team-add-name-input"
              />
            </label>
            {!hosted && <label className="form-field">
              <span>Password for a new sign-in</span>
              <input
                type="password"
                className="input"
                placeholder="Blank for existing accounts"
                disabled={!canManage}
                value={newPassword}
                onChange={(e) => setNewPassword(e.target.value)}
              />
            </label>}
          </div>
          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
            <span style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", fontWeight: 600 }}>
              Company roles (choose at least one)
            </span>
            <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
              {availableRoles.map((role) => {
                const selected = newRoles.includes(role);
                return (
                  <button
                    key={role}
                    type="button"
                    disabled={!canManage}
                    className={`btn ${selected ? "btn-primary" : ""}`}
                    style={{ padding: "3px 9px", fontSize: "var(--text-xs)" }}
                    onClick={() => toggleRole(newRoles, setNewRoles, role)}
                    aria-pressed={selected}
                    data-testid={`team-new-role-${role}`}
                  >
                    {selected && <Check size={11} />}
                    <span>{formatRoleLabel(role)}</span>
                  </button>
                );
              })}
            </div>
          </div>
          <div style={{ display: "flex", justifyContent: "flex-end" }}>
            <button
              type="submit"
              className="btn btn-primary"
              disabled={!canManage || adding || !newEmail.trim() || !newRoles.length}
              data-testid="team-add-submit-btn"
            >
              <Plus size={13} />
              <span>{adding ? "Adding…" : "Add team member"}</span>
            </button>
          </div>
        </form>

        {link && (
          <div className="card card-body" role="status">
            <label className="form-field">
              <span>Share this private link with {link.email}. It expires in one hour.</span>
              <input className="input" readOnly value={link.url} onFocus={(e) => e.target.select()} />
            </label>
            <button className="btn" type="button" onClick={() => setLink(null)}>Done</button>
          </div>
        )}
        <div className="card">
          <div className="card-header">
            <h3 className="card-title">
              <Users size={14} />
              <span>Members ({members.length})</span>
            </h3>
          </div>
          {membersQuery.isLoading ? (
            <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              Loading workspace members…
            </div>
          ) : membersQuery.isError ? (
            <div className="card-body">
              <div className="banner banner-error" role="alert" data-testid="team-members-error">
                <AlertTriangle size={15} style={{ color: "var(--status-red)", flexShrink: 0 }} />
                <span>
                  <strong>Could not load team members.</strong> {formatApiError(membersQuery.error).message}
                </span>
              </div>
            </div>
          ) : members.length === 0 ? (
            <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              No one has been added to this company yet.
            </div>
          ) : (
            <div className="table-wrap">
              <table className="data-table stack-on-phone">
                <thead>
                  <tr>
                    <th>Member</th>
                    <th>Company roles</th>
                    <th>Status</th>
                    <th className="align-right">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {members.map((m) => {
                    const isEditing = canManage && editingUserId === m.user_id;
                    const isBusy = busyUserId === m.user_id;
                    const roleList = normalizeRoleList(
                      m.roles.length > 0 ? m.roles : m.role ? [m.role] : [],
                    );
                    const editRoleChoices = normalizeRoleList([...availableRoles, ...editRoles]);
                    return (
                      <tr key={m.user_id} data-testid={`team-member-row-${m.user_id}`}>
                        <td data-label="Member">
                          <div style={{ fontWeight: 650 }}>
                            {m.display_name || m.email}
                            {m.is_local_owner && (
                              <span className="badge badge-teal" style={{ marginLeft: 6 }}>
                                Owner
                              </span>
                            )}
                          </div>
                          <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                            {m.email}
                          </div>
                        </td>
                        <td data-label="Roles">
                          {isEditing ? (
                            <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                              <div style={{ display: "flex", flexWrap: "wrap", gap: 4 }}>
                                {editRoleChoices.map((role) => {
                                  const sel = editRoles.includes(role);
                                  return (
                                    <button
                                      key={role}
                                      type="button"
                                      className={`btn ${sel ? "btn-primary" : ""}`}
                                      style={{ padding: "2px 7px", fontSize: "var(--text-xs)" }}
                                      onClick={() => toggleRole(editRoles, setEditRoles, role)}
                                      aria-pressed={sel}
                                      data-testid={`team-edit-role-${m.user_id}-${role}`}
                                    >
                                      {sel && <Check size={10} />}
                                      <span>{formatRoleLabel(role)}</span>
                                    </button>
                                  );
                                })}
                              </div>
                              <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-xs)" }}>
                                <input
                                  type="checkbox"
                                  checked={editActive}
                                  onChange={(e) => setEditActive(e.target.checked)}
                                />
                                <span>Active member</span>
                              </label>
                            </div>
                          ) : (
                            <span>{roleList.map(formatRoleLabel).join(", ")}</span>
                          )}
                        </td>
                        <td data-label="Status">
                          <span className={`status-signal ${m.is_active ? "ok" : "neutral"}`}>
                            <span className="dot" />
                            <span>{m.is_active ? "Active" : "Inactive"}</span>
                          </span>
                        </td>
                        <td data-label="Actions" className="align-right">
                          {!canManage ? (
                            <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                              View only
                            </span>
                          ) : isEditing ? (
                            <div style={{ display: "inline-flex", gap: 6 }}>
                              <button
                                type="button"
                                className="btn btn-primary"
                                style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                                disabled={isBusy}
                                onClick={() => void handleSaveMember(m.user_id)}
                                data-testid={`team-save-member-${m.user_id}`}
                              >
                                Save
                              </button>
                              <button
                                type="button"
                                className="btn"
                                style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                                onClick={() => setEditingUserId(null)}
                              >
                                Cancel
                              </button>
                            </div>
                          ) : (
                            <RowActionMenu
                              menuLabel={`Actions for ${m.email}`}
                              primary={{
                                label: "Edit roles",
                                testId: `team-edit-member-${m.user_id}`,
                                onClick: () => startEditMember(m),
                              }}
                              overflow={
                                !m.is_local_owner
                                  ? [
                                      {
                                        label: "Remove member",
                                        tone: "danger",
                                        disabled: isBusy,
                                        testId: `team-remove-member-${m.user_id}`,
                                        onClick: () => void handleRemoveMember(m),
                                      },
                                    ]
                                  : []
                              }
                            />
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </div>
    </DrawerModal>
  );
}
