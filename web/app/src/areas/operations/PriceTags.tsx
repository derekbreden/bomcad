import { Fragment, useState } from "react";
import { DrawerModal } from "../../components/DrawerModal";
import { PrintSheet } from "../../components/PrintSheet";
import { qrCode, qrSvg } from "../../kept/qr";
import { priceUnit } from "../../lib/stockUnits";
import "./priceTags.css";

interface Props {
  name: string;
  sku: string;
  shop: string;
  price: string;
  unit: string;
  /** Where the tag's code opens this item again, when the item lives somewhere it can be opened. */
  link?: string;
  onClose: () => void;
}

export function PriceTags({ name, sku, shop, price, unit, link, onClose }: Props) {
  const [copies, setCopies] = useState("1");
  const [blocked, setBlocked] = useState(false);
  const count = Number(copies);
  const valid = Number.isInteger(count) && count > 0 && count <= 100;
  const print = () => {
    if (!valid) return;
    try {
      window.print();
      setBlocked(false);
    } catch {
      setBlocked(true);
    }
  };
  const code = link ? qrCode(link) : undefined;
  const tag = <div className="shelf-price-tag">
    <header>{shop}</header>
    <div className="shelf-tag-name">{name}</div>
    <div className="shelf-tag-price">{priceUnit(price, unit)}</div>
    <footer>
      <span>{sku}</span>
      {code && <span className="shelf-tag-code" dangerouslySetInnerHTML={{ __html: qrSvg(code) }} />}
    </footer>
  </div>;
  return <DrawerModal open title="Price tags" width="sm" onClose={onClose}
    footer={<>
      <button type="button" className="btn" onClick={onClose}>Done</button>
      <button type="submit" form="print-price-tags" className="btn btn-primary" disabled={!valid}>
        {valid ? count === 1 ? "Print 1 tag" : "Print " + count + " tags" : "Print tags"}
      </button>
    </>}>
    <form className="stock-entry" id="print-price-tags" onSubmit={event => { event.preventDefault(); print(); }}>
      {tag}
      <PrintSheet className="price-tag-sheet">{() =>
        Array.from({ length: valid ? count : 0 }, (_, i) => <Fragment key={i}>{tag}</Fragment>)
      }</PrintSheet>
      <label className="field">Number of tags
        <input className="input" type="number" inputMode="numeric" min={1} max={100} required
          value={copies} onChange={event => setCopies(event.target.value)} />
      </label>
      {!valid && <span role="alert">Enter a whole number from 1 to 100.</span>}
      {blocked && <span role="alert">Couldn’t open Print. Try Print from the browser menu.</span>}
    </form>
  </DrawerModal>;
}
