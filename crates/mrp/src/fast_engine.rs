use std::collections::BTreeMap;

use bomcad_erp_core::{ErpError, ErpResult};
use rayon::prelude::*;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

use crate::engine::{
    assemble_mrp_output, compile_multiplant_plan, plan_node_at_level, take_node_demands,
    DemandSlot, NodePlanOutcome,
};
use crate::model::{LotSizingRule, MakeOrBuy, MrpInput, MrpOutput, MrpV2Input, PlanningSegment};

/// Fixed-point scaling factor for quantities inside [`FastMrpEngine`] (`1.000` unit = `1_000`).
pub const MILLI_SCALE: i64 = 1_000;

/// Compact lot-sizing discriminator for cache-friendly batch MRP arrays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FastLotSizing {
    LotForLot,
    FixedOrderQty(i64),
    PackMultiple(i64),
    PeriodOfSupply(u16),
}

/// Cache-friendly SKU master entry for [`FastMrpEngine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FastPart {
    pub initial_stock_milli: i64,
    pub safety_stock_milli: i64,
    pub unit_cost_cents: i64,
    pub lot_sizing: FastLotSizing,
    pub lead_buckets: u16,
    pub is_make: bool,
}

impl FastPart {
    pub fn new(
        initial_stock_units: i64,
        safety_stock_units: i64,
        lead_buckets: u16,
        lot_sizing: FastLotSizing,
        unit_cost_cents: i64,
        is_make: bool,
    ) -> Self {
        Self {
            initial_stock_milli: initial_stock_units.saturating_mul(MILLI_SCALE),
            safety_stock_milli: safety_stock_units.saturating_mul(MILLI_SCALE),
            unit_cost_cents,
            lot_sizing,
            lead_buckets,
            is_make,
        }
    }
}

/// Dense `u32` BOM edge `(parent_idx, child_idx, qty_per_milli, scrap_bps)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FastBomEdge {
    pub parent: u32,
    pub child: u32,
    /// Quantity per parent scaled by [`MILLI_SCALE`] (`1_000` = 1.000).
    pub qty_per_milli: i64,
    pub fixed_qty: bool,
    /// Scrap allowance in basis points (`0` = 0%, `500` = 5.00%).
    pub scrap_bps: u16,
}

/// Dense independent demand or scheduled receipt entry targeting `(part_idx, bucket)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FastBucketEvent {
    pub part_idx: u32,
    pub bucket: u16,
    pub qty_milli: i64,
}

/// Compact 16-byte planned order produced by [`FastMrpEngine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FastPlannedOrder {
    pub part_idx: u32,
    /// Start working-day bucket offset (negative indicates past-due!).
    pub start_bucket: i16,
    pub due_bucket: u16,
    pub qty_milli: i64,
}

/// Result returned by [`FastMrpEngine::run`].
#[derive(Debug, Clone)]
pub struct FastMrpResult {
    pub num_parts: usize,
    pub num_bom_edges: usize,
    pub max_llc: u32,
    pub llc: Vec<u32>,
    /// Flat array of all generated planned orders across all LLC levels.
    pub planned_orders: Vec<FastPlannedOrder>,
    /// Per-part `(start_idx, len)` slice into `planned_orders`.
    pub order_ranges: Vec<(u32, u32)>,
    pub total_planned_qty_milli: i128,
    pub total_spend_cents: i128,
    pub past_due_count: u64,
    pub shortage_count: u64,
    pub safety_stock_breach_count: u64,
}

impl FastMrpResult {
    pub fn orders_for_part(&self, part_idx: u32) -> &[FastPlannedOrder] {
        let (start, len) = self.order_ranges[part_idx as usize];
        let s = start as usize;
        &self.planned_orders[s..s + len as usize]
    }
}

