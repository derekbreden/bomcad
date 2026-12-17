import { useId, useState } from "react";
import { postalLines, type PostalAddress } from "../../lib/postalAddress";

export interface CustomerChoice {
  key: string;
  name: string;
  address: PostalAddress;
}

/**
 * The customer's name, offering the customers kept on this device as it is typed. Two people with
 * the same name are two choices, told apart by where they live.
 */
export function CustomerNameField({ value, choices = [], readOnly, onChange, onChoose }: {
  value: string;
  choices?: CustomerChoice[];
  readOnly?: boolean;
  onChange: (name: string) => void;
  onChoose: (choice: CustomerChoice) => void;
}) {
  const id = useId();
  const list = id + "-choices";
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const typed = value.trim().toLowerCase();
  const matches = typed ? choices.filter(choice => choice.name.toLowerCase().includes(typed)).slice(0, 6) : [];
  const showing = open && !readOnly && matches.length > 0;
  const choose = (choice: CustomerChoice) => {
    onChoose(choice);
    setOpen(false);
  };
  return <div className="sq-field gs-customer">
    <label htmlFor={id}>Customer</label>
    <input id={id} className="input" value={value} required readOnly={readOnly} autoComplete="off"
      role="combobox" aria-autocomplete="list" aria-expanded={showing} aria-controls={list}
      aria-activedescendant={showing ? `${list}-${active}` : undefined}
      onChange={event => { onChange(event.target.value); setOpen(true); setActive(0); }}
      onFocus={() => setOpen(true)} onBlur={() => setOpen(false)}
      onKeyDown={event => {
        if (!showing) return;
        if (event.key === "ArrowDown" || event.key === "ArrowUp") {
          event.preventDefault();
          setActive(current => (current + (event.key === "ArrowDown" ? 1 : matches.length - 1)) % matches.length);
        } else if (event.key === "Enter") {
          event.preventDefault();
          choose(matches[Math.min(active, matches.length - 1)]);
        } else if (event.key === "Escape") {
          setOpen(false);
        }
      }} />
    {showing && <ul className="gs-choices" role="listbox" id={list}>
      {matches.map((choice, index) => <li key={choice.key} id={`${list}-${index}`} role="option" aria-selected={index === active}
        onMouseDown={event => { event.preventDefault(); choose(choice); }} onMouseEnter={() => setActive(index)}>
        <strong>{choice.name}</strong>
        <span>{postalLines(choice.address).join(", ")}</span>
      </li>)}
    </ul>}
  </div>;
}
