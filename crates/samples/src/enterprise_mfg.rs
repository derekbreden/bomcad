use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use bomcad_books::{
    ActionSignOff, OpeningBalanceLine, OpeningBalanceRequest, record_opening_balances,
};
use bomcad_configurator::{
    Characteristic, CharacteristicDef, ConstraintRule, DynamicProductFamily, Predicate, PricingRule,
    PricingSchedule, QuantityExpr, SuperBomItem, SuperRoutingOp,
};
use bomcad_erp_core::{
    AccountCode, Actor, BusinessCalendar, CompanyCode, Currency, CustomerId, ErpError,
    EventEnvelope, EventStore, LotId, Money, PartId, PlantId, Qty, Revision, StorageLocation, Unit,
    VendorId,
};
use bomcad_ledger::{LedgerService, MovementRequest};
use bomcad_master::{
    BomLineRecord, BomRecord, CustomerContactRecord, CustomerRecord, Form1099Type, ItemKind,
    ItemRecord, MasterStore, MrpLotSizing, MrpType, PlannedOrderKind, PlannedOrderRecord,
    PlannedOrderStatus, PlanningStrategy, PlantMrpSettings, PlantRecord, PoLineRecord,
    PostalAddress, PurchaseOrderRecord, PurchaseOrderStatus, QuoteEstimateRecord, QuoteLineRecord,
    QuoteMode, QuoteStatus, RoutingOpRecord, RoutingRecord, SalesOrderLineRecord, SalesOrderRecord,
    SalesOrderStatus, SpecialProcurement, VendorRecord, WorkCenterRecord, WorkOrderComponentRecord,
    WorkOrderRecord, WorkOrderStatus,
};
use bomcad_ops::{
    ComponentReservation, CreateWorkOrderInput, OpsEngine, Routing, RoutingId, RoutingOperation,
    WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId,
};
use bomcad_platform_db::{DrawingBalloonRow, FilePdmFieldsUpdate, TenantDb};
use bomcad_procure::{PoLine, PurchaseOrder};
use bomcad_sales::{
    CustomerTier, DiscountRule, PriceList, PriceListEntry, SalesMasterCatalog, SalesOrder,
    SalesOrderLine, VolumeTier,
};
use chrono::{Datelike, Duration as ChronoDuration, NaiveDate, Utc};
use rusqlite::params;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::helpers::{
    SeededTenantFile, build_ledger_policy_for_items, build_procedural_mesh_bytes, dec,
    open_books_workspace, persist_sample_mesh_file, recent_ytd_date,
};
use crate::{SAMPLE_SEEDER_WRITER, SampleResult};

fn pdf_escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            _ => out.push(' '),
        }
    }
    out
}

fn append_pdf_text(stream: &mut String, font: &str, size: f64, x: f64, y: f64, text: &str) {
    let escaped = pdf_escape_text(text);
    let _ = writeln!(
        stream,
        "BT /{font} {size:.1} Tf {x:.1} {y:.1} Td ({escaped}) Tj ET"
    );
}

fn append_pdf_circle(stream: &mut String, cx: f64, cy: f64, r: f64) {
    let k = r * 0.552_284_75;
    let _ = writeln!(stream, "{:.2} {:.2} m", cx + r, cy);
    let _ = writeln!(
        stream,
        "{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c",
        cx + r,
        cy + k,
        cx + k,
        cy + r,
        cx,
        cy + r
    );
    let _ = writeln!(
        stream,
        "{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c",
        cx - k,
        cy + r,
        cx - r,
        cy + k,
        cx - r,
        cy
    );
    let _ = writeln!(
        stream,
        "{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c",
        cx - r,
        cy - k,
        cx - k,
        cy - r,
        cx,
        cy - r
    );
    let _ = writeln!(
        stream,
        "{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c S",
        cx + k,
        cy - r,
        cx + r,
        cy - k,
        cx + r,
        cy
    );
}

pub fn build_valve_assy_drawing_pdf_bytes() -> Vec<u8> {
    let mut stream = String::with_capacity(4096);

    // Sheet frame (US Letter landscape: 792 x 612 pt).
    stream.push_str("q\n0.10 0.14 0.20 RG\n0.10 0.14 0.20 rg\n1.4 w\n");
    stream.push_str("24 24 744 564 re S\n0.8 w\n32 32 728 548 re S\n");

    // Zone ticks along borders.
    for x in [214.0, 396.0, 578.0] {
        let _ = writeln!(stream, "{x:.1} 24 m {x:.1} 32 l S");
        let _ = writeln!(stream, "{x:.1} 580 m {x:.1} 588 l S");
    }
    for y in [169.0, 306.0, 443.0] {
        let _ = writeln!(stream, "24 {y:.1} m 32 {y:.1} l S");
        let _ = writeln!(stream, "760 {y:.1} m 768 {y:.1} l S");
    }
    append_pdf_text(&mut stream, "F1", 8.0, 120.0, 581.5, "1");
    append_pdf_text(&mut stream, "F1", 8.0, 302.0, 581.5, "2");
    append_pdf_text(&mut stream, "F1", 8.0, 484.0, 581.5, "3");
    append_pdf_text(&mut stream, "F1", 8.0, 666.0, 581.5, "4");

    // Front orthographic schematic of MHC-VALVE-ASSY.
    append_pdf_text(&mut stream, "F2", 10.0, 140.0, 535.0, "FRONT VIEW - NOT TO SCALE");
    stream.push_str("1.5 w\n");
    // Subplate base flange.
    stream.push_str("145 240 270 28 re S\n");
    // Main ductile iron valve body housing (130.00 mm scaled).
    stream.push_str("180 268 200 132 re S\n");
    // Left and right 24VDC proportional solenoid coils.
    stream.push_str("100 296 80 76 re S\n");
    stream.push_str("380 296 80 76 re S\n");
    // Top spool cap.
    stream.push_str("248 400 64 34 re S\n");

    // Internal spool bore hidden lines and centerline.
    stream.push_str("0.7 w\n[5 3] 0 d\n");
    stream.push_str("180 314 m 380 314 l S\n");
    stream.push_str("180 354 m 380 354 l S\n");
    stream.push_str("0.20 0.42 0.72 RG\n[10 3 2 3] 0 d\n");
    stream.push_str("85 334 m 475 334 l S\n");
    stream.push_str("280 225 m 280 452 l S\n");
    stream.push_str("[] 0 d\n0.10 0.14 0.20 RG\n");

    // Dimension #1: 130.00 +/-0.05 mm overall body length.
    stream.push_str("0.8 w\n");
    stream.push_str("180 404 m 180 474 l S\n");
    stream.push_str("380 404 m 380 474 l S\n");
    stream.push_str("180 464 m 380 464 l S\n");
    append_pdf_text(&mut stream, "F2", 9.5, 224.0, 470.0, "130.00 +/-0.05 mm");

    // Side cross-section view.
    append_pdf_text(&mut stream, "F2", 10.0, 540.0, 535.0, "SECTION A-A - SPOOL BORE");
    stream.push_str("1.4 w\n");
    stream.push_str("540 268 150 132 re S\n");
    stream.push_str("524 240 182 28 re S\n");
    append_pdf_circle(&mut stream, 615.0, 334.0, 36.0);
    stream.push_str("0.8 w\n");
    append_pdf_circle(&mut stream, 560.0, 290.0, 7.0);
    append_pdf_circle(&mut stream, 670.0, 290.0, 7.0);
    append_pdf_circle(&mut stream, 560.0, 378.0, 7.0);
    append_pdf_circle(&mut stream, 670.0, 378.0, 7.0);

    // Dimension #2: Spool bore diameter callout leader.
    stream.push_str("640 359 m 668 418 l 744 418 l S\n");
    append_pdf_text(&mut stream, "F2", 9.0, 558.0, 424.0, "DIA 36.00 +/-0.02 mm CTQ");

    // Dimension #3: Surface finish callout on spool land.
    stream.push_str("330 354 m 432 410 l 510 410 l S\n");
    append_pdf_text(&mut stream, "F2", 9.0, 432.0, 416.0, "Ra 0.8 um FINISH");

    // Inspection balloon markers (1, 2, 3) aligned with seeded DrawingBalloonRow coordinates.
    stream.push_str("0.78 0.14 0.16 RG\n0.78 0.14 0.16 rg\n1.1 w\n");
    append_pdf_circle(&mut stream, 344.0, 480.0, 10.0);
    append_pdf_text(&mut stream, "F2", 9.0, 341.5, 477.0, "1");
    append_pdf_circle(&mut stream, 704.0, 434.0, 10.0);
    append_pdf_text(&mut stream, "F2", 9.0, 701.5, 431.0, "2");
    append_pdf_circle(&mut stream, 526.0, 419.0, 10.0);
    append_pdf_text(&mut stream, "F2", 9.0, 523.5, 416.0, "3");

    // Engineering notes block (lower-left).
    stream.push_str("0.10 0.14 0.20 RG\n0.10 0.14 0.20 rg\n0.8 w\n");
    stream.push_str("44 44 392 128 re S\n");
    append_pdf_text(&mut stream, "F2", 8.5, 54.0, 156.0, "NOTES (UNLESS OTHERWISE SPECIFIED):");
    append_pdf_text(&mut stream, "F1", 8.0, 54.0, 139.0, "1. INTERPRET DIMENSIONS AND TOLERANCES PER ASME Y14.5-2018.");
    append_pdf_text(&mut stream, "F1", 8.0, 54.0, 124.0, "2. MATERIAL: ASTM A536 65-45-12 DUCTILE IRON HOUSING; 52100 SPOOL.");
    append_pdf_text(&mut stream, "F1", 8.0, 54.0, 109.0, "3. HYDROSTATIC PROOF TEST: 350 BAR FOR 60 SEC, ZERO EXTERNAL LEAKAGE.");
    append_pdf_text(&mut stream, "F1", 8.0, 54.0, 94.0, "4. BREAK ALL SHARP EDGES 0.30 MM MAX. CLEAN TO ISO 4406 16/14/11.");
    append_pdf_text(&mut stream, "F1", 8.0, 54.0, 79.0, "5. BALLOONS 1-3 ARE MANDATORY FINAL INSPECTION CHARACTERISTICS.");
    append_pdf_text(&mut stream, "F1", 8.0, 54.0, 58.0, "LINKED 3D MODEL: mhc-valve-assy.mesh (REV A, RELEASED)");

    // Standard engineering title block (lower-right).
    stream.push_str("1.2 w\n452 32 308 140 re S\n0.8 w\n");
    stream.push_str("452 144 m 760 144 l S\n");
    stream.push_str("452 106 m 760 106 l S\n");
    stream.push_str("452 68 m 760 68 l S\n");
    stream.push_str("612 32 m 612 106 l S\n");
    stream.push_str("690 32 m 690 106 l S\n");

    append_pdf_text(&mut stream, "F2", 9.5, 460.0, 154.0, "MIDWEST HYDRAULIC CONTROLS CORP.");
    append_pdf_text(&mut stream, "F1", 7.0, 460.0, 134.0, "DESCRIPTION");
    append_pdf_text(&mut stream, "F2", 9.5, 460.0, 118.0, "PROPORTIONAL 4-WAY HYDRAULIC CONTROL VALVE");
    append_pdf_text(&mut stream, "F1", 7.0, 460.0, 96.0, "PART NUMBER");
    append_pdf_text(&mut stream, "F2", 10.5, 460.0, 80.0, "MHC-VALVE-ASSY");
    append_pdf_text(&mut stream, "F1", 7.0, 620.0, 96.0, "REVISION");
    append_pdf_text(&mut stream, "F2", 11.0, 620.0, 80.0, "A");
    append_pdf_text(&mut stream, "F1", 7.0, 698.0, 96.0, "STATUS");
    append_pdf_text(&mut stream, "F2", 9.0, 698.0, 80.0, "RELEASED");
    append_pdf_text(&mut stream, "F1", 7.0, 460.0, 58.0, "DRAWING NUMBER");
    append_pdf_text(&mut stream, "F2", 9.5, 460.0, 42.0, "DWG-MHC-VALVE-ASSY");
    append_pdf_text(&mut stream, "F1", 7.0, 620.0, 58.0, "UNITS");
    append_pdf_text(&mut stream, "F2", 9.0, 620.0, 42.0, "MM");
    append_pdf_text(&mut stream, "F1", 7.0, 698.0, 58.0, "SHEET");
    append_pdf_text(&mut stream, "F2", 9.0, 698.0, 42.0, "1 OF 1");
    stream.push_str("Q\n");

    let stream_bytes = stream.as_bytes();
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 792 612] /Resources << /Font << /F1 4 0 R /F2 5 0 R >> >> /Contents 6 0 R >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".to_vec(),
        {
            let mut obj = format!("<< /Length {} >>\nstream\n", stream_bytes.len()).into_bytes();
            obj.extend_from_slice(stream_bytes);
            obj.extend_from_slice(b"\nendstream");
            obj
        },
    ];

    let mut pdf: Vec<u8> = Vec::with_capacity(stream_bytes.len() + 1024);
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<usize> = Vec::with_capacity(objects.len());
    for (idx, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", idx + 1).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            objects.len() + 1,
            xref_offset
        )
        .as_bytes(),
    );
    pdf
}

