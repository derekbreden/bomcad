import Engine

/// Which row of a place is the tab's current view.
func selectedName(for current: ViewSpec, in place: Place) -> String? {
    guard place.views.contains(current.view) else { return nil }
    if place == .parts, current.view == "fit" { return nil }
    return current.name
}

/// The view a click on a part shows: the same mode as now when the part has it, otherwise its
/// first view. Options such as the camera are not carried over.
func view(for item: Item, from current: ViewSpec) -> ViewSpec {
    let mode: String
    if current.view == "print", item.views.contains("print") {
        mode = "print"
    } else if item.views.contains("3d") || item.views.isEmpty {
        mode = "3d"
    } else {
        mode = item.views[0]
    }
    return ViewSpec(view: mode, name: item.name)
}
