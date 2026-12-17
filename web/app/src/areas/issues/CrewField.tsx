import { useState } from "react";

type Props = {
  crews: string[];
  crewKeys?: ReadonlyMap<string, string>;
  initial?: string;
  label?: string;
  empty?: string;
  placeholder?: string;
  required?: boolean;
  disabled?: boolean;
  onChange?: (crew: string) => void;
};

export function CrewField({ crews, crewKeys, initial, label = "Assigned to", empty = "Unassigned", placeholder = empty,
  required, disabled, onChange }: Props) {
  const [crew, setCrew] = useState(initial ?? "");
  const [typing, setTyping] = useState(false);
  const keyOf = (value: string) => crewKeys?.get(value) ?? value;
  const saved = initial && !crews.includes(initial) ? [...crews, initial] : crews;
  const options = [...new Set(saved.map(keyOf))];
  const selected = keyOf(crew);
  const optionValue = (key: string) => {
    if (key === selected) return crew;
    return initial && key === keyOf(initial) ? initial : key;
  };
  const knownCrew = !crew || options.includes(selected);
  const choosing = options.length > 0 && !typing && knownCrew;
  const update = (value: string) => {
    setCrew(value);
    onChange?.(value);
  };
  const switchEntry = () => {
    if (!choosing && !knownCrew) update("");
    setTyping(choosing);
  };

  return <div>
    <label className="field">{label}
      {choosing ? <select className="select" name="crew" value={crew} required={required} disabled={disabled}
        onChange={event => update(event.target.value)}>
        <option value="">{empty}</option>
        {options.map(option => <option key={option} value={optionValue(option)}>{option}</option>)}
      </select> : <input className="input" name="crew" value={crew} placeholder={placeholder} required={required}
        pattern={required ? ".*\\S.*" : undefined} disabled={disabled} onChange={event => update(event.target.value)} />}
    </label>
    {options.length > 0 && <button type="button" className="btn-link" disabled={disabled} onClick={switchEntry}>
      {choosing ? "Enter a different crew" : "Choose a scheduled crew"}
    </button>}
  </div>;
}
