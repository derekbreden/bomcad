export interface CounterCredit {
  credit_id: string;
  customer_id: string;
  customer_name: string;
  amount: string;
  available: string;
}

interface SaleStock {
  part_id: string;
  storage_location: string;
  lot_id?: string;
  serial_no?: string;
}

interface CounterStock extends SaleStock {
  stock_event_id: string;
  unit: string;
  unit_cost: string;
}

export interface CounterItemLine extends CounterStock {
  total_cost: string;
  subtotal: string;
  tax_amount: string;
  taxable?: boolean;
  line_tax_rate?: string;
}

interface Tender {
  company: string;
  currency: string;
  plant: string;
  payment: "cash" | "card" | "credit" | "split";
  credit?: CounterCredit;
  cash_tendered?: string;
  cash_amount?: string;
  card_amount?: string;
  tax_rate: string;
}

export type CounterSale = Tender & {
  pickup?: { order_id: string; line_no: number; shipment_id: string; order_version: number };
  returns?: { credit_id: string; date: string; quantity: string; line_no?: number }[];
  total_cost: string;
} & ((CounterStock & { items?: never }) | ({ items: CounterItemLine[] } & { [K in keyof CounterStock]?: never }));

export interface ReceiptLine {
  description: string;
  part_id?: string;
  quantity: string;
  unit_price: string;
}

export interface Receipt {
  invoice_id: string;
  date: string;
  counter_sale: CounterSale;
  subtotal: string;
  tax_amount: string;
  grand_total: string;
  amount_credited?: string;
  amount_paid: string;
  customer_id?: string;
  customer_name: string;
  lines: ReceiptLine[];
}

export interface SaleLine extends SaleStock {
  quantity: string;
  unit_price: string;
  taxable?: boolean;
  line_tax_rate?: string;
}

interface CounterRequest extends Tender {
  receipt_id: string;
  date: string;
  amount_paid: string;
}

export type SaleRequest = CounterRequest & SaleLine;

export interface BasketRequest extends CounterRequest {
  lines: SaleLine[];
}

export interface PickupRequest extends SaleRequest {
  order_version: number;
  line_no: number;
  customer_id: string;
  confirmed: true;
}
