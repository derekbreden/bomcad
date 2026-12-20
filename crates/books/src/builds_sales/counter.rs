use super::*;
use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, Dimension, EventId, InMemoryEventStore, Permission,
};
use bomcad_master::{ItemKind, ItemRecord, SalesOrderRecord, check_item_mmsta_block};
use bomcad_ops::service::transfers::{PlantStockReport, plant_stock_report};
use bomcad_platform_db::TenantDb;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CounterPayment {
    Cash,
    Card,
    Credit,
    Split,
}

impl CounterPayment {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cash => "Cash",
            Self::Card => "Card",
            Self::Credit => "Store credit",
            Self::Split => "Split (cash & card)",
        }
    }

    fn account(self) -> Option<&'static str> {
        match self {
            Self::Cash => Some(small_biz_accounts::UNDEPOSITED_FUNDS),
            Self::Card => Some(small_biz_accounts::PROCESSOR_CLEARING),
            Self::Credit | Self::Split => None,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CounterPickup {
    pub order_id: String,
    pub order_version: u64,
    pub line_no: u32,
    pub shipment_id: String,
}

/// The exact shelf, cost and rounded amounts for one invoice line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CounterItem {
    pub part_id: String,
    pub storage_location: StorageLocation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_event_id: Option<EventId>,
    #[serde(default)]
    pub is_service: bool,
    pub unit: Unit,
    pub inventory_class: InventoryClass,
    pub valuation_method: ValuationMethod,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_cost: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub subtotal: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub tax_amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taxable: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub line_tax_rate: Option<Decimal>,
}

