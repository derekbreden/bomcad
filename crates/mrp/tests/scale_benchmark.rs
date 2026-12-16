use std::time::Instant;

use bomcad_mrp::{
    FastBomEdge, FastBucketEvent, FastLotSizing, FastMrpEngine, FastPart, MILLI_SCALE,
};

/// Fast deterministic SplitMix64 PRNG (zero external dependency, 100% reproducible).
struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + (self.next_u64() as usize) % (hi - lo)
    }
}

/// Generates a realistic multi-level manufacturing DAG with `num_parts` SKUs and
/// exact `num_edges` BOM lines across 6 LLC tiers:
///   Tier 0 (2%): Finished products (Make, LotForLot)
///   Tier 1 (8%): Major subassemblies (Make, PeriodOfSupply(5))
///   Tier 2 (15%): Functional modules (Make, LotForLot)
///   Tier 3 (25%): Fabricated / machined / 3D-printed parts (Make, FixedOrderQty)
///   Tier 4 (25%): Purchased electromechanical subcomponents (Buy, PackMultiple)
///   Tier 5 (25%): Raw materials & shared fasteners (Buy, PackMultiple)
fn generate_industrial_dataset(
    num_parts: usize,
    num_edges: usize,
    horizon_buckets: usize,
    seed: u64,
) -> (Vec<FastPart>, Vec<FastBomEdge>, Vec<FastBucketEvent>, Vec<FastBucketEvent>) {
    let mut rng = SplitMix64(seed);

    let t0_end = (num_parts * 2) / 100;
    let t1_end = (num_parts * 10) / 100;
    let t2_end = (num_parts * 25) / 100;
    let t3_end = (num_parts * 50) / 100;
    let t4_end = (num_parts * 75) / 100;
    let t5_end = num_parts;

    let mut parts = Vec::with_capacity(num_parts);
    for idx in 0..num_parts {
        let (is_make, lead, lot, cost_cents, init_stock, safety) = if idx < t0_end {
            (true, 3u16, FastLotSizing::LotForLot, 120_000, 2, 0)
        } else if idx < t1_end {
            (true, 4, FastLotSizing::PeriodOfSupply(5), 35_000, 4, 2)
        } else if idx < t2_end {
            (true, 3, FastLotSizing::LotForLot, 12_000, 10, 4)
        } else if idx < t3_end {
            (true, 5, FastLotSizing::FixedOrderQty(10 * MILLI_SCALE), 4_500, 20, 5)
        } else if idx < t4_end {
            (false, 7, FastLotSizing::PackMultiple(25 * MILLI_SCALE), 850, 50, 15)
        } else {
            (false, 10, FastLotSizing::PackMultiple(100 * MILLI_SCALE), 120, 200, 50)
        };
        parts.push(FastPart::new(
            init_stock, safety, lead, lot, cost_cents, is_make,
        ));
    }

    // Build exact `num_edges` strictly acyclic edges (always pointing from lower tier to strictly higher tier).
    // Parent pool = Tiers 0..=3 (all Make parts: 0..t3_end).
    let tiers: [(usize, usize, usize, usize); 4] = [
        (0, t0_end, t1_end, t2_end),      // Tier 0 -> Tier 1..2 (plus shared hardware)
        (t0_end, t1_end, t1_end, t3_end), // Tier 1 -> Tier 2..3
        (t1_end, t2_end, t2_end, t4_end), // Tier 2 -> Tier 3..4
        (t2_end, t3_end, t3_end, t5_end), // Tier 3 -> Tier 4..5
    ];

    let mut edges = Vec::with_capacity(num_edges);
    let make_count = t3_end;
    let base_per_parent = num_edges / make_count;
    let mut remainder = num_edges % make_count;

    // Guarantee tier connectivity (0->1->2->3->4/5) so every LLC depth is exercised realistically.
    for &(p_lo, p_hi, _, _) in &tiers {
        let next_lo = p_hi;
        let next_hi = if p_hi == t0_end {
            t1_end
        } else if p_hi == t1_end {
            t2_end
        } else if p_hi == t2_end {
            t3_end
        } else {
            t5_end
        };

        for p in p_lo..p_hi {
            let mut deg = base_per_parent;
            if remainder > 0 {
                deg += 1;
                remainder -= 1;
            }
            for k in 0..deg {
                // First half of edges go to immediate next tier; rest can link to deeper tiers/fasteners
                let child = if k * 2 < deg {
                    rng.range(next_lo, next_hi)
                } else {
                    rng.range(next_lo, t5_end)
                };
                let qty_units = ((rng.next_u64() % 4) + 1) as i64;
                let scrap_bps = if (rng.next_u64() % 10) == 0 { 200 } else { 0 };
                edges.push(FastBomEdge {
                    parent: p as u32,
                    child: child as u32,
                    fixed_qty: false,
                    qty_per_milli: qty_units * MILLI_SCALE,
                    scrap_bps,
                });
            }
        }
    }
    assert_eq!(edges.len(), num_edges);

    // Generate independent demands across Tier 0 finished products + spare parts in Tiers 1-2.
    let num_demands = num_parts / 10;
    let mut demands = Vec::with_capacity(num_demands);
    for i in 0..num_demands {
        let part_idx = if i % 5 != 0 {
            rng.range(0, t0_end)
        } else {
            rng.range(t0_end, t2_end)
        };
        let bucket = rng.range(10, horizon_buckets) as u16;
        let qty = ((rng.next_u64() % 15) + 5) as i64 * MILLI_SCALE;
        demands.push(FastBucketEvent {
            part_idx: part_idx as u32,
            bucket,
            qty_milli: qty,
        });
    }

    // Generate open scheduled receipts across Tiers 1..5.
    let num_receipts = num_parts / 20;
    let mut receipts = Vec::with_capacity(num_receipts);
    for _ in 0..num_receipts {
        let part_idx = rng.range(t0_end, t5_end);
        let bucket = rng.range(2, horizon_buckets / 2) as u16;
        let qty = ((rng.next_u64() % 40) + 10) as i64 * MILLI_SCALE;
        receipts.push(FastBucketEvent {
            part_idx: part_idx as u32,
            bucket,
            qty_milli: qty,
        });
    }

    (parts, edges, demands, receipts)
}

