import React, { useEffect, useState } from "react";
import { bomcadApi, formatApiError } from "../api/client";
import { useAppState } from "../state/AppStateContext";

/** The signed-in person's name as Bomcad shows and prints it, saved to their account. */
export function YourNameField({ onSaved }: { onSaved?: () => void }) {
  const { authUser, hydrateAuthSession, pushToast } = useAppState();
  const current = authUser?.display_name ?? "";
  const [name, setName] = useState(current);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setName(current);
  }, [current]);

  const clean = name.trim();
  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    setSaving(true);
    setError(null);
    try {
      hydrateAuthSession(await bomcadApi.updateMe(clean));
      pushToast({ tone: "ok", title: "Saved your name" });
      onSaved?.();
    } catch (err) {
      setError(formatApiError(err).message);
    } finally {
      setSaving(false);
    }
  };

  return (
    <form onSubmit={handleSave} className="your-name-form" data-testid="your-name-form">
      <label htmlFor="your-name">Your name</label>
      <div className="your-name-row">
        <input
          id="your-name"
          className="input"
          value={name}
          maxLength={120}
          autoComplete="name"
          onChange={(e) => setName(e.target.value)}
        />
        <button type="submit" className="btn" disabled={saving || !clean || clean === current}>
          {saving ? "Saving…" : "Save"}
        </button>
      </div>
      {error && (
        <div className="banner banner-error" role="alert">
          {error}
        </div>
      )}
    </form>
  );
}
