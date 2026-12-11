import Engine

/// Which row of a place is the tab's current view.
func selectedName(for current: ViewSpec, in place: Place, partIDs: Set<String> = []) -> String? {
    guard place.views.contains(current.view) else { return nil }
    if place == .parts, current.view == "fit", let name = current.name, !partIDs.contains(name) { return nil }
    return current.name
}

/// The view a click on a part shows: the same mode as now when the part has it, otherwise its
/// first view. Options such as the camera are not carried over.
func view(for item: Item, from current: ViewSpec) -> ViewSpec {
    if current.view == "print", item.views.contains("print") || item.marks?.print == true {
        return ViewSpec(view: "print", name: item.name)
    }
    return item.defaultView
}