#[allow(clippy::too_many_arguments)]
fn persist_sample_drawing_pdf(
    tenant_dir: &Path,
    tenant_slug: &str,
    db: &TenantDb,
    company: &CompanyCode,
    actor_id: &str,
    filename: &str,
    bytes: &[u8],
    linked_kind: &str,
    linked_id: &str,
    doc_number: &str,
    revision: &str,
    pdm_state: &str,
) -> SampleResult<SeededTenantFile> {
    let sha256 = format!("{:x}", Sha256::digest(bytes));
    let files_dir = tenant_dir.join("files");
    fs::create_dir_all(&files_dir)
        .map_err(|e| ErpError::Storage(format!("creating tenant files directory: {e}")))?;
    let blob_path = files_dir.join(&sha256);
    if !blob_path.exists() {
        fs::write(&blob_path, bytes)
            .map_err(|e| ErpError::Storage(format!("writing sample drawing PDF blob: {e}")))?;
    }
    let storage_rel_path = format!("files/{sha256}");
    let seq = db.next_sequence(&format!("FILE-{}", company.as_str()))?;
    let file_id = format!("FILE-{seq:06}");
    let size_bytes = bytes.len() as i64;
    let now = Utc::now().to_rfc3339();

    db.with_writer_tx(|tx| {
        tx.execute(
            "INSERT INTO tenant_files (file_id, company, filename, mime_type, sha256, size_bytes,
                storage_rel_path, linked_entity_kind, linked_entity_id, uploaded_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                file_id,
                company.as_str(),
                filename,
                "application/pdf",
                sha256,
                size_bytes,
                storage_rel_path,
                linked_kind,
                linked_id,
                actor_id,
                now,
            ],
        )?;
        Ok(())
    })?;

    db.update_file_pdm_fields(
        &file_id,
        &FilePdmFieldsUpdate {
            doc_number: Some(Some(doc_number.to_string())),
            revision: Some(Some(revision.to_string())),
            pdm_state: Some(pdm_state.to_string()),
            ..FilePdmFieldsUpdate::default()
        },
    )?;

    Ok(SeededTenantFile {
        url: format!("/api/tenants/{tenant_slug}/files/{file_id}"),
        model_url: format!("/api/tenants/{tenant_slug}/files/{file_id}"),
        file_id,
        filename: filename.to_string(),
        sha256,
        size_bytes,
        linked_entity_kind: Some(linked_kind.to_string()),
        linked_entity_id: Some(linked_id.to_string()),
    })
}

pub fn seed_valve_drawing_balloons(
    db: &TenantDb,
    company: &CompanyCode,
    drawing_file_id: &str,
) -> SampleResult<()> {
    let now = Utc::now().to_rfc3339();
    let balloons = [
        DrawingBalloonRow {
            id: format!("BLN-{drawing_file_id}-01"),
            file_id: drawing_file_id.to_string(),
            company: company.clone(),
            plan_id: None,
            characteristic_id: Some("CH-VALVE-LEN".to_string()),
            balloon_no: 1,
            page: 1,
            x_pct: 43.4,
            y_pct: 21.6,
            label: "130.00 ±0.05 mm Valve Body Length".to_string(),
            created_at: now.clone(),
        },
        DrawingBalloonRow {
            id: format!("BLN-{drawing_file_id}-02"),
            file_id: drawing_file_id.to_string(),
            company: company.clone(),
            plan_id: None,
            characteristic_id: Some("CH-SPOOL-BORE".to_string()),
            balloon_no: 2,
            page: 1,
            x_pct: 88.9,
            y_pct: 29.1,
            label: "Ø36.00 ±0.02 mm Spool Bore CTQ".to_string(),
            created_at: now.clone(),
        },
        DrawingBalloonRow {
            id: format!("BLN-{drawing_file_id}-03"),
            file_id: drawing_file_id.to_string(),
            company: company.clone(),
            plan_id: None,
            characteristic_id: Some("CH-SPOOL-RA".to_string()),
            balloon_no: 3,
            page: 1,
            x_pct: 66.4,
            y_pct: 31.5,
            label: "Ra 0.8 µm Spool Land Surface Finish".to_string(),
            created_at: now,
        },
    ];
    for balloon in &balloons {
        db.upsert_drawing_balloon(balloon)?;
    }
    Ok(())
}

fn seeded_po_actor(actor: &Actor) -> Actor {
    let name_norm = actor.display_name.trim().to_ascii_lowercase();
    let id_norm = actor.id.trim().to_ascii_lowercase();
    let is_generic_name = name_norm.is_empty()
        || matches!(
            name_norm.as_str(),
            "workspace owner"
                | "workspace-owner"
                | "workspace_owner"
                | "local owner"
                | "local-owner"
                | "local_owner"
                | "system"
        );
    if is_generic_name {
        let mut cloned = actor.clone();
        cloned.id = "Elena Kowalski".to_string();
        cloned.display_name = "Elena Kowalski".to_string();
        cloned
    } else if matches!(
        id_norm.as_str(),
        "" | "local-owner" | "local_owner" | "local owner" | "workspace-owner" | "system"
    ) {
        let mut cloned = actor.clone();
        cloned.id = actor.display_name.trim().to_string();
        cloned
    } else {
        actor.clone()
    }
}

