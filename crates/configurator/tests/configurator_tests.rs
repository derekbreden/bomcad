use std::collections::BTreeMap;
use std::sync::Arc;

use bomcad_configurator::{
    Axis, Characteristic, CharacteristicDef, CharacteristicValue, ComparisonOp, ConfigurationInput,
    ConfigurationSolver, ConfiguratorError, ConfiguredQuoteEngine, ConstraintRule, FitCheckSpec,
    NumericExpr, ParametricBuild, ParametricGeometryBuilder, Predicate, PricingSchedule,
    ProductModel, QuoteStatus, SolvedConfiguration, box_solid, cylinder_solid, finalize_scene,
    hollow_cylinder_solid, l_bracket_y_solid, revolved_x_solid, soda_dispenser_family,
    u_channel_z_solid, volttrack_family, volttrack_model,
};
use bomcad_erp_core::{Currency, PlantId, Revision, Unit};
use bomcad_query::Prepared;
use rust_decimal::Decimal;

fn vt_base_input() -> ConfigurationInput {
    ConfigurationInput::new()
        .with("drum_diameter_mm", 600)
        .with("motor_frame", "IEC100")
        .with("bracket_profile", "Standard")
        .with("travel_length_m", 60)
        .with("voltage", "400V")
        .with("slip_ring_poles", 8)
        .with("atex_zone", "None")
}

#[test]
fn solver_detects_constraint_conflicts_with_exact_rule_ids() {
    let model = volttrack_model();

    // 1. NumericComparison violation: travel_length_m > 80 requires drum_diameter_mm >= 600 (R-VT-01)
    let bad_drum = vt_base_input()
        .with("travel_length_m", 100)
        .with("drum_diameter_mm", 400);
    let err = ConfigurationSolver::solve_and_validate(&model, &bad_drum)
        .expect_err("100 m travel on 400 mm drum must violate R-VT-01");
    match err {
        ConfiguratorError::ConstraintConflict(violations) => {
            assert!(
                violations.iter().any(|v| v.rule_id == "R-VT-01"),
                "expected R-VT-01, got {violations:?}"
            );
            assert!(
                violations[0].explanation.contains("600"),
                "expected human-readable explanation, got {}",
                violations[0].explanation
            );
        }
        other => panic!("expected ConstraintConflict, got {other:?}"),
    }

    // 2. NumericComparison tier 2: travel_length_m > 120 requires drum_diameter_mm >= 800 (R-VT-02)
    let bad_drum_long = vt_base_input()
        .with("travel_length_m", 140)
        .with("drum_diameter_mm", 600);
    let err = ConfigurationSolver::solve_and_validate(&model, &bad_drum_long)
        .expect_err("140 m travel on 600 mm drum must violate R-VT-02");
    match err {
        ConfiguratorError::ConstraintConflict(violations) => {
            assert!(
                violations.iter().any(|v| v.rule_id == "R-VT-02"),
                "expected R-VT-02, got {violations:?}"
            );
        }
        other => panic!("expected ConstraintConflict, got {other:?}"),
    }

    // 3. Excludes (R-VT-03) + Requires (R-VT-04): ATEX Zone1 with 230V and IEC80
    let bad_atex = vt_base_input()
        .with("atex_zone", "Zone1")
        .with("voltage", "230V")
        .with("motor_frame", "IEC80");
    let err = ConfigurationSolver::solve_and_validate(&model, &bad_atex)
        .expect_err("Zone1 + 230V + IEC80 must violate R-VT-03 and R-VT-04");
    match err {
        ConfiguratorError::ConstraintConflict(violations) => {
            let ids: Vec<&str> = violations.iter().map(|v| v.rule_id.as_str()).collect();
            assert!(ids.contains(&"R-VT-03"), "expected R-VT-03 in {ids:?}");
            assert!(ids.contains(&"R-VT-04"), "expected R-VT-04 in {ids:?}");
        }
        other => panic!("expected ConstraintConflict, got {other:?}"),
    }

    // 4. CompatibilityTable violation: 230V + IEC132 (R-VT-05)
    let bad_table = vt_base_input()
        .with("voltage", "230V")
        .with("motor_frame", "IEC132");
    let err = ConfigurationSolver::solve_and_validate(&model, &bad_table)
        .expect_err("230V + IEC132 must violate compatibility table R-VT-05");
    match err {
        ConfiguratorError::ConstraintConflict(violations) => {
            assert!(
                violations.iter().any(|v| v.rule_id == "R-VT-05"),
                "expected R-VT-05, got {violations:?}"
            );
        }
        other => panic!("expected ConstraintConflict, got {other:?}"),
    }

    // 5. Domain validation: misaligned step & out-of-range
    let misaligned = vt_base_input().with("drum_diameter_mm", 500);
    assert!(matches!(
        ConfigurationSolver::solve_and_validate(&model, &misaligned),
        Err(ConfiguratorError::DomainViolation { ref characteristic, .. }) if characteristic == "drum_diameter_mm"
    ));

    let out_of_range = vt_base_input().with("travel_length_m", 200);
    assert!(matches!(
        ConfigurationSolver::solve_and_validate(&model, &out_of_range),
        Err(ConfiguratorError::DomainViolation { ref characteristic, .. }) if characteristic == "travel_length_m"
    ));

    // 6. Completeness check
    let incomplete = ConfigurationInput::new()
        .with("drum_diameter_mm", 600)
        .with("voltage", "400V");
    match ConfigurationSolver::solve_and_validate(&model, &incomplete) {
        Err(ConfiguratorError::IncompleteConfiguration(missing)) => {
            assert!(missing.contains(&"motor_frame".to_string()));
            assert!(missing.contains(&"bracket_profile".to_string()));
            assert!(missing.contains(&"travel_length_m".to_string()));
            assert!(missing.contains(&"slip_ring_poles".to_string()));
        }
        other => panic!("expected IncompleteConfiguration, got {other:?}"),
    }
}

