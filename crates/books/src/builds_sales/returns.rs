//! Goods a customer brings back go on the shelf through this one writer: on the shelf the item
//! came from or already sits on, or at the company's own plant, in stock or held for inspection,
//! and written off when scrapped. Their cost comes back out of cost of goods sold, or out of
//! warranty expense on an exchange.

use super::credits::{ReturnStock, commit_staged};
use super::*;
use crate::accounts::{BooksAccount, prepare_account_by};
use bomcad_erp_core::{EventId, InMemoryEventStore};
use bomcad_finance::FinanceEngine;
use bomcad_ledger::inventory_service::default_plant_for_company;
use bomcad_master::ItemRecord;

/// One item a customer sent back on a return authorization, and where it goes.
#[derive(Debug, Clone)]
pub struct ReturnedGoods {
    pub item: RmaRestockInput,
    /// The shelf that takes it, when the item sits on more than one.
    pub location: Option<ReturnLocation>,
}

/// Where a returned item went and what it is worth there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelvedGoods {
    pub part_id: String,
    pub name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: Unit,
    /// `fg` back in stock, `quarantine` held for inspection, or `scrap` written off.
    pub destination: String,
    pub plant: PlantId,
    pub storage_location: StorageLocation,
    #[serde(with = "rust_decimal::serde::str")]
    pub value: Decimal,
    pub stock_event_id: EventId,
}

/// Puts goods a customer sent back on a return authorization on the shelf. `record` writes the
/// authorization's own account of them, and both are committed together or not at all.
pub fn receive_authorized_return(
    ws: &BooksWorkspace,
    actor: &Actor,
    rma_id: &str,
    date: NaiveDate,
    first_entry: usize,
    goods: &[ReturnedGoods],
    record: impl FnOnce(&[ShelvedGoods]) -> ErpResult<EventEnvelope>,
) -> ErpResult<Vec<ShelvedGoods>> {
    if goods.is_empty() {
        return Err(ErpError::Validation("Enter the quantity received.".into()));
    }
    let staged = InMemoryEventStore::fork_from(ws.store())?;
    let start = staged.latest_seq()?;
    let scrapping = goods
        .iter()
        .any(|g| g.item.destination.trim().eq_ignore_ascii_case("scrap"));
    let (warranty, new_account) = warranty_account(ws, &staged, actor, None, scrapping)?;
    let engine = build_finance_engine(ws)?;
    let shelving = Shelving {
        ws,
        actor,
        store: &staged,
        engine: &engine,
        warranty: &warranty,
        date,
    };
    let shelved = goods
        .iter()
        .enumerate()
        .map(|(n, g)| {
            let entry = format!("{rma_id}-{}", first_entry + n);
            shelving.shelve(rma_id, &entry, &g.item, g.location.as_ref(), None, false, false)
        })
        .collect::<ErpResult<Vec<_>>>()?;
    let event = record(&shelved)?;
    commit_staged(ws, &staged, start, vec![event], new_account.as_ref()).map_err(|err| match err {
        ErpError::ConcurrencyConflict { .. } => ErpError::Validation(format!(
            "Return {rma_id} or its stock changed. Check it and try again."
        )),
        other => other,
    })?;
    Ok(shelved)
}

/// The account that takes the cost of exchanged and written-off goods, staged with the entries
/// that first need it.
pub(super) fn warranty_account(
    ws: &BooksWorkspace,
    staged: &InMemoryEventStore,
    actor: &Actor,
    chosen: Option<&str>,
    needed: bool,
) -> ErpResult<(AccountCode, Option<BooksAccount>)> {
    let catalog = load_accounts_catalog(ws)?;
    let warranty = match chosen {
        Some(code) => require_active_account(&catalog, code)?.code,
        None => resolve_account_by_role(
            ws,
            AccountRole::WarrantyRma,
            small_biz_accounts::WARRANTY_RMA_EXPENSE,
        )?,
    };
    if !needed {
        return Ok((warranty, None));
    }
    if catalog.contains_key(&warranty) {
        require_active_account(&catalog, warranty.as_str())?;
        return Ok((warranty, None));
    }
    let (account, event) = prepare_account_by(
        ws,
        actor,
        CreateAccountV2Request {
            code: warranty.as_str().into(),
            name: "Warranty & RMA Expense".into(),
            account_type: AccountType::Expense,
            role: AccountRole::WarrantyRma,
            parent_code: None,
            tax_line_hint: Some("Schedule C / Form 1120 Warranty & RMA Expense".into()),
            sign_off: ActionSignOff::default(),
        },
    )?;
    staged.append(&[event])?;
    Ok((warranty, Some(account)))
}

