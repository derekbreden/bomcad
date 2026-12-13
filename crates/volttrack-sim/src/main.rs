use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use bomcad_volttrack_sim::{
    SimulationConfig, VoltTrackV2SeedConfig, run_simulation, seed_volttrack_v2_tenant,
};
use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "volttrack-sim",
    version,
    about = "VoltTrack Motion Systems 3-Plant (US/DE/MX S/4+B1) 12-Month Fiscal-Year Digital Twin Simulator"
)]
struct Cli {
    /// Output workspace directory to create/populate
    #[arg(long, value_name = "DIR")]
    out: PathBuf,

    /// Fiscal year to simulate (defaults to 2026)
    #[arg(long, default_value_t = 2026)]
    fiscal_year: i32,

    /// Print full machine-readable JSON report to stdout
    #[arg(long)]
    json: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let cfg = SimulationConfig {
        out_dir: cli.out,
        fiscal_year: cli.fiscal_year,
    };

    let report = run_simulation(&cfg)?;

    let v2_root = report.out_dir.join(".bomcad").join("v2");
    let existing_v2_tenant = v2_root.join("tenants").join("volttrack");
    if let Ok(meta) = fs::symlink_metadata(&existing_v2_tenant)
        && !meta.file_type().is_symlink()
        && meta.is_dir()
    {
        fs::remove_dir_all(&existing_v2_tenant).with_context(|| {
            format!(
                "cleaning previous VoltTrack v2 tenant vault at {}",
                existing_v2_tenant.display()
            )
        })?;
    }
    let v2_summary = seed_volttrack_v2_tenant(&VoltTrackV2SeedConfig::new(v2_root))
        .context("seeding VoltTrack v2 tenant vault under .bomcad/v2")?;

    if cli.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    println!("==================================================================");
    println!(
        "  {} — FY{} Digital Twin Generated",
        report.workspace_name, report.fiscal_year
    );
    println!("==================================================================");
    println!("Workspace: {}", report.out_dir.display());
    println!(
        "Events persisted: {} | Months closed: {}/12 | Meshes: {}",
        report.summary.total_events,
        report.summary.months_closed,
        report.mesh_files.len()
    );
    println!();
    println!("Per-Entity Financial & Inventory Reconciliation:");
    for e in &report.entity_summaries {
        println!(
            "  {} ({}): TB DR={} CR={} [{}] | BS Assets={} L+E={} [{}] | Stock Sub={} GL={} [{}] | CF={} | NI={}",
            e.company,
            e.functional_currency,
            e.trial_balance_debits,
            e.trial_balance_credits,
            if e.trial_balance_balanced { "OK" } else { "FAIL" },
            e.total_assets,
            e.total_liabilities + e.total_equity,
            if e.balance_sheet_balanced { "OK" } else { "FAIL" },
            e.stock_subledger_value,
            e.stock_gl_value,
            if e.stock_reconciled { "0.00" } else { "DIFF" },
            if e.cash_flow_reconciles_to_gl { "OK" } else { "FAIL" },
            e.net_income,
        );
    }
    println!();
    println!(
        "Group Consolidation ({}): Assets={} L+E={} Diff={} [{}] | Eliminations={} (Rev={} AR/AP={})",
        report.summary.consolidation_currency,
        report.consolidation_report.balance_sheet.total_assets,
        report.consolidation_report.balance_sheet.total_liabilities
            + report.consolidation_report.balance_sheet.total_equity,
        report.consolidation_report.balance_sheet.balance_difference,
        if report.summary.consolidation_balanced { "BALANCED" } else { "FAIL" },
        report.summary.intercompany_eliminations_count,
        report.consolidation_report.income_statement.intercompany_revenue_eliminated,
        report.consolidation_report.balance_sheet.intercompany_arap_eliminated,
    );
    println!(
        "Compliance Validators: {}/{} PASSED (7 Countries: US, DE, MX+Pagos20+Cancel, FR Factur-X+FEC, IT FatturaPA, BR NF-e, IN GST)",
        report.summary.compliance_passed, report.summary.compliance_total
    );
    println!(
        "Phase 2 Artifacts: {} PDFs (incl. PDF/A-3b Hybrid) | {} Wire EDI/IDocs | {} WMS bins | {} 3D MES stations | {} PM assets ({} due orders)",
        report.pdf_docs.len(),
        report.wire_files.len(),
        report.wms_bins_count,
        report.mes_stations_count,
        report.pm_equipment_count,
        report.pm_due_orders_count,
    );
    println!(
        "SAP S/4 + B1 Shadow Audit: {} anomalies across {} categories | {} cross-plant rescue plan(s)",
        report.summary.sap_anomalies_detected,
        report.sap_anomalies_by_category.len(),
        report.sap_rescue_plans_count
    );
    println!(
        "CPQ 3D Geometry: {} verified quotes | {} geometry clashes blocked by bomcad-fit",
        report.summary.cpq_verified_quotes, report.summary.cpq_blocked_clashes
    );
    println!(
        "ETO Port-Crane EVM: BAC={} EV={} AC={} CPI={} SPI={} EAC={}",
        report.eto_evm.planned_budget,
        report.eto_evm.earned_value,
        report.eto_evm.actual_cost,
        report.eto_evm.cpi.map_or_else(|| "N/A".to_string(), |v| v.to_string()),
        report.eto_evm.spi.map_or_else(|| "N/A".to_string(), |v| v.to_string()),
        report.eto_evm.eac,
    );
    println!(
        "Field 3D Digital Twin ({}): pick '{}' -> {} -> {} ({} ECO hops, kits={:?}, quote={})",
        report.field_pick.asset_serial_no,
        report.field_pick.picked_solid,
        report.field_pick.original_part_id,
        report.field_pick.resolved_part_id,
        report.field_pick.supersession_hops,
        report.field_pick.adapter_kits,
        report.field_pick.quote_total,
    );
    println!(
        "Controls: Overbilled 3-Way Match Blocked={} | Quality={}/{} | MRP Planned Orders={}",
        report.overbilled_invoice_blocked,
        report.quality_ncr_id,
        report.quality_capa_id,
        report.mrp_planned_orders_count,
    );
    println!(
        "V2 Tenant Vault: slug='{}' | profile={} | companies={:?} | events={} | ready for `bomcad serve --workspace {}`",
        v2_summary.tenant_slug,
        v2_summary.business_profile,
        v2_summary.health_stats.companies,
        v2_summary.health_stats.event_count,
        report.out_dir.display(),
    );

    Ok(())
}