#[test]
fn solver_prunes_available_domains_and_propagates_forced_values() {
    let model = volttrack_model();

    // Travel = 100 m -> 400 mm drum pruned by R-VT-01, leaving [600, 800]
    let partial_100 = ConfigurationInput::new().with("travel_length_m", 100);
    let drum_dom = ConfigurationSolver::available_options(&model, &partial_100, "drum_diameter_mm")
        .expect("available_options succeeds");
    assert_eq!(
        drum_dom.allowed,
        vec![CharacteristicValue::Int(600), CharacteristicValue::Int(800)]
    );
    assert_eq!(drum_dom.pruned.len(), 1);
    assert_eq!(drum_dom.pruned[0].value, CharacteristicValue::Int(400));
    assert_eq!(drum_dom.pruned[0].rule_id, "R-VT-01");
    assert_eq!(
        drum_dom.numeric_bounds,
        Some((Decimal::from(600), Decimal::from(800)))
    );

    // Travel = 135 m -> only 800 mm drum survives, AND solver propagates drum_diameter_mm = 800 automatically!
    let partial_135 = ConfigurationInput::new()
        .with("travel_length_m", 135)
        .with("motor_frame", "IEC132")
        .with("bracket_profile", "Heavy")
        .with("voltage", "480V")
        .with("slip_ring_poles", 12);
    let solved = ConfigurationSolver::solve_and_validate(&model, &partial_135)
        .expect("drum_diameter_mm should propagate to 800 and atex_zone default to None");
    assert_eq!(solved.require_int("drum_diameter_mm").unwrap(), 800);
    assert!(solved.propagated.contains("drum_diameter_mm"));
    assert_eq!(solved.require_str("atex_zone").unwrap(), "None");
    assert!(solved.defaulted.contains("atex_zone"));

    // ATEX Zone 1 -> voltage prunes 230V (R-VT-03) and motor_frame prunes IEC80 (R-VT-04)
    let partial_z1 = ConfigurationInput::new().with("atex_zone", "Zone1");
    let voltage_dom = ConfigurationSolver::available_options(&model, &partial_z1, "voltage")
        .expect("voltage domain");
    assert_eq!(
        voltage_dom.allowed,
        vec![CharacteristicValue::from("400V"), CharacteristicValue::from("480V")]
    );
    assert_eq!(voltage_dom.pruned.len(), 1);
    assert_eq!(voltage_dom.pruned[0].value, CharacteristicValue::from("230V"));
    assert_eq!(voltage_dom.pruned[0].rule_id, "R-VT-03");

    let motor_dom = ConfigurationSolver::available_options(&model, &partial_z1, "motor_frame")
        .expect("motor domain");
    assert_eq!(
        motor_dom.allowed,
        vec![CharacteristicValue::from("IEC100"), CharacteristicValue::from("IEC132")]
    );
    assert_eq!(motor_dom.pruned.len(), 1);
    assert_eq!(motor_dom.pruned[0].rule_id, "R-VT-04");

    // 230V -> motor_frame prunes IEC132 via CompatibilityTable R-VT-05
    let partial_230 = ConfigurationInput::new().with("voltage", "230V");
    let motor_230 = ConfigurationSolver::available_options(&model, &partial_230, "motor_frame")
        .expect("motor domain for 230V");
    assert_eq!(
        motor_230.allowed,
        vec![CharacteristicValue::from("IEC80"), CharacteristicValue::from("IEC100")]
    );
    assert_eq!(motor_230.pruned[0].value, CharacteristicValue::from("IEC132"));
    assert_eq!(motor_230.pruned[0].rule_id, "R-VT-05");
}

#[test]
fn solver_handles_bool_and_decimal_range_characteristics() {
    let model = ProductModel {
        family_code: "TEST-DEC-BOOL".into(),
        name: "Pressure Vessel Test Model".into(),
        description: "Tests Bool and DecimalRange domain constraints.".into(),
        plant: PlantId::new("US-01"),
        revision: Revision::new("A"),
        characteristics: vec![
            CharacteristicDef::required("high_pressure", "High Pressure Rating", Characteristic::Bool),
            CharacteristicDef::required(
                "wall_thickness_mm",
                "Shell Wall Thickness",
                Characteristic::DecimalRange {
                    min: Decimal::new(15, 1), // 1.5 mm
                    max: Decimal::new(60, 1), // 6.0 mm
                    step: Decimal::new(5, 1), // 0.5 mm
                },
            ),
        ],
        rules: vec![ConstraintRule::NumericComparison {
            id: "R-PRESS-WALL".into(),
            when: Predicate::eq("high_pressure", true),
            characteristic: "wall_thickness_mm".into(),
            op: ComparisonOp::Gte,
            threshold: NumericExpr::constant(Decimal::new(35, 1)),
            explanation: "High pressure mode requires wall_thickness_mm >= 3.5 mm.".into(),
        }],
        super_bom: Vec::new(),
        super_routing: Vec::new(),
        work_centers: BTreeMap::new(),
        pricing: PricingSchedule {
            currency: Currency::USD,
            base_price: Decimal::from(500),
            rules: Vec::new(),
        },
    };

    let partial = ConfigurationInput::new().with("high_pressure", true);
    let wall_dom = ConfigurationSolver::available_options(&model, &partial, "wall_thickness_mm")
        .expect("decimal range domain");
    assert_eq!(
        wall_dom.numeric_bounds,
        Some((Decimal::new(35, 1), Decimal::new(60, 1)))
    );
    assert!(wall_dom.pruned.iter().any(|p| p.rule_id == "R-PRESS-WALL"));

    let valid = ConfigurationInput::new()
        .with("high_pressure", true)
        .with("wall_thickness_mm", Decimal::new(40, 1));
    let solved = ConfigurationSolver::solve_and_validate(&model, &valid).expect("valid");
    assert!(solved.require_bool("high_pressure").unwrap());
    assert_eq!(solved.require_decimal("wall_thickness_mm").unwrap(), Decimal::from(4));

    let bad_step = ConfigurationInput::new()
        .with("high_pressure", false)
        .with("wall_thickness_mm", Decimal::new(23, 1)); // 2.3 not multiple of 0.5
    assert!(matches!(
        ConfigurationSolver::solve_and_validate(&model, &bad_step),
        Err(ConfiguratorError::DomainViolation { .. })
    ));
}

