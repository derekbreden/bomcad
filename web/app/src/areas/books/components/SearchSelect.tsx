import React, { useEffect, useMemo, useRef, useState } from "react";
import { ChevronDown } from "lucide-react";

/** One choice in a {@link SearchSelect}: what a person recognizes, keyed by the record's id. */
export interface SearchSelectOption {
  value: string;
  label: string;
  /** Account code shown before the label. */
  code?: string;
  /** Second line, such as a date and check number. */
  detail?: string;
  /** Right-hand figure, such as an amount. */
  aside?: string;
}

export interface SearchSelectProps {
  id: string;
  value: string;
  onChange: (value: string) => void;
  options: SearchSelectOption[];
  placeholder?: string;
  emptyText?: string;
  required?: boolean;
  disabled?: boolean;
  testId?: string;
  ariaLabel?: string;
  /** Turns typed text into a value when it names one outright, such as an account code. */
  resolveTyped?: (text: string) => string | null;
}

function optionText(option: SearchSelectOption): string {
  if (option.code) return option.label.trim() ? `${option.code} — ${option.label}` : option.code;
  return [option.label, option.detail, option.aside].filter(Boolean).join(" · ");
}

/** A searchable list of records, each shown by what a person recognizes rather than its id. */
export function SearchSelect({
  id,
  value,
  onChange,
  options,
  placeholder = "Search…",
  emptyText = "Nothing matches",
  required = false,
  disabled = false,
  testId,
  ariaLabel,
  resolveTyped,
}: SearchSelectProps) {
  const wrapperRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);

  const [open, setOpen] = useState(false);
  const [isTyping, setIsTyping] = useState(false);
  const [searchText, setSearchText] = useState("");
  const [highlightIndex, setHighlightIndex] = useState(0);

  const selected = useMemo(() => {
    const key = value.trim();
    return key ? options.find((o) => o.value === key) : undefined;
  }, [options, value]);

  const displayValue = selected ? optionText(selected) : value;

  const filtered = useMemo(() => {
    if (!isTyping) return options;
    const tokens = searchText.trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (tokens.length === 0) return options;
    return options.filter((o) => {
      const haystack = `${o.code ?? ""} ${o.label} ${o.detail ?? ""} ${o.aside ?? ""}`.toLowerCase();
      return tokens.every((tok) => haystack.includes(tok));
    });
  }, [options, isTyping, searchText]);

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

  const selectOption = (next: string) => {
    onChange(next);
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
    const typed = resolveTyped?.(trimmed);
    if (typed) onChange(typed);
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
        if (target) selectOption(target.value);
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
        data-value={value}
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
        aria-label="Show choices"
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
            minWidth: 280,
            maxHeight: 260,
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
            <div style={{ padding: "8px 10px", fontSize: "var(--fs-xs)", color: "var(--ink-muted)" }}>
              {emptyText}
            </div>
          ) : (
            filtered.map((opt, idx) => {
              const isSelected = opt.value === value.trim();
              const isHighlighted = idx === highlightIndex;
              return (
                <button
                  key={opt.value}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  onMouseDown={(e) => e.preventDefault()}
                  onMouseEnter={() => setHighlightIndex(idx)}
                  onClick={() => selectOption(opt.value)}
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
                    gap: 10,
                  }}
                >
                  <span style={{ flex: 1, minWidth: 0 }}>
                    <span style={{ display: "block" }}>
                      {opt.code && (
                        <>
                          <span className="mono" style={{ fontWeight: 600 }}>
                            {opt.code}
                          </span>
                          <span style={{ color: "var(--ink-muted)", whiteSpace: "pre" }}>{" — "}</span>
                        </>
                      )}
                      <span>{opt.label}</span>
                    </span>
                    {opt.detail && (
                      <span style={{ display: "block", fontSize: "var(--fs-xs)", color: "var(--ink-muted)" }}>
                        {" "}
                        {opt.detail}
                      </span>
                    )}
                  </span>
                  {opt.aside && (
                    <span className="num" style={{ whiteSpace: "nowrap", color: "var(--ink-secondary)" }}>
                      {" "}
                      {opt.aside}
                    </span>
                  )}
                </button>
              );
            })
          )}
        </div>
      )}
    </div>
  );
}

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

/** A {@link SearchSelect} over the chart of accounts, where typing a code chooses it. */
export function AccountSearchSelect({
  accounts,
  placeholder = "Search account code or name…",
  ...rest
}: AccountSearchSelectProps) {
  const options = useMemo(
    () => accounts.map((a) => ({ value: a.code, code: a.code, label: a.name })),
    [accounts],
  );
  const resolveTyped = (text: string): string | null => {
    const exact = accounts.find((a) => a.code.toLowerCase() === text.toLowerCase());
    if (exact) return exact.code;
    const labelMatch = /^(\S+)\s+[—–-]\s+/.exec(text);
    if (labelMatch) {
      const byPrefix = accounts.find((a) => a.code.toLowerCase() === labelMatch[1].toLowerCase());
      if (byPrefix) return byPrefix.code;
    }
    return /^\d{3,6}$/.test(text) ? text : null;
  };
  return (
    <SearchSelect
      {...rest}
      options={options}
      placeholder={placeholder}
      emptyText="No matching accounts"
      resolveTyped={resolveTyped}
    />
  );
}

/**
 * The account a new line starts on: the first of the company kind's preferred codes that is in
 * the chart, else the chart's first account under `prefix`, else the first preferred code.
 */
export function pickDefaultAccount(
  preferred: readonly string[],
  accounts: ReadonlyArray<{ code: string }>,
  prefix: string,
): string {
  for (const code of preferred) {
    if (accounts.some((a) => a.code === code)) return code;
  }
  return accounts.find((a) => a.code.startsWith(prefix))?.code ?? preferred[0] ?? "";
}
