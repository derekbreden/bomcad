use super::*;
use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, Dimension, EventId, InMemoryEventStore, Permission,
};
use bomcad_ledger::PreparedMovement;
use bomcad_master::{ItemKind, ItemRecord, check_item_mmsta_block};
use bomcad_ops::service::transfers::plant_stock_report;
use bomcad_platform_db::TenantDb;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CounterPayment {
    Cash,
    Card,
    Credit,
}

impl CounterPayment {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cash => "Cash",
            Self::Card => "Card",
            Self::Credit => "Store credit",
        }
    }

    fn account(self) -> Option<&'static str> {
        match self {
            Self::Cash => Some(small_biz_accounts::UNDEPOSITED_FUNDS),
            Self::Card => Some(small_biz_accounts::PROCESSOR_CLEARING),
            Self::Credit => None,
        }
    }
}

/// The amount the customer used and the memo balance they saw before this sale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CounterCredit {
    pub credit_id: String,
    pub customer_id: String,
    pub customer_name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub available: Decimal,
}

impl CounterCredit {
    fn resolve<'a>(&self, invoices: &'a [BooksInvoice]) -> ErpResult<&'a BooksInvoice> {
        let memo = credits::open_credit(invoices, &self.credit_id, self.available)?;
        if self.customer_id != memo.customer_id
            || self.customer_name != memo.customer_name
            || memo.customer_name.is_empty()
            || memo.customer_name.eq_ignore_ascii_case("Walk-in")
        {
            return Err(ErpError::Validation(
                "Choose a credit memo for the customer at the counter.".into(),
            ));
        }
        Ok(memo)
    }
}

/// The stock and tender behind a paid receipt. Selling prices and tax stay on the invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CounterSale {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub returns: Vec<ReceiptReturn>,
    pub company: CompanyCode,
    pub currency: Currency,
    pub part_id: String,
    pub plant: PlantId,
    pub storage_location: StorageLocation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    pub stock_event_id: EventId,
    pub unit: Unit,
    pub inventory_class: InventoryClass,
    pub valuation_method: ValuationMethod,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cost: Decimal,
    pub payment: CounterPayment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit: Option<CounterCredit>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub cash_tendered: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_rate: Decimal,
}

#[derive(Deserialize)]
pub(crate) struct CounterSaleRequest {
    company: CompanyCode,
    receipt_id: String,
    date: NaiveDate,
    part_id: String,
    plant: PlantId,
    storage_location: StorageLocation,
    lot_id: Option<LotId>,
    serial_no: Option<SerialNo>,
    #[serde(deserialize_with = "de_decimal_flex")]
    quantity: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    unit_price: Decimal,
    currency: Currency,
    #[serde(deserialize_with = "de_decimal_flex")]
    tax_rate: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    amount_paid: Decimal,
    payment: CounterPayment,
    credit: Option<CounterCredit>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    cash_tendered: Option<Decimal>,
    #[serde(default)]
    confirmed: bool,
}

impl CounterSaleRequest {
    fn credit_amount(&self) -> Decimal {
        self.credit.as_ref().map_or(Decimal::ZERO, |c| c.amount)
    }

