//! Overlapping-operation send-ahead trigger and non-overtake tail-bound helpers for finite APS.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{ErpError, ErpResult};
use bomcad_ops::{WorkCenter, WorkCenterExtensions, WorkCenterId};
use chrono::{Duration, NaiveDate};
use rust_decimal::Decimal;

use crate::aps::DailyOpAllocation;

/// One allocated work slice with its intra-day start offset so send-ahead completion timestamps
/// can be pinpointed cleanly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SlicePoint {
    pub date: NaiveDate,
    pub start_in_day: Decimal,
    pub minutes: Decimal,
}

/// Upstream send-ahead contract passed from operation `k` to `k+1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OverlapHandoff {
    pub transfer_batch_qty: Decimal,
    pub last_batch_qty: Decimal,
    pub upstream_end_date: NaiveDate,
    pub upstream_end_elapsed: Decimal,
}

/// Output of loading one finite-capacity segment for an operation.
#[derive(Debug, Clone)]
pub(crate) struct SegmentLoadResult {
    pub first_date: Option<NaiveDate>,
    pub end_date: NaiveDate,
    pub end_elapsed: Decimal,
    pub outage_hit: Option<(WorkCenterId, NaiveDate)>,
}

/// Computes the size of the final transfer batch `(0, batch]` when splitting `job_qty` into
/// send-ahead batches of size `batch`, delegated to the verified kernel.
pub(crate) fn last_batch_qty(job_qty: Decimal, batch: Decimal) -> Decimal {
    if batch <= Decimal::ZERO || job_qty <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    let j = job_qty.normalize();
    let b = batch.normalize();
    let scale = j.scale().max(b.scale());
    let to_u128 = |d: Decimal| -> Option<u128> {
        let factor = 10u128.checked_pow(scale - d.scale())?;
        d.mantissa().unsigned_abs().checked_mul(factor)
    };
    if let (Some(ju), Some(bu)) = (to_u128(j), to_u128(b)) {
        let last = bomcad_erp_kernel::op_flow::last_batch_qty(ju, bu);
        if let Ok(m) = i128::try_from(last)
            && let Ok(dec) = Decimal::try_from_i128_with_scale(m, scale)
        {
            return dec.normalize();
        }
    }
    let rem = job_qty % batch;
    if rem.is_zero() { batch } else { rem }
}

fn split_active_minutes(active_min: Decimal, raw_tail_min: Decimal) -> (Decimal, Decimal) {
    let a = active_min.max(Decimal::ZERO).normalize();
    let t = raw_tail_min.max(Decimal::ZERO).normalize();
    let scale = a.scale().max(t.scale());
    let to_u128 = |d: Decimal| -> Option<u128> {
        let factor = 10u128.checked_pow(scale - d.scale())?;
        d.mantissa().unsigned_abs().checked_mul(factor)
    };
    if let (Some(au), Some(tu)) = (to_u128(a), to_u128(t)) {
        let split = bomcad_erp_kernel::op_flow::split_overlap_minutes(au, tu);
        if let (Ok(hm), Ok(tm)) = (
            i128::try_from(split.head_minutes()),
            i128::try_from(split.tail_minutes()),
        ) && let (Ok(hd), Ok(td)) = (
            Decimal::try_from_i128_with_scale(hm, scale),
            Decimal::try_from_i128_with_scale(tm, scale),
        ) {
            return (hd.normalize(), td.normalize());
        }
    }
    let tail = t.min(a);
    (a.saturating_sub(tail), tail)
}

/// Returns the later of two `(date, intra_day_elapsed_minutes)` schedule timestamps.
pub(crate) fn max_clock(
    a: (NaiveDate, Decimal),
    b: (NaiveDate, Decimal),
) -> (NaiveDate, Decimal) {
    if a >= b { a } else { b }
}