fn build_enterprise_customers(company: &CompanyCode) -> Vec<CustomerRecord> {
    let ct = |id: &str, name: &str, role: &str, email: &str, phone: &str, is_primary: bool| {
        CustomerContactRecord {
            id: id.into(),
            name: name.into(),
            role: Some(role.into()),
            email: Some(email.into()),
            phone: Some(phone.into()),
            is_primary,
        }
    };
    let addr = |street: &str, street2: Option<&str>, city: &str, zip: &str| PostalAddress {
        street: street.into(),
        street2: street2.map(Into::into),
        city: city.into(),
        state: "WI".into(),
        postal_code: zip.into(),
        country_iso2: "US".into(),
    };
    let cust = |id: &str, name: &str, email: &str, phone: &str, address: PostalAddress, terms: u16,
                credit: &str, cert: &str, tier: &str, pl: &str, contacts| CustomerRecord {
        id: CustomerId::new(id),
        company: company.clone(),
        code: id.into(),
        name: name.into(),
        email: Some(email.into()),
        phone: Some(phone.into()),
        sms_opt_in: false,
        billing_address: Some(address.clone()),
        shipping_address: Some(address),
        payment_terms_days: terms,
        credit_limit: Some(dec(credit)),
        tax_exempt: true,
        exemption_cert_no: Some(cert.into()),
        saved_payment_ref: None,
        properties: Vec::new(),
        credit_hold: false,
        delivery_block: None,
        billing_block: None,
        contacts,
        customer_tier: Some(tier.into()),
        price_list_id: Some(pl.into()),
    };

    vec![
        cust(
            "C-NORTHSTAR", "Northstar Heavy Equipment Inc.", "supplychain@northstarheavy.example",
            "414-555-0190", addr("4820 W Greenfield Ave", Some("Bldg 4, Receiving Dock B"), "Milwaukee", "53214"),
            45, "250000", "WI-OEM-77201", "Oem", "PL-MH-OEM-2026",
            vec![
                ct("CONT-NS-01", "Rachel Lindholm", "Purchasing Manager", "rlindholm@northstarheavy.example", "414-555-0192", true),
                ct("CONT-NS-02", "Marcus Kowalski", "Controls Engineering Lead", "mkowalski@northstarheavy.example", "414-555-0198", false),
            ],
        ),
        cust(
            "C-BADGERFLUID", "Badger Fluid Power Distribution LLC", "orders@badgerfluid.example",
            "262-555-0142", addr("1420 Bluemound Industrial Pkwy", None, "Brookfield", "53005"),
            30, "125000", "WI-RES-44812", "Distributor", "PL-MH-DIST-2026",
            vec![
                ct("CONT-BF-01", "Hannah Bergstrom", "VP Operations", "hbergstrom@badgerfluid.example", "262-555-0144", true),
                ct("CONT-BF-02", "Devon Patel", "Inside Sales & Sourcing Lead", "dpatel@badgerfluid.example", "262-555-0149", false),
            ],
        ),
    ]
}

fn build_valve_configurator_family(
    company: &CompanyCode,
    p100: &PlantId,
    wcs: &[WorkCenterRecord],
    cad_file_id: &str,
) -> SampleResult<DynamicProductFamily> {
    let cal = BusinessCalendar::standard_mon_fri("STD");
    let work_centers: BTreeMap<WorkCenterId, WorkCenter> = wcs
        .iter()
        .map(|wc| {
            let kind = if wc.id == "WC-CNC-5X" { WorkCenterKind::Cnc } else { WorkCenterKind::Assembly };
            let id = WorkCenterId::new(&wc.id);
            let center = WorkCenter::new(
                id.clone(), wc.plant_id.clone(), wc.name.clone(), kind,
                wc.daily_capacity_minutes, wc.labor_rate_per_hr, wc.machine_overhead_rate_per_hr, cal.clone(),
            ).with_currency(Currency::USD);
            (id, center)
        })
        .collect();

    let enum_char = |name: &str, label: &str, opts: &[&str], def: &str| {
        CharacteristicDef::required(name, label, Characteristic::Enum(opts.iter().map(|s| (*s).into()).collect())).with_default(def)
    };
    let bom_item = |item_no: u32, part: &str, desc: &str, category: &str, selection: Predicate, qty: &str, cost: &str, lead_time_days: u32, solid: &str| {
        SuperBomItem {
            item_no,
            part_id: PartId::new(part),
            description: desc.into(),
            category: category.into(),
            unit: Unit::Ea,
            selection,
            quantity: QuantityExpr::fixed(dec(qty)),
            unit_cost: Money::new(dec(cost), Currency::USD),
            lead_time_days,
            solid_name: Some(solid.into()),
        }
    };
    let routing_op = |seq: u32, wc: &str, desc: &str, selection: Predicate, setup: &str, run: &str| SuperRoutingOp {
        seq,
        work_center_id: WorkCenterId::new(wc),
        description: desc.into(),
        selection,
        setup_minutes: QuantityExpr::fixed(dec(setup)),
        run_minutes: QuantityExpr::fixed(dec(run)),
        queue_minutes: Decimal::ZERO,
        linked_plate_or_guide: None,
    };
    let adder = |id: &str, desc: &str, condition: Predicate, amount: &str| PricingRule::OptionAdder {
        id: id.into(),
        description: desc.into(),
        condition,
        amount: dec(amount),
    };

    let lead_time_rules = json!([{
        "id": "LT-BSPP-PORT",
        "condition": Predicate::eq("port_standard", "BSPP-3/8"),
        "delta_days": 2,
        "message": "BSPP-3/8 metric port gauging and European plug kit (+2 days)"
    }]);
    let metadata = BTreeMap::from([
        ("cad_file_id".to_string(), cad_file_id.to_string()),
        (
            "lead_time_rules_json".to_string(),
            serde_json::to_string(&lead_time_rules)
                .map_err(|e| ErpError::Storage(format!("serializing lead time rules: {e}")))?,
        ),
    ]);

    let family = DynamicProductFamily {
        company: company.clone(),
        family_code: "MHC-VLV-CFG".into(),
        name: "Proportional Hydraulic Control Valve Series".into(),
        description: "Configurable 4-way proportional directional valve family built at Milwaukee (P100) with Stuttgart (P200) precision spools.".into(),
        plant: p100.clone(),
        revision: Revision::new("A"),
        active: true,
        characteristics: vec![
            enum_char("port_standard", "Port Standard", &["SAE-8", "SAE-10", "BSPP-3/8"], "SAE-8"),
            enum_char("spool_type", "Spool Center Type", &["4-Way Closed Center", "Tandem", "Motor"], "4-Way Closed Center"),
            enum_char("seal_kit", "Elastomer Seal Kit", &["Buna-N", "Viton FKM"], "Buna-N"),
            enum_char("coil_voltage", "Solenoid Coil Voltage", &["12V DC", "24V DC"], "24V DC"),
            CharacteristicDef::required("max_pressure_bar", "Rated Operating Pressure", Characteristic::IntRange { min: 210, max: 350, step: 70 })
                .with_unit("bar").with_default(280i64),
        ],
        rules: vec![
            ConstraintRule::Requires {
                id: "CR-PRESSURE-SEAL".into(),
                when: Predicate::eq("max_pressure_bar", 350i64),
                characteristic: "seal_kit".into(),
                allowed_values: vec!["Viton FKM".into()],
                explanation: "350 bar hydraulic service requires Viton FKM high-temperature fluorocarbon seals.".into(),
            },
            ConstraintRule::Requires {
                id: "CR-BSPP-COIL".into(),
                when: Predicate::eq("port_standard", "BSPP-3/8"),
                characteristic: "coil_voltage".into(),
                allowed_values: vec!["24V DC".into()],
                explanation: "BSPP-3/8 European ISO subplate valves are qualified for 24V DC PLC control circuits only.".into(),
            },
            ConstraintRule::Excludes {
                id: "CR-MOTOR-PORT".into(),
                when: Predicate::eq("spool_type", "Motor"),
                excludes: Predicate::eq("port_standard", "SAE-8"),
                explanation: "High-flow Motor spools require SAE-10 or BSPP-3/8 porting to avoid pressure drop across SAE-8 galleries.".into(),
            },
        ],
        super_bom: vec![
            bom_item(10, "MHC-CAST-01", "Ductile Iron Valve Body Casting (Machined Housing)", "Housing", Predicate::Always, "1", "48.00", 10, "MHC-CAST-01_Valve_Body"),
            bom_item(20, "MHC-SPOOL-01", "Hardened Proportional Spool Core (Closed Center / Tandem)", "Spool Core", Predicate::neq("spool_type", "Motor"), "1", "92.00", 7, "MHC-SPOOL-01_Spool_Cap"),
            bom_item(25, "MHC-SPOOL-01", "Hardened Proportional Spool Core (High-Flow Motor Profile)", "Spool Core", Predicate::eq("spool_type", "Motor"), "1", "92.00", 7, "MHC-SPOOL-01_Spool_Cap"),
            bom_item(30, "MHC-SOL-01", "24VDC Proportional Solenoid Coil Pair", "Actuation", Predicate::eq("coil_voltage", "24V DC"), "2", "36.50", 8, "MHC-SOL-01_Proportional_Coil_A"),
            bom_item(35, "MHC-SOL-01", "12VDC Mobile Proportional Solenoid Coil Pair", "Actuation", Predicate::eq("coil_voltage", "12V DC"), "2", "36.50", 8, "MHC-SOL-01_Proportional_Coil_B"),
        ],
        super_routing: vec![
            routing_op(10, "WC-CNC-5X", "Finish-Machine Port Galleries & Spool Land", Predicate::Always, "30", "16"),
            routing_op(20, "WC-ASM-01", "Assemble Spool, Seals & Coils + Hydrostatic Proof Test", Predicate::Always, "25", "20"),
            routing_op(30, "WC-ASM-01", "350-Bar Extended High-Pressure Endurance Cycle", Predicate::eq("max_pressure_bar", 350i64), "15", "12"),
        ],
        work_centers,
        pricing: PricingSchedule {
            currency: Currency::USD,
            base_price: dec("590.00"),
            rules: vec![
                adder("PR-PORT-SAE10", "SAE-10 High-Flow Porting", Predicate::eq("port_standard", "SAE-10"), "35.00"),
                adder("PR-PORT-BSPP", "BSPP-3/8 Metric Porting & Plug Kit", Predicate::eq("port_standard", "BSPP-3/8"), "45.00"),
                adder("PR-SPOOL-MOTOR", "High-Flow Motor Spool Metering Profile", Predicate::eq("spool_type", "Motor"), "40.00"),
                adder("PR-SEAL-VITON", "Viton FKM High-Temperature Seal Kit", Predicate::eq("seal_kit", "Viton FKM"), "55.00"),
                adder("PR-PRESS-350", "350-Bar Proof Certification & Witness Test", Predicate::eq("max_pressure_bar", 350i64), "75.00"),
            ],
        },
        geometry: None,
        metadata,
    };

    family.validate().map_err(|e| ErpError::Validation(e.to_string()))?;
    Ok(family)
}

