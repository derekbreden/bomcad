//! SAP S/4HANA Sales & Distribution (`VBAK`/`VBAP`/`VBEP`/`VBPA`/`VBFA`/`PRCD_ELEMENTS`/
//! `UKMBP_CMS_SGM`/`CUOBJ`) pricing waterfall, partner split, document flow, credit hold
//! simulation, schedule lines, variant configuration, and returns disposition engines.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use bomcad_erp_core::{Currency, ErpError, ErpResult, Money};
use bomcad_ledger::StockBucket;
use chrono::NaiveDate;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

// ============================================================================
// 1. PRCD_ELEMENTS Pricing Waterfall
// ============================================================================

/// Functional classification of an SAP SD `PRCD_ELEMENTS` condition type (`KSCHL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PricingConditionClass {
    /// Base list price (`PR00`, `PR01`, `PPR0`).
    BasePrice,
    /// Material/customer discounts and contract rebates (`K004`, `K005`, `K007`, `ZK07`, `RB00`, `ZRSK`).
    DiscountOrRebate,
    /// Variant configuration surcharges (`VA00`, `VA01`).
    VariantSurcharge,
    /// Freight, export crate, hazmat, or handling surcharges (`ZF00`, `HD00`, `KF00`).
    FreightOrSurcharge,
    /// Output VAT / sales tax (`MWST`, `UTXJ`, `JR1`).
    Tax,
    /// Statistical internal standard/moving cost (`VPRS`, `EK01`, `EK02`).
    InternalCost,
    /// Any other condition type included in net value when active and non-statistical.
    Other,
}

/// Classifies standard and Brenner-Kessler SAP SD condition codes (`KSCHL`).
pub fn classify_condition_type(condition_type: &str) -> PricingConditionClass {
    match condition_type.trim().to_ascii_uppercase().as_str() {
        "PR00" | "PR01" | "PPR0" | "ZPR0" => PricingConditionClass::BasePrice,
        "K004" | "K005" | "K007" | "KA00" | "RA00" | "RB00" | "ZK07" | "ZRSK" => {
            PricingConditionClass::DiscountOrRebate
        }
        "VA00" | "VA01" => PricingConditionClass::VariantSurcharge,
        "ZF00" | "HD00" | "KF00" | "HB00" => PricingConditionClass::FreightOrSurcharge,
        "MWST" | "UTXJ" | "JR1" | "JR2" | "JR3" | "MWAS" => PricingConditionClass::Tax,
        "VPRS" | "EK01" | "EK02" => PricingConditionClass::InternalCost,
        _ => PricingConditionClass::Other,
    }
}

/// Single condition line from SAP S/4HANA `PRCD_ELEMENTS`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PricingConditionLine {
    /// Pricing procedure step number (`STUNR`).
    pub step: u32,
    /// Condition counter within step (`ZAEHK`).
    pub counter: u32,
    /// Condition type (`KSCHL`), e.g. `PR00`, `K004`, `ZK07`, `VA00`, `ZF00`, `HD00`, `MWST`, `VPRS`.
    pub condition_type: String,
    pub description: String,
    /// Condition rate (`KBETR`) — unit price, percentage, or fixed amount.
    #[serde(with = "rust_decimal::serde::str")]
    pub rate: Decimal,
    /// Rate unit (`WAERS` or `"%"`).
    pub rate_unit: String,
    /// Pricing unit (`KPEIN`), defaults to `1`.
    #[serde(with = "rust_decimal::serde::str")]
    pub pricing_unit: Decimal,
    /// Extended condition value (`KWERT`) for the sales order line.
    #[serde(with = "rust_decimal::serde::str")]
    pub condition_value: Decimal,
    pub currency: Currency,
    /// Statistical indicator (`KSTAT == 'X'`). Statistical lines (such as `VPRS`) NEVER add
    /// to customer net value or gross total.
    #[serde(default)]
    pub is_statistical: bool,
    /// Inactive condition indicator (`KINAK`). Any non-empty code disables this line from BOTH
    /// customer totals and statistical cost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inactive_reason: Option<String>,
    /// Explicit or derived condition classification.
    #[serde(default = "default_condition_class_other")]
    pub condition_class: PricingConditionClass,
}

fn default_condition_class_other() -> PricingConditionClass {
    PricingConditionClass::Other
}

impl PricingConditionLine {
    /// Builds a [`PricingConditionLine`] with automatic SAP `KSCHL` classification.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        step: u32,
        counter: u32,
        condition_type: impl Into<String>,
        description: impl Into<String>,
        rate: Decimal,
        rate_unit: impl Into<String>,
        condition_value: Decimal,
        currency: Currency,
    ) -> Self {
        let kschl = condition_type.into();
        let class = classify_condition_type(&kschl);
        let is_statistical = matches!(class, PricingConditionClass::InternalCost);
        Self {
            step,
            counter,
            condition_type: kschl,
            description: description.into(),
            rate,
            rate_unit: rate_unit.into(),
            pricing_unit: Decimal::ONE,
            condition_value,
            currency,
            is_statistical,
            inactive_reason: None,
            condition_class: class,
        }
    }

    pub fn with_pricing_unit(mut self, pricing_unit: Decimal) -> Self {
        self.pricing_unit = pricing_unit;
        self
    }

    pub fn with_statistical(mut self, is_statistical: bool) -> Self {
        self.is_statistical = is_statistical;
        self
    }

    pub fn with_inactive_reason(mut self, kinak: impl Into<String>) -> Self {
        let trimmed = kinak.into().trim().to_string();
        self.inactive_reason = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        self
    }

    /// Returns `true` when `KINAK` is set to a non-empty SAP inactive code.
    pub fn is_inactive(&self) -> bool {
        self.inactive_reason
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
    }

    /// Returns `true` when this condition actively contributes to customer billing totals
    /// (neither `KINAK`-inactive nor `KSTAT='X'` statistical).
    pub fn affects_customer_total(&self) -> bool {
        !self.is_inactive() && !self.is_statistical
    }
}