/// High-performance multi-level batch MRP explosion engine built on dense `u32` CSR
/// forward + reverse adjacency lists and lock-free `rayon` parallelism inside each LLC level.
///
/// Designed to explode 100,000 SKUs and 1,000,000 BOM lines across a multi-month working-day
/// horizon in well under 1.0 second in `--release` mode.
#[derive(Debug, Clone)]
pub struct FastMrpEngine {
    pub num_parts: usize,
    pub horizon_buckets: usize,
    pub parts: Vec<FastPart>,
    /// Forward CSR offsets (`num_parts + 1`).
    pub fwd_offsets: Vec<u32>,
    pub fwd_children: Vec<u32>,
    /// Reverse CSR (child -> parents) for atomic-free, lock-free parallel pull per LLC level!
    pub rev_offsets: Vec<u32>,
    pub rev_parents: Vec<u32>,
    /// Effective child qty per parent unit in milli-units (including scrap bps).
    pub rev_eff_milli: Vec<i64>,
    pub rev_fixed: Vec<bool>,
    pub llc: Vec<u32>,
    pub max_llc: u32,
    pub level_offsets: Vec<usize>,
    pub level_parts: Vec<u32>,
    /// Pre-indexed CSR of independent demands per part.
    pub indep_offsets: Vec<u32>,
    pub indep_buckets: Vec<u16>,
    pub indep_qtys: Vec<i64>,
    /// Pre-indexed CSR of scheduled receipts per part.
    pub sched_offsets: Vec<u32>,
    pub sched_buckets: Vec<u16>,
    pub sched_qtys: Vec<i64>,
}