fn seed_enterprise_price_lists(
    db: &TenantDb,
    company: &CompanyCode,
    actor: &Actor,
    today: NaiveDate,
) -> SampleResult<Vec<String>> {
    let valid_from = Some(NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today));
    let valid_to = Some(
        NaiveDate::from_ymd_opt(today.year() + 1, 12, 31)
            .unwrap_or(today + ChronoDuration::days(365)),
    );
    type EntrySpec<'a> = (&'a str, &'a str, &'a str, [(&'a str, &'a str); 2], &'a str);
    type RuleSpec<'a> = (&'a str, CustomerTier, Option<&'a str>, &'a str, &'a str);

    let build_list = |id: &str, name: &str, max_disc: &str, entries: &[EntrySpec<'_>], rules: &[RuleSpec<'_>]| -> SampleResult<PriceList> {
        let mut pl = PriceList::new(id, name, Currency::USD);
        pl.valid_from = valid_from;
        pl.valid_to = valid_to;
        for &(part, desc, base, tiers, unspsc) in entries {
            pl.add_entry(PriceListEntry {
                part_id: PartId::new(part),
                description: desc.into(),
                unit: Unit::Ea,
                base_unit_price: dec(base),
                volume_tiers: tiers.iter().map(|&(q, p)| VolumeTier { min_qty: dec(q), unit_price: dec(p) }).collect(),
                max_discount_pct: dec(max_disc),
                commodity_code: Some(unspsc.into()),
            })?;
        }
        for &(rname, tier, part, min_qty, pct) in rules {
            pl.add_discount_rule(DiscountRule {
                name: rname.into(),
                customer_tier: Some(tier),
                part_id: part.map(PartId::new),
                min_qty: Some(dec(min_qty)),
                discount_pct: dec(pct),
                valid_from,
                valid_to,
            })?;
        }
        Ok(pl)
    };

    let lists = vec![
        build_list(
            "PL-MH-OEM-2026", "2026 Industrial OEM Price List", "15",
            &[
                ("MHC-VALVE-ASSY", "Proportional 4-Way Hydraulic Control Valve", "590.00", [("10", "560.00"), ("25", "530.00")], "40141605"),
                ("MHC-SPOOL-01", "Hardened Proportional Spool Core", "185.00", [("10", "174.00"), ("25", "162.00")], "40141638"),
                ("MHC-SOL-01", "24VDC Proportional Solenoid Coil", "78.00", [("20", "72.00"), ("50", "66.50")], "39121017"),
            ],
            &[
                ("OEM Contract Volume Rebate", CustomerTier::Oem, None, "10", "5"),
                ("Valve Assembly Fleet Commitment", CustomerTier::Oem, Some("MHC-VALVE-ASSY"), "25", "3"),
            ],
        )?,
        build_list(
            "PL-MH-DIST-2026", "2026 Authorized Distributor Price List", "18",
            &[
                ("MHC-VALVE-ASSY", "Proportional 4-Way Hydraulic Control Valve", "545.00", [("10", "515.00"), ("25", "485.00")], "40141605"),
                ("MHC-SPOOL-01", "Hardened Proportional Spool Core", "172.00", [("10", "160.00"), ("25", "149.00")], "40141638"),
                ("MHC-SOL-01", "24VDC Proportional Solenoid Coil", "72.00", [("20", "66.00"), ("50", "61.50")], "39121017"),
            ],
            &[("Stocking Distributor Tier Discount", CustomerTier::Distributor, None, "5", "6")],
        )?,
    ];

    let mut ids = Vec::with_capacity(lists.len());
    let mut catalog = SalesMasterCatalog::new();
    for pl in lists {
        ids.push(pl.id.clone());
        catalog.upsert_price_list(pl, company, actor, db, SAMPLE_SEEDER_WRITER)?;
    }
    Ok(ids)
}

fn build_sample_valve_quote(
    company: &CompanyCode,
    today: NaiveDate,
    cad_file_id: &str,
) -> QuoteEstimateRecord {
    let qline = |line_no: u32, part: &str, desc: &str, qty: &str, price: &str, total: &str, file_id: Option<&str>| {
        QuoteLineRecord {
            line_no,
            item_id: Some(PartId::new(part)),
            description: desc.into(),
            qty: dec(qty),
            unit: Unit::Ea,
            unit_price: dec(price),
            line_total: dec(total),
            taxable: false,
            configuration_json: None,
            configured_sku: None,
            configured_file_id: file_id.map(Into::into),
            is_configured_mto: false,
            configured_bom_json: None,
            configured_routing_json: None,
        }
    };

    QuoteEstimateRecord {
        id: "QT-MH-2026-01".into(),
        company: company.clone(),
        customer_id: CustomerId::new("C-NORTHSTAR"),
        revision: 1,
        quote_date: recent_ytd_date(today, 1),
        valid_until: Some(today + ChronoDuration::days(30)),
        title: "Excavator Boom Proportional Valve Package (SAE-10 / Viton FKM)".into(),
        mode: QuoteMode::StandardLines,
        lines: vec![
            qline(1, "MHC-VALVE-ASSY", "Proportional 4-Way Hydraulic Control Valve (SAE-10, 24V DC, Viton FKM)", "15", "560.00", "8400.00", Some(cad_file_id)),
            qline(2, "MHC-SOL-01", "Spare 24VDC Proportional Solenoid Coil (IP67 Field Service Kit)", "10", "78.00", "780.00", None),
        ],
        qty_options: Vec::new(),
        tax_amount: Decimal::ZERO,
        status: QuoteStatus::Sent,
        converted_invoice_ids: Vec::new(),
        converted_so_id: None,
        approval_token: None,
        approved_at: None,
        notes: Some("Priced per 2026 Industrial OEM Price List (PL-MH-OEM-2026). FOB Milwaukee (P100); 350-bar hydrostatic proof test certificates included.".into()),
        customer_document: None,
    }
}

