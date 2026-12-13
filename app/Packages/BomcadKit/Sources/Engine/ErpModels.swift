import Foundation

// MARK: - erp.overview

/// Live Horizon 4 Enterprise ERP executive summary returned by `erp.overview`.
public struct ErpOverview: Decodable, Hashable, Sendable {
    public let workspace: String
    public let workspaceName: String
    public let mode: String
    public let fiscalYear: Int
    public let eventCount: Int
    public let companies: [CompanySummary]
    public let plants: [PlantSummary]
    public let stockValuationByCurrency: [String: String]
    public let allLedgersReconciled: Bool
    public let consolidation: ConsolidationSummary?
    public let mrp: MrpOverviewSummary?
    public let sap: SapOverviewSummary?
    public let compliance: ComplianceOverviewSummary
    public let ecm: EcmOverviewSummary
    public let phase2: Phase2OperationsSummary?
    public let homesodamachine: HsmOverviewSummary?

    enum CodingKeys: String, CodingKey {
        case workspace
        case workspaceName = "workspace_name"
        case mode
        case fiscalYear = "fiscal_year"
        case eventCount = "event_count"
        case companies
        case plants
        case stockValuationByCurrency = "stock_valuation_by_currency"
        case allLedgersReconciled = "all_ledgers_reconciled"
        case consolidation
        case mrp
        case sap
        case compliance
        case ecm
        case phase2
        case homesodamachine
    }

    public var modeDisplayName: String {
        switch mode {
        case "enterprise_server": "Enterprise Server"
        case "tier1_jsonl": "Tier 1 Git Ledger"
        case "homesodamachine": "HomeSodaMachine Ledger"
        case "project_cad": "CAD Project"
        default: mode
        }
    }

    public struct CompanySummary: Decodable, Hashable, Sendable, Identifiable {
        public let code: String
        public let legalName: String
        public let countryIso2: String
        public let functionalCurrency: String
        public let erpOrigin: String
        public let stockValue: String
        public let glInventoryValue: String
        public let glVariance: String
        public let isReconciled: Bool
        public let eventCount: Int
        public let activePositions: Int

        public var id: String { code }

        enum CodingKeys: String, CodingKey {
            case code
            case legalName = "legal_name"
            case countryIso2 = "country_iso2"
            case functionalCurrency = "functional_currency"
            case erpOrigin = "erp_origin"
            case stockValue = "stock_value"
            case glInventoryValue = "gl_inventory_value"
            case glVariance = "gl_variance"
            case isReconciled = "is_reconciled"
            case eventCount = "event_count"
            case activePositions = "active_positions"
        }

        public var originLabel: String {
            switch erpOrigin {
            case "sap_s4hana": "SAP S/4HANA"
            case "sap_r3": "SAP R/3"
            case "sap_b1": "SAP Business One"
            default: "Native BOMCAD"
            }
        }
    }

    public struct PlantSummary: Decodable, Hashable, Sendable, Identifiable {
        public let id: String
        public let company: String
        public let name: String
        public let city: String
        public let countryIso2: String

        enum CodingKeys: String, CodingKey {
            case id, company, name, city
            case countryIso2 = "country_iso2"
        }
    }

    public struct ConsolidationSummary: Decodable, Hashable, Sendable {
        public let reportingCurrency: String
        public let from: String
        public let to: String
        public let isBalanced: Bool
        public let balanceDifference: String
        public let totalRevenue: String
        public let netIncome: String
        public let totalAssets: String
        public let totalLiabilities: String
        public let totalEquity: String
        public let ctaTotal: String
        public let eliminationsCount: Int
        public let unmatchedIntercompanyCount: Int
        public let entities: [EntityTranslation]

        enum CodingKeys: String, CodingKey {
            case reportingCurrency = "reporting_currency"
            case from, to
            case isBalanced = "is_balanced"
            case balanceDifference = "balance_difference"
            case totalRevenue = "total_revenue"
            case netIncome = "net_income"
            case totalAssets = "total_assets"
            case totalLiabilities = "total_liabilities"
            case totalEquity = "total_equity"
            case ctaTotal = "cta_total"
            case eliminationsCount = "eliminations_count"
            case unmatchedIntercompanyCount = "unmatched_intercompany_count"
            case entities
        }

        public struct EntityTranslation: Decodable, Hashable, Sendable, Identifiable {
            public let company: String
            public let functionalCurrency: String
            public let averageFxRate: String
            public let closingFxRate: String
            public let translatedNetIncome: String
            public let translatedAssets: String
            public let translatedLiabilities: String
            public let ctaAdjustment: String

            public var id: String { company }

            enum CodingKeys: String, CodingKey {
                case company
                case functionalCurrency = "functional_currency"
                case averageFxRate = "average_fx_rate"
                case closingFxRate = "closing_fx_rate"
                case translatedNetIncome = "translated_net_income"
                case translatedAssets = "translated_assets"
                case translatedLiabilities = "translated_liabilities"
                case ctaAdjustment = "cta_adjustment"
            }
        }
    }

    public struct MrpOverviewSummary: Decodable, Hashable, Sendable {
        public let planningDate: String
        public let plannedOrdersCount: Int
        public let exceptionsCount: Int
        public let expediteCount: Int
        public let deferCount: Int
        public let shortageCount: Int
        public let pastDueCount: Int
        public let totalPlannedSpend: String
        public let overloadedWorkCenters: Int

        enum CodingKeys: String, CodingKey {
            case planningDate = "planning_date"
            case plannedOrdersCount = "planned_orders_count"
            case exceptionsCount = "exceptions_count"
            case expediteCount = "expedite_count"
            case deferCount = "defer_count"
            case shortageCount = "shortage_count"
            case pastDueCount = "past_due_count"
            case totalPlannedSpend = "total_planned_spend"
            case overloadedWorkCenters = "overloaded_work_centers"
        }
    }

    public struct SapOverviewSummary: Decodable, Hashable, Sendable {
        public let source: String
        public let totalAnomalies: Int
        public let criticalCount: Int
        public let errorCount: Int
        public let warningCount: Int
        public let rescuePlanCount: Int
        public let totalRescuedQty: String
        public let byCategory: [String: Int]

        enum CodingKeys: String, CodingKey {
            case source
            case totalAnomalies = "total_anomalies"
            case criticalCount = "critical_count"
            case errorCount = "error_count"
            case warningCount = "warning_count"
            case rescuePlanCount = "rescue_plan_count"
            case totalRescuedQty = "total_rescued_qty"
            case byCategory = "by_category"
        }
    }

    public struct ComplianceOverviewSummary: Decodable, Hashable, Sendable {
        public let total: Int
        public let passed: Int
        public let failed: Int
        public let jurisdictionsSupported: [String]?
        public let byJurisdiction: [String: JurisdictionCount]

        enum CodingKeys: String, CodingKey {
            case total, passed, failed
            case jurisdictionsSupported = "jurisdictions_supported"
            case byJurisdiction = "by_jurisdiction"
        }

        public struct JurisdictionCount: Decodable, Hashable, Sendable {
            public let total: Int
            public let passed: Int
        }
    }

    public struct Phase2OperationsSummary: Decodable, Hashable, Sendable {
        public let wms: WmsSummary
        public let mes: MesSummary
        public let maintenance: MaintenanceSummary
        public let copilots: CopilotsCountSummary
        public let wire: WireSummary
        public let docs: DocsCountSummary

        public struct WmsSummary: Decodable, Hashable, Sendable {
            public let binsCount: Int
            public let occupiedBins: Int
            public let wavesCount: Int
            public let handlingUnitsCount: Int
            public let conservationVerified: Bool
            public let eventCount: Int

            enum CodingKeys: String, CodingKey {
                case binsCount = "bins_count"
                case occupiedBins = "occupied_bins"
                case wavesCount = "waves_count"
                case handlingUnitsCount = "handling_units_count"
                case conservationVerified = "conservation_verified"
                case eventCount = "event_count"
            }
        }

        public struct MesSummary: Decodable, Hashable, Sendable {
            public let stationsCount: Int
            public let dispatchItemsCount: Int
            public let executionsCount: Int
            public let genealogyLinksCount: Int
            public let frozenAsBuiltCount: Int
            public let eventCount: Int

            enum CodingKeys: String, CodingKey {
                case stationsCount = "stations_count"
                case dispatchItemsCount = "dispatch_items_count"
                case executionsCount = "executions_count"
                case genealogyLinksCount = "genealogy_links_count"
                case frozenAsBuiltCount = "frozen_as_built_count"
                case eventCount = "event_count"
            }
        }

        public struct MaintenanceSummary: Decodable, Hashable, Sendable {
            public let equipmentCount: Int
            public let pmPlansCount: Int
            public let ordersCount: Int
            public let duePmOrdersCount: Int
            public let activeBreakdownsCount: Int
            public let eventCount: Int

            enum CodingKeys: String, CodingKey {
                case equipmentCount = "equipment_count"
                case pmPlansCount = "pm_plans_count"
                case ordersCount = "orders_count"
                case duePmOrdersCount = "due_pm_orders_count"
                case activeBreakdownsCount = "active_breakdowns_count"
                case eventCount = "event_count"
            }
        }