impl FastMrpEngine {
    /// Compiles dense parts, BOM edges, independent demands, and scheduled receipts into
    /// forward + reverse CSR structures and verifies acyclicity via Kahn's LLC sort.
    pub fn build(
        parts: Vec<FastPart>,
        edges: &[FastBomEdge],
        independent_demands: &[FastBucketEvent],
        scheduled_receipts: &[FastBucketEvent],
        horizon_buckets: usize,
    ) -> ErpResult<Self> {
        let n = parts.len();
        if horizon_buckets == 0 || horizon_buckets > (u16::MAX as usize) {
            return Err(ErpError::Validation(format!(
                "horizon_buckets must be in 1..={}, got {horizon_buckets}",
                u16::MAX
            )));
        }

        // 1. Count forward & reverse degrees in a single pass.
        let mut out_deg = vec![0u32; n];
        let mut in_deg = vec![0u32; n];
        for e in edges {
            let p = e.parent as usize;
            let c = e.child as usize;
            if p >= n || c >= n {
                return Err(ErpError::Validation(format!(
                    "BOM edge ({p} -> {c}) out of bounds for {n} parts"
                )));
            }
            if p == c {
                return Err(ErpError::Validation(format!(
                    "BOM cycle detected: self-loop on part index {p}"
                )));
            }
            out_deg[p] += 1;
            in_deg[c] += 1;
        }

        // 2. Prefix sums for Forward CSR and Reverse CSR.
        let mut fwd_offsets = vec![0u32; n + 1];
        let mut rev_offsets = vec![0u32; n + 1];
        for i in 0..n {
            fwd_offsets[i + 1] = fwd_offsets[i] + out_deg[i];
            rev_offsets[i + 1] = rev_offsets[i] + in_deg[i];
        }
        let m = edges.len();
        let mut fwd_children = vec![0u32; m];
        let mut rev_parents = vec![0u32; m];
        let mut rev_eff_milli = vec![0i64; m];
        let mut rev_fixed = vec![false; m];

        let mut f_cur = fwd_offsets[..n].to_vec();
        let mut r_cur = rev_offsets[..n].to_vec();

        for e in edges {
            let p = e.parent as usize;
            let c = e.child as usize;
            let fs = f_cur[p] as usize;
            f_cur[p] += 1;
            fwd_children[fs] = e.child;

            let rs = r_cur[c] as usize;
            r_cur[c] += 1;
            rev_parents[rs] = e.parent;
            let eff = if e.scrap_bps == 0 {
                e.qty_per_milli
            } else {
                let num = (e.qty_per_milli as i128)
                    .checked_mul(10_000i128 + e.scrap_bps as i128)
                    .and_then(|v| v.checked_add(9_999))
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "FastMrpEngine BOM edge {} -> {} effective qty_per_milli overflows i128",
                            e.parent, e.child
                        ))
                    })?;
                i64::try_from(num / 10_000).map_err(|_| {
                    ErpError::Validation(format!(
                        "FastMrpEngine BOM edge {} -> {} effective qty_per_milli ({}) exceeds i64 range",
                        e.parent,
                        e.child,
                        num / 10_000
                    ))
                })?
            };
            rev_eff_milli[rs] = eff;
            rev_fixed[rs] = e.fixed_qty;
        }

        // 3. Kahn's topological sort computing Low-Level Code (LLC) with cycle detection.
        let mut llc = vec![0u32; n];
        let mut rem_in = in_deg;
        let mut queue = Vec::with_capacity(n);
        for (idx, &deg) in rem_in.iter().enumerate() {
            if deg == 0 {
                queue.push(idx as u32);
            }
        }

        let mut head = 0usize;
        let mut max_llc = 0u32;
        while head < queue.len() {
            let u = queue[head] as usize;
            head += 1;
            let next_lvl = llc[u] + 1;
            let s = fwd_offsets[u] as usize;
            let e = fwd_offsets[u + 1] as usize;
            for &v_u32 in &fwd_children[s..e] {
                let v = v_u32 as usize;
                if next_lvl > llc[v] {
                    llc[v] = next_lvl;
                    if next_lvl > max_llc {
                        max_llc = next_lvl;
                    }
                }
                rem_in[v] -= 1;
                if rem_in[v] == 0 {
                    queue.push(v_u32);
                }
            }
        }
        if head != n {
            return Err(ErpError::Validation(format!(
                "BOM cycle detected in FastMrpEngine ({} of {n} parts unreachable in DAG order)",
                n - head
            )));
        }

        // 4. Bucket parts contiguously by LLC level.
        let num_levels = (max_llc as usize) + 1;
        let mut lvl_counts = vec![0usize; num_levels];
        for &l in &llc {
            lvl_counts[l as usize] += 1;
        }
        let mut level_offsets = vec![0usize; num_levels + 1];
        for l in 0..num_levels {
            level_offsets[l + 1] = level_offsets[l] + lvl_counts[l];
        }
        let mut level_parts = vec![0u32; n];
        let mut l_cur = level_offsets[..num_levels].to_vec();
        for (idx, &l) in llc.iter().enumerate() {
            let slot = l_cur[l as usize];
            l_cur[l as usize] += 1;
            level_parts[slot] = idx as u32;
        }

        // 5. Index independent demands & scheduled receipts into flat CSR arrays by part_idx.
        let (indep_offsets, indep_buckets, indep_qtys) =
            index_bucket_events(n, horizon_buckets, independent_demands)?;
        let (sched_offsets, sched_buckets, sched_qtys) =
            index_bucket_events(n, horizon_buckets, scheduled_receipts)?;

        Ok(Self {
            num_parts: n,
            horizon_buckets,
            parts,
            fwd_offsets,
            fwd_children,
            rev_offsets,
            rev_parents,
            rev_eff_milli,
            rev_fixed,
            llc,
            max_llc,
            level_offsets,
            level_parts,
            indep_offsets,
            indep_buckets,
            indep_qtys,
            sched_offsets,
            sched_buckets,
            sched_qtys,
        })
    }

    /// Converts a rich domain [`MrpInput`] into a compiled [`FastMrpEngine`] so both engines
    /// can be cross-checked on the exact same dataset.
    pub fn from_mrp_input(
        input: &MrpInput,
        horizon_buckets: usize,
    ) -> ErpResult<(Self, Vec<bomcad_erp_core::PartId>)> {
        use std::collections::HashMap;
        if horizon_buckets == 0 {
            return Err(ErpError::Validation(
                "FastMrpEngine horizon_buckets must be >= 1".into(),
            ));
        }
        let mut part_to_idx: HashMap<bomcad_erp_core::PartId, u32> =
            HashMap::with_capacity(input.parts.len());
        let mut idx_to_part = Vec::with_capacity(input.parts.len());
        let mut fast_parts = Vec::with_capacity(input.parts.len());

        for p in &input.parts {
            let idx = idx_to_part.len() as u32;
            part_to_idx.insert(p.part_id.clone(), idx);
            idx_to_part.push(p.part_id.clone());

            if p.safety_stock < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "part '{}' has negative safety_stock ({})",
                    p.part_id, p.safety_stock
                )));
            }
            let init_milli = checked_decimal_to_milli(
                input
                    .initial_stock
                    .get(&p.part_id)
                    .copied()
                    .unwrap_or(Decimal::ZERO),
                &format!("initial_stock for part '{}'", p.part_id),
            )?;
            let ss_milli = checked_decimal_to_milli(
                p.safety_stock,
                &format!("safety_stock for part '{}'", p.part_id),
            )?;
            let cost_cents = p
                .unit_cost
                .checked_mul(Decimal::from(100))
                .and_then(|v| v.round().to_i64())
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "FastMrpEngine unit_cost {} for part '{}' exceeds i64 cents range",
                        p.unit_cost, p.part_id
                    ))
                })?;
            let lot = match p.lot_sizing {
                LotSizingRule::LotForLot => FastLotSizing::LotForLot,
                LotSizingRule::FixedOrderQty(q) => {
                    if q <= Decimal::ZERO {
                        return Err(ErpError::Validation(format!(
                            "FixedOrderQty for part '{}' must be strictly positive, got {q}",
                            p.part_id
                        )));
                    }
                    let q_milli = checked_decimal_to_milli(
                        q,
                        &format!("FixedOrderQty for part '{}'", p.part_id),
                    )?;
                    if q_milli <= 0 {
                        return Err(ErpError::Validation(format!(
                            "FixedOrderQty for part '{}' rounds to non-positive milli-units ({q})",
                            p.part_id
                        )));
                    }
                    FastLotSizing::FixedOrderQty(q_milli)
                }
                LotSizingRule::PackMultiple(q) => {
                    if q <= Decimal::ZERO {
                        return Err(ErpError::Validation(format!(
                            "PackMultiple for part '{}' must be strictly positive, got {q}",
                            p.part_id
                        )));
                    }
                    let q_milli = checked_decimal_to_milli(
                        q,
                        &format!("PackMultiple for part '{}'", p.part_id),
                    )?;
                    if q_milli <= 0 {
                        return Err(ErpError::Validation(format!(
                            "PackMultiple for part '{}' rounds to non-positive milli-units ({q})",
                            p.part_id
                        )));
                    }
                    FastLotSizing::PackMultiple(q_milli)
                }
                LotSizingRule::PeriodOfSupply(d) => FastLotSizing::PeriodOfSupply(
                    u16::try_from(d).map_err(|_| {
                        ErpError::Validation(format!(
                            "FastMrpEngine PeriodOfSupply({d}) for part '{}' exceeds u16 range",
                            p.part_id
                        ))
                    })?,
                ),
            };
            let lead_buckets = u16::try_from(p.lead_days).map_err(|_| {
                ErpError::Validation(format!(
                    "FastMrpEngine lead_days({}) for part '{}' exceeds u16 range",
                    p.lead_days, p.part_id
                ))
            })?;
            fast_parts.push(FastPart {
                initial_stock_milli: init_milli,
                safety_stock_milli: ss_milli,
                unit_cost_cents: cost_cents,
                lot_sizing: lot,
                lead_buckets,
                is_make: matches!(p.make_or_buy, MakeOrBuy::Make),
            });
        }

        let mut intern = |part_id: &bomcad_erp_core::PartId| -> ErpResult<u32> {
            if let Some(&idx) = part_to_idx.get(part_id) {
                Ok(idx)
            } else {
                let idx = idx_to_part.len() as u32;
                part_to_idx.insert(part_id.clone(), idx);
                idx_to_part.push(part_id.clone());
                let init_milli = checked_decimal_to_milli(
                    input
                        .initial_stock
                        .get(part_id)
                        .copied()
                        .unwrap_or(Decimal::ZERO),
                    &format!("initial_stock for part '{part_id}'"),
                )?;
                fast_parts.push(FastPart {
                    initial_stock_milli: init_milli,
                    safety_stock_milli: 0,
                    unit_cost_cents: 0,
                    lot_sizing: FastLotSizing::LotForLot,
                    lead_buckets: 0,
                    is_make: false,
                });
                Ok(idx)
            }
        };

        let mut fast_edges = Vec::with_capacity(input.bom_edges.len());
        for e in &input.bom_edges {
            if e.qty_per <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "BOM edge {} -> {} must have qty_per > 0, got {}",
                    e.parent, e.child, e.qty_per
                )));
            }
            if e.scrap_rate < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "BOM edge {} -> {} must have scrap_rate >= 0, got {}",
                    e.parent, e.child, e.scrap_rate
                )));
            }
            let p_idx = intern(&e.parent)?;
            let c_idx = intern(&e.child)?;
            let bps = e
                .scrap_rate
                .checked_mul(Decimal::from(10_000))
                .and_then(|v| v.round().to_u16())
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "FastMrpEngine BOM edge {} -> {} scrap_rate {} exceeds u16 basis points",
                        e.parent, e.child, e.scrap_rate
                    ))
                })?;
            if e.fixed_qty && (!e.scrap_rate.is_zero() || e.qty_per.round_dp(3) != e.qty_per) {
                return Err(ErpError::Validation(format!(
                    "Use full planning for the precise fixed total of {}.",
                    e.child
                )));
            }
            let qty_per_milli = checked_decimal_to_milli(
                e.qty_per,
                &format!("BOM edge {} -> {} qty_per", e.parent, e.child),
            )?;
            fast_edges.push(FastBomEdge {
                parent: p_idx,
                child: c_idx,
                qty_per_milli,
                fixed_qty: e.fixed_qty,
                scrap_bps: bps,
            });
        }

        let mut indep = Vec::with_capacity(input.independent_demands.len());
        for d in &input.independent_demands {
            if d.qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "independent demand '{}' has non-positive qty ({})",
                    d.id, d.qty
                )));
            }
            if let Some(&idx) = part_to_idx.get(&d.part_id) {
                let wd = input
                    .calendar
                    .working_days_between(input.planning_date, d.due_date)
                    .clamp(0, (horizon_buckets - 1) as i64) as u16;
                indep.push(FastBucketEvent {
                    part_idx: idx,
                    bucket: wd,
                    qty_milli: checked_decimal_to_milli(
                        d.qty,
                        &format!("independent demand '{}' for '{}'", d.id, d.part_id),
                    )?,
                });
            }
        }

        let mut sched = Vec::with_capacity(input.scheduled_receipts.len());
        for r in &input.scheduled_receipts {
            if r.qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "scheduled receipt '{}' has non-positive qty ({})",
                    r.id, r.qty
                )));
            }
            if let Some(&idx) = part_to_idx.get(&r.part_id) {
                let wd = input
                    .calendar
                    .working_days_between(input.planning_date, r.due_date)
                    .clamp(0, (horizon_buckets - 1) as i64) as u16;
                sched.push(FastBucketEvent {
                    part_idx: idx,
                    bucket: wd,
                    qty_milli: checked_decimal_to_milli(
                        r.qty,
                        &format!("scheduled receipt '{}' for '{}'", r.id, r.part_id),
                    )?,
                });
            }
        }

        let engine = Self::build(fast_parts, &fast_edges, &indep, &sched, horizon_buckets)?;
        Ok((engine, idx_to_part))
    }

    /// Executes lock-free parallel time-phased MRP explosion level-by-level across `0..=max_llc`.
    /// Uses widening `i128` saturating arithmetic and clamps planned-order `qty_milli` to
    /// `0..=i64::MAX` so extreme BOM explosions or same-bucket sums never wrap negative or panic.
    pub fn run(&self) -> FastMrpResult {
        self.run_internal(false)
            .expect("saturating FastMrpEngine::run never fails")
    }

    /// Fallible variant of [`Self::run`] that returns `Err(ErpError::Validation)` if any bucket
    /// gross requirement, dependent explosion, netting deficit, or lot-sized order quantity
    /// exceeds `i64::MAX` milli-units.
    pub fn try_run(&self) -> ErpResult<FastMrpResult> {
        self.run_internal(true)
    }

    fn run_internal(&self, fail_on_overflow: bool) -> ErpResult<FastMrpResult> {
        let n = self.num_parts;
        let h = self.horizon_buckets;
        let mut all_orders: Vec<FastPlannedOrder> = Vec::with_capacity(n.saturating_mul(2));
        let mut order_ranges: Vec<(u32, u32)> = vec![(0, 0); n];
        let mut total_planned_qty_milli: i128 = 0;
        let mut total_spend_cents: i128 = 0;
        let mut past_due_count: u64 = 0;
        let mut shortage_count: u64 = 0;
        let mut safety_stock_breach_count: u64 = 0;

        // Chunk size balances rayon scheduling overhead against L1-resident scratch reuse.
        const CHUNK_SIZE: usize = 512;

        for level in 0..=(self.max_llc as usize) {
            let slice = &self.level_parts[self.level_offsets[level]..self.level_offsets[level + 1]];
            if slice.is_empty() {
                continue;
            }

            // Parents have a lower low-level code than their children. The current
            // level can read those completed results while its parts run in parallel.
            let prev_orders = &all_orders;
            let prev_ranges = &order_ranges;

            let chunk_results: Vec<ErpResult<ChunkOutput>> = slice
                .par_chunks(CHUNK_SIZE)
                .map(|chunk| {
                    let mut gross = vec![0i128; h];
                    let mut receipts = vec![0i128; h];
                    let mut local_orders: Vec<FastPlannedOrder> =
                        Vec::with_capacity(chunk.len() * 2);
                    let mut local_meta: Vec<(u32, u32, u32)> = Vec::with_capacity(chunk.len());
                    let mut local_qty: i128 = 0;
                    let mut local_spend: i128 = 0;
                    let mut local_pd: u64 = 0;
                    let mut local_sh: u64 = 0;
                    let mut local_ss: u64 = 0;

                    for &part_idx_u32 in chunk {
                        let c = part_idx_u32 as usize;
                        let part = self.parts[c];

                        let mut has_activity = part.initial_stock_milli < part.safety_stock_milli;
                        let mut first_bucket = h;
                        let mut last_bucket = 0usize;

                        // 1. Load independent demands for part `c`.
                        let is = self.indep_offsets[c] as usize;
                        let ie = self.indep_offsets[c + 1] as usize;
                        if is < ie {
                            has_activity = true;
                            for k in is..ie {
                                let b = self.indep_buckets[k] as usize;
                                gross[b] = gross[b].saturating_add(self.indep_qtys[k] as i128);
                                if fail_on_overflow && gross[b] > i64::MAX as i128 {
                                    return Err(ErpError::Validation(format!(
                                        "FastMrpEngine part index {c} bucket {b} gross demand overflow ({})",
                                        gross[b]
                                    )));
                                }
                                if b < first_bucket {
                                    first_bucket = b;
                                }
                                if b > last_bucket {
                                    last_bucket = b;
                                }
                            }
                        }

                        // 2. Pull dependent demands lock-free from all parent planned orders via Reverse CSR!
                        let rs = self.rev_offsets[c] as usize;
                        let re = self.rev_offsets[c + 1] as usize;
                        for edge_i in rs..re {
                            let p = self.rev_parents[edge_i] as usize;
                            if !self.parts[p].is_make {
                                continue;
                            }
                            let (os, olen) = prev_ranges[p];
                            if olen == 0 {
                                continue;
                            }
                            let eff = self.rev_eff_milli[edge_i];
                            let os_u = os as usize;
                            let parent_slice = &prev_orders[os_u..os_u + olen as usize];
                            has_activity = true;
                            for ord in parent_slice {
                                let dep_b = (ord.start_bucket.max(0) as usize).min(h - 1);
                                let multiplier = if self.rev_fixed[edge_i] { MILLI_SCALE } else { ord.qty_milli };
                                let prod = (multiplier as i128).checked_mul(eff as i128);
                                let dep_qty: i128 = match prod {
                                    Some(v) => v / (MILLI_SCALE as i128),
                                    None if fail_on_overflow => {
                                        return Err(ErpError::Validation(format!(
                                            "FastMrpEngine BOM explosion overflow for part index {c} from parent {p}"
                                        )));
                                    }
                                    None => i128::MAX / (MILLI_SCALE as i128),
                                };
                                gross[dep_b] = gross[dep_b].saturating_add(dep_qty);
                                if fail_on_overflow
                                    && (dep_qty > i64::MAX as i128
                                        || gross[dep_b] > i64::MAX as i128)
                                {
                                    return Err(ErpError::Validation(format!(
                                        "FastMrpEngine dependent demand overflow for part index {c} bucket {dep_b} ({})",
                                        gross[dep_b]
                                    )));
                                }
                                if dep_b < first_bucket {
                                    first_bucket = dep_b;
                                }
                                if dep_b > last_bucket {
                                    last_bucket = dep_b;
                                }
                            }
                        }

                        if !has_activity {
                            continue;
                        }

                        if part.initial_stock_milli < part.safety_stock_milli {
                            first_bucket = 0;
                        }

                        // 3. Load scheduled receipts for part `c`.
                        let ss = self.sched_offsets[c] as usize;
                        let se = self.sched_offsets[c + 1] as usize;
                        for k in ss..se {
                            let b = self.sched_buckets[k] as usize;
                            receipts[b] = receipts[b].saturating_add(self.sched_qtys[k] as i128);
                            if fail_on_overflow && receipts[b] > i64::MAX as i128 {
                                return Err(ErpError::Validation(format!(
                                    "FastMrpEngine scheduled receipts overflow for part index {c} bucket {b} ({})",
                                    receipts[b]
                                )));
                            }
                            if b < first_bucket {
                                first_bucket = b;
                            }
                            if b > last_bucket {
                                last_bucket = b;
                            }
                        }

                        if first_bucket == h {
                            first_bucket = 0;
                            last_bucket = 0;
                        }

                        // 4. Time-phased netting + lot sizing across [first_bucket..=last_bucket] in i128.
                        let local_start = local_orders.len() as u32;
                        let mut projected: i128 = part.initial_stock_milli as i128;
                        let safety: i128 = part.safety_stock_milli as i128;

                        for b in first_bucket..=last_bucket {
                            let delta = receipts[b].saturating_sub(gross[b]);
                            projected = projected.saturating_add(delta);

                            if projected < safety {
                                let net_req = safety.saturating_sub(projected);
                                if safety > 0 {
                                    local_ss += 1;
                                }

                                let order_qty_128 = match part.lot_sizing {
                                    FastLotSizing::LotForLot => net_req,
                                    FastLotSizing::FixedOrderQty(foq) if foq > 0 => {
                                        let f = foq as i128;
                                        net_req
                                            .saturating_add(f - 1)
                                            .div_euclid(f)
                                            .saturating_mul(f)
                                    }
                                    FastLotSizing::PackMultiple(pack) if pack > 0 => {
                                        let p = pack as i128;
                                        net_req
                                            .saturating_add(p - 1)
                                            .div_euclid(p)
                                            .saturating_mul(p)
                                    }
                                    FastLotSizing::PeriodOfSupply(days) if days > 1 => {
                                        let end_b = (b + days as usize - 1).min(last_bucket);
                                        let mut running: i128 = 0;
                                        let mut extra: i128 = 0;
                                        for fb in (b + 1)..=end_b {
                                            running = running.saturating_add(
                                                receipts[fb].saturating_sub(gross[fb]),
                                            );
                                            if running < extra.saturating_neg() {
                                                extra = running.saturating_neg();
                                            }
                                        }
                                        net_req.saturating_add(extra)
                                    }
                                    _ => net_req,
                                };

                                if fail_on_overflow && order_qty_128 > i64::MAX as i128 {
                                    return Err(ErpError::Validation(format!(
                                        "FastMrpEngine planned order quantity overflow for part index {c} bucket {b} ({order_qty_128})"
                                    )));
                                }
                                let order_qty = order_qty_128.clamp(0, i64::MAX as i128) as i64;

                                let start_b = (b as i32) - (part.lead_buckets as i32);
                                if start_b < 0 {
                                    local_pd += 1;
                                    local_sh += 1;
                                }

                                local_orders.push(FastPlannedOrder {
                                    part_idx: part_idx_u32,
                                    start_bucket: start_b.clamp(i16::MIN as i32, i16::MAX as i32)
                                        as i16,
                                    due_bucket: b as u16,
                                    qty_milli: order_qty,
                                });
                                local_qty = local_qty.saturating_add(order_qty as i128);
                                local_spend = local_spend.saturating_add(
                                    (order_qty as i128)
                                        .saturating_mul(part.unit_cost_cents as i128)
                                        / (MILLI_SCALE as i128),
                                );
                                projected = projected.saturating_add(order_qty as i128);
                            }

                            // Clear only touched slots so next part starts clean in L1!
                            gross[b] = 0;
                            receipts[b] = 0;
                        }

                        let local_len = (local_orders.len() as u32) - local_start;
                        if local_len > 0 {
                            local_meta.push((part_idx_u32, local_start, local_len));
                        }
                    }

                    Ok(ChunkOutput {
                        orders: local_orders,
                        meta: local_meta,
                        total_qty: local_qty,
                        total_spend: local_spend,
                        past_due: local_pd,
                        shortage: local_sh,
                        ss_breach: local_ss,
                    })
                })
                .collect();

            // Merge parallel chunk outputs into flat `all_orders` and `order_ranges`.
            for res in chunk_results {
                let out = res?;
                let base_offset = all_orders.len() as u32;
                all_orders.extend_from_slice(&out.orders);
                for (part_idx, local_start, len) in out.meta {
                    order_ranges[part_idx as usize] = (base_offset + local_start, len);
                }
                total_planned_qty_milli = total_planned_qty_milli.saturating_add(out.total_qty);
                total_spend_cents = total_spend_cents.saturating_add(out.total_spend);
                past_due_count += out.past_due;
                shortage_count += out.shortage;
                safety_stock_breach_count += out.ss_breach;
            }
        }

        Ok(FastMrpResult {
            num_parts: n,
            num_bom_edges: self.fwd_children.len(),
            max_llc: self.max_llc,
            llc: self.llc.clone(),
            planned_orders: all_orders,
            order_ranges,
            total_planned_qty_milli,
            total_spend_cents,
            past_due_count,
            shortage_count,
            safety_stock_breach_count,
        })
    }
}