/// Finds the exact `(date, intra_day_elapsed_minutes)` where cumulative minutes across `slices`
/// reach `send_ahead_minutes`.
pub(crate) fn send_ahead_threshold_point(
    slices: &[SlicePoint],
    send_ahead_minutes: Decimal,
    fallback: (NaiveDate, Decimal),
) -> (NaiveDate, Decimal) {
    if slices.is_empty() {
        return fallback;
    }
    if send_ahead_minutes <= Decimal::ZERO {
        return (slices[0].date, slices[0].start_in_day);
    }
    let mut cum = Decimal::ZERO;
    for s in slices {
        let next = cum.saturating_add(s.minutes);
        if next >= send_ahead_minutes {
            let needed = (send_ahead_minutes - cum).max(Decimal::ZERO);
            return (s.date, s.start_in_day.saturating_add(needed));
        }
        cum = next;
    }
    let last = slices[slices.len() - 1];
    (last.date, last.start_in_day.saturating_add(last.minutes))
}

/// Appends or merges a daily allocation slice so split head/tail loads on the same date stay one row.
pub(crate) fn merge_daily_allocation(
    allocations: &mut Vec<DailyOpAllocation>,
    date: NaiveDate,
    minutes: Decimal,
) {
    if let Some(last) = allocations.last_mut()
        && last.date == date
    {
        last.minutes = last.minutes.saturating_add(minutes);
        return;
    }
    allocations.push(DailyOpAllocation { date, minutes });
}

fn checked_next_day(date: NaiveDate, context: &str) -> ErpResult<NaiveDate> {
    date.checked_add_signed(Duration::days(1)).ok_or_else(|| {
        ErpError::Validation(format!(
            "APS calendar date overflow advancing past {date} ({context})"
        ))
    })
}

/// Loads `minutes_to_load` into finite daily capacity buckets on `wc` starting at
/// `(start_date, start_elapsed)`, recording merged `DailyOpAllocation` entries and `SlicePoint`s.
#[allow(clippy::too_many_arguments)]
pub(crate) fn load_finite_minutes_segment<F>(
    wc: &WorkCenter,
    order_id: &str,
    minutes_to_load: Decimal,
    start_date: NaiveDate,
    start_elapsed: Decimal,
    max_physical_order_day_min: Decimal,
    effective_overrides: &BTreeMap<(WorkCenterId, NaiveDate), u32>,
    wc_extensions: &BTreeMap<String, WorkCenterExtensions>,
    finite_loaded: &mut BTreeMap<(WorkCenterId, NaiveDate), Decimal>,
    active_dates_by_wc: &mut BTreeMap<WorkCenterId, BTreeSet<NaiveDate>>,
    allocations: &mut Vec<DailyOpAllocation>,
    slices: &mut Vec<SlicePoint>,
    cap_fn: F,
) -> ErpResult<SegmentLoadResult>
where
    F: Fn(&WorkCenter, NaiveDate, &BTreeMap<(WorkCenterId, NaiveDate), u32>, &BTreeMap<String, WorkCenterExtensions>) -> u32,
{
    let mut f_date = start_date;
    let mut f_rem = minutes_to_load;
    let mut first_date: Option<NaiveDate> = None;
    let mut end_date = start_date;
    let mut end_elapsed = start_elapsed;
    let mut outage_hit: Option<(WorkCenterId, NaiveDate)> = None;
    let mut search_days = 0u32;

    while f_rem > Decimal::ZERO {
        search_days += 1;
        if search_days > 3650 {
            return Err(ErpError::Validation(format!(
                "work center '{}' has no available finite capacity within 10 years for order '{}'",
                wc.id, order_id
            )));
        }
        let day_cap_u32 = cap_fn(wc, f_date, effective_overrides, wc_extensions);
        if day_cap_u32 == 0 {
            if wc.calendar.is_working_day(f_date)
                && effective_overrides
                    .get(&(wc.id.clone(), f_date))
                    .copied()
                    == Some(0)
                && outage_hit.is_none()
            {
                outage_hit = Some((wc.id.clone(), f_date));
            }
            f_date = checked_next_day(
                f_date,
                &format!("finite load for order '{order_id}' on '{}'", wc.id),
            )?;
            continue;
        }

        let day_cap = Decimal::from(day_cap_u32);
        let already = finite_loaded
            .get(&(wc.id.clone(), f_date))
            .copied()
            .unwrap_or(Decimal::ZERO);
        let avail = (day_cap - already).max(Decimal::ZERO);
        let order_day_cap = day_cap.min(max_physical_order_day_min);
        let elapsed_today = if f_date == start_date {
            start_elapsed
        } else {
            Decimal::ZERO
        };
        let rem_order_shift = (order_day_cap - elapsed_today).max(Decimal::ZERO);
        let usable = avail.min(rem_order_shift);

        if usable > Decimal::ZERO {
            let take = f_rem.min(usable);
            let fin_slot = finite_loaded.entry((wc.id.clone(), f_date)).or_default();
            *fin_slot = fin_slot.checked_add(take).ok_or_else(|| {
                ErpError::Validation(format!(
                    "finite load numeric overflow on work center '{}' date {}",
                    wc.id, f_date
                ))
            })?;
            active_dates_by_wc
                .entry(wc.id.clone())
                .or_default()
                .insert(f_date);
            merge_daily_allocation(allocations, f_date, take);
            if first_date.is_none() {
                first_date = Some(f_date);
            }
            end_date = f_date;
            let start_in_day = if day_cap <= order_day_cap {
                elapsed_today.max(already)
            } else {
                elapsed_today
            };
            slices.push(SlicePoint {
                date: f_date,
                start_in_day,
                minutes: take,
            });
            end_elapsed = (start_in_day + take).min(order_day_cap);
            f_rem -= take;
        }
        if f_rem > Decimal::ZERO {
            f_date = checked_next_day(
                f_date,
                &format!("finite load for order '{order_id}' on '{}'", wc.id),
            )?;
        }
    }

    Ok(SegmentLoadResult {
        first_date,
        end_date,
        end_elapsed,
        outage_hit,
    })
}