    fn validate(&self, ws: &BooksWorkspace) -> ErpResult<Decimal> {
        if !self.confirmed {
            return Err(ErpError::Validation(
                "Confirm the payment before recording this sale.".into(),
            ));
        }
        if &self.company != ws.company() {
            return Err(ErpError::Validation(
                "Check the company for this sale.".into(),
            ));
        }
        if self.receipt_id.is_empty()
            || self.receipt_id.len() > 48
            || !self
                .receipt_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(ErpError::Validation(
                "Use letters, numbers and dashes for the receipt number.".into(),
            ));
        }
        let ccy = ws.currency();
        if self.currency != ccy {
            return Err(ErpError::CurrencyMismatch {
                expected: ccy,
                actual: self.currency,
            });
        }
        if self.quantity <= Decimal::ZERO
            || self.quantity.normalize().scale() > 6
            || self.serial_no.is_some() && self.quantity != Decimal::ONE
        {
            return Err(ErpError::Validation(
                "Enter a positive quantity. Sell one at a time for a serial number.".into(),
            ));
        }
        if self.unit_price <= Decimal::ZERO || self.unit_price != round_ccy(self.unit_price, ccy) {
            return Err(ErpError::Validation(format!(
                "Enter a positive selling price in {ccy}."
            )));
        }
        if self.tax_rate < Decimal::ZERO
            || self.tax_rate > Decimal::from(100)
            || self.tax_rate.normalize().scale() > 4
        {
            return Err(ErpError::Validation(
                "Enter the sales tax percentage or zero for no tax.".into(),
            ));
        }
        let overflow =
            || ErpError::Validation("Check the quantity and price. The total is too large.".into());
        let subtotal = round_ccy(
            self.quantity
                .checked_mul(self.unit_price)
                .ok_or_else(overflow)?,
            ccy,
        );
        let tax = round_ccy(
            subtotal
                .checked_mul(self.tax_rate / Decimal::from(100))
                .ok_or_else(overflow)?,
            ccy,
        );
        if subtotal.is_zero() || subtotal.checked_add(tax) != Some(self.amount_paid) {
            return Err(ErpError::Validation(
                "Check the price, sales tax and amount paid. The totals differ.".into(),
            ));
        }
        let credit = self.credit_amount();
        if self.credit.is_some() && (credit <= Decimal::ZERO || credit > self.amount_paid) {
            return Err(ErpError::Validation(
                "Enter a positive credit up to the sale total.".into(),
            ));
        }
        let remaining = self.amount_paid - credit;
        if remaining.is_zero() != (self.payment == CounterPayment::Credit) {
            return Err(ErpError::Validation(if remaining.is_zero() {
                "Store credit covers this sale. Remove the other payment.".into()
            } else {
                "Choose cash or card for the balance after store credit.".into()
            }));
        }
        if let Some(cash) = self.cash_tendered {
            if self.payment != CounterPayment::Cash {
                return Err(ErpError::Validation(
                    "Remove the cash amount or choose cash as the payment.".into(),
                ));
            }
            if cash < remaining || cash != round_ccy(cash, ccy) {
                return Err(ErpError::Validation(format!(
                    "Enter enough cash to cover the balance in {ccy}."
                )));
            }
        }
        Ok(tax)
    }

    fn matches(&self, prior: &BooksInvoice) -> bool {
        let (Some(sale), [line]) = (&prior.counter_sale, prior.lines.as_slice()) else {
            return false;
        };
        prior.date == self.date
            && prior.grand_total == self.amount_paid
            && line.quantity == self.quantity
            && line.unit_price == self.unit_price
            && sale.tax_rate == self.tax_rate
            && sale.payment == self.payment
            && sale.credit == self.credit
            && sale.cash_tendered == self.cash_tendered
            && sale.part_id == self.part_id
            && sale.plant == self.plant
            && sale.storage_location == self.storage_location
            && sale.lot_id == self.lot_id
            && sale.serial_no == self.serial_no
    }

    fn prepare_stock(
        &self,
        ws: &BooksWorkspace,
        actor: &Actor,
        db: &TenantDb,
        item: &ItemRecord,
    ) -> ErpResult<(PreparedMovement, CounterSale)> {
        let key = StockKey::new(
            ws.company().clone(),
            self.plant.clone(),
            self.storage_location.clone(),
            item.id.clone(),
            StockBucket::Unrestricted,
            self.lot_id.clone(),
            self.serial_no.clone(),
        );
        let ledger = StockLedger::project(db, ws.company())?;
        let position = ledger.position(&key).ok_or_else(|| {
            ErpError::Validation(format!(
                "{} is not on this shelf. Check the location and lot.",
                item.name
            ))
        })?;
        if position.base_unit != item.base_unit || position.currency != ws.currency() {
            return Err(ErpError::Validation(
                "Check the stock unit and currency against the catalog.".into(),
            ));
        }
        if position.base_unit.dimension() == Dimension::Count && !self.quantity.fract().is_zero() {
            return Err(ErpError::Validation(
                "Enter a whole quantity for this item.".into(),
            ));
        }
        let plant_stock = plant_stock_report(db, actor, ws.company(), Some(self.part_id.clone()))
            .map_err(|e| ErpError::Storage(e.to_string()))?
            .stock(&self.part_id, self.plant.as_str());
        let days = item.min_remaining_shelf_life_days.unwrap_or_default();
        let usable =
            ledger.available_for_part_on_date(&item.id, Some(&self.plant), self.date, days);
        let spare =
            (usable - plant_stock.open_demand_qty - plant_stock.safety_stock).max(Decimal::ZERO);
        let available = ledger
            .usable_on_date_with_mhdrz(&key, self.date, days)
            .min(spare)
            .min(plant_stock.transferable());
        if self.quantity > available {
            return Err(ErpError::Validation(format!(
                "{} has {} {} available for sale at {} after orders and reserves.",
                item.name,
                available.normalize(),
                item.base_unit,
                self.storage_location
            )));
        }
        let policy = LedgerPolicy::new(ws.currency())
            .with_writer(BOOKS_WRITER_ID)
            .with_company_part(
                ws.company().clone(),
                PartValuationConfig::new(
                    item.id.clone(),
                    item.base_unit,
                    position.valuation_method,
                    position.inventory_class,
                    ws.currency(),
                ),
            );
        let mut request = MovementRequest::sales_delivery(
            ws.company().clone(),
            self.plant.clone(),
            self.storage_location.clone(),
            item.id.clone(),
            Qty::new(self.quantity, item.base_unit),
            self.date,
            &self.receipt_id,
        )
        .with_reason("Counter sale");
        request.lot_id = self.lot_id.clone();
        request.serial_no = self.serial_no.clone();
        let issued =
            LedgerService::prepare_movement_with_ids(db, actor, &policy, request, None, None)?;
        let cost = issued.total_value.amount;
        let sale = CounterSale {
            returns: Vec::new(),
            company: ws.company().clone(),
            currency: ws.currency(),
            part_id: self.part_id.clone(),
            plant: self.plant.clone(),
            storage_location: self.storage_location.clone(),
            lot_id: self.lot_id.clone(),
            serial_no: self.serial_no.clone(),
            stock_event_id: issued.stock_event_id,
            unit: item.base_unit,
            inventory_class: position.inventory_class,
            valuation_method: position.valuation_method,
            unit_cost: UnitCost::from_total_and_qty(cost, self.quantity, ws.currency())?.amount(),
            total_cost: cost,
            payment: self.payment,
            credit: self.credit.clone(),
            cash_tendered: self.cash_tendered,
            tax_rate: self.tax_rate,
        };
        Ok((issued, sale))
    }

    fn invoice(
        &self,
        item: ItemRecord,
        tax: Decimal,
        memo: Option<&BooksInvoice>,
    ) -> CreateInvoiceRequest {
        let (customer_id, customer_name) = match memo {
            Some(m) => (m.customer_id.clone(), m.customer_name.clone()),
            None => (format!("WALK-IN-{}", self.receipt_id), "Walk-in".into()),
        };
        CreateInvoiceRequest {
            invoice_id: self.receipt_id.clone(),
            date: self.date,
            due_date: Some(self.date),
            customer_id,
            customer_name,
            shipment_id: None,
            estimate_id: None,
            revenue_account: item.revenue_account.map(|a| a.0),
            lines: vec![InvoiceLineInput {
                part_id: self.part_id.clone(),
                description: item.name,
                is_service: false,
                quantity: self.quantity,
                unit_price: self.unit_price,
            }],
            tax_amount: Some(tax),
            tax_note: if self.tax_rate.is_zero() {
                "No sales tax charged".into()
            } else {
                format!("Sales tax at {}%", self.tax_rate.normalize())
            },
            sign_off: ActionSignOff::default(),
        }
    }
}