#[test]
fn volttrack_valid_atex_quote_verifies_3d_geometry_bom_routing_pricing_and_mesh() {
    let (model, builder) = volttrack_family();
    let engine = ConfiguredQuoteEngine::new();

    let input = ConfigurationInput::new()
        .with("drum_diameter_mm", 600)
        .with("motor_frame", "IEC132")
        .with("bracket_profile", "Standard")
        .with("travel_length_m", 100)
        .with("voltage", "400V")
        .with("slip_ring_poles", 8)
        .with("atex_zone", "Zone1");

    let quote = engine
        .configure_and_verify(&model, &builder, &input)
        .expect("valid VT-MCR quote should configure");

    println!(
        "\n[VT-MCR VERIFIED QUOTE] status={:?} price={} cost={} margin={} ({}%), lead={}d",
        quote.status,
        quote.manufacturing.pricing.list_price,
        quote.manufacturing.pricing.total_cost,
        quote.manufacturing.pricing.gross_margin,
        quote.manufacturing.pricing.margin_percent,
        quote.manufacturing.total_lead_days,
    );
    for fit in &quote.fit_results {
        println!(
            "  FIT {} ({:?} vs {:?}): state={} passed={} gap={:.2}mm interference={:.3}mm3",
            fit.spec_id, fit.side_a, fit.side_b, fit.fit_state, fit.passed, fit.gap_mm, fit.interference_mm3
        );
    }

    assert_eq!(quote.status, QuoteStatus::Verified);
    assert!(quote.is_verified());
    assert!(quote.violations.is_empty());
    assert_eq!(quote.fit_results.len(), 6);
    for fit in &quote.fit_results {
        assert!(fit.passed, "expected fit '{}' to pass: {fit:?}", fit.spec_id);
        assert!(
            fit.gap_mm >= fit.target_min_gap_mm - 1e-3,
            "fit '{}' gap {:.3} < min {:.3}",
            fit.spec_id,
            fit.gap_mm,
            fit.target_min_gap_mm
        );
        assert_eq!(fit.interference_mm3, 0.0);
    }

    // Verify all 6 solids exist and are closed manifolds with positive volume.
    assert_eq!(quote.scene.solids.len(), 6);
    let prepared = Prepared::new(Arc::new(quote.scene.clone()));
    for idx in 0..quote.scene.solids.len() {
        let mesh = prepared.mesh(idx).expect("mesh builds");
        let solid = mesh.solid().expect("every generated solid must be watertight manifold");
        assert!(solid.volume() > 1000.0, "solid '{}' volume must be positive", mesh.name);
    }

    // Verify Super-BOM explosion
    let bom = &quote.manufacturing.bom;
    let part_ids: Vec<&str> = bom.lines.iter().map(|l| l.part_id.as_str()).collect();
    assert!(part_ids.contains(&"VT-FRAME-BASE-01"));
    assert!(part_ids.contains(&"VT-BRKT-STANDARD"));
    assert!(part_ids.contains(&"VT-DRUM-600"));
    assert!(part_ids.contains(&"VT-MTR-IEC132"));
    assert!(part_ids.contains(&"VT-SLIP-08P"));
    assert!(part_ids.contains(&"VT-CABLE-PURHF"));
    assert!(part_ids.contains(&"VT-CTRL-400V"));
    assert!(part_ids.contains(&"VT-ATEX-Z1-KIT"));
    assert!(!part_ids.contains(&"VT-ATEX-Z2-KIT"));

    let cable_line = bom
        .lines
        .iter()
        .find(|l| l.part_id.as_str() == "VT-CABLE-PURHF")
        .unwrap();
    // 4 + 1.05 * 100 = 109 m
    assert_eq!(cable_line.qty.value, Decimal::from(109));
    assert_eq!(cable_line.qty.unit, Unit::M);

    let clamp_line = bom
        .lines
        .iter()
        .find(|l| l.part_id.as_str() == "VT-CLAMP-SS316")
        .unwrap();
    // 2 + ceil(100 / 25) = 6 ea
    assert_eq!(clamp_line.qty.value, Decimal::from(6));

    // Verify real bomcad_ops::Routing explosion
    let routing = &quote.manufacturing.routing;
    assert_eq!(routing.operations.len(), 7);
    let atex_op = routing.operation(60).expect("ATEX op 60 must be present");
    assert_eq!(atex_op.work_center_id.as_str(), "WC-ATEX-01");
    let wind_op = routing.operation(40).expect("winding op 40");
    // 20 + 0.65 * 100 = 85 min
    assert_eq!(wind_op.run_minutes_per_unit, Decimal::from(85));
    let wire_op = routing.operation(50).expect("wiring op 50");
    // 20 + 4.5 * 8 = 56 min
    assert_eq!(wire_op.run_minutes_per_unit, Decimal::from(56));

    // Verify ATEX pricing: base 4200 + drum600 750 + iec132 1150 + std_brkt 220 + 8p 310 + z1 2400 + cable 1450 = 10480
    // + 18% ATEX Zone 1 surcharge = 1886.40 => 12366.40
    let pricing = &quote.manufacturing.pricing;
    assert_eq!(pricing.list_price.amount, Decimal::new(1236640, 2));
    assert!(pricing.breakdown.iter().any(|b| b.rule_id == "PRC-VT-ATEX-Z1-PCT"));
    assert!(pricing.total_cost.is_positive());
    assert!(pricing.gross_margin.is_positive());
    assert!(pricing.margin_percent > Decimal::from(30));
    assert!(quote.manufacturing.total_lead_days >= 20);

    // Verify .mesh binary export and canonical bomcad-io round-trip
    let dir = tempfile::tempdir().expect("tempdir");
    let mesh_path = dir.path().join("vt_mcr_verified.mesh");
    quote.write_mesh_file(&mesh_path).expect("write .mesh");
    let reloaded = bomcad_io::load(&mesh_path, &bomcad_io::LoadOptions::default())
        .expect("bomcad-io must decode written .mesh cleanly");
    assert_eq!(reloaded.solids.len(), 6);
    assert_eq!(reloaded.digest, quote.scene.digest);
}