struct ChunkOutput {
    orders: Vec<FastPlannedOrder>,
    meta: Vec<(u32, u32, u32)>,
    total_qty: i128,
    total_spend: i128,
    past_due: u64,
    shortage: u64,
    ss_breach: u64,
}

fn index_bucket_events(
    num_parts: usize,
    horizon_buckets: usize,
    events: &[FastBucketEvent],
) -> ErpResult<(Vec<u32>, Vec<u16>, Vec<i64>)> {
    let mut counts = vec![0u32; num_parts];
    for ev in events {
        let p = ev.part_idx as usize;
        if p >= num_parts {
            return Err(ErpError::Validation(format!(
                "bucket event part_idx {p} out of bounds for {num_parts} parts"
            )));
        }
        if (ev.bucket as usize) >= horizon_buckets {
            return Err(ErpError::Validation(format!(
                "bucket {} out of range 0..{horizon_buckets}",
                ev.bucket
            )));
        }
        counts[p] += 1;
    }
    let mut offsets = vec![0u32; num_parts + 1];
    for i in 0..num_parts {
        offsets[i + 1] = offsets[i] + counts[i];
    }
    let total = offsets[num_parts] as usize;
    let mut buckets = vec![0u16; total];
    let mut qtys = vec![0i64; total];
    let mut cur = offsets[..num_parts].to_vec();
    for ev in events {
        let p = ev.part_idx as usize;
        let slot = cur[p] as usize;
        cur[p] += 1;
        buckets[slot] = ev.bucket;
        qtys[slot] = ev.qty_milli;
    }
    Ok((offsets, buckets, qtys))
}