/// Holding the writer from the availability check through settlement protects commitments
/// that live in master records as well as reservations in the stock ledger.
pub(crate) fn record_counter_sale(
    ws: &BooksWorkspace,
    actor: &Actor,
    req: CounterSaleRequest,
) -> ErpResult<BooksInvoice> {
    for permission in [
        Permission::WriteSales,
        Permission::PostStock,
        Permission::PostInvoice,
        Permission::PostJournal,
    ] {
        Authorizer::check(actor, permission, ws.company(), Some(&req.plant))?;
    }
    let tax = req.validate(ws)?;
    let db = ws.tenant_db().ok_or_else(|| {
        ErpError::Validation("Open the company’s inventory to record a counter sale.".into())
    })?;
    db.with_writer_tx(|tx| {
        let prior = list_customer_invoices(ws, NaiveDate::MAX)?.invoices;
        if let Some(prior) = prior.iter().find(|inv| inv.invoice_id == req.receipt_id) {
            if req.matches(prior) {
                return Ok(prior.clone());
            }
            return Err(ErpError::Validation(format!(
                "Receipt {} already exists with different details. Check Money In.",
                req.receipt_id
            )));
        }

        let stored = MasterStore::get::<ItemRecord>(tx, &req.part_id)?
            .filter(|i| i.company == *ws.company() && i.status == "active")
            .ok_or_else(|| {
                ErpError::Validation("Choose an active stock item in this company.".into())
            })?;
        let item = stored.data;
        if !matches!(
            item.kind,
            ItemKind::Purchased | ItemKind::Manufactured | ItemKind::RawBarStock
        ) || item
            .plant_mrp
            .get(req.plant.as_str())
            .and_then(|p| p.discontinuation_date)
            .is_some_and(|d| d <= req.date)
            || check_item_mmsta_block(tx, &req.part_id, req.plant.as_str(), "SO").is_err()
        {
            return Err(ErpError::Validation(format!(
                "{} is not available for sale here.",
                item.name
            )));
        }
        let memo = req.credit.as_ref().map(|c| c.resolve(&prior)).transpose()?;
        let (issue, sale) = req.prepare_stock(ws, actor, db, &item)?;
        let PreparedInvoice {
            mut invoice,
            events,
            ..
        } = prepare_invoice(
            ws,
            actor,
            req.invoice(item, tax, memo).into(),
            Some(sale),
            &prior,
        )?;

        let staged = InMemoryEventStore::fork_from(db.as_ref())?;
        let start = staged.latest_seq()?;
        staged.append(&issue.events)?;
        staged.append(&events)?;
        let engine = build_finance_engine(ws)?;
        let credit = req.credit_amount();
        if let Some(memo) = memo {
            let used = credits::stage_credit(ws, &staged, actor, memo, &invoice, credit, req.date)?;
            staged.append(&[used])?;
        }
        if let Some(code) = req.payment.account() {
            let account = require_active_account(&load_accounts_catalog(ws)?, code)?;
            let payment = ArReceiptRequest {
                receipt_id: req.receipt_id.clone(),
                company: ws.company().clone(),
                invoice_id: req.receipt_id.clone(),
                receipt_date: req.date,
                amount: req.amount_paid - credit,
                currency: ws.currency(),
                fx_rate_to_functional: Decimal::ONE,
                cash_account: Some(account.code),
                reference: format!("{} · {}", req.payment.label(), req.receipt_id),
            };
            engine.post_ar_receipt(&staged, actor, &payment)?;
        }
        let batch = staged.query(&EventFilter {
            since_seq: Some(start),
            ..Default::default()
        })?;
        TenantDb::append_expected_in_tx(
            tx,
            &[
                ("books_invoice", &req.receipt_id, 0),
                ("ar", &req.receipt_id, 0),
                ("journal", &invoice.journal_entry_id, 0),
                (
                    "stock",
                    &issue.stock_aggregate_id,
                    issue.stock_expected_version,
                ),
            ],
            &batch,
        )?;
        invoice.activity = engine
            .receivables(&staged, ws.company(), req.date)?
            .activity
            .remove(&req.receipt_id)
            .unwrap_or_default();
        invoice.amount_paid = activity_sum(&invoice.activity, ReceivableAction::Payment);
        invoice.amount_credited = activity_sum(&invoice.activity, ReceivableAction::Credit);
        if invoice.amount_credited != credit || invoice.amount_paid != invoice.grand_total - credit
        {
            return Err(ErpError::Validation(
                "The payments do not match the sale total. Check the credit and payment.".into(),
            ));
        }
        invoice.open_amount = Decimal::ZERO;
        invoice.status = "paid".into();
        Ok(invoice)
    })
}