        public struct CopilotsCountSummary: Decodable, Hashable, Sendable {
            public let total: Int
            public let pendingApproval: Int
            public let approved: Int
            public let executed: Int
            public let rejected: Int

            enum CodingKeys: String, CodingKey {
                case total
                case pendingApproval = "pending_approval"
                case approved, executed, rejected
            }
        }

        public struct WireSummary: Decodable, Hashable, Sendable {
            public let filesCount: Int
            public let odataEndpointsCount: Int

            enum CodingKeys: String, CodingKey {
                case filesCount = "files_count"
                case odataEndpointsCount = "odata_endpoints_count"
            }
        }

        public struct DocsCountSummary: Decodable, Hashable, Sendable {
            public let templatesAvailable: Int
            public let generatedOnDisk: Int

            enum CodingKeys: String, CodingKey {
                case templatesAvailable = "templates_available"
                case generatedOnDisk = "generated_on_disk"
            }
        }
    }

    public struct EcmOverviewSummary: Decodable, Hashable, Sendable {
        public let totalEcos: Int
        public let blastReports: Int
        public let totalFinancialImpact: String

        enum CodingKeys: String, CodingKey {
            case totalEcos = "total_ecos"
            case blastReports = "blast_reports"
            case totalFinancialImpact = "total_financial_impact"
        }
    }

    public struct HsmOverviewSummary: Decodable, Hashable, Sendable {
        public let hsmRoot: String
        public let isClean: Bool
        public let asOf: String?
        public let partsTotal: Int
        public let bomAssemblies: Int
        public let bomEdges: Int
        public let bomMaxDepth: Int
        public let bomIsAcyclic: Bool
        public let vendorsTotal: Int
        public let ordersTotal: Int
        public let purchaseLinesTotal: Int
        public let purchaseSpendComputed: String
        public let purchaseSpendDeclared: String
        public let purchaseSpendDelta: String
        public let currency: String
        public let stockResourcesTotal: Int
        public let laborTotalMinutes: String
        public let machineTimeDeclaredMinutes: String
        public let fittedChecksTotal: Int
        public let eventsIngested: Int
        public let discrepancies: [String]

        enum CodingKeys: String, CodingKey {
            case hsmRoot = "hsm_root"
            case isClean = "is_clean"
            case asOf = "as_of"
            case partsTotal = "parts_total"
            case bomAssemblies = "bom_assemblies"
            case bomEdges = "bom_edges"
            case bomMaxDepth = "bom_max_depth"
            case bomIsAcyclic = "bom_is_acyclic"
            case vendorsTotal = "vendors_total"
            case ordersTotal = "orders_total"
            case purchaseLinesTotal = "purchase_lines_total"
            case purchaseSpendComputed = "purchase_spend_computed"
            case purchaseSpendDeclared = "purchase_spend_declared"
            case purchaseSpendDelta = "purchase_spend_delta"
            case currency
            case stockResourcesTotal = "stock_resources_total"
            case laborTotalMinutes = "labor_total_minutes"
            case machineTimeDeclaredMinutes = "machine_time_declared_minutes"
            case fittedChecksTotal = "fitted_checks_total"
            case eventsIngested = "events_ingested"
            case discrepancies
        }
    }
}

// MARK: - erp.ledger

/// Live MATDOC + ACDOCA stock ledger projection & GL variance proof returned by `erp.ledger`.
public struct ErpLedgerReport: Decodable, Hashable, Sendable {
    public let workspace: String
    public let mode: String
    public let eventCount: Int
    public let allReconciled: Bool
    public let companies: [CompanyLedger]

    enum CodingKeys: String, CodingKey {
        case workspace, mode
        case eventCount = "event_count"
        case allReconciled = "all_reconciled"
        case companies
    }

    public struct CompanyLedger: Decodable, Hashable, Sendable, Identifiable {
        public let company: String
        public let legalName: String
        public let currency: String
        public let journalEntryCount: Int
        public let reconciliation: Reconciliation
        public let bucketTotals: BucketTotals
        public let parts: [PartBalance]
        public let positions: [Position]

        public var id: String { company }

        enum CodingKeys: String, CodingKey {
            case company
            case legalName = "legal_name"
            case currency
            case journalEntryCount = "journal_entry_count"
            case reconciliation
            case bucketTotals = "bucket_totals"
            case parts
            case positions
        }
    }

    public struct Reconciliation: Decodable, Hashable, Sendable {
        public let company: String
        public let subledgerStockValue: String
        public let subledgerWipValue: String
        public let subledgerTotalValue: String
        public let glRaw1300: String
        public let glWip1310: String
        public let glFg1320: String
        public let glQStock1330: String
        public let glQuarantine1340: String
        public let glInTransit1390: String
        public let glInventoryTotal: String
        public let difference: String
        public let isReconciled: Bool

        enum CodingKeys: String, CodingKey {
            case company
            case subledgerStockValue = "subledger_stock_value"
            case subledgerWipValue = "subledger_wip_value"
            case subledgerTotalValue = "subledger_total_value"
            case glRaw1300 = "gl_raw_1300"
            case glWip1310 = "gl_wip_1310"
            case glFg1320 = "gl_fg_1320"
            case glQStock1330 = "gl_q_stock_1330"
            case glQuarantine1340 = "gl_quarantine_1340"
            case glInTransit1390 = "gl_in_transit_1390"
            case glInventoryTotal = "gl_inventory_total"
            case difference
            case isReconciled = "is_reconciled"
        }
    }

    public struct BucketTotals: Decodable, Hashable, Sendable {
        public let unrestrictedQty: String
        public let reservedQty: String
        public let availableQty: String
        public let qStockQty: String
        public let quarantineQty: String
        public let inTransitQty: String
        public let blockedQty: String

        enum CodingKeys: String, CodingKey {
            case unrestrictedQty = "unrestricted_qty"
            case reservedQty = "reserved_qty"
            case availableQty = "available_qty"
            case qStockQty = "q_stock_qty"
            case quarantineQty = "quarantine_qty"
            case inTransitQty = "in_transit_qty"
            case blockedQty = "blocked_qty"
        }
    }

    public struct PartBalance: Decodable, Hashable, Sendable, Identifiable {
        public let partId: String
        public let unit: String
        public let unrestricted: String
        public let reserved: String
        public let available: String
        public let qStock: String
        public let quarantine: String
        public let inTransit: String
        public let blocked: String
        public let totalOnHand: String
        public let fifoLayerValue: String
        public let totalValue: String

        public var id: String { partId }

        enum CodingKeys: String, CodingKey {
            case partId = "part_id"
            case unit, unrestricted, reserved, available
            case qStock = "q_stock"
            case quarantine
            case inTransit = "in_transit"
            case blocked
            case totalOnHand = "total_on_hand"
            case fifoLayerValue = "fifo_layer_value"
            case totalValue = "total_value"
        }
    }

    public struct Position: Decodable, Hashable, Sendable, Identifiable {
        public let partId: String
        public let plant: String
        public let storageLocation: String
        public let bucket: String
        public let wbsId: String?
        public let lotId: String?
        public let serialNo: String?
        public let onHand: String
        public let reserved: String
        public let available: String
        public let unit: String
        public let valuationMethod: String
        public let totalValue: String
        public let averageUnitCost: String?
        public let currency: String
        public let fifoLayersCount: Int

        public var id: String {
            [partId, plant, storageLocation, bucket, lotId ?? "", serialNo ?? ""].joined(separator: "|")
        }

        enum CodingKeys: String, CodingKey {
            case partId = "part_id"
            case plant
            case storageLocation = "storage_location"
            case bucket
            case wbsId = "wbs_id"
            case lotId = "lot_id"
            case serialNo = "serial_no"
            case onHand = "on_hand"
            case reserved, available, unit
            case valuationMethod = "valuation_method"
            case totalValue = "total_value"
            case averageUnitCost = "average_unit_cost"
            case currency
            case fifoLayersCount = "fifo_layers_count"
        }
    }
}

// MARK: - erp.mrp

/// Live time-phased `MD04` MRP and finite-capacity APS work-center load returned by `erp.mrp`.
public struct ErpMrpReport: Decodable, Hashable, Sendable {
    public let workspace: String
    public let hasMrpData: Bool
    public let planningDate: String
    public let totalPlannedSpend: String
    public let plannedOrders: [PlannedOrder]
    public let exceptions: [MrpException]
    public let md04Lists: [Md04List]
    public let workCenterLoads: [WorkCenterLoad]
    public let apsExceptions: [ApsException]
    public let orderCtps: [OrderCtp]

    enum CodingKeys: String, CodingKey {
        case workspace
        case hasMrpData = "has_mrp_data"
        case planningDate = "planning_date"
        case totalPlannedSpend = "total_planned_spend"
        case plannedOrders = "planned_orders"
        case exceptions
        case md04Lists = "md04_lists"
        case workCenterLoads = "work_center_loads"
        case apsExceptions = "aps_exceptions"
        case orderCtps = "order_ctps"
    }

