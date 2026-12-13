import Design
import Engine
import Foundation
import SwiftUI
import Testing

@testable import Places

// MARK: - Strict Typed Decoding Fixtures

private let overviewFixture = #"""
{
  "ok": true,
  "result": {
    "workspace": "/tmp/volttrack",
    "workspace_name": "VoltTrack Motion Systems",
    "mode": "enterprise_server",
    "fiscal_year": 2026,
    "event_count": 428,
    "companies": [
      {
        "code": "US01",
        "legal_name": "VoltTrack Motion Systems Inc.",
        "country_iso2": "US",
        "functional_currency": "USD",
        "erp_origin": "sap_s4hana",
        "stock_value": "7600.00",
        "gl_inventory_value": "7600.00",
        "gl_variance": "0.00",
        "is_reconciled": true,
        "event_count": 210,
        "active_positions": 14
      },
      {
        "code": "DE01",
        "legal_name": "VoltTrack Antriebstechnik GmbH",
        "country_iso2": "DE",
        "functional_currency": "EUR",
        "erp_origin": "sap_s4hana",
        "stock_value": "3000.00",
        "gl_inventory_value": "3000.00",
        "gl_variance": "0.00",
        "is_reconciled": true,
        "event_count": 118,
        "active_positions": 8
      }
    ],
    "plants": [
      {"id": "US-01", "company": "US01", "name": "Chicago Main Plant", "city": "Chicago", "country_iso2": "US"},
      {"id": "DE-01", "company": "DE01", "name": "Stuttgart Drives", "city": "Stuttgart", "country_iso2": "DE"}
    ],
    "stock_valuation_by_currency": {"USD": "7600.00", "EUR": "3000.00"},
    "all_ledgers_reconciled": true,
    "consolidation": {
      "reporting_currency": "USD",
      "from": "2026-01-01",
      "to": "2026-12-31",
      "is_balanced": true,
      "balance_difference": "0.00",
      "total_revenue": "125000.00",
      "net_income": "31200.00",
      "total_assets": "210000.00",
      "total_liabilities": "84000.00",
      "total_equity": "126000.00",
      "cta_total": "142.50",
      "eliminations_count": 2,
      "unmatched_intercompany_count": 0,
      "entities": [
        {
          "company": "US01",
          "functional_currency": "USD",
          "average_fx_rate": "1",
          "closing_fx_rate": "1",
          "translated_net_income": "20000.00",
          "translated_assets": "140000.00",
          "translated_liabilities": "50000.00",
          "cta_adjustment": "0.00"
        }
      ]
    },
    "mrp": {
      "planning_date": "2026-04-01",
      "planned_orders_count": 6,
      "exceptions_count": 2,
      "expedite_count": 1,
      "defer_count": 0,
      "shortage_count": 1,
      "past_due_count": 0,
      "total_planned_spend": "14200.00",
      "overloaded_work_centers": 1
    },
    "sap": {
      "source": "live_csv",
      "total_anomalies": 3,
      "critical_count": 1,
      "error_count": 1,
      "warning_count": 1,
      "rescue_plan_count": 1,
      "total_rescued_qty": "5",
      "by_category": {"blind_regional_atp_gap": 1, "gr_ir_and_inventory_gl_break": 1}
    },
    "compliance": {
      "total": 3,
      "passed": 3,
      "failed": 0,
      "by_jurisdiction": {
        "US": {"total": 1, "passed": 1},
        "DE": {"total": 1, "passed": 1},
        "MX": {"total": 1, "passed": 1}
      }
    },
    "ecm": {
      "total_ecos": 2,
      "blast_reports": 2,
      "total_financial_impact": "4850.00"
    },
    "homesodamachine": {
      "hsm_root": "/path/to/homesodamachine",
      "is_clean": true,
      "as_of": "2026-12-11",
      "parts_total": 182,
      "bom_assemblies": 14,
      "bom_edges": 220,
      "bom_max_depth": 4,
      "bom_is_acyclic": true,
      "vendors_total": 24,
      "orders_total": 96,
      "purchase_lines_total": 340,
      "purchase_spend_computed": "4210.55",
      "purchase_spend_declared": "4210.55",
      "purchase_spend_delta": "0.00",
      "currency": "USD",
      "stock_resources_total": 160,
      "labor_total_minutes": "1420.0",
      "machine_time_declared_minutes": "3600.0",
      "fitted_checks_total": 31,
      "events_ingested": 612,
      "discrepancies": []
    }
  }
}
"""#

private let ledgerFixture = #"""
{
  "ok": true,
  "result": {
    "workspace": "/tmp/volttrack",
    "mode": "enterprise_server",
    "event_count": 428,
    "all_reconciled": true,
    "companies": [
      {
        "company": "US01",
        "legal_name": "VoltTrack Motion Systems Inc.",
        "currency": "USD",
        "journal_entry_count": 4,
        "reconciliation": {
          "company": "US01",
          "subledger_stock_value": "7600.00",
          "subledger_wip_value": "0.00",
          "subledger_total_value": "7600.00",
          "gl_raw_1300": "4200.00",
          "gl_wip_1310": "0.00",
          "gl_fg_1320": "0.00",
          "gl_q_stock_1330": "3400.00",
          "gl_quarantine_1340": "0.00",
          "gl_in_transit_1390": "0.00",
          "gl_inventory_total": "7600.00",
          "difference": "0.00",
          "is_reconciled": true
        },
        "bucket_totals": {
          "unrestricted_qty": "10",
          "reserved_qty": "0",
          "available_qty": "14",
          "q_stock_qty": "4",
          "quarantine_qty": "0",
          "in_transit_qty": "0",
          "blocked_qty": "0"
        },
        "parts": [
          {
            "part_id": "VT-DRUM-600",
            "unit": "EA",
            "unrestricted": "10",
            "reserved": "0",
            "available": "10",
            "q_stock": "0",
            "quarantine": "0",
            "in_transit": "0",
            "blocked": "0",
            "total_on_hand": "10",
            "fifo_layer_value": "4200.00",
            "total_value": "4200.00"
          }
        ],
        "positions": [
          {
            "part_id": "VT-DRUM-600",
            "plant": "US-01",
            "storage_location": "RAW",
            "bucket": "unrestricted",
            "wbs_id": null,
            "lot_id": null,
            "serial_no": null,
            "on_hand": "10",
            "reserved": "0",
            "available": "10",
            "unit": "EA",
            "valuation_method": "fifo",
            "total_value": "4200.00",
            "average_unit_cost": "420.00",
            "currency": "USD",
            "fifo_layers_count": 1
          }
        ]
      }
    ]
  }
}
"""#

private let mrpFixture = #"""
{
  "ok": true,
  "result": {
    "workspace": "/tmp/volttrack",
    "has_mrp_data": true,
    "planning_date": "2026-04-01",
    "total_planned_spend": "12600.00",
    "planned_orders": [
      {
        "id": "PLO-0001",
        "part_id": "VT-REEL-600",
        "plant": "US-01",
        "kind": "make",
        "source_plant": null,
        "llc": 0,
        "start_date": "2026-04-09",
        "due_date": "2026-04-14",
        "qty": "5",
        "estimated_cost": "11000.00"
      }
    ],
    "exceptions": [
      {
        "part_id": "VT-DRUM-600",
        "kind": "expedite",
        "reference_id": "PO-LATE-01",
        "date": "2026-04-24",
        "recommended_date": "2026-04-09",
        "qty": "5",
        "message": "Expedite PO-LATE-01 from 2026-04-24 to 2026-04-09"
      }
    ],
    "md04_lists": [
      {
        "part_id": "VT-REEL-600",
        "plant": "US-01",
        "llc": 0,
        "safety_stock": "1",
        "rows": [
          {"date": "2026-04-01", "kind": "stock", "reference_id": "STOCK", "change_qty": "0", "available_qty": "0", "exception_kinds": []},
          {"date": "2026-04-14", "kind": "sales_order", "reference_id": "SO-2026-010", "change_qty": "-4", "available_qty": "-4", "exception_kinds": ["shortage"]},
          {"date": "2026-04-14", "kind": "planned_make", "reference_id": "PLO-0001", "change_qty": "5", "available_qty": "1", "exception_kinds": []}
        ]
      }
    ],
    "work_center_loads": [
      {
        "work_center_id": "WC-ASM-01",
        "name": "Motorized Reel Assembly Bay",
        "plant": "US-01",
        "peak_finite_load_pct": "100.0",
        "peak_unconstrained_load_pct": "137.5",
        "avg_finite_utilization_pct": "84.2",
        "overloaded_days": 1,
        "daily_buckets": [
          {
            "date": "2026-04-09",
            "capacity_minutes": 480,
            "finite_loaded_minutes": "480.0",
            "unconstrained_loaded_minutes": "660.0",
            "finite_load_pct": "100.0",
            "overloaded": true
          }
        ]
      }
    ],
    "aps_exceptions": [],
    "order_ctps": [
      {
        "order_id": "PLO-0001",
        "is_firm_work_order": false,
        "part_id": "VT-REEL-600",
        "requested_due_date": "2026-04-14",
        "finite_start_date": "2026-04-09",
        "ctp_date": "2026-04-14",
        "on_time": true,
        "delay_days": 0,
        "bottleneck_work_center": "WC-ASM-01"
      }
    ]
  }
}
"""#

private let auditFixture = #"""
{
  "ok": true,
  "result": {
    "workspace": "/tmp/volttrack",
    "sap": {
      "source": "live_csv",
      "summary": {
        "total_anomalies": 2,
        "critical_count": 1,
        "error_count": 1,
        "warning_count": 0,
        "rescue_plan_count": 1,
        "total_rescued_qty": "5",
        "by_category": {
          "gr_ir_and_inventory_gl_break": 1,
          "blind_regional_atp_gap": 1
        }
      },
      "anomalies": [
        {
          "code": "ACDOCA-UNBAL",
          "severity": "critical",
          "category": "gr_ir_and_inventory_gl_break",
          "entities": ["US01"],
          "record_id": "5000001001",
          "description": "Unbalanced ACDOCA journal document 5000001001 (net 1500.00 USD).",
          "remediation": "Post balancing offset or reverse broken S/4 document.",
          "has_rescue_plan": false,
          "rescue_plan": null
        },
        {
          "code": "B1-ATP-GAP",
          "severity": "error",
          "category": "blind_regional_atp_gap",
          "entities": ["MX01", "US01"],
          "record_id": "B1-SO-9001",
          "description": "Regional B1 sales order B1-SO-9001 short 5 EA while US-01 holds 15 EA.",
          "remediation": "Execute intercompany STO transfer from US-01 to MX-01.",
          "has_rescue_plan": true,
          "rescue_plan": {
            "b1_entity": "MX01",
            "b1_plant": "MX-01",
            "b1_doc_num": "B1-SO-9001",
            "customer_code": "C-MTY-01",
            "canonical_part_id": "VT-DRUM-600",
            "b1_item_code": "MX-DRUM-600",
            "demanded_qty": "5",
            "local_available_qty": "0",
            "shortfall_qty": "5",
            "rescued_qty": "5",
            "remaining_gap_qty": "0",
            "unit": "EA",
            "legs": [
              {
                "from_company": "US01",
                "from_plant": "US-01",
                "from_storage_location": "RAW",
                "to_company": "MX01",
                "to_plant": "MX-01",
                "to_warehouse": "WH-MX",
                "canonical_part_id": "VT-DRUM-600",
                "b1_item_code": "MX-DRUM-600",
                "transfer_qty": "5",
                "unit": "EA",
                "estimated_lead_days": 5
              }
            ]
          }
        }
      ],
      "rescue_plans": []
    },
    "compliance": {
      "total_count": 3,
      "passed_count": 3,
      "failed_count": 0,
      "artifacts": [
        {
          "id": "de-xrechnung-001.xml",
          "jurisdiction": "DE",
          "format": "XRechnung 3.0 (UBL 2.1)",
          "filename": "de-xrechnung-001.xml",
          "path": "/tmp/volttrack/compliance/de-xrechnung-001.xml",
          "company": "DE01",
          "invoice_id": "INV-DE-2026-001",
          "fiscal_uuid": null,
          "valid": true,
          "validator": "xmllint-xsd+schematron:UBL-Invoice-2.1.xsd",
          "errors": [],
          "warnings": [],
          "summary": "Validated clean by xmllint"
        },
        {
          "id": "mx-cfdi-001.xml",
          "jurisdiction": "MX",
          "format": "SAT CFDI 4.0 XML",
          "filename": "mx-cfdi-001.xml",
          "path": "/tmp/volttrack/compliance/mx-cfdi-001.xml",
          "company": "MX01",
          "invoice_id": "INV-MX-2026-001",
          "fiscal_uuid": "A1B2C3D4-E5F6-4789-ABCD-0123456789AB",
          "valid": true,
          "validator": "xmllint-xsd:cfdv40.xsd+TimbreFiscalDigitalv11.xsd+openssl-rsa-sha256",
          "errors": [],
          "warnings": [],
          "summary": "Validated clean by SAT XSD + OpenSSL RSA-SHA256"
        },
        {
          "id": "us-sales-tax-001.json",
          "jurisdiction": "US",
          "format": "US Sales Tax Invoice JSON",
          "filename": "us-sales-tax-001.json",
          "path": "/tmp/volttrack/compliance/us-sales-tax-001.json",
          "company": "US01",
          "invoice_id": "INV-US-2026-001",
          "fiscal_uuid": null,
          "valid": true,
          "validator": "us-sales-tax-v1",
          "errors": [],
          "warnings": [],
          "summary": "Validated clean by us-sales-tax-v1"
        }
      ]
    }
  }
}
"""#

private let configureClashFixture = #"""
{
  "ok": true,
  "result": {
    "quote_id": "01950000-0000-7000-8000-000000000001",
    "family_id": "VT-MCR",
    "family_name": "VoltTrack Motorized Cable Reel",
    "status": "blocked_by_geometry",
    "selections": {
      "drum_diameter_mm": 400,
      "motor_frame": "IEC132",
      "bracket_profile": "Compact"
    },
    "propagated": [],
    "defaulted": ["atex_zone"],
    "min_clearance_mm": -14.5,
    "max_interference_mm3": 12450.25,
    "fit_results": [
      {
        "spec_id": "VT-FIT-MOTOR-BASE",
        "name": "Drive Motor to Structural Frame Base Clearance",
        "side_a": ["drive_motor"],
        "side_b": ["frame_base"],
        "passed": false,
        "fit_state": "cuts",
        "gap_mm": -14.5,
        "interference_mm3": 12450.25,
        "target_min_gap_mm": 5.0,
        "target_max_gap_mm": null,
        "summary": "drive_motor cuts into frame_base by 14.50 mm",
        "reasons": ["Interference detected"]
      }
    ],
    "violations": [
      {
        "spec_id": "VT-FIT-MOTOR-BASE",
        "name": "Drive Motor to Structural Frame Base Clearance",
        "side_a": ["drive_motor"],
        "side_b": ["frame_base"],
        "gap_mm": -14.5,
        "interference_mm3": 12450.25,
        "fit_state": "cuts",
        "summary": "drive_motor cuts into frame_base by 14.50 mm",
        "recommendation": "Switch bracket_profile from Compact to Standard/Heavy."
      }
    ],
    "constraint_violations": [],
    "bom": [
      {
        "item_no": 10,
        "part_id": "VT-FRAME-BASE-01",
        "description": "Heavy Structural Steel Skid Frame Baseplate",
        "category": "Structural",
        "qty": "1",
        "unit": "EA",
        "unit_cost": "285.00",
        "extended_cost": "285.00",
        "currency": "USD",
        "lead_time_days": 5,
        "solid_name": "frame_base"
      }
    ],
    "routing": [
      {
        "seq": 10,
        "work_center_id": "WC-WELD-01",
        "description": "Weld base frame and pedestal",
        "setup_minutes": "45",
        "run_minutes": "90",
        "queue_minutes": "30"
      }
    ],
    "currency": "USD",
    "material_cost": "1820.00",
    "labor_cost": "340.00",
    "machine_cost": "210.00",
    "conversion_cost": "550.00",
    "unit_cost": "2370.00",
    "selling_price": "4150.00",
    "gross_margin": "1780.00",
    "margin_pct": "42.9",
    "price_breakdown": [],
    "shop_lead_days": 4,
    "procurement_lead_days": 10,
    "lead_days": 14,
    "mesh_path": "/tmp/cache/cpq/vt-mcr-deadbeef1234.mesh",
    "mesh_digest": "deadbeef1234",
    "solid_names": ["frame_base", "mounting_bracket", "reel_drum", "drive_motor", "slip_ring_housing", "cable_pack"]
  }
}
"""#

private let copilotsFixture = #"""
{
  "ok": true,
  "result": {
    "workspace": "/tmp/volttrack",
    "source": "event_store",
    "rbac": {
      "agent_can_propose": true,
      "agent_can_approve": false,
      "agent_can_execute": false,
      "human_approval_required": true,
      "idempotent_execution": true,
      "policy_label": "Human-in-the-Loop RBAC · Role::Agent Cannot Approve or Execute"
    },
    "summary": {
      "total": 2,
      "pending_approval": 1,
      "approved": 1,
      "executed": 0,
      "rejected": 0
    },
    "proposals": [
      {
        "id": "PROP-001",
        "copilot_kind": "shortage_reschedule",
        "company": "US01",
        "plant": "US-01",
        "title": "Expedite 5 EA VT-DRUM-600 for SO-2026-010",
        "summary": "Expedited PO closes April 14 shortage.",
        "severity": "high",
        "required_human_roles": ["buyer", "planner"],
        "proposed_by_actor": "bomcad-copilot-agent",
        "proposed_at": "2026-04-01T12:00:00Z",
        "status": "pending_approval",
        "action_kind": "draft_po",
        "decided_by": null,
        "decided_at": null,
        "decision_note": null,
        "executed_by": null,
        "executed_at": null
      },
      {
        "id": "PROP-002",
        "copilot_kind": "sap_dirty_data_repair",
        "company": "MX01",
        "plant": "MX-01",
        "title": "Rescue B1 stockout via US-01 transfer",
        "summary": "Transfer 5 EA from US-01 to Monterrey.",
        "severity": "critical",
        "required_human_roles": ["planner", "buyer"],
        "proposed_by_actor": "bomcad-copilot-agent",
        "proposed_at": "2026-04-01T12:05:00Z",
        "status": "approved",
        "action_kind": "rescue_b1_stockout",
        "decided_by": "human-planner-us",
        "decided_at": "2026-04-01T12:15:00Z",
        "decision_note": "Verified available stock in US-01",
        "executed_by": null,
        "executed_at": null
      }
    ],
    "documents": [
      {
        "kind": "po",
        "title": "Purchase Order PO-US-2026-001",
        "subtitle": "Code128B PO barcode + QR URI",
        "standard": "PDF 1.7",
        "default_filename": "po-us-2026-001.pdf",
        "existing_path": null,
        "existing_bytes": null,
        "embedded_xml_name": null,
        "reference_id": "PO-US-2026-001"
      },
      {
        "kind": "packing-slip",
        "title": "Shipment Packing Slip SHP-US-2026-001",
        "subtitle": "SSCC-18 handling units + lot/serials",
        "standard": "PDF 1.7",
        "default_filename": "packing-slip-2026-001.pdf",
        "existing_path": null,
        "existing_bytes": null,
        "embedded_xml_name": null,
        "reference_id": "SHP-US-2026-001"
      },
      {
        "kind": "commercial-invoice",
        "title": "Customs Commercial Invoice CI-DE-US-2026-001",
        "subtitle": "8-digit HS codes + Incoterms 2020",
        "standard": "PDF 1.7",
        "default_filename": "commercial-invoice-de-us-2026.pdf",
        "existing_path": null,
        "existing_bytes": null,
        "embedded_xml_name": null,
        "reference_id": "CI-DE-US-2026-001"
      },
      {
        "kind": "coc",
        "title": "Certificate of Conformance COC-VT-MCR-2026-001",
        "subtitle": "Genealogy + 3D bomcad-fit clearances",
        "standard": "PDF 1.7",
        "default_filename": "coc-vt-mcr-2026-001.pdf",
        "existing_path": null,
        "existing_bytes": null,
        "embedded_xml_name": null,
        "reference_id": "COC-VT-MCR-2026-001"
      },
      {
        "kind": "hybrid-facturx",
        "title": "Hybrid Factur-X Invoice FR-FX-2026-0001",
        "subtitle": "A4 invoice + embedded factur-x.xml",
        "standard": "PDF/A-3b (ISO 19005-3)",
        "default_filename": "hybrid-facturx-2026-001.pdf",
        "existing_path": null,
        "existing_bytes": null,
        "embedded_xml_name": "factur-x.xml",
        "reference_id": "FR-FX-2026-0001"
      },
      {
        "kind": "traveler",
        "title": "QR Shop-Floor Traveler WO-US-2026-001",
        "subtitle": "MES QR URL + Code128B WO barcode",
        "standard": "PDF 1.7",
        "default_filename": "traveler-wo-us-2026-001.pdf",
        "existing_path": null,
        "existing_bytes": null,
        "embedded_xml_name": null,
        "reference_id": "WO-US-2026-001"
      }
    ]
  }
}
"""#

private let exportPdfFixture = #"""
{
  "ok": true,
  "result": {
    "path": "/tmp/volttrack/docs/hybrid-facturx-2026-001.pdf",
    "bytes": 18420,
    "kind": "hybrid-facturx",
    "title": "PDF/A-3b Hybrid Factur-X Invoice FR-FX-2026-0001",
    "standard": "PDF/A-3b (ISO 19005-3)",
    "embedded_xml_name": "factur-x.xml"
  }
}
"""#

private func scriptedRequests(_ replies: [String: String]) -> Requests {
    Requests { op, _ in
        Data((replies[op] ?? #"{"ok":false,"error":{"code":"not_found","message":"no fixture"}}"#).utf8)
    }
}

// MARK: - Decoding & State Transition Tests

@MainActor
@Test func erpWorkbenchDecodesAllLiveEnginePayloadsAndTransitionsCleanly() async throws {
    let model = ErpWorkbenchModel(
        workspacePath: "/tmp/volttrack",
        requests: scriptedRequests([
            "erp.overview": overviewFixture,
            "erp.ledger": ledgerFixture,
            "erp.mrp": mrpFixture,
            "erp.audit": auditFixture,
            "erp.configure": configureClashFixture,
            "erp.copilots": copilotsFixture,
            "erp.export_pdf": exportPdfFixture,
        ])
    )

    #expect(ErpSection.allCases.map(\.route) == [
        "overview", "copilots", "configurator", "eto-ecm", "mrp", "ledger",
        "mes", "wms-pm", "sap-atp", "field", "finance", "compliance",
    ])
    #expect(ErpSection.allCases.filter(\.isSharedPage).map(\.title) == [
        "Engineering changes", "Shop floor", "Warehouse", "Sales & availability", "Field service",
    ])

    // 1. Overview & Entities + homesodamachine reconciliation
    await model.loadCurrentSection()
    let ov = try #require(model.overview.value)
    #expect(ov.workspaceName == "VoltTrack Motion Systems")
    #expect(ov.modeDisplayName == "Enterprise Server")
    #expect(ov.allLedgersReconciled)
    #expect(ov.consolidation?.isBalanced == true)
    #expect(ov.consolidation?.balanceDifference == "0.00")
    #expect(ov.homesodamachine?.isClean == true)
    #expect(ov.homesodamachine?.purchaseSpendDelta == "0.00")
    #expect(ov.compliance.passed == 3)

    // 2. Ledger & MRP (MD04)
    model.section = .inventory
    await model.loadCurrentSection()
    let ledger = try #require(model.ledger.value)
    #expect(ledger.allReconciled)
    #expect(model.activeCompanyLedger?.company == "US01")
    #expect(model.activeCompanyLedger?.reconciliation.difference == "0.00")
    #expect(model.activeCompanyLedger?.reconciliation.glQStock1330 == "3400.00")

    model.section = .planning
    await model.loadCurrentSection()
    let mrp = try #require(model.mrp.value)
    #expect(mrp.hasMrpData)
    #expect(model.activeMd04List?.partId == "VT-REEL-600")
    #expect(model.activeMd04List?.rows.count == 3)
    #expect(mrp.workCenterLoads.first?.overloadedDays == 1)

    // 3. SAP Shadow Audit & Statutory Compliance filtering
    model.section = .auditCompliance
    await model.loadCurrentSection()
    let audit = try #require(model.audit.value)
    #expect(audit.sap.anomalies.count == 2)
    #expect(model.filteredSapAnomalies.count == 2)
    model.auditSeverityFilter = "critical"
    #expect(model.filteredSapAnomalies.map(\.code) == ["ACDOCA-UNBAL"])
    model.auditSeverityFilter = "error"
    #expect(model.filteredSapAnomalies.first?.rescuePlan?.legs.first?.fromPlant == "US-01")
    #expect(audit.compliance.passedCount == 3)
    #expect(audit.compliance.artifacts.contains { $0.jurisdiction == "MX" && $0.fiscalUuid != nil })

    // 4. CPQ clash decoding + stage ViewSpec generation
    model.selections = ["drum_diameter_mm": .number(400), "motor_frame": .string("IEC132"), "bracket_profile": .string("Compact")]
    await model.runConfigure()
    let cfg = try #require(model.configuration?.value)
    #expect(cfg.status == .blockedByGeometry)
    #expect(cfg.minClearanceMm == -14.5)
    #expect(cfg.violations.count == 1)
    let stageView = try #require(ErpWorkbenchModel.stageViewSpec(for: cfg))
    #expect(stageView.view == "3d")
    #expect(stageView.options["file"] == .string("/tmp/cache/cpq/vt-mcr-deadbeef1234.mesh"))

    // 5. Copilots & Printable Docs section decoding + filtering + PDF/A-3b export
    model.section = .copilotsDocs
    await model.loadCurrentSection()
    let copilots = try #require(model.copilots.value)
    #expect(copilots.source == "event_store")
    #expect(copilots.rbac.humanApprovalRequired)
    #expect(!copilots.rbac.agentCanApprove)
    #expect(!copilots.rbac.agentCanExecute)
    #expect(copilots.summary.total == 2)
    #expect(copilots.summary.pendingApproval == 1)
    #expect(copilots.documents.count == 6)
    #expect(copilots.documents.first { $0.kind == "hybrid-facturx" }?.isHybridPdfA3 == true)
    model.copilotStatusFilter = "pending_approval"
    #expect(model.filteredCopilotProposals.map(\.id) == ["PROP-001"])
    model.copilotStatusFilter = "approved"
    #expect(model.filteredCopilotProposals.map(\.id) == ["PROP-002"])

    let exported = try #require(await model.exportPdf(kind: "hybrid-facturx"))
    #expect(exported.kind == "hybrid-facturx")
    #expect(exported.bytes == 18420)
    #expect(exported.embeddedXmlName == "factur-x.xml")
    #expect(model.lastExportedPdf == exported)
}

// MARK: - Live Rust FFI Round-Trip Test (Zero Mocks)

@MainActor
@Test func erpWorkbenchRunsLiveRustFfiCpqVerifiedAndClashBlocking() async throws {
    let tmp = FileManager.default.temporaryDirectory.appending(path: "bomcad-swift-erp-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: tmp, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmp) }

    let engine = try Engine(cacheDirectory: tmp)
    let exampleDir = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .appending(path: "../../../examples/pump-mount")
        .standardizedFileURL.path

    let model = ErpWorkbenchModel(workspacePath: exampleDir, requests: .engine(engine))

    // Live erp.overview through C ABI against examples/pump-mount
    await model.loadOverview()
    let ov = try #require(model.overview.value)
    #expect(ov.mode == "project_cad")

    // Live erp.families + erp.configure through C ABI (VT-MCR Verified preset)
    await model.loadFamiliesIfNeeded()
    let families = try #require(model.families.value)
    #expect(families.map(\.familyId) == ["VT-MCR", "HSM-CFG"])

    let verified = try #require(model.configuration?.value)
    #expect(verified.status == .verified)
    #expect((verified.minClearanceMm ?? -1) > 0)
    let verifiedMesh = try #require(verified.meshPath)
    #expect(FileManager.default.fileExists(atPath: verifiedMesh))

    // Switch to VT-MCR 3D Clash preset -> live bomcad-fit blocks quote!
    let clashPreset = try #require(families[0].presets.first { $0.id == "vt-clash" })
    await model.applyPreset(clashPreset)
    let blocked = try #require(model.configuration?.value)
    #expect(blocked.status == .blockedByGeometry)
    #expect(!blocked.violations.isEmpty)
    let clashMesh = try #require(blocked.meshPath)
    #expect(FileManager.default.fileExists(atPath: clashMesh))

    // Switch family to HSM-CFG and prove Verified vs 280mm Clash live!
    await model.selectFamily("HSM-CFG")
    #expect(model.configuration?.value?.status == .verified)
    let hsmClash = try #require(families[1].presets.first { $0.id == "hsm-clash" })
    await model.applyPreset(hsmClash)
    #expect(model.configuration?.value?.status == .blockedByGeometry)
}

@MainActor
@Test func erpWorkbenchExecutesAllFiveLiveFfiOpsEndToEnd() async throws {
    let tmp = FileManager.default.temporaryDirectory.appending(path: "bomcad-swift-erp-all5-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: tmp, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmp) }

    let engine = try Engine(cacheDirectory: tmp)
    let volttrackPath = ProcessInfo.processInfo.environment["BOMCAD_VOLTTRACK_WORKSPACE"] ?? ""
    let hasVolttrack = !volttrackPath.isEmpty
        && FileManager.default.fileExists(atPath: volttrackPath + "/server.sqlite")
    let workspace = hasVolttrack
        ? volttrackPath
        : URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appending(path: "../../../examples/pump-mount")
            .standardizedFileURL.path

    let model = ErpWorkbenchModel(workspacePath: workspace, requests: .engine(engine))

    await model.loadOverview()
    let ov = try #require(model.overview.value)
    #expect(ov.allLedgersReconciled)

    await model.loadLedger()
    let ledger = try #require(model.ledger.value)
    #expect(ledger.allReconciled)

    await model.loadMrp()
    let mrp = try #require(model.mrp.value)

    await model.loadFamiliesIfNeeded()
    let cfg = try #require(model.configuration?.value)
    #expect(cfg.status == .verified)
    #expect(!cfg.bom.isEmpty)
    #expect(!cfg.fitResults.isEmpty)

    await model.loadAudit()
    let audit = try #require(model.audit.value)
    #expect(audit.compliance.failedCount == 0)
    #expect(audit.compliance.jurisdictionsSupported == ["US", "DE", "MX", "FR", "IT", "BR", "IN"])

    // Live erp.copilots + erp.export_pdf (real PDF/A-3b Hybrid Factur-X + QR Traveler) via C ABI!
    await model.loadCopilots()
    let copilots = try #require(model.copilots.value)
    #expect(copilots.rbac.humanApprovalRequired)
    #expect(!copilots.rbac.agentCanApprove)
    #expect(!copilots.rbac.agentCanExecute)
    #expect(copilots.documents.map(\.kind) == ["po", "packing-slip", "commercial-invoice", "coc", "hybrid-facturx", "traveler"])

    let hybridOut = tmp.appending(path: "swift-hybrid-facturx.pdf").path
    let hybridExport = try #require(await model.exportPdf(kind: "hybrid-facturx", outPath: hybridOut))
    #expect(hybridExport.kind == "hybrid-facturx")
    #expect(hybridExport.bytes > 1500)
    #expect(hybridExport.embeddedXmlName == "factur-x.xml")
    #expect(FileManager.default.fileExists(atPath: hybridExport.path))
    let hybridBytes = try Data(contentsOf: URL(fileURLWithPath: hybridExport.path))
    #expect(hybridBytes.starts(with: Data("%PDF-1.".utf8)))

    let travelerOut = tmp.appending(path: "swift-traveler.pdf").path
    let travelerExport = try #require(await model.exportPdf(kind: "traveler", outPath: travelerOut))
    #expect(travelerExport.kind == "traveler")
    #expect(travelerExport.bytes > 1500)
    #expect(FileManager.default.fileExists(atPath: travelerExport.path))

    if hasVolttrack {
        #expect(ov.mode == "enterprise_server")
        #expect(Set(ov.companies.map(\.code)) == ["US01", "DE01", "MX01"])
        #expect(ov.consolidation?.isBalanced == true)
        #expect(ov.consolidation?.balanceDifference == "0.00")
        let hsmRootEnv = ProcessInfo.processInfo.environment["BOMCAD_HSM_ROOT"]?
            .trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if !hsmRootEnv.isEmpty {
            #expect(ov.homesodamachine != nil)
        }
        if let hsm = ov.homesodamachine {
            #expect(hsm.isClean == true)
            #expect(hsm.purchaseSpendDelta == "0.00")
        }
        #expect(mrp.hasMrpData)
        #expect(!mrp.md04Lists.isEmpty)
        #expect(audit.sap.summary.totalAnomalies > 0)
        #expect(audit.sap.summary.rescuePlanCount >= 1)
        #expect(audit.compliance.passedCount > 0)
    }
}

// MARK: - Cycle 1 Native macOS UX Redesign Tests

@MainActor
@Test func erpWorkbenchCycle1FormattersAndInteractiveFilters() async throws {
    // 1. FX rate 4-decimal formatting (never wraps long floats like 0.05376344086)
    #expect(formatFxRate("0.05376344086") == "0.0538")
    #expect(formatFxRate("1.125") == "1.1250")
    #expect(formatFxRate("1") == "1.0000")
    #expect(formatFxRate("1.10459945") == "1.1046")
    #expect(formatFxRate("0.05553016") == "0.0555")

    // 2. Consistent grouped currency formatting (2 fractional digits + "," separators)
    #expect(fmtGroupedMoney("17960.00", currency: "EUR") == "17,960.00 EUR")
    #expect(fmtGroupedMoney("12116.00") == "12,116.00")
    #expect(fmtGroupedMoney("99500.00") == "99,500.00")
    #expect(fmtGroupedMoney("0.00") == "0.00")
    #expect(fmtGroupedMoney("-1830.17", currency: "USD") == "-1,830.17 USD")
    #expect(fmtGroupedMoney("4200") == "4,200.00")

    // 3. Stock bucket badge labels & semantic tints
    let unres = formatStockBucket("unrestricted")
    #expect(unres.label == "Unrestricted")
    #expect(unres.tint == Palette.pass)
    let qStock = formatStockBucket("q_stock")
    #expect(qStock.label == "Q-Stock")
    #expect(qStock.tint == Palette.marine)
    let projectQ = formatStockBucket("project_q_stock:WBS-ETO-01")
    #expect(projectQ.label == "Q-Stock")
    #expect(projectQ.wbs == "WBS-ETO-01")
    let quar = formatStockBucket("quarantine")
    #expect(quar.label == "Quarantine")
    #expect(quar.tint == Palette.fail)
    let transit = formatStockBucket("in_transit")
    #expect(transit.label == "In-Transit")
    #expect(transit.tint == Palette.warning)

    // 4. APS work-center load bar tinting (< 90% teal, >= 90% amber/orange, overloaded red)
    #expect(workCenterLoadTint(peakFiniteLoadPct: "82.3", overloadedDays: 0) == Palette.marine)
    #expect(workCenterLoadTint(peakFiniteLoadPct: "89.9", overloadedDays: 0) == Palette.marine)
    #expect(workCenterLoadTint(peakFiniteLoadPct: "90.0", overloadedDays: 0) == Palette.warning)
    #expect(workCenterLoadTint(peakFiniteLoadPct: "100.0", overloadedDays: 0) == Palette.warning)
    #expect(workCenterLoadTint(peakFiniteLoadPct: "100.0", overloadedDays: 1) == Palette.fail)

    // 5. Statutory compliance raw slug display titles
    #expect(formatComplianceDisplayTitle("br-nfe-4.00-proc-xml") == "Brazil SEFAZ NF-e 4.00 XML")
    #expect(formatComplianceDisplayTitle("in-gst-einvoice-1.1-irp-signed-json") == "India NIC GST e-Invoice v1.1 JSON")
    #expect(formatComplianceDisplayTitle("eu-vat-oss-2.0-xml") == "EU VAT Oss 2.0 XML")
    #expect(formatComplianceDisplayTitle("XRechnung 3.0 (UBL 2.1)") == "XRechnung 3.0 (UBL 2.1)")

    // 6. Interactive country filter on ErpWorkbenchModel
    let model = ErpWorkbenchModel(
        workspacePath: "/tmp/volttrack",
        requests: scriptedRequests([
            "erp.audit": auditFixture,
            "erp.copilots": copilotsFixture,
        ])
    )
    await model.loadAudit()
    #expect(model.complianceCountryFilter == "ALL")
    #expect(model.filteredComplianceArtifacts.count == 3)
    model.selectComplianceCountry("MX")
    #expect(model.complianceCountryFilter == "MX")
    #expect(model.filteredComplianceArtifacts.map(\.jurisdiction) == ["MX"])
    model.selectComplianceCountry("MX") // clicking active country toggles back to ALL
    #expect(model.complianceCountryFilter == "ALL")
    #expect(model.filteredComplianceArtifacts.count == 3)
    model.selectComplianceCountry("DE")
    #expect(model.filteredComplianceArtifacts.map(\.jurisdiction) == ["DE"])
    model.selectComplianceCountry("ALL")
    #expect(model.filteredComplianceArtifacts.count == 3)

    // 7. Printable PDF card title cleanup + S/N extraction onto monospace reference row
    let cocJson = #"""
    {
      "kind": "coc",
      "title": "Certificate of Conformance COC-VT-MCR-2026-001 (S/N VT-MCR-2026-0001)",
      "subtitle": "Serialized lot genealogy, live BOMCAD 3D fit clearances (mm), QA sign-off",
      "standard": "PDF 1.7",
      "default_filename": "coc-vt-mcr-2026-001.pdf",
      "existing_path": null,
      "existing_bytes": null,
      "embedded_xml_name": null,
      "reference_id": "COC-VT-MCR-2026-001"
    }
    """#
    let cocDoc = try JSONDecoder().decode(ErpCopilotsReport.PrintableDocument.self, from: Data(cocJson.utf8))
    let cocDisplay = formatPrintableDocumentDisplay(cocDoc)
    #expect(cocDisplay.title == "Certificate of Conformance (CoC)")
    #expect(cocDisplay.referenceLine == "COC-VT-MCR-2026-001 · S/N VT-MCR-2026-0001")

    await model.loadCopilots()
    let docs = try #require(model.copilots.value?.documents)
    #expect(docs.map { formatPrintableDocumentDisplay($0).title } == [
        "Purchase Order",
        "Shipment Packing Slip",
        "Customs Commercial Invoice",
        "Certificate of Conformance (CoC)",
        "Hybrid Factur-X Invoice",
        "Shop-Floor QR Traveler",
    ])

    // 8. Expandable Inspect Evidence toggle state on proposals
    #expect(model.expandedProposalIds.isEmpty)
    model.toggleProposalEvidence("PROP-001")
    #expect(model.expandedProposalIds.contains("PROP-001"))
    model.toggleProposalEvidence("PROP-001")
    #expect(!model.expandedProposalIds.contains("PROP-001"))
}

// MARK: - Wave 11 Density, Appearance & Live Wave 10 FFI Model Fixtures + Unit Tests

private let part360Fixture = #"""
{
  "ok": true,
  "result": {
    "workspace": "/tmp/volttrack",
    "part_id": "VT-DRUM-600",
    "mesh_path": null,
    "mesh_source": null,
    "parent_mesh_path": "/tmp/volttrack/cad/vt-reel-600.mesh",
    "parent_mesh_part_id": "VT-REEL-600",
    "cad_solids": ["reel_drum", "frame_base"],
    "material_master": {
      "part_id": "VT-DRUM-600",
      "description": "600mm Fabricated Steel Cable Reel Drum",
      "kind": "bought",
      "material_type": "ROH",
      "base_unit": "EA",
      "make_or_buy": "buy",
      "inventory_class": "raw",
      "valuation_method": "fifo",
      "unit_cost": "420.00",
      "currency": "USD",
      "lead_days": 10,
      "safety_stock": "2",
      "lot_sizing": "lot_for_lot",
      "gross_weight": "48.5",
      "weight_unit": "kg",
      "plants": [
        {
          "plant": "US-01",
          "company": "US01",
          "mrp_type": "PD",
          "procurement_type": "F",
          "make_or_buy": "buy",
          "lead_days": 10,
          "safety_stock": "2",
          "lot_sizing": "lot_for_lot",
          "unit_cost": "420.00",
          "source": "mrp_and_sap_marc"
        }
      ],
      "sap_b1_mappings": [
        {
          "company": "MX01",
          "plant": "MX-01",
          "item_code": "MX-DRUM-600",
          "item_name": "Tambor Acero 600mm",
          "corp_matnr": "VT-DRUM-600",
          "inventory_uom": "EA",
          "buy_uom": "EA",
          "avg_price": "7980.00",
          "b1_on_hand": "0"
        }
      ],
      "approved_vendors": [
        {
          "vendor_id": "V-MIDWEST",
          "vendor_name": "Midwest Heavy Fab LLC",
          "vendor_part_number": "MWF-DRUM-600",
          "unit_price": "420.00",
          "currency": "USD",
          "lead_days": 10,
          "po_reference": "PO-US-2026-001",
          "source": "purchase_order"
        }
      ],
      "routings": [],
      "ecos": [
        {
          "eco_id": "ECO-2026-014",
          "company": "US01",
          "plant": "US-01",
          "part_id": "VT-REEL-600",
          "from_rev": "A",
          "to_rev": "B",
          "title": "Reinforce flange weld gussets",
          "status": "approved",
          "effective_date": "2026-05-01"
        }
      ]
    },
    "bom": {
      "parent_part_id": "VT-DRUM-600",
      "component_count": 1,
      "rolled_up_material_cost": "185.00",
      "components": [
        {
          "child_part_id": "STEEL-PLATE-6MM",
          "description": "A36 6mm Structural Steel Plate",
          "qty_per": "1",
          "unit": "EA",
          "scrap_rate": "0.05",
          "make_or_buy": "buy",
          "unit_cost": "176.19",
          "extended_cost": "185.00",
          "on_hand_qty": "24",
          "available_qty": "20",
          "source": "mrp_bom"
        }
      ]
    },
    "where_used": [
      {
        "parent_part_id": "VT-REEL-600",
        "parent_description": "VoltTrack 600mm Motorized Cable Reel",
        "via_child_part_id": "VT-DRUM-600",
        "level": 1,
        "qty_per": "1",
        "unit": "EA",
        "scrap_rate": "0",
        "source": "mrp_bom"
      }
    ],
    "stock": {
      "total_on_hand": "10",
      "total_reserved": "0",
      "total_available": "10",
      "total_unrestricted": "10",
      "total_q_stock": "0",
      "total_quarantine": "0",
      "total_in_transit": "0",
      "total_blocked": "0",
      "fifo_layer_count": 1,
      "valuation_by_currency": { "USD": "4200.00" },
      "by_company": [
        {
          "company": "US01",
          "legal_name": "VoltTrack Motion Systems Inc.",
          "currency": "USD",
          "unrestricted": "10",
          "reserved": "0",
          "available": "10",
          "q_stock": "0",
          "quarantine": "0",
          "in_transit": "0",
          "blocked": "0",
          "total_on_hand": "10",
          "fifo_layer_value": "4200.00",
          "total_value": "4200.00"
        }
      ],
      "positions": [
        {
          "company": "US01",
          "plant": "US-01",
          "storage_location": "RAW",
          "bucket": "unrestricted",
          "wbs_id": null,
          "lot_id": "LOT-2026-01",
          "serial_no": null,
          "on_hand": "10",
          "reserved": "0",
          "available": "10",
          "unit": "EA",
          "inventory_class": "raw",
          "valuation_method": "fifo",
          "gl_account": "1300",
          "total_value": "4200.00",
          "average_unit_cost": "420.00",
          "currency": "USD",
          "fifo_layers_count": 1,
          "fifo_layers": [
            {
              "company": "US01",
              "plant": "US-01",
              "storage_location": "RAW",
              "bucket": "unrestricted",
              "layer_id": "FIFO-0001",
              "received_at": "2026-02-15T10:00:00Z",
              "source_event_id": "ev-001",
              "lot_id": "LOT-2026-01",
              "serial_no": null,
              "unit_cost": "420.00",
              "remaining_qty": "10",
              "remaining_value": "4200.00",
              "currency": "USD"
            }
          ]
        }
      ],
      "fifo_layers": [
        {
          "company": "US01",
          "plant": "US-01",
          "storage_location": "RAW",
          "bucket": "unrestricted",
          "layer_id": "FIFO-0001",
          "received_at": "2026-02-15T10:00:00Z",
          "source_event_id": "ev-001",
          "lot_id": "LOT-2026-01",
          "serial_no": null,
          "unit_cost": "420.00",
          "remaining_qty": "10",
          "remaining_value": "4200.00",
          "currency": "USD"
        }
      ],
      "recent_movements": [
        {
          "event_seq": 42,
          "event_id": "ev-001",
          "event_type": "stock.goods_receipt",
          "company": "US01",
          "plant": "US-01",
          "posting_date": "2026-02-15",
          "movement_type": "goodsreceiptpo",
          "sap_code": "101",
          "qty": "10",
          "unit": "EA",
          "total_value": "4200.00",
          "currency": "USD",
          "reference": "GR-PO-US-2026-001",
          "order_id": "PO-US-2026-001",
          "lot_id": "LOT-2026-01",
          "serial_no": null,
          "is_reversed": false
        }
      ]
    },
    "open_purchase_orders": [
      {
        "po_id": "PO-LATE-01",
        "company": "US01",
        "plant": "US-01",
        "vendor_id": "V-MIDWEST",
        "vendor_name": "Midwest Heavy Fab LLC",
        "status": "approved",
        "line_no": 1,
        "ordered_qty": "5",
        "received_qty": "0",
        "open_qty": "5",
        "unit": "EA",
        "unit_price": "420.00",
        "currency": "USD",
        "expected_delivery": "2026-04-24",
        "wbs_id": null,
        "source": "purchase_order"
      }
    ],
    "open_work_orders": [],
    "open_sales_orders": [],
    "documents_summary": {
      "open_po_count": 1,
      "total_po_count": 2,
      "open_po_qty": "5",
      "open_wo_count": 0,
      "total_wo_count": 0,
      "open_wo_qty": "0",
      "open_so_count": 0,
      "total_so_count": 0,
      "open_so_qty": "0"
    },
    "md04": {
      "has_mrp_data": true,
      "planning_date": "2026-04-01",
      "plant": "US-01",
      "llc": 1,
      "safety_stock": "2",
      "starting_stock": "10",
      "projected_ending_available": "15",
      "min_available_qty": "10",
      "total_demand_qty": "0",
      "total_supply_qty": "5",
      "planned_orders_count": 0,
      "exceptions_count": 1,
      "planned_orders": [],
      "exceptions": [
        {
          "part_id": "VT-DRUM-600",
          "kind": "expedite",
          "reference_id": "PO-LATE-01",
          "date": "2026-04-24",
          "recommended_date": "2026-04-09",
          "qty": "5",
          "message": "Expedite PO-LATE-01"
        }
      ],
      "rows": [
        {
          "plant": "US-01",
          "date": "2026-04-01",
          "kind": "stock",
          "reference_id": "STOCK",
          "change_qty": "10",
          "available_qty": "10",
          "exception_kinds": []
        },
        {
          "plant": "US-01",
          "date": "2026-04-24",
          "kind": "po_receipt",
          "reference_id": "PO-LATE-01",
          "change_qty": "5",
          "available_qty": "15",
          "exception_kinds": ["expedite"]
        }
      ],
      "lists": [],
      "order_ctps": []
    },
    "sap_anomalies": [],
    "sap_anomalies_count": 0
  }
}
"""#

private let journalFixture = #"""
{
  "ok": true,
  "result": {
    "workspace": "/tmp/volttrack",
    "mode": "enterprise_server",
    "fiscal_year": 2026,
    "filters": {
      "company": null,
      "account": null,
      "period": null,
      "q": null,
      "limit": 250
    },
    "summary": {
      "total_entries_in_store": 2,
      "matched_entries": 2,
      "returned_entries": 2,
      "truncated": false,
      "total_lines": 4,
      "all_balanced": true,
      "unbalanced_entries": 0,
      "totals_by_currency": {
        "USD": { "debits": "4200.00", "credits": "4200.00", "difference": "0.00", "balanced": true },
        "EUR": { "debits": "3000.00", "credits": "3000.00", "difference": "0.00", "balanced": true }
      },
      "total_functional_debits": "7200.00",
      "total_functional_credits": "7200.00",
      "difference": "0.00"
    },
    "entries": [
      {
        "id": "JE-US01-0001",
        "event_seq": 101,
        "event_id": "ev-je-101",
        "event_type": "journal.posted",
        "company": "US01",
        "posting_date": "2026-02-15",
        "document_date": "2026-02-15",
        "period": "2026-02",
        "fiscal_year": 2026,
        "period_no": 2,
        "reference": "GR-PO-US-2026-001",
        "posted_by": "bomcad-ledger",
        "source_event_id": "ev-001",
        "reverses_entry_id": null,
        "is_reversal": false,
        "currency": "USD",
        "functional_currency": "USD",
        "total_debit": "4200.00",
        "total_credit": "4200.00",
        "total_functional_debit": "4200.00",
        "total_functional_credit": "4200.00",
        "is_balanced": true,
        "line_count": 2,
        "lines": [
          {
            "line_no": 1,
            "account": "1300",
            "account_name": "Raw Material Inventory",
            "account_type": "asset",
            "side": "debit",
            "debit": "4200.00",
            "credit": "0.00",
            "currency": "USD",
            "functional_debit": "4200.00",
            "functional_credit": "0.00",
            "functional_currency": "USD",
            "cost_center": null,
            "wbs": null,
            "partner_company": null,
            "part_id": "VT-DRUM-600",
            "lot_id": "LOT-2026-01",
            "memo": "GR 10 EA VT-DRUM-600"
          },
          {
            "line_no": 2,
            "account": "2110",
            "account_name": "GR/IR Clearing",
            "account_type": "liability",
            "side": "credit",
            "debit": "0.00",
            "credit": "4200.00",
            "currency": "USD",
            "functional_debit": "0.00",
            "functional_credit": "4200.00",
            "functional_currency": "USD",
            "cost_center": null,
            "wbs": null,
            "partner_company": null,
            "part_id": "VT-DRUM-600",
            "lot_id": null,
            "memo": "GR/IR accrual PO-US-2026-001"
          }
        ]
      },
      {
        "id": "JE-DE01-0001",
        "event_seq": 102,
        "event_id": "ev-je-102",
        "event_type": "journal.posted",
        "company": "DE01",
        "posting_date": "2026-03-10",
        "document_date": "2026-03-10",
        "period": "2026-03",
        "fiscal_year": 2026,
        "period_no": 3,
        "reference": "GR-PO-DE-2026-004",
        "posted_by": "bomcad-ledger",
        "source_event_id": "ev-002",
        "reverses_entry_id": null,
        "is_reversal": false,
        "currency": "EUR",
        "functional_currency": "EUR",
        "total_debit": "3000.00",
        "total_credit": "3000.00",
        "total_functional_debit": "3000.00",
        "total_functional_credit": "3000.00",
        "is_balanced": true,
        "line_count": 2,
        "lines": [
          {
            "line_no": 1,
            "account": "1300",
            "account_name": "Raw Material Inventory",
            "account_type": "asset",
            "side": "debit",
            "debit": "3000.00",
            "credit": "0.00",
            "currency": "EUR",
            "functional_debit": "3000.00",
            "functional_credit": "0.00",
            "functional_currency": "EUR",
            "cost_center": "CC-DE-OPS",
            "wbs": null,
            "partner_company": null,
            "part_id": "VT-MOTOR-IEC100",
            "lot_id": null,
            "memo": "GR IEC100 motor"
          },
          {
            "line_no": 2,
            "account": "2110",
            "account_name": "GR/IR Clearing",
            "account_type": "liability",
            "side": "credit",
            "debit": "0.00",
            "credit": "3000.00",
            "currency": "EUR",
            "functional_debit": "0.00",
            "functional_credit": "3000.00",
            "functional_currency": "EUR",
            "cost_center": null,
            "wbs": null,
            "partner_company": null,
            "part_id": null,
            "lot_id": null,
            "memo": "GR/IR offset"
          }
        ]
      }
    ],
    "ob52": {
      "fiscal_year": 2026,
      "next_fiscal_year": 2027,
      "periods": ["2026-01", "2026-02", "2026-03", "2027-01"],
      "companies": [
        {
          "company": "US01",
          "legal_name": "VoltTrack Motion Systems Inc.",
          "functional_currency": "USD",
          "fy_closed_count": 12,
          "fy_soft_closed_count": 0,
          "fy_open_count": 0,
          "next_fy_p01_status": "open",
          "periods": [
            { "period": "2026-01", "fiscal_year": 2026, "period_no": 1, "label": "P01", "status": "closed", "posting_allowed": false, "entry_count": 0, "closed_by": "controller-us", "closed_at": "2026-02-02T00:00:00Z" },
            { "period": "2026-02", "fiscal_year": 2026, "period_no": 2, "label": "P02", "status": "closed", "posting_allowed": false, "entry_count": 1, "closed_by": "controller-us", "closed_at": "2026-03-02T00:00:00Z" },
            { "period": "2027-01", "fiscal_year": 2027, "period_no": 1, "label": "FY27-P01", "status": "open", "posting_allowed": true, "entry_count": 0, "closed_by": null, "closed_at": null }
          ]
        },
        {
          "company": "DE01",
          "legal_name": "VoltTrack Antriebstechnik GmbH",
          "functional_currency": "EUR",
          "fy_closed_count": 12,
          "fy_soft_closed_count": 0,
          "fy_open_count": 0,
          "next_fy_p01_status": "open",
          "periods": [
            { "period": "2026-03", "fiscal_year": 2026, "period_no": 3, "label": "P03", "status": "closed", "posting_allowed": false, "entry_count": 1, "closed_by": "controller-de", "closed_at": "2026-04-02T00:00:00Z" },
            { "period": "2027-01", "fiscal_year": 2027, "period_no": 1, "label": "FY27-P01", "status": "open", "posting_allowed": true, "entry_count": 0, "closed_by": null, "closed_at": null }
          ]
        }
      ]
    }
  }
}
"""#

private let copilotApproveFixture = #"""
{
  "ok": true,
  "result": {
    "workspace": "/tmp/volttrack",
    "decision": "approve",
    "actor": "bomcad-native-buyer",
    "role": "buyer",
    "events_emitted": 1,
    "proposal": {
      "id": "PROP-001",
      "copilot_kind": "shortage_reschedule",
      "company": "US01",
      "plant": "US-01",
      "title": "Expedite 5 EA VT-DRUM-600 for SO-2026-010",
      "summary": "Expedited PO closes April 14 shortage.",
      "severity": "high",
      "required_human_roles": ["buyer", "planner"],
      "proposed_by_actor": "bomcad-copilot-agent",
      "proposed_at": "2026-04-01T12:00:00Z",
      "status": "approved",
      "action_kind": "draft_po",
      "decided_by": "bomcad-native-buyer",
      "decided_at": "2026-04-01T13:00:00Z",
      "decision_note": "Approved in Bomcad.app",
      "executed_by": null,
      "executed_at": null,
      "execution_result": null
    },
    "summary": {
      "total": 2,
      "pending_approval": 0,
      "approved": 2,
      "executed": 0,
      "rejected": 0
    }
  }
}
"""#

private let copilotExecuteFixture = #"""
{
  "ok": true,
  "result": {
    "workspace": "/tmp/volttrack",
    "decision": "execute",
    "actor": "bomcad-native-buyer",
    "role": "buyer",
    "events_emitted": 2,
    "proposal": {
      "id": "PROP-001",
      "copilot_kind": "shortage_reschedule",
      "company": "US01",
      "plant": "US-01",
      "title": "Expedite 5 EA VT-DRUM-600 for SO-2026-010",
      "summary": "Expedited PO closes April 14 shortage.",
      "severity": "high",
      "required_human_roles": ["buyer", "planner"],
      "proposed_by_actor": "bomcad-copilot-agent",
      "proposed_at": "2026-04-01T12:00:00Z",
      "status": "executed",
      "action_kind": "draft_po",
      "decided_by": "bomcad-native-buyer",
      "decided_at": "2026-04-01T13:00:00Z",
      "decision_note": "Approved in Bomcad.app",
      "executed_by": "bomcad-native-buyer",
      "executed_at": "2026-04-01T13:02:00Z",
      "execution_result": { "po_id": "PO-COPILOT-001", "qty": "5" }
    },
    "summary": {
      "total": 2,
      "pending_approval": 0,
      "approved": 1,
      "executed": 1,
      "rejected": 0
    }
  }
}
"""#

private let copilotAgentForbiddenFixture = #"""
{
  "ok": false,
  "error": {
    "code": "forbidden",
    "message": "unauthorized: actor 'bomcad-native-agent' with Role::Agent cannot approve copilot proposals; human approval is required"
  }
}
"""#

@MainActor
@Test func erpWave11DensityMetricsAppearanceAndUserDefaultsPersistence() throws {
    let suiteName = "bomcad.erp.tests.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suiteName))
    defer { defaults.removePersistentDomain(forName: suiteName) }

    // Verify ErpMetrics ergonomic calibration: Comfortable vs Dense
    let comfortable = ErpDensity.comfortable.metrics
    let dense = ErpDensity.dense.metrics

    #expect(comfortable.rowVerticalPadding == 10)
    #expect(comfortable.minRowHeight >= 42)
    #expect(comfortable.cardPadding == 18)
    #expect(comfortable.sectionSpacing == 18)
    #expect(comfortable.bodySize == 13)
    #expect(comfortable.monoSize == 12.5)
    #expect(!comfortable.usesZebraStriping)

    #expect(dense.rowVerticalPadding == 3.5)
    #expect(dense.minRowHeight <= 28)
    #expect(dense.cardPadding == 11)
    #expect(dense.sectionSpacing == 10)
    #expect(dense.bodySize == 11.5)
    #expect(dense.monoSize == 11.5)
    #expect(dense.kpiCardPadding == 8)
    #expect(dense.kpiGridGap == 8)
    #expect(dense.usesZebraStriping)
    #expect(dense.zebraOpacity == 0.03)

    // Verify ErpAppearance ColorScheme mapping and symbols
    #expect(ErpAppearance.light.colorScheme == .light)
    #expect(ErpAppearance.dark.colorScheme == .dark)
    #expect(ErpAppearance.system.colorScheme == nil)
    #expect(ErpAppearance.light.symbol == "☀")
    #expect(ErpAppearance.dark.symbol == "☾")
    #expect(ErpAppearance.system.symbol == "◐")

    // Verify default values and live UserDefaults persistence round-trip
    let model1 = ErpWorkbenchModel(
        workspacePath: "/tmp/volttrack",
        requests: scriptedRequests([:]),
        userDefaults: defaults
    )
    #expect(model1.density == .comfortable)
    #expect(model1.appearance == .system)

    model1.density = .dense
    model1.appearance = .dark
    #expect(defaults.string(forKey: ErpWorkbenchModel.densityDefaultsKey) == "dense")
    #expect(defaults.string(forKey: ErpWorkbenchModel.appearanceDefaultsKey) == "dark")

    // Reloading a fresh model restores persisted density and appearance
    let model2 = ErpWorkbenchModel(
        workspacePath: "/tmp/volttrack",
        requests: scriptedRequests([:]),
        userDefaults: defaults
    )
    #expect(model2.density == .dense)
    #expect(model2.appearance == .dark)
}

@MainActor
@Test func erpWave11DecodesAndDrivesPart360JournalAndCopilotRbacFlows() async throws {
    let suiteName = "bomcad.erp.wave11.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suiteName))
    defer { defaults.removePersistentDomain(forName: suiteName) }

    // Dynamic request router simulating live erp.copilot_decide RBAC + erp.journal + erp.part_360
    let requests = Requests { op, requestJSON in
        switch op {
        case "erp.copilots":
            return Data(copilotsFixture.utf8)
        case "erp.copilot_decide":
            if requestJSON.contains("\"role\":\"agent\"") {
                return Data(copilotAgentForbiddenFixture.utf8)
            }
            if requestJSON.contains("\"decision\":\"execute\"") {
                return Data(copilotExecuteFixture.utf8)
            }
            return Data(copilotApproveFixture.utf8)
        case "erp.journal":
            return Data(journalFixture.utf8)
        case "erp.part_360":
            return Data(part360Fixture.utf8)
        default:
            return Data(#"{"ok":false,"error":{"code":"not_found","message":"unexpected op"}}"#.utf8)
        }
    }

    let model = ErpWorkbenchModel(
        workspacePath: "/tmp/volttrack",
        requests: requests,
        userDefaults: defaults
    )

    // 1. Live Copilot Approval Queue RBAC Guardrail (`Role::Agent` blocked -> Buyer Approve -> Execute)
    await model.loadCopilots()
    #expect(model.copilots.value?.summary.pendingApproval == 1)

    model.selectedRbacRole = .agent
    let denied = await model.decideCopilotProposal(id: "PROP-001", decision: "approve")
    #expect(denied == nil)
    let forbiddenBanner = try #require(model.copilotDecisionFeedback)
    #expect(forbiddenBanner.isError)
    #expect(forbiddenBanner.isForbidden)
    #expect(forbiddenBanner.message.contains("Role::Agent cannot approve, reject, or execute its own proposals"))

    // Switch to human Buyer -> Approve -> Execute updates queue live!
    model.selectedRbacRole = .buyer
    let approved = try #require(await model.decideCopilotProposal(id: "PROP-001", decision: "approve"))
    #expect(approved.proposal.status == "approved")
    #expect(approved.eventsEmitted == 1)
    #expect(model.copilots.value?.summary.pendingApproval == 0)
    #expect(model.copilots.value?.summary.approved == 2)

    let executed = try #require(await model.decideCopilotProposal(id: "PROP-001", decision: "execute"))
    #expect(executed.proposal.status == "executed")
    #expect(executed.proposal.executedBy == "bomcad-native-buyer")
    #expect(executed.proposal.executionResult != nil)
    #expect(model.copilots.value?.summary.executed == 1)
    #expect(model.copilotDecisionFeedback?.isError == false)

    // 2. Live ACDOCA Universal Journal & OB52 12-Period Matrix
    model.section = .journal
    await model.loadCurrentSection()
    let journal = try #require(model.journal.value)
    #expect(journal.summary.allBalanced)
    #expect(journal.summary.totalsByCurrency["USD"]?.balanced == true)
    #expect(journal.summary.totalsByCurrency["EUR"]?.balanced == true)
    #expect(journal.summary.perCurrencyVolumeLabel.contains("USD"))
    #expect(journal.summary.perCurrencyVolumeLabel.contains("EUR"))
    #expect(journal.ob52.fiscalYear == 2026)
    #expect(journal.ob52.nextFiscalYear == 2027)
    #expect(journal.ob52.companies.count == 2)
    #expect(journal.ob52.companies[0].fyClosedCount == 12)
    #expect(journal.ob52.companies[0].nextFyP01Status == "open")
    #expect(model.filteredJournalEntries.count == 2)

    // Filter via OB52 period cell click & toggle expandable entry legs
    await model.selectOb52Cell(company: "US01", period: "2026-02")
    #expect(model.journalCompanyFilter == "US01")
    #expect(model.journalPeriodFilter == "2026-02")
    #expect(model.filteredJournalEntries.map(\.id) == ["JE-US01-0001"])

    model.toggleJournalEntry("JE-US01-0001")
    #expect(model.expandedJournalEntryIds.contains("JE-US01-0001"))

    // 3. Live Material Master 360° (`MM03 · CS03 · CS15 · MATDOC · MD04`) + 3D Stage ViewSpec
    await model.loadPart360("VT-DRUM-600")
    let part = try #require(model.part360.value)
    #expect(part.partId == "VT-DRUM-600")
    #expect(part.materialMaster.materialType == "ROH")
    #expect(part.materialMaster.sapB1Mappings.first?.itemCode == "MX-DRUM-600")
    #expect(part.bom.componentCount == 1)
    #expect(part.bom.components.first?.childPartId == "STEEL-PLATE-6MM")
    #expect(part.whereUsed.first?.parentPartId == "VT-REEL-600")
    #expect(part.stock.fifoLayerCount == 1)
    #expect(part.stock.recentMovements.first?.sapCode == "101")
    #expect(part.documentsSummary.openPoCount == 1)
    #expect(part.md04.projectedEndingAvailable == "15")
    #expect(part.isUsingParentMesh)

    let stageSpec = try #require(ErpWorkbenchModel.stageViewSpec(for: part))
    #expect(stageSpec.view == "3d")
    #expect(stageSpec.options["file"] == .string("/tmp/volttrack/cad/vt-reel-600.mesh"))

    // Verify Part 360° breadcrumb navigation history
    model.inspectedPartId = "VT-DRUM-600"
    model.openPart360("VT-REEL-600")
    #expect(model.inspectedPartId == "VT-REEL-600")
    #expect(model.part360History == ["VT-DRUM-600"])
    model.navigateBackPart360()
    #expect(model.inspectedPartId == "VT-DRUM-600")
    #expect(model.part360History.isEmpty)
    model.closePart360()
    #expect(model.inspectedPartId == nil)
}

@MainActor
@Test func erpDecodesNullableJournalFunctionalTotalsAndPart360RolledUpMaterialCost() async throws {
    let mixedJournalFixture = journalFixture
        .replacingOccurrences(of: "\"total_functional_debit\": \"4200.00\"", with: "\"total_functional_debit\": null")
        .replacingOccurrences(of: "\"total_functional_credit\": \"4200.00\"", with: "\"total_functional_credit\": null")
    let unavailableCostPartFixture = part360Fixture
        .replacingOccurrences(of: "\"rolled_up_material_cost\": \"185.00\"", with: "\"rolled_up_material_cost\": null")

    let suiteName = "bomcad.erp.nullable.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suiteName))
    defer { defaults.removePersistentDomain(forName: suiteName) }

    let requests = Requests { op, _ in
        switch op {
        case "erp.journal":
            return Data(mixedJournalFixture.utf8)
        case "erp.part_360":
            return Data(unavailableCostPartFixture.utf8)
        default:
            return Data(#"{"ok":false,"error":{"code":"not_found","message":"unexpected op"}}"#.utf8)
        }
    }

    let model = ErpWorkbenchModel(
        workspacePath: "/tmp/volttrack",
        requests: requests,
        userDefaults: defaults
    )

    model.section = .journal
    await model.loadCurrentSection()
    let journal = try #require(model.journal.value)
    let firstEntry = try #require(journal.entries.first { $0.id == "JE-US01-0001" })
    #expect(firstEntry.totalFunctionalDebit == nil)
    #expect(firstEntry.totalFunctionalCredit == nil)
    let secondEntry = try #require(journal.entries.first { $0.id == "JE-DE01-0001" })
    #expect(secondEntry.totalFunctionalDebit == "3000.00")
    #expect(secondEntry.totalFunctionalCredit == "3000.00")

    await model.loadPart360("VT-DRUM-600")
    let part = try #require(model.part360.value)
    #expect(part.bom.rolledUpMaterialCost == nil)
}
