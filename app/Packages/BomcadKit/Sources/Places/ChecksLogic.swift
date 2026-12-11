import Design
import Engine
import Foundation

/// Checks of one state, under a header.
struct CheckGroup: Identifiable, Hashable {
    let state: CheckState
    let checks: [ChecksList.Check]
    var id: CheckState { state }

    var title: String {
        switch state {
        case .fail: "Failing"
        case .unmeasured: "Could not be measured"
        case .measuring: "Being measured"
        case .pass: "Passing"
        }
    }
}

/// Checks grouped by state, failing first, then those that could not be measured, then those
/// being measured, then those that pass; within a group, as the engine listed them. Empty groups
/// are left out.
func grouped(_ checks: [ChecksList.Check]) -> [CheckGroup] {
    [CheckState.fail, .unmeasured, .measuring, .pass].compactMap { state in
        let these = checks.filter { $0.state == state }
        return these.isEmpty ? nil : CheckGroup(state: state, checks: these)
    }
}

/// The answer to "does everything still hold?" in one line, saying how many are still being
/// measured.
func summary(of checks: [ChecksList.Check]) -> String {
    let measuring = checks.filter { $0.state == .measuring }.count
    guard measuring > 0 else { return summary(ofMeasured: checks) }
    let still = measuring == 1 ? "1 check is being measured." : "\(measuring) checks are being measured."
    let measured = checks.filter { $0.state != .measuring }
    return measured.isEmpty ? still : summary(ofMeasured: measured) + " " + still
}

private func summary(ofMeasured checks: [ChecksList.Check]) -> String {
    let total = checks.count
    let failing = checks.filter { $0.state == .fail }.count
    let unmeasured = checks.filter { $0.state == .unmeasured }.count
    let passing = total - failing - unmeasured
    func count(_ n: Int) -> String { n == 1 ? "1 check" : "\(n) checks" }
    func fails(_ n: Int) -> String { n == 1 ? "1 check fails" : "\(n) checks fail" }

    if total == 0 { return "There are no checks." }
    if passing == total { return total == 1 ? "The one check passes." : "All \(total) checks pass." }
    if failing == total { return total == 1 ? "The one check fails." : "All \(total) checks fail." }
    if unmeasured == total {
        return total == 1 ? "The one check could not be measured." : "None of the \(total) checks could be measured."
    }
    var line: String
    if failing > 0 && unmeasured > 0 {
        line = "\(fails(failing)) and \(unmeasured) could not be measured"
    } else if failing > 0 {
        line = fails(failing)
    } else {
        line = "\(count(unmeasured)) could not be measured"
    }
    if passing > 0 { line += passing == 1 ? "; the other passes" : "; the other \(passing) pass" }
    return line + "."
}

/// What a check's evidence lists for a person: the problems found or the solids left over.
func evidenceLines(of check: ChecksList.Check) -> [String] {
    guard case .array(let values)? = check.evidence else { return [] }
    return values.compactMap(\.string)
}

/// The words on the button that opens a check's evidence in full.
func openTitle(for view: ViewSpec) -> String {
    switch view.view {
    case "fit": "Open the Fit"
    case "print": "Open the Print"
    default: "Open in 3D"
    }
}

/// The view a check's stage draws: its evidence view, or the check's own view when that draws.
func stageView(of check: ChecksList.Check) -> ViewSpec? {
    if let view = check.evidenceView { return view }
    if let view = check.view, ["3d", "print", "fit"].contains(view.view) { return view }
    return nil
}
