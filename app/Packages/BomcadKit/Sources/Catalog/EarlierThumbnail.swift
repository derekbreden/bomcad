import Design
import Engine
import SwiftUI

/// The thumbnail of the version a model had before its file last changed, as the engine kept it.
struct EarlierThumbnail: View {
    let model: CatalogModel
    let name: String
    @State private var path: String?

    var body: some View {
        ThumbnailTile(path: path, label: "Before", cornerRadius: Radius.smallThumbnail)
            .task(id: name) {
                let reply = try? await model.requests.call(
                    "thumb",
                    ["project": .string(model.tab.project.project), "name": .string(name), "px": .number(Double(CatalogModel.thumbPixels / 2)), "was": .string("previous")],
                    as: ThumbReply.self)
                path = reply?.path
            }
    }
}
