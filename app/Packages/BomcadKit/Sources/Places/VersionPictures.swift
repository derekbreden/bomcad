import Design
import Engine
import SwiftUI

/// A model before its file last changed and as it is now, from the engine's thumbnails: the
/// earlier one from the version the engine kept.
struct VersionPictures: View {
    let requests: PageRequests
    let name: String
    @State private var before: String?
    @State private var after: String?

    var body: some View {
        HStack(spacing: Spacing.xxs) {
            ThumbnailTile(path: before, label: "Before", cornerRadius: Radius.smallThumbnail)
            ThumbnailTile(path: after, label: "After", cornerRadius: Radius.smallThumbnail)
        }
        .task(id: name) {
            async let earlier = thumb(was: "previous")
            async let now = thumb(was: nil)
            (before, after) = await (earlier, now)
        }
    }

    private func thumb(was: String?) async -> String? {
        var request: [String: JSONValue] = ["project": requests.project, "name": .string(name), "px": .number(256)]
        if let was { request["was"] = .string(was) }
        let reply = try? await requests.current.call("thumb", request, as: Thumb.self)
        return reply?.path
    }
}