#[test]
fn volttrack_clashing_iec132_compact_400mm_is_blocked_by_real_bomcad_fit() {
    let (model, builder) = volttrack_family();
    let engine = ConfiguredQuoteEngine::new();

    // CRITICAL GEOMETRIC PROOF: IEC132 + Compact + 400mm drum physically collides!
    let clashing = ConfigurationInput::new()
        .with("drum_diameter_mm", 400)
        .with("motor_frame", "IEC132")
        .with("bracket_profile", "Compact")
        .with("travel_length_m", 50)
        .with("voltage", "400V")
        .with("slip_ring_poles", 8)
        .with("atex_zone", "None");

    let blocked = engine
        .configure_and_verify(&model, &builder, &clashing)
        .expect("declarative rules pass; 3D geometry check must execute and block quote");

    println!("\n[VT-MCR BLOCKED QUOTE] status={:?}", blocked.status);
    for v in &blocked.violations {
        println!(
            "  VIOLATION {} ({:?} vs {:?}): gap={:.2}mm interference={:.1}mm3 state={}\n    rec: {}",
            v.spec_id, v.side_a, v.side_b, v.gap_mm, v.interference_mm3, v.fit_state, v.recommendation
        );
    }

    assert_eq!(blocked.status, QuoteStatus::BlockedByGeometry);
    assert!(!blocked.is_verified());

    // Must catch drive_motor intersecting frame_base AND mounting_bracket with negative gap & positive interference_mm3!
    let base_hit = blocked
        .violations
        .iter()
        .find(|v| v.spec_id == "VT-FIT-MOTOR-BASE")
        .expect("expected VT-FIT-MOTOR-BASE collision");
    assert_eq!(base_hit.fit_state, "cuts");
    assert!(
        base_hit.gap_mm < -20.0,
        "expected ~-25mm penetration into frame_base, got {:.3} mm",
        base_hit.gap_mm
    );
    assert!(
        base_hit.interference_mm3 > 100_000.0,
        "expected large real interference volume, got {:.1} mm³",
        base_hit.interference_mm3
    );
    assert_eq!(base_hit.side_a, vec!["drive_motor"]);
    assert_eq!(base_hit.side_b, vec!["frame_base"]);
    assert!(base_hit.recommendation.contains("Standard/Heavy"));

    let bracket_hit = blocked
        .violations
        .iter()
        .find(|v| v.spec_id == "VT-FIT-MOTOR-BRACKET")
        .expect("expected VT-FIT-MOTOR-BRACKET collision");
    assert_eq!(bracket_hit.fit_state, "cuts");
    assert!(
        bracket_hit.gap_mm < -5.0,
        "expected negative clearance into mounting_bracket foot, got {:.3} mm",
        bracket_hit.gap_mm
    );
    assert!(
        bracket_hit.interference_mm3 > 50_000.0,
        "expected large real interference volume with mounting_bracket, got {:.1} mm³",
        bracket_hit.interference_mm3
    );

    // Now prove EVERY engineering remediation passes cleanly through real bomcad-fit:
    for (label, fixed_input) in [
        ("Standard bracket", clashing.clone().with("bracket_profile", "Standard")),
        ("Heavy bracket", clashing.clone().with("bracket_profile", "Heavy")),
        ("600mm drum", clashing.clone().with("drum_diameter_mm", 600)),
        ("800mm drum", clashing.clone().with("drum_diameter_mm", 800)),
        ("IEC100 motor", clashing.clone().with("motor_frame", "IEC100")),
    ] {
        let verified = engine
            .configure_and_verify(&model, &builder, &fixed_input)
            .expect("remediated config builds");
        assert_eq!(
            verified.status,
            QuoteStatus::Verified,
            "expected '{label}' to verify cleanly, violations: {:?}",
            verified.violations
        );
        assert!(verified.violations.is_empty());
        assert!(verified.fit_results.iter().all(|f| f.passed && f.interference_mm3 == 0.0));
    }
}

#[test]
fn soda_dispenser_valid_360mm_integrated_and_280mm_external_quotes_verify() {
    let (model, builder) = soda_dispenser_family();
    let engine = ConfiguredQuoteEngine::new();

    // 1. Valid 360mm deep chassis with Integrated CO2 carbonator
    let integrated_360 = ConfigurationInput::new()
        .with("flavors", 4)
        .with("carbonator", "Integrated")
        .with("chassis_depth_mm", 360)
        .with("voltage", "230V")
        .with("finish", "BrushedSteel");

    let quote = engine
        .configure_and_verify(&model, &builder, &integrated_360)
        .expect("360mm integrated dispenser builds");

    println!(
        "\n[HSM-CFG 360mm INTEGRATED VERIFIED] status={:?} price={} cost={} margin={}%",
        quote.status,
        quote.manufacturing.pricing.list_price,
        quote.manufacturing.pricing.total_cost,
        quote.manufacturing.pricing.margin_percent,
    );
    for fit in &quote.fit_results {
        println!(
            "  FIT {} ({:?} vs {:?}): state={} passed={} gap={:.2}mm interference={:.3}mm3",
            fit.spec_id, fit.side_a, fit.side_b, fit.fit_state, fit.passed, fit.gap_mm, fit.interference_mm3
        );
    }

    assert_eq!(quote.status, QuoteStatus::Verified);
    assert!(quote.violations.is_empty());
    assert_eq!(quote.scene.solids.len(), 5);
    assert!(quote.scene.solids.iter().any(|s| s.name == "carbonator_tank"));
    assert_eq!(quote.fit_results.len(), 6);
    assert!(quote.fit_results.iter().all(|f| f.passed && f.interference_mm3 == 0.0));

    // Verify bounded gasket gap fit check on top_cover vs enclosure_chassis
    let cover_fit = quote
        .fit_results
        .iter()
        .find(|f| f.spec_id == "HSM-FIT-COVER-CHASSIS")
        .unwrap();
    assert!((cover_fit.gap_mm - 4.0).abs() < 0.05, "expected ~4.0mm gasket gap, got {}", cover_fit.gap_mm);

    // Verify Super-BOM & Super-Routing explosion
    let pumps = quote
        .manufacturing
        .bom
        .lines
        .iter()
        .find(|l| l.part_id.as_str() == "HSM-PUMP-PERISTALTIC")
        .unwrap();
    assert_eq!(pumps.qty.value, Decimal::from(4));
    assert!(
        quote
            .manufacturing
            .bom
            .lines
            .iter()
            .any(|l| l.part_id.as_str() == "HSM-CARB-INT-01")
    );
    assert!(quote.manufacturing.routing.operation(40).is_some());

    // Pricing: 1290 + 340 (4F) + 490 (Int) + 160 (360) + 75 (230V) + 145 (Brushed) + 180 (4*45) = 2680.00
    assert_eq!(quote.manufacturing.pricing.list_price.amount, Decimal::from(2680));
    assert!(quote.manufacturing.pricing.gross_margin.is_positive());

    // 2. Valid 280mm shallow chassis with External carbonator (no carbonator_tank solid)
    let external_280 = ConfigurationInput::new()
        .with("flavors", 2)
        .with("carbonator", "External")
        .with("chassis_depth_mm", 280)
        .with("voltage", "120V")
        .with("finish", "MatteBlack");

    let ext_quote = engine
        .configure_and_verify(&model, &builder, &external_280)
        .expect("280mm external dispenser builds");
    assert_eq!(ext_quote.status, QuoteStatus::Verified);
    assert_eq!(ext_quote.scene.solids.len(), 4);
    assert!(!ext_quote.scene.solids.iter().any(|s| s.name == "carbonator_tank"));
    assert!(ext_quote.manufacturing.routing.operation(40).is_none());
}