    public struct PlannedOrder: Decodable, Hashable, Sendable, Identifiable {
        public let id: String
        public let partId: String
        public let plant: String
        public let kind: String
        public let sourcePlant: String?
        public let llc: Int
        public let startDate: String
        public let dueDate: String
        public let qty: String
        public let estimatedCost: String

        enum CodingKeys: String, CodingKey {
            case id
            case partId = "part_id"
            case plant, kind
            case sourcePlant = "source_plant"
            case llc
            case startDate = "start_date"
            case dueDate = "due_date"
            case qty
            case estimatedCost = "estimated_cost"
        }
    }

    public struct MrpException: Decodable, Hashable, Sendable, Identifiable {
        public let partId: String
        public let kind: String
        public let referenceId: String
        public let date: String
        public let recommendedDate: String?
        public let qty: String
        public let message: String

        public var id: String { "\(partId)|\(kind)|\(referenceId)|\(date)" }

        enum CodingKeys: String, CodingKey {
            case partId = "part_id"
            case kind
            case referenceId = "reference_id"
            case date
            case recommendedDate = "recommended_date"
            case qty, message
        }
    }

    public struct Md04List: Decodable, Hashable, Sendable, Identifiable {
        public let partId: String
        public let plant: String
        public let llc: Int
        public let safetyStock: String
        public let rows: [Md04Row]

        public var id: String { "\(plant):\(partId)" }

        enum CodingKeys: String, CodingKey {
            case partId = "part_id"
            case plant, llc
            case safetyStock = "safety_stock"
            case rows
        }
    }

    public struct Md04Row: Decodable, Hashable, Sendable, Identifiable {
        public let date: String
        public let kind: String
        public let referenceId: String
        public let changeQty: String
        public let availableQty: String
        public let exceptionKinds: [String]

        public var id: String { "\(date)|\(kind)|\(referenceId)|\(changeQty)|\(availableQty)" }

        enum CodingKeys: String, CodingKey {
            case date, kind
            case referenceId = "reference_id"
            case changeQty = "change_qty"
            case availableQty = "available_qty"
            case exceptionKinds = "exception_kinds"
        }

        public var kindDisplayName: String {
            switch kind {
            case "stock": "Opening Stock"
            case "po_receipt": "PO Receipt"
            case "wo_receipt": "WO Receipt"
            case "sto_receipt": "STO Receipt"
            case "sales_order": "Sales Order"
            case "eto_wbs": "ETO WBS"
            case "forecast": "Forecast"
            case "dependent_demand": "Dep. Demand"
            case "planned_make": "Planned Make"
            case "planned_buy": "Planned Buy"
            case "planned_transfer": "Planned STO"
            default: kind
            }
        }
    }

    public struct WorkCenterLoad: Decodable, Hashable, Sendable, Identifiable {
        public let workCenterId: String
        public let name: String
        public let plant: String
        public let peakFiniteLoadPct: String
        public let peakUnconstrainedLoadPct: String
        public let avgFiniteUtilizationPct: String
        public let overloadedDays: Int
        public let dailyBuckets: [DailyBucket]

        public var id: String { workCenterId }

        public var peakLoadFraction: Double {
            min(max((Double(peakFiniteLoadPct) ?? 0) / 100.0, 0), 1.5)
        }

        enum CodingKeys: String, CodingKey {
            case workCenterId = "work_center_id"
            case name, plant
            case peakFiniteLoadPct = "peak_finite_load_pct"
            case peakUnconstrainedLoadPct = "peak_unconstrained_load_pct"
            case avgFiniteUtilizationPct = "avg_finite_utilization_pct"
            case overloadedDays = "overloaded_days"
            case dailyBuckets = "daily_buckets"
        }

        public struct DailyBucket: Decodable, Hashable, Sendable, Identifiable {
            public let date: String
            public let capacityMinutes: Int
            public let finiteLoadedMinutes: String
            public let unconstrainedLoadedMinutes: String
            public let finiteLoadPct: String
            public let overloaded: Bool

            public var id: String { date }

            enum CodingKeys: String, CodingKey {
                case date
                case capacityMinutes = "capacity_minutes"
                case finiteLoadedMinutes = "finite_loaded_minutes"
                case unconstrainedLoadedMinutes = "unconstrained_loaded_minutes"
                case finiteLoadPct = "finite_load_pct"
                case overloaded
            }
        }
    }

    public struct ApsException: Decodable, Hashable, Sendable, Identifiable {
        public let kind: String
        public let workCenterId: String?
        public let orderId: String?
        public let date: String
        public let loadPct: String
        public let message: String

        public var id: String { "\(kind)|\(workCenterId ?? "")|\(orderId ?? "")|\(date)" }

        enum CodingKeys: String, CodingKey {
            case kind
            case workCenterId = "work_center_id"
            case orderId = "order_id"
            case date
            case loadPct = "load_pct"
            case message
        }
    }

    public struct OrderCtp: Decodable, Hashable, Sendable, Identifiable {
        public let orderId: String
        public let isFirmWorkOrder: Bool
        public let partId: String
        public let requestedDueDate: String
        public let finiteStartDate: String
        public let ctpDate: String
        public let onTime: Bool
        public let delayDays: Int
        public let bottleneckWorkCenter: String?

        public var id: String { orderId }

        enum CodingKeys: String, CodingKey {
            case orderId = "order_id"
            case isFirmWorkOrder = "is_firm_work_order"
            case partId = "part_id"
            case requestedDueDate = "requested_due_date"
            case finiteStartDate = "finite_start_date"
            case ctpDate = "ctp_date"
            case onTime = "on_time"
            case delayDays = "delay_days"
            case bottleneckWorkCenter = "bottleneck_work_center"
        }
    }
}

// MARK: - erp.families & erp.configure (3D Variant CPQ)

public struct ErpFamiliesReply: Decodable, Hashable, Sendable {
    public let families: [ErpProductFamily]
}

public struct ErpProductFamily: Decodable, Hashable, Sendable, Identifiable {
    public let familyId: String
    public let name: String
    public let description: String
    public let plant: String
    public let currency: String
    public let basePrice: String
    public let characteristics: [CharacteristicDef]
    public let presets: [Preset]

    public var id: String { familyId }

    enum CodingKeys: String, CodingKey {
        case familyId = "family_id"
        case name, description, plant, currency
        case basePrice = "base_price"
        case characteristics, presets
    }

    public struct CharacteristicDef: Decodable, Hashable, Sendable, Identifiable {
        public let name: String
        public let label: String
        public let unit: String?
        public let required: Bool
        public let kind: String
        public let options: [JSONValue]?
        public let min: JSONValue?
        public let max: JSONValue?
        public let step: JSONValue?
        public let `default`: JSONValue?

        public var id: String { name }
    }

    public struct Preset: Decodable, Hashable, Sendable, Identifiable {
        public let id: String
        public let label: String
        public let selections: [String: JSONValue]
    }
}

public enum ErpQuoteStatus: String, Decodable, Hashable, Sendable {
    case verified
    case blockedByGeometry = "blocked_by_geometry"
    case invalidConstraints = "invalid_constraints"

    public var title: String {
        switch self {
        case .verified: "Verified — Clears 3D Fit Checks"
        case .blockedByGeometry: "Blocked by 3D Geometry"
        case .invalidConstraints: "Constraint Rule Conflict"
        }
    }
}

/// Live 3D Variant CPQ quote + real `bomcad-fit` clearance proof returned by `erp.configure`.
public struct ErpConfigureResult: Decodable, Hashable, Sendable {
    public let quoteId: String
    public let familyId: String
    public let familyName: String
    public let status: ErpQuoteStatus
    public let selections: [String: JSONValue]
    public let propagated: [String]
    public let defaulted: [String]
    public let minClearanceMm: Double?
    public let maxInterferenceMm3: Double
    public let fitResults: [FitCheckResult]
    public let violations: [GeometryViolation]
    public let constraintViolations: [ConstraintViolation]
    public let bom: [BomLine]
    public let routing: [RoutingOp]
    public let currency: String
    public let materialCost: String
    public let laborCost: String
    public let machineCost: String
    public let conversionCost: String
    public let unitCost: String
    public let sellingPrice: String
    public let grossMargin: String
    public let marginPct: String
    public let priceBreakdown: [PriceLine]
    public let shopLeadDays: Int
    public let procurementLeadDays: Int
    public let leadDays: Int
    public let meshPath: String?
    public let meshDigest: String?
    public let solidNames: [String]

