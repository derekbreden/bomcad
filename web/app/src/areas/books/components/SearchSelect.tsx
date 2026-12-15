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
  const inputRef = useRef<HTMLInputElement | null>(null);

  const [open, setOpen] = useState(false);
  const [isTyping, setIsTyping] = useState(false);
  const [searchText, setSearchText] = useState("");
  const [highlightIndex, setHighlightIndex] = useState(0);
  const [invalidSubmission, setInvalidSubmission] = useState(false);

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

  const unresolved = Boolean(resolveTyped && !selected && (value || (isTyping && searchText.trim())));
  const showIssue = (unresolved && !open) || (invalidSubmission && !selected);
  const message = "Choose an account from the list.";
  useEffect(() => {
    inputRef.current?.setCustomValidity(unresolved ? message : "");
  }, [unresolved]);

  useEffect(() => {
    if (highlightIndex >= filtered.length) {
      setHighlightIndex(0);
    }
  }, [filtered.length, highlightIndex]);

  const selectOption = (next: string) => {
    onChange(next);
    setInvalidSubmission(false);
    setIsTyping(false);
    setSearchText("");
    setOpen(false);
  };

  const handleInputChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    const raw = e.target.value;
    setInvalidSubmission(false);
    setIsTyping(true);
    setSearchText(raw);
    setOpen(true);
    setHighlightIndex(0);

    const trimmed = raw.trim();
    if (!trimmed) {
      onChange("");
      return;
    }
    if (resolveTyped) onChange(resolveTyped(trimmed) ?? "");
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
      e.preventDefault();
      const target = filtered[highlightIndex] ?? filtered[0];
      if (target) selectOption(target.value);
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
    <div style={{ position: "relative", width: "100%", display: "grid", gridTemplateColumns: "minmax(0, 1fr)" }}>
      <input
        ref={inputRef}
        id={id}
        type="text"
        role="combobox"
        aria-expanded={open}
        aria-autocomplete="list"
        aria-controls={open ? listboxId : undefined}
        aria-label={ariaLabel}
        aria-invalid={showIssue || undefined}
        aria-describedby={showIssue ? `${id}-error` : undefined}
        autoComplete="off"
        className="input"
        style={{ gridArea: "1 / 1", paddingRight: 28, fontVariantNumeric: "tabular-nums" }}
        placeholder={placeholder}
        title={isTyping ? searchText : displayValue || placeholder}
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
        onInvalid={(e) => {
          if (!resolveTyped) return;
          e.preventDefault();
          setInvalidSubmission(true);
          const input = e.currentTarget;
          const firstInvalid = Array.from(input.form?.elements ?? []).find(
            (field) => field instanceof HTMLInputElement && field.willValidate && !field.validity.valid,
          );
          if (firstInvalid === input) input.focus();
        }}
        onBlur={() => {
          setOpen(false);
          if (!unresolved) {
            setIsTyping(false);
            setSearchText("");
          }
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
          if (!open) inputRef.current?.focus();
          setOpen(!open);
        }}
        style={{
          gridArea: "1 / 1",
          placeSelf: "center end",
          marginRight: 4,
          zIndex: 1,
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

      {showIssue && (
        <div id={`${id}-error`} role="alert" style={{ color: "var(--err-ink)", fontSize: "var(--fs-xs)", marginTop: 4 }}>
          {message}
        </div>
      )}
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
            minWidth: "min(280px, 100%)",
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
                  tabIndex={-1}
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
    const key = text.toLowerCase();
    return options.find((o) => o.code.toLowerCase() === key || optionText(o).toLowerCase() === key)?.value ?? null;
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