impl CounterItem {
    pub(crate) fn identifiers(&self) -> impl Iterator<Item = String> {
        self.lot_id
            .iter()
            .map(|lot| format!("Lot {lot}"))
            .chain(self.serial_no.iter().map(|serial| format!("Serial {serial}")))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum CounterStock {
    Basket {
        items: Vec<CounterItem>,
        #[serde(with = "rust_decimal::serde::str")]
        total_cost: Decimal,
    },
    Single(Box<CounterItem>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CounterSale {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pickup: Option<CounterPickup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub returns: Vec<ReceiptReturn>,
    pub company: CompanyCode,
    pub currency: Currency,
    pub plant: PlantId,
    #[serde(flatten)]
    stock: CounterStock,
    pub payment: CounterPayment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit: Option<CounterCredit>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub cash_tendered: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub cash_amount: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub card_amount: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_rate: Decimal,
}

impl CounterSale {
    pub fn items(&self) -> &[CounterItem] {
        match &self.stock {
            CounterStock::Single(item) => std::slice::from_ref(item),
            CounterStock::Basket { items, .. } => items,
        }
    }

    pub fn total_cost(&self) -> Decimal {
        match &self.stock {
            CounterStock::Single(item) => item.total_cost,
            CounterStock::Basket { total_cost, .. } => *total_cost,
        }
    }

    pub(crate) fn returned_quantity(&self, line_no: usize) -> Decimal {
        self.returns
            .iter()
            .filter(|r| r.line_no == line_no)
            .map(|r| r.quantity)
            .sum()
    }

    pub(crate) fn repeated_parts(&self) -> std::collections::BTreeSet<&str> {
        let mut seen = std::collections::BTreeSet::new();
        self.items()
            .iter()
            .map(|item| item.part_id.as_str())
            .filter(|&part| !seen.insert(part))
            .collect()
    }

    pub(super) fn project(&mut self, subtotal: Decimal, tax: Decimal, returns: Vec<ReceiptReturn>) {
        if let CounterStock::Single(item) = &mut self.stock {
            item.subtotal = subtotal;
            item.tax_amount = tax;
        }
        self.returns = returns;
    }
}

fn default_counter_storage_location() -> StorageLocation {
    StorageLocation::new("")
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CounterLine {
    pub part_id: String,
    #[serde(default = "default_counter_storage_location")]
    pub storage_location: StorageLocation,
    pub lot_id: Option<LotId>,
    pub serial_no: Option<SerialNo>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub quantity: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub unit_price: Decimal,
    #[serde(default)]
    pub taxable: Option<bool>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub line_tax_rate: Option<Decimal>,
}

fn counter_lines<'de, D: serde::Deserializer<'de>>(data: D) -> Result<Vec<CounterLine>, D::Error> {
    use serde::de::Error;
    use serde_json::{Map, Value, from_value};

    let mut fields = Map::deserialize(data)?;
    let lines = fields.remove("lines");
    fields.retain(|k, _| {
        matches!(
            k.as_str(),
            "part_id"
                | "storage_location"
                | "lot_id"
                | "serial_no"
                | "quantity"
                | "unit_price"
                | "taxable"
                | "line_tax_rate"
        )
    });
    match lines {
        Some(items) if fields.is_empty() => from_value(items),
        Some(_) => return Err(D::Error::custom("Include each item only once in the sale.")),
        None => from_value(Value::Object(fields)).map(|line| vec![line]),
    }
    .map_err(D::Error::custom)
}

#[derive(Debug, Clone, Deserialize)]
pub struct CounterSaleRequest {
    pub company: CompanyCode,
    pub receipt_id: String,
    pub date: NaiveDate,
    pub plant: PlantId,
    #[serde(flatten, deserialize_with = "counter_lines")]
    pub lines: Vec<CounterLine>,
    pub currency: Currency,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub tax_rate: Decimal,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount_paid: Decimal,
    pub payment: CounterPayment,
    pub credit: Option<CounterCredit>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub cash_tendered: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub cash_amount: Option<Decimal>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub card_amount: Option<Decimal>,
    #[serde(default)]
    pub confirmed: bool,
}

impl CounterSaleRequest {
    fn credit_amount(&self) -> Decimal {
        self.credit.as_ref().map_or(Decimal::ZERO, |c| c.amount)
    }

    fn effective_line_tax_rate(&self, line: &CounterLine) -> ErpResult<Decimal> {
        if line.taxable == Some(false) {
            if line.line_tax_rate.is_some_and(|r| !r.is_zero()) {
                return Err(ErpError::Validation(
                    "Choose either tax-exempt or a positive line tax rate.".into(),
                ));
            }
            return Ok(Decimal::ZERO);
        }
        Ok(line.line_tax_rate.unwrap_or(self.tax_rate))
    }

    /// The tax and total for the same item, whether collected now or held for pickup.
    pub fn amounts(
        quantity: Decimal,
        unit_price: Decimal,
        tax_rate: Decimal,
        ccy: Currency,
    ) -> ErpResult<(Decimal, Decimal)> {
        if quantity <= Decimal::ZERO || quantity.normalize().scale() > 6 {
            return Err(ErpError::Validation(
                "Enter a positive quantity. Sell one at a time for a serial number.".into(),
            ));
        }
        if unit_price <= Decimal::ZERO || unit_price != round_ccy(unit_price, ccy) {
            return Err(ErpError::Validation(format!(
                "Enter a positive selling price in {ccy}."
            )));
        }
        if tax_rate < Decimal::ZERO
            || tax_rate > Decimal::from(100)
            || tax_rate.normalize().scale() > 4
        {
            return Err(ErpError::Validation(
                "Enter the sales tax percentage or zero for no tax.".into(),
            ));
        }
        let overflow =
            || ErpError::Validation("Check the quantity and price. The total is too large.".into());
        let subtotal = round_ccy(quantity.checked_mul(unit_price).ok_or_else(overflow)?, ccy);
        let tax = round_ccy(
            subtotal
                .checked_mul(tax_rate / Decimal::from(100))
                .ok_or_else(overflow)?,
            ccy,
        );
        if subtotal.is_zero() {
            return Err(ErpError::Validation(
                "Enter an item total above zero.".into(),
            ));
        }
        Ok((tax, subtotal.checked_add(tax).ok_or_else(overflow)?))
    }

    fn validate(&self, ws: &BooksWorkspace) -> ErpResult<Vec<LineAmounts>> {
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
        if self.lines.is_empty() {
            return Err(ErpError::Validation("Add an item to the sale.".into()));
        }
        let mut total = Decimal::ZERO;
        let mut amounts = Vec::with_capacity(self.lines.len());
        for line in &self.lines {
            if line.serial_no.is_some() && line.quantity != Decimal::ONE {
                return Err(ErpError::Validation(
                    "Sell one at a time for a serial number.".into(),
                ));
            }
            let line_rate = self.effective_line_tax_rate(line)?;
            let (tax, paid) = Self::amounts(line.quantity, line.unit_price, line_rate, ccy)?;
            total = total.checked_add(paid).ok_or_else(|| {
                ErpError::Validation(
                    "Check the quantities and prices. The sale total is too large.".into(),
                )
            })?;
            amounts.push(LineAmounts {
                subtotal: paid - tax,
                tax,
            });
        }
        if total != self.amount_paid {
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
                "Choose cash, card, or split payment for the balance after store credit.".into()
            }));
        }
        if self.payment == CounterPayment::Split {
            let (Some(cash_amt), Some(card_amt)) = (self.cash_amount, self.card_amount) else {
                return Err(ErpError::Validation(
                    "Enter both cash_amount and card_amount for a split payment.".into(),
                ));
            };
            if cash_amt <= Decimal::ZERO
                || card_amt <= Decimal::ZERO
                || cash_amt != round_ccy(cash_amt, ccy)
                || card_amt != round_ccy(card_amt, ccy)
            {
                return Err(ErpError::Validation(format!(
                    "Enter positive cash and card amounts in {ccy} for a split payment."
                )));
            }
            if cash_amt + card_amt != remaining {
                return Err(ErpError::Validation(
                    "Check the cash and card amounts. They must equal the balance due.".into(),
                ));
            }
            if let Some(cash) = self.cash_tendered
                && (cash < cash_amt || cash != round_ccy(cash, ccy))
            {
                return Err(ErpError::Validation(format!(
                    "Enter enough cash to cover the cash portion in {ccy}."
                )));
            }
        } else {
            if self.cash_amount.is_some() || self.card_amount.is_some() {
                return Err(ErpError::Validation(
                    "Choose split payment to divide the balance between cash and card.".into(),
                ));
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
        }
        Ok(amounts)
    }

    fn matches(&self, prior: &BooksInvoice) -> bool {
        let Some(sale) = &prior.counter_sale else {
            return false;
        };
        prior.date == self.date
            && prior.grand_total == self.amount_paid
            && sale.tax_rate == self.tax_rate
            && sale.payment == self.payment
            && sale.credit == self.credit
            && sale.cash_tendered == self.cash_tendered
            && sale.cash_amount == self.cash_amount
            && sale.card_amount == self.card_amount
            && sale.plant == self.plant
            && self.lines.len() == prior.lines.len()
            && self.lines.len() == sale.items().len()
            && self
                .lines
                .iter()
                .zip(&prior.lines)
                .zip(sale.items())
                .all(|((line, price), item)| {
                    price.quantity == line.quantity
                        && price.unit_price == line.unit_price
                        && item.part_id == line.part_id
                        && item.storage_location == line.storage_location
                        && item.lot_id == line.lot_id
                        && item.serial_no == line.serial_no
                        && item.taxable == line.taxable
                        && item.line_tax_rate == line.line_tax_rate
                })
    }

    fn stock_key(&self, line: &CounterLine) -> StockKey {
        StockKey::new(
            self.company.clone(),
            self.plant.clone(),
            line.storage_location.clone(),
            PartId::new(&line.part_id),
            StockBucket::Unrestricted,
            line.lot_id.clone(),
            line.serial_no.clone(),
        )
    }

    fn issue_stock(
        &self,
        staged: &InMemoryEventStore,
        actor: &Actor,
        report: &PlantStockReport,
        line: &CounterLine,
        item: &ItemRecord,
    ) -> ErpResult<EventId> {
        let key = self.stock_key(line);
        let ledger = StockLedger::project(staged, &self.company)?;
        let position = ledger.position(&key).ok_or_else(|| {
            ErpError::Validation(format!(
                "{} is not on this shelf. Check the location and lot.",
                item.name
            ))
        })?;
        if position.base_unit != item.base_unit || position.currency != self.currency {
            return Err(ErpError::Validation(
                "Check the stock unit and currency against the catalog.".into(),
            ));
        }
        if position.base_unit.dimension() == Dimension::Count && !line.quantity.fract().is_zero() {
            return Err(ErpError::Validation(format!(
                "Enter a whole quantity for {}.",
                item.name
            )));
        }
        let plant_stock = report.stock(&line.part_id, self.plant.as_str());
        let days = item.min_remaining_shelf_life_days.unwrap_or_default();
        let usable =
            ledger.available_for_part_on_date(&item.id, Some(&self.plant), self.date, days);
        let available = ledger
            .usable_on_date_with_mhdrz(&key, self.date, days)
            .min(plant_stock.available_for_sale(usable));
        if line.quantity > available {
            return Err(ErpError::Validation(format!(
                "{} has {} {} available for sale at {} after orders and reserves.",
                item.name,
                available.normalize(),
                item.base_unit,
                line.storage_location
            )));
        }
        let policy = LedgerPolicy::new(self.currency)
            .with_writer(BOOKS_WRITER_ID)
            .with_company_part(
                self.company.clone(),
                PartValuationConfig::new(
                    item.id.clone(),
                    item.base_unit,
                    position.valuation_method,
                    position.inventory_class,
                    self.currency,
                ),
            );
        let mut request = MovementRequest::sales_delivery(
            self.company.clone(),
            self.plant.clone(),
            line.storage_location.clone(),
            item.id.clone(),
            Qty::new(line.quantity, item.base_unit),
            self.date,
            &self.receipt_id,
        )
        .with_reason("Counter sale");
        request.lot_id = line.lot_id.clone();
        request.serial_no = line.serial_no.clone();
        Ok(LedgerService::post_movement(staged, actor, &policy, request)?.stock_event_id)
    }
}

fn check_counter_price_authorization(
    actor: &Actor,
    company: &CompanyCode,
    plant: &PlantId,
    line: &CounterLine,
    item: &ItemRecord,
    actual_unit_cost: Option<Decimal>,
    currency: Currency,
) -> ErpResult<()> {
    let list_price = (item.default_sell_price > Decimal::ZERO)
        .then(|| round_ccy(item.default_sell_price, currency));
    let std_cost = (item.standard_unit_cost_6dp > Decimal::ZERO)
        .then(|| round_ccy(item.standard_unit_cost_6dp, currency));
    let fifo_cost = actual_unit_cost
        .filter(|c| *c > Decimal::ZERO)
        .map(|c| round_ccy(c, currency));

    let below_list = list_price.is_some_and(|p| line.unit_price < p);
    let below_std_cost = std_cost.is_some_and(|c| line.unit_price < c);
    let below_fifo_cost = fifo_cost.is_some_and(|c| line.unit_price < c);

    if below_list || below_std_cost || below_fifo_cost {
        Authorizer::check(actor, Permission::OverridePrice, company, Some(plant)).map_err(|_| {
            let reference = if let Some(p) = list_price.filter(|p| line.unit_price < *p) {
                format!("the catalog price of {p} {currency}")
            } else if let Some(c) = fifo_cost.filter(|c| line.unit_price < *c) {
                format!("the stock cost of {c} {currency}")
            } else {
                format!(
                    "the standard cost of {} {currency}",
                    std_cost.unwrap_or(Decimal::ZERO)
                )
            };
            ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: format!(
                    "{} (selling {} at {} {currency} is below {reference}; manager approval is required)",
                    Permission::OverridePrice,
                    item.name,
                    line.unit_price
                ),
                company: company.to_string(),
            }
        })?;
    }
    Ok(())
}

pub fn check_counter_permissions(
    actor: &Actor,
    company: &CompanyCode,
    plant: &PlantId,
) -> ErpResult<()> {
    for permission in [
        Permission::WriteSales,
        Permission::PostStock,
        Permission::PostInvoice,
        Permission::CollectPayment,
    ] {
        Authorizer::check(actor, permission, company, Some(plant))?;
    }
    Ok(())
}

pub fn counter_stock_item(
    db: &TenantDb,
    company: &CompanyCode,
    plant: &PlantId,
    part: &str,
    date: NaiveDate,
) -> ErpResult<ItemRecord> {
    db.with_reader(|tx| {
        let stored = MasterStore::get::<ItemRecord>(tx, part)?
            .filter(|i| &i.company == company && i.status == "active")
            .ok_or_else(|| {
                ErpError::Validation("Choose an active stock item in this company.".into())
            })?;
        let item = stored.data;
        if !matches!(
            item.kind,
            ItemKind::Purchased
                | ItemKind::Manufactured
                | ItemKind::RawBarStock
                | ItemKind::Service
        ) || item
            .plant_mrp
            .get(plant.as_str())
            .and_then(|p| p.discontinuation_date)
            .is_some_and(|d| d <= date)
            || check_item_mmsta_block(tx, part, plant.as_str(), "SO").is_err()
        {
            return Err(ErpError::Validation(format!(
                "{} is not available for sale here.",
                item.name
            )));
        }
        Ok(item)
    })
}

struct LineAmounts {
    subtotal: Decimal,
    tax: Decimal,
}

/// Both walk-ins and pickups settle every goods issue on one paid invoice.
pub struct CounterCheckout<'a> {
    ws: &'a BooksWorkspace,
    actor: &'a Actor,
    req: &'a CounterSaleRequest,
    amounts: Vec<LineAmounts>,
    prior: Vec<BooksInvoice>,
    pickup: Option<(CounterPickup, &'a SalesOrderRecord)>,
}

impl<'a> CounterCheckout<'a> {
    pub fn begin(
        ws: &'a BooksWorkspace,
        actor: &'a Actor,
        req: &'a CounterSaleRequest,
        pickup: Option<(CounterPickup, &'a SalesOrderRecord)>,
    ) -> ErpResult<Self> {
        check_counter_permissions(actor, ws.company(), &req.plant)?;
        let amounts = req.validate(ws)?;
        let prior = list_customer_invoices(ws, NaiveDate::MAX)?.invoices;
        Ok(Self {
            ws,
            actor,
            req,
            amounts,
            prior,
            pickup,
        })
    }

    pub fn existing(&self) -> ErpResult<Option<BooksInvoice>> {
        let req = self.req;
        let prior = &self.prior;
        if let Some(prior) = prior.iter().find(|inv| inv.invoice_id == req.receipt_id) {
            if req.matches(prior)
                && prior.counter_sale.as_ref().and_then(|s| s.pickup.as_ref())
                    == self.pickup.as_ref().map(|(link, _)| link)
                && self
                    .pickup
                    .as_ref()
                    .is_none_or(|(_, order)| prior.customer_id == order.customer_id.as_str())
            {
                return Ok(Some(prior.clone()));
            }
            return Err(ErpError::Validation(format!(
                "Receipt {} already exists with different details. Check Money In.",
                req.receipt_id
            )));
        }

        Ok(None)
    }

    fn invoice_lines(
        &self,
        staged: &InMemoryEventStore,
        issued: Vec<(Option<EventId>, ItemRecord)>,
    ) -> ErpResult<(CounterStock, Vec<InvoiceLineV2>)> {
        let mismatch =
            || ErpError::Validation("The items handed over differ from the receipt.".into());
        let req = self.req;
        if issued.is_empty() || issued.len() != req.lines.len() {
            return Err(mismatch());
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut lines = Vec::with_capacity(issued.len());
        let mut items = Vec::with_capacity(issued.len());
        for ((line, amounts), (stock_event_opt, item)) in
            req.lines.iter().zip(&self.amounts).zip(issued)
        {
            if item.id.as_str() != line.part_id {
                return Err(mismatch());
            }
            if item.kind == ItemKind::Service {
                if stock_event_opt.is_some() || line.lot_id.is_some() || line.serial_no.is_some() {
                    return Err(mismatch());
                }
                items.push(CounterItem {
                    part_id: line.part_id.clone(),
                    storage_location: line.storage_location.clone(),
                    lot_id: None,
                    serial_no: None,
                    stock_event_id: None,
                    is_service: true,
                    unit: item.base_unit,
                    inventory_class: InventoryClass::FinishedGoods,
                    valuation_method: ValuationMethod::Fifo,
                    unit_cost: Decimal::ZERO,
                    total_cost: Decimal::ZERO,
                    subtotal: amounts.subtotal,
                    tax_amount: amounts.tax,
                    taxable: line.taxable,
                    line_tax_rate: line.line_tax_rate,
                });
                let mut invoice_line: InvoiceLineV2 = InvoiceLineInput {
                    part_id: line.part_id.clone(),
                    description: item.name,
                    is_service: true,
                    quantity: line.quantity,
                    unit_price: line.unit_price,
                }
                .into();
                invoice_line.revenue_account = item.revenue_account.map(|code| code.0);
                lines.push(invoice_line);
                continue;
            }
            let stock_event_id = stock_event_opt.ok_or_else(mismatch)?;
            let event = staged.get(stock_event_id)?.ok_or_else(mismatch)?;
            let issue: StockEventPayload = serde_json::from_value(event.payload)?;
            if !seen.insert(stock_event_id)
                || event.company != req.company
                || issue.movement_type != MovementType::SalesDelivery
                || issue.source_key.as_ref() != Some(&req.stock_key(line))
                || issue.base_qty != line.quantity
                || issue.base_unit != item.base_unit
                || issue.currency != req.currency
                || issue.posting_date != req.date
            {
                return Err(mismatch());
            }
            let cost = issue.total_value;
            let actual_unit_cost =
                UnitCost::from_total_and_qty(cost, line.quantity, req.currency)?.amount();
            if self.pickup.is_none() {
                check_counter_price_authorization(
                    self.actor,
                    &req.company,
                    &req.plant,
                    line,
                    &item,
                    Some(actual_unit_cost),
                    req.currency,
                )?;
            }
            items.push(CounterItem {
                part_id: line.part_id.clone(),
                storage_location: line.storage_location.clone(),
                lot_id: line.lot_id.clone(),
                serial_no: line.serial_no.clone(),
                stock_event_id: Some(stock_event_id),
                is_service: false,
                unit: item.base_unit,
                inventory_class: issue.inventory_class,
                valuation_method: issue.valuation_method,
                unit_cost: actual_unit_cost,
                total_cost: cost,
                subtotal: amounts.subtotal,
                tax_amount: amounts.tax,
                taxable: line.taxable,
                line_tax_rate: line.line_tax_rate,
            });
            let mut invoice_line: InvoiceLineV2 = InvoiceLineInput {
                part_id: line.part_id.clone(),
                description: item.name,
                is_service: false,
                quantity: line.quantity,
                unit_price: line.unit_price,
            }
            .into();
            invoice_line.revenue_account = item.revenue_account.map(|code| code.0);
            lines.push(invoice_line);
        }
        let stock = if items.len() == 1 {
            CounterStock::Single(Box::new(items.remove(0)))
        } else {
            CounterStock::Basket {
                total_cost: items.iter().map(|item| item.total_cost).sum(),
                items,
            }
        };
        Ok((stock, lines))
    }

    pub fn settle(
        &self,
        staged: &InMemoryEventStore,
        issued: Vec<(Option<EventId>, ItemRecord)>,
        customer: Option<&str>,
    ) -> ErpResult<BooksInvoice> {
        let (ws, actor, req) = (self.ws, self.actor, self.req);
        let memo = req
            .credit
            .as_ref()
            .map(|c| c.resolve(&self.prior))
            .transpose()?;
        let (customer_id, customer_name, customer_po) = match (&self.pickup, customer) {
            (Some((link, order)), Some(name))
                if order.company == req.company
                    && order.id == link.order_id
                    && !name.trim().is_empty()
                    && memo.is_none_or(|m| m.customer_id == order.customer_id.as_str()) =>
            {
                (
                    order.customer_id.to_string(),
                    name.to_owned(),
                    order.customer_po.clone(),
                )
            }
            (None, None) => match memo {
                Some(m) => (m.customer_id.clone(), m.customer_name.clone(), None),
                None => (
                    format!("WALK-IN-{}", req.receipt_id),
                    "Walk-in".into(),
                    None,
                ),
            },
            _ => {
                return Err(ErpError::Validation(
                    "Use the customer and credit on this order.".into(),
                ));
            }
        };
        let (stock, lines) = self.invoice_lines(staged, issued)?;
        let sale = CounterSale {
            pickup: self.pickup.as_ref().map(|(link, _)| link.clone()),
            returns: Vec::new(),
            company: ws.company().clone(),
            currency: ws.currency(),
            plant: req.plant.clone(),
            stock,
            payment: req.payment,
            credit: req.credit.clone(),
            cash_tendered: req.cash_tendered,
            cash_amount: req.cash_amount,
            card_amount: req.card_amount,
            tax_rate: req.tax_rate,
        };
        let total_tax: Decimal = self.amounts.iter().map(|line| line.tax).sum();
        let has_line_tax_override = req
            .lines
            .iter()
            .any(|l| l.taxable == Some(false) || l.line_tax_rate.is_some());
        let request = CreateInvoiceV2Request {
            invoice_id: req.receipt_id.clone(),
            date: req.date,
            due_date: Some(req.date),
            customer_id,
            customer_name,
            customer_po,
            estimate_id: None,
            dimensions: None,
            revenue_account: None,
            lines,
            tax_amount: Some(total_tax),
            tax_note: if total_tax.is_zero() {
                "No sales tax charged".into()
            } else if has_line_tax_override {
                format!(
                    "Line-level sales tax (default {}%)",
                    req.tax_rate.normalize()
                )
            } else {
                format!("Sales tax at {}%", req.tax_rate.normalize())
            },
            sign_off: ActionSignOff::default(),
        };
        let PreparedInvoice {
            mut invoice,
            events,
            ..
        } = prepare_invoice(ws, actor, request.into(), Some(sale), &self.prior)?;
        staged.append_expected_all(
            &[
                ("books_invoice", &req.receipt_id, 0),
                ("ar", &req.receipt_id, 0),
                ("journal", &invoice.journal_entry_id, 0),
            ],
            &events,
        )?;
        let engine = build_finance_engine(ws)?;
        let credit = req.credit_amount();
        if let Some(memo) = memo {
            credits::stage_credit(ws, staged, actor, memo, &invoice, credit, req.date)?;
        }
        if req.payment == CounterPayment::Split {
            let catalog = load_accounts_catalog(ws)?;
            let cash_acct =
                require_active_account(&catalog, small_biz_accounts::UNDEPOSITED_FUNDS)?;
            let card_acct =
                require_active_account(&catalog, small_biz_accounts::PROCESSOR_CLEARING)?;
            let cash_amt = req.cash_amount.unwrap_or_default();
            let card_amt = req.card_amount.unwrap_or_default();
            let cash_payment = ArReceiptRequest {
                receipt_id: format!("{}-CASH", req.receipt_id),
                company: ws.company().clone(),
                invoice_id: req.receipt_id.clone(),
                receipt_date: req.date,
                amount: cash_amt,
                currency: ws.currency(),
                fx_rate_to_functional: Decimal::ONE,
                cash_account: Some(cash_acct.code),
                reference: format!("Cash · {}", req.receipt_id),
            };
            engine.post_ar_receipt(staged, actor, &cash_payment)?;
            let card_payment = ArReceiptRequest {
                receipt_id: format!("{}-CARD", req.receipt_id),
                company: ws.company().clone(),
                invoice_id: req.receipt_id.clone(),
                receipt_date: req.date,
                amount: card_amt,
                currency: ws.currency(),
                fx_rate_to_functional: Decimal::ONE,
                cash_account: Some(card_acct.code),
                reference: format!("Card · {}", req.receipt_id),
            };
            engine.post_ar_receipt(staged, actor, &card_payment)?;
        } else if let Some(code) = req.payment.account() {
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
            engine.post_ar_receipt(staged, actor, &payment)?;
        }
        invoice.activity = engine
            .receivables(staged, ws.company(), req.date)?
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
    }
}

fn ensure_counter_clearing_account(ws: &BooksWorkspace, code: &str) -> ErpResult<()> {
    let catalog = load_accounts_catalog(ws)?;
    if catalog.contains_key(&AccountCode::from(code)) {
        return Ok(());
    }
    let (name, role) = if code == small_biz_accounts::UNDEPOSITED_FUNDS {
        ("Undeposited Funds", crate::accounts::AccountRole::UndepositedFunds)
    } else if code == small_biz_accounts::PROCESSOR_CLEARING {
        ("Processor Clearing", crate::accounts::AccountRole::ProcessorClearing)
    } else {
        return Ok(());
    };
    let acct = crate::accounts::BooksAccount {
        code: AccountCode::from(code),
        name: name.to_string(),
        account_type: bomcad_erp_core::AccountType::Asset,
        role,
        active: true,
        is_system: true,
        parent_code: None,
        tax_line_hint: None,
        balance: Decimal::ZERO,
    };
    let input = crate::accounts::account_input(ws, &acct);
    ws.store().with_writer_tx(|tx| {
        bomcad_master::MasterStore::upsert_account(tx, &input)?;
        Ok(())
    })
}

pub(crate) fn record_counter_sale(
    ws: &BooksWorkspace,
    actor: &Actor,
    req: CounterSaleRequest,
) -> ErpResult<BooksInvoice> {
    if req.payment == CounterPayment::Split {
        ensure_counter_clearing_account(ws, small_biz_accounts::UNDEPOSITED_FUNDS)?;
        ensure_counter_clearing_account(ws, small_biz_accounts::PROCESSOR_CLEARING)?;
    } else if let Some(code) = req.payment.account() {
        ensure_counter_clearing_account(ws, code)?;
    }
    let db = ws.store();
    db.commit_from_snapshot(
        || {
            let checkout = CounterCheckout::begin(ws, actor, &req, None)?;
            if let Some(prior) = checkout.existing()? {
                return Ok((prior, Vec::new()));
            }
            let staged = InMemoryEventStore::fork_from(db)?;
            let start = staged.latest_seq()?;
            let report = plant_stock_report(db, actor, ws.company(), None)
                .map_err(|e| ErpError::Storage(e.to_string()))?;
            let mut issued = Vec::with_capacity(req.lines.len());
            for line in &req.lines {
                let item =
                    counter_stock_item(db, ws.company(), &req.plant, &line.part_id, req.date)?;
                check_counter_price_authorization(
                    actor,
                    &req.company,
                    &req.plant,
                    line,
                    &item,
                    None,
                    req.currency,
                )?;
                if item.kind == ItemKind::Service {
                    if line.lot_id.is_some() || line.serial_no.is_some() {
                        return Err(ErpError::Validation(format!(
                            "{} is a service item and does not use a lot or serial number.",
                            item.name
                        )));
                    }
                    issued.push((None, item));
                } else {
                    if line.storage_location.as_str().trim().is_empty() {
                        return Err(ErpError::Validation(format!(
                            "Choose a shelf location for {}.",
                            item.name
                        )));
                    }
                    let event = req.issue_stock(&staged, actor, &report, line, &item)?;
                    issued.push((Some(event), item));
                }
            }
            let invoice = checkout.settle(&staged, issued, None)?;
            let batch = staged.query(&EventFilter {
                since_seq: Some(start),
                ..Default::default()
            })?;
            Ok((invoice, batch))
        },
        |tx, (invoice, batch)| {
            TenantDb::append_events_in_tx(tx, &batch)?;
            Ok(invoice)
        },
    )
}