    enum CodingKeys: String, CodingKey {
        case quoteId = "quote_id"
        case familyId = "family_id"
        case familyName = "family_name"
        case status, selections, propagated, defaulted
        case minClearanceMm = "min_clearance_mm"
        case maxInterferenceMm3 = "max_interference_mm3"
        case fitResults = "fit_results"
        case violations
        case constraintViolations = "constraint_violations"
        case bom, routing, currency
        case materialCost = "material_cost"
        case laborCost = "labor_cost"
        case machineCost = "machine_cost"
        case conversionCost = "conversion_cost"
        case unitCost = "unit_cost"
        case sellingPrice = "selling_price"
        case grossMargin = "gross_margin"
        case marginPct = "margin_pct"
        case priceBreakdown = "price_breakdown"
        case shopLeadDays = "shop_lead_days"
        case procurementLeadDays = "procurement_lead_days"
        case leadDays = "lead_days"
        case meshPath = "mesh_path"
        case meshDigest = "mesh_digest"
        case solidNames = "solid_names"
    }

    public struct FitCheckResult: Decodable, Hashable, Sendable, Identifiable {
        public let specId: String
        public let name: String
        public let sideA: [String]
        public let sideB: [String]
        public let passed: Bool
        public let fitState: String
        public let gapMm: Double
        public let interferenceMm3: Double
        public let targetMinGapMm: Double
        public let targetMaxGapMm: Double?
        public let summary: String
        public let reasons: [String]

        public var id: String { specId }

        enum CodingKeys: String, CodingKey {
            case specId = "spec_id"
            case name
            case sideA = "side_a"
            case sideB = "side_b"
            case passed
            case fitState = "fit_state"
            case gapMm = "gap_mm"
            case interferenceMm3 = "interference_mm3"
            case targetMinGapMm = "target_min_gap_mm"
            case targetMaxGapMm = "target_max_gap_mm"
            case summary, reasons
        }
    }

    public struct GeometryViolation: Decodable, Hashable, Sendable, Identifiable {
        public let specId: String
        public let name: String
        public let sideA: [String]
        public let sideB: [String]
        public let gapMm: Double
        public let interferenceMm3: Double
        public let fitState: String
        public let summary: String
        public let recommendation: String

        public var id: String { specId }

        enum CodingKeys: String, CodingKey {
            case specId = "spec_id"
            case name
            case sideA = "side_a"
            case sideB = "side_b"
            case gapMm = "gap_mm"
            case interferenceMm3 = "interference_mm3"
            case fitState = "fit_state"
            case summary, recommendation
        }
    }

    public struct ConstraintViolation: Decodable, Hashable, Sendable, Identifiable {
        public let ruleId: String
        public let explanation: String
        public let characteristics: [String]

        public var id: String { ruleId }

        enum CodingKeys: String, CodingKey {
            case ruleId = "rule_id"
            case explanation, characteristics
        }
    }

    public struct BomLine: Decodable, Hashable, Sendable, Identifiable {
        public let itemNo: Int
        public let partId: String
        public let description: String
        public let category: String
        public let qty: String
        public let unit: String
        public let unitCost: String
        public let extendedCost: String
        public let currency: String
        public let leadTimeDays: Int
        public let solidName: String?

        public var id: String { "\(itemNo):\(partId)" }

        enum CodingKeys: String, CodingKey {
            case itemNo = "item_no"
            case partId = "part_id"
            case description, category, qty, unit
            case unitCost = "unit_cost"
            case extendedCost = "extended_cost"
            case currency
            case leadTimeDays = "lead_time_days"
            case solidName = "solid_name"
        }
    }

    public struct RoutingOp: Decodable, Hashable, Sendable, Identifiable {
        public let seq: Int
        public let workCenterId: String
        public let description: String
        public let setupMinutes: String
        public let runMinutes: String
        public let queueMinutes: String

        public var id: Int { seq }

        enum CodingKeys: String, CodingKey {
            case seq
            case workCenterId = "work_center_id"
            case description
            case setupMinutes = "setup_minutes"
            case runMinutes = "run_minutes"
            case queueMinutes = "queue_minutes"
        }
    }

    public struct PriceLine: Decodable, Hashable, Sendable, Identifiable {
        public let ruleId: String
        public let description: String
        public let amount: String
        public let currency: String

        public var id: String { ruleId }

        enum CodingKeys: String, CodingKey {
            case ruleId = "rule_id"
            case description, amount, currency
        }
    }
}

// MARK: - erp.audit

/// Live SAP S/4 + B1 shadow-diff audit & US/DE/MX compliance verdicts returned by `erp.audit`.
public struct ErpAuditReport: Decodable, Hashable, Sendable {
    public let workspace: String
    public let sap: SapAudit
    public let compliance: ComplianceAudit

    public struct SapAudit: Decodable, Hashable, Sendable {
        public let source: String
        public let summary: Summary
        public let anomalies: [Anomaly]
        public let rescuePlans: [RescuePlan]

        enum CodingKeys: String, CodingKey {
            case source, summary, anomalies
            case rescuePlans = "rescue_plans"
        }

        public struct Summary: Decodable, Hashable, Sendable {
            public let totalAnomalies: Int
            public let criticalCount: Int
            public let errorCount: Int
            public let warningCount: Int
            public let rescuePlanCount: Int
            public let totalRescuedQty: String
            public let byCategory: [String: Int]

            enum CodingKeys: String, CodingKey {
                case totalAnomalies = "total_anomalies"
                case criticalCount = "critical_count"
                case errorCount = "error_count"
                case warningCount = "warning_count"
                case rescuePlanCount = "rescue_plan_count"
                case totalRescuedQty = "total_rescued_qty"
                case byCategory = "by_category"
            }
        }

        public struct Anomaly: Decodable, Hashable, Sendable, Identifiable {
            public let code: String
            public let severity: String
            public let category: String
            public let entities: [String]
            public let recordId: String
            public let description: String
            public let remediation: String
            public let hasRescuePlan: Bool
            public let rescuePlan: RescuePlan?

            public var id: String { "\(code)|\(recordId)|\(description.prefix(32))" }

            enum CodingKeys: String, CodingKey {
                case code, severity, category, entities
                case recordId = "record_id"
                case description, remediation
                case hasRescuePlan = "has_rescue_plan"
                case rescuePlan = "rescue_plan"
            }

            public var categoryLabel: String {
                switch category {
                case "dirty_master_data": "Dirty Master Data"
                case "drifted_or_broken_bom": "Drifted / Broken BOM"
                case "cad_erp_drift": "CAD ↔ ERP Drift"
                case "intercompany_rekey_break": "B1 ↔ S/4 Re-Keying Break"
                case "gr_ir_and_inventory_gl_break": "GR/IR & Inventory-GL Break"
                case "blind_regional_atp_gap": "Blind Regional B1 ATP Gap"
                default: category
                }
            }
        }

        public struct RescuePlan: Decodable, Hashable, Sendable, Identifiable {
            public let b1Entity: String
            public let b1Plant: String
            public let b1DocNum: String
            public let customerCode: String
            public let canonicalPartId: String
            public let b1ItemCode: String
            public let demandedQty: String
            public let localAvailableQty: String
            public let shortfallQty: String
            public let rescuedQty: String
            public let remainingGapQty: String
            public let unit: String
            public let legs: [Leg]

            public var id: String { "\(b1Entity):\(b1DocNum):\(canonicalPartId)" }

            enum CodingKeys: String, CodingKey {
                case b1Entity = "b1_entity"
                case b1Plant = "b1_plant"
                case b1DocNum = "b1_doc_num"
                case customerCode = "customer_code"
                case canonicalPartId = "canonical_part_id"
                case b1ItemCode = "b1_item_code"
                case demandedQty = "demanded_qty"
                case localAvailableQty = "local_available_qty"
                case shortfallQty = "shortfall_qty"
                case rescuedQty = "rescued_qty"
                case remainingGapQty = "remaining_gap_qty"
                case unit, legs
            }

            public struct Leg: Decodable, Hashable, Sendable, Identifiable {
                public let fromCompany: String
                public let fromPlant: String
                public let fromStorageLocation: String
                public let toCompany: String
                public let toPlant: String
                public let toWarehouse: String
                public let canonicalPartId: String
                public let b1ItemCode: String
                public let transferQty: String
                public let unit: String
                public let estimatedLeadDays: Int

                public var id: String { "\(fromPlant)->\(toPlant):\(canonicalPartId):\(transferQty)" }

                enum CodingKeys: String, CodingKey {
                    case fromCompany = "from_company"
                    case fromPlant = "from_plant"
                    case fromStorageLocation = "from_storage_location"
                    case toCompany = "to_company"
                    case toPlant = "to_plant"
                    case toWarehouse = "to_warehouse"
                    case canonicalPartId = "canonical_part_id"
                    case b1ItemCode = "b1_item_code"
                    case transferQty = "transfer_qty"
                    case unit
                    case estimatedLeadDays = "estimated_lead_days"
                }
            }
        }
    }

    public struct ComplianceAudit: Decodable, Hashable, Sendable {
        public let totalCount: Int
        public let passedCount: Int
        public let failedCount: Int
        public let jurisdictionsSupported: [String]?
        public let byJurisdiction: [String: ErpOverview.ComplianceOverviewSummary.JurisdictionCount]?
        public let artifacts: [Artifact]