/// Evaluated SAP `PRCD_ELEMENTS` pricing waterfall for one sales document item (`KNUMV`/`KPOSN`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PricingWaterfall {
    pub knumv: String,
    pub item_no: String,
    pub currency: Currency,
    pub lines: Vec<PricingConditionLine>,
    /// Active base list price total (`PR00`).
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_list_value: Decimal,
    /// Active discounts & contract rebates total (`K004`, `ZK07`, etc., signed).
    #[serde(with = "rust_decimal::serde::str")]
    pub discounts_and_rebates: Decimal,
    /// Active variant configuration surcharges (`VA00`).
    #[serde(with = "rust_decimal::serde::str")]
    pub variant_surcharges: Decimal,
    /// Active freight, crate, and handling surcharges (`ZF00`, `HD00`).
    #[serde(with = "rust_decimal::serde::str")]
    pub freight_and_surcharges: Decimal,
    /// Active customer net merchandise value excluding freight/surcharges and tax.
    #[serde(with = "rust_decimal::serde::str")]
    pub net_merchandise_value: Decimal,
    /// Active customer net value (`VBAP.NETWR`, including freight/crate surcharges, excluding tax
    /// and excluding statistical `VPRS` and `KINAK`-inactive lines).
    #[serde(with = "rust_decimal::serde::str")]
    pub customer_net_value: Decimal,
    /// Active tax total (`MWST`).
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_amount: Decimal,
    /// Customer gross total (`customer_net_value + tax_amount`).
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_total: Decimal,
    /// Active statistical internal cost (`VPRS`, `KSTAT='X'`, never added to customer totals).
    #[serde(with = "rust_decimal::serde::str")]
    pub statistical_cost_vprs: Decimal,
    /// Contribution margin (`customer_net_value - statistical_cost_vprs`).
    #[serde(with = "rust_decimal::serde::str")]
    pub contribution_margin_amount: Decimal,
    /// Contribution margin percentage `(margin / customer_net_value) * 100` rounded to 2 dp
    /// (`None` when `customer_net_value <= 0`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub contribution_margin_pct: Option<Decimal>,
    pub active_line_count: usize,
    pub inactive_line_count: usize,
    pub statistical_line_count: usize,
}

impl PricingWaterfall {
    /// Evaluates a sequence of `PRCD_ELEMENTS` condition lines into a reconciled waterfall.
    pub fn evaluate(
        knumv: impl Into<String>,
        item_no: impl Into<String>,
        currency: Currency,
        mut lines: Vec<PricingConditionLine>,
    ) -> ErpResult<Self> {
        for line in &lines {
            if line.currency != currency {
                return Err(ErpError::CurrencyMismatch {
                    expected: currency,
                    actual: line.currency,
                });
            }
        }

        lines.sort_by(|a, b| {
            a.step
                .cmp(&b.step)
                .then_with(|| a.counter.cmp(&b.counter))
                .then_with(|| a.condition_type.cmp(&b.condition_type))
        });

        let dp = currency.minor_units();
        let round = |v: Decimal| -> Decimal {
            v.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven)
        };

        let mut gross_list_value = Decimal::ZERO;
        let mut discounts_and_rebates = Decimal::ZERO;
        let mut variant_surcharges = Decimal::ZERO;
        let mut freight_and_surcharges = Decimal::ZERO;
        let mut net_merchandise_value = Decimal::ZERO;
        let mut customer_net_value = Decimal::ZERO;
        let mut tax_amount = Decimal::ZERO;
        let mut statistical_cost_vprs = Decimal::ZERO;

        let mut active_line_count = 0usize;
        let mut inactive_line_count = 0usize;
        let mut statistical_line_count = 0usize;

        for line in &lines {
            if line.is_inactive() {
                inactive_line_count += 1;
                continue;
            }

            let class = if line.condition_class == PricingConditionClass::Other {
                classify_condition_type(&line.condition_type)
            } else {
                line.condition_class
            };

            if line.is_statistical {
                statistical_line_count += 1;
                if class == PricingConditionClass::InternalCost
                    || line.condition_type.trim().eq_ignore_ascii_case("VPRS")
                {
                    statistical_cost_vprs += line.condition_value;
                }
                continue;
            }

            active_line_count += 1;
            match class {
                PricingConditionClass::BasePrice => {
                    gross_list_value += line.condition_value;
                    net_merchandise_value += line.condition_value;
                    customer_net_value += line.condition_value;
                }
                PricingConditionClass::DiscountOrRebate => {
                    discounts_and_rebates += line.condition_value;
                    net_merchandise_value += line.condition_value;
                    customer_net_value += line.condition_value;
                }
                PricingConditionClass::VariantSurcharge => {
                    variant_surcharges += line.condition_value;
                    net_merchandise_value += line.condition_value;
                    customer_net_value += line.condition_value;
                }
                PricingConditionClass::FreightOrSurcharge => {
                    freight_and_surcharges += line.condition_value;
                    customer_net_value += line.condition_value;
                }
                PricingConditionClass::Tax => {
                    tax_amount += line.condition_value;
                }
                PricingConditionClass::InternalCost => {
                    // Internal cost conditions (e.g. VPRS) are always statistical cost basis,
                    // never added to customer net total even if a caller omitted KSTAT='X'.
                    statistical_line_count += 1;
                    active_line_count = active_line_count.saturating_sub(1);
                    statistical_cost_vprs += line.condition_value;
                }
                PricingConditionClass::Other => {
                    net_merchandise_value += line.condition_value;
                    customer_net_value += line.condition_value;
                }
            }
        }

        let gross_list_value = round(gross_list_value);
        let discounts_and_rebates = round(discounts_and_rebates);
        let variant_surcharges = round(variant_surcharges);
        let freight_and_surcharges = round(freight_and_surcharges);
        let net_merchandise_value = round(net_merchandise_value);
        let customer_net_value = round(customer_net_value);
        let tax_amount = round(tax_amount);
        let gross_total = round(customer_net_value + tax_amount);
        let statistical_cost_vprs = round(statistical_cost_vprs);
        let contribution_margin_amount = round(customer_net_value - statistical_cost_vprs);

        let contribution_margin_pct = if customer_net_value > Decimal::ZERO {
            let pct = (contribution_margin_amount * Decimal::from(100))
                .checked_div(customer_net_value)
                .map(|r| r.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven));
            pct
        } else {
            None
        };

        Ok(Self {
            knumv: knumv.into(),
            item_no: item_no.into(),
            currency,
            lines,
            gross_list_value,
            discounts_and_rebates,
            variant_surcharges,
            freight_and_surcharges,
            net_merchandise_value,
            customer_net_value,
            tax_amount,
            gross_total,
            statistical_cost_vprs,
            contribution_margin_amount,
            contribution_margin_pct,
            active_line_count,
            inactive_line_count,
            statistical_line_count,
        })
    }
}