/// Output of loading a complete operation across finite daily capacity buckets, including any
/// send-ahead non-overtake tail bound from the preceding operation.
#[derive(Debug, Clone)]
pub(crate) struct OperationLoadResult {
    pub op_start: NaiveDate,
    pub op_end: NaiveDate,
    pub op_end_elapsed: Decimal,
    pub allocations: Vec<DailyOpAllocation>,
    pub slices: Vec<SlicePoint>,
    pub outage_hit: Option<(WorkCenterId, NaiveDate)>,
}

/// Loads one operation's `active_min` into `finite_loaded`, splitting into head + tail segments
/// whenever `pending_overlap` is active so `end_{k+1} >= end_k + last_batch_qty * run_{k+1}`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn load_operation_finite<F, N>(
    wc: &WorkCenter,
    order_id: &str,
    active_min: Decimal,
    run_minutes_per_unit: Decimal,
    cur_finite_date: NaiveDate,
    cur_finite_elapsed: Decimal,
    max_physical_order_day_min: Decimal,
    pending_overlap: Option<OverlapHandoff>,
    effective_overrides: &BTreeMap<(WorkCenterId, NaiveDate), u32>,
    wc_extensions: &BTreeMap<String, WorkCenterExtensions>,
    finite_loaded: &mut BTreeMap<(WorkCenterId, NaiveDate), Decimal>,
    active_dates_by_wc: &mut BTreeMap<WorkCenterId, BTreeSet<NaiveDate>>,
    cap_fn: F,
    next_workday_fn: N,
) -> ErpResult<OperationLoadResult>
where
    F: Fn(
        &WorkCenter,
        NaiveDate,
        &BTreeMap<(WorkCenterId, NaiveDate), u32>,
        &BTreeMap<String, WorkCenterExtensions>,
    ) -> u32
        + Copy,
    N: Fn(&WorkCenter, NaiveDate, &BTreeMap<(WorkCenterId, NaiveDate), u32>) -> ErpResult<NaiveDate>,
{
    let mut allocations: Vec<DailyOpAllocation> = Vec::new();
    let mut slices: Vec<SlicePoint> = Vec::new();
    let mut outage_hit: Option<(WorkCenterId, NaiveDate)> = None;

    if active_min.is_zero() {
        let d = next_workday_fn(wc, cur_finite_date, effective_overrides)?;
        let base_elapsed = if d == cur_finite_date {
            cur_finite_elapsed
        } else {
            Decimal::ZERO
        };
        let (fin_d, fin_e) = if let Some(ov) = pending_overlap {
            max_clock((d, base_elapsed), (ov.upstream_end_date, ov.upstream_end_elapsed))
        } else {
            (d, base_elapsed)
        };
        return Ok(OperationLoadResult {
            op_start: d,
            op_end: fin_d,
            op_end_elapsed: fin_e,
            allocations,
            slices,
            outage_hit,
        });
    }

    if let Some(ov) = pending_overlap {
        let raw_tail = ov.last_batch_qty.saturating_mul(run_minutes_per_unit);
        let (head_min, tail_min) = split_active_minutes(active_min, raw_tail);
        let mut op_start: Option<NaiveDate> = None;

        let (after_head_d, after_head_e) = if head_min > Decimal::ZERO {
            let head = load_finite_minutes_segment(
                wc,
                order_id,
                head_min,
                cur_finite_date,
                cur_finite_elapsed,
                max_physical_order_day_min,
                effective_overrides,
                wc_extensions,
                finite_loaded,
                active_dates_by_wc,
                &mut allocations,
                &mut slices,
                cap_fn,
            )?;
            outage_hit = head.outage_hit;
            op_start = head.first_date;
            (head.end_date, head.end_elapsed)
        } else {
            (cur_finite_date, cur_finite_elapsed)
        };

        let (op_end, op_end_elapsed) = if tail_min > Decimal::ZERO {
            let (tail_d, tail_e) = max_clock(
                (after_head_d, after_head_e),
                (ov.upstream_end_date, ov.upstream_end_elapsed),
            );
            let tail = load_finite_minutes_segment(
                wc,
                order_id,
                tail_min,
                tail_d,
                tail_e,
                max_physical_order_day_min,
                effective_overrides,
                wc_extensions,
                finite_loaded,
                active_dates_by_wc,
                &mut allocations,
                &mut slices,
                cap_fn,
            )?;
            if outage_hit.is_none() {
                outage_hit = tail.outage_hit;
            }
            if op_start.is_none() {
                op_start = tail.first_date;
            }
            (tail.end_date, tail.end_elapsed)
        } else {
            max_clock(
                (after_head_d, after_head_e),
                (ov.upstream_end_date, ov.upstream_end_elapsed),
            )
        };

        return Ok(OperationLoadResult {
            op_start: op_start.unwrap_or(cur_finite_date),
            op_end,
            op_end_elapsed,
            allocations,
            slices,
            outage_hit,
        });
    }

    let seg = load_finite_minutes_segment(
        wc,
        order_id,
        active_min,
        cur_finite_date,
        cur_finite_elapsed,
        max_physical_order_day_min,
        effective_overrides,
        wc_extensions,
        finite_loaded,
        active_dates_by_wc,
        &mut allocations,
        &mut slices,
        cap_fn,
    )?;
    Ok(OperationLoadResult {
        op_start: seg.first_date.unwrap_or(cur_finite_date),
        op_end: seg.end_date,
        op_end_elapsed: seg.end_elapsed,
        allocations,
        slices,
        outage_hit: seg.outage_hit,
    })
}
