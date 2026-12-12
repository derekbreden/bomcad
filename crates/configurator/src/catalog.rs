use std::collections::BTreeMap;

use bomcad_erp_core::{BusinessCalendar, Currency, Money, PartId, PlantId, Revision, Unit};
use bomcad_ops::{WorkCenter, WorkCenterId, WorkCenterKind};
use rust_decimal::Decimal;
use serde_json::json;

use crate::error::{ConfiguratorError, ConfiguratorResult};
use crate::geometry::{
    Axis, FitCheckSpec, ParametricBuild, ParametricGeometryBuilder, box_solid, cylinder_solid,
    finalize_scene, hollow_cylinder_solid, l_bracket_y_solid, revolved_x_solid, u_channel_z_solid,
};
use crate::model::{
    Characteristic, CharacteristicDef, ComparisonOp, ConstraintRule,
    NumericExpr, Predicate, PricingRule, PricingSchedule, ProductModel, QuantityExpr, SuperBomItem,
    SuperRoutingOp,
};
use crate::solver::SolvedConfiguration;

fn dec(v: i64) -> Decimal {
    Decimal::from(v)
}

fn dec_dp(num: i64, scale: u32) -> Decimal {
    Decimal::new(num, scale)
}

fn usd(dollars: i64) -> Money {
    Money::new(Decimal::from(dollars), Currency::USD)
}

fn usd_cents(cents: i64) -> Money {
    Money::from_minor(cents, Currency::USD)
}

// ============================================================================
// Product Family 1: VoltTrack Motorized Cable Reel (VT-MCR)
// ============================================================================

/// Returns both the declarative [`ProductModel`] and live 3D [`VoltTrackGeometryBuilder`]
/// for the `VT-MCR` VoltTrack Motorized Cable Reel product family.
pub fn volttrack_family() -> (ProductModel, VoltTrackGeometryBuilder) {
    (volttrack_model(), VoltTrackGeometryBuilder)
}