// ============================================================================
// 2. VBPA 4-Party Partner Split
// ============================================================================

/// SAP `VBPA.PARVW` partner function role.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartnerRole {
    /// `AG` (English `SP`): Sold-To Party (contract & order owner).
    SoldTo,
    /// `WE` (English `SH`): Ship-To Party (physical destination, Incoterms & export/VAT driver).
    ShipTo,
    /// `RE` (English `BP`): Bill-To Party (invoice recipient).
    BillTo,
    /// `RG` (English `PY`): Payer (AR subledger open-item owner).
    Payer,
    /// Any additional partner function (e.g. `VE` Sales Employee, `ZM` Responsible Employee).
    Other(String),
}

impl PartnerRole {
    /// Parses German (`AG`/`WE`/`RE`/`RG`) or English (`SP`/`SH`/`BP`/`PY`) SAP partner codes.
    pub fn from_sap_code(code: &str) -> Self {
        match code.trim().to_ascii_uppercase().as_str() {
            "AG" | "SP" => Self::SoldTo,
            "WE" | "SH" => Self::ShipTo,
            "RE" | "BP" => Self::BillTo,
            "RG" | "PY" => Self::Payer,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn sap_code(&self) -> &str {
        match self {
            Self::SoldTo => "AG",
            Self::ShipTo => "WE",
            Self::BillTo => "RE",
            Self::Payer => "RG",
            Self::Other(code) => code.as_str(),
        }
    }
}

/// One partner entry from SAP `VBPA` hydrated with `KNA1`/`BUT000` address & provenance metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartnerParty {
    pub role: PartnerRole,
    pub partner_id: String,
    pub name: String,
    pub city: String,
    /// ISO-3166 alpha-2 country code (e.g. `"US"`, `"NO"`, `"GB"`, `"NL"`).
    pub country: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_jurisdiction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incoterms: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ar_reconciliation_account: Option<String>,
}

/// Provenance summary mapping operational responsibilities to the governing `VBPA` party.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartnerProvenance {
    pub contract_owner_id: String,
    pub shipping_and_tax_party_id: String,
    pub shipping_country: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incoterms: Option<String>,
    pub invoice_recipient_id: String,
    pub ar_subledger_owner_id: String,
    pub distinct_party_count: usize,
}

/// Preserved 4-party SAP `VBPA` partner split (`AG` Sold-To, `WE` Ship-To, `RE` Bill-To,
/// `RG` Payer) ensuring shipping, export tax, billing, and AR subledger ownership never collapse
/// onto a single customer record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartnerSplit {
    pub sold_to: PartnerParty,
    pub ship_to: PartnerParty,
    pub bill_to: PartnerParty,
    pub payer: PartnerParty,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_partners: Vec<PartnerParty>,
}

impl PartnerSplit {
    /// Builds a [`PartnerSplit`] from `VBPA` partner records. Requires `AG` (Sold-To); defaults
    /// any omitted `WE`/`RE`/`RG` role to `SoldTo` just as SAP SD does for single-entity orders.
    pub fn from_partners(partners: Vec<PartnerParty>) -> ErpResult<Self> {
        let mut sold_to: Option<PartnerParty> = None;
        let mut ship_to: Option<PartnerParty> = None;
        let mut bill_to: Option<PartnerParty> = None;
        let mut payer: Option<PartnerParty> = None;
        let mut extra_partners = Vec::new();

        for p in partners {
            match p.role {
                PartnerRole::SoldTo => sold_to = Some(p),
                PartnerRole::ShipTo => ship_to = Some(p),
                PartnerRole::BillTo => bill_to = Some(p),
                PartnerRole::Payer => payer = Some(p),
                PartnerRole::Other(_) => extra_partners.push(p),
            }
        }

        let sold_to = sold_to.ok_or_else(|| {
            ErpError::Validation("VBPA partner split requires Sold-To party (PARVW='AG')".into())
        })?;
        let ship_to = ship_to.unwrap_or_else(|| PartnerParty {
            role: PartnerRole::ShipTo,
            ..sold_to.clone()
        });
        let bill_to = bill_to.unwrap_or_else(|| PartnerParty {
            role: PartnerRole::BillTo,
            ..sold_to.clone()
        });
        let payer = payer.unwrap_or_else(|| PartnerParty {
            role: PartnerRole::Payer,
            ..sold_to.clone()
        });

        Ok(Self {
            sold_to,
            ship_to,
            bill_to,
            payer,
            extra_partners,
        })
    }

    /// Returns `true` when all four core SAP partner roles (`AG`, `WE`, `RE`, `RG`) point to
    /// distinct legal entities.
    pub fn is_four_party_split(&self) -> bool {
        self.distinct_core_party_count() == 4
    }

    pub fn distinct_core_party_count(&self) -> usize {
        let set: BTreeSet<&str> = [
            self.sold_to.partner_id.as_str(),
            self.ship_to.partner_id.as_str(),
            self.bill_to.partner_id.as_str(),
            self.payer.partner_id.as_str(),
        ]
        .into_iter()
        .collect();
        set.len()
    }

    /// Physical shipping destination (`WE`) governing freight, Incoterms, and export determination.
    pub fn shipping_destination(&self) -> &PartnerParty {
        &self.ship_to
    }

    /// Destination-based VAT / export tax determination party (`WE`).
    pub fn tax_determination_party(&self) -> &PartnerParty {
        &self.ship_to
    }

    /// Invoice recipient (`RE`).
    pub fn invoice_recipient(&self) -> &PartnerParty {
        &self.bill_to
    }

    /// Accounts Receivable subledger owner (`RG`).
    pub fn ar_owner(&self) -> &PartnerParty {
        &self.payer
    }

    /// Returns `true` when the `WE` Ship-To destination lies outside the shipping plant's country.
    pub fn is_export_shipment(&self, shipping_plant_country: &str) -> bool {
        !self
            .ship_to
            .country
            .trim()
            .eq_ignore_ascii_case(shipping_plant_country.trim())
    }

