import Engine
import SwiftUI

/// One tab's inspector reads the measurement from its live stage, including after a model reload.
@Observable @MainActor
public final class FitWorkspace {
    public var inspectorVisible = false
    var active: FitMeasurement?

    public init() {}

    func report(tabID: UUID, view: ViewSpec) -> FitReport? {
        guard let active, active.matches(tabID: tabID, view: view),
            let report = active.report, report.hasMeasurements
        else { return nil }
        return report
    }

    public func hasReport(for tab: TabModel) -> Bool {
        report(tabID: tab.id, view: tab.current) != nil
    }
}

/// A new overlay owns its own measurement. A late reply for the preceding pair stays with it.
@Observable @MainActor
final class FitMeasurement {
    private let tabID: UUID
    private let pair: FitPair
    var report: FitReport?

    init(tabID: UUID, view: ViewSpec) {
        self.tabID = tabID
        pair = FitPair(view)
    }

    func matches(tabID: UUID, view: ViewSpec) -> Bool {
        self.tabID == tabID && view.view == "fit" && pair == FitPair(view)
    }
}

/// The report inside the inspector's scrolling details.
public struct FitReportView: View {
    let tab: TabModel
    @Environment(FitWorkspace.self) private var workspace: FitWorkspace?

    public init(tab: TabModel) { self.tab = tab }

    public var body: some View {
        if let report = workspace?.report(tabID: tab.id, view: tab.current) {
            FitMeasurements(report: report)
        }
    }
}
