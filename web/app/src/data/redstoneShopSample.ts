import type { QueryClient } from "@tanstack/react-query";
import { dayAfter } from "../areas/issues/visitDates";
import { hydrateShopSampleFromStorage } from "../areas/operations/shop/shopSampleEngine";
import { todayIsoDate } from "../lib/format";
import { sampleCompanies } from "../lib/studios";

/**
 * Seeds Redstone Precision (the Shop studio browser sample) with a realistic multi-op
 * "10 custom brackets" job showing transfer-batch overlap, live bench execution,
 * drawing/buy-list details, QA gates, stations, genealogy, and OEE analytics.
 */
export function loadRedstoneShopSample(client: QueryClient) {
  function supply(key: string[], data: unknown) {
    client.setQueryDefaults(key, { initialData: data, staleTime: Infinity, gcTime: Infinity });
  }

  const { slug, code } = sampleCompanies.cnc_job_shop;
  const today = todayIsoDate();
  const plant = {
    company: code,
    plant_id: "RP01-01",
    name: "Redstone Shop",
    country_iso2: "US",
    timezone: "America/Chicago",
    calendar_code: "STD",
  };
  const plants = { items: [{ id: plant.plant_id, version: 1, data: plant }] };
  supply(["master", slug, "plants"], plants);
  supply(["master-plants", slug], plants);

  const items = [
    {
      id: "BRK-104",
      version: 2,
      archived: false,
      data: {
        id: "BRK-104",
        sku: "BRK-104",
        name: "Custom Mounting Bracket",
        company: code,
        current_revision: "B",
        base_unit: "ea",
        kind: "manufactured",
        standard_unit_cost_6dp: "112.00",
        default_sell_price: "185.00",
        envelope_mm: "120 × 80 × 59.8 mm",
        material_spec: "6061-T6 Plate · 0.25 in · ±0.005 in",
      },
    },
    {
      id: "FLG-210",
      version: 1,
      archived: false,
      data: {
        id: "FLG-210",
        sku: "FLG-210",
        name: "Pump Adapter Flange",
        company: code,
        current_revision: "A",
        base_unit: "ea",
        kind: "manufactured",
        standard_unit_cost_6dp: "108.00",
        default_sell_price: "180.00",
        envelope_mm: "160 × 100 × 8 mm",
        material_spec: "6061-T6 Bar · 8 mm · ±0.002 in",
      },
    },
    {
      id: "AL6061-PLATE",
      version: 1,
      archived: false,
      data: {
        id: "AL6061-PLATE",
        sku: "AL6061-PLATE",
        name: "6061-T6 Plate 12×24×0.25 in",
        company: code,
        base_unit: "ea",
        kind: "purchased",
        standard_unit_cost_6dp: "28.50",
      },
    },
    {
      id: "PEM-M6-STUD",
      version: 1,
      archived: false,
      data: {
        id: "PEM-M6-STUD",
        sku: "PEM-M6-STUD",
        name: "M6 Self-Clinching Stud",
        company: code,
        base_unit: "ea",
        kind: "purchased",
        standard_unit_cost_6dp: "0.85",
      },
    },
    {
      id: "POWDER-BLK",
      version: 1,
      archived: false,
      data: {
        id: "POWDER-BLK",
        sku: "POWDER-BLK",
        name: "Matte Black Powder Coat Lot",
        company: code,
        base_unit: "ea",
        kind: "purchased",
        standard_unit_cost_6dp: "12.00",
      },
    },
  ];
  supply(["master", slug, "items"], { items, total: items.length });

  const routings = [
    {
      id: "RTG-BRK-104",
      version: 1,
      archived: false,
      data: {
        id: "RTG-BRK-104",
        company: code,
        part_id: "BRK-104",
        revision: "B",
        ops: [
          {
            op_seq: 10,
            name: "Laser & Mill",
            work_center_id: "WC-LASER",
            setup_minutes: "20",
            run_minutes_per_unit: "8",
            min_send_ahead: "4",
          },
          {
            op_seq: 20,
            name: "Weld & Deburr",
            work_center_id: "WC-WELD",
            setup_minutes: "15",
            run_minutes_per_unit: "12",
            min_send_ahead: "3",
          },
          {
            op_seq: 30,
            name: "Paint & Inspect",
            work_center_id: "WC-PAINT",
            setup_minutes: "25",
            run_minutes_per_unit: "6",
            inspection_plan_id: "IP-BRK-104",
          },
        ],
      },
    },
    {
      id: "RTG-FLG-210",
      version: 1,
      archived: false,
      data: {
        id: "RTG-FLG-210",
        company: code,
        part_id: "FLG-210",
        revision: "A",
        ops: [
          {
            op_seq: 10,
            name: "CNC Mill & Bore",
            work_center_id: "WC-MILL",
            setup_minutes: "30",
            run_minutes_per_unit: "14",
            min_send_ahead: "2",
          },
          {
            op_seq: 20,
            name: "Deburr & Final QA",
            work_center_id: "WC-QA",
            setup_minutes: "10",
            run_minutes_per_unit: "5",
            inspection_plan_id: "IP-FLG-210",
          },
        ],
      },
    },
  ];
  supply(["master", slug, "routings"], { items: routings, total: routings.length });

  const bracketComponents = [
    { part_id: "AL6061-PLATE", description: "6061-T6 Plate 12×24×0.25 in", qty_required: "10", qty_issued: "10", unit: "ea" },
    { part_id: "PEM-M6-STUD", description: "M6 Self-Clinching Stud", qty_required: "40", qty_issued: "40", unit: "ea" },
    { part_id: "POWDER-BLK", description: "Matte Black Powder Coat Lot", qty_required: "10", qty_issued: "0", unit: "ea" },
  ];

  const flangeComponents = [
    { part_id: "AL6061-PLATE", description: "6061-T6 Plate 12×24×0.25 in", qty_required: "6", qty_issued: "0", unit: "ea" },
  ];

  const masterWorkOrders = [
    {
      id: "WO-RP-104",
      version: 3,
      archived: false,
      data: {
        id: "WO-RP-104",
        company: code,
        item_id: "BRK-104",
        description: "10 custom brackets",
        revision: "B",
        routing_id: "RTG-BRK-104",
        sales_order_id: "SO-RP-204",
        customer_name: "High Plains Automation",
        plant_id: plant.plant_id,
        status: "in_progress",
        priority: "high",
        is_rush: false,
        qty_ordered: "10",
        qty_completed: "0",
        start_date: today,
        due_date: dayAfter(today, 2),
        quoted_total: "1850.00",
        components: bracketComponents,
      },
    },
    {
      id: "WO-RP-105",
      version: 1,
      archived: false,
      data: {
        id: "WO-RP-105",
        company: code,
        item_id: "FLG-210",
        description: "6 pump adapter flanges",
        revision: "A",
        routing_id: "RTG-FLG-210",
        sales_order_id: "SO-RP-209",
        customer_name: "Northstar Fluid Power",
        plant_id: plant.plant_id,
        status: "released",
        priority: "normal",
        is_rush: false,
        qty_ordered: "6",
        qty_completed: "0",
        start_date: today,
        due_date: dayAfter(today, 4),
        quoted_total: "1080.00",
        components: flangeComponents,
      },
    },
  ];
  supply(["master", slug, "work-orders"], { items: masterWorkOrders, total: masterWorkOrders.length });

  const opsWorkOrders = [
    {
      id: "WO-RP-104",
      item_id: "BRK-104",
      revision: "B",
      plant_id: plant.plant_id,
      status: "in_progress",
      qty_ordered: "10",
      qty_completed: "0",
      routing_id: "RTG-BRK-104",
      sales_order_id: "SO-RP-204",
      quoted_total: "1850.00",
      due_date: dayAfter(today, 2),
      operations: [
        {
          seq: 10,
          description: "Laser & Mill",
          work_center_id: "WC-LASER",
          setup_minutes: "20",
          run_minutes_per_unit: "8",
          confirmed_good_qty: "4",
          confirmed_scrap_qty: "0",
          released_to_next_qty: "4",
          unreleased_good_qty: "0",
          input_available_qty: "10",
          min_send_ahead: "4",
          auto_release_on_confirm: false,
          inspection_plan_id: null,
        },
        {
          seq: 20,
          description: "Weld & Deburr",
          work_center_id: "WC-WELD",
          setup_minutes: "15",
          run_minutes_per_unit: "12",
          confirmed_good_qty: "3",
          confirmed_scrap_qty: "0",
          released_to_next_qty: "0",
          unreleased_good_qty: "3",
          input_available_qty: "4",
          min_send_ahead: "3",
          auto_release_on_confirm: false,
          inspection_plan_id: null,
        },
        {
          seq: 30,
          description: "Paint & Inspect",
          work_center_id: "WC-PAINT",
          setup_minutes: "25",
          run_minutes_per_unit: "6",
          confirmed_good_qty: "0",
          confirmed_scrap_qty: "0",
          released_to_next_qty: "0",
          unreleased_good_qty: "0",
          input_available_qty: "0",
          min_send_ahead: null,
          auto_release_on_confirm: false,
          inspection_plan_id: "IP-BRK-104",
        },
      ],
    },
    {
      id: "WO-RP-105",
      item_id: "FLG-210",
      revision: "A",
      plant_id: plant.plant_id,
      status: "released",
      qty_ordered: "6",
      qty_completed: "0",
      routing_id: "RTG-FLG-210",
      sales_order_id: "SO-RP-209",
      quoted_total: "1080.00",
      due_date: dayAfter(today, 4),
      operations: [
        {
          seq: 10,
          description: "CNC Mill & Bore",
          work_center_id: "WC-MILL",
          setup_minutes: "30",
          run_minutes_per_unit: "14",
          confirmed_good_qty: "0",
          confirmed_scrap_qty: "0",
          released_to_next_qty: "0",
          unreleased_good_qty: "0",
          input_available_qty: "6",
          min_send_ahead: "2",
          auto_release_on_confirm: false,
          inspection_plan_id: null,
        },
        {
          seq: 20,
          description: "Deburr & Final QA",
          work_center_id: "WC-QA",
          setup_minutes: "10",
          run_minutes_per_unit: "5",
          confirmed_good_qty: "0",
          confirmed_scrap_qty: "0",
          released_to_next_qty: "0",
          unreleased_good_qty: "0",
          input_available_qty: "0",
          min_send_ahead: null,
          auto_release_on_confirm: false,
          inspection_plan_id: "IP-FLG-210",
        },
      ],
    },
  ];
  supply(["ops-work-orders", slug], { work_orders: opsWorkOrders });

  supply(["mes-executions", slug], {
    company: code,
    executions: [
      {
        execution_id: "WO-RP-104:10",
        work_order_id: "WO-RP-104",
        routing_step_seq: 10,
        parent_serial: null,
        company: code,
        plant: plant.plant_id,
        station_id: "ST-LASER-1",
        work_center_id: "WC-LASER",
        operator_id: "M. Alvarez",
        phase: "run",
        status: "running",
        gate: "open",
        pauses: [],
        good_qty: "4",
        scrap_qty: "0",
        released_to_next_qty: "4",
        setup_minutes: "20",
        run_minutes: "34",
        unattended_spindle_minutes: "0",
        labor_minutes: "54",
        machine_minutes: "54",
      },
      {
        execution_id: "WO-RP-104:20",
        work_order_id: "WO-RP-104",
        routing_step_seq: 20,
        parent_serial: null,
        company: code,
        plant: plant.plant_id,
        station_id: "ST-WELD-1",
        work_center_id: "WC-WELD",
        operator_id: "D. Patel",
        phase: "run",
        status: "running",
        gate: "open",
        pauses: [],
        good_qty: "3",
        scrap_qty: "0",
        released_to_next_qty: "0",
        setup_minutes: "15",
        run_minutes: "36",
        unattended_spindle_minutes: "0",
        labor_minutes: "51",
        machine_minutes: "51",
      },
    ],
  });

  supply(["wo-costing", slug, "WO-RP-104", code], {
    quoted_revenue: "1850.00",
    actual_material_cost: "319.00",
    actual_total_labor_cost: "212.50",
    actual_machine_overhead_cost: "111.00",
    outside_processing_cost: "0.00",
    scrap_cost: "0.00",
    actual_total_cost: "642.50",
    qty_completed: "4",
  });

  supply(["mes-stations", slug], {
    company: code,
    stations: [
      {
        station_id: "ST-LASER-1",
        company: code,
        plant: plant.plant_id,
        work_center_id: "WC-LASER",
        display_name: "Fiber Laser & VMC 1",
        active_operator: "M. Alvarez",
        active_work_order: "WO-RP-104",
        active_operation_seq: 10,
        touch_kiosk_mode: true,
        queue: [{ work_order_id: "WO-RP-104", routing_step_seq: 10, priority: "high" }],
        next_ready: { work_order_id: "WO-RP-104", routing_step_seq: 10, priority: "high" },
      },
      {
        station_id: "ST-WELD-1",
        company: code,
        plant: plant.plant_id,
        work_center_id: "WC-WELD",
        display_name: "TIG Weld Bay 1",
        active_operator: "D. Patel",
        active_work_order: "WO-RP-104",
        active_operation_seq: 20,
        touch_kiosk_mode: true,
        queue: [{ work_order_id: "WO-RP-104", routing_step_seq: 20, priority: "high" }],
        next_ready: { work_order_id: "WO-RP-104", routing_step_seq: 20, priority: "high" },
      },
      {
        station_id: "ST-PAINT-1",
        company: code,
        plant: plant.plant_id,
        work_center_id: "WC-PAINT",
        display_name: "Powder Coat & Inspection Bench",
        active_operator: null,
        active_work_order: null,
        active_operation_seq: null,
        touch_kiosk_mode: true,
        queue: [{ work_order_id: "WO-RP-104", routing_step_seq: 30, priority: "high" }],
        next_ready: null,
      },
    ],
  });

  supply(["mes-gates", slug], {
    company: code,
    gates: [
      {
        work_order_id: "WO-RP-104",
        routing_step_seq: 30,
        parent_serial: null,
        blocked: false,
        blocking_ncr_id: null,
        allows_downstream: true,
        gate: "open",
      },
    ],
    quarantine_intents: [],
  });

  supply(["mes-genealogy", slug], {
    company: code,
    links: [
      {
        company: code,
        plant: plant.plant_id,
        work_order_id: "WO-RP-104",
        parent_serial: "BRK-104-001",
        component_part: "AL6061-PLATE",
        child_lot_or_serial: { lot: "HT-6061-9921" },
        qty: { value: "1", unit: "ea" },
        solid_name: "base_plate",
        station_id: "ST-LASER-1",
        routing_step_seq: 10,
      },
    ],
    frozen_as_built: [],
  });

  supply(["mes-oee", slug], {
    company: code,
    report: {
      planned_production_minutes: "435.0",
      run_minutes: "375.0",
      ideal_run_minutes: "341.3",
      planned_downtime_minutes: "45.0",
      unplanned_downtime_minutes: "60.0",
      good_qty: "37",
      scrap_qty: "1",
      availability_pct: "86.2",
      performance_pct: "91.0",
      quality_pct: "97.4",
      oee_pct: "76.4",
      six_big_losses: [
        { loss: "setup_and_adjustment", label: "Setup and adjustment", lost_minutes: "35.0", share_pct: "34.1", occurrences: 2 },
        { loss: "reduced_speed", label: "Reduced speed", lost_minutes: "33.7", share_pct: "32.8", occurrences: 2 },
        { loss: "equipment_failure", label: "Equipment failure", lost_minutes: "15.0", share_pct: "14.6", occurrences: 1 },
        { loss: "idling_and_minor_stops", label: "Idling and minor stops", lost_minutes: "10.0", share_pct: "9.7", occurrences: 1 },
        { loss: "process_defects", label: "Process defects", lost_minutes: "9.0", share_pct: "8.8", occurrences: 1 },
      ],
      downtime_pareto: [
        { code: "DT-SETUP", label: "Changeover / setup", value: "35.0", occurrences: 2 },
        { code: "DT-BREAKDOWN", label: "Equipment breakdown", value: "15.0", occurrences: 1 },
        { code: "DT-MAT", label: "Material shortage", value: "10.0", occurrences: 1 },
      ],
      scrap_pareto: [
        { code: "SCR-DIM", label: "Dimensional out-of-tolerance", value: "1", occurrences: 1 },
      ],
      by_work_center: [
        {
          work_center_id: "WC-LASER",
          planned_production_minutes: "240.0",
          run_minutes: "212.0",
          planned_downtime_minutes: "30.0",
          unplanned_downtime_minutes: "28.0",
          good_qty: "24",
          scrap_qty: "0",
          availability_pct: "88.3",
          performance_pct: "92.5",
          quality_pct: "100.0",
          oee_pct: "81.7",
        },
        {
          work_center_id: "WC-WELD",
          planned_production_minutes: "195.0",
          run_minutes: "163.0",
          planned_downtime_minutes: "15.0",
          unplanned_downtime_minutes: "32.0",
          good_qty: "13",
          scrap_qty: "1",
          availability_pct: "83.6",
          performance_pct: "89.0",
          quality_pct: "92.9",
          oee_pct: "69.1",
        },
      ],
    },
  });

  supply(["mes-external-outbox", slug], { company: code, count: 0, events: [] });
  supply(["ecm-ecos", slug], { ecos: [] });
  supply(["ledger-stock", slug, code], {
    company: code,
    positions: [
      { part_id: "AL6061-PLATE", location: "RACK-A1", on_hand: "14", available: "14", unit: "ea" },
      { part_id: "PEM-M6-STUD", location: "BIN-B4", on_hand: "60", available: "60", unit: "ea" },
      { part_id: "POWDER-BLK", location: "BOOTH-1", on_hand: "8", available: "8", unit: "ea" },
    ],
    total_value: "546.00",
    unrestricted_value: "546.00",
  });
  supply(["ledger-stock", slug], {
    company: code,
    positions: [
      { part_id: "AL6061-PLATE", location: "RACK-A1", on_hand: "14", available: "14", unit: "ea" },
      { part_id: "PEM-M6-STUD", location: "BIN-B4", on_hand: "60", available: "60", unit: "ea" },
      { part_id: "POWDER-BLK", location: "BOOTH-1", on_hand: "8", available: "8", unit: "ea" },
    ],
    total_value: "546.00",
    unrestricted_value: "546.00",
  });
  supply(["quality-inspections", slug], { inspections: [] });
  supply(["quality-ncrs", slug], { ncrs: [] });
  supply(["quality-capas", slug], { capas: [] });
  supply(["quality-plans", slug], { plans: [] });
  supply(["quality-gauges", slug], { gauges: [] });
  hydrateShopSampleFromStorage(client, slug);
}
