import AppKit
import Engine
import Part3D

/// View › Compare with Previous Version: the tab's model against the version its file had before
/// it last changed, enabled while the engine keeps one.
extension ProjectWindowController {
    @objc func compareWithPrevious(_ sender: Any?) {
        guard let tab else { return }
        var view = tab.viewAsItStands
        view.view = "3d"
        view.options = view.options.filter { !["plate", "layer", "time", "color", "pose", "map"].contains($0.key) }
        view.options["compare"] = .string("difference")
        view.options["was"] = nil
        tab.show(view)
    }
}