#[test]
fn soda_dispenser_integrated_carbonator_in_280mm_chassis_is_blocked_by_real_bomcad_fit() {
    let (model, builder) = soda_dispenser_family();
    let engine = ConfiguredQuoteEngine::new();

    // CRITICAL GEOMETRIC PROOF: Integrated carbonator inside shallow 280 mm chassis clashes with peristaltic_pumps!
    let clashing = ConfigurationInput::new()
        .with("flavors", 4)
        .with("carbonator", "Integrated")
        .with("chassis_depth_mm", 280)
        .with("voltage", "120V")
        .with("finish", "MatteBlack");

    let blocked = engine
        .configure_and_verify(&model, &builder, &clashing)
        .expect("3D geometry check must run and catch the collision");

    println!("\n[HSM-CFG 280mm INTEGRATED BLOCKED] status={:?}", blocked.status);
    for v in &blocked.violations {
        println!(
            "  VIOLATION {} ({:?} vs {:?}): gap={:.2}mm interference={:.1}mm3 state={}\n    rec: {}",
            v.spec_id, v.side_a, v.side_b, v.gap_mm, v.interference_mm3, v.fit_state, v.recommendation
        );
    }

    assert_eq!(blocked.status, QuoteStatus::BlockedByGeometry);
    assert!(!blocked.is_verified());

    let carb_hit = blocked
        .violations
        .iter()
        .find(|v| v.spec_id == "HSM-FIT-CARB-PUMPS")
        .expect("expected HSM-FIT-CARB-PUMPS collision");
    assert_eq!(carb_hit.fit_state, "cuts");
    assert!(
        carb_hit.gap_mm < -20.0,
        "expected deep collision between carbonator_tank and peristaltic_pumps, got {:.3} mm",
        carb_hit.gap_mm
    );
    assert!(
        carb_hit.interference_mm3 > 200_000.0,
        "expected large real interference volume, got {:.1} mm³",
        carb_hit.interference_mm3
    );
    assert_eq!(carb_hit.side_a, vec!["carbonator_tank"]);
    assert_eq!(carb_hit.side_b, vec!["peristaltic_pumps"]);
    assert!(carb_hit.recommendation.contains("360 mm"));
    assert!(carb_hit.recommendation.contains("External"));

    // Verify diagnostic .mesh bytes still serialize cleanly so engineering can inspect the clash in 3D!
    let mesh_bytes = blocked.to_mesh_bytes().expect(".mesh bytes");
    assert!(!mesh_bytes.is_empty());
}

#[test]
fn contrapositive_domain_pruning_and_compatibility_table_propagation() {
    let model = volttrack_model();

    // Choosing 400 mm drum contrapositively prunes all travel_length_m > 80 via R-VT-01!
    let small_drum = ConfigurationInput::new().with("drum_diameter_mm", 400);
    let travel_dom = ConfigurationSolver::available_options(&model, &small_drum, "travel_length_m")
        .expect("travel domain");
    assert_eq!(
        travel_dom.numeric_bounds,
        Some((Decimal::from(20), Decimal::from(80)))
    );
    assert!(travel_dom.allowed.contains(&CharacteristicValue::Int(80)));
    assert!(!travel_dom.allowed.contains(&CharacteristicValue::Int(81)));
    assert!(
        travel_dom
            .pruned
            .iter()
            .any(|p| p.value == CharacteristicValue::Int(100) && p.rule_id == "R-VT-01")
    );

    // Choosing 480V + drum 400 + IEC80 is impossible, while choosing 230V + drum 800 forces motor_frame = IEC100!
    // (R-VT-05 allows 230V with [IEC80, IEC100], R-VT-06 requires drum 800 with [IEC100, IEC132] -> intersection = {IEC100}!)
    let forced_motor = ConfigurationInput::new()
        .with("drum_diameter_mm", 800)
        .with("bracket_profile", "Heavy")
        .with("travel_length_m", 130)
        .with("voltage", "230V")
        .with("slip_ring_poles", 8);
    let solved = ConfigurationSolver::solve_and_validate(&model, &forced_motor)
        .expect("intersection of R-VT-05 and R-VT-06 must propagate motor_frame = IEC100");
    assert_eq!(solved.require_str("motor_frame").unwrap(), "IEC100");
    assert!(solved.propagated.contains("motor_frame"));
}