    pub fn provenance_summary(&self) -> PartnerProvenance {
        PartnerProvenance {
            contract_owner_id: self.sold_to.partner_id.clone(),
            shipping_and_tax_party_id: self.ship_to.partner_id.clone(),
            shipping_country: self.ship_to.country.clone(),
            incoterms: self.ship_to.incoterms.clone(),
            invoice_recipient_id: self.bill_to.partner_id.clone(),
            ar_subledger_owner_id: self.payer.partner_id.clone(),
            distinct_party_count: self.distinct_core_party_count(),
        }
    }
}

// ============================================================================
// 3. VBFA Document Flow Graph
// ============================================================================

/// SAP `VBFA.VBTYP_N` / `VBTYP_V` SD document category.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentFlowCategory {
    /// `G` — Contract / Value Contract.
    Contract,
    /// `C` — Standard Sales Order.
    SalesOrder,
    /// `H` — Customer Return Order.
    ReturnOrder,
    /// `K` — Credit Memo Request.
    CreditMemoRequest,
    /// `J` — Outbound Delivery (`LIKP`).
    OutboundDelivery,
    /// `T` — Returns Delivery (`LIKP`).
    ReturnDelivery,
    /// `R` — Goods Movement / PGI (`MATDOC`).
    GoodsMovement,
    /// `M` — Customer Billing Invoice (`VBRK`).
    Invoice,
    /// `O` — Credit Memo (`VBRK`).
    CreditMemo,
    /// `+` — Accounting / AR Document (`ACDOCA`).
    AccountingDocument,
    Other(String),
}

impl DocumentFlowCategory {
    pub fn from_vbtyp(code: &str) -> Self {
        match code.trim().to_ascii_uppercase().as_str() {
            "G" => Self::Contract,
            "C" => Self::SalesOrder,
            "H" => Self::ReturnOrder,
            "K" => Self::CreditMemoRequest,
            "J" => Self::OutboundDelivery,
            "T" => Self::ReturnDelivery,
            "R" => Self::GoodsMovement,
            "M" => Self::Invoice,
            "O" => Self::CreditMemo,
            "+" => Self::AccountingDocument,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn vbtyp_code(&self) -> &str {
        match self {
            Self::Contract => "G",
            Self::SalesOrder => "C",
            Self::ReturnOrder => "H",
            Self::CreditMemoRequest => "K",
            Self::OutboundDelivery => "J",
            Self::ReturnDelivery => "T",
            Self::GoodsMovement => "R",
            Self::Invoice => "M",
            Self::CreditMemo => "O",
            Self::AccountingDocument => "+",
            Self::Other(s) => s.as_str(),
        }
    }

    pub fn stage_order(&self) -> u8 {
        match self {
            Self::Contract => 0,
            Self::SalesOrder | Self::ReturnOrder => 1,
            Self::OutboundDelivery | Self::ReturnDelivery => 2,
            Self::GoodsMovement => 3,
            Self::CreditMemoRequest => 4,
            Self::Invoice | Self::CreditMemo => 5,
            Self::AccountingDocument => 6,
            Self::Other(_) => 7,
        }
    }

    pub fn default_sap_table(&self) -> &'static str {
        match self {
            Self::Contract | Self::SalesOrder | Self::ReturnOrder | Self::CreditMemoRequest => {
                "VBAK"
            }
            Self::OutboundDelivery | Self::ReturnDelivery => "LIKP",
            Self::GoodsMovement => "MATDOC",
            Self::Invoice | Self::CreditMemo => "VBRK",
            Self::AccountingDocument => "ACDOCA",
            Self::Other(_) => "VBFA",
        }
    }
}

/// One clickable document node in an SAP `VBFA` document flow chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentFlowNode {
    pub doc_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_no: Option<String>,
    pub vbtyp: String,
    pub category: DocumentFlowCategory,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_date: Option<NaiveDate>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub qty: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<Money>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_route: Option<String>,
    pub sap_table: String,
}

impl DocumentFlowNode {
    pub fn new(
        doc_id: impl Into<String>,
        vbtyp: impl Into<String>,
        label: impl Into<String>,
    ) -> Self {
        let vbtyp_str = vbtyp.into();
        let category = DocumentFlowCategory::from_vbtyp(&vbtyp_str);
        let sap_table = category.default_sap_table().to_string();
        Self {
            doc_id: doc_id.into(),
            item_no: None,
            vbtyp: vbtyp_str,
            category,
            label: label.into(),
            doc_date: None,
            qty: None,
            amount: None,
            status: None,
            target_route: None,
            sap_table,
        }
    }
}

/// Directed `VBFA` edge (`VBELV -> VBELN`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentFlowEdge {
    pub preceding_doc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preceding_item: Option<String>,
    pub subsequent_doc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subsequent_item: Option<String>,
    pub subsequent_vbtyp: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub ref_qty: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub ref_value: Option<Decimal>,
}

/// Topologically ordered clickable SAP `VBFA` document flow chain (e.g.
/// Contract -> Sales Order -> Outbound Delivery -> PGI -> Billing Invoice -> AR Document).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentFlowGraph {
    pub root_doc_id: String,
    pub nodes: Vec<DocumentFlowNode>,
    pub edges: Vec<DocumentFlowEdge>,
}

