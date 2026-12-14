import { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, Plus, Shield, Trash2, UserPlus, Users } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { useAppState } from "../../state/AppStateContext";
import type { TenantMemberDto } from "../../types/domain";

const DEFAULT_ROLES = [
  "admin",
  "engineer",
  "quality",
  "manufacturing",
  "planner",
  "buyer",
  "accountant",
  "sales_rep",
  "operator",
  "warehouse_operator",
  "viewer",
];

function formatRoleLabel(role: string): string {
  switch (role.toLowerCase()) {
    case "admin":
      return "Admin";
    case "engineer":
      return "Engineering";
    case "quality":
      return "Quality";
    case "manufacturing":
      return "Manufacturing";
    case "planner":
      return "Planner";
    case "buyer":
      return "Purchasing";
    case "accountant":
      return "Accounting";
    case "sales_rep":
      return "Sales";
    case "operator":
      return "Shop Operator";
    case "warehouse_operator":
      return "Warehouse";
    case "viewer":
      return "Read-Only";
    default:
      return role.replace(/_/g, " ").replace(/\b\w/g, (c) => c.toUpperCase());
  }
}

export interface TeamMembersModalProps {
  open: boolean;
  onClose: () => void;
}

export function TeamMembersModal({ open, onClose }: TeamMembersModalProps) {
  const queryClient = useQueryClient();
  const { activeTenant, activeTenantObj, liveAuthenticated, pushToast, reportApiError } =
    useAppState();
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";

  const membersQuery = useQuery({
    queryKey: ["tenant-members", activeTenant],
    queryFn: () => bomcadApi.listTenantMembers(activeTenant),
    enabled: open && liveAuthenticated,
    retry: false,
  });

  const members: TenantMemberDto[] = membersQuery.data?.members ?? [];
  const availableRoles: string[] =
    membersQuery.data?.available_roles && membersQuery.data.available_roles.length > 0
      ? membersQuery.data.available_roles
      : DEFAULT_ROLES;

  // Add new member form state
  const [newEmail, setNewEmail] = useState("");
  const [newName, setNewName] = useState("");
  const [newRoles, setNewRoles] = useState<string[]>(["engineer"]);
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
      setNewRoles(["engineer"]);
    }
  }, [open]);

  const toggleRole = (list: string[], setList: (next: string[]) => void, role: string) => {
    if (list.includes(role)) {
      if (list.length <= 1) return;
      setList(list.filter((r) => r !== role));
    } else {
      setList([...list, role]);
    }
  };

  const handleAddMember = async (e: React.FormEvent) => {
    e.preventDefault();
    const email = newEmail.trim();
    if (!email) {
      pushToast({ tone: "warn", title: "Enter an email address for the team member" });
      return;
    }
    setAdding(true);
    try {
      const res = await bomcadApi.addTenantMember(activeTenant, {
        email,
        display_name: newName.trim() || undefined,
        roles: newRoles,
        role: newRoles[0],
        password: newPassword.trim() || undefined,
        allowed_companies: activeCompany ? [activeCompany] : undefined,
      });
      await queryClient.invalidateQueries({ queryKey: ["tenant-members", activeTenant] });
      pushToast({
        tone: "ok",
        title: `Added ${res.member.display_name || res.member.email}`,
        detail: `${res.member.roles.map(formatRoleLabel).join(", ")}${
          res.temporary_password_generated ? " · temporary password created" : ""
        }.`,
      });
      setNewEmail("");
      setNewName("");
      setNewPassword("");
      setNewRoles(["engineer"]);
    } catch (err) {
      reportApiError("Add team member", err);
    } finally {
      setAdding(false);
    }
  };

  const startEditMember = (m: TenantMemberDto) => {
    setEditingUserId(m.user_id);
    setEditRoles(m.roles.length > 0 ? [...m.roles] : m.role ? [m.role] : ["viewer"]);
    setEditActive(m.is_active);
  };

  const handleSaveMember = async (userId: string) => {
    setBusyUserId(userId);
    try {
      await bomcadApi.updateTenantMember(activeTenant, userId, {
        roles: editRoles,
        role: editRoles[0],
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
      title="Team & CCB Approval Roles"
      subtitle="Assign Engineering, Quality, Manufacturing, and Admin sign-off roles for change reviews and separation of duties."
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
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 650, fontSize: "var(--text-sm)" }}>
            <UserPlus size={14} style={{ color: "var(--accent)" }} />
            <span>Add Workspace Member</span>
          </div>
          <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(170px, 1fr))", gap: 8 }}>
            <label className="form-field">
              <span>Email</span>
              <input
                type="email"
                required
                className="input"
                placeholder="reviewer@company.com"
                value={newEmail}
                onChange={(e) => setNewEmail(e.target.value)}
                data-testid="team-add-email-input"
              />
            </label>
            <label className="form-field">
              <span>Display Name</span>
              <input
                className="input"
                placeholder="Alex Rivera"
                value={newName}
                onChange={(e) => setNewName(e.target.value)}
                data-testid="team-add-name-input"
              />
            </label>
            <label className="form-field">
              <span>Password (optional)</span>
              <input
                type="password"
                className="input"
                placeholder="Auto-generated if blank"
                value={newPassword}
                onChange={(e) => setNewPassword(e.target.value)}
              />
            </label>
          </div>
          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
            <span style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", fontWeight: 600 }}>
              Assigned CCB &amp; Workspace Roles
            </span>
            <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
              {availableRoles.map((role) => {
                const selected = newRoles.includes(role);
                return (
                  <button
                    key={role}
                    type="button"
                    className={`btn ${selected ? "btn-primary" : ""}`}
                    style={{ padding: "3px 9px", fontSize: "var(--text-xs)" }}
                    onClick={() => toggleRole(newRoles, setNewRoles, role)}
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
              disabled={adding || !newEmail.trim()}
              data-testid="team-add-submit-btn"
            >
              <Plus size={13} />
              <span>{adding ? "Adding…" : "Add Team Member"}</span>
            </button>
          </div>
        </form>

        {/* Active Members Table */}
        <div className="card">
          <div className="card-header">
            <h3 className="card-title">
              <Users size={14} />
              <span>Workspace Members ({members.length})</span>
            </h3>
            <span className="badge badge-teal">
              <Shield size={11} />
              <span>Role-Based Sign-Offs</span>
            </span>
          </div>
          {membersQuery.isLoading ? (
            <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              Loading workspace members…
            </div>
          ) : members.length === 0 ? (
            <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              No team members listed yet. Add reviewers above to enable multi-department CCB approvals.
            </div>
          ) : (
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Member</th>
                    <th>Assigned Roles</th>
                    <th>Status</th>
                    <th className="align-right">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {members.map((m) => {
                    const isEditing = editingUserId === m.user_id;
                    const isBusy = busyUserId === m.user_id;
                    const roleList = m.roles.length > 0 ? m.roles : m.role ? [m.role] : [];
                    return (
                      <tr key={m.user_id} data-testid={`team-member-row-${m.user_id}`}>
                        <td>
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
                        <td>
                          {isEditing ? (
                            <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                              <div style={{ display: "flex", flexWrap: "wrap", gap: 4 }}>
                                {availableRoles.map((role) => {
                                  const sel = editRoles.includes(role);
                                  return (
                                    <button
                                      key={role}
                                      type="button"
                                      className={`btn ${sel ? "btn-primary" : ""}`}
                                      style={{ padding: "2px 7px", fontSize: "var(--text-xs)" }}
                                      onClick={() => toggleRole(editRoles, setEditRoles, role)}
                                    >
                                      {formatRoleLabel(role)}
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
                            <div style={{ display: "flex", flexWrap: "wrap", gap: 4 }}>
                              {roleList.map((r) => (
                                <span
                                  key={r}
                                  className={`badge ${
                                    r === "admin"
                                      ? "badge-teal"
                                      : r === "engineer"
                                        ? "badge-blue"
                                        : r === "quality"
                                          ? "badge-green"
                                          : "badge-neutral"
                                  }`}
                                >
                                  {formatRoleLabel(r)}
                                </span>
                              ))}
                            </div>
                          )}
                        </td>
                        <td>
                          <span className={`badge ${m.is_active ? "badge-green" : "badge-neutral"}`}>
                            {m.is_active ? "Active" : "Inactive"}
                          </span>
                        </td>
                        <td className="align-right">
                          {isEditing ? (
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
                            <div style={{ display: "inline-flex", gap: 6 }}>
                              <button
                                type="button"
                                className="btn"
                                style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                                onClick={() => startEditMember(m)}
                                data-testid={`team-edit-member-${m.user_id}`}
                              >
                                Edit Roles
                              </button>
                              {!m.is_local_owner && (
                                <button
                                  type="button"
                                  className="btn btn-ghost"
                                  style={{ padding: "3px 6px", color: "var(--status-red)" }}
                                  disabled={isBusy}
                                  title="Remove member"
                                  aria-label={`Remove ${m.email}`}
                                  onClick={() => void handleRemoveMember(m)}
                                  data-testid={`team-remove-member-${m.user_id}`}
                                >
                                  <Trash2 size={13} />
                                </button>
                              )}
                            </div>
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