#[test]
fn quote_engine_blocks_tight_and_loose_clearance_violations_without_interference() {
    struct GapTestBuilder;
    impl ParametricGeometryBuilder for GapTestBuilder {
        fn build_geometry(
            &self,
            config: &SolvedConfiguration,
        ) -> bomcad_configurator::ConfiguratorResult<ParametricBuild> {
            let gap = config.require_f64("gap_mm")?;
            let a = box_solid("part_a", [0.0, 0.0, 0.0], [50.0, 50.0, 50.0], None)?;
            let b = box_solid(
                "part_b",
                [50.0 + gap, 0.0, 0.0],
                [100.0 + gap, 50.0, 50.0],
                None,
            )?;
            let scene = finalize_scene(vec![a, b], serde_json::json!({"test": "gap"}))?;
            let checks = vec![FitCheckSpec::pair(
                "GAP-BAND",
                "Bounded Clearance Band [2.0, 8.0] mm",
                "part_a",
                "part_b",
                2.0,
                Some(8.0),
                Some([-1.0, 0.0, 0.0]),
            )];
            Ok(ParametricBuild {
                scene,
                fit_checks: checks,
            })
        }
    }

    let cal = bomcad_erp_core::BusinessCalendar::standard_mon_fri("STD");
    let mut work_centers = BTreeMap::new();
    work_centers.insert(
        bomcad_ops::WorkCenterId::new("WC-1"),
        bomcad_ops::WorkCenter::new(
            "WC-1",
            PlantId::new("P1"),
            "Assembly",
            bomcad_ops::WorkCenterKind::Assembly,
            480,
            Decimal::from(60),
            Decimal::from(20),
            cal,
        ),
    );
    let model = ProductModel {
        family_code: "GAP-TEST".into(),
        name: "Bounded Gap Fixture".into(),
        description: "Tests tight and loose non-interfering clearance blocks.".into(),
        plant: PlantId::new("P1"),
        revision: Revision::new("A"),
        characteristics: vec![CharacteristicDef::required(
            "gap_mm",
            "Nominal Gap",
            Characteristic::DecimalRange {
                min: Decimal::ZERO,
                max: Decimal::from(50),
                step: Decimal::ZERO,
            },
        )],
        rules: Vec::new(),
        super_bom: Vec::new(),
        super_routing: vec![bomcad_configurator::SuperRoutingOp {
            seq: 10,
            work_center_id: bomcad_ops::WorkCenterId::new("WC-1"),
            description: "Assemble fixture".into(),
            selection: Predicate::Always,
            setup_minutes: bomcad_configurator::QuantityExpr::fixed(5),
            run_minutes: bomcad_configurator::QuantityExpr::fixed(10),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
        }],
        work_centers,
        pricing: PricingSchedule {
            currency: Currency::USD,
            base_price: Decimal::from(100),
            rules: Vec::new(),
        },
    };

    let engine = ConfiguredQuoteEngine::new();

    // Tight: 0.5 mm < 2.0 mm minimum (zero interference, still blocked!)
    let tight = engine
        .configure_and_verify(
            &model,
            &GapTestBuilder,
            &ConfigurationInput::new().with("gap_mm", Decimal::new(5, 1)),
        )
        .expect("tight runs");
    assert_eq!(tight.status, QuoteStatus::BlockedByGeometry);
    assert_eq!(tight.violations[0].fit_state, "tight");
    assert!((tight.violations[0].gap_mm - 0.5).abs() < 1e-3);
    assert_eq!(tight.violations[0].interference_mm3, 0.0);

    // Fits: 4.0 mm inside [2.0, 8.0]
    let fits = engine
        .configure_and_verify(
            &model,
            &GapTestBuilder,
            &ConfigurationInput::new().with("gap_mm", Decimal::from(4)),
        )
        .expect("fits runs");
    assert_eq!(fits.status, QuoteStatus::Verified);

    // Loose: 35.0 mm > 8.0 mm maximum (even beyond contact band, still blocked as loose!)
    let loose = engine
        .configure_and_verify(
            &model,
            &GapTestBuilder,
            &ConfigurationInput::new().with("gap_mm", Decimal::from(35)),
        )
        .expect("loose runs");
    assert_eq!(loose.status, QuoteStatus::BlockedByGeometry);
    assert_eq!(loose.violations[0].fit_state, "loose");
    assert!((loose.violations[0].gap_mm - 35.0).abs() < 1e-3);
}

#[test]
fn parametric_solid_primitives_are_watertight_with_exact_analytic_volumes() {
    let bx = box_solid("bx", [0.0, 0.0, 0.0], [20.0, 30.0, 40.0], None).unwrap();
    let cyl = cylinder_solid("cyl", [0.0, 0.0, 0.0], Axis::Z, 10.0, 50.0, 64, None).unwrap();
    let hcyl =
        hollow_cylinder_solid("hcyl", [0.0, 0.0, 0.0], Axis::X, 10.0, 20.0, 30.0, 64, None).unwrap();
    let rev = revolved_x_solid(
        "rev",
        [0.0, 0.0],
        &[(0.0, 20.0), (10.0, 20.0), (10.0, 10.0), (30.0, 10.0), (30.0, 20.0), (40.0, 20.0)],
        64,
        None,
    )
    .unwrap();
    let uch = u_channel_z_solid("uch", 100.0, 80.0, 10.0, 0.0, 50.0, None).unwrap();
    let lbr = l_bracket_y_solid("lbr", 0.0, 20.0, 0.0, 30.0, 50.0, 0.0, 10.0, 60.0, None).unwrap();

    let scene = finalize_scene(vec![bx, cyl, hcyl, rev, uch, lbr], serde_json::json!({})).unwrap();
    let prepared = Prepared::new(Arc::new(scene));

    let vol = |idx: usize| prepared.mesh(idx).unwrap().solid().unwrap().volume();

    // Box: 20 * 30 * 40 = 24,000 mm³
    assert!((vol(0) - 24_000.0).abs() < 1e-2, "box vol = {}", vol(0));

    // Cylinder (64-gon): pi * 10^2 * 50 ≈ 15,707.96 mm³
    let expected_cyl = std::f64::consts::PI * 100.0 * 50.0;
    assert!(
        (vol(1) - expected_cyl).abs() / expected_cyl < 0.005,
        "cyl vol = {} vs {expected_cyl}",
        vol(1)
    );

    // Hollow cylinder: pi * (20^2 - 10^2) * 30 ≈ 28,274.33 mm³
    let expected_hcyl = std::f64::consts::PI * 300.0 * 30.0;
    assert!(
        (vol(2) - expected_hcyl).abs() / expected_hcyl < 0.005,
        "hcyl vol = {} vs {expected_hcyl}",
        vol(2)
    );

    // Revolved spool: 2 flanges (pi * 20^2 * 10 each) + core (pi * 10^2 * 20) = pi * 10000 ≈ 31,415.93 mm³
    let expected_rev = std::f64::consts::PI * (400.0 * 20.0 + 100.0 * 20.0);
    assert!(
        (vol(3) - expected_rev).abs() / expected_rev < 0.005,
        "rev vol = {} vs {expected_rev}",
        vol(3)
    );

    // U-channel: outer (100 * 80) - cavity (80 * 70) = 2400 mm² * 50 = 120,000 mm³
    assert!((vol(4) - 120_000.0).abs() < 1e-1, "uch vol = {}", vol(4));

    // L-bracket: foot (50 * 10) + upper pillar (20 * 50) = 1500 mm² * 20 = 30,000 mm³
    assert!((vol(5) - 30_000.0).abs() < 1e-1, "lbr vol = {}", vol(5));

    // Verify ProductModel JSON serialization round-trip
    let vt = volttrack_model();
    let json = serde_json::to_string(&vt).expect("serialize ProductModel");
    let decoded: ProductModel = serde_json::from_str(&json).expect("deserialize ProductModel");
    assert_eq!(decoded.family_code, "VT-MCR");
    assert_eq!(decoded.rules.len(), vt.rules.len());
}