        enum CodingKeys: String, CodingKey {
            case totalCount = "total_count"
            case passedCount = "passed_count"
            case failedCount = "failed_count"
            case jurisdictionsSupported = "jurisdictions_supported"
            case byJurisdiction = "by_jurisdiction"
            case artifacts
        }

        public struct Artifact: Decodable, Hashable, Sendable, Identifiable {
            public let id: String
            public let jurisdiction: String
            public let format: String
            public let filename: String
            public let path: String?
            public let company: String
            public let invoiceId: String
            public let fiscalUuid: String?
            public let valid: Bool
            public let validator: String
            public let errors: [String]
            public let warnings: [String]
            public let summary: String

            enum CodingKeys: String, CodingKey {
                case id, jurisdiction, format, filename, path, company
                case invoiceId = "invoice_id"
                case fiscalUuid = "fiscal_uuid"
                case valid, validator, errors, warnings, summary
            }
        }
    }
}

// MARK: - erp.copilots & erp.export_pdf (Agentic Copilots, Human Approval Queue & Printable PDFs)

/// Live Agentic Copilot Approval Queue + Printable PDF / Hybrid PDF/A-3b catalog returned by `erp.copilots`.
public struct ErpCopilotsReport: Decodable, Hashable, Sendable {
    public let workspace: String
    public let source: String
    public let rbac: RbacPolicy
    public let summary: QueueSummary
    public let proposals: [Proposal]
    public let documents: [PrintableDocument]

    public var sourceDisplayName: String {
        switch source {
        case "event_store": "Live EventStore Queue"
        case "dry_run_preview": "Dry-Run Copilot Preview"
        default: source
        }
    }

    public struct RbacPolicy: Decodable, Hashable, Sendable {
        public let agentCanPropose: Bool
        public let agentCanApprove: Bool
        public let agentCanExecute: Bool
        public let humanApprovalRequired: Bool
        public let idempotentExecution: Bool
        public let policyLabel: String

        enum CodingKeys: String, CodingKey {
            case agentCanPropose = "agent_can_propose"
            case agentCanApprove = "agent_can_approve"
            case agentCanExecute = "agent_can_execute"
            case humanApprovalRequired = "human_approval_required"
            case idempotentExecution = "idempotent_execution"
            case policyLabel = "policy_label"
        }
    }

    public struct QueueSummary: Decodable, Hashable, Sendable {
        public let total: Int
        public let pendingApproval: Int
        public let approved: Int
        public let executed: Int
        public let rejected: Int

        enum CodingKeys: String, CodingKey {
            case total
            case pendingApproval = "pending_approval"
            case approved, executed, rejected
        }
    }

    public struct Proposal: Decodable, Hashable, Sendable, Identifiable {
        public let id: String
        public let copilotKind: String
        public let company: String
        public let plant: String?
        public let title: String
        public let summary: String
        public let severity: String
        public let requiredHumanRoles: [String]
        public let proposedByActor: String
        public let proposedAt: String
        public let status: String
        public let actionKind: String
        public let decidedBy: String?
        public let decidedAt: String?
        public let decisionNote: String?
        public let executedBy: String?
        public let executedAt: String?
        public let executionResult: JSONValue?
        public let evidence: JSONValue?
        public let actionPayload: JSONValue?

        enum CodingKeys: String, CodingKey {
            case id
            case copilotKind = "copilot_kind"
            case company, plant, title, summary, severity
            case requiredHumanRoles = "required_human_roles"
            case proposedByActor = "proposed_by_actor"
            case proposedAt = "proposed_at"
            case status
            case actionKind = "action_kind"
            case decidedBy = "decided_by"
            case decidedAt = "decided_at"
            case decisionNote = "decision_note"
            case executedBy = "executed_by"
            case executedAt = "executed_at"
            case executionResult = "execution_result"
            case evidence
            case actionPayload = "action_payload"
        }

        public var copilotDisplayName: String {
            switch copilotKind {
            case "shortage_reschedule": "Shortage + 3D Fit"
            case "invoice_three_way_match": "Invoice 3-Way Match"
            case "sap_dirty_data_repair": "SAP Dirty-Data Repair"
            default: copilotKind
            }
        }

        public var statusDisplayName: String {
            switch status {
            case "pending_approval": "Pending Approval"
            case "approved": "Approved"
            case "executed": "Executed"
            case "rejected": "Rejected"
            default: status.capitalized
            }
        }

        public var actionDisplayName: String {
            switch actionKind {
            case "draft_po": "Draft PO"
            case "intercompany_sto": "Intercompany STO"
            case "approved_substitute_swap": "3D Substitute Swap"
            case "post_ap_invoice": "Post AP Invoice"
            case "block_invoice_exception": "Block Exception"
            case "fix_sap_uom": "Fix SAP UoM"
            case "break_sap_bom_cycle": "Break BOM Cycle"
            case "align_intercompany_price": "Align IC Price"
            case "create_counterparty_order": "Create Counterparty Order"
            case "rescue_b1_stockout": "Rescue B1 Stockout"
            default: actionKind
            }
        }
    }

    public func replacing(proposal updated: Proposal, summary newSummary: QueueSummary) -> ErpCopilotsReport {
        var next = proposals
        if let idx = next.firstIndex(where: { $0.id == updated.id }) {
            next[idx] = updated
        } else {
            next.insert(updated, at: 0)
        }
        return ErpCopilotsReport(
            workspace: workspace,
            source: source,
            rbac: rbac,
            summary: newSummary,
            proposals: next,
            documents: documents
        )
    }

    public struct PrintableDocument: Decodable, Hashable, Sendable, Identifiable {
        public let kind: String
        public let title: String
        public let subtitle: String
        public let standard: String
        public let defaultFilename: String
        public let existingPath: String?
        public let existingBytes: Int?
        public let embeddedXmlName: String?
        public let referenceId: String

        public var id: String { kind }

        public var isHybridPdfA3: Bool {
            kind == "hybrid-facturx" || embeddedXmlName != nil || standard.contains("PDF/A-3")
        }

        enum CodingKeys: String, CodingKey {
            case kind, title, subtitle, standard
            case defaultFilename = "default_filename"
            case existingPath = "existing_path"
            case existingBytes = "existing_bytes"
            case embeddedXmlName = "embedded_xml_name"
            case referenceId = "reference_id"
        }
    }
}

/// Exported PDF / Hybrid PDF/A-3b artifact confirmation returned by `erp.export_pdf`.
public struct ErpPdfExportResult: Decodable, Hashable, Sendable {
    public let path: String
    public let bytes: Int
    public let kind: String
    public let title: String?
    public let standard: String?
    public let embeddedXmlName: String?

    enum CodingKeys: String, CodingKey {
        case path, bytes, kind, title, standard
        case embeddedXmlName = "embedded_xml_name"
    }
}

// MARK: - erp.copilot_decide (Wave 10 Strict RBAC Human Approval Queue Decision)

/// RBAC roles selectable in the native Mac Approval Queue (`Role::Agent` is fail-closed in Rust).
public enum ErpRbacRole: String, CaseIterable, Identifiable, Hashable, Sendable {
    case buyer
    case accountant
    case planner
    case engineer
    case sales
    case quality
    case warehouse
    case shopFloor = "shop_floor"
    case auditor
    case admin
    case agent

    public var id: String { rawValue }

    public var displayName: String {
        switch self {
        case .buyer: "Buyer"
        case .accountant: "Accountant"
        case .planner: "Planner"
        case .engineer: "Engineer"
        case .sales: "Sales"
        case .quality: "Quality"
        case .warehouse: "Warehouse"
        case .shopFloor: "Shop floor"
        case .auditor: "Auditor"
        case .admin: "Admin"
        case .agent: "Agent"
        }
    }

    public var isAgent: Bool { self == .agent }
}

/// Live confirmation returned by `erp.copilot_decide` after committing to the SQLite WAL `EventStore`.
public struct ErpCopilotDecideResult: Decodable, Hashable, Sendable {
    public let workspace: String
    public let decision: String
    public let actor: String
    public let role: String
    public let eventsEmitted: Int
    public let proposal: ErpCopilotsReport.Proposal
    public let summary: ErpCopilotsReport.QueueSummary

    enum CodingKeys: String, CodingKey {
        case workspace, decision, actor, role
        case eventsEmitted = "events_emitted"
        case proposal, summary
    }
}

// MARK: - erp.journal (Wave 10 Live ACDOCA Universal Journal & OB52 12-Period Close Matrix)

/// Live ACDOCA Universal Journal browser & OB52 fiscal period status matrix returned by `erp.journal`.
public struct ErpJournalReport: Decodable, Hashable, Sendable {
    public let workspace: String
    public let mode: String
    public let fiscalYear: Int
    public let filters: Filters
    public let summary: Summary
    public let entries: [Entry]
    public let ob52: Ob52Matrix

    enum CodingKeys: String, CodingKey {
        case workspace, mode
        case fiscalYear = "fiscal_year"
        case filters, summary, entries, ob52
    }

    public struct Filters: Decodable, Hashable, Sendable {
        public let company: String?
        public let account: String?
        public let period: String?
        public let q: String?
        public let limit: Int
    }

