//! Live 3D variant configurator evaluation, interactive domain pruning, VK11 price-list
//! overlay, and multi-plant component ATP.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use bomcad_configurator::{
    AvailableDomain, CharacteristicValue, ConfigurationSolver, ConfiguratorError,
    ConfiguratorFamilyInfo, ConfiguredQuoteEngine, DynamicFamilyCatalog, DynamicProductFamily,
    ExplodedBom, ExplodedBomLine, FitCheckResult, GeometryViolation, PriceBreakdownLine,
    ProductModel, PrunedOption, QuotePricing, QuoteStatus as ConfiguratorQuoteStatus,
    SolvedConfiguration, deserialize_opt_decimal_flex, list_scoped_configurator_families,
    parse_configuration_selections,
};
use bomcad_erp_core::{CompanyCode, CustomerId, Money, PartId, Permission, PlantId};
use bomcad_ledger::StockLedger;
use bomcad_master::{
    CompanyRecord, CustomerRecord, ItemRecord, MasterStore, PlantRecord, has_master_schema,
};
use bomcad_ops::Routing;
use bomcad_platform_db::{TenantDb, TenantFileRow};
use chrono::{Duration, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::master::{PriceList, SalesMasterCatalog};
use crate::workbench::custom_families::{
    CustomLeadTimeRule, build_family_catalog_for_company, load_custom_families_for_company,
    resolve_family_cad_file, resolve_item_lead_time_days, resolve_model_from_catalog,
};
use crate::workbench::{
    WorkbenchCaller, WorkbenchError, WorkbenchResult, check_permission, list_all_master,
    load_customer_for_order, normalize_opt_text, parse_customer_tier, resolve_company_code,
};

#[derive(Debug, Default, Clone, Deserialize)]
pub struct ConfiguratorFamiliesQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub include_samples: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConfigureVariantRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "family_code")]
    pub family_id: String,
    #[serde(default)]
    pub selections: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub options: Option<BTreeMap<String, Value>>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub qty: Option<Decimal>,
    #[serde(default)]
    pub customer_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConfiguratorDomainsRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "family_code")]
    pub family_id: String,
    #[serde(default)]
    pub selections: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub options: Option<BTreeMap<String, Value>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlattenedPrunedOption {
    pub characteristic: String,
    pub value: CharacteristicValue,
    pub rule_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ComponentPlantStock {
    pub plant_id: String,
    pub unrestricted: String,
    pub available: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ComponentAtpLine {
    pub part_id: String,
    pub description: String,
    pub required_qty: String,
    pub stock_by_plant: Vec<ComponentPlantStock>,
    pub available_at_plant: String,
    pub shortage_qty: String,
    pub item_lead_time_days: u32,
    pub component_ready: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlantAtpSummary {
    pub plant_id: String,
    pub plant_name: String,
    pub all_components_in_stock: bool,
    pub missing_components_count: usize,
    pub bottleneck_lead_time_days: u32,
    pub total_lead_time_days: u32,
    pub estimated_ship_date: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConfiguratorComponentAtp {
    pub per_component: Vec<ComponentAtpLine>,
    pub per_plant_summary: Vec<PlantAtpSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_plant_id: Option<String>,
    pub earliest_ship_date: String,
    pub all_components_available: bool,
    pub total_lead_time_days: u32,
    pub shop_lead_time_days: u32,
    pub routing_hours: String,
    pub custom_lead_time_delta_days: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub applied_lead_time_rules: Vec<Value>,
}

#[derive(Debug, Clone)]
pub(crate) struct Vk11ConfiguratorPricing {
    pub price_list_id: String,
    pub price_list_name: String,
    pub customer_tier: String,
    pub pre_discount_unit_price: Decimal,
    pub applied_discount_pct: Decimal,
    pub discount_amount: Decimal,
    pub applied_rules: Vec<String>,
}

pub(crate) struct LiveConfigurationOutcome {
    pub family_code: String,
    pub status: &'static str,
    pub configured_sku: String,
    pub description: String,
    pub quote_id: String,
    pub unit_price: Decimal,
    pub extended_price: Decimal,
    pub extended_cost: Decimal,
    pub lead_days: u32,
    pub shop_lead_days: u32,
    pub file_id: Option<String>,
    pub mesh_url: Option<String>,
    pub cad_file_id: Option<String>,
    pub cad_model_url: Option<String>,
    pub solid_count: usize,
    pub triangle_count: usize,
    pub solved: SolvedConfiguration,
    pub fit_results: Vec<FitCheckResult>,
    pub bom: ExplodedBom,
    pub routing: Routing,
    pub pricing: QuotePricing,
    pub violations_json: Vec<Value>,
    pub geometry_violations: Vec<GeometryViolation>,
    pub vk11_applied: Option<Vk11ConfiguratorPricing>,
    pub component_atp: ConfiguratorComponentAtp,
}

impl LiveConfigurationOutcome {
    pub(crate) fn to_response_json(
        &self,
        company: &CompanyCode,
        qty: Decimal,
        customer_id: &Option<String>,
        customer_name: &Option<String>,
    ) -> Value {
        let mut resp = json!({
            "company": company.as_str(),
            "valid": self.status == "verified",
            "status": self.status,
            "family_id": &self.family_code,
            "configured_sku": &self.configured_sku,
            "description": &self.description,
            "quote_id": &self.quote_id,
            "qty": qty.to_string(),
            "customer_id": customer_id,
            "customer_name": customer_name,
            "currency": self.pricing.currency,
            "unit_price": self.unit_price.to_string(),
            "extended_price": self.extended_price.to_string(),
            "unit_cost": &self.pricing.total_cost,
            "selling_price": &self.pricing.list_price,
            "extended_cost": self.extended_cost.to_string(),
            "margin_pct": self.pricing.margin_percent.to_string(),
            "lead_days": self.lead_days,
            "shop_lead_days": self.shop_lead_days,
            "file_id": &self.file_id,
            "mesh_url": &self.mesh_url,
            "cad_file_id": &self.cad_file_id,
            "cad_model_url": &self.cad_model_url,
            "solid_count": self.solid_count,
            "triangle_count": self.triangle_count,
            "configuration": &self.solved,
            "fit_results": &self.fit_results,
            "bom": &self.bom,
            "bom_lines": &self.bom.lines,
            "routing": &self.routing,
            "pricing": &self.pricing,
            "component_atp": &self.component_atp,
            "violations": &self.violations_json,
            "geometry_violations": &self.geometry_violations,
            "constraint_violations": Vec::<Value>::new(),
            "error": Value::Null,
        });
        attach_vk11_fields(&mut resp, self.vk11_applied.clone());
        resp
    }
}

fn variant_description(model: &ProductModel, solved: &SolvedConfiguration) -> String {
    let options: Vec<String> = model
        .characteristics
        .iter()
        .filter_map(|field| {
            let value = solved.values.get(&field.name)?;
            let text = match value {
                CharacteristicValue::Bool(true) => "Yes".into(),
                CharacteristicValue::Bool(false) => "No".into(),
                _ => value.to_string(),
            };
            let unit = field.unit.as_deref().map(|u| format!(" {u}")).unwrap_or_default();
            Some(format!("{}: {text}{unit}", field.label))
        })
        .collect();
    if options.is_empty() {
        model.name.clone()
    } else {
        format!("{} — {}", model.name, options.join(", "))
    }
}

fn sanitize_sku_token(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
        } else if ch == '.' {
            out.push('P');
        } else if (ch == '-' || ch == '_' || ch == ' ')
            && !out.ends_with('-')
            && !out.is_empty()
        {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

fn build_configured_sku(
    family_code: &str,
    values: &BTreeMap<String, CharacteristicValue>,
) -> String {
    let base = sanitize_sku_token(family_code);
    let mut canonical = String::new();
    let mut tokens = Vec::new();
    for (k, v) in values {
        let val_str = match v {
            CharacteristicValue::Enum(s) => sanitize_sku_token(s),
            CharacteristicValue::Int(i) => i.to_string(),
            CharacteristicValue::Decimal(d) => sanitize_sku_token(&d.normalize().to_string()),
            CharacteristicValue::Bool(b) => {
                if *b {
                    "Y".to_string()
                } else {
                    "N".to_string()
                }
            }
        };
        if !canonical.is_empty() {
            canonical.push('|');
        }
        canonical.push_str(k);
        canonical.push('=');
        canonical.push_str(&val_str);
        if !val_str.is_empty() {
            tokens.push(val_str);
        }
    }

    if tokens.is_empty() {
        return base;
    }

    let joined = format!("{base}-{}", tokens.join("-"));
    if joined.len() <= 52 {
        return joined;
    }

    let hash = format!("{:x}", Sha256::digest(canonical.as_bytes()));
    let short_tokens: Vec<&str> = tokens.iter().take(3).map(String::as_str).collect();
    let prefix = format!("{base}-{}", short_tokens.join("-"));
    let trimmed = if prefix.len() > 44 {
        prefix[..44].trim_end_matches('-')
    } else {
        prefix.as_str()
    };
    format!("{trimmed}-{}", hash[..6].to_ascii_uppercase())
}

#[allow(clippy::too_many_arguments)]
fn persist_cpq_mesh_to_tenant_files(
    tenant_dir: &Path,
    db: &TenantDb,
    company: &CompanyCode,
    actor_id: &str,
    family_code: &str,
    quote_id: &str,
    mesh_bytes: &[u8],
) -> Option<String> {
    let files_dir = tenant_dir.join("files");
    std::fs::create_dir_all(&files_dir).ok()?;

    let sha256 = format!("{:x}", Sha256::digest(mesh_bytes));
    if let Ok(Some(existing)) = db.get_tenant_file_by_sha256(company, &sha256)
        && tenant_dir.join(&existing.storage_rel_path).is_file()
    {
        return Some(existing.file_id);
    }

    let blob_path = files_dir.join(&sha256);
    if !blob_path.exists() {
        std::fs::write(&blob_path, mesh_bytes).ok()?;
    }

    let seq = db.next_sequence(&format!("FILE-{}", company.as_str())).ok()?;
    let file_id = format!("FILE-{seq:06}");
    let slug = family_code.to_ascii_lowercase().replace('-', "_");
    let filename = format!("cpq-{slug}-{}.mesh", &sha256[..10]);
    let row = TenantFileRow {
        file_id: file_id.clone(),
        company: company.clone(),
        filename,
        mime_type: "application/octet-stream".to_string(),
        sha256: sha256.clone(),
        size_bytes: mesh_bytes.len() as u64,
        storage_rel_path: format!("files/{sha256}"),
        linked_entity_kind: Some("configurator_quote".to_string()),
        linked_entity_id: Some(quote_id.to_string()),
        uploaded_by: actor_id.to_string(),
        created_at: Utc::now().to_rfc3339(),
        doc_number: None,
        revision: None,
        pdm_state: "in_work".to_string(),
        checked_out_by: None,
        checked_out_at: None,
        supersedes_file_id: None,
        eco_id: None,
    };
    db.insert_tenant_file(&row).ok()?;
    Some(file_id)
}

#[allow(clippy::too_many_arguments)]
fn apply_vk11_pricing_to_configurator(
    db: &TenantDb,
    company: &CompanyCode,
    customer_opt: Option<&CustomerRecord>,
    customer_id: Option<&str>,
    family_code: &str,
    configured_sku: &str,
    qty: Decimal,
    pricing: &mut QuotePricing,
) -> Option<Vk11ConfiguratorPricing> {
    customer_id?;
    let catalog = SalesMasterCatalog::rebuild_from_store(db, Some(company)).ok()?;
    if catalog.price_lists.is_empty() {
        return None;
    }

    let today = Utc::now().date_naive();
    let tier = parse_customer_tier(customer_opt.and_then(|c| c.customer_tier.as_deref()));
    let sku_part = PartId::new(configured_sku);
    let family_part = PartId::new(family_code);

    let pl_matches_sku_or_rule = |pl: &PriceList| -> bool {
        if !pl.is_effective_on(today) {
            return false;
        }
        if pl.entries.contains_key(&sku_part) || pl.entries.contains_key(&family_part) {
            return true;
        }
        pl.discount_rules.iter().any(|rule| {
            rule.applies(tier, &sku_part, qty, today) || rule.applies(tier, &family_part, qty, today)
        })
    };

    let selected_pl: &PriceList = customer_opt
        .and_then(|c| c.price_list_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|pl_id| catalog.price_lists.get(pl_id))
        .filter(|pl| pl.is_effective_on(today))
        .or_else(|| catalog.price_lists.values().find(|pl| pl_matches_sku_or_rule(pl)))?;

    let matched_entry = selected_pl
        .entries
        .get(&sku_part)
        .or_else(|| selected_pl.entries.get(&family_part));

    let pre_discount_unit_price = pricing.list_price.amount;
    let minor_dp = pricing.currency.minor_units();
    let mut changed = false;

    if let Some(exact_entry) = selected_pl.entries.get(&sku_part)
        && selected_pl.currency == pricing.currency
    {
        let entry_price = exact_entry.list_price_for_qty(qty).round_dp(minor_dp);
        if entry_price > Decimal::ZERO && entry_price != pricing.list_price.amount {
            let delta = (entry_price - pricing.list_price.amount).round_dp(minor_dp);
            pricing.breakdown.push(PriceBreakdownLine {
                rule_id: format!("VK11:{}:ENTRY", selected_pl.id),
                description: format!(
                    "Price list '{}' ({}) unit price",
                    selected_pl.name,
                    exact_entry.part_id.as_str()
                ),
                amount: Money::new(delta, pricing.currency),
            });
            pricing.list_price = Money::new(entry_price, pricing.currency);
            changed = true;
        }
    }

    let mut combined_discount_pct = Decimal::ZERO;
    let mut applied_rules: Vec<String> = Vec::new();
    for rule in &selected_pl.discount_rules {
        if rule.applies(tier, &sku_part, qty, today)
            || rule.applies(tier, &family_part, qty, today)
        {
            combined_discount_pct += rule.discount_pct;
            applied_rules.push(rule.name.clone());
        }
    }
    let max_cap = matched_entry
        .map(|e| e.max_discount_pct)
        .unwrap_or(Decimal::from(100));
    let applied_discount_pct = combined_discount_pct
        .min(max_cap)
        .min(Decimal::from(100))
        .max(Decimal::ZERO);

    let mut discount_amount = Decimal::ZERO;
    if applied_discount_pct > Decimal::ZERO {
        let base_for_discount = pricing.list_price.amount;
        discount_amount =
            (base_for_discount * applied_discount_pct / Decimal::from(100)).round_dp(minor_dp);
        let net_unit = (base_for_discount - discount_amount)
            .max(Decimal::ZERO)
            .round_dp(minor_dp);
        let rule_label = if applied_rules.is_empty() {
            format!("{} tier", tier.as_str())
        } else {
            applied_rules.join(", ")
        };
        pricing.breakdown.push(PriceBreakdownLine {
            rule_id: format!("VK11:{}", selected_pl.id),
            description: format!(
                "Price list '{}' discount ({}% — {})",
                selected_pl.name,
                applied_discount_pct.normalize(),
                rule_label
            ),
            amount: Money::new(-discount_amount, pricing.currency),
        });
        pricing.list_price = Money::new(net_unit, pricing.currency);
        changed = true;
    }

    if !changed {
        return None;
    }

    let net_unit_price = pricing.list_price.amount;
    let gross_margin_amt = (net_unit_price - pricing.total_cost.amount).round_dp(minor_dp);
    pricing.gross_margin = Money::new(gross_margin_amt, pricing.currency);
    pricing.margin_percent = if net_unit_price > Decimal::ZERO {
        (((net_unit_price - pricing.total_cost.amount) * Decimal::from(100)) / net_unit_price)
            .round_dp(2)
    } else {
        Decimal::ZERO
    };

    Some(Vk11ConfiguratorPricing {
        price_list_id: selected_pl.id.clone(),
        price_list_name: selected_pl.name.clone(),
        customer_tier: tier.as_str().to_string(),
        pre_discount_unit_price,
        applied_discount_pct,
        discount_amount,
        applied_rules,
    })
}

fn attach_vk11_fields(payload: &mut Value, vk11: Option<Vk11ConfiguratorPricing>) {
    if let (Some(obj), Some(info)) = (payload.as_object_mut(), vk11) {
        obj.insert("price_list_id".to_string(), json!(info.price_list_id));
        obj.insert("price_list_name".to_string(), json!(info.price_list_name));
        obj.insert("customer_tier".to_string(), json!(info.customer_tier));
        obj.insert(
            "pre_discount_unit_price".to_string(),
            json!(info.pre_discount_unit_price.to_string()),
        );
        obj.insert(
            "applied_discount_pct".to_string(),
            json!(info.applied_discount_pct.normalize().to_string()),
        );
        obj.insert(
            "discount_amount".to_string(),
            json!(info.discount_amount.to_string()),
        );
        obj.insert(
            "applied_discount_rules".to_string(),
            json!(info.applied_rules),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_configurator_component_atp(
    db: &TenantDb,
    company: &CompanyCode,
    bom_lines: &[ExplodedBomLine],
    routing: &Routing,
    qty: Decimal,
    custom_family: Option<&DynamicProductFamily>,
    solved: &SolvedConfiguration,
    base_shop_lead_days: u32,
) -> WorkbenchResult<ConfiguratorComponentAtp> {
    let today = Utc::now().date_naive();
    let ledger = StockLedger::project(db, company)?;
    let mut plants = list_all_master::<PlantRecord>(db, company)?;
    plants.sort_by(|a, b| a.plant_id.as_str().cmp(b.plant_id.as_str()));
    let items = list_all_master::<ItemRecord>(db, company)?;

    let mut plant_names: BTreeMap<PlantId, String> = BTreeMap::new();
    for p in &plants {
        plant_names.insert(p.plant_id.clone(), p.name.clone());
    }
    for pos in ledger.positions() {
        plant_names
            .entry(pos.key.plant.clone())
            .or_insert_with(|| pos.key.plant.as_str().to_string());
    }
    if plant_names.is_empty() {
        let fallback_pid = custom_family
            .map(|f| f.plant.clone())
            .unwrap_or_else(|| PlantId::new("US-01"));
        let label = fallback_pid.as_str().to_string();
        plant_names.insert(fallback_pid, label);
    }

    let mut items_by_id: BTreeMap<String, &ItemRecord> = BTreeMap::new();
    let mut items_by_sku: BTreeMap<String, &ItemRecord> = BTreeMap::new();
    for it in &items {
        items_by_id.insert(it.id.as_str().to_string(), it);
        if !it.sku.trim().is_empty() {
            items_by_sku.insert(it.sku.to_ascii_uppercase(), it);
        }
    }

    let total_routing_minutes: Decimal = routing
        .operations
        .iter()
        .map(|op| op.setup_minutes + (op.run_minutes_per_unit * qty) + op.queue_minutes)
        .sum();
    let routing_hours = (total_routing_minutes / Decimal::from(60)).round_dp(2);
    let routing_days: u32 = if total_routing_minutes > Decimal::ZERO {
        (total_routing_minutes / Decimal::from(480))
            .ceil()
            .normalize()
            .to_string()
            .parse::<u32>()
            .unwrap_or(1)
            .max(1)
    } else {
        0
    };
    let shop_lead_time_days = base_shop_lead_days.max(routing_days);

    let mut custom_lead_time_delta_days: i64 = 0;
    let mut applied_lead_time_rules: Vec<Value> = Vec::new();
    if let Some(fam) = custom_family
        && let Some(raw_rules) = fam.metadata.get("lead_time_rules_json")
        && let Ok(lt_rules) = serde_json::from_str::<Vec<CustomLeadTimeRule>>(raw_rules)
    {
        for rule in lt_rules {
            if rule.condition.eval_complete(&solved.values) {
                custom_lead_time_delta_days += rule.delta_days;
                applied_lead_time_rules.push(json!({
                    "id": rule.id,
                    "delta_days": rule.delta_days,
                    "message": rule.message,
                }));
            }
        }
    }

    let mut stock_by_component = Vec::with_capacity(bom_lines.len());
    let mut plant_avail_matrix: BTreeMap<&str, Vec<(Decimal, Decimal, u32)>> = BTreeMap::new();
    let mut remaining = BTreeMap::new();
    for line in bom_lines {
        let required_qty = (line.qty.value * qty).normalize();
        let item_opt = items_by_id
            .get(line.part_id.as_str())
            .or_else(|| items_by_sku.get(&line.part_id.as_str().to_ascii_uppercase()))
            .copied();

        let mut stock_by_plant: Vec<ComponentPlantStock> = Vec::with_capacity(plant_names.len());
        for pid in plant_names.keys() {
            let sum = ledger.summary_filtered(&line.part_id, Some(pid), None);
            let balance = remaining
                .entry((pid, &line.part_id))
                .or_insert_with(|| sum.available.max(Decimal::ZERO));
            let avail = *balance;
            *balance = (avail - required_qty).max(Decimal::ZERO);
            let lead = resolve_item_lead_time_days(item_opt, Some(pid), line.lead_time_days);
            plant_avail_matrix
                .entry(pid.as_str())
                .or_default()
                .push((required_qty, avail, lead));
            stock_by_plant.push(ComponentPlantStock {
                plant_id: pid.as_str().to_string(),
                unrestricted: sum.unrestricted.max(Decimal::ZERO).normalize().to_string(),
                available: avail.normalize().to_string(),
            });
        }
        stock_by_component.push(stock_by_plant);
    }

    let mut per_plant_summary: Vec<PlantAtpSummary> = Vec::with_capacity(plant_names.len());
    for (pid, pname) in &plant_names {
        let entries = plant_avail_matrix
            .get(pid.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut missing_components_count = 0usize;
        let mut bottleneck_lead_time_days = 0u32;
        for &(req_q, avail_q, lt_days) in entries {
            if avail_q < req_q {
                missing_components_count += 1;
                if lt_days > bottleneck_lead_time_days {
                    bottleneck_lead_time_days = lt_days;
                }
            }
        }
        let all_components_in_stock = missing_components_count == 0;
        let plant_total_days = (i64::from(bottleneck_lead_time_days)
            + i64::from(shop_lead_time_days)
            + custom_lead_time_delta_days)
            .max(0) as u32;
        let estimated_ship_date = (today + Duration::days(i64::from(plant_total_days)))
            .format("%Y-%m-%d")
            .to_string();

        per_plant_summary.push(PlantAtpSummary {
            plant_id: pid.as_str().to_string(),
            plant_name: pname.clone(),
            all_components_in_stock,
            missing_components_count,
            bottleneck_lead_time_days,
            total_lead_time_days: plant_total_days,
            estimated_ship_date,
        });
    }

    let recommended = per_plant_summary
        .iter()
        .min_by(|a, b| {
            a.missing_components_count
                .cmp(&b.missing_components_count)
                .then_with(|| a.total_lead_time_days.cmp(&b.total_lead_time_days))
                .then_with(|| a.plant_id.cmp(&b.plant_id))
        })
        .ok_or_else(|| WorkbenchError::Validation("Choose a plant to check stock.".into()))?;

    let recommended_plant_id = Some(recommended.plant_id.clone());
    let all_components_available = recommended.all_components_in_stock;
    let total_lead_time_days = recommended.total_lead_time_days;
    let earliest_ship_date = recommended.estimated_ship_date.clone();
    let entries = plant_avail_matrix
        .remove(recommended.plant_id.as_str())
        .unwrap_or_default();
    let per_component = bom_lines
        .iter()
        .zip(stock_by_component)
        .zip(entries)
        .map(|((line, stock_by_plant), (required, available, item_lead_time_days))| {
            let short = (required - available).max(Decimal::ZERO).normalize();
            ComponentAtpLine {
                part_id: line.part_id.as_str().to_string(),
                description: line.description.clone(),
                required_qty: required.to_string(),
                stock_by_plant,
                available_at_plant: available.normalize().to_string(),
                shortage_qty: short.to_string(),
                item_lead_time_days,
                component_ready: short.is_zero(),
            }
        })
        .collect();

    Ok(ConfiguratorComponentAtp {
        per_component,
        per_plant_summary,
        recommended_plant_id,
        earliest_ship_date,
        all_components_available,
        total_lead_time_days,
        shop_lead_time_days,
        routing_hours: routing_hours.to_string(),
        custom_lead_time_delta_days,
        applied_lead_time_rules,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_live_configuration(
    tenant_dir: &Path,
    tenant: &str,
    db: &TenantDb,
    company: &CompanyCode,
    caller: &WorkbenchCaller<'_>,
    catalog: &DynamicFamilyCatalog,
    custom_map: &BTreeMap<String, DynamicProductFamily>,
    canonical_code: &str,
    model: &ProductModel,
    merged_selections: &BTreeMap<String, Value>,
    qty: Decimal,
    customer_opt: Option<&CustomerRecord>,
    customer_id: Option<&str>,
) -> WorkbenchResult<Result<LiveConfigurationOutcome, ConfiguratorError>> {
    let input = parse_configuration_selections(model, merged_selections)?;
    let custom_fam = custom_map.get(canonical_code);
    let custom_without_3d = custom_fam.is_some_and(|fam| fam.geometry.is_none());

    if custom_without_3d {
        return match catalog.solve_and_explode(canonical_code, &input) {
            Ok((solved, mut manufacturing)) => {
                let configured_sku = build_configured_sku(canonical_code, &solved.values);
                let quote_id = format!("CPQ-{}", Utc::now().timestamp_millis());
                let vk11_applied = apply_vk11_pricing_to_configurator(
                    db,
                    company,
                    customer_opt,
                    customer_id,
                    canonical_code,
                    &configured_sku,
                    qty,
                    &mut manufacturing.pricing,
                );
                let component_atp = compute_configurator_component_atp(
                    db,
                    company,
                    &manufacturing.bom.lines,
                    &manufacturing.routing,
                    qty,
                    custom_fam,
                    &solved,
                    manufacturing.shop_lead_days,
                )?;
                let cad_file_id = resolve_family_cad_file(custom_fam, &solved, &configured_sku);
                let cad_model_url = cad_file_id
                    .as_ref()
                    .map(|fid| format!("/api/tenants/{tenant}/cad/models/{fid}"));
                let unit_price = manufacturing.pricing.list_price.amount;
                let unit_cost = manufacturing.pricing.total_cost.amount;
                let extended_price = (unit_price * qty).round_dp(2);
                let extended_cost = (unit_cost * qty).round_dp(2);

                Ok(Ok(LiveConfigurationOutcome {
                    family_code: canonical_code.to_string(),
                    description: variant_description(model, &solved),
                    status: "verified",
                    configured_sku,
                    quote_id,
                    unit_price,
                    extended_price,
                    extended_cost,
                    lead_days: component_atp.total_lead_time_days,
                    shop_lead_days: component_atp.shop_lead_time_days,
                    file_id: cad_file_id.clone(),
                    mesh_url: cad_model_url.clone(),
                    cad_file_id,
                    cad_model_url,
                    solid_count: 0,
                    triangle_count: 0,
                    solved,
                    fit_results: Vec::new(),
                    bom: manufacturing.bom,
                    routing: manufacturing.routing,
                    pricing: manufacturing.pricing,
                    violations_json: Vec::new(),
                    geometry_violations: Vec::new(),
                    vk11_applied,
                    component_atp,
                }))
            }
            Err(err) => Ok(Err(err)),
        };
    }

    let engine = ConfiguredQuoteEngine::new();
    match catalog.configure_and_verify(&engine, canonical_code, &input) {
        Ok(mut quote) => {
            let status = match quote.status {
                ConfiguratorQuoteStatus::Verified => "verified",
                ConfiguratorQuoteStatus::BlockedByGeometry => "blocked_by_geometry",
            };
            let quote_id = quote.quote_id.to_string();
            let configured_sku =
                build_configured_sku(&quote.family_code, &quote.configuration.values);

            let (generated_file_id, generated_mesh_url) = if !caller.is_agent {
                match quote.to_mesh_bytes() {
                    Ok(bytes) => {
                        let fid = persist_cpq_mesh_to_tenant_files(
                            tenant_dir,
                            db,
                            company,
                            &caller.actor.id,
                            &quote.family_code,
                            &quote_id,
                            &bytes,
                        );
                        let url = fid
                            .as_ref()
                            .map(|id| format!("/api/tenants/{tenant}/cad/models/{id}"));
                        (fid, url)
                    }
                    Err(_) => (None, None),
                }
            } else {
                (None, None)
            };

            let attached_cad =
                resolve_family_cad_file(custom_fam, &quote.configuration, &configured_sku);
            let cad_file_id = attached_cad.or_else(|| generated_file_id.clone());
            let cad_model_url = cad_file_id
                .as_ref()
                .map(|fid| format!("/api/tenants/{tenant}/cad/models/{fid}"));
            let file_id = generated_file_id.or_else(|| cad_file_id.clone());
            let mesh_url = generated_mesh_url.or_else(|| cad_model_url.clone());

            let vk11_applied = apply_vk11_pricing_to_configurator(
                db,
                company,
                customer_opt,
                customer_id,
                &quote.family_code,
                &configured_sku,
                qty,
                &mut quote.manufacturing.pricing,
            );
            let component_atp = compute_configurator_component_atp(
                db,
                company,
                &quote.manufacturing.bom.lines,
                &quote.manufacturing.routing,
                qty,
                custom_fam,
                &quote.configuration,
                quote.manufacturing.shop_lead_days,
            )?;

            let unit_price = quote.manufacturing.pricing.list_price.amount;
            let unit_cost = quote.manufacturing.pricing.total_cost.amount;
            let extended_price = (unit_price * qty).round_dp(2);
            let extended_cost = (unit_cost * qty).round_dp(2);
            let violations_json: Vec<Value> = quote
                .violations
                .iter()
                .filter_map(|v| serde_json::to_value(v).ok())
                .collect();

            Ok(Ok(LiveConfigurationOutcome {
                family_code: quote.family_code,
                description: variant_description(model, &quote.configuration),
                status,
                configured_sku,
                quote_id,
                unit_price,
                extended_price,
                extended_cost,
                lead_days: component_atp.total_lead_time_days,
                shop_lead_days: component_atp.shop_lead_time_days,
                file_id,
                mesh_url,
                cad_file_id,
                cad_model_url,
                solid_count: quote.scene.solids.len(),
                triangle_count: quote.scene.triangle_count(),
                solved: quote.configuration,
                fit_results: quote.fit_results,
                bom: quote.manufacturing.bom,
                routing: quote.manufacturing.routing,
                pricing: quote.manufacturing.pricing,
                violations_json,
                geometry_violations: quote.violations,
                vk11_applied,
                component_atp,
            }))
        }
        Err(err) => Ok(Err(err)),
    }
}

fn format_configurator_error_response(
    company: &CompanyCode,
    model: &ProductModel,
    qty: Decimal,
    customer_id: &Option<String>,
    customer_name: &Option<String>,
    err: ConfiguratorError,
) -> WorkbenchResult<Value> {
    match err {
        ConfiguratorError::ConstraintConflict(conflicts) => {
            let violations_json: Vec<Value> = conflicts
                .iter()
                .filter_map(|c| serde_json::to_value(c).ok())
                .collect();
            let plain_summary = conflicts
                .iter()
                .map(|c| c.explanation.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let error_msg = if plain_summary.trim().is_empty() {
                "Configuration rules do not allow this combination of options.".to_string()
            } else {
                plain_summary
            };
            Ok(json!({
                "company": company.as_str(),
                "valid": false,
                "status": "invalid_constraints",
                "family_id": &model.family_code,
                "configured_sku": Value::Null,
                "quote_id": Value::Null,
                "qty": qty.to_string(),
                "customer_id": customer_id,
                "customer_name": customer_name,
                "currency": model.pricing.currency,
                "unit_price": Value::Null,
                "extended_price": Value::Null,
                "unit_cost": Value::Null,
                "selling_price": Value::Null,
                "extended_cost": Value::Null,
                "margin_pct": Value::Null,
                "lead_days": Value::Null,
                "shop_lead_days": Value::Null,
                "file_id": Value::Null,
                "mesh_url": Value::Null,
                "cad_file_id": Value::Null,
                "cad_model_url": Value::Null,
                "solid_count": Value::Null,
                "triangle_count": Value::Null,
                "configuration": Value::Null,
                "fit_results": Vec::<Value>::new(),
                "bom": Value::Null,
                "bom_lines": Vec::<Value>::new(),
                "routing": Value::Null,
                "pricing": Value::Null,
                "component_atp": Value::Null,
                "violations": &violations_json,
                "geometry_violations": Vec::<Value>::new(),
                "constraint_violations": &conflicts,
                "error": error_msg,
            }))
        }
        other @ (ConfiguratorError::DomainViolation { .. }
        | ConfiguratorError::IncompleteConfiguration(_)
        | ConfiguratorError::UnknownCharacteristic(_, _)) => {
            let msg = other.to_string();
            Ok(json!({
                "company": company.as_str(),
                "valid": false,
                "status": "invalid_constraints",
                "family_id": &model.family_code,
                "configured_sku": Value::Null,
                "quote_id": Value::Null,
                "qty": qty.to_string(),
                "customer_id": customer_id,
                "customer_name": customer_name,
                "currency": model.pricing.currency,
                "unit_price": Value::Null,
                "extended_price": Value::Null,
                "unit_cost": Value::Null,
                "selling_price": Value::Null,
                "extended_cost": Value::Null,
                "margin_pct": Value::Null,
                "lead_days": Value::Null,
                "shop_lead_days": Value::Null,
                "file_id": Value::Null,
                "mesh_url": Value::Null,
                "cad_file_id": Value::Null,
                "cad_model_url": Value::Null,
                "solid_count": Value::Null,
                "triangle_count": Value::Null,
                "configuration": Value::Null,
                "fit_results": Vec::<Value>::new(),
                "bom": Value::Null,
                "bom_lines": Vec::<Value>::new(),
                "routing": Value::Null,
                "pricing": Value::Null,
                "component_atp": Value::Null,
                "violations": vec![json!({ "rule_id": "DOMAIN", "explanation": &msg })],
                "geometry_violations": Vec::<Value>::new(),
                "constraint_violations": Vec::<Value>::new(),
                "error": &msg,
            }))
        }
        other => Err(WorkbenchError::Validation(other.to_string())),
    }
}

/// Lists active tenant-defined custom families plus any built-in sample families matching
/// the tenant's slug, company name, or item catalog (or all samples when `include_samples` is set).
pub fn list_families(
    db: &TenantDb,
    tenant: &str,
    caller: &WorkbenchCaller<'_>,
    query: &ConfiguratorFamiliesQuery,
) -> WorkbenchResult<Value> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    check_permission(caller.actor, Permission::ReadAll, &company, None)?;

    let custom_families = load_custom_families_for_company(db, &company)?;
    let mut families: Vec<ConfiguratorFamilyInfo> = Vec::new();
    let mut existing_codes: BTreeSet<String> = BTreeSet::new();
    for fam in custom_families {
        if !fam.active {
            continue;
        }
        if existing_codes.insert(fam.family_code.to_ascii_uppercase()) {
            let m = fam.to_product_model();
            families.push(ConfiguratorFamilyInfo {
                family_id: m.family_code,
                name: m.name,
                description: m.description,
                revision: m.revision.to_string(),
                plant: m.plant.to_string(),
                currency: m.pricing.currency,
                base_price: m.pricing.base_price,
                characteristics: m.characteristics,
                rules: m.rules,
                super_bom_items: m.super_bom.len(),
                super_routing_ops: m.super_routing.len(),
            });
        }
    }

    let company_name = db
        .with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|s| s.data.legal_name))
        })
        .ok()
        .flatten();
    let item_codes: Vec<String> = list_all_master::<ItemRecord>(db, &company)
        .unwrap_or_default()
        .into_iter()
        .flat_map(|item| [item.id.as_str().to_string(), item.sku])
        .filter(|s| !s.trim().is_empty())
        .collect();

    for builtin in list_scoped_configurator_families(
        tenant,
        company_name.as_deref(),
        &item_codes,
        query.include_samples,
    ) {
        if existing_codes.insert(builtin.family_id.to_ascii_uppercase()) {
            families.push(builtin);
        }
    }

    Ok(json!({
        "company": company.as_str(),
        "families": families,
    }))
}

/// Solves a variant configuration, explodes Super-BOM and Super-Routing, applies customer VK11
/// pricing, checks component ATP across plants, and runs 3D clearance/fit verification.
pub fn configure_variant(
    db: &TenantDb,
    tenant: &str,
    tenant_dir: &Path,
    caller: &WorkbenchCaller<'_>,
    req: ConfigureVariantRequest,
) -> WorkbenchResult<Value> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    check_permission(caller.actor, Permission::ConfigureQuote, &company, None)?;

    let qty = req.qty.unwrap_or(Decimal::ONE);
    if qty <= Decimal::ZERO {
        return Err(WorkbenchError::Validation(
            "qty must be greater than zero".into(),
        ));
    }

    let mut merged_selections = req.options.unwrap_or_default();
    if let Some(sel) = req.selections {
        merged_selections.extend(sel);
    }

    let customer_id = normalize_opt_text(req.customer_id);
    let customer_opt = match customer_id.as_deref() {
        Some(cid) => load_customer_for_order(db, &company, &CustomerId::new(cid))?,
        None => None,
    };
    let customer_name = customer_opt.as_ref().map(|c| c.name.clone());

    let (catalog, custom_map) = build_family_catalog_for_company(db, &company)?;
    let (canonical_code, model) = resolve_model_from_catalog(&catalog, &req.family_id)?;

    match execute_live_configuration(
        tenant_dir,
        tenant,
        db,
        &company,
        caller,
        &catalog,
        &custom_map,
        &canonical_code,
        &model,
        &merged_selections,
        qty,
        customer_opt.as_ref(),
        customer_id.as_deref(),
    )? {
        Ok(outcome) => Ok(outcome.to_response_json(&company, qty, &customer_id, &customer_name)),
        Err(err) => format_configurator_error_response(
            &company,
            &model,
            qty,
            &customer_id,
            &customer_name,
            err,
        ),
    }
}

/// Evaluates surviving allowed option domains and pruned-option explanations for every
/// characteristic of `family_id`.
pub fn evaluate_domains(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    req: ConfiguratorDomainsRequest,
) -> WorkbenchResult<Value> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    check_permission(caller.actor, Permission::ReadAll, &company, None)?;

    let mut merged_selections = req.options.unwrap_or_default();
    if let Some(sel) = req.selections {
        merged_selections.extend(sel);
    }

    let (catalog, _custom_map) = build_family_catalog_for_company(db, &company)?;
    let (canonical_code, model) = resolve_model_from_catalog(&catalog, &req.family_id)?;
    let input = parse_configuration_selections(&model, &merged_selections)?;

    let mut domains: Vec<AvailableDomain> = Vec::with_capacity(model.characteristics.len());
    let mut domains_by_characteristic: BTreeMap<String, AvailableDomain> = BTreeMap::new();
    let mut pruned_options: Vec<FlattenedPrunedOption> = Vec::new();

    for def in &model.characteristics {
        let dom = ConfigurationSolver::available_options(&model, &input, &def.name)
            .map_err(|e| WorkbenchError::Validation(e.to_string()))?;
        for PrunedOption {
            value,
            rule_id,
            reason,
        } in &dom.pruned
        {
            pruned_options.push(FlattenedPrunedOption {
                characteristic: dom.characteristic.clone(),
                value: value.clone(),
                rule_id: rule_id.clone(),
                reason: reason.clone(),
            });
        }
        domains_by_characteristic.insert(dom.characteristic.clone(), dom.clone());
        domains.push(dom);
    }

    Ok(json!({
        "company": company.as_str(),
        "family_id": canonical_code,
        "domains": domains,
        "domains_by_characteristic": domains_by_characteristic,
        "pruned_options": pruned_options,
    }))
}

#[test]
fn component_stock_at_other_plants_does_not_fill_a_local_shortage() {
    use bomcad_erp_core::{Actor, Currency, Qty, Unit};
    use bomcad_ledger::{
        InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig,
        ValuationMethod,
    };

    let db = TenantDb::open_in_memory().unwrap();
    let mut policy = LedgerPolicy::new(Currency::USD);
    policy.register_part(PartValuationConfig::new(
        "SPOOL",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::Raw,
        Currency::USD,
    ));
    for plant in ["P100", "P200"] {
        LedgerService::post_movement(
            &db,
            &Actor::system_admin("warehouse"),
            &policy,
            MovementRequest::goods_receipt_po(
                "MH01",
                plant,
                "MAIN",
                "SPOOL",
                Qty::each(2),
                Decimal::ONE,
                Utc::now().date_naive(),
                format!("PO-{plant}"),
            ),
        )
        .unwrap();
    }
    let line = ExplodedBomLine {
        item_no: 10,
        part_id: "SPOOL".into(),
        description: "Valve spool".into(),
        category: "Component".into(),
        qty: Qty::each(1),
        unit_cost: Money::zero(Currency::USD),
        extended_cost: Money::zero(Currency::USD),
        lead_time_days: 5,
        solid_name: None,
    };
    let routing = Routing {
        id: "ROUTE".into(),
        part_id: "VALVE".into(),
        revision: "A".into(),
        plant: "P100".into(),
        operations: vec![],
    };
    let solved = SolvedConfiguration {
        family_code: "VALVE".into(),
        values: BTreeMap::new(),
        propagated: BTreeSet::new(),
        defaulted: BTreeSet::new(),
    };
    let result = compute_configurator_component_atp(
        &db,
        &CompanyCode::from("MH01"),
        &[line],
        &routing,
        Decimal::from(3),
        None,
        &solved,
        2,
    )
    .unwrap();
    assert!(!result.all_components_available);
    assert_eq!(result.per_plant_summary.len(), 2);
    assert_eq!(result.per_component[0].available_at_plant, "2");
    assert_eq!(result.per_component[0].shortage_qty, "1");
    assert_eq!(result.total_lead_time_days, 7);
}