#[test]
fn scale_10k_sku_100k_bom_lines_explosion() {
    let num_parts = 10_000;
    let num_edges = 100_000;
    let horizon = 60;

    let (parts, edges, demands, receipts) =
        generate_industrial_dataset(num_parts, num_edges, horizon, 0xB011_CAD1);

    let t_build = Instant::now();
    let engine = FastMrpEngine::build(parts, &edges, &demands, &receipts, horizon).unwrap();
    let build_ms = t_build.elapsed().as_secs_f64() * 1000.0;

    let t_run = Instant::now();
    let res = engine.run();
    let run_ms = t_run.elapsed().as_secs_f64() * 1000.0;

    println!(
        "[10k SKU / 100k BOM] build={build_ms:.2}ms run={run_ms:.2}ms total={:.2}ms | max_llc={} planned_orders={} spend=${:.2} shortages={}",
        build_ms + run_ms,
        res.max_llc,
        res.planned_orders.len(),
        res.total_spend_cents as f64 / 100.0,
        res.shortage_count
    );

    assert_eq!(res.num_parts, num_parts);
    assert_eq!(res.num_bom_edges, num_edges);
    assert!(res.max_llc >= 4, "expected deep multi-level BOM, got {}", res.max_llc);
    assert!(res.planned_orders.len() > num_parts / 2);
    assert!(res.total_planned_qty_milli > 0);
    assert!(res.total_spend_cents > 0);
}

#[test]
fn scale_100k_sku_1m_bom_lines_under_1s_release() {
    let num_parts = 100_000;
    let num_edges = 1_000_000;
    let horizon = 60;

    let (parts, edges, demands, receipts) =
        generate_industrial_dataset(num_parts, num_edges, horizon, 0xB011_CAD2);

    let t_build = Instant::now();
    let engine = FastMrpEngine::build(parts, &edges, &demands, &receipts, horizon).unwrap();
    let build_ms = t_build.elapsed().as_secs_f64() * 1000.0;

    let t_run = Instant::now();
    let res = engine.run();
    let run_ms = t_run.elapsed().as_secs_f64() * 1000.0;
    let total_ms = build_ms + run_ms;

    println!(
        "[100k SKU / 1M BOM] build={build_ms:.2}ms run={run_ms:.2}ms total={total_ms:.2}ms | max_llc={} planned_orders={} spend=${:.2} shortages={} ss_breaches={}",
        res.max_llc,
        res.planned_orders.len(),
        res.total_spend_cents as f64 / 100.0,
        res.shortage_count,
        res.safety_stock_breach_count
    );

    assert_eq!(res.num_parts, num_parts);
    assert_eq!(res.num_bom_edges, num_edges);
    assert!(res.max_llc >= 4, "expected deep multi-level BOM, got {}", res.max_llc);
    assert!(res.planned_orders.len() > num_parts / 2);
    assert!(res.total_planned_qty_milli > 0);
    assert!(res.total_spend_cents > 0);

    #[cfg(not(debug_assertions))]
    {
        assert!(
            run_ms < 1000.0,
            "100k-SKU / 1M-BOM explosion took {run_ms:.2}ms in --release (budget < 1000ms)"
        );
        assert!(
            total_ms < 1000.0,
            "100k-SKU / 1M-BOM build+explosion took {total_ms:.2}ms in --release (budget < 1000ms)"
        );
    }
}
