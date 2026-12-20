import { apiRequest } from "./client";
import type { components } from "./generated/schema";
import type { ClockAction, MesExecutionDto } from "../types/domain";

export type CreateStationPayload = components["schemas"]["CreateStationRequest"];
export type StationSessionPayload = components["schemas"]["StationSessionRequest"];
export type DispatchStationPayload = components["schemas"]["DispatchStationRequest"];
export type MesTransferPayload = components["schemas"]["MesTransferRequest"];
export type RecordQaMeasurePayload = components["schemas"]["RecordQaMeasureRequest"];
export type UnlockQaGatePayload = components["schemas"]["UnlockQaGateRequest"];
export type BindGenealogyPayload = components["schemas"]["BindGenealogyRequest"];
export type FreezeGenealogyPayload = components["schemas"]["FreezeGenealogyRequest"];
export type RecordMachineEventPayload = components["schemas"]["RecordMachineEventRequest"];
export type UpsertExternalOrderPayload = components["schemas"]["UpsertExternalOrderRequest"];
export type AckOutboxPayload = components["schemas"]["AckOutboxRequest"];

export interface WorkOrderOperationSnapshot {
  seq: number;
  description: string;
  work_center_id: string;
  setup_minutes: string;
  run_minutes_per_unit: string;
  confirmed_good_qty: string;
  confirmed_scrap_qty: string;
  released_to_next_qty: string;
  unreleased_good_qty: string;
  input_available_qty: string;
  min_send_ahead?: string | null;
  auto_release_on_confirm: boolean;
  inspection_plan_id?: string | null;
}

export interface MesPauseSegmentDto {
  paused_at: string;
  resumed_at?: string | null;
  reason: string;
  category?: string;
  reason_code?: string | null;
}

export interface MesExecutionRecord extends MesExecutionDto {
  execution_id: string;
  work_order_id: string;
  routing_step_seq: number;
  parent_serial?: string | null;
  company?: string;
  plant?: string;
  station_id?: string;
  work_center_id?: string;
  operator_id?: string | null;
  phase?: string;
  status?: string;
  gate?: Record<string, unknown> | string;
  pauses?: MesPauseSegmentDto[];
  good_qty?: string;
  scrap_qty?: string;
  scrap_category?: string | null;
  scrap_reason_code?: string | null;
  released_to_next_qty?: string;
  setup_minutes?: string;
  run_minutes?: string;
  unattended_spindle_minutes?: string;
  labor_minutes?: string;
  machine_minutes?: string;
  started_at?: string | null;
  completed_at?: string | null;
  efficiency_pct?: string | null;
  machine_efficiency_pct?: string | null;
}

export interface MesStationQueueItemDto {
  work_order_id: string;
  routing_step_seq: number;
  priority?: string;
  dispatched_at?: string;
  scene_mesh_filename?: string | null;
  highlight_solids?: string[];
}

export interface MesStationDto {
  station_id: string;
  company: string;
  plant: string;
  work_center_id: string;
  display_name: string;
  active_operator?: string | null;
  active_work_order?: string | null;
  active_operation_seq?: number | null;
  touch_kiosk_mode: boolean;
  queue: MesStationQueueItemDto[];
  next_ready?: MesStationQueueItemDto | null;
}

export interface MesGateDto {
  work_order_id: string;
  routing_step_seq: number;
  parent_serial?: string | null;
  blocked: boolean;
  blocking_ncr_id?: string | null;
  allows_downstream: boolean;
  gate: Record<string, unknown> | string;
}

export interface MesQuarantineIntentDto {
  company: string;
  plant: string;
  work_order_id: string;
  routing_step_seq?: number;
  ncr_id: string;
  qty?: unknown;
  storage_location?: string;
}

export interface MesGenealogyLinkDto {
  company: string;
  plant: string;
  work_order_id: string;
  parent_serial: string;
  component_part: string;
  child_lot_or_serial: Record<string, string> | string;
  qty: { value?: string; unit?: string } | string;
  solid_name: string;
  station_id?: string | null;
  routing_step_seq?: number | null;
  bound_at?: string;
}

