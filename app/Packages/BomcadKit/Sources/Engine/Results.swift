import Foundation

/// `link.parse`: the view a link names.
public struct ParsedLink: Decodable, Hashable, Sendable {
    public let view: ViewSpec

    public init(view: ViewSpec) {
        self.view = view
    }
}

/// `link.format`: a view written as a link.
public struct FormattedLink: Decodable, Hashable, Sendable {
    public let link: String
}

/// `view.resolve`: what a tab shows, named for people, and what its stage draws.
public struct ResolvedView: Decodable, Hashable, Sendable {
    public let title: String
    public let subtitle: String?
    public let stage: JSONValue?
    /// The view with the project and every default filled in.
    public let view: ViewSpec?

    /// The model file the stage draws, when there is one.
    public var sceneFile: String? {
        guard case .object(let stage) = stage, case .object(let scene)? = stage["scene"] else { return nil }
        return scene["file"]?.string
    }
}

/// `project.sample`: where the sample project was unpacked.
public struct SampleProject: Decodable, Hashable, Sendable {
    public let root: String
}

/// `project.refresh`: what the engine found changed.
public struct RefreshResult: Decodable, Hashable, Sendable {
    public let changed: [Change]

    public struct Change: Decodable, Hashable, Sendable {
        /// `model`, `catalog`, `print`, `guide`, `change` or `rules`.
        public let kind: String
        public let names: [String]
    }
}

/// `thumb`: a picture of a part in the cache.
public struct Thumb: Decodable, Hashable, Sendable {
    public let path: String
}

/// An answer with nothing in it, such as `project.close`'s.
public struct EmptyResult: Decodable, Hashable, Sendable {}