pub(crate) fn seed_enterprise_mfg_workspace(
    tenant_dir: &Path,
    slug: &str,
    db: &Arc<TenantDb>,
    company: &CompanyCode,
    actor: &Actor,
    today: NaiveDate,
) -> SampleResult<(Value, Vec<SeededTenantFile>)> {
    let p100 = PlantId::new("P100");
    let p200 = PlantId::new("P200");
    let open_date = recent_ytd_date(today, 14);
    let receipt_date = recent_ytd_date(today, 5);

    let mesh_bytes = build_procedural_mesh_bytes("enterprise_mfg")?;
    let cad_file = persist_sample_mesh_file(
        tenant_dir,
        slug,
        db,
        company,
        &actor.id,
        "mhc-valve-assy.mesh",
        &mesh_bytes,
        Some("item"),
        Some("MHC-VALVE-ASSY"),
    )?;
    db.update_file_pdm_fields(
        &cad_file.file_id,
        &FilePdmFieldsUpdate {
            doc_number: Some(Some("CAD-MHC-VALVE-ASSY".to_string())),
            revision: Some(Some("A".to_string())),
            pdm_state: Some("released".to_string()),
            ..FilePdmFieldsUpdate::default()
        },
    )?;

    let drawing_pdf_bytes = build_valve_assy_drawing_pdf_bytes();
    let drawing_file = persist_sample_drawing_pdf(
        tenant_dir,
        slug,
        db,
        company,
        &actor.id,
        "MHC-VALVE-ASSY-RevA-Drawing.pdf",
        &drawing_pdf_bytes,
        "item",
        "MHC-VALVE-ASSY",
        "DWG-MHC-VALVE-ASSY",
        "A",
        "released",
    )?;
    seed_valve_drawing_balloons(db, company, &drawing_file.file_id)?;

    let plants = vec![
        PlantRecord {
            plant_id: p100.clone(),
            company: company.clone(),
            name: "Milwaukee Hydraulic Assembly Plant".to_string(),
            address: PostalAddress {
                street: "900 Harbor Industrial Blvd".to_string(),
                street2: None,
                city: "Milwaukee".to_string(),
                state: "WI".to_string(),
                postal_code: "53204".to_string(),
                country_iso2: "US".to_string(),
            },
            country_iso2: "US".to_string(),
            timezone: "America/Chicago".to_string(),
            calendar_code: "STD".to_string(),
        },
        PlantRecord {
            plant_id: p200.clone(),
            company: company.clone(),
            name: "Stuttgart Precision Valve Works".to_string(),
            address: PostalAddress {
                street: "Industriestrasse 44".to_string(),
                street2: None,
                city: "Stuttgart".to_string(),
                state: "BW".to_string(),
                postal_code: "70565".to_string(),
                country_iso2: "DE".to_string(),
            },
            country_iso2: "DE".to_string(),
            timezone: "Europe/Berlin".to_string(),
            calendar_code: "STD".to_string(),
        },
    ];

    let customers = build_enterprise_customers(company);
    let sample_quote = build_sample_valve_quote(company, today, &cad_file.file_id);
    let vendor = VendorRecord {
        id: VendorId::new("V-FORGE"),
        company: company.clone(),
        code: "V-FORGE".to_string(),
        name: "Great Lakes Forgings GmbH".to_string(),
        email: Some("orders@glforgings.example".to_string()),
        phone: Some("+49 211 555 0148".to_string()),
        address: Some(PostalAddress {
            street: "Industriepark West 18".to_string(),
            street2: None,
            city: "Düsseldorf".to_string(),
            state: "NW".to_string(),
            postal_code: "40221".to_string(),
            country_iso2: "DE".to_string(),
        }),
        currency: Currency::USD,
        payment_terms_days: 30,
        tax_id_tin: None,
        legal_entity_type: None,
        track_1099: false,
        form_1099_type: Form1099Type::None,
        default_expense_account: Some(AccountCode::new("1300")),
        is_subcontractor: false,
        intercompany_partner: None,
    };

    let mut cast_mrp = BTreeMap::new();
    cast_mrp.insert(
        "P200".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::PD,
            mrp_controller: "M02".to_string(),
            planning_strategy: PlanningStrategy::MakeToStock10,
            lot_sizing: MrpLotSizing::EX,
            safety_stock: dec("25"),
            lead_time_days: 10,
            preferred_vendor_id: Some(VendorId::new("V-FORGE")),
            ..PlantMrpSettings::default()
        },
    );

    let mut spool_mrp = BTreeMap::new();
    spool_mrp.insert(
        "P200".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::PD,
            mrp_controller: "M02".to_string(),
            planning_strategy: PlanningStrategy::MakeToStock10,
            lot_sizing: MrpLotSizing::EX,
            safety_stock: dec("15"),
            lead_time_days: 5,
            ..PlantMrpSettings::default()
        },
    );
    spool_mrp.insert(
        "P100".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::PD,
            mrp_controller: "M01".to_string(),
            planning_strategy: PlanningStrategy::MakeToStock10,
            lot_sizing: MrpLotSizing::EX,
            safety_stock: dec("15"),
            lead_time_days: 7,
            special_procurement: SpecialProcurement::StoTransfer40,
            source_plant: Some(p200.clone()),
            ..PlantMrpSettings::default()
        },
    );

    let mut sol_mrp = BTreeMap::new();
    sol_mrp.insert(
        "P100".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::VB,
            mrp_controller: "M01".to_string(),
            planning_strategy: PlanningStrategy::MakeToStock10,
            lot_sizing: MrpLotSizing::FX,
            fixed_lot_size: Some(dec("50")),
            reorder_point: Some(dec("40")),
            safety_stock: dec("20"),
            lead_time_days: 8,
            preferred_vendor_id: Some(VendorId::new("V-FORGE")),
            ..PlantMrpSettings::default()
        },
    );

    let mut valve_mrp = BTreeMap::new();
    valve_mrp.insert(
        "P100".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::PD,
            mrp_controller: "M01".to_string(),
            planning_strategy: PlanningStrategy::PlanningWithFinalAssembly40,
            lot_sizing: MrpLotSizing::EX,
            safety_stock: dec("10"),
            lead_time_days: 4,
            ..PlantMrpSettings::default()
        },
    );

    let items = vec![
        ItemRecord {
            id: PartId::new("MHC-CAST-01"),
            company: company.clone(),
            sku: "MHC-CAST-01".to_string(),
            name: "Ductile Iron Valve Body Casting".to_string(),
            description: "ASTM A536 65-45-12 ductile iron rough valve housing casting".to_string(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("48.000000"),
            default_sell_price: Decimal::ZERO,
            revenue_account: None,
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: Some("MHC-CAST-01_Valve_Body".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: cast_mrp,
            revision: Some(Revision::new("A")),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("MHC-SPOOL-01"),
            company: company.clone(),
            sku: "MHC-SPOOL-01".to_string(),
            name: "Hardened Proportional Spool Core".to_string(),
            description: "5-axis precision turned & honed valve spool machined in Stuttgart (P200)"
                .to_string(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("92.000000"),
            default_sell_price: dec("185.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1320")),
            service_tax_category: None,
            cad_part_id: Some("MHC-SPOOL-01_Spool_Cap".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: spool_mrp,
            revision: Some(Revision::new("A")),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("MHC-SOL-01"),
            company: company.clone(),
            sku: "MHC-SOL-01".to_string(),
            name: "24VDC Proportional Solenoid Coil".to_string(),
            description: "IP67 sealed 24VDC PWM proportional actuator coil".to_string(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("36.500000"),
            default_sell_price: dec("78.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: Some("MHC-SOL-01_Proportional_Coil_A".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: sol_mrp,
            revision: Some(Revision::new("A")),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("MHC-VALVE-ASSY"),
            company: company.clone(),
            sku: "MHC-VALVE-ASSY".to_string(),
            name: "Proportional 4-Way Hydraulic Control Valve".to_string(),
            description: "350-bar proportional directional control valve assembled & tested in Milwaukee (P100)".to_string(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("245.000000"),
            default_sell_price: dec("590.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1320")),
            service_tax_category: None,
            cad_part_id: Some("MHC-CAST-01_Valve_Body".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: valve_mrp,
            revision: Some(Revision::new("A")),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
    ];

    let bom_line = |part: &str, qty: &str| BomLineRecord {
        component_item_id: PartId::new(part),
        qty_per: dec(qty),
        unit: Unit::Ea,
        fixed_qty: false,
        component_scrap_pct: Decimal::ZERO,
        is_phantom: false,
        operation_seq: Some(10),
        is_optional: false,
        effective_from: None,
        effective_to: None,
        alt_group: None,
        usage_probability_pct: None,
        is_co_product: false,
        is_by_product: false,
    };

    let boms = vec![
        BomRecord {
            id: "BOM-MHC-VALVE-P100".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            parent_item_id: PartId::new("MHC-VALVE-ASSY"),
            revision: Revision::new("A"),
            alt_bom: "01".to_string(),
            valid_from: Some(open_date),
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![
                bom_line("MHC-SPOOL-01", "1"),
                bom_line("MHC-SOL-01", "2"),
            ],
        },
        BomRecord {
            id: "BOM-MHC-SPOOL-P200".to_string(),
            company: company.clone(),
            plant_id: p200.clone(),
            parent_item_id: PartId::new("MHC-SPOOL-01"),
            revision: Revision::new("A"),
            alt_bom: "01".to_string(),
            valid_from: Some(open_date),
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![bom_line("MHC-CAST-01", "1")],
        },
    ];

    let wcs = vec![
        WorkCenterRecord {
            id: "WC-CNC-5X".to_string(),
            company: company.clone(),
            plant_id: p200.clone(),
            code: "WC-CNC-5X".to_string(),
            name: "DMG Mori 5-Axis Machining Cell".to_string(),
            daily_capacity_minutes: 960,
            shifts_per_day: 2,
            machine_count: 2,
            labor_rate_per_hr: dec("78.00"),
            setup_rate_per_hr: Some(dec("92.00")),
            machine_overhead_rate_per_hr: dec("95.00"),
            alternate_wc_id: None,
            equipment_ids: vec!["EQ-DMG-5X-01".to_string(), "EQ-DMG-5X-02".to_string()],
        },
        WorkCenterRecord {
            id: "WC-ASM-01".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            code: "WC-ASM-01".to_string(),
            name: "Milwaukee Valve Final Assembly & Test Bench".to_string(),
            daily_capacity_minutes: 480,
            shifts_per_day: 1,
            machine_count: 2,
            labor_rate_per_hr: dec("64.00"),
            setup_rate_per_hr: None,
            machine_overhead_rate_per_hr: dec("42.00"),
            alternate_wc_id: None,
            equipment_ids: vec!["EQ-HYDRO-TEST-01".to_string()],
        },
    ];

    let routings = vec![
        RoutingRecord {
            id: "RT-MHC-SPOOL-A".to_string(),
            company: company.clone(),
            plant_id: p200.clone(),
            item_id: PartId::new("MHC-SPOOL-01"),
            revision: Revision::new("A"),
            ops: vec![RoutingOpRecord {
                op_seq: 10,
                name: "5-Axis Precision Turn & Hone Spool".to_string(),
                work_center_id: "WC-CNC-5X".to_string(),
                setup_minutes: dec("45"),
                run_minutes_per_unit: dec("18"),
                is_outside_process: false,
                subcontract_vendor_id: None,
                outside_min_lot_charge: None, outside_per_unit_charge: None,
                min_send_ahead: None, auto_release_on_confirm: false,
                inspection_plan_id: None,
            }],
        },
        RoutingRecord {
            id: "RT-MHC-VALVE-A".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            item_id: PartId::new("MHC-VALVE-ASSY"),
            revision: Revision::new("A"),
            ops: vec![RoutingOpRecord {
                op_seq: 10,
                name: "Valve Final Assembly & 350-Bar Bench Test".to_string(),
                work_center_id: "WC-ASM-01".to_string(),
                setup_minutes: dec("30"),
                run_minutes_per_unit: dec("22"),
                is_outside_process: false,
                subcontract_vendor_id: None,
                outside_min_lot_charge: None, outside_per_unit_charge: None,
                min_send_ahead: None, auto_release_on_confirm: false,
                inspection_plan_id: None,
            }],
        },
    ];

    let planned_orders = vec![
        PlannedOrderRecord {
            id: "PLO-MH-001".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            part_id: PartId::new("MHC-VALVE-ASSY"),
            segment: None,
            kind: PlannedOrderKind::Make,
            qty: dec("20"),
            start_date: today + ChronoDuration::days(2),
            due_date: today + ChronoDuration::days(9),
            firmed: false,
            root_pegging_ref: Some("SO-MH-8001".to_string()),
            source_plant: None,
            status: PlannedOrderStatus::Planned,
            converted_ref: None,
        },
        PlannedOrderRecord {
            id: "PLO-MH-002".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            part_id: PartId::new("MHC-SPOOL-01"),
            segment: None,
            kind: PlannedOrderKind::Transfer,
            qty: dec("20"),
            start_date: today + ChronoDuration::days(1),
            due_date: today + ChronoDuration::days(6),
            firmed: true,
            root_pegging_ref: Some("SO-MH-8001".to_string()),
            source_plant: Some(p200.clone()),
            status: PlannedOrderStatus::Firmed,
            converted_ref: None,
        },
    ];

    let po_due = today + ChronoDuration::days(7);
    let po_master = PurchaseOrderRecord {
        id: "PO-MH-5001".to_string(),
        company: company.clone(),
        plant_id: p200.clone(),
        vendor_id: VendorId::new("V-FORGE"),
        order_date: recent_ytd_date(today, 3),
        expected_date: Some(po_due),
        currency: Currency::USD,
        is_subcontract: false,
        parent_wo_id: None,
        status: PurchaseOrderStatus::Issued,
        lines: vec![PoLineRecord {
            line_no: 1,
            item_id: PartId::new("MHC-CAST-01"),
            description: "Ductile Iron Valve Body Casting".to_string(),
            unit_cost: dec("48.000000"),
            unit: Unit::Ea,
            qty_ordered: dec("40"),
            qty_received: Decimal::ZERO,
            require_mtr_cert: true,
            item_category: "stock".to_string(),
            expense_account: None,
            cost_center: None,
            vendor_promise_date: None,
            work_order_id: None,
            wbs_id: None,
            required_date: None,
            vendor_confirmed_date: None,
        }],
        required_date: None,
        vendor_confirmed_date: None,
        vendor_ack_status: None,
        carrier: None,
        tracking_number: None,
        expedite_notes: Vec::new(),
    };

    let so_due = today + ChronoDuration::days(14);
    let so_master = SalesOrderRecord {
        id: "SO-MH-8001".to_string(),
        company: company.clone(),
        plant_id: p100.clone(),
        customer_id: CustomerId::new("C-NORTHSTAR"),
        customer_po: Some("NS-PO-2026-4418".to_string()),
        order_date: recent_ytd_date(today, 2),
        requested_date: Some(so_due),
        currency: Currency::USD,
        payment_terms_days: 45,
        bill_to: None,
        ship_to: None,
        status: SalesOrderStatus::Confirmed,
        lines: vec![SalesOrderLineRecord {
            line_no: 1,
            item_id: PartId::new("MHC-VALVE-ASSY"),
            description: "Proportional 4-Way Hydraulic Control Valve".to_string(),
            qty_ordered: dec("30"),
            qty_shipped: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("590.00"),
            requested_date: Some(so_due),
            wbs_id: None,
            configuration_json: None,
            configured_sku: None,
            configured_file_id: None,
            is_configured_mto: false,
            configured_bom_json: None,
            configured_routing_json: None,
        }],
        delivery_block: None,
        billing_block: None,
        credit_status: None,
        partners: None,
        notes: Vec::new(),
    };

    let wo_start = today;
    let wo_due = today + ChronoDuration::days(6);
    let wo_qty = dec("12");
    let item_lookup: BTreeMap<&str, &ItemRecord> =
        items.iter().map(|it| (it.id.as_str(), it)).collect();
    let valve_bom_lines = boms
        .iter()
        .find(|b| b.id == "BOM-MHC-VALVE-P100")
        .map(|b| b.lines.as_slice())
        .unwrap_or(&[]);
    let wo_components: Vec<WorkOrderComponentRecord> = valve_bom_lines
        .iter()
        .map(|line| {
            let desc = item_lookup
                .get(line.component_item_id.as_str())
                .map(|it| it.name.clone())
                .unwrap_or_else(|| line.component_item_id.as_str().to_string());
            WorkOrderComponentRecord {
                qty_fixed: Decimal::ZERO,
                part_id: line.component_item_id.clone(),
                description: desc,
                qty_required: (line.qty_per * wo_qty).normalize(),
                qty_issued: Decimal::ZERO,
                unit: line.unit,
            }
        })
        .collect();
    let wo_reservations: Vec<ComponentReservation> = valve_bom_lines
        .iter()
        .map(|line| {
            let std_cost = item_lookup
                .get(line.component_item_id.as_str())
                .map(|it| it.standard_unit_cost_6dp)
                .unwrap_or(Decimal::ZERO);
            ComponentReservation {
                part_id: line.component_item_id.clone(),
                required_qty: Qty::new((line.qty_per * wo_qty).normalize(), line.unit),
                issued_qty: Decimal::ZERO,
                unit_standard_cost: std_cost,
                storage_location: StorageLocation::new("WH-MKE"),
                backflush: false,
            }
        })
        .collect();

    let wo_master = WorkOrderRecord {
        id: "WO-MH-3001".to_string(),
        company: company.clone(),
        plant_id: p100.clone(),
        item_id: PartId::new("MHC-VALVE-ASSY"),
        revision: Revision::new("A"),
        qty_ordered: wo_qty,
        qty_completed: Decimal::ZERO,
        qty_scrapped: Decimal::ZERO,
        qty_remake: Decimal::ZERO,
        sales_order_id: Some("SO-MH-8001".to_string()),
        wbs_id: None,
        bom_id: Some("BOM-MHC-VALVE-P100".to_string()),
        routing_id: Some("RT-MHC-VALVE-A".to_string()),
        start_date: wo_start,
        due_date: wo_due,
        status: WorkOrderStatus::Released,
        cad_commit: None,
        quoted_total: Some(dec("7080.00")),
        actual_material_cost: Decimal::ZERO,
        actual_labor_cost: Decimal::ZERO,
        actual_overhead_cost: Decimal::ZERO,
        actual_outside_cost: Decimal::ZERO,
        actual_scrap_cost: Decimal::ZERO,
        priority: "normal".to_string(), is_rush: false,
        ownership: bomcad_master::ExecutionOwnership::Native, components: wo_components,
    };

    let valve_family = build_valve_configurator_family(company, &p100, &wcs, &cad_file.file_id)?;

    db.with_writer_tx(|tx| {
        for p in &plants {
            MasterStore::create(tx, p)?;
        }
        for c in &customers {
            MasterStore::create(tx, c)?;
        }
        MasterStore::create(tx, &vendor)?;
        for item in &items {
            MasterStore::create(tx, item)?;
        }
        for bom in &boms {
            MasterStore::create(tx, bom)?;
        }
        for wc in &wcs {
            MasterStore::create(tx, wc)?;
        }
        for rt in &routings {
            MasterStore::create(tx, rt)?;
        }
        for plo in &planned_orders {
            MasterStore::create(tx, plo)?;
        }
        MasterStore::create(tx, &sample_quote)?;
        MasterStore::create(tx, &po_master)?;
        MasterStore::create(tx, &so_master)?;
        MasterStore::create(tx, &wo_master)?;
        Ok(())
    })?;

    let price_list_ids = seed_enterprise_price_lists(db.as_ref(), company, actor, today)?;
    let family_ev = EventEnvelope::new(
        company.clone(),
        Some(valve_family.plant.clone()),
        &actor.id,
        SAMPLE_SEEDER_WRITER,
        "cpq_family",
        &valve_family.family_code,
        "cpq.family_upserted",
        valve_family
            .to_json_value()
            .map_err(|e| ErpError::Validation(e.to_string()))?,
    );
    let quote_ev = EventEnvelope::new(
        company.clone(),
        None,
        &actor.id,
        SAMPLE_SEEDER_WRITER,
        "quote",
        &sample_quote.id,
        "quote.created",
        serde_json::to_value(&sample_quote)
            .map_err(|e| ErpError::Storage(format!("serializing sample quote: {e}")))?,
    );
    db.append(&[family_ev, quote_ev])?;

    let policy = build_ledger_policy_for_items(company, &items);
    let receipts = [
        (&p200, "WH-STG", "MHC-CAST-01", "60", "48.00", "LOT-CAST-2601"),
        (&p200, "WH-STG", "MHC-SPOOL-01", "28", "92.00", "LOT-SPL-P200"),
        (&p100, "WH-MKE", "MHC-SPOOL-01", "18", "92.00", "LOT-SPL-P100"),
        (&p100, "WH-MKE", "MHC-SOL-01", "55", "36.50", "LOT-SOL-2601"),
        (&p100, "WH-MKE", "MHC-VALVE-ASSY", "14", "245.00", "LOT-VLV-2601"),
    ];
    for (pl, sloc, part, qty, cost, lot) in receipts {
        let mut mv = MovementRequest::goods_receipt_po(
            company.clone(),
            pl.clone(),
            StorageLocation::new(sloc),
            PartId::new(part),
            Qty::new(dec(qty), Unit::Ea),
            dec(cost),
            receipt_date,
            format!("INIT-{part}"),
        );
        mv.lot_id = Some(LotId::new(lot));
        LedgerService::post_movement(db.as_ref(), actor, &policy, mv)?;
    }

    let po_requester = seeded_po_actor(actor);
    let mut po_approver = po_requester.clone();
    if po_approver.display_name == "Elena Kowalski" {
        po_approver.id = "David Lindstrom".to_string();
        po_approver.display_name = "David Lindstrom".to_string();
    } else {
        po_approver.id = "David Lindstrom (Procurement Manager)".to_string();
        po_approver.display_name = "David Lindstrom (Procurement Manager)".to_string();
    }
    let mut po_dom = PurchaseOrder::draft(
        "PO-MH-5001",
        company.clone(),
        p200.clone(),
        VendorId::new("V-FORGE"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("MHC-CAST-01"),
            description: "Ductile Iron Valve Body Casting".to_string(),
            ordered_qty: dec("40"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("48.000000"),
            weight_kg_per_unit: Some(dec("6.4")),
            wbs_id: None,
            expected_delivery: Some(po_due),
        }],
        &po_requester,
        db.as_ref(),
        SAMPLE_SEEDER_WRITER,
    )?;
    po_dom.approve(&po_approver, db.as_ref(), SAMPLE_SEEDER_WRITER)?;

    SalesOrder::create(
        "SO-MH-8001",
        company.clone(),
        p100.clone(),
        CustomerId::new("C-NORTHSTAR"),
        None,
        Some("NS-PO-2026-4418".to_string()),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        recent_ytd_date(today, 2),
        so_due,
        vec![SalesOrderLine {
            line_no: 1,
            part_id: PartId::new("MHC-VALVE-ASSY"),
            description: "Proportional 4-Way Hydraulic Control Valve".to_string(),
            ordered_qty: dec("30"),
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: dec("590.00"),
            discount_pct: Decimal::ZERO,
            net_unit_price: dec("590.00"),
            line_total: dec("17700.00"),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(p100.clone()),
            fulfillment_path: None,
            promised_date: Some(so_due),
        }],
        None,
        actor,
        db.as_ref(),
        SAMPLE_SEEDER_WRITER,
    )?;

    let mut ops = OpsEngine::new(SAMPLE_SEEDER_WRITER);
    let cal = BusinessCalendar::standard_mon_fri("STD");
    for wc in &wcs {
        ops.register_work_center(WorkCenter {
            id: WorkCenterId::new(&wc.id),
            plant: wc.plant_id.clone(),
            name: wc.name.clone(),
            kind: WorkCenterKind::Cnc,
            daily_capacity_minutes: wc.daily_capacity_minutes,
            labor_rate_per_hr: wc.labor_rate_per_hr,
            machine_rate_per_hr: wc.machine_overhead_rate_per_hr,
            currency: Currency::USD,
            cost_center: None,
            calendar: cal.clone(),
        })?;
    }
    for rt in &routings {
        ops.register_routing(Routing {
            id: RoutingId::new(&rt.id),
            part_id: rt.item_id.clone(),
            revision: rt.revision.clone(),
            plant: rt.plant_id.clone(),
            operations: rt
                .ops
                .iter()
                .map(|op| RoutingOperation {
                    seq: op.op_seq,
                    work_center_id: WorkCenterId::new(&op.work_center_id),
                    description: op.name.clone(),
                    setup_minutes: op.setup_minutes,
                    run_minutes_per_unit: op.run_minutes_per_unit,
                    queue_minutes: Decimal::ZERO, min_send_ahead: op.min_send_ahead,
                    auto_release_on_confirm: op.auto_release_on_confirm, linked_plate_or_guide: None,
                })
                .collect(),
        })?;
    }
    ops.create_work_order(
        db.as_ref(),
        actor,
        CreateWorkOrderInput {
            id: WorkOrderId::new("WO-MH-3001"),
            company: company.clone(),
            plant: p100.clone(),
            part_id: PartId::new("MHC-VALVE-ASSY"),
            revision: Revision::new("A"),
            planned_qty: Qty::new(dec("12"), Unit::Ea),
            routing_id: RoutingId::new("RT-MHC-VALVE-A"),
            wbs_id: None,
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Some(dec("245.00")),
            planned_start: wo_start,
            planned_due: wo_due,
            git_commit: None,
            reservations: wo_reservations,
        },
    )?;
    ops.release_work_order(db.as_ref(), actor, &WorkOrderId::new("WO-MH-3001"), wo_start)?;

    let ws = open_books_workspace(tenant_dir, db, company)?;
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "MH-OPEN-01".to_string(),
            date: open_date,
            memo: "Opening multi-plant cash, PP&E, long-term debt & common stock".to_string(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".to_string(),
                    amount: dec("425000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1500".to_string(),
                    amount: dec("1280000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "2500".to_string(),
                    amount: dec("540000.00"),
                    side: Some("credit".to_string()),
                },
                OpeningBalanceLine {
                    account: "3000".to_string(),
                    amount: dec("1165000.00"),
                    side: Some("credit".to_string()),
                },
            ],
            sign_off: ActionSignOff::owner_confirmed(&actor.id),
        },
    )?;

    Ok((
        json!({
            "plants": ["P100", "P200"],
            "customers": customers.len(),
            "items": items.len(),
            "boms": boms.len(),
            "work_centers": wcs.len(),
            "planned_orders": planned_orders.len(),
            "custom_families": [&valve_family.family_code],
            "price_lists": price_list_ids,
            "sample_quote": &sample_quote.id,
            "purchase_order": "PO-MH-5001",
            "sales_order": "SO-MH-8001",
            "work_order": "WO-MH-3001",
            "cad_file_id": cad_file.file_id,
            "drawing_file_id": drawing_file.file_id,
        }),
        vec![cad_file, drawing_file],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{resolve_sample_spec, seed_sample_workspace_db};

    #[test]
    fn valve_drawing_pdf_has_valid_header_xref_offsets_and_title_block() {
        let bytes = build_valve_assy_drawing_pdf_bytes();
        assert!(bytes.starts_with(b"%PDF-1.4\n"));
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("MHC-VALVE-ASSY"));
        assert!(text.contains("DWG-MHC-VALVE-ASSY"));
        assert!(text.contains("PROPORTIONAL 4-WAY HYDRAULIC CONTROL VALVE"));
        assert!(bytes.ends_with(b"%%EOF\n"));

        let marker = b"startxref\n";
        let startxref_pos = bytes
            .windows(marker.len())
            .rposition(|w| w == marker)
            .expect("startxref marker");
        let after_marker =
            std::str::from_utf8(&bytes[startxref_pos + marker.len()..]).expect("ascii trailer");
        let xref_offset: usize = after_marker
            .lines()
            .next()
            .expect("xref offset line")
            .trim()
            .parse()
            .expect("numeric xref offset");
        assert!(bytes[xref_offset..].starts_with(b"xref\n"));

        let xref_section =
            std::str::from_utf8(&bytes[xref_offset..startxref_pos]).expect("ascii xref table");
        let mut obj_num = 0usize;
        for line in xref_section.lines().skip(2) {
            let trimmed = line.trim();
            if trimmed.starts_with("trailer") {
                break;
            }
            if trimmed.ends_with(" n") {
                obj_num += 1;
                let off: usize = trimmed[..10].parse().expect("object byte offset");
                let expected = format!("{obj_num} 0 obj\n");
                assert!(
                    bytes[off..].starts_with(expected.as_bytes()),
                    "xref entry {obj_num} offset {off} does not point to '{expected}'"
                );
            }
        }
        assert_eq!(obj_num, 6);
    }

    #[test]
    fn enterprise_mfg_seed_creates_released_rev_a_cad_drawing_pdf_and_balloons() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let tenant_dir = tmp.path().join("midwest-hydraulics");
        fs::create_dir_all(&tenant_dir).expect("tenant dir");
        let db = Arc::new(TenantDb::open(tenant_dir.join("workspace.sqlite")).expect("tenant db"));
        let spec = resolve_sample_spec("enterprise_mfg").expect("spec");
        let today = NaiveDate::from_ymd_opt(2026, 6, 15).expect("date");

        let seeded = seed_sample_workspace_db(
            spec,
            "midwest-hydraulics",
            &tenant_dir,
            &db,
            spec.default_legal_name,
            "owner-1",
            "Kelly Engineer",
            Some(today),
        )
        .expect("seed enterprise_mfg");

        let company = CompanyCode::new("MH01");
        let files = db
            .list_tenant_files(&company, Some("MHC-VALVE-ASSY"))
            .expect("list files");
        assert_eq!(files.len(), 2, "expected 3D CAD mesh and 2D drawing PDF");

        let cad = files
            .iter()
            .find(|f| f.filename == "mhc-valve-assy.mesh")
            .expect("seeded 3D CAD file");
        assert_eq!(cad.revision.as_deref(), Some("A"));
        assert_eq!(cad.pdm_state, "released");
        assert_eq!(cad.linked_entity_kind.as_deref(), Some("item"));
        assert_eq!(cad.linked_entity_id.as_deref(), Some("MHC-VALVE-ASSY"));

        let drawing = files
            .iter()
            .find(|f| f.filename == "MHC-VALVE-ASSY-RevA-Drawing.pdf")
            .expect("seeded 2D drawing PDF");
        assert_eq!(drawing.mime_type, "application/pdf");
        assert_eq!(drawing.revision.as_deref(), Some("A"));
        assert_eq!(drawing.pdm_state, "released");
        assert_eq!(drawing.doc_number.as_deref(), Some("DWG-MHC-VALVE-ASSY"));
        assert_eq!(
            seeded["seeded"]["drawing_file_id"].as_str(),
            Some(drawing.file_id.as_str())
        );

        let pdf_blob = fs::read(tenant_dir.join(&drawing.storage_rel_path)).expect("pdf blob");
        assert!(pdf_blob.starts_with(b"%PDF-1.4\n"));

        let balloons = db
            .list_drawing_balloons(&company, &drawing.file_id)
            .expect("list balloons");
        assert_eq!(balloons.len(), 3);
        assert_eq!(balloons[0].balloon_no, 1);
        assert_eq!(balloons[1].balloon_no, 2);
        assert_eq!(balloons[2].balloon_no, 3);

        use bomcad_quality::service::{QualityCaller, ListInspectionsQuery, create_gauge, list_inspections, record_inspection};
        let caller = QualityCaller {
            actor: Actor::system_admin("owner-1"),
            user_id: "owner-1".into(),
            display_name: "Kelly Engineer".into(),
            is_agent: false,
        };
        let sheet = || {
            let list = list_inspections(&db, &caller, &ListInspectionsQuery {
                company: Some("MH01".into()),
                work_order_id: Some("WO-MH-3001".into()),
            }).unwrap();
            list["certificates"]["WO-MH-3001"].clone()
        };
        let plan = sheet()["drawing_plan"].clone();
        let features = plan["characteristics"].as_array().unwrap();
        assert_eq!(features.len(), 3);
        assert_eq!(features[0]["limits"], json!({"minimum":"129.95", "maximum":"130.05", "unit":"mm"}));
        assert_eq!(features[1]["limits"], json!({"minimum":"35.98", "maximum":"36.02", "unit":"mm"}));
        assert_eq!(features[2]["limits"], json!({"minimum":"0", "maximum":"0.8", "unit":"µm"}));

        for (id, name) in [("CMM", "Coordinate measuring machine"), ("RA", "Profilometer")] {
            let request = serde_json::from_value(json!({
                "company": "MH01", "gauge_id": id, "name": name, "serial_no": format!("SN-{id}"),
                "calibrated_on":"2026-05-01", "calibration_due":"2027-05-01"
            })).unwrap();
            create_gauge(&db, &caller, request).unwrap();
        }
        for (finish, passed) in [("0.81", false), ("0.75", true)] {
            let request = serde_json::from_value(json!({
                "company":"MH01", "work_order_id":"WO-MH-3001", "plan_id": plan["plan_id"],
                "inspected_at":"2026-06-15", "measurements":[
                    {"characteristic_id":"CH-VALVE-LEN","measured_value":"130.04","gauge_id":"CMM"},
                    {"characteristic_id":"CH-SPOOL-BORE","measured_value":"35.99","gauge_id":"CMM"},
                    {"characteristic_id":"CH-SPOOL-RA","measured_value":finish,"unit":"µm","gauge_id":"RA"}
                ]
            })).unwrap();
            let result = record_inspection(&db, &caller, request).unwrap();
            assert_eq!(result.data["inspection"]["passed"], passed);
            let status = sheet();
            assert_eq!(status["ready"], passed, "{status}");
            assert_eq!(status["measurement_count"], 3);
        }

        use bomcad_ops::service::{OpsCaller, work_orders::{ListWorkOrdersQuery, list_work_orders}};
        use bomcad_quality::service::{open_ncr, disposition_ncr};
        let held = || {
            let query = ListWorkOrdersQuery {
                company: Some("MH01".into()),
                plant: None,
                status: Some("on_hold".into()),
            };
            let actor = OpsCaller { actor: &caller.actor, is_agent: false };
            let list = list_work_orders(&db, actor, &query).unwrap();
            list["work_orders"].as_array().unwrap().iter().any(|wo| wo["id"] == "WO-MH-3001")
        };
        assert!(!held());
        let defect = serde_json::from_value(json!({
            "company": "MH01", "work_order_id": "WO-MH-3001", "part_id": "MHC-VALVE-ASSY",
            "severity": "major", "description": "Damaged thread on outlet port"
        })).unwrap();
        let ncr = open_ncr(&db, &caller, &[], defect).unwrap();
        let id = ncr.data["ncr"]["ncr_id"].as_str().unwrap();
        assert!(held());
        let status = sheet();
        assert_eq!(status["open_ncr_id"], id);
        assert_eq!(status["ready"], false);
        let disposition = serde_json::from_value(json!({
            "company": "MH01", "disposition": "rework", "rationale": "Restore thread and reinspect outlet"
        })).unwrap();
        disposition_ncr(&db, &caller, &[], id, disposition).unwrap();
        assert!(!held());
    }

    #[test]
    fn enterprise_mfg_seed_populates_german_vendor_address_and_authentic_po_signer() {
        use bomcad_erp_core::EventFilter;

        let tmp = tempfile::tempdir().expect("tempdir");
        let tenant_dir = tmp.path().join("midwest-hydraulics-owner");
        fs::create_dir_all(&tenant_dir).expect("tenant dir");
        let db = Arc::new(TenantDb::open(tenant_dir.join("workspace.sqlite")).expect("tenant db"));
        let spec = resolve_sample_spec("enterprise_mfg").expect("spec");
        let today = NaiveDate::from_ymd_opt(2026, 6, 15).expect("date");

        seed_sample_workspace_db(
            spec,
            "midwest-hydraulics-owner",
            &tenant_dir,
            &db,
            spec.default_legal_name,
            "local-owner",
            "Workspace Owner",
            Some(today),
        )
        .expect("seed enterprise_mfg");

        let company = CompanyCode::new("MH01");
        let vendor = db
            .with_reader(|conn| MasterStore::get::<VendorRecord>(conn, "V-FORGE"))
            .expect("get V-FORGE")
            .expect("V-FORGE exists")
            .data;
        assert_eq!(vendor.phone.as_deref(), Some("+49 211 555 0148"));
        let addr = vendor.address.expect("V-FORGE address");
        assert_eq!(addr.street, "Industriepark West 18");
        assert_eq!(addr.postal_code, "40221");
        assert_eq!(addr.city, "Düsseldorf");
        assert_eq!(addr.state, "NW");
        assert_eq!(addr.country_iso2, "DE");

        let po_events = db
            .query(&EventFilter {
                company: Some(company),
                aggregate_id: Some("PO-MH-5001".to_string()),
                ..Default::default()
            })
            .expect("query PO events");
        let drafted = po_events
            .iter()
            .find(|e| e.event_type == "po.drafted")
            .expect("po.drafted event");
        let approved = po_events
            .iter()
            .find(|e| e.event_type == "po.approved")
            .expect("po.approved event");
        assert_eq!(drafted.actor_id, "Elena Kowalski");
        assert_eq!(
            drafted.payload.get("created_by").and_then(Value::as_str),
            Some("Elena Kowalski")
        );
        assert_eq!(approved.actor_id, "David Lindstrom");
        assert_eq!(
            approved.payload.get("approved_by").and_then(Value::as_str),
            Some("David Lindstrom")
        );
    }

    #[test]
    fn enterprise_mfg_seed_populates_commercial_configurator_price_lists_quote_and_contacts() {
        use bomcad_erp_core::Role;
        use bomcad_master::ListQuery;
        use bomcad_sales::orders_service::SalesOrdersCaller;
        use bomcad_sales::orders_service::quotes::{
            ListSalesQuotesQuery, QuotePdfQuery, list_quotes, render_quote_pdf_bytes,
        };
        use bomcad_sales::workbench::{
            ConfigureVariantRequest, WorkbenchCaller, configure_variant, get_custom_family,
            list_custom_families, list_price_lists,
        };

        let tmp = tempfile::tempdir().expect("tempdir");
        let tenant_dir = tmp.path().join("midwest-commercial");
        fs::create_dir_all(&tenant_dir).expect("tenant dir");
        let db = Arc::new(TenantDb::open(tenant_dir.join("workspace.sqlite")).expect("tenant db"));
        let spec = resolve_sample_spec("enterprise_mfg").expect("spec");
        let today = Utc::now().date_naive();
        seed_sample_workspace_db(
            spec, "midwest-commercial", &tenant_dir, &db, spec.default_legal_name,
            "owner-1", "Kelly Engineer", Some(today),
        ).expect("seed enterprise_mfg");

        let company = CompanyCode::new("MH01");
        let cad = db.list_tenant_files(&company, Some("MHC-VALVE-ASSY")).expect("list files")
            .into_iter().find(|f| f.filename == "mhc-valve-assy.mesh").expect("seeded valve mesh");
        let shari = Actor {
            id: "shari-sales".into(),
            display_name: "Shari Sales".into(),
            roles: vec![Role::SalesRep],
            allowed_companies: vec![company.clone()],
            allowed_plants: Vec::new(),
        };
        let wb_caller = WorkbenchCaller { actor: &shari, display_name: "Shari Sales", is_agent: false };
        let orders_caller = SalesOrdersCaller { actor: &shari, is_agent: false };

        let families = list_custom_families(db.as_ref(), &wb_caller, Some("MH01")).expect("list families");
        assert!(families["count"].as_u64().unwrap_or(0) >= 1);
        let fam_detail = get_custom_family(db.as_ref(), "midwest-commercial", &wb_caller, "MHC-VLV-CFG", Some("MH01"))
            .expect("get MHC-VLV-CFG");
        assert_eq!(fam_detail["cad_file_id"].as_str(), Some(cad.file_id.as_str()));

        let configured = configure_variant(
            db.as_ref(), "midwest-commercial", &tenant_dir, &wb_caller,
            ConfigureVariantRequest {
                company: Some("MH01".into()),
                family_id: "MHC-VLV-CFG".into(),
                selections: None,
                options: None,
                qty: Some(dec("10")),
                customer_id: Some("C-NORTHSTAR".into()),
            },
        ).expect("configure MHC-VLV-CFG");
        assert_eq!(configured["status"], "verified");
        assert_eq!(configured["cad_file_id"].as_str(), Some(cad.file_id.as_str()));
        assert_eq!(configured["price_list_id"], "PL-MH-OEM-2026");
        assert_eq!(configured["applied_discount_pct"], "5");
        assert!(configured["bom_lines"].as_array().is_some_and(|l| l.len() == 3));

        let invalid = configure_variant(
            db.as_ref(), "midwest-commercial", &tenant_dir, &wb_caller,
            ConfigureVariantRequest {
                company: Some("MH01".into()),
                family_id: "MHC-VLV-CFG".into(),
                selections: Some(BTreeMap::from([
                    ("max_pressure_bar".into(), json!(350)),
                    ("seal_kit".into(), json!("Buna-N")),
                ])),
                options: None,
                qty: Some(Decimal::ONE),
                customer_id: None,
            },
        ).expect("evaluate invalid pressure/seal combo");
        assert_eq!(invalid["status"], "invalid_constraints");

        let lists = list_price_lists(db.as_ref(), &wb_caller, Some("MH01")).expect("price lists");
        assert!(lists["count"].as_u64().unwrap_or(0) >= 2);
        let catalog = SalesMasterCatalog::rebuild_from_store(db.as_ref(), Some(&company)).expect("catalog");
        let oem_pl = catalog.price_lists.get("PL-MH-OEM-2026").expect("OEM price list");
        assert!(oem_pl.is_effective_on(today) && oem_pl.entries.contains_key(&PartId::new("MHC-VALVE-ASSY")));
        assert!(catalog.price_lists.get("PL-MH-DIST-2026").is_some_and(|p| p.is_effective_on(today)));

        let quotes_out = list_quotes(
            db.as_ref(), orders_caller,
            ListSalesQuotesQuery { company: Some("MH01".into()), ..Default::default() },
        ).expect("list quotes");
        let quotes = quotes_out.data["quotes"].as_array().expect("quotes array");
        let q = quotes.iter().find(|q| q["id"] == "QT-MH-2026-01").expect("sample quote");
        assert_eq!(q["lifecycle_status"], "sent");
        let valid_until = NaiveDate::parse_from_str(q["valid_until"].as_str().expect("valid_until"), "%Y-%m-%d").expect("date");
        assert!(valid_until > today);
        let (pdf_bytes, _) = render_quote_pdf_bytes(
            db.as_ref(), orders_caller, "QT-MH-2026-01", QuotePdfQuery { company: Some("MH01".into()), ..Default::default() },
        ).expect("render sample quote PDF");
        assert!(pdf_bytes.starts_with(b"%PDF-"));

        let customers = db
            .with_reader(|conn| MasterStore::list::<CustomerRecord>(conn, &ListQuery { company: Some("MH01".into()), ..Default::default() }))
            .expect("list customers").items;
        let total_contacts: usize = customers.iter().map(|c| c.data.contacts.len()).sum();
        assert!(total_contacts >= 4);
        assert!(customers.iter().flat_map(|c| &c.data.contacts).all(|ct| {
            !ct.name.is_empty()
                && ct.role.as_deref().is_some_and(|r| !r.is_empty())
                && ct.email.as_deref().is_some_and(|e| e.contains('@') && !e.contains("example.com"))
                && ct.phone.as_deref().is_some_and(|p| !p.is_empty())
        }));
    }
}