export interface MesFrozenAsBuiltDto {
  company: string;
  plant: string;
  work_order_id: string;
  parent_serial: string;
  parent_lot_id?: string | null;
  assembly_description?: string | null;
  completed_at?: string;
  tree?: Record<string, unknown>;
}

export interface ReasonCatalogEntry {
  code: string;
  category: string;
  label: string;
  planned: boolean;
}

export interface MesReasonCatalog {
  planned_downtime: ReasonCatalogEntry[];
  unplanned_downtime: ReasonCatalogEntry[];
  scrap_reasons: ReasonCatalogEntry[];
}

export interface SixBigLossRowDto {
  loss: string;
  label: string;
  lost_minutes: string;
  share_pct: string;
  occurrences: number;
}

export interface CategoryParetoRowDto {
  code: string;
  label: string;
  value: string;
  occurrences: number;
}

export interface WorkCenterOeeRowDto {
  work_center_id: string;
  planned_production_minutes: string;
  run_minutes: string;
  planned_downtime_minutes: string;
  unplanned_downtime_minutes: string;
  good_qty: string;
  scrap_qty: string;
  availability_pct: string;
  performance_pct: string;
  quality_pct: string;
  oee_pct: string;
}

export interface MesOeeReportDto {
  planned_production_minutes: string;
  run_minutes: string;
  ideal_run_minutes: string;
  planned_downtime_minutes: string;
  unplanned_downtime_minutes: string;
  good_qty: string;
  scrap_qty: string;
  availability_pct: string;
  performance_pct: string;
  quality_pct: string;
  oee_pct: string;
  six_big_losses: SixBigLossRowDto[];
  downtime_pareto: CategoryParetoRowDto[];
  scrap_pareto: CategoryParetoRowDto[];
  by_work_center: WorkCenterOeeRowDto[];
}

export interface MesExternalOutboxEntryDto {
  event_id: string;
  sequence: number;
  company: string;
  plant: string;
  system: string;
  external_order_id: string;
  work_order_id: string;
  kind: string;
  source_event_type: string;
  occurred_at: string;
  payload: Record<string, unknown>;
  status: "pending" | "acked" | "nacked";
  attempts: number;
  last_error?: string | null;
  acked_at?: string | null;
  acked_by?: string | null;
}

export type MesClockPayload = ClockAction & {
  company?: string;
  plant?: string;
  station_name?: string;
  category?: string;
  reason_code?: string;
  report_breakdown?: boolean;
  scrap_reason?: string;
  scrap_category?: string;
  scrap_reason_code?: string;
};

const tenantBase = (tenant: string) => `/tenants/${encodeURIComponent(tenant)}`;