/// The company's own plant, where returned goods with no shelf of their own go, in its MAIN
/// location.
fn company_plant(ws: &BooksWorkspace) -> ErpResult<PlantId> {
    match ws.tenant_db() {
        Some(db) => default_plant_for_company(db, ws.company())
            .map_err(|e| ErpError::Validation(e.to_string())),
        None => Ok(PlantId::new(format!("{}-01", ws.company().as_str()))),
    }
}

pub(super) struct Shelving<'a> {
    pub ws: &'a BooksWorkspace,
    pub actor: &'a Actor,
    pub store: &'a dyn EventStore,
    pub engine: &'a FinanceEngine,
    pub warranty: &'a AccountCode,
    pub date: NaiveDate,
}

impl Shelving<'_> {
    /// Stages `item` back on the shelf. `document` names the credit or return authorization it
    /// came back on, `entry` numbers this item's entries, and `sold` is the shelf and cost of a
    /// counter sale it came from. An exchanged item's cost comes out of warranty expense.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn shelve(
        &self,
        document: &str,
        entry: &str,
        item: &RmaRestockInput,
        location: Option<&ReturnLocation>,
        sold: Option<&ReturnStock>,
        exchange: bool,
        write_off: bool,
    ) -> ErpResult<ShelvedGoods> {
        let Self { ws, actor, store, engine, date, .. } = *self;
        let ccy = ws.currency();
        let part = PartId::new(item.part_id.trim());
        if part.as_str().is_empty() || item.quantity <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "Choose the returned item and enter a positive quantity.".into(),
            ));
        }
        let destination = item.destination.trim().to_ascii_lowercase();
        let scrap = write_off || destination == "scrap";
        let bucket = match destination.as_str() {
            "quarantine" | "1340" | "qa" | "qa_hold" | "scrap" => StockBucket::Quarantine,
            "fg" | "1320" | "unrestricted" | "" => {
                if exchange || scrap {
                    StockBucket::Quarantine
                } else {
                    StockBucket::Unrestricted
                }
            }
            _ => {
                return Err(ErpError::Validation(
                    "Choose a destination for the returned item.".into(),
                ));
            }
        };
        let ledger = StockLedger::project(store, ws.company())?;
        let serial = item
            .serial_no
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(SerialNo::new);
        if let Some(sn) = &serial {
            if item.quantity != Decimal::ONE {
                return Err(ErpError::Validation(
                    "Return one item at a time when entering a serial number.".into(),
                ));
            }
            if ledger.active_serial_position(sn).is_some() {
                return Err(ErpError::Validation(format!(
                    "Serial {sn} is already in stock."
                )));
            }
        }
        let lot = item
            .lot_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(LotId::new);
        let mut shelves = ledger.positions().filter(|p| {
            p.key.part_id == part
                && p.key.bucket == StockBucket::Unrestricted
                && lot
                    .as_ref()
                    .is_none_or(|l| p.key.lot_id.as_ref() == Some(l))
                && location.is_none_or(|l| {
                    p.key.plant == l.plant && p.key.storage_location == l.storage_location
                })
        });
        let shelf = shelves.next();
        if let Some(pos) = shelf
            && shelves.any(|other| {
                pos.key.plant != other.key.plant
                    || pos.key.storage_location != other.key.storage_location
            })
        {
            return Err(ErpError::Validation(format!(
                "Choose which stock location receives {part}."
            )));
        }
        let (plant, storage) = if let Some(r) = sold {
            (r.plant.clone(), r.item.storage_location.clone())
        } else if let Some(pos) = shelf {
            (pos.key.plant.clone(), pos.key.storage_location.clone())
        } else if let Some(loc) = location {
            return Err(ErpError::Validation(format!(
                "Check the selected location for {part} at {}.",
                loc.plant
            )));
        } else {
            (company_plant(ws)?, StorageLocation::new("MAIN"))
        };
        let (class, unit, method) = if let Some(r) = sold {
            (r.item.inventory_class, r.item.unit, r.item.valuation_method)
        } else if let Some(s) = shelf {
            (s.inventory_class, s.base_unit, s.valuation_method)
        } else {
            (InventoryClass::FinishedGoods, Unit::Ea, ValuationMethod::Fifo)
        };
        let stock_key = StockKey::new(
            ws.company().clone(),
            plant.clone(),
            storage.clone(),
            part.clone(),
            bucket,
            lot,
            serial,
        );
        let catalog_item = if let Some(db) = ws.tenant_db() {
            db.with_reader(|conn| MasterStore::get::<ItemRecord>(conn, part.as_str()))?
                .filter(|record| &record.data.company == ws.company())
                .map(|record| record.data)
        } else {
            None
        };
        if sold.is_some()
            && (catalog_item.as_ref().is_some_and(|i| i.base_unit != unit)
                || ledger.positions().any(|p| {
                    p.key.part_id == part && !p.on_hand.is_zero() && p.base_unit != unit
                }))
        {
            return Err(ErpError::Validation(format!(
                "Check the stock unit for {part}. The receipt uses {unit}."
            )));
        }
        let Some(cost) = item.unit_cost else {
            return Err(ErpError::Validation(format!(
                "Enter the cost of one {part} to put it back in stock."
            )));
        };
        let unit_cost = UnitCost::new(cost, ccy).amount();
        let value = sold.map_or_else(|| round_ccy(item.quantity * unit_cost, ccy), |r| r.value);
        if value < Decimal::ZERO || (value.is_zero() && sold.is_none()) {
            return Err(ErpError::Validation(format!(
                "Enter a positive unit cost for {part}."
            )));
        }
        let inventory = stock_key.bucket.inventory_account(class);
        let offset = if exchange {
            self.warranty.clone()
        } else {
            AccountCode::from(accounts::COGS)
        };
        let occurred = date_to_utc(date);
        let layer = format!("RMA:{entry}:{}", EventId::now());
        let mut restocked = None;
        for written_off in [false, true].into_iter().take(if scrap { 2 } else { 1 }) {
            let (prefix, event, movement, code, debit, credit, sign) = if written_off {
                (
                    "RMA-SCRAP",
                    "stock.rma_scrapped",
                    MovementType::Scrap,
                    "551",
                    self.warranty,
                    &inventory,
                    -Decimal::ONE,
                )
            } else {
                (
                    "RMA",
                    "stock.rma_restocked",
                    MovementType::CycleCountAdjustment,
                    "651",
                    &inventory,
                    &offset,
                    Decimal::ONE,
                )
            };
            let reference = format!("{prefix}:{document}");
            let reason = if written_off {
                format!("Write off returned {part} · {document}")
            } else {
                format!("Return {part} · {document}")
            };
            let mut stock = EventEnvelope::new(
                ws.company().clone(),
                Some(plant.clone()),
                &actor.id,
                BOOKS_WRITER_ID,
                "stock",
                part.as_str(),
                event,
                serde_json::Value::Null,
            )
            .with_occurred_at(occurred);
            stock.causation_id = sold.map(|r| r.item.stock_event_id);
            let journal = JournalEntry {
                id: format!("{prefix}-{entry}"),
                company: ws.company().clone(),
                posting_date: date,
                document_date: date,
                period: FiscalPeriod::from_date(date),
                reference: reference.clone(),
                source_event_id: Some(stock.id),
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(debit.clone(), value, ccy, reason.clone())
                        .with_part(Some(part.clone()), stock_key.lot_id.clone()),
                    JournalLine::credit(credit.clone(), value, ccy, reason.clone())
                        .with_part(Some(part.clone()), stock_key.lot_id.clone()),
                ],
                posted_by: actor.id.clone(),
            };
            let (_, journal_event) = engine.prepare_stock_journal(store, actor, journal, &plant)?;
            stock.payload = serde_json::to_value(StockEventPayload {
                movement_type: movement,
                sap_code: code.into(),
                part_id: part.clone(),
                posting_date: date,
                reference,
                base_unit: unit,
                base_qty: item.quantity,
                tx_qty: Qty::new(item.quantity, unit),
                currency: ccy,
                valuation_method: method,
                inventory_class: class,
                total_value: value,
                variance_account: None,
                variance_amount: None,
                source_key: written_off.then(|| stock_key.clone()),
                dest_key: (!written_off).then(|| stock_key.clone()),
                lot_id: stock_key.lot_id.clone(),
                serial_no: stock_key.serial_no.clone(),
                order_id: None,
                wbs_id: None,
                partner_company: None,
                wip_delta: Decimal::ZERO,
                layer_deltas: vec![LayerDelta {
                    stock_key: stock_key.clone(),
                    layer_id: layer.clone(),
                    received_at: occurred,
                    source_event_id: stock.id,
                    unit_cost,
                    qty_delta: sign * item.quantity,
                    value_delta: sign * value,
                    currency: ccy,
                    base_unit: unit,
                    inventory_class: class,
                    valuation_method: method,
                }],
                reservation_deltas: Vec::new(),
                reason: Some(reason),
                journal_event_id: Some(journal_event.id),
                paired_event_id: None,
            })?;
            if !written_off {
                restocked = Some(stock.id);
            }
            store.append(&[stock, journal_event])?;
        }
        let Some(stock_event_id) = restocked else {
            return Err(ErpError::Storage("returned goods staged no stock entry".into()));
        };
        Ok(ShelvedGoods {
            part_id: part.as_str().to_owned(),
            name: catalog_item
                .map(|i| i.name)
                .unwrap_or_else(|| format!("Returned {part}")),
            quantity: item.quantity,
            unit,
            destination: if scrap {
                "scrap"
            } else if stock_key.bucket == StockBucket::Quarantine {
                "quarantine"
            } else {
                "fg"
            }
            .into(),
            plant,
            storage_location: storage,
            value,
            stock_event_id,
        })
    }
}
