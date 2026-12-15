import React, { useEffect, useMemo, useRef, useState } from "react";
import { ChevronDown } from "lucide-react";

export interface AccountSearchOption {
  code: string;
  name: string;
}

export interface AccountSearchSelectProps {
  id: string;
  value: string;
  onChange: (code: string) => void;
  accounts: AccountSearchOption[];
  placeholder?: string;
  required?: boolean;
  disabled?: boolean;
  testId?: string;
  ariaLabel?: string;
}

export function formatAccountOptionLabel(account: AccountSearchOption): string {
  return account.name.trim() ? `${account.code} — ${account.name}` : account.code;
}

export function AccountSearchSelect({
  id,
  value,
  onChange,
  accounts,
  placeholder = "Search account code or name…",
  required = false,
  disabled = false,
  testId,
  ariaLabel,
}: AccountSearchSelectProps) {
  const wrapperRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);

  const [open, setOpen] = useState(false);
  const [isTyping, setIsTyping] = useState(false);
  const [searchText, setSearchText] = useState("");
  const [highlightIndex, setHighlightIndex] = useState(0);

  const selectedAccount = useMemo(() => {
    const code = value.trim();
    if (!code) return undefined;
    return accounts.find((a) => a.code === code);
  }, [accounts, value]);

  const displayValue = selectedAccount ? formatAccountOptionLabel(selectedAccount) : value;

  const filtered = useMemo(() => {
    if (!isTyping) return accounts;
    const tokens = searchText.trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (tokens.length === 0) return accounts;
    return accounts.filter((a) => {
      const haystack = `${a.code} ${a.name}`.toLowerCase();
      return tokens.every((tok) => haystack.includes(tok));
    });
  }, [accounts, isTyping, searchText]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (ev: MouseEvent) => {
      if (wrapperRef.current && !wrapperRef.current.contains(ev.target as Node)) {
        setOpen(false);
        setIsTyping(false);
        setSearchText("");
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
    };
  }, [open]);

  useEffect(() => {
    if (highlightIndex >= filtered.length) {
      setHighlightIndex(0);
    }
  }, [filtered.length, highlightIndex]);

  const selectOption = (code: string) => {
    onChange(code);
    setIsTyping(false);
    setSearchText("");
    setOpen(false);
  };

  const handleInputChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    const raw = e.target.value;
    setIsTyping(true);
    setSearchText(raw);
    setOpen(true);
    setHighlightIndex(0);

    const trimmed = raw.trim();
    if (!trimmed) {
      onChange("");
      return;
    }

    const exact = accounts.find((a) => a.code.toLowerCase() === trimmed.toLowerCase());
    if (exact) {
      onChange(exact.code);
      return;
    }

    const labelMatch = /^(\S+)\s+[—–-]\s+/.exec(trimmed);
    if (labelMatch) {
      const byPrefix = accounts.find((a) => a.code.toLowerCase() === labelMatch[1].toLowerCase());
      if (byPrefix) {
        onChange(byPrefix.code);
        return;
      }
    }

    if (/^\d{3,6}$/.test(trimmed)) {
      onChange(trimmed);
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      if (!open) {
        setOpen(true);
        return;
      }
      if (filtered.length > 0) {
        setHighlightIndex((i) => (i + 1) % filtered.length);
      }
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      if (!open) {
        setOpen(true);
        return;
      }
      if (filtered.length > 0) {
        setHighlightIndex((i) => (i - 1 + filtered.length) % filtered.length);
      }
    } else if (e.key === "Enter" && open) {
      if (filtered.length > 0) {
        e.preventDefault();
        const target = filtered[highlightIndex] ?? filtered[0];
        if (target) selectOption(target.code);
      }
    } else if (e.key === "Escape" && open) {
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
      setIsTyping(false);
      setSearchText("");
    }
  };

  const listboxId = `${id}-listbox`;

  return (
    <div ref={wrapperRef} style={{ position: "relative", width: "100%" }}>
      <input
        ref={inputRef}
        id={id}
        type="text"
        role="combobox"
        aria-expanded={open}
        aria-autocomplete="list"
        aria-controls={open ? listboxId : undefined}
        aria-label={ariaLabel}
        autoComplete="off"
        className="input"
        style={{ paddingRight: 28, fontVariantNumeric: "tabular-nums" }}
        placeholder={placeholder}
        title={displayValue || placeholder}
        value={isTyping ? searchText : displayValue}
        data-account-code={value}
        data-testid={testId}
        required={required}
        disabled={disabled}
        onFocus={(e) => {
          setOpen(true);
          e.currentTarget.select();
        }}
        onClick={() => {
          if (!disabled) setOpen(true);
        }}
        onChange={handleInputChange}
        onKeyDown={handleKeyDown}
        onBlur={() => {
          setOpen(false);
          setIsTyping(false);
          setSearchText("");
        }}
      />
      <button
        type="button"
        tabIndex={-1}
        disabled={disabled}
        aria-label="Toggle account list"
        onMouseDown={(e) => e.preventDefault()}
        onClick={() => {
          if (disabled) return;
          setOpen((prev) => {
            const next = !prev;
            if (next) {
              setIsTyping(false);
              setSearchText("");
              inputRef.current?.focus();
            }
            return next;
          });
        }}
        style={{
          position: "absolute",
          right: 4,
          top: "50%",
          transform: "translateY(-50%)",
          width: 22,
          height: 22,
          display: "grid",
          placeItems: "center",
          border: "none",
          background: "transparent",
          color: "var(--ink-muted)",
          cursor: disabled ? "not-allowed" : "pointer",
          padding: 0,
        }}
      >
        <ChevronDown size={13} />
      </button>

      {open && (
        <div
          id={listboxId}
          role="listbox"
          data-testid={testId ? `${testId}-listbox` : undefined}
          style={{
            position: "absolute",
            top: "calc(100% + 3px)",
            left: 0,
            right: 0,
            minWidth: 260,
            maxHeight: 220,
            overflowY: "auto",
            zIndex: 80,
            padding: 4,
            borderRadius: "var(--radius-sm)",
            border: "1px solid var(--line-default)",
            background: "var(--bg-elevated)",
            boxShadow: "var(--shadow-menu)",
            display: "flex",
            flexDirection: "column",
            gap: 1,
          }}
        >
          {filtered.length === 0 ? (
            <div
              style={{
                padding: "8px 10px",
                fontSize: "var(--fs-xs)",
                color: "var(--ink-muted)",
              }}
            >
              No matching accounts
            </div>
          ) : (
            filtered.map((opt, idx) => {
              const isSelected = opt.code === value.trim();
              const isHighlighted = idx === highlightIndex;
              return (
                <button
                  key={opt.code}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  onMouseDown={(e) => e.preventDefault()}
                  onMouseEnter={() => setHighlightIndex(idx)}
                  onClick={() => selectOption(opt.code)}
                  style={{
                    width: "100%",
                    textAlign: "left",
                    border: "none",
                    borderRadius: 5,
                    padding: "6px 8px",
                    fontSize: "var(--fs-sm)",
                    cursor: "pointer",
                    background: isSelected
                      ? "var(--accent-tint)"
                      : isHighlighted
                        ? "var(--bg-subtle)"
                        : "transparent",
                    color: isSelected ? "var(--accent-ink)" : "var(--ink-primary)",
                    display: "flex",
                    alignItems: "baseline",
                  }}
                >
                  <span className="mono" style={{ fontWeight: 600, flexShrink: 0 }}>
                    {opt.code}
                  </span>
                  <span style={{ color: "var(--ink-muted)", flexShrink: 0, whiteSpace: "pre" }}>
                    {" — "}
                  </span>
                  <span
                    style={{
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                      whiteSpace: "nowrap",
                    }}
                  >
                    {opt.name}
                  </span>
                </button>
              );
            })
          )}
        </div>
      )}
    </div>
  );
}