    public struct Summary: Decodable, Hashable, Sendable {
        public let totalEntriesInStore: Int
        public let matchedEntries: Int
        public let returnedEntries: Int
        public let truncated: Bool
        public let totalLines: Int
        public let allBalanced: Bool
        public let unbalancedEntries: Int
        public let totalsByCurrency: [String: CurrencyTotals]
        public let totalFunctionalDebits: String?
        public let totalFunctionalCredits: String?
        public let difference: String?

        /// Formatted per-currency summary string (never adds amounts across distinct currencies).
        public var perCurrencyVolumeLabel: String {
            let sorted = totalsByCurrency.keys.sorted()
            if sorted.isEmpty {
                return totalFunctionalDebits ?? "0.00"
            }
            if sorted.count == 1, let ccy = sorted.first, let tot = totalsByCurrency[ccy] {
                return "\(ccy) \(tot.debits)"
            }
            return sorted
                .compactMap { ccy in totalsByCurrency[ccy].map { "\(ccy) \($0.debits)" } }
                .joined(separator: " · ")
        }

        enum CodingKeys: String, CodingKey {
            case totalEntriesInStore = "total_entries_in_store"
            case matchedEntries = "matched_entries"
            case returnedEntries = "returned_entries"
            case truncated
            case totalLines = "total_lines"
            case allBalanced = "all_balanced"
            case unbalancedEntries = "unbalanced_entries"
            case totalsByCurrency = "totals_by_currency"
            case totalFunctionalDebits = "total_functional_debits"
            case totalFunctionalCredits = "total_functional_credits"
            case difference
        }
    }

    public struct CurrencyTotals: Decodable, Hashable, Sendable {
        public let debits: String
        public let credits: String
        public let difference: String
        public let balanced: Bool
    }

    public struct Entry: Decodable, Hashable, Sendable, Identifiable {
        public let id: String
        public let eventSeq: Int
        public let eventId: String
        public let eventType: String
        public let company: String
        public let postingDate: String
        public let documentDate: String
        public let period: String
        public let fiscalYear: Int
        public let periodNo: Int
        public let reference: String
        public let postedBy: String
        public let sourceEventId: String?
        public let reversesEntryId: String?
        public let isReversal: Bool
        public let currency: String
        public let functionalCurrency: String
        public let totalDebit: String?
        public let totalCredit: String?
        public let totalFunctionalDebit: String?
        public let totalFunctionalCredit: String?
        public let isBalanced: Bool
        public let lineCount: Int
        public let lines: [Line]

        enum CodingKeys: String, CodingKey {
            case id
            case eventSeq = "event_seq"
            case eventId = "event_id"
            case eventType = "event_type"
            case company
            case postingDate = "posting_date"
            case documentDate = "document_date"
            case period
            case fiscalYear = "fiscal_year"
            case periodNo = "period_no"
            case reference
            case postedBy = "posted_by"
            case sourceEventId = "source_event_id"
            case reversesEntryId = "reverses_entry_id"
            case isReversal = "is_reversal"
            case currency
            case functionalCurrency = "functional_currency"
            case totalDebit = "total_debit"
            case totalCredit = "total_credit"
            case totalFunctionalDebit = "total_functional_debit"
            case totalFunctionalCredit = "total_functional_credit"
            case isBalanced = "is_balanced"
            case lineCount = "line_count"
            case lines
        }

        public struct Line: Decodable, Hashable, Sendable, Identifiable {
            public let lineNo: Int
            public let account: String
            public let accountName: String
            public let accountType: String
            public let side: String
            public let debit: String
            public let credit: String
            public let currency: String
            public let functionalDebit: String
            public let functionalCredit: String
            public let functionalCurrency: String
            public let costCenter: String?
            public let wbs: String?
            public let partnerCompany: String?
            public let partId: String?
            public let lotId: String?
            public let memo: String

            public var id: Int { lineNo }

            enum CodingKeys: String, CodingKey {
                case lineNo = "line_no"
                case account
                case accountName = "account_name"
                case accountType = "account_type"
                case side, debit, credit, currency
                case functionalDebit = "functional_debit"
                case functionalCredit = "functional_credit"
                case functionalCurrency = "functional_currency"
                case costCenter = "cost_center"
                case wbs
                case partnerCompany = "partner_company"
                case partId = "part_id"
                case lotId = "lot_id"
                case memo
            }
        }
    }

    public struct Ob52Matrix: Decodable, Hashable, Sendable {
        public let fiscalYear: Int
        public let nextFiscalYear: Int
        public let periods: [String]
        public let companies: [CompanyPeriods]

        enum CodingKeys: String, CodingKey {
            case fiscalYear = "fiscal_year"
            case nextFiscalYear = "next_fiscal_year"
            case periods, companies
        }

        public struct CompanyPeriods: Decodable, Hashable, Sendable, Identifiable {
            public let company: String
            public let legalName: String
            public let functionalCurrency: String
            public let fyClosedCount: Int
            public let fySoftClosedCount: Int
            public let fyOpenCount: Int
            public let nextFyP01Status: String
            public let periods: [PeriodCell]

            public var id: String { company }

            enum CodingKeys: String, CodingKey {
                case company
                case legalName = "legal_name"
                case functionalCurrency = "functional_currency"
                case fyClosedCount = "fy_closed_count"
                case fySoftClosedCount = "fy_soft_closed_count"
                case fyOpenCount = "fy_open_count"
                case nextFyP01Status = "next_fy_p01_status"
                case periods
            }
        }

        public struct PeriodCell: Decodable, Hashable, Sendable, Identifiable {
            public let period: String
            public let fiscalYear: Int
            public let periodNo: Int
            public let label: String
            public let status: String
            public let postingAllowed: Bool
            public let entryCount: Int
            public let closedBy: String?
            public let closedAt: String?

            public var id: String { period }

            enum CodingKeys: String, CodingKey {
                case period
                case fiscalYear = "fiscal_year"
                case periodNo = "period_no"
                case label, status
                case postingAllowed = "posting_allowed"
                case entryCount = "entry_count"
                case closedBy = "closed_by"
                case closedAt = "closed_at"
            }

            public var statusDisplayName: String {
                switch status {
                case "open": "Open"
                case "soft_closed": "Soft Closed"
                case "closed": "Closed"
                default: status.capitalized
                }
            }
        }
    }
}

// MARK: - erp.part_360 (Wave 10 Material Master 360°: MM03 · CS03 · CS15 · MATDOC · MD04)

/// Live Material Master 360° dossier returned by `erp.part_360`.
public struct ErpPart360: Decodable, Hashable, Sendable {
    public let workspace: String
    public let partId: String
    public let meshPath: String?
    public let meshSource: String?
    public let parentMeshPath: String?
    public let parentMeshPartId: String?
    public let cadSolids: [String]
    public let materialMaster: MaterialMaster
    public let bom: Cs03Bom
    public let whereUsed: [WhereUsedItem]
    public let stock: StockSection
    public let openPurchaseOrders: [OpenPurchaseOrder]
    public let openWorkOrders: [OpenWorkOrder]
    public let openSalesOrders: [OpenSalesOrder]
    public let documentsSummary: DocumentsSummary
    public let md04: Md04Section
    public let sapAnomalies: [ErpAuditReport.SapAudit.Anomaly]
    public let sapAnomaliesCount: Int

    public var effectiveMeshPath: String? {
        if let direct = meshPath, !direct.isEmpty { return direct }
        if let parent = parentMeshPath, !parent.isEmpty { return parent }
        return nil
    }

    public var isUsingParentMesh: Bool {
        (meshPath == nil || meshPath?.isEmpty == true) && (parentMeshPath != nil && parentMeshPath?.isEmpty == false)
    }

    enum CodingKeys: String, CodingKey {
        case workspace
        case partId = "part_id"
        case meshPath = "mesh_path"
        case meshSource = "mesh_source"
        case parentMeshPath = "parent_mesh_path"
        case parentMeshPartId = "parent_mesh_part_id"
        case cadSolids = "cad_solids"
        case materialMaster = "material_master"
        case bom
        case whereUsed = "where_used"
        case stock
        case openPurchaseOrders = "open_purchase_orders"
        case openWorkOrders = "open_work_orders"
        case openSalesOrders = "open_sales_orders"
        case documentsSummary = "documents_summary"
        case md04
        case sapAnomalies = "sap_anomalies"
        case sapAnomaliesCount = "sap_anomalies_count"
    }

    public struct MaterialMaster: Decodable, Hashable, Sendable {
        public let partId: String
        public let description: String
        public let kind: String
        public let materialType: String
        public let baseUnit: String
        public let makeOrBuy: String
        public let inventoryClass: String?
        public let valuationMethod: String?
        public let unitCost: String?
        public let currency: String
        public let leadDays: Int?
        public let safetyStock: String?
        public let lotSizing: String?
        public let grossWeight: String?
        public let weightUnit: String?
        public let plants: [PlantProfile]
        public let sapB1Mappings: [SapB1Mapping]
        public let approvedVendors: [ApprovedVendor]
        public let routings: [PartRouting]
        public let ecos: [PartEco]