impl DocumentFlowGraph {
    /// Builds an ordered document flow graph starting from `root_doc_id`, traversing `VBFA`
    /// edges topologically and safely appending any remaining nodes in business-stage order.
    pub fn build(
        root_doc_id: impl Into<String>,
        nodes: Vec<DocumentFlowNode>,
        edges: Vec<DocumentFlowEdge>,
    ) -> ErpResult<Self> {
        let root_doc_id = root_doc_id.into();
        if root_doc_id.trim().is_empty() {
            return Err(ErpError::Validation(
                "document flow root_doc_id cannot be empty".into(),
            ));
        }

        let mut node_map: BTreeMap<String, DocumentFlowNode> = BTreeMap::new();
        for n in nodes {
            node_map.insert(n.doc_id.clone(), n);
        }

        let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
        for id in node_map.keys() {
            in_degree.insert(id.clone(), 0);
        }

        for e in &edges {
            if e.preceding_doc == e.subsequent_doc {
                continue;
            }
            adj.entry(e.preceding_doc.clone())
                .or_default()
                .push(e.subsequent_doc.clone());
            *in_degree.entry(e.subsequent_doc.clone()).or_insert(0) += 1;
            in_degree.entry(e.preceding_doc.clone()).or_insert(0);
        }

        // BFS from root_doc_id first so primary chain order is exact, then any remaining nodes.
        let mut ordered_ids: Vec<String> = Vec::with_capacity(node_map.len());
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();

        if node_map.contains_key(&root_doc_id) {
            visited.insert(root_doc_id.clone());
            queue.push_back(root_doc_id.clone());
        } else {
            let mut roots: Vec<String> = in_degree
                .iter()
                .filter(|(_, deg)| **deg == 0)
                .map(|(k, _)| k.clone())
                .collect();
            roots.sort();
            for r in roots {
                if node_map.contains_key(&r) && visited.insert(r.clone()) {
                    queue.push_back(r);
                }
            }
        }

        while let Some(curr) = queue.pop_front() {
            ordered_ids.push(curr.clone());
            if let Some(nexts) = adj.get(&curr) {
                let mut sorted_nexts: Vec<String> = nexts.clone();
                sorted_nexts.sort_by(|a, b| {
                    let sa = node_map
                        .get(a)
                        .map(|n| n.category.stage_order())
                        .unwrap_or(99);
                    let sb = node_map
                        .get(b)
                        .map(|n| n.category.stage_order())
                        .unwrap_or(99);
                    sa.cmp(&sb).then_with(|| a.cmp(b))
                });
                for nxt in sorted_nexts {
                    if node_map.contains_key(&nxt) && visited.insert(nxt.clone()) {
                        queue.push_back(nxt);
                    }
                }
            }
        }

        // Append any disconnected or cyclic remainder deterministically by stage_order then doc_id.
        let mut remaining: Vec<String> = node_map
            .keys()
            .filter(|id| !visited.contains(*id))
            .cloned()
            .collect();
        remaining.sort_by(|a, b| {
            let sa = node_map[a].category.stage_order();
            let sb = node_map[b].category.stage_order();
            sa.cmp(&sb).then_with(|| a.cmp(b))
        });
        ordered_ids.extend(remaining);

        let ordered_nodes: Vec<DocumentFlowNode> = ordered_ids
            .into_iter()
            .filter_map(|id| node_map.remove(&id))
            .collect();

        Ok(Self {
            root_doc_id,
            nodes: ordered_nodes,
            edges,
        })
    }

    pub fn hop_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn ordered_doc_ids(&self) -> Vec<&str> {
        self.nodes.iter().map(|n| n.doc_id.as_str()).collect()
    }

    /// Computes total shipped quantity (`RFMNG`) for a sales order item from downstream
    /// `GoodsMovement` (`R`) edges (falling back to `OutboundDelivery` (`J`) when PGI edges are
    /// absent).
    pub fn shipped_qty_for_item(&self, sales_order_id: &str, item_no: &str) -> Decimal {
        let mut pgi_qty = Decimal::ZERO;
        let mut delivery_qty = Decimal::ZERO;
        let mut delivery_docs: BTreeSet<&str> = BTreeSet::new();

        for e in &self.edges {
            let matches_so = e.preceding_doc == sales_order_id
                && e.preceding_item.as_deref().is_none_or(|p| p == item_no);
            let cat = DocumentFlowCategory::from_vbtyp(&e.subsequent_vbtyp);
            if matches_so && cat == DocumentFlowCategory::OutboundDelivery {
                delivery_docs.insert(e.subsequent_doc.as_str());
                if let Some(q) = e.ref_qty {
                    delivery_qty += q;
                }
            }
            if matches_so && cat == DocumentFlowCategory::GoodsMovement {
                if let Some(q) = e.ref_qty {
                    pgi_qty += q;
                }
            }
        }

        // Also sum PGI edges linked through the outbound delivery.
        for e in &self.edges {
            if delivery_docs.contains(e.preceding_doc.as_str())
                && DocumentFlowCategory::from_vbtyp(&e.subsequent_vbtyp)
                    == DocumentFlowCategory::GoodsMovement
            {
                if let Some(q) = e.ref_qty {
                    pgi_qty += q;
                }
            }
        }

        if pgi_qty > Decimal::ZERO {
            pgi_qty
        } else {
            delivery_qty
        }
    }
}

// ============================================================================
// 4. UKMBP_CMS_SGM Credit Hold Assessment & Sandbox Release Simulation
// ============================================================================

/// SAP `VBAK.CMGST` overall credit status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreditStatus {
    /// Blank — Credit check not performed.
    NotChecked,
    /// `A` — Credit check executed, document OK.
    Approved,
    /// `B` — Credit check executed, document NOT OK (blocked).
    Blocked,
    /// `C` — Credit check executed, document not OK, partial release.
    PartiallyReleased,
    /// `D` — Document released by credit representative.
    Released,
}

impl CreditStatus {
    pub fn from_sap_cmgst(code: &str) -> Self {
        match code.trim().to_ascii_uppercase().as_str() {
            "A" => Self::Approved,
            "B" => Self::Blocked,
            "C" => Self::PartiallyReleased,
            "D" => Self::Released,
            _ => Self::NotChecked,
        }
    }

    pub fn sap_code(self) -> &'static str {
        match self {
            Self::NotChecked => "",
            Self::Approved => "A",
            Self::Blocked => "B",
            Self::PartiallyReleased => "C",
            Self::Released => "D",
        }
    }
}

/// Evaluated SAP `UKMBP_CMS_SGM` credit exposure, `CMGST` status, `LIFSK` delivery blocks,
/// and `FAKSK` billing block for a sales order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditHoldAssessment {
    pub sales_order_id: String,
    pub partner_id: String,
    pub credit_segment: String,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub credit_limit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_ar_exposure: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub open_orders_exposure: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_exposure: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub over_limit_amount: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub utilization_pct: Option<Decimal>,
    pub cmgst: CreditStatus,
    pub credit_blocked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_delivery_block: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub line_delivery_blocks: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_billing_block: Option<String>,
    pub delivery_eligible: bool,
    pub billing_eligible: bool,
}

