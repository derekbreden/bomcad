//! Unified Quality Management: engineering inspection plans (Incoming / InProcess / FinalFAT / ATEX),
//! BOMCAD digital CAD check evidence (`fit` / `rule` / `print`) unified with physical & coupon
//! measurements, quarantine NCR dispositions with balanced GL postings, and CAPA verification.

pub mod engine;
pub mod inspection;
pub mod ncr;
pub mod plan;

pub use engine::{
    CapaOutcome, InspectionOutcome, NcrOutcome, OpenCapaInput, OpenNcrInput, QualityEngine,
};
pub use inspection::{
    CharacteristicResult, CheckVerdict, CouponVsCadDelta, DigitalCheckEvidence, InspectionRecord,
    InspectionVerdict, PhysicalMeasurement, RecordInspectionInput,
};
pub use ncr::{
    Capa, CapaId, CapaStatus, CorrectiveAction, Disposition, DispositionDecision,
    EffectivenessVerification, Ncr, NcrId, NcrSeverity, NcrStatus,
};
pub use plan::{
    Characteristic, CharacteristicEval, DigitalCheckKind, InspectionPlan, InspectionPlanId,
    InspectionStage,
};
