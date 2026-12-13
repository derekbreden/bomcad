import Design
import Engine
import Foundation

/// The names people read for views: in the toolbar, on tabs, and in the Window menu.
enum ViewTitles {
    /// What a tab says before the engine has named its view: never a raw id.
    static func placeholder(for view: ViewSpec) -> String {
        switch view.view {
        case "3d", "print": view.name ?? Place.title(of: view.view)
        case "check": view.name == nil ? "Checks" : "Check"
        case "change": view.name == nil ? "Changes" : "Change"
        case "guide": view.name == nil ? "Guides" : "Guide"
        case "books": "Books"
        case "erp": "Enterprise ERP"
        default: Place.title(of: view.view)
        }
    }

    /// A readable title when the engine's own (`resolved`) is missing or is the view's raw
    /// name: a check's statement, a fit's name, a guide's or a change's title. Nil when the
    /// engine's title will do or nothing better is known.
    static func readable(_ view: ViewSpec, resolved: String?, project: String, engine: Engine) async -> String? {
        guard let name = view.name, resolved == nil || resolved == name else { return nil }
        switch view.view {
        case "3d", "print":
            return try? await engine.call("part.details", ["project": project, "name": name], as: PartDetails.self).item.title
        case "check":
            return await checks(project, engine)?.first { $0.id == name }?.title
        case "guide":
            let list = try? await engine.call("guides.list", ["project": project], as: GuidesList.self)
            return list?.guides.first { $0.name == name }?.title
        case "change":
            let list = try? await engine.call("changes.list", ["project": project], as: ChangesList.self)
            return list?.changes.first { $0.id == name }?.title
        case "fit":
            if let choices = try? await engine.call("fit.choices", ["project": project, "name": name, "neighbours": false], as: FitNames.self),
                let fit = choices.fits.first(where: { $0.id == name })
            {
                return fit.name
            }
            return await checks(project, engine)?.first { $0.view?.showsSameThing(as: view) == true }?.title
        default:
            return nil
        }
    }

    private static func checks(_ project: String, _ engine: Engine) async -> [ChecksList.Check]? {
        try? await engine.call("checks.list", ["project": project], as: ChecksList.self).checks
    }

    /// `text` with its middle replaced by an ellipsis when it is longer than `limit` characters.
    static func middleTruncated(_ text: String, limit: Int) -> String {
        guard text.count > limit, limit > 1 else { return text }
        let keep = limit - 1
        return String(text.prefix((keep + 1) / 2)) + "…" + String(text.suffix(keep / 2))
    }
}

/// `fit.choices`, as far as titles read it: the declared fits.
private nonisolated struct FitNames: Decodable, Sendable {
    let fits: [Fit]

    nonisolated struct Fit: Decodable, Sendable {
        let id: String
        let name: String
    }
}