/// Non-destructive sandbox preview returned by [`CreditHoldAssessment::simulate_credit_release`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditReleaseSimulation {
    pub sales_order_id: String,
    /// Always `true`: preview runs strictly in the local sandbox without touching source HANA.
    pub sandbox_only: bool,
    pub before_cmgst: CreditStatus,
    pub after_cmgst: CreditStatus,
    pub before_delivery_eligible: bool,
    pub after_delivery_eligible: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub over_limit_waived: Decimal,
    pub remaining_blocks: Vec<String>,
    pub simulated_by: String,
    pub reason: String,
    pub assessment_after: CreditHoldAssessment,
}

impl CreditHoldAssessment {
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate(
        sales_order_id: impl Into<String>,
        partner_id: impl Into<String>,
        credit_segment: impl Into<String>,
        currency: Currency,
        credit_limit: Decimal,
        open_ar_exposure: Decimal,
        open_orders_exposure: Decimal,
        cmgst: CreditStatus,
        header_delivery_block: Option<String>,
        line_delivery_blocks: BTreeMap<String, String>,
        header_billing_block: Option<String>,
    ) -> Self {
        let dp = currency.minor_units();
        let round = |v: Decimal| -> Decimal {
            v.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven)
        };

        let credit_limit = round(credit_limit);
        let open_ar_exposure = round(open_ar_exposure);
        let open_orders_exposure = round(open_orders_exposure);
        let total_exposure = round(open_ar_exposure + open_orders_exposure);
        let over_limit_amount = round((total_exposure - credit_limit).max(Decimal::ZERO));
        let utilization_pct = if credit_limit > Decimal::ZERO {
            (total_exposure * Decimal::from(100))
                .checked_div(credit_limit)
                .map(|r| r.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven))
        } else {
            None
        };

        let clean_opt = |opt: Option<String>| -> Option<String> {
            opt.and_then(|s| {
                let t = s.trim().to_string();
                if t.is_empty() { None } else { Some(t) }
            })
        };
        let header_delivery_block = clean_opt(header_delivery_block);
        let header_billing_block = clean_opt(header_billing_block);
        let line_delivery_blocks: BTreeMap<String, String> = line_delivery_blocks
            .into_iter()
            .filter_map(|(k, v)| {
                let t = v.trim().to_string();
                if t.is_empty() { None } else { Some((k, t)) }
            })
            .collect();

        let credit_blocked = match cmgst {
            CreditStatus::Blocked | CreditStatus::PartiallyReleased => true,
            CreditStatus::Released => false,
            CreditStatus::Approved | CreditStatus::NotChecked => over_limit_amount > Decimal::ZERO,
        };

        let delivery_eligible = !credit_blocked && header_delivery_block.is_none();
        let billing_eligible = header_billing_block.is_none();

        Self {
            sales_order_id: sales_order_id.into(),
            partner_id: partner_id.into(),
            credit_segment: credit_segment.into(),
            currency,
            credit_limit,
            open_ar_exposure,
            open_orders_exposure,
            total_exposure,
            over_limit_amount,
            utilization_pct,
            cmgst,
            credit_blocked,
            header_delivery_block,
            line_delivery_blocks,
            header_billing_block,
            delivery_eligible,
            billing_eligible,
        }
    }

    /// Simulates a credit hold release (`CMGST -> 'D'`, Released) non-destructively without
    /// mutating `&self`, preserving any independent `LIFSK` delivery blocks or `FAKSK` billing
    /// blocks so the operator sees exact post-release eligibility.
    pub fn simulate_credit_release(
        &self,
        simulated_by: impl Into<String>,
        reason: impl Into<String>,
    ) -> CreditReleaseSimulation {
        let mut after = self.clone();
        after.cmgst = CreditStatus::Released;
        after.credit_blocked = false;
        after.delivery_eligible = after.header_delivery_block.is_none();

        let mut remaining_blocks = Vec::new();
        if let Some(ref lifsk) = after.header_delivery_block {
            remaining_blocks.push(format!("Header Delivery Block LIFSK={lifsk}"));
        }
        for (item, lifsk) in &after.line_delivery_blocks {
            remaining_blocks.push(format!("Line {item} Delivery Block LIFSK={lifsk}"));
        }
        if let Some(ref faksk) = after.header_billing_block {
            remaining_blocks.push(format!("Header Billing Block FAKSK={faksk}"));
        }

        CreditReleaseSimulation {
            sales_order_id: self.sales_order_id.clone(),
            sandbox_only: true,
            before_cmgst: self.cmgst,
            after_cmgst: after.cmgst,
            before_delivery_eligible: self.delivery_eligible,
            after_delivery_eligible: after.delivery_eligible,
            over_limit_waived: self.over_limit_amount,
            remaining_blocks,
            simulated_by: simulated_by.into(),
            reason: reason.into(),
            assessment_after: after,
        }
    }
}

// ============================================================================
// 5. VBEP Schedule Lines (Confirmed vs Backordered & Partial Shipping)
// ============================================================================

/// SAP `VBEP` schedule line tracking ordered (`WMENG`), confirmed (`BMENG`), shipped, and
/// backordered quantities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleLine {
    pub sales_order_id: String,
    pub item_no: String,
    /// Schedule line counter (`ETENR`, e.g. `"0001"`).
    pub etenr: String,
    /// Scheduled delivery date (`EDATU`).
    pub edatu: NaiveDate,
    /// Ordered quantity (`WMENG`).
    #[serde(with = "rust_decimal::serde::str")]
    pub wmeng: Decimal,
    /// Confirmed ATP quantity (`BMENG`).
    #[serde(with = "rust_decimal::serde::str")]
    pub bmeng: Decimal,
    /// Already shipped (PGI) quantity linked from `VBFA`/`LIPS`.
    #[serde(default, with = "rust_decimal::serde::str")]
    pub shipped_qty: Decimal,
    /// Optional schedule-line delivery block (`LIFSP`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_block: Option<String>,
}

impl ScheduleLine {
    pub fn backordered_qty(&self) -> Decimal {
        (self.wmeng - self.bmeng).max(Decimal::ZERO)
    }

    pub fn open_to_ship_qty(&self) -> Decimal {
        (self.wmeng - self.shipped_qty).max(Decimal::ZERO)
    }