export const mesApi = {
  listExecutions: (tenant: string, query?: { company?: string; work_order_id?: string }) =>
    apiRequest<{ company?: string; executions: MesExecutionRecord[] }>(
      `${tenantBase(tenant)}/mes/executions`,
      { query },
    ),

  recordClock: (tenant: string, payload: MesClockPayload) =>
    apiRequest<Record<string, unknown>>(`${tenantBase(tenant)}/mes/clock`, {
      method: "POST",
      body: payload,
    }),

  listStations: (tenant: string, query?: { company?: string; plant?: string; work_center_id?: string }) =>
    apiRequest<{ company: string; stations: MesStationDto[] }>(
      `${tenantBase(tenant)}/mes/stations`,
      { query },
    ),

  createStation: (tenant: string, payload: CreateStationPayload) =>
    apiRequest<{ station: MesStationDto; event_id?: string }>(`${tenantBase(tenant)}/mes/stations`, {
      method: "POST",
      body: payload,
    }),

  stationSession: (tenant: string, stationId: string, payload: StationSessionPayload) =>
    apiRequest<{ action: string; station?: MesStationDto }>(
      `${tenantBase(tenant)}/mes/stations/${encodeURIComponent(stationId)}/session`,
      { method: "POST", body: payload },
    ),

  dispatchStation: (tenant: string, stationId: string, payload: DispatchStationPayload) =>
    apiRequest<Record<string, unknown>>(
      `${tenantBase(tenant)}/mes/stations/${encodeURIComponent(stationId)}/dispatch`,
      { method: "POST", body: payload },
    ),

  recordTransfer: (tenant: string, payload: MesTransferPayload) =>
    apiRequest<Record<string, unknown>>(`${tenantBase(tenant)}/mes/transfers`, {
      method: "POST",
      body: payload,
    }),

  listGates: (tenant: string, query?: { company?: string; work_order_id?: string; blocked_only?: boolean }) =>
    apiRequest<{ company: string; gates: MesGateDto[]; quarantine_intents: MesQuarantineIntentDto[] }>(
      `${tenantBase(tenant)}/mes/gates`,
      { query },
    ),

  recordQaMeasure: (tenant: string, payload: RecordQaMeasurePayload) =>
    apiRequest<Record<string, unknown>>(`${tenantBase(tenant)}/mes/qa/measure`, {
      method: "POST",
      body: payload,
    }),

  unlockQaGate: (tenant: string, payload: UnlockQaGatePayload) =>
    apiRequest<Record<string, unknown>>(`${tenantBase(tenant)}/mes/qa/unlock`, {
      method: "POST",
      body: payload,
    }),

  listGenealogy: (tenant: string, query?: { company?: string; work_order_id?: string; parent_serial?: string }) =>
    apiRequest<{ company: string; links: MesGenealogyLinkDto[]; frozen_as_built: MesFrozenAsBuiltDto[] }>(
      `${tenantBase(tenant)}/mes/genealogy`,
      { query },
    ),

  bindGenealogy: (tenant: string, payload: BindGenealogyPayload) =>
    apiRequest<{ link: MesGenealogyLinkDto }>(`${tenantBase(tenant)}/mes/genealogy/bind`, {
      method: "POST",
      body: payload,
    }),

  freezeGenealogy: (tenant: string, payload: FreezeGenealogyPayload) =>
    apiRequest<Record<string, unknown>>(`${tenantBase(tenant)}/mes/genealogy/freeze`, {
      method: "POST",
      body: payload,
    }),

  listReasons: (tenant: string, query?: { company?: string }) =>
    apiRequest<{ company: string; catalog: MesReasonCatalog }>(
      `${tenantBase(tenant)}/mes/reasons`,
      { query },
    ),

  getOee: (tenant: string, query?: { company?: string; work_center_id?: string; from?: string; to?: string }) =>
    apiRequest<{ company: string; report: MesOeeReportDto }>(
      `${tenantBase(tenant)}/mes/oee`,
      { query },
    ),

  recordMachineEvent: (tenant: string, payload: RecordMachineEventPayload) =>
    apiRequest<Record<string, unknown>>(`${tenantBase(tenant)}/mes/machine-events`, {
      method: "POST",
      body: payload,
    }),

  upsertExternalOrder: (tenant: string, payload: UpsertExternalOrderPayload) =>
    apiRequest<Record<string, unknown>>(`${tenantBase(tenant)}/mes/external/orders`, {
      method: "POST",
      body: payload,
    }),

  listExternalOutbox: (
    tenant: string,
    query?: { company?: string; system?: string; status?: string; limit?: number },
  ) =>
    apiRequest<{ company: string; count?: number; events: MesExternalOutboxEntryDto[] }>(
      `${tenantBase(tenant)}/mes/external/outbox`,
      { query },
    ),

  ackExternalOutbox: (tenant: string, eventId: string, payload?: AckOutboxPayload) =>
    apiRequest<Record<string, unknown>>(
      `${tenantBase(tenant)}/mes/external/outbox/${encodeURIComponent(eventId)}/ack`,
      { method: "POST", body: payload ?? { ack: true } },
    ),
};