        enum CodingKeys: String, CodingKey {
            case partId = "part_id"
            case description, kind
            case materialType = "material_type"
            case baseUnit = "base_unit"
            case makeOrBuy = "make_or_buy"
            case inventoryClass = "inventory_class"
            case valuationMethod = "valuation_method"
            case unitCost = "unit_cost"
            case currency
            case leadDays = "lead_days"
            case safetyStock = "safety_stock"
            case lotSizing = "lot_sizing"
            case grossWeight = "gross_weight"
            case weightUnit = "weight_unit"
            case plants
            case sapB1Mappings = "sap_b1_mappings"
            case approvedVendors = "approved_vendors"
            case routings, ecos
        }
    }

    public struct PlantProfile: Decodable, Hashable, Sendable, Identifiable {
        public let plant: String
        public let company: String?
        public let mrpType: String
        public let procurementType: String
        public let makeOrBuy: String
        public let leadDays: Int
        public let safetyStock: String
        public let lotSizing: String
        public let unitCost: String?
        public let source: String

        public var id: String { plant }

        enum CodingKeys: String, CodingKey {
            case plant, company
            case mrpType = "mrp_type"
            case procurementType = "procurement_type"
            case makeOrBuy = "make_or_buy"
            case leadDays = "lead_days"
            case safetyStock = "safety_stock"
            case lotSizing = "lot_sizing"
            case unitCost = "unit_cost"
            case source
        }
    }

    public struct SapB1Mapping: Decodable, Hashable, Sendable, Identifiable {
        public let company: String
        public let plant: String
        public let itemCode: String
        public let itemName: String
        public let corpMatnr: String
        public let inventoryUom: String
        public let buyUom: String
        public let avgPrice: String
        public let b1OnHand: String

        public var id: String { "\(company):\(plant):\(itemCode)" }

        enum CodingKeys: String, CodingKey {
            case company, plant
            case itemCode = "item_code"
            case itemName = "item_name"
            case corpMatnr = "corp_matnr"
            case inventoryUom = "inventory_uom"
            case buyUom = "buy_uom"
            case avgPrice = "avg_price"
            case b1OnHand = "b1_on_hand"
        }
    }

    public struct ApprovedVendor: Decodable, Hashable, Sendable, Identifiable {
        public let vendorId: String?
        public let vendorName: String
        public let vendorPartNumber: String?
        public let unitPrice: String?
        public let currency: String?
        public let leadDays: Int?
        public let poReference: String?
        public let source: String

        public var id: String { "\(vendorId ?? vendorName):\(poReference ?? vendorPartNumber ?? source)" }

        enum CodingKeys: String, CodingKey {
            case vendorId = "vendor_id"
            case vendorName = "vendor_name"
            case vendorPartNumber = "vendor_part_number"
            case unitPrice = "unit_price"
            case currency
            case leadDays = "lead_days"
            case poReference = "po_reference"
            case source
        }
    }

    public struct PartRouting: Decodable, Hashable, Sendable, Identifiable {
        public let routingId: String
        public let plant: String
        public let revision: String
        public let operationCount: Int
        public let operations: [RoutingOp]

        public var id: String { "\(routingId):\(plant):\(revision)" }

        enum CodingKeys: String, CodingKey {
            case routingId = "routing_id"
            case plant, revision
            case operationCount = "operation_count"
            case operations
        }

        public struct RoutingOp: Decodable, Hashable, Sendable, Identifiable {
            public let seq: Int
            public let workCenterId: String
            public let description: String
            public let setupMinutes: String
            public let runMinutesPerUnit: String
            public let queueMinutes: String

            public var id: Int { seq }

            enum CodingKeys: String, CodingKey {
                case seq
                case workCenterId = "work_center_id"
                case description
                case setupMinutes = "setup_minutes"
                case runMinutesPerUnit = "run_minutes_per_unit"
                case queueMinutes = "queue_minutes"
            }
        }
    }

    public struct PartEco: Decodable, Hashable, Sendable, Identifiable {
        public let ecoId: String
        public let company: String
        public let plant: String
        public let partId: String
        public let fromRev: String
        public let toRev: String
        public let title: String
        public let status: String
        public let effectiveDate: String

        public var id: String { ecoId }

        enum CodingKeys: String, CodingKey {
            case ecoId = "eco_id"
            case company, plant
            case partId = "part_id"
            case fromRev = "from_rev"
            case toRev = "to_rev"
            case title, status
            case effectiveDate = "effective_date"
        }
    }

    public struct Cs03Bom: Decodable, Hashable, Sendable {
        public let parentPartId: String
        public let componentCount: Int
        public let rolledUpMaterialCost: String?
        public let components: [BomComponent]

        enum CodingKeys: String, CodingKey {
            case parentPartId = "parent_part_id"
            case componentCount = "component_count"
            case rolledUpMaterialCost = "rolled_up_material_cost"
            case components
        }

        public struct BomComponent: Decodable, Hashable, Sendable, Identifiable {
            public let childPartId: String
            public let description: String
            public let qtyPer: String
            public let unit: String
            public let scrapRate: String
            public let makeOrBuy: String
            public let unitCost: String?
            public let extendedCost: String?
            public let onHandQty: String
            public let availableQty: String
            public let source: String

            public var id: String { "\(childPartId):\(source)" }

            enum CodingKeys: String, CodingKey {
                case childPartId = "child_part_id"
                case description
                case qtyPer = "qty_per"
                case unit
                case scrapRate = "scrap_rate"
                case makeOrBuy = "make_or_buy"
                case unitCost = "unit_cost"
                case extendedCost = "extended_cost"
                case onHandQty = "on_hand_qty"
                case availableQty = "available_qty"
                case source
            }
        }
    }

    public struct WhereUsedItem: Decodable, Hashable, Sendable, Identifiable {
        public let parentPartId: String
        public let parentDescription: String
        public let viaChildPartId: String
        public let level: Int
        public let qtyPer: String
        public let unit: String
        public let scrapRate: String
        public let source: String

        public var id: String { "\(level):\(parentPartId):\(viaChildPartId)" }

        enum CodingKeys: String, CodingKey {
            case parentPartId = "parent_part_id"
            case parentDescription = "parent_description"
            case viaChildPartId = "via_child_part_id"
            case level
            case qtyPer = "qty_per"
            case unit
            case scrapRate = "scrap_rate"
            case source
        }
    }

    public struct StockSection: Decodable, Hashable, Sendable {
        public let totalOnHand: String
        public let totalReserved: String
        public let totalAvailable: String
        public let totalUnrestricted: String
        public let totalQStock: String
        public let totalQuarantine: String
        public let totalInTransit: String
        public let totalBlocked: String
        public let fifoLayerCount: Int
        public let valuationByCurrency: [String: String]
        public let byCompany: [CompanyStock]
        public let positions: [StockPosition]
        public let fifoLayers: [FifoLayer]
        public let recentMovements: [StockMovement]

        enum CodingKeys: String, CodingKey {
            case totalOnHand = "total_on_hand"
            case totalReserved = "total_reserved"
            case totalAvailable = "total_available"
            case totalUnrestricted = "total_unrestricted"
            case totalQStock = "total_q_stock"
            case totalQuarantine = "total_quarantine"
            case totalInTransit = "total_in_transit"
            case totalBlocked = "total_blocked"
            case fifoLayerCount = "fifo_layer_count"
            case valuationByCurrency = "valuation_by_currency"
            case byCompany = "by_company"
            case positions
            case fifoLayers = "fifo_layers"
            case recentMovements = "recent_movements"
        }

        public struct CompanyStock: Decodable, Hashable, Sendable, Identifiable {
            public let company: String
            public let legalName: String
            public let currency: String
            public let unrestricted: String
            public let reserved: String
            public let available: String
            public let qStock: String
            public let quarantine: String
            public let inTransit: String
            public let blocked: String
            public let totalOnHand: String
            public let fifoLayerValue: String
            public let totalValue: String

            public var id: String { company }

            enum CodingKeys: String, CodingKey {
                case company
                case legalName = "legal_name"
                case currency, unrestricted, reserved, available
                case qStock = "q_stock"
                case quarantine
                case inTransit = "in_transit"
                case blocked
                case totalOnHand = "total_on_hand"
                case fifoLayerValue = "fifo_layer_value"
                case totalValue = "total_value"
            }
        }

        public struct StockPosition: Decodable, Hashable, Sendable, Identifiable {
            public let company: String
            public let plant: String
            public let storageLocation: String
            public let bucket: String
            public let wbsId: String?
            public let lotId: String?
            public let serialNo: String?
            public let onHand: String
            public let reserved: String
            public let available: String
            public let unit: String
            public let inventoryClass: String
            public let valuationMethod: String
            public let glAccount: String
            public let totalValue: String
            public let averageUnitCost: String?
            public let currency: String
            public let fifoLayersCount: Int
            public let fifoLayers: [FifoLayer]

