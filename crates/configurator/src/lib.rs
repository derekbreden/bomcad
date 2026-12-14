//! 3D Geometry-Coupled Variant Configurator (CPQ / SAP LO-VC & AVC killer).
//!
//! Couples a declarative constraint solver, Super-BOM / Super-Routing explosion, and parametric
//! pricing engine directly to live 3D `bomcad-scene` generation and real `bomcad-fit` clearance
//! and interference proofs.

pub mod catalog;
pub mod custom_family;
pub mod error;
pub mod families;
pub mod geometry;
pub mod model;
pub mod solver;

pub use catalog::{
    SodaDispenserGeometryBuilder, VoltTrackGeometryBuilder, soda_dispenser_family,
    soda_dispenser_model, volttrack_family, volttrack_model,
};
pub use custom_family::{
    DynamicClearanceCheck, DynamicFamilyCatalog, DynamicGeometryBuilder, DynamicGeometrySpec,
    DynamicProductFamily, DynamicSolidPrimitive, DynamicSolidSpec, FamilySummary,
};
pub use error::{ConfiguratorError, ConfiguratorResult, ConstraintViolation};
pub use families::{
    ConfiguratorFamilyInfo, CpqConfigureResponse, decimal_from_json, deserialize_decimal_flex,
    deserialize_opt_decimal_flex, list_configurator_families, list_scoped_configurator_families,
    parse_configuration_selections, resolve_family, run_cpq_configure,
};
pub use geometry::{
    Axis, ConfiguredQuote, ConfiguredQuoteEngine, FitCheckResult, FitCheckSpec, GeometryViolation,
    ParametricBuild, ParametricGeometryBuilder, QuoteStatus, box_solid, cylinder_solid,
    finalize_scene, hollow_cylinder_solid, l_bracket_y_solid, revolved_x_solid,
    scene_to_mesh_bytes, u_channel_z_solid, write_scene_mesh,
};
pub use model::{
    Characteristic, CharacteristicDef, CharacteristicValue, ComparisonOp, ConstraintRule,
    ExplodedBom, ExplodedBomLine, ExplodedManufacturing, NumericExpr, Predicate,
    PriceBreakdownLine, PricingRule, PricingSchedule, ProductModel, QuantityExpr, QuotePricing,
    SuperBomItem, SuperRoutingOp, TriBool,
};
pub use solver::{
    AvailableDomain, ConfigurationInput, ConfigurationSolver, PrunedOption, SolvedConfiguration,
};
