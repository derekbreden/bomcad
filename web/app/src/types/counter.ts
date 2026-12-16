export interface CounterCredit {
  credit_id: string;
  customer_id: string;
  customer_name: string;
  amount: string;
  available: string;
}

export interface CounterSale {
  pickup?: { order_id: string; line_no: number; shipment_id: string; order_version: number };
  returns?: { credit_id: string; date: string; quantity: string }[];
  company: string;
  currency: string;
  part_id: string;
  plant: string;
  storage_location: string;
  lot_id?: string;
  serial_no?: string;
  stock_event_id: string;
  unit: string;
  unit_cost: string;
  total_cost: string;
  payment: "cash" | "card" | "credit";
  credit?: CounterCredit;
  cash_tendered?: string;
  tax_rate: string;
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
  lines: [{ description: string; quantity: string; unit_price: string }];
}

export interface SaleRequest {
  receipt_id: string;
  date: string;
  currency: string;
  company: string;
  part_id: string;
  plant: string;
  storage_location: string;
  lot_id?: string;
  serial_no?: string;
  quantity: string;
  unit_price: string;
  tax_rate: string;
  amount_paid: string;
  payment: CounterSale["payment"];
  credit?: CounterCredit;
  cash_tendered?: string;
}

export interface PickupRequest extends SaleRequest {
  order_version: number;
  line_no: number;
  customer_id: string;
  confirmed: true;
}