fn checked_decimal_to_milli(d: Decimal, ctx: &str) -> ErpResult<i64> {
    let scaled = d.checked_mul(Decimal::from(MILLI_SCALE)).ok_or_else(|| {
        ErpError::Validation(format!(
            "FastMrpEngine {ctx}: quantity {d} overflows Decimal when scaled to milli-units"
        ))
    })?;
    scaled.round().to_i64().ok_or_else(|| {
        ErpError::Validation(format!(
            "FastMrpEngine {ctx}: quantity {d} exceeds i64 milli-unit range"
        ))
    })
}

/// Executes the full multi-plant SAP PP MRP II engine in parallel across independent
/// `(PartId, PlantId)` partitions inside each Low-Level Code tier using `rayon`.
///
/// Designed for live production server runs — returns a full [`MrpOutput`] (with multi-plant
/// `md04_by_key`, pegging, SAP exceptions, discrete `FX` splitting, STO `SOBSL=40` propagation,
/// and iterative `OMDU` rescheduling) that is bit-for-bit deterministic and identical to [`crate::run_mrp`].
pub fn run_fast_multiplant_mrp(input: &MrpInput) -> ErpResult<MrpOutput> {
    let v2 = input.to_v2();
    run_fast_multiplant_mrp_v2(&v2)
}