#[test]
fn rt4_p1_05_empty_or_incomplete_fit_checks_blocks_colliding_solids() {
    struct CollidingEmptyChecksBuilder;
    impl ParametricGeometryBuilder for CollidingEmptyChecksBuilder {
        fn build_geometry(
            &self,
            _solved: &bomcad_configurator::SolvedConfiguration,
        ) -> Result<ParametricBuild, ConfiguratorError> {
            let a = box_solid("box_a", [0.0, 0.0, 0.0], [100.0, 100.0, 100.0], None)?;
            let b = box_solid("box_b", [0.0, 0.0, 0.0], [100.0, 100.0, 100.0], None)?;
            let scene = finalize_scene(vec![a, b], serde_json::json!({}))?;
            Ok(ParametricBuild {
                scene,
                fit_checks: vec![],
            })
        }
    }

    struct CollidingOmittedPairBuilder;
    impl ParametricGeometryBuilder for CollidingOmittedPairBuilder {
        fn build_geometry(
            &self,
            _solved: &bomcad_configurator::SolvedConfiguration,
        ) -> Result<ParametricBuild, ConfiguratorError> {
            // box_a and box_b are well separated (checked), but box_c overlaps box_b (omitted!).
            let a = box_solid("box_a", [0.0, 0.0, 0.0], [50.0, 50.0, 50.0], None)?;
            let b = box_solid("box_b", [100.0, 0.0, 0.0], [150.0, 50.0, 50.0], None)?;
            let c = box_solid("box_c", [120.0, 0.0, 0.0], [170.0, 50.0, 50.0], None)?;
            let scene = finalize_scene(vec![a, b, c], serde_json::json!({}))?;
            Ok(ParametricBuild {
                scene,
                fit_checks: vec![FitCheckSpec::pair(
                    "a_vs_b",
                    "A vs B clear",
                    "box_a",
                    "box_b",
                    5.0,
                    None,
                    None,
                )],
            })
        }
    }

    let mut work_centers = BTreeMap::new();
    let cal = bomcad_erp_core::BusinessCalendar::standard_mon_fri("P1");
    work_centers.insert(
        bomcad_ops::WorkCenterId::new("WC-1"),
        bomcad_ops::WorkCenter::new(
            "WC-1",
            PlantId::new("P1"),
            "Assembly",
            bomcad_ops::WorkCenterKind::Assembly,
            480,
            Decimal::from(60),
            Decimal::from(20),
            cal,
        ),
    );
    let model = ProductModel {
        family_code: "COLLIDE-TEST".into(),
        name: "Collision Sweep Test".into(),
        description: "Verifies automatic all-pairs interference sweep".into(),
        plant: PlantId::new("P1"),
        revision: Revision::new("A"),
        characteristics: vec![],
        rules: vec![],
        super_bom: vec![],
        super_routing: vec![bomcad_configurator::SuperRoutingOp {
            seq: 10,
            work_center_id: bomcad_ops::WorkCenterId::new("WC-1"),
            description: "Assemble fixture".into(),
            selection: Predicate::Always,
            setup_minutes: bomcad_configurator::QuantityExpr::fixed(5),
            run_minutes: bomcad_configurator::QuantityExpr::fixed(10),
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
        }],
        work_centers,
        pricing: PricingSchedule {
            currency: Currency::USD,
            base_price: Decimal::from(100),
            rules: Vec::new(),
        },
    };

    let engine = ConfiguredQuoteEngine::new();

    // (a) Empty fit_checks with 100% overlapping 100x100x100 boxes (1,000,000 mm³ overlap).
    let quote_empty = engine
        .configure_and_verify(&model, &CollidingEmptyChecksBuilder, &ConfigurationInput::new())
        .expect("configure_and_verify runs");
    assert_eq!(quote_empty.status, QuoteStatus::BlockedByGeometry);
    assert!(!quote_empty.is_verified());
    assert_eq!(quote_empty.violations.len(), 1);
    assert!(
        quote_empty.violations[0].interference_mm3 > 900_000.0,
        "expected ~1,000,000 mm³ interference, got {}",
        quote_empty.violations[0].interference_mm3
    );

    // (b) Explicit fit_checks passes (box_a vs box_b), but omits colliding (box_b vs box_c).
    let quote_omitted = engine
        .configure_and_verify(&model, &CollidingOmittedPairBuilder, &ConfigurationInput::new())
        .expect("configure_and_verify runs");
    assert_eq!(quote_omitted.status, QuoteStatus::BlockedByGeometry);
    assert!(!quote_omitted.is_verified());
    assert_eq!(quote_omitted.violations.len(), 1);
    assert!(quote_omitted.violations[0].interference_mm3 > 50_000.0);
}

#[test]
fn regression_rt4_p0_06_int_and_decimal_range_extreme_bounds_never_panic() {
    // IntRange spanning full i64 domain with step 1: enumerate_values returns None (too large),
    // validate_value succeeds without i64 subtraction overflow.
    let full_int = Characteristic::IntRange {
        min: i64::MIN,
        max: i64::MAX,
        step: 1,
    };
    assert_eq!(full_int.enumerate_values(), None);
    assert!(full_int.validate_value(&CharacteristicValue::Int(i64::MAX)).is_ok());
    assert!(full_int.validate_value(&CharacteristicValue::Int(i64::MIN)).is_ok());
    assert!(full_int.validate_value(&CharacteristicValue::Int(0)).is_ok());

    // IntRange spanning full i64 domain with large step: step alignment uses i128 safely,
    // and enumerate_values enumerates the exact 3 points without overflow.
    let stepped_int = Characteristic::IntRange {
        min: i64::MIN,
        max: i64::MAX,
        step: i64::MAX,
    };
    assert_eq!(
        stepped_int.enumerate_values(),
        Some(vec![
            CharacteristicValue::Int(i64::MIN),
            CharacteristicValue::Int(-1),
            CharacteristicValue::Int(i64::MAX - 1),
        ])
    );
    assert!(stepped_int.validate_value(&CharacteristicValue::Int(-1)).is_ok());
    assert!(stepped_int.validate_value(&CharacteristicValue::Int(i64::MAX)).is_err());

    // DecimalRange spanning Decimal::MIN..=Decimal::MAX: no subtraction/division/rem overflow panic.
    let full_dec = Characteristic::DecimalRange {
        min: Decimal::MIN,
        max: Decimal::MAX,
        step: Decimal::ONE,
    };
    assert_eq!(full_dec.enumerate_values(), None);
    assert!(
        full_dec
            .validate_value(&CharacteristicValue::Decimal(Decimal::MAX))
            .is_err()
    );
    assert!(
        full_dec
            .validate_value(&CharacteristicValue::Decimal(Decimal::MIN))
            .is_ok()
    );

    // DecimalRange with tiny step overflowing division in enumerate_values returns None cleanly.
    let tiny_step_dec = Characteristic::DecimalRange {
        min: Decimal::ZERO,
        max: Decimal::MAX,
        step: Decimal::new(1, 28),
    };
    assert_eq!(tiny_step_dec.enumerate_values(), None);
}

