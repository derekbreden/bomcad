import Foundation

/// The person's settings, in the app's user defaults. Areas read them with `@AppStorage`.
public enum Preferences {
    /// `true` when two-finger scroll pans the stage; `false` (the default) when it zooms.
    public static let scrollPans = "scrollPans"
    /// The parts list's layout: `grid` (the default) or `list`.
    public static let partsLayout = "partsLayout"
}
