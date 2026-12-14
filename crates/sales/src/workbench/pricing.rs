//! Tiered price lists (VK11) and margin-floor price lookup services.

use std::str::FromStr;

use bomcad_configurator::{deserialize_decimal_flex, deserialize_opt_decimal_flex};
use bomcad_erp_core::{Currency, CustomerId, PartId, Permission, Unit};
use bomcad_master::{CustomerRecord, ItemRecord, MasterStore, has_master_schema};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::master::{DiscountRule, PriceList, PriceListEntry, SalesMasterCatalog, VolumeTier};
use crate::workbench::{
    PERMS_PRICE_LIST_WRITE, SALES_WORKBENCH_WRITER_ID, WorkbenchCaller, WorkbenchError,
    WorkbenchResult, check_any_permission, check_permission, customer_master_adapter,
    default_company_currency, ensure_human_actor, load_customer_for_order, normalize_opt_text,
    parse_customer_tier, parse_optional_date, resolve_company_code,
};

#[derive(Debug, Clone, Deserialize)]
struct VolumeTierInput {
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    min_qty: Decimal,
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    unit_price: Decimal,
}

#[derive(Debug, Clone, Deserialize)]
struct PriceListEntryInput {
    #[serde(alias = "item_id")]
    part_id: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(alias = "list_price", deserialize_with = "deserialize_decimal_flex")]
    base_unit_price: Decimal,
    #[serde(default)]
    volume_tiers: Vec<VolumeTierInput>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    max_discount_pct: Option<Decimal>,
    #[serde(default)]
    commodity_code: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DiscountRuleInput {
    pub name: String,
    #[serde(default)]
    pub customer_tier: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub min_qty: Option<Decimal>,
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    pub discount_pct: Decimal,
    #[serde(default)]
    pub valid_from: Option<String>,
    #[serde(default)]
    pub valid_to: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpsertPriceListRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub valid_from: Option<String>,
    #[serde(default)]
    pub valid_to: Option<String>,
    /// Accepts either a JSON object keyed by `part_id` or a JSON array of entry objects.
    #[serde(default)]
    pub entries: Value,
    #[serde(default)]
    pub discount_rules: Vec<DiscountRuleInput>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PriceLookupRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub customer_id: Option<String>,
    #[serde(alias = "item_id")]
    pub part_id: String,
    #[serde(deserialize_with = "deserialize_decimal_flex")]
    pub qty: Decimal,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub proposed_unit_price: Option<Decimal>,
    #[serde(default)]
    pub price_list_id: Option<String>,
    #[serde(default)]
    pub as_of: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PriceListUpsertOutcome {
    pub payload: Value,
    pub events: Vec<Value>,
}

/// Lists all persisted commercial price lists for a company.
pub fn list_price_lists(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    company_opt: Option<&str>,
) -> WorkbenchResult<Value> {
    let company = resolve_company_code(db, caller.actor, company_opt)?;
    check_permission(caller.actor, Permission::ReadAll, &company, None)?;

    let catalog = SalesMasterCatalog::rebuild_from_store(db, Some(&company))?;
    let price_lists: Vec<PriceList> = catalog.price_lists.into_values().collect();

    Ok(json!({
        "company": company.as_str(),
        "count": price_lists.len(),
        "price_lists": price_lists,
    }))
}

/// Creates or updates a tiered `PriceList` with volume tiers, discount rules, and per-SKU
/// margin-floor guards in `SalesMasterCatalog`.
pub fn upsert_price_list(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    req: UpsertPriceListRequest,
) -> WorkbenchResult<PriceListUpsertOutcome> {
    ensure_human_actor(caller, "modify sales price lists")?;
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    check_any_permission(caller.actor, PERMS_PRICE_LIST_WRITE, &company, None)?;

    let pl_id = req.id.trim();
    let pl_name = req.name.trim();
    if pl_id.is_empty() || pl_name.is_empty() {
        return Err(WorkbenchError::Validation(
            "price list id and name must not be empty".into(),
        ));
    }

    let currency = match normalize_opt_text(req.currency) {
        Some(raw) => Currency::from_str(&raw)?,
        None => default_company_currency(db, &company),
    };
    let valid_from = parse_optional_date(req.valid_from.as_deref(), "valid_from")?;
    let valid_to = parse_optional_date(req.valid_to.as_deref(), "valid_to")?;

    let mut price_list = PriceList::new(pl_id, pl_name, currency);
    price_list.valid_from = valid_from;
    price_list.valid_to = valid_to;

    let entry_inputs: Vec<PriceListEntryInput> = match req.entries {
        Value::Null => Vec::new(),
        Value::Array(arr) => {
            let mut parsed = Vec::with_capacity(arr.len());
            for item in arr {
                let e: PriceListEntryInput = serde_json::from_value(item).map_err(|e| {
                    WorkbenchError::Validation(format!("invalid price list entry: {e}"))
                })?;
                parsed.push(e);
            }
            parsed
        }
        Value::Object(map) => {
            let mut parsed = Vec::with_capacity(map.len());
            for (k, mut v) in map {
                if let Some(obj) = v.as_object_mut()
                    && !obj.contains_key("part_id")
                    && !obj.contains_key("item_id")
                {
                    obj.insert("part_id".to_string(), Value::String(k));
                }
                let e: PriceListEntryInput = serde_json::from_value(v).map_err(|e| {
                    WorkbenchError::Validation(format!("invalid price list entry: {e}"))
                })?;
                parsed.push(e);
            }
            parsed
        }
        _ => {
            return Err(WorkbenchError::Validation(
                "entries must be an object or array of price list entries".into(),
            ));
        }
    };

    for inp in entry_inputs {
        let part_id = PartId::new(inp.part_id.trim());
        let item_opt = db
            .with_reader(|conn| {
                if !has_master_schema(conn)? {
                    return Ok(None);
                }
                Ok(MasterStore::get::<ItemRecord>(conn, part_id.as_str())?.map(|s| s.data))
            })
            .ok()
            .flatten();
        let unit = match normalize_opt_text(inp.unit) {
            Some(u) => Unit::from_str(&u)?,
            None => item_opt.as_ref().map(|i| i.base_unit).unwrap_or(Unit::Ea),
        };
        let description = normalize_opt_text(inp.description)
            .or_else(|| item_opt.as_ref().map(|i| i.name.clone()))
            .unwrap_or_else(|| part_id.as_str().to_string());
        let entry = PriceListEntry {
            part_id,
            description,
            unit,
            base_unit_price: inp.base_unit_price,
            volume_tiers: inp
                .volume_tiers
                .into_iter()
                .map(|t| VolumeTier {
                    min_qty: t.min_qty,
                    unit_price: t.unit_price,
                })
                .collect(),
            max_discount_pct: inp.max_discount_pct.unwrap_or(Decimal::from(15)),
            commodity_code: normalize_opt_text(inp.commodity_code),
        };
        price_list.add_entry(entry)?;
    }

    for rule_in in req.discount_rules {
        let tier = normalize_opt_text(rule_in.customer_tier).map(|t| parse_customer_tier(Some(&t)));
        let rule = DiscountRule {
            name: rule_in.name.trim().to_string(),
            customer_tier: tier,
            part_id: normalize_opt_text(rule_in.part_id).map(PartId::new),
            min_qty: rule_in.min_qty,
            discount_pct: rule_in.discount_pct,
            valid_from: parse_optional_date(rule_in.valid_from.as_deref(), "rule.valid_from")?,
            valid_to: parse_optional_date(rule_in.valid_to.as_deref(), "rule.valid_to")?,
        };
        price_list.add_discount_rule(rule)?;
    }

    let mut catalog = SalesMasterCatalog::rebuild_from_store(db, Some(&company))?;
    catalog.upsert_price_list(
        price_list.clone(),
        &company,
        caller.actor,
        db,
        SALES_WORKBENCH_WRITER_ID,
    )?;

    let event = json!({
        "kind": "sales.price_list_upserted",
        "company": company.as_str(),
        "price_list_id": &price_list.id,
        "name": &price_list.name,
        "actor": &caller.actor.id,
    });

    Ok(PriceListUpsertOutcome {
        payload: json!({
            "company": company.as_str(),
            "price_list": &price_list,
        }),
        events: vec![event],
    })
}

/// Resolves volume-tier list price, customer tier discounts, exact margin versus standard cost,
/// and margin-floor enforcement (`below_margin_floor` and `requires_pricing_approval`).
pub fn lookup_price(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    req: PriceLookupRequest,
) -> WorkbenchResult<Value> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    check_permission(caller.actor, Permission::ReadAll, &company, None)?;

    let part_id_str = req.part_id.trim();
    if part_id_str.is_empty() {
        return Err(WorkbenchError::Validation(
            "part_id must not be empty".into(),
        ));
    }
    if req.qty <= Decimal::ZERO {
        return Err(WorkbenchError::Validation(
            "qty must be greater than zero".into(),
        ));
    }

    let as_of = parse_optional_date(req.as_of.as_deref(), "as_of")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let part_id = PartId::new(part_id_str);
    let company_ccy = default_company_currency(db, &company);

    let item_opt: Option<ItemRecord> = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        if let Some(s) = MasterStore::get::<ItemRecord>(conn, part_id.as_str())?
            && s.data.company == company
        {
            return Ok(Some(s.data));
        }
        if let Some(s) =
            MasterStore::get_by_code::<ItemRecord>(conn, company.as_str(), part_id.as_str())?
        {
            return Ok(Some(s.data));
        }
        Ok(None)
    })?;

    let customer_id_opt = normalize_opt_text(req.customer_id);
    let customer_opt: Option<CustomerRecord> = match customer_id_opt.as_deref() {
        Some(cid) => load_customer_for_order(db, &company, &CustomerId::new(cid))?,
        None => None,
    };

    let catalog = SalesMasterCatalog::rebuild_from_store(db, Some(&company))?;

    let explicit_pl_id = normalize_opt_text(req.price_list_id);
    let customer_pl_id = customer_opt
        .as_ref()
        .and_then(|c| c.price_list_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let selected_pl: Option<&PriceList> = explicit_pl_id
        .as_deref()
        .and_then(|id| catalog.price_lists.get(id))
        .or_else(|| customer_pl_id.and_then(|id| catalog.price_lists.get(id)))
        .or_else(|| {
            catalog.price_lists.values().find(|pl| {
                pl.is_effective_on(as_of)
                    && (pl.entries.contains_key(&part_id)
                        || item_opt
                            .as_ref()
                            .is_some_and(|i| pl.entries.contains_key(&i.id)))
            })
        });

    let unit_cost = item_opt
        .as_ref()
        .map(|i| i.standard_unit_cost_6dp)
        .unwrap_or(Decimal::ZERO);

    let (
        resolved_pl_id,
        currency,
        list_price,
        volume_tier_price,
        net_unit_price,
        applied_discount_pct,
        max_discount_pct,
        floor_unit_price,
        applied_rules,
    ) = if let Some(pl) = selected_pl
        && let Some(entry) = pl
            .entries
            .get(&part_id)
            .or_else(|| item_opt.as_ref().and_then(|i| pl.entries.get(&i.id)))
    {
        let cust_id = customer_opt
            .as_ref()
            .map(|c| c.id.clone())
            .or_else(|| customer_id_opt.as_deref().map(CustomerId::new))
            .unwrap_or_else(|| CustomerId::new("WALK-IN"));
        let adapter = customer_master_adapter(
            customer_opt.as_ref(),
            &cust_id,
            &company,
            pl.currency,
            &pl.id,
        );
        let breakdown = pl.price_line(&entry.part_id, req.qty, &adapter, as_of, None)?;
        let tier_price = entry.list_price_for_qty(req.qty);
        let floor = (tier_price * (Decimal::from(100) - entry.max_discount_pct)
            / Decimal::from(100))
        .round_dp(2);
        (
            Some(pl.id.clone()),
            pl.currency,
            entry.base_unit_price.round_dp(2),
            tier_price.round_dp(2),
            breakdown.net_unit_price.round_dp(2),
            breakdown.applied_discount_pct,
            entry.max_discount_pct,
            floor,
            breakdown.applied_rules,
        )
    } else if let Some(ref item) = item_opt {
        let lp = item.default_sell_price.round_dp(2);
        (
            None,
            company_ccy,
            lp,
            lp,
            lp,
            Decimal::ZERO,
            Decimal::ZERO,
            lp,
            Vec::new(),
        )
    } else {
        return Err(WorkbenchError::NotFound(format!(
            "part '{part_id_str}' not found on any active price list or item catalog"
        )));
    };

    let effective_price = req.proposed_unit_price.unwrap_or(net_unit_price);
    let margin_pct = if effective_price > Decimal::ZERO {
        (((effective_price - unit_cost) * Decimal::from(100)) / effective_price).round_dp(2)
    } else {
        Decimal::ZERO
    };
    let margin_floor_pct = if floor_unit_price > Decimal::ZERO {
        (((floor_unit_price - unit_cost) * Decimal::from(100)) / floor_unit_price).round_dp(2)
    } else {
        Decimal::ZERO
    };
    let below_margin_floor = effective_price <= Decimal::ZERO
        || effective_price < floor_unit_price
        || (unit_cost > Decimal::ZERO && effective_price < unit_cost);
    let requires_pricing_approval = below_margin_floor;

    Ok(json!({
        "company": company.as_str(),
        "customer_id": customer_id_opt,
        "part_id": part_id.as_str(),
        "price_list_id": resolved_pl_id,
        "currency": currency,
        "qty": req.qty.normalize().to_string(),
        "list_price": list_price.to_string(),
        "volume_tier_price": volume_tier_price.to_string(),
        "net_unit_price": net_unit_price.to_string(),
        "proposed_unit_price": req.proposed_unit_price.map(|d| d.round_dp(2).to_string()),
        "floor_unit_price": floor_unit_price.to_string(),
        "applied_discount_pct": applied_discount_pct.normalize().to_string(),
        "max_discount_pct": max_discount_pct.normalize().to_string(),
        "applied_rules": applied_rules,
        "unit_cost": unit_cost.round_dp(2).to_string(),
        "margin_pct": margin_pct.to_string(),
        "margin_floor_pct": margin_floor_pct.to_string(),
        "below_margin_floor": below_margin_floor,
        "requires_pricing_approval": requires_pricing_approval,
    }))
}