#[test]
fn regression_rt4_p6_p1_03_zero_capacity_wc_and_decimal_u32_overflows_return_err_never_panic() {
    use bomcad_configurator::{
        ConfiguratorError, NumericExpr, PricingRule, PricingSchedule, ProductModel, QuantityExpr,
        SuperBomItem, SuperRoutingOp,
    };
    use bomcad_erp_core::{BusinessCalendar, Currency, Money, PartId, PlantId, Revision, Unit};
    use bomcad_ops::{WorkCenter, WorkCenterId, WorkCenterKind};
    use std::collections::{BTreeMap, BTreeSet};

    let base_wc = |cap: u32| {
        let mut m = BTreeMap::new();
        m.insert(
            WorkCenterId::new("WC-1"),
            WorkCenter::new(
                "WC-1",
                "US-01",
                "Press",
                WorkCenterKind::Assembly,
                cap,
                Decimal::from(50),
                Decimal::from(20),
                BusinessCalendar::standard_mon_fri("US"),
            ),
        );
        m
    };

    let make_model = |cap: u32, unit_cost: Decimal, qty: QuantityExpr, lead_days: u32, rules: Vec<PricingRule>| {
        ProductModel {
            family_code: "TEST-P6".into(),
            name: "Test Family".into(),
            description: "Overflow regression".into(),
            plant: PlantId::new("US-01"),
            revision: Revision::new("A"),
            characteristics: vec![],
            rules: vec![],
            super_bom: vec![SuperBomItem {
                item_no: 10,
                part_id: PartId::new("P-1"),
                description: "Part".into(),
                category: "mech".into(),
                unit: Unit::Ea,
                selection: Predicate::Always,
                quantity: qty,
                unit_cost: Money::new(unit_cost, Currency::USD),
                lead_time_days: lead_days,
                solid_name: None,
            }],
            super_routing: vec![SuperRoutingOp {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-1"),
                description: "Assemble".into(),
                selection: Predicate::Always,
                setup_minutes: QuantityExpr::fixed(10),
                run_minutes: QuantityExpr::fixed(20),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
            work_centers: base_wc(cap),
            pricing: PricingSchedule {
                currency: Currency::USD,
                base_price: Decimal::from(100),
                rules,
            },
        }
    };

    // 1) WorkCenter with daily_capacity_minutes == 0: rejected by validate_definition AND explode without div-by-zero!
    let zero_cap_model = make_model(0, Decimal::from(10), QuantityExpr::fixed(1), 5, vec![]);
    assert!(matches!(
        zero_cap_model.validate_definition(),
        Err(ConfiguratorError::InvalidModel(_))
    ));
    let solved_empty = bomcad_configurator::SolvedConfiguration {
        family_code: "TEST-P6".into(),
        values: BTreeMap::new(),
        propagated: BTreeSet::new(),
        defaulted: BTreeSet::new(),
    };
    let explode_zero = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ConfigurationSolver::explode(&zero_cap_model, &solved_empty)
    }))
    .expect("explode must not panic on zero daily_capacity_minutes");
    assert!(matches!(explode_zero, Err(ConfiguratorError::InvalidModel(_))));

    // 2) Super-BOM unit_cost * qty overflow -> Err(InvalidModel), never panics.
    let overflow_bom = make_model(480, Decimal::MAX, QuantityExpr::fixed(2), 5, vec![]);
    let res_bom = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ConfigurationSolver::explode(&overflow_bom, &solved_empty)
    }))
    .expect("explode must not panic on unit_cost * qty overflow");
    assert!(matches!(res_bom, Err(ConfiguratorError::InvalidModel(_))));

    // 3) lead_time_days = u32::MAX -> u32 overflow returns Err(InvalidModel), never panics.
    let overflow_lead = make_model(480, Decimal::from(10), QuantityExpr::fixed(1), u32::MAX, vec![]);
    let res_lead = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ConfigurationSolver::explode(&overflow_lead, &solved_empty)
    }))
    .expect("explode must not panic on u32::MAX lead_time_days");
    assert!(matches!(res_lead, Err(ConfiguratorError::InvalidModel(_))));

    // 4) PercentageSurcharge overflow -> Err(InvalidModel), never panics.
    let overflow_pct = make_model(
        480,
        Decimal::from(10),
        QuantityExpr::fixed(1),
        5,
        vec![PricingRule::PercentageSurcharge {
            id: "PCT-OF".into(),
            description: "Huge surcharge".into(),
            condition: Predicate::Always,
            percent: Decimal::MAX,
        }],
    );
    let res_pct = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ConfigurationSolver::explode(&overflow_pct, &solved_empty)
    }))
    .expect("explode must not panic on PercentageSurcharge overflow");
    assert!(matches!(res_pct, Err(ConfiguratorError::InvalidModel(_))));

    // 5) QuantityExpr::Linear & NumericExpr::eval_partial overflow -> Err / None, never panics.
    let mut vals = BTreeMap::new();
    vals.insert("x".to_string(), CharacteristicValue::Decimal(Decimal::MAX));
    let lin_q = QuantityExpr::Linear {
        base: Decimal::ZERO,
        per_unit: Decimal::from(2),
        characteristic: "x".into(),
    };
    let r_lin = std::panic::catch_unwind(|| lin_q.evaluate(&vals))
        .expect("QuantityExpr::Linear must not panic on overflow");
    assert!(matches!(r_lin, Err(ConfiguratorError::InvalidModel(_))));

    let lin_n = NumericExpr::Linear {
        base: Decimal::ZERO,
        scale: Decimal::from(2),
        characteristic: "x".into(),
    };
    let r_num = std::panic::catch_unwind(|| lin_n.eval_partial(&vals))
        .expect("NumericExpr::eval_partial must not panic on overflow");
    assert_eq!(r_num, None);
}
