//! Unified Quality Management: engineering inspection plans (Incoming / InProcess / FinalFAT / ATEX),
//! BOMCAD digital CAD check evidence (`fit` / `rule` / `print`) unified with physical & coupon
//! measurements, quarantine NCR dispositions with balanced GL postings, and CAPA verification.

pub mod engine;
pub mod fai;
pub mod gauge;
pub mod inspection;
pub mod ncr;
pub mod plan;
pub mod service;

pub use engine::{
    CapaOutcome, InspectionOutcome, NcrOutcome, OpenCapaInput, OpenNcrInput, QualityEngine,
};
pub use fai::{
    As9102FaiPackage, As9102Form1PartAccountability, As9102Form2ProductAccountability,
    As9102Form3CharacteristicAccountability, As9102Form3CharacteristicRow, As9102MaterialCert,
    As9102OutsideProcessCert, BuildAs9102FaiInput, CocReadinessReport, validate_coc_readiness,
};
pub use gauge::{GaugeRecord, GaugeRegistry};
pub use inspection::{
    AttributeMeasurement, CharacteristicResult, CheckVerdict, CouponVsCadDelta,
    DigitalCheckEvidence, InspectionRecord, InspectionVerdict, PhysicalMeasurement,
    RecordInspectionInput,
};
pub use ncr::{
    Capa, Capa8dDisciplines, CapaId, CapaStatus, CorrectiveAction, Disposition,
    DispositionDecision, EffectivenessVerification, Ncr, NcrId, NcrSeverity, NcrStatus,
};
pub use plan::{
    Characteristic, CharacteristicEval, CharacteristicKind, DigitalCheckKind, InspectionPlan,
    InspectionPlanId, InspectionStage, PassFailVerdict,
};
