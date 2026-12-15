use std::collections::BTreeMap;

use bomcad_erp_core::{
    accounts, Actor, Authorizer, CompanyCode, Currency, ErpError, ErpResult, EventEnvelope,
    EventFilter, EventStore, FiscalPeriod, JournalEntry, JournalLine, LotId, PartId, Permission,
    PlantId, Qty, Revision, SerialNo, WbsId,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::fai::{As9102FaiPackage, BuildAs9102FaiInput, CocReadinessReport, validate_coc_readiness};
use crate::gauge::{GaugeRecord, GaugeRegistry};
use crate::inspection::{AttributeMeasurement, InspectionRecord, RecordInspectionInput};
use crate::ncr::{
    Capa, Capa8dDisciplines, CapaId, CapaStatus, CorrectiveAction, Disposition, DispositionDecision,
    EffectivenessVerification, Ncr, NcrId, NcrSeverity, NcrStatus,
};
use crate::plan::{InspectionPlan, InspectionPlanId};

/// Input payload to open a new [`Ncr`] and quarantine affected stock.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenNcrInput {
    pub id: NcrId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub inspection_record_id: Option<String>,
    pub part_id: PartId,
    pub revision: Revision,
    pub lot_id: Option<LotId>,
    pub serial_no: Option<SerialNo>,
    pub affected_qty: Qty,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    pub currency: Currency,
    /// Source inventory account quarantined from (defaults to `1300`, `1310`, `1320`, or `1330`).
    pub source_inventory_account: String,
    pub severity: NcrSeverity,
    pub description: String,
    pub defect_codes: Vec<String>,
    pub opened_at: NaiveDate,
    pub wbs_id: Option<WbsId>,
}

/// Input payload to open a [`Capa`] linked to one or more [`Ncr`] records.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenCapaInput {
    pub id: CapaId,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub ncr_ids: Vec<NcrId>,
    pub root_cause: String,
    pub containment_action: Option<String>,
    pub corrective_actions: Vec<CorrectiveAction>,
    pub preventive_actions: Vec<String>,
    pub opened_at: NaiveDate,
}

#[derive(Debug, Clone)]
pub struct InspectionOutcome {
    pub record: InspectionRecord,
    pub events: Vec<EventEnvelope>,
}

#[derive(Debug, Clone)]
pub struct NcrOutcome {
    pub ncr: Ncr,
    pub journal_entry: Option<JournalEntry>,
    pub events: Vec<EventEnvelope>,
}