    pub fn confirmed_open_qty(&self) -> Decimal {
        (self.bmeng - self.shipped_qty).max(Decimal::ZERO)
    }

    pub fn is_fully_confirmed(&self) -> bool {
        self.bmeng >= self.wmeng
    }

    pub fn is_backordered(&self) -> bool {
        self.backordered_qty() > Decimal::ZERO
    }
}

/// Aggregated schedule line confirmation and backorder summary for a sales order item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleLineSummary {
    #[serde(with = "rust_decimal::serde::str")]
    pub total_ordered_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_confirmed_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_backordered_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_shipped_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_open_qty: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earliest_delivery_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_delivery_date: Option<NaiveDate>,
    pub has_backorder: bool,
}

/// Summarizes all `VBEP` schedule lines for an item.
pub fn summarize_schedule_lines(lines: &[ScheduleLine]) -> ScheduleLineSummary {
    let mut total_ordered = Decimal::ZERO;
    let mut total_confirmed = Decimal::ZERO;
    let mut total_shipped = Decimal::ZERO;
    let mut earliest: Option<NaiveDate> = None;
    let mut latest: Option<NaiveDate> = None;

    for l in lines {
        total_ordered += l.wmeng;
        total_confirmed += l.bmeng;
        total_shipped += l.shipped_qty;
        earliest = Some(earliest.map_or(l.edatu, |e| e.min(l.edatu)));
        latest = Some(latest.map_or(l.edatu, |e| e.max(l.edatu)));
    }

    let total_backordered = (total_ordered - total_confirmed).max(Decimal::ZERO);
    let total_open = (total_ordered - total_shipped).max(Decimal::ZERO);

    ScheduleLineSummary {
        total_ordered_qty: total_ordered,
        total_confirmed_qty: total_confirmed,
        total_backordered_qty: total_backordered,
        total_shipped_qty: total_shipped,
        total_open_qty: total_open,
        earliest_delivery_date: earliest,
        latest_delivery_date: latest,
        has_backorder: total_backordered > Decimal::ZERO,
    }
}

// ============================================================================
// 6. CUOBJ / AUSP / CABN KMAT Variant Configuration Instance & VA00 Surcharges
// ============================================================================

/// Single characteristic value assignment from `CABN`/`AUSP` for a KMAT `CUOBJ`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantCharacteristicValue {
    /// Characteristic technical name (`CABN.ATNAM`, e.g. `"ATEX_ZONE"`).
    pub atnam: String,
    /// Human-readable description (`CABNT.ATBEZ`).
    pub description: String,
    /// Assigned value (`AUSP.ATWRT` or formatted numeric `ATFLV`, e.g. `"ZONE1"`, `"4500"`).
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Optional `VARCOND` variant pricing key linking to `PRCD_ELEMENTS.VA00`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_key: Option<String>,
}

/// Variant pricing condition surcharge (`PRCD_ELEMENTS.KSCHL = 'VA00'`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantSurchargeLine {
    /// Variant key (`VARCOND`), e.g. `"ATEX_ZONE1"`, `"NORSOK_M501"`.
    pub variant_key: String,
    /// Condition type (normally `"VA00"`).
    pub condition_type: String,
    pub unit_surcharge: Money,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub extended_surcharge: Money,
}

impl VariantSurchargeLine {
    pub fn new(
        variant_key: impl Into<String>,
        unit_surcharge: Money,
        qty: Decimal,
    ) -> Self {
        let extended = unit_surcharge.mul(qty).rounded();
        Self {
            variant_key: variant_key.into(),
            condition_type: "VA00".to_string(),
            unit_surcharge: unit_surcharge.rounded(),
            qty,
            extended_surcharge: extended,
        }
    }
}

/// Hydrated SAP KMAT Variant Configuration (`VBAP.CUOBJ` + `CABN`/`AUSP` + `VA00` surcharges).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantConfigInstance {
    pub cuobj: String,
    pub material_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sales_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_no: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub characteristics: Vec<VariantCharacteristicValue>,
    pub va00_surcharges: Vec<VariantSurchargeLine>,
    pub currency: Currency,
    pub total_unit_surcharge: Money,
    pub total_extended_surcharge: Money,
    /// Preserved custom append tag (`VBAP.ZZ_TAG_NO`, e.g. `"XV-4401A/B"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zz_tag_no: Option<String>,
}

impl VariantConfigInstance {
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        cuobj: impl Into<String>,
        material_id: impl Into<String>,
        sales_order_id: Option<String>,
        item_no: Option<String>,
        qty: Decimal,
        currency: Currency,
        characteristics: Vec<VariantCharacteristicValue>,
        va00_surcharges: Vec<VariantSurchargeLine>,
        zz_tag_no: Option<String>,
    ) -> ErpResult<Self> {
        let mut total_unit = Decimal::ZERO;
        let mut total_ext = Decimal::ZERO;
        for s in &va00_surcharges {
            if s.unit_surcharge.currency != currency || s.extended_surcharge.currency != currency {
                return Err(ErpError::CurrencyMismatch {
                    expected: currency,
                    actual: s.unit_surcharge.currency,
                });
            }
            total_unit += s.unit_surcharge.amount;
            total_ext += s.extended_surcharge.amount;
        }

        Ok(Self {
            cuobj: cuobj.into(),
            material_id: material_id.into(),
            sales_order_id,
            item_no,
            qty,
            characteristics,
            va00_surcharges,
            currency,
            total_unit_surcharge: Money::new(total_unit, currency).rounded(),
            total_extended_surcharge: Money::new(total_ext, currency).rounded(),
            zz_tag_no,
        })
    }

    /// Looks up a characteristic value by SAP `CABN.ATNAM` (case-insensitive).
    pub fn characteristic(&self, atnam: &str) -> Option<&str> {
        self.characteristics
            .iter()
            .find(|c| c.atnam.eq_ignore_ascii_case(atnam))
            .map(|c| c.value.as_str())
    }
}

// ============================================================================
// 7. Return Order Disposition (AUART='RE', 651 CustomerReturns, ABGRU, ZRSK)
// ============================================================================