/// Full [`MrpV2Input`] variant of [`run_fast_multiplant_mrp`] executing every independent
/// `(PartId, PlantId)` node within each LLC level concurrently via `rayon`.
pub fn run_fast_multiplant_mrp_v2(input: &MrpV2Input) -> ErpResult<MrpOutput> {
    let plan = compile_multiplant_plan(input)?;
    let mut pending_demands = plan.initial_demands.clone();
    let mut all_outcomes: Vec<NodePlanOutcome> = Vec::with_capacity(plan.bom.idx_to_node.len());

    for level in 0..=plan.bom.max_llc {
        let level_nodes = plan.bom.nodes_at_level(level);
        if level_nodes.is_empty() {
            continue;
        }

        // Partition incoming demands for each independent `(PartId, PlantId)` node at this LLC.
        let jobs: Vec<(u32, BTreeMap<PlanningSegment, Vec<DemandSlot>>)> = level_nodes
            .iter()
            .map(|&node_idx| {
                let (part_id, plant_id) = &plan.bom.idx_to_node[node_idx as usize];
                let incoming = take_node_demands(&mut pending_demands, part_id, plant_id);
                (node_idx, incoming)
            })
            .collect();

        // Execute all independent plant/SKU partitions at this LLC in parallel via `rayon`,
        // preserving exact deterministic indexed collection order!
        let level_results: Vec<ErpResult<NodePlanOutcome>> = jobs
            .into_par_iter()
            .map(|(node_idx, incoming)| plan_node_at_level(&plan, node_idx, level, incoming))
            .collect();

        for res in level_results {
            let outcome = res?;
            for (target_key, dem) in &outcome.outgoing_demands {
                pending_demands
                    .entry(target_key.clone())
                    .or_default()
                    .push(dem.clone());
            }
            all_outcomes.push(outcome);
        }
    }

    assemble_mrp_output(&plan, all_outcomes)
}