#[derive(Debug, Clone)]
pub struct CapaOutcome {
    pub capa: Capa,
    pub closed_ncrs: Vec<NcrId>,
    pub events: Vec<EventEnvelope>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GaugeRegisteredPayload {
    gauge: GaugeRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InspectionRecordedPayload {
    record: InspectionRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct NcrOpenedPayload {
    ncr: Ncr,
    journal_entry_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct NcrDispositionedPayload {
    ncr_id: NcrId,
    decision: DispositionDecision,
    journal_entry_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CapaOpenedPayload {
    capa: Capa,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CapaActionCompletedPayload {
    capa_id: CapaId,
    action_id: String,
    completed_at: NaiveDate,
    linked_eco_id: Option<String>,
    completed_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CapaClosedPayload {
    capa: Capa,
    closed_ncrs: Vec<NcrId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Capa8dUpdatedPayload {
    capa_id: CapaId,
    disciplines_8d: Capa8dDisciplines,
    updated_by: String,
}

/// Event-sourced Quality Management Engine covering inspection plans, calibrated gauges,
/// CAD digital + physical/attribute inspection records, AS9102 FAI & CoC gates,
/// quarantined NCR dispositions (with balanced GL entries), and CAPA closure.
#[derive(Debug, Default)]
pub struct QualityEngine {
    pub writer_id: String,
    plans: BTreeMap<InspectionPlanId, InspectionPlan>,
    gauges: GaugeRegistry,
    require_registered_gauges: bool,
    inspections: BTreeMap<String, InspectionRecord>,
    inspection_order: Vec<String>,
    ncrs: BTreeMap<NcrId, Ncr>,
    capas: BTreeMap<CapaId, Capa>,
    journal_seq: u64,
}

impl QualityEngine {
    pub fn new(writer_id: impl Into<String>) -> Self {
        Self {
            writer_id: writer_id.into(),
            plans: BTreeMap::new(),
            gauges: GaugeRegistry::new(),
            require_registered_gauges: false,
            inspections: BTreeMap::new(),
            inspection_order: Vec::new(),
            ncrs: BTreeMap::new(),
            capas: BTreeMap::new(),
            journal_seq: 0,
        }
    }

    pub fn register_plan(&mut self, plan: InspectionPlan) -> ErpResult<()> {
        plan.validate()?;
        self.plans.insert(plan.id.clone(), plan);
        Ok(())
    }

    /// Registers a calibrated gauge in memory (for unit/offline use without persisting an event).
    pub fn register_gauge_in_memory(&mut self, gauge: GaugeRecord) -> ErpResult<()> {
        self.gauges.register(gauge)
    }

    /// Persists a calibrated [`GaugeRecord`] into `store` via `qm.gauge_registered` and registers
    /// it in the engine's live [`GaugeRegistry`].
    pub fn register_gauge(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        company: CompanyCode,
        plant: PlantId,
        gauge: GaugeRecord,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check(actor, Permission::ManageQuality, &company, Some(&plant))?;
        gauge.validate()?;
        let ev = EventEnvelope::new(
            company,
            Some(plant),
            actor.id.clone(),
            self.writer_id.clone(),
            "qm",
            gauge.gauge_id.clone(),
            "qm.gauge_registered",
            serde_json::to_value(GaugeRegisteredPayload {
                gauge: gauge.clone(),
            })?,
        );
        let appended = store.append(&[ev])?;
        self.gauges.register(gauge)?;
        appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("qm.gauge_registered not appended".into()))
    }

    pub fn gauge_registry(&self) -> &GaugeRegistry {
        &self.gauges
    }

    pub fn gauge_registry_mut(&mut self) -> &mut GaugeRegistry {
        &mut self.gauges
    }

    /// When enabled, every physical/attribute measurement MUST reference a registered, calibrated
    /// gauge in [`Self::gauge_registry`] (unregistered or missing `gauge_id` fails closed).
    pub fn set_require_registered_gauges(&mut self, strict: bool) {
        self.require_registered_gauges = strict;
    }

    pub fn plan(&self, id: &InspectionPlanId) -> Option<&InspectionPlan> {
        self.plans.get(id)
    }

    pub fn plans(&self) -> &BTreeMap<InspectionPlanId, InspectionPlan> {
        &self.plans
    }

    /// Fail-closed CoC readiness check over all recorded inspections in this engine for `work_order_id`.
    pub fn validate_coc_readiness(&self, work_order_id: &str) -> ErpResult<CocReadinessReport> {
        let all: Vec<InspectionRecord> = self.inspections.values().cloned().collect();
        validate_coc_readiness(&all, work_order_id)
    }

    /// Compiles a complete AS9102 Rev C First Article Inspection package (Forms 1, 2, 3) strictly
    /// from real recorded inspections, registered plans, and calibrated gauges.
    pub fn build_as9102_fai(&self, input: BuildAs9102FaiInput) -> ErpResult<As9102FaiPackage> {
        let all: Vec<InspectionRecord> = self.inspections.values().cloned().collect();
        As9102FaiPackage::build(input, &all, &self.plans, &self.gauges)
    }

    pub fn inspection(&self, id: &str) -> Option<&InspectionRecord> {
        self.inspections.get(id)
    }

    pub(crate) fn inspections_in_recording_order(&self) -> impl Iterator<Item = &InspectionRecord> {
        self.inspection_order.iter().filter_map(|id| self.inspections.get(id))
    }

    pub fn inspections(&self) -> &BTreeMap<String, InspectionRecord> {
        &self.inspections
    }

    pub fn ncr(&self, id: &NcrId) -> Option<&Ncr> {
        self.ncrs.get(id)
    }

    pub fn ncrs(&self) -> &BTreeMap<NcrId, Ncr> {
        &self.ncrs
    }

    pub fn capa(&self, id: &CapaId) -> Option<&Capa> {
        self.capas.get(id)
    }

    pub fn capas(&self) -> &BTreeMap<CapaId, Capa> {
        &self.capas
    }

    fn allocate_journal_id(seq: &mut u64, prefix: &str, ref_id: &str) -> ErpResult<String> {
        let next = seq
            .checked_add(1)
            .ok_or_else(|| ErpError::Validation("journal sequence counter overflow".into()))?;
        *seq = next;
        Ok(format!("JE-{prefix}-{ref_id}-{next:04}"))
    }

    fn observe_journal_id(seq: &mut u64, journal_entry_id: Option<&str>) {
        if let Some(id) = journal_entry_id {
            let parsed = id
                .rsplit_once('-')
                .and_then(|(_, suffix)| suffix.parse::<u64>().ok());
            match parsed {
                Some(n) => {
                    *seq = (*seq).max(n);
                }
                None => {
                    *seq = seq.saturating_add(1);
                }
            }
        }
    }

    /// Evaluates physical measurements + BOMCAD CAD digital checks against the registered
    /// [`InspectionPlan`], validates calibrated gauges against [`GaugeRegistry`] (failing closed
    /// with `GAUGE_CALIBRATION_EXPIRED` when `inspected_at > calibration_due_date`), computes
    /// Pass/Fail verdict, and emits `qm.inspection_recorded`.
    pub fn record_inspection(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: RecordInspectionInput,
    ) -> ErpResult<InspectionOutcome> {
        self.record_inspection_with_attributes(store, actor, input, Vec::new())
    }

    /// Evaluates numerical [`PhysicalMeasurement`]s, attribute [`AttributeMeasurement`]s
    /// ([`crate::PassFailVerdict`]), and BOMCAD CAD digital checks against the registered
    /// [`InspectionPlan`] + [`GaugeRegistry`], emitting `qm.inspection_recorded`.
    pub fn record_inspection_with_attributes(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: RecordInspectionInput,
        attribute_measurements: Vec<AttributeMeasurement>,
    ) -> ErpResult<InspectionOutcome> {
        self.record_with_plan(store, actor, input, attribute_measurements, None)
    }

    pub(crate) fn record_with_plan(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: RecordInspectionInput,
        attribute_measurements: Vec<AttributeMeasurement>,
        new_plan: Option<&InspectionPlan>,
    ) -> ErpResult<InspectionOutcome> {
        Authorizer::check(
            actor,
            Permission::ManageQuality,
            &input.company,
            Some(&input.plant),
        )?;
        if self.inspections.contains_key(&input.id) {
            return Err(ErpError::Validation(format!(
                "inspection record '{}' already exists",
                input.id
            )));
        }
        let plan = new_plan.or_else(|| self.plans.get(&input.plan_id)).ok_or_else(|| {
            ErpError::NotFound(format!("inspection plan '{}' not found", input.plan_id))
        })?;

        let record = InspectionRecord::evaluate_with_attributes_and_gauges(
            plan,
            actor.id.clone(),
            input,
            &attribute_measurements,
            Some(&self.gauges),
            self.require_registered_gauges,
        )?;

        let mut ev = EventEnvelope::new(
            record.company.clone(),
            Some(record.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "qm",
            record.id.clone(),
            "qm.inspection_recorded",
            serde_json::to_value(InspectionRecordedPayload {
                record: record.clone(),
            })?,
        );
        if let Some(sha) = &record.git_commit {
            ev = ev.with_git_commit(sha.clone());
        }
        let mut batch = Vec::new();
        if let Some(plan) = new_plan {
            batch.push(EventEnvelope::new(
                record.company.clone(),
                Some(record.plant.clone()),
                &actor.id,
                &self.writer_id,
                "qm",
                plan.id.as_str(),
                crate::service::EVENT_PLAN_REGISTERED,
                serde_json::json!({ "plan": plan }),
            ));
        }
        batch.push(ev);
        let appended = store.append(&batch)?;
        if let Some(plan) = new_plan {
            self.plans.insert(plan.id.clone(), plan.clone());
        }
        self.inspection_order.push(record.id.clone());
        self.inspections.insert(record.id.clone(), record.clone());

        Ok(InspectionOutcome {
            record,
            events: appended,
        })
    }

    /// Opens an [`Ncr`], quarantines non-conforming stock into `1340 INVENTORY_QUARANTINE`
    /// with a balanced `JournalEntry`, and emits `ncr.opened`.
    pub fn open_ncr(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: OpenNcrInput,
    ) -> ErpResult<NcrOutcome> {
        Authorizer::check(
            actor,
            Permission::ManageQuality,
            &input.company,
            Some(&input.plant),
        )?;
        if self.ncrs.contains_key(&input.id) {
            return Err(ErpError::Validation(format!(
                "NCR '{}' already exists",
                input.id
            )));
        }
        if input.affected_qty.value <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "NCR affected_qty must be positive".into(),
            ));
        }
        if input.unit_cost < Decimal::ZERO {
            return Err(ErpError::Validation(
                "NCR unit_cost cannot be negative".into(),
            ));
        }
        if input.description.trim().is_empty() {
            return Err(ErpError::Validation(
                "NCR description must not be empty".into(),
            ));
        }

        let ncr = Ncr {
            id: input.id.clone(),
            company: input.company.clone(),
            plant: input.plant.clone(),
            inspection_record_id: input.inspection_record_id,
            part_id: input.part_id,
            revision: input.revision,
            lot_id: input.lot_id,
            serial_no: input.serial_no,
            affected_qty: input.affected_qty,
            unit_cost: input.unit_cost,
            currency: input.currency,
            source_inventory_account: input.source_inventory_account,
            severity: input.severity,
            description: input.description,
            defect_codes: input.defect_codes,
            status: NcrStatus::Open,
            opened_by: actor.id.clone(),
            opened_at: input.opened_at,
            disposition: None,
            capa_id: None,
            wbs_id: input.wbs_id,
            work_order_id: None,
        };

        let q_val = ncr.checked_total_quarantined_value()?;
        let mut next_seq = self.journal_seq;
        let mut journal_entry = if q_val.is_positive() {
            let je_id = Self::allocate_journal_id(&mut next_seq, "QRN", ncr.id.as_str())?;
            let je = JournalEntry {
                id: je_id,
                company: ncr.company.clone(),
                posting_date: ncr.opened_at,
                document_date: ncr.opened_at,
                period: FiscalPeriod::from_date(ncr.opened_at),
                reference: ncr.id.0.clone(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(
                        accounts::INVENTORY_QUARANTINE,
                        q_val.amount,
                        ncr.currency,
                        format!("Quarantine {} ({}) for {}", ncr.part_id, ncr.affected_qty, ncr.id),
                    )
                    .with_wbs(ncr.wbs_id.clone())
                    .with_part(Some(ncr.part_id.clone()), ncr.lot_id.clone()),
                    JournalLine::credit(
                        ncr.source_inventory_account.as_str(),
                        q_val.amount,
                        ncr.currency,
                        format!("Move non-conforming {} to quarantine ({})", ncr.part_id, ncr.id),
                    )
                    .with_wbs(ncr.wbs_id.clone())
                    .with_part(Some(ncr.part_id.clone()), ncr.lot_id.clone()),
                ],
                posted_by: actor.id.clone(),
            };
            je.validate_balanced()?;
            Some(je)
        } else {
            None
        };

        let ev = EventEnvelope::new(
            ncr.company.clone(),
            Some(ncr.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "ncr",
            ncr.id.as_str(),
            "ncr.opened",
            serde_json::to_value(NcrOpenedPayload {
                ncr: ncr.clone(),
                journal_entry_id: journal_entry.as_ref().map(|j| j.id.clone()),
            })?,
        );
        if let Some(je) = &mut journal_entry {
            je.source_event_id = Some(ev.id);
        }
        let appended = store.append(&[ev])?;
        self.journal_seq = next_seq;
        self.ncrs.insert(ncr.id.clone(), ncr.clone());

        Ok(NcrOutcome {
            ncr,
            journal_entry,
            events: appended,
        })
    }

    /// Applies an MRB [`Disposition`] (`UseAsIs | Rework | Scrap | ReturnToVendor`) to an open
    /// [`Ncr`], generating the balanced GL clearance out of `1340 INVENTORY_QUARANTINE`
    /// and emitting `ncr.dispositioned`.
    pub fn disposition_ncr(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        ncr_id: &NcrId,
        mut decision: DispositionDecision,
    ) -> ErpResult<NcrOutcome> {
        let ncr = self
            .ncrs
            .get(ncr_id)
            .ok_or_else(|| ErpError::NotFound(format!("NCR '{ncr_id}' not found")))?;
        Authorizer::check(
            actor,
            Permission::ManageQuality,
            &ncr.company,
            Some(&ncr.plant),
        )?;
        if ncr.status != NcrStatus::Open {
            return Err(ErpError::Validation(format!(
                "NCR '{ncr_id}' must be Open to disposition, got {:?}",
                ncr.status
            )));
        }
        if decision.rationale.trim().is_empty() {
            return Err(ErpError::Validation(
                "disposition rationale must not be empty".into(),
            ));
        }

        // Enforce disposition-specific governance fields.
        match decision.disposition {
            Disposition::UseAsIs => {
                if decision
                    .concession_approver
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
                {
                    return Err(ErpError::Validation(
                        "UseAsIs disposition requires a concession_approver".into(),
                    ));
                }
            }
            Disposition::Rework => {
                if decision
                    .rework_routing_id
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
                {
                    return Err(ErpError::Validation(
                        "Rework disposition requires a rework_routing_id".into(),
                    ));
                }
            }
            Disposition::ReturnToVendor => {
                if decision
                    .vendor_rma_ref
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
                {
                    return Err(ErpError::Validation(
                        "ReturnToVendor disposition requires a vendor_rma_ref".into(),
                    ));
                }
            }
            Disposition::Scrap => {}
        }

        let q_val = ncr.checked_total_quarantined_value()?;
        if decision.financial_impact.is_none() && matches!(decision.disposition, Disposition::Scrap) {
            decision.financial_impact = Some(q_val);
        }

        let mut updated = ncr.clone();
        updated.status = NcrStatus::Dispositioned;
        updated.disposition = Some(decision.clone());

        let debit_account = match decision.disposition {
            Disposition::UseAsIs => updated.source_inventory_account.as_str(),
            Disposition::Rework => accounts::INVENTORY_WIP,
            Disposition::Scrap => accounts::SCRAP_CYCLE_VARIANCE,
            Disposition::ReturnToVendor => accounts::GR_IR_CLEARING,
        };

        let mut next_seq = self.journal_seq;
        let mut journal_entry = if q_val.is_positive() {
            let je_id = Self::allocate_journal_id(&mut next_seq, "DSP", updated.id.as_str())?;
            let je = JournalEntry {
                id: je_id,
                company: updated.company.clone(),
                posting_date: decision.decided_at,
                document_date: decision.decided_at,
                period: FiscalPeriod::from_date(decision.decided_at),
                reference: updated.id.0.clone(),
                source_event_id: None,
                reverses_entry_id: None,
                lines: vec![
                    JournalLine::debit(
                        debit_account,
                        q_val.amount,
                        updated.currency,
                        format!(
                            "NCR {} disposition {:?}: {}",
                            updated.id, decision.disposition, decision.rationale
                        ),
                    )
                    .with_wbs(updated.wbs_id.clone())
                    .with_part(Some(updated.part_id.clone()), updated.lot_id.clone()),
                    JournalLine::credit(
                        accounts::INVENTORY_QUARANTINE,
                        q_val.amount,
                        updated.currency,
                        format!("Release quarantine stock on {} ({:?})", updated.id, decision.disposition),
                    )
                    .with_wbs(updated.wbs_id.clone())
                    .with_part(Some(updated.part_id.clone()), updated.lot_id.clone()),
                ],
                posted_by: actor.id.clone(),
            };
            je.validate_balanced()?;
            Some(je)
        } else {
            None
        };

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "ncr",
            updated.id.as_str(),
            "ncr.dispositioned",
            serde_json::to_value(NcrDispositionedPayload {
                ncr_id: updated.id.clone(),
                decision,
                journal_entry_id: journal_entry.as_ref().map(|j| j.id.clone()),
            })?,
        );
        if let Some(je) = &mut journal_entry {
            je.source_event_id = Some(ev.id);
        }
        let appended = store.append(&[ev])?;
        self.journal_seq = next_seq;
        self.ncrs.insert(updated.id.clone(), updated.clone());

        Ok(NcrOutcome {
            ncr: updated,
            journal_entry,
            events: appended,
        })
    }

    /// Opens a [`Capa`] linked to one or more [`Ncr`] records.
    pub fn open_capa(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        input: OpenCapaInput,
    ) -> ErpResult<CapaOutcome> {
        Authorizer::check(
            actor,
            Permission::ManageQuality,
            &input.company,
            Some(&input.plant),
        )?;
        if self.capas.contains_key(&input.id) {
            return Err(ErpError::Validation(format!(
                "CAPA '{}' already exists",
                input.id
            )));
        }
        if input.root_cause.trim().is_empty() {
            return Err(ErpError::Validation(
                "CAPA root_cause must not be empty".into(),
            ));
        }
        if input.corrective_actions.is_empty() {
            return Err(ErpError::Validation(
                "CAPA must define at least one corrective action".into(),
            ));
        }
        for ncr_id in &input.ncr_ids {
            let ncr = self
                .ncrs
                .get(ncr_id)
                .ok_or_else(|| ErpError::NotFound(format!("linked NCR '{ncr_id}' not found")))?;
            if ncr.company != input.company {
                return Err(ErpError::Unauthorized {
                    actor: actor.id.clone(),
                    permission: format!(
                        "link CAPA '{}' (company '{}') to cross-company NCR '{}' (company '{}')",
                        input.id, input.company, ncr.id, ncr.company
                    ),
                    company: ncr.company.as_str().to_string(),
                });
            }
            if ncr.plant != input.plant {
                Authorizer::check(
                    actor,
                    Permission::ManageQuality,
                    &ncr.company,
                    Some(&ncr.plant),
                )?;
            }
        }

        let capa = Capa {
            id: input.id.clone(),
            company: input.company.clone(),
            plant: input.plant.clone(),
            ncr_ids: input.ncr_ids.clone(),
            root_cause: input.root_cause,
            containment_action: input.containment_action,
            corrective_actions: input.corrective_actions,
            preventive_actions: input.preventive_actions,
            status: CapaStatus::Open,
            opened_by: actor.id.clone(),
            opened_at: input.opened_at,
            verification: None,
            disciplines_8d: None,
        };

        let ev = EventEnvelope::new(
            capa.company.clone(),
            Some(capa.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "capa",
            capa.id.as_str(),
            "capa.opened",
            serde_json::to_value(CapaOpenedPayload { capa: capa.clone() })?,
        );
        let appended = store.append(&[ev])?;

        for ncr_id in &capa.ncr_ids {
            if let Some(ncr) = self.ncrs.get_mut(ncr_id) {
                ncr.capa_id = Some(capa.id.clone());
            }
        }
        self.capas.insert(capa.id.clone(), capa.clone());

        Ok(CapaOutcome {
            capa,
            closed_ncrs: Vec::new(),
            events: appended,
        })
    }

    /// Marks an individual corrective action completed on an open [`Capa`],
    /// enforcing RBAC and persisting a `capa.action_completed` event.
    pub fn complete_corrective_action(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        capa_id: &CapaId,
        action_id: &str,
        completed_at: NaiveDate,
        linked_eco_id: Option<String>,
    ) -> ErpResult<&Capa> {
        let (company, plant) = {
            let capa = self
                .capas
                .get(capa_id)
                .ok_or_else(|| ErpError::NotFound(format!("CAPA '{capa_id}' not found")))?;
            Authorizer::check(
                actor,
                Permission::ManageQuality,
                &capa.company,
                Some(&capa.plant),
            )?;
            if capa.status != CapaStatus::Open {
                return Err(ErpError::Validation(format!(
                    "CAPA '{capa_id}' is already closed"
                )));
            }
            if !capa
                .corrective_actions
                .iter()
                .any(|a| a.action_id == action_id)
            {
                return Err(ErpError::NotFound(format!(
                    "corrective action '{action_id}' not found on CAPA '{capa_id}'"
                )));
            }
            (capa.company.clone(), capa.plant.clone())
        };

        let ev = EventEnvelope::new(
            company,
            Some(plant),
            actor.id.clone(),
            self.writer_id.clone(),
            "capa",
            capa_id.as_str(),
            "capa.action_completed",
            serde_json::to_value(CapaActionCompletedPayload {
                capa_id: capa_id.clone(),
                action_id: action_id.to_string(),
                completed_at,
                linked_eco_id: linked_eco_id.clone(),
                completed_by: actor.id.clone(),
            })?,
        );
        store.append(&[ev])?;

        let capa = self
            .capas
            .get_mut(capa_id)
            .ok_or_else(|| ErpError::NotFound(format!("CAPA '{capa_id}' not found")))?;
        let action = capa
            .corrective_actions
            .iter_mut()
            .find(|a| a.action_id == action_id)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "corrective action '{action_id}' not found on CAPA '{capa_id}'"
                ))
            })?;
        action.completed_at = Some(completed_at);
        if linked_eco_id.is_some() {
            action.linked_eco_id = linked_eco_id;
        }
        Ok(capa)
    }

    /// Records or updates structured 8D problem-solving fields on an open [`Capa`].
    pub fn update_capa_8d(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        capa_id: &CapaId,
        disciplines_8d: Capa8dDisciplines,
    ) -> ErpResult<&Capa> {
        let (company, plant) = {
            let capa = self
                .capas
                .get(capa_id)
                .ok_or_else(|| ErpError::NotFound(format!("CAPA '{capa_id}' not found")))?;
            Authorizer::check(
                actor,
                Permission::ManageQuality,
                &capa.company,
                Some(&capa.plant),
            )?;
            if capa.status != CapaStatus::Open {
                return Err(ErpError::Validation(format!(
                    "CAPA '{capa_id}' is already closed"
                )));
            }
            (capa.company.clone(), capa.plant.clone())
        };
        let ev = EventEnvelope::new(
            company,
            Some(plant),
            actor.id.clone(),
            self.writer_id.clone(),
            "capa",
            capa_id.as_str(),
            "capa.8d_updated",
            serde_json::to_value(Capa8dUpdatedPayload {
                capa_id: capa_id.clone(),
                disciplines_8d: disciplines_8d.clone(),
                updated_by: actor.id.clone(),
            })?,
        );
        store.append(&[ev])?;
        let capa = self
            .capas
            .get_mut(capa_id)
            .ok_or_else(|| ErpError::NotFound(format!("CAPA '{capa_id}' not found")))?;
        capa.disciplines_8d = Some(disciplines_8d);
        Ok(capa)
    }

    /// Records effectiveness verification and closes the [`Capa`], emitting `capa.closed`
    /// and transitioning linked dispositioned NCRs to [`NcrStatus::Closed`].
    pub fn verify_and_close_capa(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        capa_id: &CapaId,
        verification: EffectivenessVerification,
    ) -> ErpResult<CapaOutcome> {
        self.verify_and_close_capa_with_eco_gate(store, actor, capa_id, verification, |_| true)
    }

    /// Same as [`Self::verify_and_close_capa`], additionally requiring every linked ECO on a
    /// corrective action to be verified as `Implemented` by `eco_is_implemented`.
    pub fn verify_and_close_capa_with_eco_gate<F>(
        &mut self,
        store: &dyn EventStore,
        actor: &Actor,
        capa_id: &CapaId,
        verification: EffectivenessVerification,
        eco_is_implemented: F,
    ) -> ErpResult<CapaOutcome>
    where
        F: Fn(&str) -> bool,
    {
        let capa = self
            .capas
            .get(capa_id)
            .ok_or_else(|| ErpError::NotFound(format!("CAPA '{capa_id}' not found")))?;
        Authorizer::check(
            actor,
            Permission::ManageQuality,
            &capa.company,
            Some(&capa.plant),
        )?;
        // Enforce cross-company / plant NCR authorization BEFORE field validations so an
        // unauthorized caller always receives Unauthorized.
        let mut closed_ncrs = Vec::new();
        for ncr_id in &capa.ncr_ids {
            if let Some(ncr) = self.ncrs.get(ncr_id) {
                if ncr.company != capa.company {
                    return Err(ErpError::Unauthorized {
                        actor: actor.id.clone(),
                        permission: format!(
                            "close cross-company NCR '{}' (company '{}') via CAPA '{}' (company '{}')",
                            ncr.id, ncr.company, capa.id, capa.company
                        ),
                        company: ncr.company.as_str().to_string(),
                    });
                }
                Authorizer::check(
                    actor,
                    Permission::ManageQuality,
                    &ncr.company,
                    Some(&ncr.plant),
                )?;
                if ncr.status == NcrStatus::Dispositioned {
                    closed_ncrs.push(ncr_id.clone());
                }
            }
        }
        if capa.status != CapaStatus::Open {
            return Err(ErpError::Validation(format!(
                "CAPA '{capa_id}' is already closed"
            )));
        }
        if !verification.effective {
            return Err(ErpError::Validation(format!(
                "cannot close CAPA '{capa_id}' when effectiveness verification failed"
            )));
        }
        if verification.method.trim().is_empty()
            || (verification.notes.trim().is_empty()
                && verification.evidence_inspection_ids.is_empty())
        {
            return Err(ErpError::Validation(format!(
                "cannot close CAPA '{capa_id}': objective verification method and evidence notes or inspection IDs are required"
            )));
        }
        if let Some(incomplete) = capa
            .corrective_actions
            .iter()
            .find(|a| a.completed_at.is_none())
        {
            return Err(ErpError::Validation(format!(
                "cannot close CAPA '{capa_id}': corrective action '{}' is not completed",
                incomplete.action_id
            )));
        }
        for action in &capa.corrective_actions {
            if let Some(eco_id) = action
                .linked_eco_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !eco_is_implemented(eco_id) {
                    return Err(ErpError::Validation(format!(
                        "cannot close CAPA '{capa_id}': linked ECO '{eco_id}' on corrective action '{}' is not yet Implemented",
                        action.action_id
                    )));
                }
            }
        }

        let mut updated = capa.clone();
        updated.status = CapaStatus::Closed;
        updated.verification = Some(verification);

        let ev = EventEnvelope::new(
            updated.company.clone(),
            Some(updated.plant.clone()),
            actor.id.clone(),
            self.writer_id.clone(),
            "capa",
            updated.id.as_str(),
            "capa.closed",
            serde_json::to_value(CapaClosedPayload {
                capa: updated.clone(),
                closed_ncrs: closed_ncrs.clone(),
            })?,
        );
        let appended = store.append(&[ev])?;

        for ncr_id in &closed_ncrs {
            if let Some(ncr) = self.ncrs.get_mut(ncr_id) {
                ncr.status = NcrStatus::Closed;
            }
        }
        self.capas.insert(updated.id.clone(), updated.clone());

        Ok(CapaOutcome {
            capa: updated,
            closed_ncrs,
            events: appended,
        })
    }

    /// Replays all `"qm"`, `"ncr"`, and `"capa"` events from `store` to rebuild state deterministically.
    pub fn replay_from_store(
        &mut self,
        store: &dyn EventStore,
        company: Option<&CompanyCode>,
    ) -> ErpResult<()> {
        let events = store.query(&EventFilter {
            company: company.cloned(),
            ..Default::default()
        })?;
        let mut inspection_order = Vec::new();
        let mut inspections: BTreeMap<String, InspectionRecord> = BTreeMap::new();
        let mut gauges = GaugeRegistry::new();
        let mut ncrs: BTreeMap<NcrId, Ncr> = BTreeMap::new();
        let mut capas: BTreeMap<CapaId, Capa> = BTreeMap::new();
        let mut journal_seq: u64 = 0;

        for ev in &events {
            if let Some(co) = company
                && &ev.company != co
            {
                continue;
            }
            match ev.event_type.as_str() {
                crate::service::EVENT_PLAN_REGISTERED => {
                    if let Some(value) = ev.payload.get("plan")
                        && let Ok(plan) = serde_json::from_value::<InspectionPlan>(value.clone())
                        && plan.id.as_str() == ev.aggregate_id
                    {
                        self.register_plan(plan)?;
                    }
                }
                crate::service::EVENT_NCR_META => {
                    if let Some(ncr) = ncrs.get_mut(&NcrId::new(&ev.aggregate_id))
                        && ncr.company == ev.company
                        && let Some(id) = ev.payload["work_order_id"].as_str()
                    {
                        ncr.work_order_id = Some(id.to_string());
                    }
                }
                "qm.gauge_registered" => {
                    let Ok(p) = serde_json::from_value::<GaugeRegisteredPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if ev.aggregate_id != p.gauge.gauge_id {
                        continue;
                    }
                    let _ = gauges.register(p.gauge);
                }
                "qm.inspection_recorded" => {
                    let Ok(p) =
                        serde_json::from_value::<InspectionRecordedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if ev.aggregate_id != p.record.id
                        || p.record.company != ev.company
                        || ev.plant.as_ref() != Some(&p.record.plant)
                        || inspections.contains_key(&p.record.id)
                    {
                        continue;
                    }
                    inspection_order.push(p.record.id.clone());
                    inspections.insert(p.record.id.clone(), p.record);
                }
                "ncr.opened" => {
                    let Ok(p) = serde_json::from_value::<NcrOpenedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if ev.aggregate_id != p.ncr.id.as_str()
                        || p.ncr.company != ev.company
                        || ev.plant.as_ref() != Some(&p.ncr.plant)
                        || p.ncr.status != NcrStatus::Open
                        || ncrs.contains_key(&p.ncr.id)
                    {
                        continue;
                    }
                    Self::observe_journal_id(&mut journal_seq, p.journal_entry_id.as_deref());
                    ncrs.insert(p.ncr.id.clone(), p.ncr);
                }
                "ncr.dispositioned" => {
                    let Ok(p) =
                        serde_json::from_value::<NcrDispositionedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if ev.aggregate_id != p.ncr_id.as_str() {
                        continue;
                    }
                    if let Some(ncr) = ncrs.get_mut(&p.ncr_id)
                        && ncr.company == ev.company
                        && ev.plant.as_ref() == Some(&ncr.plant)
                        && ncr.status == NcrStatus::Open
                    {
                        Self::observe_journal_id(&mut journal_seq, p.journal_entry_id.as_deref());
                        ncr.status = NcrStatus::Dispositioned;
                        ncr.disposition = Some(p.decision);
                    }
                }
                "capa.opened" => {
                    let Ok(p) = serde_json::from_value::<CapaOpenedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if ev.aggregate_id != p.capa.id.as_str()
                        || p.capa.company != ev.company
                        || ev.plant.as_ref() != Some(&p.capa.plant)
                        || p.capa.status != CapaStatus::Open
                        || capas.contains_key(&p.capa.id)
                    {
                        continue;
                    }
                    for nid in &p.capa.ncr_ids {
                        if let Some(ncr) = ncrs.get_mut(nid)
                            && ncr.company == ev.company
                        {
                            ncr.capa_id = Some(p.capa.id.clone());
                        }
                    }
                    capas.insert(p.capa.id.clone(), p.capa);
                }
                "capa.action_completed" => {
                    let Ok(p) =
                        serde_json::from_value::<CapaActionCompletedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if ev.aggregate_id != p.capa_id.as_str() {
                        continue;
                    }
                    if let Some(capa) = capas.get_mut(&p.capa_id)
                        && capa.company == ev.company
                        && ev.plant.as_ref() == Some(&capa.plant)
                        && capa.status == CapaStatus::Open
                    {
                        if let Some(action) = capa
                            .corrective_actions
                            .iter_mut()
                            .find(|a| a.action_id == p.action_id)
                        {
                            action.completed_at = Some(p.completed_at);
                            if p.linked_eco_id.is_some() {
                                action.linked_eco_id = p.linked_eco_id;
                            }
                        }
                    }
                }
                "capa.8d_updated" => {
                    let Ok(p) = serde_json::from_value::<Capa8dUpdatedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if ev.aggregate_id != p.capa_id.as_str() {
                        continue;
                    }
                    if let Some(capa) = capas.get_mut(&p.capa_id)
                        && capa.company == ev.company
                        && ev.plant.as_ref() == Some(&capa.plant)
                        && capa.status == CapaStatus::Open
                    {
                        capa.disciplines_8d = Some(p.disciplines_8d);
                    }
                }
                "capa.closed" => {
                    let Ok(p) = serde_json::from_value::<CapaClosedPayload>(ev.payload.clone())
                    else {
                        continue;
                    };
                    if ev.aggregate_id != p.capa.id.as_str()
                        || p.capa.company != ev.company
                        || ev.plant.as_ref() != Some(&p.capa.plant)
                        || p.capa.status != CapaStatus::Closed
                    {
                        continue;
                    }
                    let Some(existing) = capas.get(&p.capa.id) else {
                        continue;
                    };
                    if existing.company != ev.company
                        || ev.plant.as_ref() != Some(&existing.plant)
                        || existing.status != CapaStatus::Open
                        || p.capa.ncr_ids != existing.ncr_ids
                    {
                        continue;
                    }
                    let linked_ncrs = existing.ncr_ids.clone();
                    for nid in &linked_ncrs {
                        if let Some(ncr) = ncrs.get_mut(nid)
                            && ncr.company == ev.company
                        {
                            ncr.capa_id = Some(p.capa.id.clone());
                        }
                    }
                    for nid in &p.closed_ncrs {
                        if linked_ncrs.contains(nid)
                            && let Some(ncr) = ncrs.get_mut(nid)
                            && ncr.company == ev.company
                            && ncr.status == NcrStatus::Dispositioned
                        {
                            ncr.status = NcrStatus::Closed;
                        }
                    }
                    capas.insert(p.capa.id.clone(), p.capa);
                }
                _ => {}
            }
        }

        self.inspection_order = inspection_order;
        self.inspections = inspections;
        if !gauges.is_empty() {
            self.gauges = gauges;
        }
        self.ncrs = ncrs;
        self.capas = capas;
        self.journal_seq = journal_seq;
        Ok(())
    }
}