/// One line item on a Return Order (`AUART='RE'`) or Sales Order with optional `ABGRU` rejection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnOrderLine {
    pub item_no: String,
    pub part_id: String,
    /// SAP item category (`PSTYV`, e.g. `"REN"` for returns).
    pub item_category: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub net_value: Money,
    /// SAP Reason for Rejection (`VBAP.ABGRU`, e.g. `Some("04")`). Rejected lines MUST be
    /// excluded from open backlog, revenue, and MRP demand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
    /// SAP goods movement type (`BWART`, e.g. `"651"` returns into `MARD.RETME`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub movement_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_delivery_id: Option<String>,
}

impl ReturnOrderLine {
    pub fn is_rejected(&self) -> bool {
        self.rejection_reason
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty())
    }
}

/// Disputed Credit Memo Request (`AUART='CR'`, `FAKSK='08'`, `ZRSK` restocking delta).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditMemoDispute {
    pub credit_memo_request_id: String,
    pub doc_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_block: Option<String>,
    pub claimed_amount: Money,
    pub approved_net_amount: Money,
    /// Restocking condition type (`ZRSK`).
    pub restocking_condition_code: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub restocking_pct: Option<Decimal>,
    /// Exact disputed delta (`claimed_amount - approved_net_amount`, e.g. `€3,900.00`).
    pub disputed_delta: Money,
    pub qa_verdict_pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_credit_memo_doc: Option<String>,
}

impl CreditMemoDispute {
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate(
        credit_memo_request_id: impl Into<String>,
        doc_type: impl Into<String>,
        billing_block: Option<String>,
        claimed_amount: Money,
        approved_net_amount: Money,
        restocking_condition_code: impl Into<String>,
        restocking_pct: Option<Decimal>,
        qa_verdict_pending: bool,
        linked_credit_memo_doc: Option<String>,
    ) -> ErpResult<Self> {
        let delta = claimed_amount.checked_sub(approved_net_amount)?.rounded();
        Ok(Self {
            credit_memo_request_id: credit_memo_request_id.into(),
            doc_type: doc_type.into(),
            billing_block,
            claimed_amount: claimed_amount.rounded(),
            approved_net_amount: approved_net_amount.rounded(),
            restocking_condition_code: restocking_condition_code.into(),
            restocking_pct,
            disputed_delta: delta,
            qa_verdict_pending,
            linked_credit_memo_doc,
        })
    }
}

/// Evaluated SAP Customer Return Order (`AUART='RE'`) and `ABGRU` rejection disposition:
/// - Guarantees **0 outbound MRP demand** for return orders (`AUART='RE'`).
/// - Routes `651` returned inventory strictly into [`StockBucket::CustomerReturns`] (`MARD.RETME`),
///   never unrestricted ATP stock.
/// - Excludes every `ABGRU`-rejected line from open backlog and revenue totals.
/// - Tracks disputed Credit Memo (`CR` / `ZRSK` / `FAKSK='08'`) restocking delta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnOrderDisposition {
    pub order_id: String,
    pub doc_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_invoice_id: Option<String>,
    pub is_return_order: bool,
    /// Outbound MRP demand generated by this document: strictly `0` for `AUART='RE'`.
    #[serde(with = "rust_decimal::serde::str")]
    pub outbound_mrp_demand_qty: Decimal,
    /// Destination stock bucket for `651` return receipts (`StockBucket::CustomerReturns`).
    pub target_stock_bucket: StockBucket,
    /// Always `false` for `StockBucket::CustomerReturns` (blocked from general ATP).
    pub is_atp_available: bool,
    /// Total active returned stock quantity (`BWART='651'` on non-rejected return lines).
    #[serde(with = "rust_decimal::serde::str")]
    pub returned_stock_qty: Decimal,
    pub active_lines: Vec<ReturnOrderLine>,
    pub rejected_lines: Vec<ReturnOrderLine>,
    /// Open sales backlog contribution (`0.00` for return orders; excludes all `ABGRU` lines).
    pub open_backlog_value: Money,
    /// Total net value excluded due to `VBAP.ABGRU` reason-for-rejection codes.
    pub excluded_rejected_value: Money,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit_memo_dispute: Option<CreditMemoDispute>,
}

impl ReturnOrderDisposition {
    pub fn evaluate(
        order_id: impl Into<String>,
        doc_type: impl Into<String>,
        original_invoice_id: Option<String>,
        currency: Currency,
        lines: Vec<ReturnOrderLine>,
        credit_memo_dispute: Option<CreditMemoDispute>,
    ) -> ErpResult<Self> {
        let doc_type = doc_type.into().trim().to_ascii_uppercase();
        let is_return_order = doc_type == "RE";

        let mut active_lines = Vec::new();
        let mut rejected_lines = Vec::new();
        let mut excluded_rejected = Decimal::ZERO;
        let mut open_backlog = Decimal::ZERO;
        let mut outbound_mrp_demand = Decimal::ZERO;
        let mut returned_stock_qty = Decimal::ZERO;

        for line in lines {
            if line.net_value.currency != currency {
                return Err(ErpError::CurrencyMismatch {
                    expected: currency,
                    actual: line.net_value.currency,
                });
            }
            if line.is_rejected() {
                excluded_rejected += line.net_value.amount;
                rejected_lines.push(line);
                continue;
            }
            if is_return_order {
                // Return orders NEVER generate outbound MRP demand or positive sales backlog.
                if line.movement_type.as_deref().map(str::trim) == Some("651")
                    || line.item_category.trim().eq_ignore_ascii_case("REN")
                {
                    returned_stock_qty += line.qty;
                }
            } else {
                outbound_mrp_demand += line.qty;
                open_backlog += line.net_value.amount;
            }
            active_lines.push(line);
        }

        let target_stock_bucket = StockBucket::CustomerReturns;
        let is_atp_available = target_stock_bucket.is_general_available();

        Ok(Self {
            order_id: order_id.into(),
            doc_type,
            original_invoice_id,
            is_return_order,
            outbound_mrp_demand_qty: outbound_mrp_demand,
            target_stock_bucket,
            is_atp_available,
            returned_stock_qty,
            active_lines,
            rejected_lines,
            open_backlog_value: Money::new(open_backlog, currency).rounded(),
            excluded_rejected_value: Money::new(excluded_rejected, currency).rounded(),
            credit_memo_dispute,
        })
    }
}
