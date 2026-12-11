import Foundation

/// The person's settings, in the app's user defaults. Areas read them with `@AppStorage`.
public enum Preferences {
    /// `true` when two-finger scroll pans the stage; `false` (the default) when it zooms.
    public static let scrollPans = "scrollPans"
    /// The parts list's layout: `grid` or `list` (the default).
    public static let partsLayout = "partsLayout"
    /// `system` (the default), `light` or `dark`. A launch argument sets it for one run:
    /// `-appearance dark`.
    public static let appearance = "appearance"
    /// The most the engine's earlier versions of models may take, in bytes; 0 keeps none.
    public static let earlierVersionsLimit = "earlierVersionsLimit"
    /// What `earlierVersionsLimit` is until the person sets it: 1 GB.
    public static let earlierVersionsDefault = 1 << 30
}