            public var id: String {
                [company, plant, storageLocation, bucket, lotId ?? "", serialNo ?? ""].joined(separator: "|")
            }

            enum CodingKeys: String, CodingKey {
                case company, plant
                case storageLocation = "storage_location"
                case bucket
                case wbsId = "wbs_id"
                case lotId = "lot_id"
                case serialNo = "serial_no"
                case onHand = "on_hand"
                case reserved, available, unit
                case inventoryClass = "inventory_class"
                case valuationMethod = "valuation_method"
                case glAccount = "gl_account"
                case totalValue = "total_value"
                case averageUnitCost = "average_unit_cost"
                case currency
                case fifoLayersCount = "fifo_layers_count"
                case fifoLayers = "fifo_layers"
            }
        }

        public struct FifoLayer: Decodable, Hashable, Sendable, Identifiable {
            public let company: String
            public let plant: String
            public let storageLocation: String
            public let bucket: String
            public let layerId: String
            public let receivedAt: String
            public let sourceEventId: String
            public let lotId: String?
            public let serialNo: String?
            public let unitCost: String
            public let remainingQty: String
            public let remainingValue: String
            public let currency: String

            public var id: String { "\(company):\(plant):\(layerId)" }

            enum CodingKeys: String, CodingKey {
                case company, plant
                case storageLocation = "storage_location"
                case bucket
                case layerId = "layer_id"
                case receivedAt = "received_at"
                case sourceEventId = "source_event_id"
                case lotId = "lot_id"
                case serialNo = "serial_no"
                case unitCost = "unit_cost"
                case remainingQty = "remaining_qty"
                case remainingValue = "remaining_value"
                case currency
            }
        }

        public struct StockMovement: Decodable, Hashable, Sendable, Identifiable {
            public let eventSeq: Int
            public let eventId: String
            public let eventType: String
            public let company: String
            public let plant: String?
            public let postingDate: String
            public let movementType: String
            public let sapCode: String
            public let qty: String
            public let unit: String
            public let totalValue: String
            public let currency: String
            public let reference: String
            public let orderId: String?
            public let lotId: String?
            public let serialNo: String?
            public let isReversed: Bool

            public var id: String { eventId }

            enum CodingKeys: String, CodingKey {
                case eventSeq = "event_seq"
                case eventId = "event_id"
                case eventType = "event_type"
                case company, plant
                case postingDate = "posting_date"
                case movementType = "movement_type"
                case sapCode = "sap_code"
                case qty, unit
                case totalValue = "total_value"
                case currency, reference
                case orderId = "order_id"
                case lotId = "lot_id"
                case serialNo = "serial_no"
                case isReversed = "is_reversed"
            }
        }
    }

    public struct OpenPurchaseOrder: Decodable, Hashable, Sendable, Identifiable {
        public let poId: String
        public let company: String?
        public let plant: String
        public let vendorId: String?
        public let vendorName: String?
        public let status: String
        public let lineNo: Int
        public let orderedQty: String
        public let receivedQty: String
        public let openQty: String
        public let unit: String
        public let unitPrice: String?
        public let currency: String?
        public let expectedDelivery: String?
        public let wbsId: String?
        public let source: String

        public var id: String { "\(poId):\(lineNo):\(source)" }

        enum CodingKeys: String, CodingKey {
            case poId = "po_id"
            case company, plant
            case vendorId = "vendor_id"
            case vendorName = "vendor_name"
            case status
            case lineNo = "line_no"
            case orderedQty = "ordered_qty"
            case receivedQty = "received_qty"
            case openQty = "open_qty"
            case unit
            case unitPrice = "unit_price"
            case currency
            case expectedDelivery = "expected_delivery"
            case wbsId = "wbs_id"
            case source
        }
    }

    public struct OpenWorkOrder: Decodable, Hashable, Sendable, Identifiable {
        public let woId: String
        public let company: String?
        public let plant: String
        public let assemblyPartId: String
        public let role: String
        public let status: String
        public let plannedQty: String
        public let completedOrIssuedQty: String
        public let openQty: String
        public let unit: String
        public let plannedStart: String?
        public let plannedDue: String
        public let wbsId: String?
        public let source: String

        public var id: String { "\(woId):\(role):\(source)" }

        enum CodingKeys: String, CodingKey {
            case woId = "wo_id"
            case company, plant
            case assemblyPartId = "assembly_part_id"
            case role, status
            case plannedQty = "planned_qty"
            case completedOrIssuedQty = "completed_or_issued_qty"
            case openQty = "open_qty"
            case unit
            case plannedStart = "planned_start"
            case plannedDue = "planned_due"
            case wbsId = "wbs_id"
            case source
        }
    }

    public struct OpenSalesOrder: Decodable, Hashable, Sendable, Identifiable {
        public let soId: String
        public let company: String?
        public let plant: String?
        public let customerId: String?
        public let status: String
        public let lineNo: Int?
        public let orderedQty: String
        public let shippedQty: String
        public let openQty: String
        public let unit: String
        public let netUnitPrice: String?
        public let currency: String?
        public let requestedDeliveryDate: String?
        public let wbsId: String?
        public let source: String

        public var id: String { "\(soId):\(lineNo ?? 0):\(source)" }

        enum CodingKeys: String, CodingKey {
            case soId = "so_id"
            case company, plant
            case customerId = "customer_id"
            case status
            case lineNo = "line_no"
            case orderedQty = "ordered_qty"
            case shippedQty = "shipped_qty"
            case openQty = "open_qty"
            case unit
            case netUnitPrice = "net_unit_price"
            case currency
            case requestedDeliveryDate = "requested_delivery_date"
            case wbsId = "wbs_id"
            case source
        }
    }

    public struct DocumentsSummary: Decodable, Hashable, Sendable {
        public let openPoCount: Int
        public let totalPoCount: Int
        public let openPoQty: String
        public let openWoCount: Int
        public let totalWoCount: Int
        public let openWoQty: String
        public let openSoCount: Int
        public let totalSoCount: Int
        public let openSoQty: String

        enum CodingKeys: String, CodingKey {
            case openPoCount = "open_po_count"
            case totalPoCount = "total_po_count"
            case openPoQty = "open_po_qty"
            case openWoCount = "open_wo_count"
            case totalWoCount = "total_wo_count"
            case openWoQty = "open_wo_qty"
            case openSoCount = "open_so_count"
            case totalSoCount = "total_so_count"
            case openSoQty = "open_so_qty"
        }
    }

    public struct Md04Section: Decodable, Hashable, Sendable {
        public let hasMrpData: Bool
        public let planningDate: String?
        public let plant: String?
        public let llc: Int?
        public let safetyStock: String
        public let startingStock: String
        public let projectedEndingAvailable: String
        public let minAvailableQty: String
        public let totalDemandQty: String
        public let totalSupplyQty: String
        public let plannedOrdersCount: Int
        public let exceptionsCount: Int
        public let plannedOrders: [ErpMrpReport.PlannedOrder]
        public let exceptions: [ErpMrpReport.MrpException]
        public let rows: [PartMd04Row]
        public let lists: [ErpMrpReport.Md04List]
        public let orderCtps: [ErpMrpReport.OrderCtp]

        enum CodingKeys: String, CodingKey {
            case hasMrpData = "has_mrp_data"
            case planningDate = "planning_date"
            case plant, llc
            case safetyStock = "safety_stock"
            case startingStock = "starting_stock"
            case projectedEndingAvailable = "projected_ending_available"
            case minAvailableQty = "min_available_qty"
            case totalDemandQty = "total_demand_qty"
            case totalSupplyQty = "total_supply_qty"
            case plannedOrdersCount = "planned_orders_count"
            case exceptionsCount = "exceptions_count"
            case plannedOrders = "planned_orders"
            case exceptions, rows, lists
            case orderCtps = "order_ctps"
        }
    }

    public struct PartMd04Row: Decodable, Hashable, Sendable, Identifiable {
        public let plant: String
        public let date: String
        public let kind: String
        public let referenceId: String
        public let changeQty: String
        public let availableQty: String
        public let exceptionKinds: [String]

        public var id: String { "\(plant)|\(date)|\(kind)|\(referenceId)|\(changeQty)|\(availableQty)" }

        enum CodingKeys: String, CodingKey {
            case plant, date, kind
            case referenceId = "reference_id"
            case changeQty = "change_qty"
            case availableQty = "available_qty"
            case exceptionKinds = "exception_kinds"
        }

        public var kindDisplayName: String {
            switch kind {
            case "stock": "Opening Stock"
            case "po_receipt": "PO Receipt"
            case "wo_receipt": "WO Receipt"
            case "sto_receipt": "STO Receipt"
            case "sales_order": "Sales Order"
            case "eto_wbs": "ETO WBS"
            case "forecast": "Forecast"
            case "dependent_demand": "Dep. Demand"
            case "planned_make": "Planned Make"
            case "planned_buy": "Planned Buy"
            case "planned_transfer": "Planned STO"
            default: kind
            }
        }
    }
}
