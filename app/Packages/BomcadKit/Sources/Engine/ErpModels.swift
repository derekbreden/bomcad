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