/// Declarative configurable product model for `VT-MCR` (VoltTrack Motorized Cable Reel).
pub fn volttrack_model() -> ProductModel {
    let plant = PlantId::new("US-01");
    let cal = BusinessCalendar::standard_mon_fri("US-01-STD");

    let mut work_centers = BTreeMap::new();
    for wc in [
        WorkCenter::new(
            "WC-WELD-01",
            plant.clone(),
            "Heavy Structural Weld & Stress Relief",
            WorkCenterKind::Assembly,
            480,
            dec(85),
            dec(55),
            cal.clone(),
        ),
        WorkCenter::new(
            "WC-CNC-01",
            plant.clone(),
            "5-Axis Horizontal Boring Mill",
            WorkCenterKind::Cnc,
            480,
            dec(95),
            dec(125),
            cal.clone(),
        ),
        WorkCenter::new(
            "WC-WIND-01",
            plant.clone(),
            "High-Tension Cable Winding Station",
            WorkCenterKind::Winding,
            480,
            dec(78),
            dec(48),
            cal.clone(),
        ),
        WorkCenter::new(
            "WC-ASM-01",
            plant.clone(),
            "Electromechanical Drive Assembly Bay",
            WorkCenterKind::Assembly,
            480,
            dec(82),
            dec(32),
            cal.clone(),
        ),
        WorkCenter::new(
            "WC-ATEX-01",
            plant.clone(),
            "ATEX Ex-d Flameproof Certification Lab",
            WorkCenterKind::TestBench,
            480,
            dec(135),
            dec(90),
            cal.clone(),
        ),
        WorkCenter::new(
            "WC-TEST-01",
            plant.clone(),
            "Motorized Reel Payout & Load Test Rig",
            WorkCenterKind::TestBench,
            480,
            dec(90),
            dec(60),
            cal,
        ),
    ] {
        work_centers.insert(wc.id.clone(), wc);
    }

    let characteristics = vec![
        CharacteristicDef::required(
            "drum_diameter_mm",
            "Reel Drum Flange Diameter",
            Characteristic::IntRange {
                min: 400,
                max: 800,
                step: 200,
            },
        )
        .with_unit("mm"),
        CharacteristicDef::required(
            "motor_frame",
            "IEC Geared Drive Motor Frame",
            Characteristic::Enum(vec![
                "IEC80".into(),
                "IEC100".into(),
                "IEC132".into(),
            ]),
        ),
        CharacteristicDef::required(
            "bracket_profile",
            "Pedestal Mounting Bracket Profile",
            Characteristic::Enum(vec![
                "Compact".into(),
                "Standard".into(),
                "Heavy".into(),
            ]),
        ),
        CharacteristicDef::required(
            "travel_length_m",
            "Active Cable Travel Length",
            Characteristic::IntRange {
                min: 20,
                max: 150,
                step: 1,
            },
        )
        .with_unit("m"),
        CharacteristicDef::required(
            "voltage",
            "Supply Voltage",
            Characteristic::Enum(vec!["230V".into(), "400V".into(), "480V".into()]),
        ),
        CharacteristicDef::required(
            "slip_ring_poles",
            "Slip Ring Collector Poles",
            Characteristic::IntRange {
                min: 4,
                max: 12,
                step: 4,
            },
        ),
        CharacteristicDef::required(
            "atex_zone",
            "ATEX Hazardous Area Classification",
            Characteristic::Enum(vec!["None".into(), "Zone2".into(), "Zone1".into()]),
        )
        .with_default("None"),
    ];

    let rules = vec![
        ConstraintRule::NumericComparison {
            id: "R-VT-01".into(),
            when: Predicate::cmp("travel_length_m", ComparisonOp::Gt, NumericExpr::constant(80)),
            characteristic: "drum_diameter_mm".into(),
            op: ComparisonOp::Gte,
            threshold: NumericExpr::constant(600),
            explanation: "Travel lengths above 80 m exceed 400 mm drum capacity; drum_diameter_mm must be >= 600 mm.".into(),
        },
        ConstraintRule::NumericComparison {
            id: "R-VT-02".into(),
            when: Predicate::cmp("travel_length_m", ComparisonOp::Gt, NumericExpr::constant(120)),
            characteristic: "drum_diameter_mm".into(),
            op: ComparisonOp::Gte,
            threshold: NumericExpr::constant(800),
            explanation: "Travel lengths above 120 m require an 800 mm drum to preserve cable bend radius.".into(),
        },
        ConstraintRule::Excludes {
            id: "R-VT-03".into(),
            when: Predicate::eq("atex_zone", "Zone1"),
            excludes: Predicate::eq("voltage", "230V"),
            explanation: "ATEX Zone 1 Ex-d flameproof motor reels require 3-phase 400V or 480V supply; 230V is excluded.".into(),
        },
        ConstraintRule::Requires {
            id: "R-VT-04".into(),
            when: Predicate::eq("atex_zone", "Zone1"),
            characteristic: "motor_frame".into(),
            allowed_values: vec!["IEC100".into(), "IEC132".into()],
            explanation: "ATEX Zone 1 certified Ex-d motors are only manufactured in IEC100 and IEC132 frames.".into(),
        },
        ConstraintRule::CompatibilityTable {
            id: "R-VT-05".into(),
            characteristics: vec!["voltage".into(), "motor_frame".into()],
            allowed_tuples: vec![
                vec!["230V".into(), "IEC80".into()],
                vec!["230V".into(), "IEC100".into()],
                vec!["400V".into(), "IEC80".into()],
                vec!["400V".into(), "IEC100".into()],
                vec!["400V".into(), "IEC132".into()],
                vec!["480V".into(), "IEC100".into()],
                vec!["480V".into(), "IEC132".into()],
            ],
            explanation: "Selected supply voltage is not compatible with the motor frame winding rating.".into(),
        },
        ConstraintRule::Requires {
            id: "R-VT-06".into(),
            when: Predicate::eq("drum_diameter_mm", 800),
            characteristic: "motor_frame".into(),
            allowed_values: vec!["IEC100".into(), "IEC132".into()],
            explanation: "800 mm drum rotational inertia requires at least an IEC100 drive motor.".into(),
        },
    ];

    let super_bom = vec![
        SuperBomItem {
            item_no: 10,
            part_id: PartId::new("VT-FRAME-BASE-01"),
            description: "Heavy Structural Steel Skid Frame Baseplate".into(),
            category: "Structural".into(),
            unit: Unit::Ea,
            selection: Predicate::Always,
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(285),
            lead_time_days: 5,
            solid_name: Some("frame_base".into()),
        },
        SuperBomItem {
            item_no: 20,
            part_id: PartId::new("VT-BRKT-COMPACT"),
            description: "Low-Profile Compact Pedestal Bracket Weldment".into(),
            category: "Structural".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("bracket_profile", "Compact"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(190),
            lead_time_days: 5,
            solid_name: Some("mounting_bracket".into()),
        },
        SuperBomItem {
            item_no: 21,
            part_id: PartId::new("VT-BRKT-STANDARD"),
            description: "Standard Industrial Pedestal Bracket Weldment".into(),
            category: "Structural".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("bracket_profile", "Standard"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(275),
            lead_time_days: 6,
            solid_name: Some("mounting_bracket".into()),
        },
        SuperBomItem {
            item_no: 22,
            part_id: PartId::new("VT-BRKT-HEAVY"),
            description: "Heavy-Duty Reinforced Crane Pedestal Bracket".into(),
            category: "Structural".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("bracket_profile", "Heavy"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(410),
            lead_time_days: 8,
            solid_name: Some("mounting_bracket".into()),
        },
        SuperBomItem {
            item_no: 30,
            part_id: PartId::new("VT-DRUM-400"),
            description: "400 mm Flanged Galvanized Steel Reel Drum".into(),
            category: "Mechanical".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("drum_diameter_mm", 400),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(320),
            lead_time_days: 6,
            solid_name: Some("reel_drum".into()),
        },
        SuperBomItem {
            item_no: 31,
            part_id: PartId::new("VT-DRUM-600"),
            description: "600 mm Flanged Galvanized Steel Reel Drum".into(),
            category: "Mechanical".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("drum_diameter_mm", 600),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(540),
            lead_time_days: 8,
            solid_name: Some("reel_drum".into()),
        },
        SuperBomItem {
            item_no: 32,
            part_id: PartId::new("VT-DRUM-800"),
            description: "800 mm Heavy Flanged Galvanized Reel Drum".into(),
            category: "Mechanical".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("drum_diameter_mm", 800),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(890),
            lead_time_days: 10,
            solid_name: Some("reel_drum".into()),
        },
        SuperBomItem {
            item_no: 40,
            part_id: PartId::new("VT-MTR-IEC80"),
            description: "IEC80 Parallel-Shaft Helical Geared Drive Motor (0.75 kW)".into(),
            category: "Drive".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("motor_frame", "IEC80"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(520),
            lead_time_days: 7,
            solid_name: Some("drive_motor".into()),
        },
        SuperBomItem {
            item_no: 41,
            part_id: PartId::new("VT-MTR-IEC100"),
            description: "IEC100 Parallel-Shaft Helical Geared Drive Motor (2.2 kW)".into(),
            category: "Drive".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("motor_frame", "IEC100"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(790),
            lead_time_days: 9,
            solid_name: Some("drive_motor".into()),
        },
        SuperBomItem {
            item_no: 42,
            part_id: PartId::new("VT-MTR-IEC132"),
            description: "IEC132 High-Torque Helical Geared Drive Motor (5.5 kW)".into(),
            category: "Drive".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("motor_frame", "IEC132"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(1240),
            lead_time_days: 12,
            solid_name: Some("drive_motor".into()),
        },
        SuperBomItem {
            item_no: 50,
            part_id: PartId::new("VT-SLIP-04P"),
            description: "4-Pole Silver-Graphite Slip Ring Collector Assembly".into(),
            category: "Electrical".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("slip_ring_poles", 4),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(210),
            lead_time_days: 5,
            solid_name: Some("slip_ring_housing".into()),
        },
        SuperBomItem {
            item_no: 51,
            part_id: PartId::new("VT-SLIP-08P"),
            description: "8-Pole Silver-Graphite Slip Ring Collector Assembly".into(),
            category: "Electrical".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("slip_ring_poles", 8),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(360),
            lead_time_days: 7,
            solid_name: Some("slip_ring_housing".into()),
        },
        SuperBomItem {
            item_no: 52,
            part_id: PartId::new("VT-SLIP-12P"),
            description: "12-Pole Heavy-Duty Slip Ring Collector Assembly".into(),
            category: "Electrical".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("slip_ring_poles", 12),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(540),
            lead_time_days: 10,
            solid_name: Some("slip_ring_housing".into()),
        },
        SuperBomItem {
            item_no: 60,
            part_id: PartId::new("VT-CABLE-PURHF"),
            description: "Flexible PUR-HF Reeling Cable (active travel + 4 m dead wraps)".into(),
            category: "Cable".into(),
            unit: Unit::M,
            selection: Predicate::Always,
            quantity: QuantityExpr::Linear {
                base: dec(4),
                per_unit: dec_dp(105, 2),
                characteristic: "travel_length_m".into(),
            },
            unit_cost: usd_cents(780),
            lead_time_days: 4,
            solid_name: Some("cable_pack".into()),
        },
        SuperBomItem {
            item_no: 65,
            part_id: PartId::new("VT-CLAMP-SS316"),
            description: "316 Stainless Cable Strain-Relief Clamps".into(),
            category: "Hardware".into(),
            unit: Unit::Ea,
            selection: Predicate::Always,
            quantity: QuantityExpr::CeilStep {
                base: dec(2),
                per_step: dec(1),
                characteristic: "travel_length_m".into(),
                step_size: dec(25),
            },
            unit_cost: usd(18),
            lead_time_days: 3,
            solid_name: None,
        },
        SuperBomItem {
            item_no: 70,
            part_id: PartId::new("VT-CTRL-230V"),
            description: "230V Reversing Contactor & Thermal Overload Pack".into(),
            category: "Electrical".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("voltage", "230V"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(145),
            lead_time_days: 4,
            solid_name: None,
        },
        SuperBomItem {
            item_no: 71,
            part_id: PartId::new("VT-CTRL-400V"),
            description: "400V 3-Phase Reversing Contactor & Overload Pack".into(),
            category: "Electrical".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("voltage", "400V"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(175),
            lead_time_days: 4,
            solid_name: None,
        },
        SuperBomItem {
            item_no: 72,
            part_id: PartId::new("VT-CTRL-480V"),
            description: "480V UL/CSA 3-Phase Contactor & Overload Pack".into(),
            category: "Electrical".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("voltage", "480V"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(215),
            lead_time_days: 5,
            solid_name: None,
        },
        SuperBomItem {
            item_no: 80,
            part_id: PartId::new("VT-ATEX-Z2-KIT"),
            description: "ATEX Zone 2 Ex-ec Non-Sparking Enclosure & Bonding Kit".into(),
            category: "ATEX".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("atex_zone", "Zone2"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(420),
            lead_time_days: 12,
            solid_name: Some("slip_ring_housing".into()),
        },
        SuperBomItem {
            item_no: 81,
            part_id: PartId::new("VT-ATEX-Z1-KIT"),
            description: "ATEX Zone 1 Ex-d IIB T4 Flameproof Housing, Barrier & Glands".into(),
            category: "ATEX".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("atex_zone", "Zone1"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(1180),
            lead_time_days: 18,
            solid_name: Some("slip_ring_housing".into()),
        },
    ];

    let super_routing = vec![
        SuperRoutingOp {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-WELD-01"),
            description: "Weld & stress-relieve skid base and pedestal bracket".into(),
            selection: Predicate::Always,
            setup_minutes: QuantityExpr::fixed(30),
            run_minutes: QuantityExpr::Linear {
                base: dec(45),
                per_unit: dec_dp(5, 2),
                characteristic: "drum_diameter_mm".into(),
            },
            queue_minutes: dec(60),
            linked_plate_or_guide: Some("SOP-VT-WELD-01".into()),
        },
        SuperRoutingOp {
            seq: 20,
            work_center_id: WorkCenterId::new("WC-CNC-01"),
            description: "CNC bore main shaft bearing seats & motor mount flange".into(),
            selection: Predicate::Always,
            setup_minutes: QuantityExpr::fixed(35),
            run_minutes: QuantityExpr::Linear {
                base: dec(30),
                per_unit: dec_dp(4, 2),
                characteristic: "drum_diameter_mm".into(),
            },
            queue_minutes: dec(45),
            linked_plate_or_guide: Some("CNC-VT-PEDESTAL-BORE".into()),
        },
        SuperRoutingOp {
            seq: 30,
            work_center_id: WorkCenterId::new("WC-ASM-01"),
            description: "Assemble geared drive motor, reel drum & shaft bearings".into(),
            selection: Predicate::Always,
            setup_minutes: QuantityExpr::fixed(20),
            run_minutes: QuantityExpr::fixed(65),
            queue_minutes: dec(30),
            linked_plate_or_guide: None,
        },
        SuperRoutingOp {
            seq: 40,
            work_center_id: WorkCenterId::new("WC-WIND-01"),
            description: "Precision-wind PUR-HF reeling cable under back-tension".into(),
            selection: Predicate::Always,
            setup_minutes: QuantityExpr::fixed(15),
            run_minutes: QuantityExpr::Linear {
                base: dec(20),
                per_unit: dec_dp(65, 2),
                characteristic: "travel_length_m".into(),
            },
            queue_minutes: dec(20),
            linked_plate_or_guide: None,
        },
        SuperRoutingOp {
            seq: 50,
            work_center_id: WorkCenterId::new("WC-ASM-01"),
            description: "Wire slip ring collector poles & voltage contactor cabinet".into(),
            selection: Predicate::Always,
            setup_minutes: QuantityExpr::fixed(15),
            run_minutes: QuantityExpr::Linear {
                base: dec(20),
                per_unit: dec_dp(45, 1),
                characteristic: "slip_ring_poles".into(),
            },
            queue_minutes: dec(20),
            linked_plate_or_guide: None,
        },
        SuperRoutingOp {
            seq: 60,
            work_center_id: WorkCenterId::new("WC-ATEX-01"),
            description: "ATEX hazardous-area flamepath inspection, pressure & spark test".into(),
            selection: Predicate::neq("atex_zone", "None"),
            setup_minutes: QuantityExpr::fixed(40),
            run_minutes: QuantityExpr::fixed(95),
            queue_minutes: dec(120),
            linked_plate_or_guide: Some("ATEX-EXD-CERT-PROTOCOL".into()),
        },
        SuperRoutingOp {
            seq: 70,
            work_center_id: WorkCenterId::new("WC-TEST-01"),
            description: "Full-travel motorized payout/retract & hi-pot run-in test".into(),
            selection: Predicate::Always,
            setup_minutes: QuantityExpr::fixed(20),
            run_minutes: QuantityExpr::Linear {
                base: dec(30),
                per_unit: dec_dp(25, 2),
                characteristic: "travel_length_m".into(),
            },
            queue_minutes: dec(30),
            linked_plate_or_guide: None,
        },
    ];

    let pricing = PricingSchedule {
        currency: Currency::USD,
        base_price: dec(4200),
        rules: vec![
            PricingRule::OptionAdder {
                id: "PRC-VT-DRUM600".into(),
                description: "600 mm flanged steel drum upgrade".into(),
                condition: Predicate::eq("drum_diameter_mm", 600),
                amount: dec(750),
            },
            PricingRule::OptionAdder {
                id: "PRC-VT-DRUM800".into(),
                description: "800 mm heavy flanged steel drum upgrade".into(),
                condition: Predicate::eq("drum_diameter_mm", 800),
                amount: dec(1650),
            },
            PricingRule::OptionAdder {
                id: "PRC-VT-IEC100".into(),
                description: "IEC100 2.2 kW geared motor upgrade".into(),
                condition: Predicate::eq("motor_frame", "IEC100"),
                amount: dec(480),
            },
            PricingRule::OptionAdder {
                id: "PRC-VT-IEC132".into(),
                description: "IEC132 5.5 kW high-torque geared motor upgrade".into(),
                condition: Predicate::eq("motor_frame", "IEC132"),
                amount: dec(1150),
            },
            PricingRule::OptionAdder {
                id: "PRC-VT-BRKT-STD".into(),
                description: "Standard raised pedestal bracket".into(),
                condition: Predicate::eq("bracket_profile", "Standard"),
                amount: dec(220),
            },
            PricingRule::OptionAdder {
                id: "PRC-VT-BRKT-HVY".into(),
                description: "Heavy reinforced crane pedestal bracket".into(),
                condition: Predicate::eq("bracket_profile", "Heavy"),
                amount: dec(590),
            },
            PricingRule::OptionAdder {
                id: "PRC-VT-POLES-8".into(),
                description: "8-pole slip ring assembly".into(),
                condition: Predicate::eq("slip_ring_poles", 8),
                amount: dec(310),
            },
            PricingRule::OptionAdder {
                id: "PRC-VT-POLES-12".into(),
                description: "12-pole slip ring assembly".into(),
                condition: Predicate::eq("slip_ring_poles", 12),
                amount: dec(680),
            },
            PricingRule::OptionAdder {
                id: "PRC-VT-480V".into(),
                description: "480V UL/CSA electrical certification pack".into(),
                condition: Predicate::eq("voltage", "480V"),
                amount: dec(190),
            },
            PricingRule::OptionAdder {
                id: "PRC-VT-ATEX-Z2".into(),
                description: "ATEX Zone 2 Ex-ec hardware package".into(),
                condition: Predicate::eq("atex_zone", "Zone2"),
                amount: dec(950),
            },
            PricingRule::OptionAdder {
                id: "PRC-VT-ATEX-Z1".into(),
                description: "ATEX Zone 1 Ex-d IIB T4 flameproof hardware package".into(),
                condition: Predicate::eq("atex_zone", "Zone1"),
                amount: dec(2400),
            },
            PricingRule::FormulaSurcharge {
                id: "PRC-VT-CABLE-M".into(),
                description: "PUR-HF reeling cable & tension winding ($14.50/m)".into(),
                condition: Predicate::Always,
                expr: QuantityExpr::Linear {
                    base: dec(0),
                    per_unit: dec_dp(1450, 2),
                    characteristic: "travel_length_m".into(),
                },
            },
            PricingRule::PercentageSurcharge {
                id: "PRC-VT-ATEX-Z2-PCT".into(),
                description: "ATEX Zone 2 notified-body compliance surcharge (+8%)".into(),
                condition: Predicate::eq("atex_zone", "Zone2"),
                percent: dec(8),
            },
            PricingRule::PercentageSurcharge {
                id: "PRC-VT-ATEX-Z1-PCT".into(),
                description: "ATEX Zone 1 notified-body Ex-d certification surcharge (+18%)".into(),
                condition: Predicate::eq("atex_zone", "Zone1"),
                percent: dec(18),
            },
        ],
    };

    ProductModel {
        family_code: "VT-MCR".into(),
        name: "VoltTrack Motorized Cable Reel".into(),
        description: "Industrial motorized reeling drum with parallel-shaft helical drive, slip ring collector, and optional ATEX Ex-d flameproof protection.".into(),
        plant,
        revision: Revision::new("A"),
        characteristics,
        rules,
        super_bom,
        super_routing,
        work_centers,
        pricing,
    }
}

/// Parametric 3D CAD builder for `VT-MCR` (VoltTrack Motorized Cable Reel).
///
/// Physical layout (world mm, +Z up, reel shaft parallel to X):
/// - `frame_base`: structural skid plate at `z = 0..25`.
/// - `mounting_bracket`: L-shaped steel pedestal rising from `z = 25` with a gusseted foot extending
///   under the drive side (`x = -225..-105`, `z = 25..40`) and vertical bearing column (`x = -145..-105`).
/// - `reel_drum`: flanged steel spool centered on `shaft_z = 25 + drum_radius + bracket_lift`.
/// - `drive_motor`: parallel-shaft helical-geared IEC motor hanging `115 mm` below `shaft_z` on the `-X` side.
///   Pairing `IEC132` (`R=155 mm`) + `Compact` (`lift=45 mm`) + `400 mm` drum (`R=200 mm`) drops the motor
///   bottom to `z = 0 mm`, physically crashing into BOTH `frame_base` (`z = 0..25`) and the lower foot of
///   `mounting_bracket` (`z = 25..40`), caught directly by real `bomcad-fit`!
/// - `cable_pack`: coiled annular PUR-HF cable wrap nested between the drum flanges.
/// - `slip_ring_housing`: coaxial collector housing on the `+X` end (enlarged for ATEX Ex-d).
#[derive(Debug, Default, Clone, Copy)]
pub struct VoltTrackGeometryBuilder;

impl ParametricGeometryBuilder for VoltTrackGeometryBuilder {
    fn build_geometry(&self, config: &SolvedConfiguration) -> ConfiguratorResult<ParametricBuild> {
        let drum_dia = config.require_f64("drum_diameter_mm")?;
        let drum_radius = drum_dia / 2.0;
        let motor_frame = config.require_str("motor_frame")?;
        let bracket_profile = config.require_str("bracket_profile")?;
        let travel_m = config.require_f64("travel_length_m")?;
        let poles = config.require_int("slip_ring_poles")?;
        let atex_zone = config.require_str("atex_zone")?;

        let base_top_z = 25.0;

        let (bracket_lift, bracket_half_y) = match bracket_profile {
            "Compact" => (45.0, 110.0),
            "Standard" => (115.0, 125.0),
            "Heavy" => (155.0, 140.0),
            other => {
                return Err(ConfiguratorError::GeometryError(format!(
                    "unsupported bracket_profile '{other}'"
                )));
            }
        };

        let (motor_radius, motor_len) = match motor_frame {
            "IEC80" => (85.0, 220.0),
            "IEC100" => (110.0, 260.0),
            "IEC132" => (155.0, 320.0),
            other => {
                return Err(ConfiguratorError::GeometryError(format!(
                    "unsupported motor_frame '{other}'"
                )));
            }
        };

        let shaft_z = base_top_z + drum_radius + bracket_lift;
        let gear_drop_mm = 115.0;
        let motor_center_z = shaft_z - gear_drop_mm;
        let motor_x_max = -165.0;
        let motor_center_x = motor_x_max - motor_len / 2.0;

        // 1. frame_base
        let frame_base = box_solid(
            "frame_base",
            [-520.0, -260.0, 0.0],
            [340.0, 260.0, base_top_z],
            Some([0.22, 0.25, 0.29]),
        )?;

        // 2. mounting_bracket (L-shaped welded pedestal with gusseted toe foot)
        let mounting_bracket = l_bracket_y_solid(
            "mounting_bracket",
            -bracket_half_y,
            bracket_half_y,
            -225.0,
            -145.0,
            -105.0,
            base_top_z,
            40.0,
            shaft_z + 65.0,
            Some([0.85, 0.56, 0.08]),
        )?;

        // 3. reel_drum (flanged steel spool of exact outer diameter `drum_diameter_mm`)
        let hub_radius = drum_radius * 0.50;
        let reel_drum = revolved_x_solid(
            "reel_drum",
            [0.0, shaft_z],
            &[
                (-80.0, drum_radius),
                (-70.0, drum_radius),
                (-70.0, hub_radius),
                (90.0, hub_radius),
                (90.0, drum_radius),
                (100.0, drum_radius),
            ],
            40,
            Some([0.58, 0.62, 0.66]),
        )?;

        // 4. drive_motor (IEC frame cylinder)
        let drive_motor = cylinder_solid(
            "drive_motor",
            [motor_center_x, 0.0, motor_center_z],
            Axis::X,
            motor_radius,
            motor_len,
            36,
            Some([0.14, 0.36, 0.64]),
        )?;

        // 5. cable_pack (annular wound cable pack between drum flanges)
        let cable_inner_r = hub_radius + 3.0;
        let cable_outer_r = (hub_radius + 14.0 + travel_m * 0.60)
            .min(drum_radius - 12.0)
            .max(cable_inner_r + 12.0);
        let cable_pack = hollow_cylinder_solid(
            "cable_pack",
            [10.0, 0.0, shaft_z],
            Axis::X,
            cable_inner_r,
            cable_outer_r,
            152.0,
            36,
            Some([0.10, 0.10, 0.12]),
        )?;

        // 6. slip_ring_housing (scales with poles and ATEX Ex-d flameproof enclosure)
        let base_slip_len = match poles {
            4 => 90.0,
            8 => 130.0,
            12 => 170.0,
            p => 60.0 + (p as f64) * 9.0,
        };
        let is_atex = atex_zone != "None";
        let slip_len = if is_atex { base_slip_len + 25.0 } else { base_slip_len };
        let slip_radius = if is_atex { 85.0 } else { 65.0 };
        let slip_ring_housing = cylinder_solid(
            "slip_ring_housing",
            [120.0 + slip_len / 2.0, 0.0, shaft_z],
            Axis::X,
            slip_radius,
            slip_len,
            32,
            Some(if is_atex {
                [0.76, 0.18, 0.14]
            } else {
                [0.36, 0.40, 0.44]
            }),
        )?;

        let meta = json!({
            "generator": "bomcad-configurator",
            "family_code": "VT-MCR",
            "drum_diameter_mm": drum_dia,
            "motor_frame": motor_frame,
            "bracket_profile": bracket_profile,
            "travel_length_m": travel_m,
            "slip_ring_poles": poles,
            "atex_zone": atex_zone,
        });

        let scene = finalize_scene(
            vec![
                frame_base,
                mounting_bracket,
                reel_drum,
                drive_motor,
                slip_ring_housing,
                cable_pack,
            ],
            meta,
        )?;

        let fit_checks = vec![
            FitCheckSpec::pair(
                "VT-FIT-MOTOR-BASE",
                "Drive Motor to Structural Frame Base Clearance",
                "drive_motor",
                "frame_base",
                5.0,
                None,
                Some([0.0, 0.0, 1.0]),
            )
            .with_recommendation(
                "Switch bracket_profile from Compact to Standard/Heavy, increase drum_diameter_mm to >= 600 mm, or select a smaller motor_frame (IEC80/IEC100).",
            ),
            FitCheckSpec::pair(
                "VT-FIT-MOTOR-BRACKET",
                "Drive Motor to Mounting Bracket Foot Clearance",
                "drive_motor",
                "mounting_bracket",
                2.0,
                None,
                Some([-1.0, 0.0, 0.0]),
            )
            .with_recommendation(
                "Increase pedestal clearance by choosing Standard/Heavy bracket_profile or >= 600 mm drum_diameter_mm.",
            ),
            FitCheckSpec::pair(
                "VT-FIT-DRUM-BASE",
                "Reel Drum Flange to Frame Base Clearance",
                "reel_drum",
                "frame_base",
                15.0,
                None,
                Some([0.0, 0.0, 1.0]),
            ),
            FitCheckSpec::pair(
                "VT-FIT-DRUM-BRACKET",
                "Reel Drum Flange to Mounting Bracket Clearance",
                "reel_drum",
                "mounting_bracket",
                5.0,
                None,
                Some([1.0, 0.0, 0.0]),
            ),
            FitCheckSpec::pair(
                "VT-FIT-CABLE-DRUM",
                "Wound Cable Pack to Drum Core & Flanges Clearance",
                "cable_pack",
                "reel_drum",
                1.5,
                None,
                None,
            ),
            FitCheckSpec::pair(
                "VT-FIT-SLIPRING-DRUM",
                "Slip Ring Housing to Reel Drum Flange Clearance",
                "slip_ring_housing",
                "reel_drum",
                10.0,
                None,
                Some([1.0, 0.0, 0.0]),
            ),
        ];

        Ok(ParametricBuild { scene, fit_checks })
    }
}

// ============================================================================
// Product Family 2: Kitchen Soda Dispenser (HSM-CFG)
// ============================================================================

/// Returns both the declarative [`ProductModel`] and live 3D [`SodaDispenserGeometryBuilder`]
/// for the `HSM-CFG` Kitchen Soda Dispenser product family.
pub fn soda_dispenser_family() -> (ProductModel, SodaDispenserGeometryBuilder) {
    (soda_dispenser_model(), SodaDispenserGeometryBuilder)
}

/// Declarative configurable product model for `HSM-CFG` (Kitchen Soda Dispenser).
pub fn soda_dispenser_model() -> ProductModel {
    let plant = PlantId::new("US-02");
    let cal = BusinessCalendar::standard_mon_fri("US-02-STD");

    let mut work_centers = BTreeMap::new();
    for wc in [
        WorkCenter::new(
            "WC-SHEET-01",
            plant.clone(),
            "Fiber Laser & Press Brake Sheet Metal Cell",
            WorkCenterKind::Cnc,
            480,
            dec(68),
            dec(72),
            cal.clone(),
        ),
        WorkCenter::new(
            "WC-CNC-02",
            plant.clone(),
            "Food-Grade Acetal & Stainless 3-Axis Mill",
            WorkCenterKind::Cnc,
            480,
            dec(76),
            dec(85),
            cal.clone(),
        ),
        WorkCenter::new(
            "WC-ASM-02",
            plant.clone(),
            "Clean-Bench Beverage Dispenser Assembly",
            WorkCenterKind::Assembly,
            480,
            dec(62),
            dec(24),
            cal.clone(),
        ),
        WorkCenter::new(
            "WC-TEST-02",
            plant.clone(),
            "NSF Sanitize, Pressure & Dispense Test Bench",
            WorkCenterKind::TestBench,
            480,
            dec(70),
            dec(38),
            cal,
        ),
    ] {
        work_centers.insert(wc.id.clone(), wc);
    }

    let characteristics = vec![
        CharacteristicDef::required(
            "flavors",
            "Syrup Flavor Channels",
            Characteristic::IntRange {
                min: 2,
                max: 4,
                step: 2,
            },
        ),
        CharacteristicDef::required(
            "carbonator",
            "CO2 Carbonator Architecture",
            Characteristic::Enum(vec!["External".into(), "Integrated".into()]),
        ),
        CharacteristicDef::required(
            "chassis_depth_mm",
            "Countertop Enclosure Chassis Depth",
            Characteristic::IntRange {
                min: 280,
                max: 360,
                step: 80,
            },
        )
        .with_unit("mm"),
        CharacteristicDef::required(
            "voltage",
            "Mains Supply Voltage",
            Characteristic::Enum(vec!["120V".into(), "230V".into()]),
        ),
        CharacteristicDef::required(
            "finish",
            "Exterior Enclosure Finish",
            Characteristic::Enum(vec!["MatteBlack".into(), "BrushedSteel".into()]),
        ),
    ];

    let super_bom = vec![
        SuperBomItem {
            item_no: 10,
            part_id: PartId::new("HSM-CHASSIS-280"),
            description: "280 mm Compact Countertop U-Shell Chassis".into(),
            category: "Enclosure".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("chassis_depth_mm", 280),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(92),
            lead_time_days: 4,
            solid_name: Some("enclosure_chassis".into()),
        },
        SuperBomItem {
            item_no: 11,
            part_id: PartId::new("HSM-CHASSIS-360"),
            description: "360 mm Deep Countertop U-Shell Chassis".into(),
            category: "Enclosure".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("chassis_depth_mm", 360),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(128),
            lead_time_days: 4,
            solid_name: Some("enclosure_chassis".into()),
        },
        SuperBomItem {
            item_no: 20,
            part_id: PartId::new("HSM-COVER-280"),
            description: "280 mm Removable Gasketed Top Service Cover".into(),
            category: "Enclosure".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("chassis_depth_mm", 280),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(34),
            lead_time_days: 3,
            solid_name: Some("top_cover".into()),
        },
        SuperBomItem {
            item_no: 21,
            part_id: PartId::new("HSM-COVER-360"),
            description: "360 mm Removable Gasketed Top Service Cover".into(),
            category: "Enclosure".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("chassis_depth_mm", 360),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(44),
            lead_time_days: 3,
            solid_name: Some("top_cover".into()),
        },
        SuperBomItem {
            item_no: 30,
            part_id: PartId::new("HSM-MANIFOLD-2F"),
            description: "2-Channel CNC Food-Grade Dispense Manifold Block".into(),
            category: "Fluidics".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("flavors", 2),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(68),
            lead_time_days: 5,
            solid_name: Some("manifold_block".into()),
        },
        SuperBomItem {
            item_no: 31,
            part_id: PartId::new("HSM-MANIFOLD-4F"),
            description: "4-Channel CNC Food-Grade Dispense Manifold Block".into(),
            category: "Fluidics".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("flavors", 4),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(112),
            lead_time_days: 6,
            solid_name: Some("manifold_block".into()),
        },
        SuperBomItem {
            item_no: 40,
            part_id: PartId::new("HSM-PUMP-PERISTALTIC"),
            description: "24V Brushless Peristaltic Syrup Dosing Pump".into(),
            category: "Fluidics".into(),
            unit: Unit::Ea,
            selection: Predicate::Always,
            quantity: QuantityExpr::Linear {
                base: dec(0),
                per_unit: dec(1),
                characteristic: "flavors".into(),
            },
            unit_cost: usd(42),
            lead_time_days: 5,
            solid_name: Some("peristaltic_pumps".into()),
        },
        SuperBomItem {
            item_no: 45,
            part_id: PartId::new("HSM-TUBE-NSF51"),
            description: "NSF-51 Platinum-Cured Silicone Fluid Tubing & Check Valves".into(),
            category: "Fluidics".into(),
            unit: Unit::Ea,
            selection: Predicate::Always,
            quantity: QuantityExpr::Linear {
                base: dec(1),
                per_unit: dec(2),
                characteristic: "flavors".into(),
            },
            unit_cost: usd(9),
            lead_time_days: 3,
            solid_name: None,
        },
        SuperBomItem {
            item_no: 50,
            part_id: PartId::new("HSM-CARB-INT-01"),
            description: "Integrated 1.8 L 316L Stainless CO2 Carbonator Tank & Regulator".into(),
            category: "Carbonation".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("carbonator", "Integrated"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(195),
            lead_time_days: 8,
            solid_name: Some("carbonator_tank".into()),
        },
        SuperBomItem {
            item_no: 51,
            part_id: PartId::new("HSM-CARB-EXT-KIT"),
            description: "External CO2 Bulkhead Quick-Disconnect & Check Valve Kit".into(),
            category: "Carbonation".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("carbonator", "External"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(38),
            lead_time_days: 3,
            solid_name: None,
        },
        SuperBomItem {
            item_no: 60,
            part_id: PartId::new("HSM-PSU-120V"),
            description: "120V AC / 24V DC UL-Listed Power Supply & Controller PCB".into(),
            category: "Electrical".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("voltage", "120V"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(74),
            lead_time_days: 4,
            solid_name: None,
        },
        SuperBomItem {
            item_no: 61,
            part_id: PartId::new("HSM-PSU-230V"),
            description: "230V AC / 24V DC CE-Certified Power Supply & Controller PCB".into(),
            category: "Electrical".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("voltage", "230V"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(82),
            lead_time_days: 5,
            solid_name: None,
        },
        SuperBomItem {
            item_no: 70,
            part_id: PartId::new("HSM-FIN-MATTEBLK"),
            description: "Food-Safe Matte Black Powder Coat Finish".into(),
            category: "Finish".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("finish", "MatteBlack"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(22),
            lead_time_days: 2,
            solid_name: None,
        },
        SuperBomItem {
            item_no: 71,
            part_id: PartId::new("HSM-FIN-BRUSHSS"),
            description: "No. 4 Brushed 304 Stainless Passivated Finish".into(),
            category: "Finish".into(),
            unit: Unit::Ea,
            selection: Predicate::eq("finish", "BrushedSteel"),
            quantity: QuantityExpr::fixed(1),
            unit_cost: usd(54),
            lead_time_days: 3,
            solid_name: None,
        },
    ];

    let super_routing = vec![
        SuperRoutingOp {
            seq: 10,
            work_center_id: WorkCenterId::new("WC-SHEET-01"),
            description: "Laser cut, bend & apply exterior finish to chassis and cover".into(),
            selection: Predicate::Always,
            setup_minutes: QuantityExpr::fixed(18),
            run_minutes: QuantityExpr::Linear {
                base: dec(12),
                per_unit: dec_dp(4, 2),
                characteristic: "chassis_depth_mm".into(),
            },
            queue_minutes: dec(20),
            linked_plate_or_guide: None,
        },
        SuperRoutingOp {
            seq: 20,
            work_center_id: WorkCenterId::new("WC-CNC-02"),
            description: "CNC machine food-grade dispense manifold passages".into(),
            selection: Predicate::Always,
            setup_minutes: QuantityExpr::fixed(20),
            run_minutes: QuantityExpr::Linear {
                base: dec(18),
                per_unit: dec(6),
                characteristic: "flavors".into(),
            },
            queue_minutes: dec(15),
            linked_plate_or_guide: None,
        },
        SuperRoutingOp {
            seq: 30,
            work_center_id: WorkCenterId::new("WC-ASM-02"),
            description: "Mount peristaltic pump bank, manifold block & silicone fluidics".into(),
            selection: Predicate::Always,
            setup_minutes: QuantityExpr::fixed(10),
            run_minutes: QuantityExpr::Linear {
                base: dec(15),
                per_unit: dec(8),
                characteristic: "flavors".into(),
            },
            queue_minutes: dec(15),
            linked_plate_or_guide: None,
        },
        SuperRoutingOp {
            seq: 40,
            work_center_id: WorkCenterId::new("WC-ASM-02"),
            description: "Install integrated stainless CO2 carbonator vessel & relief manifold".into(),
            selection: Predicate::eq("carbonator", "Integrated"),
            setup_minutes: QuantityExpr::fixed(10),
            run_minutes: QuantityExpr::fixed(28),
            queue_minutes: dec(15),
            linked_plate_or_guide: Some("SOP-HSM-CARB-PRESSURE".into()),
        },
        SuperRoutingOp {
            seq: 50,
            work_center_id: WorkCenterId::new("WC-TEST-02"),
            description: "NSF sanitize, leak check & dispense flow-rate calibration".into(),
            selection: Predicate::Always,
            setup_minutes: QuantityExpr::fixed(10),
            run_minutes: QuantityExpr::Linear {
                base: dec(18),
                per_unit: dec(4),
                characteristic: "flavors".into(),
            },
            queue_minutes: dec(15),
            linked_plate_or_guide: None,
        },
    ];

    let pricing = PricingSchedule {
        currency: Currency::USD,
        base_price: dec(1290),
        rules: vec![
            PricingRule::OptionAdder {
                id: "PRC-HSM-4F".into(),
                description: "4-flavor manifold & dual-bank upgrade".into(),
                condition: Predicate::eq("flavors", 4),
                amount: dec(340),
            },
            PricingRule::OptionAdder {
                id: "PRC-HSM-CARB-INT".into(),
                description: "Integrated stainless CO2 carbonator system".into(),
                condition: Predicate::eq("carbonator", "Integrated"),
                amount: dec(490),
            },
            PricingRule::OptionAdder {
                id: "PRC-HSM-DEPTH-360".into(),
                description: "360 mm deep extended chassis".into(),
                condition: Predicate::eq("chassis_depth_mm", 360),
                amount: dec(160),
            },
            PricingRule::OptionAdder {
                id: "PRC-HSM-230V".into(),
                description: "230V CE international power module".into(),
                condition: Predicate::eq("voltage", "230V"),
                amount: dec(75),
            },
            PricingRule::OptionAdder {
                id: "PRC-HSM-BRUSHED".into(),
                description: "Brushed 304 stainless exterior finish".into(),
                condition: Predicate::eq("finish", "BrushedSteel"),
                amount: dec(145),
            },
            PricingRule::FormulaSurcharge {
                id: "PRC-HSM-FLAVOR-CAL".into(),
                description: "Per-channel peristaltic dosing calibration ($45/flavor)".into(),
                condition: Predicate::Always,
                expr: QuantityExpr::Linear {
                    base: dec(0),
                    per_unit: dec(45),
                    characteristic: "flavors".into(),
                },
            },
        ],
    };

    ProductModel {
        family_code: "HSM-CFG".into(),
        name: "Kitchen Soda Dispenser".into(),
        description: "Countertop multi-flavor carbonated beverage dispenser with modular peristaltic dosing and optional integrated CO2 carbonator.".into(),
        plant,
        revision: Revision::new("A"),
        characteristics,
        rules: Vec::new(),
        super_bom,
        super_routing,
        work_centers,
        pricing,
    }
}

/// Parametric 3D CAD builder for `HSM-CFG` (Kitchen Soda Dispenser).
///
/// Physical layout (world mm, +Z up, `-Y` front dispense bay, `+Y` rear bulkhead):
/// - `enclosure_chassis`: U-shaped exterior wall shell (`320 mm` wide, `chassis_depth_mm` deep,
///   `8 mm` wall thickness, `z = 0..290`).
/// - `manifold_block`: front dispense block (`y = 20..80`, `z = 115..205`).
/// - `peristaltic_pumps`: dosing pump rack directly behind the manifold (`y = 98..198`, `z = 20..160`).
/// - `carbonator_tank` (present when `carbonator == "Integrated"`): Ø115 mm × 220 mm vertical stainless
///   CO2 vessel bolted to the rear inner bulkhead with a `12 mm` thermal standoff
///   (`y_center = chassis_depth_mm - 8.0 - 12.0 - 57.5`).
///   - In the `360 mm` chassis (`y = 225..340`), it clears `peristaltic_pumps` by `+27.0 mm` and `enclosure_chassis` by `+12.0 mm`.
///   - In the shallow `280 mm` chassis (`y = 145..260`), it physically crashes `-53.0 mm` into `peristaltic_pumps`,
///     blocked at quote time by real `bomcad-fit`!
/// - `top_cover`: removable gasketed top lid (`z = 294..304`, `4.0 mm` gasket seating gap above chassis rim).
#[derive(Debug, Default, Clone, Copy)]
pub struct SodaDispenserGeometryBuilder;

impl ParametricGeometryBuilder for SodaDispenserGeometryBuilder {
    fn build_geometry(&self, config: &SolvedConfiguration) -> ConfiguratorResult<ParametricBuild> {
        let flavors = config.require_int("flavors")?;
        let carbonator = config.require_str("carbonator")?;
        let depth_mm = config.require_f64("chassis_depth_mm")?;
        let finish = config.require_str("finish")?;
        let voltage = config.require_str("voltage")?;

        let chassis_color = match finish {
            "BrushedSteel" => Some([0.74, 0.76, 0.79]),
            _ => Some([0.11, 0.12, 0.14]),
        };

        let wall_t = 8.0;
        let width_x = 320.0;
        let chassis_height = 290.0;

        // 1. enclosure_chassis (watertight U-channel shell)
        let enclosure_chassis = u_channel_z_solid(
            "enclosure_chassis",
            width_x,
            depth_mm,
            wall_t,
            0.0,
            chassis_height,
            chassis_color,
        )?;

        // 2. manifold_block
        let mf_half_x = if flavors >= 4 { 95.0 } else { 55.0 };
        let manifold_block = box_solid(
            "manifold_block",
            [-mf_half_x, 20.0, 115.0],
            [mf_half_x, 80.0, 205.0],
            Some([0.82, 0.85, 0.88]),
        )?;

        // 3. peristaltic_pumps
        let pump_half_x = if flavors >= 4 { 125.0 } else { 70.0 };
        let peristaltic_pumps = box_solid(
            "peristaltic_pumps",
            [-pump_half_x, 98.0, 20.0],
            [pump_half_x, 198.0, 160.0],
            Some([0.16, 0.48, 0.68]),
        )?;

        // 4. top_cover
        let top_cover = box_solid(
            "top_cover",
            [-width_x / 2.0, 0.0, 294.0],
            [width_x / 2.0, depth_mm, 304.0],
            chassis_color,
        )?;

        let mut solids = vec![
            enclosure_chassis,
            manifold_block,
            peristaltic_pumps,
            top_cover,
        ];

        let mut fit_checks = vec![
            FitCheckSpec::pair(
                "HSM-FIT-MANIFOLD-PUMPS",
                "Dispense Manifold to Peristaltic Pump Bank Clearance",
                "manifold_block",
                "peristaltic_pumps",
                5.0,
                None,
                Some([0.0, -1.0, 0.0]),
            ),
            FitCheckSpec::pair(
                "HSM-FIT-PUMPS-CHASSIS",
                "Peristaltic Pump Bank to Enclosure Chassis Wall Clearance",
                "peristaltic_pumps",
                "enclosure_chassis",
                5.0,
                None,
                Some([0.0, 0.0, 1.0]),
            ),
            FitCheckSpec::pair(
                "HSM-FIT-COVER-CHASSIS",
                "Top Cover to Enclosure Chassis Gasket Seating Gap",
                "top_cover",
                "enclosure_chassis",
                1.0,
                Some(10.0),
                Some([0.0, 0.0, 1.0]),
            ),
        ];

        // 5. carbonator_tank (only when Integrated)
        if carbonator == "Integrated" {
            let tank_r = 57.5;
            let tank_standoff = 12.0;
            let tank_center_y = (depth_mm - wall_t) - tank_standoff - tank_r;
            let carbonator_tank = cylinder_solid(
                "carbonator_tank",
                [0.0, tank_center_y, 130.0],
                Axis::Z,
                tank_r,
                220.0,
                36,
                Some([0.70, 0.74, 0.78]),
            )?;
            solids.push(carbonator_tank);

            fit_checks.push(
                FitCheckSpec::pair(
                    "HSM-FIT-CARB-PUMPS",
                    "Integrated CO2 Carbonator Tank to Peristaltic Pumps Clearance",
                    "carbonator_tank",
                    "peristaltic_pumps",
                    10.0,
                    None,
                    Some([0.0, 0.0, 1.0]),
                )
                .with_recommendation(
                    "Select the 360 mm deep chassis_depth_mm to fit the Integrated CO2 carbonator, or switch carbonator to External.",
                ),
            );
            fit_checks.push(
                FitCheckSpec::pair(
                    "HSM-FIT-CARB-CHASSIS",
                    "Integrated CO2 Carbonator Tank to Enclosure Chassis Clearance",
                    "carbonator_tank",
                    "enclosure_chassis",
                    5.0,
                    None,
                    Some([0.0, 0.0, 1.0]),
                )
                .with_recommendation(
                    "Increase chassis_depth_mm to 360 mm or switch to an External CO2 carbonator.",
                ),
            );
            fit_checks.push(FitCheckSpec::pair(
                "HSM-FIT-CARB-COVER",
                "Integrated CO2 Carbonator Tank to Top Cover Clearance",
                "carbonator_tank",
                "top_cover",
                10.0,
                None,
                Some([0.0, 0.0, -1.0]),
            ));
        }

        let meta = json!({
            "generator": "bomcad-configurator",
            "family_code": "HSM-CFG",
            "flavors": flavors,
            "carbonator": carbonator,
            "chassis_depth_mm": depth_mm,
            "voltage": voltage,
            "finish": finish,
        });

        let scene = finalize_scene(solids, meta)?;
        Ok(ParametricBuild { scene, fit_checks })
    }
}
