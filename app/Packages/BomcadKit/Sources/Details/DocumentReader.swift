import Design
import SwiftUI

/// Foundation parses the Markdown. Keep table cells together so a wide parts list can
/// scroll sideways without forcing the surrounding instructions off the page.
enum ReadingBlock: Sendable, Equatable {
    case paragraph(AttributedString)
    case heading(AttributedString, Int)
    case code(String)
    case table([[AttributedString]])

    var anchor: String? {
        guard case .heading(let heading, _) = self else { return nil }
        return String(heading.characters).lowercased()
            .filter { $0.isLetter || $0.isNumber || $0.isWhitespace || $0 == "-" || $0 == "_" }
            .split(whereSeparator: \.isWhitespace)
            .joined(separator: "-")
    }

    static func read(_ file: ProjectFile) throws -> [Self] {
        let text = try file.read()
        guard file.isMarkdown else { return [.code(text)] }
        let options = AttributedString.MarkdownParsingOptions(failurePolicy: .returnPartiallyParsedIfPossible)
        let document = try AttributedString(markdown: text, options: options, baseURL: file.url)
        var result = [Self]()
        var table = [[AttributedString]]()
        var tableID: Int?
        var rowID: Int?
        func flushTable() {
            if !table.isEmpty { result.append(.table(table)); table = [] }
        }
        for (intent, range) in document.runs[\.presentationIntent] {
            let components = intent?.components ?? []
            var line = AttributedString(document[range])
            line.presentationIntent = nil
            if case .tableCell(let column) = components.first?.kind, components.count >= 3 {
                if tableID != components[2].identity {
                    flushTable()
                    tableID = components[2].identity
                }
                if rowID != components[1].identity || table.isEmpty {
                    table.append([])
                    rowID = components[1].identity
                }
                let index = table.count - 1
                while table[index].count < column { table[index].append(AttributedString()) }
                table[index].append(line)
                continue
            }
            flushTable()
            switch components.first?.kind {
            case .header(let level):
                result.append(.heading(line, level))
            case .codeBlock:
                result.append(.code(String(line.characters)))
            default:
                if components.count >= 3, case .listItem(let number) = components[1].kind {
                    let prefix: String
                    if case .orderedList = components[2].kind { prefix = "\(number). " }
                    else { prefix = "•  " }
                    line = AttributedString(prefix) + line
                }
                result.append(.paragraph(line))
            }
        }
        flushTable()
        return result.isEmpty ? [.paragraph(AttributedString(text))] : result
    }
}

struct DocumentReader: View {
    let first: ProjectFile
    let title: String
    @Environment(\.dismiss) private var dismiss
    @State private var history = [ProjectFile]()
    @State private var blocks: [ReadingBlock]?
    @State private var failure: String?
    @State private var linkFailure: String?
    @State private var anchor: String?

    private var file: ProjectFile { history.last ?? first }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                if !history.isEmpty {
                    Button("Back", systemImage: "chevron.left") { history.removeLast() }
                        .labelStyle(.iconOnly)
                        .keyboardShortcut("[")
                }
                Text(history.isEmpty ? title : file.url.lastPathComponent)
                    .font(.headline)
                    .lineLimit(2)
                Spacer()
                Button("Show in Finder", systemImage: "magnifyingglass") { file.reveal() }
                Button("Done") { dismiss() }.keyboardShortcut(.defaultAction)
            }
            .padding()
            Divider()
            if let failure {
                ContentUnavailableView("Can’t read this document", systemImage: "doc", description: Text(failure))
            } else if let blocks {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 12) {
                            ForEach(blocks.indices, id: \.self) { index in
                                content(blocks[index]).id(index)
                            }
                        }
                        .font(.system(size: 14))
                        .lineSpacing(3)
                        .textSelection(.enabled)
                        .padding(28)
                        .frame(maxWidth: 820, alignment: .leading)
                    }
                    .environment(\.openURL, OpenURLAction { handle($0) })
                    .onChange(of: anchor, initial: true) { _, destination in
                        guard let destination else { return }
                        if let index = blocks.firstIndex(where: { $0.anchor == destination }) {
                            proxy.scrollTo(index, anchor: .top)
                        }
                        anchor = nil
                    }
                }
                .id(file)
            } else {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .frame(minWidth: 440, idealWidth: 720, maxWidth: .infinity, minHeight: 300, idealHeight: 560, maxHeight: .infinity)
        .task(id: file) {
            blocks = nil
            failure = nil
            let target = file
            do {
                let result = try await Task.detached(priority: .userInitiated) { try ReadingBlock.read(target) }.value
                guard !Task.isCancelled else { return }
                blocks = result
            } catch {
                if !Task.isCancelled { failure = error.localizedDescription }
            }
        }
        .alert("Can’t follow this link", isPresented: .init(get: { linkFailure != nil }, set: { if !$0 { linkFailure = nil } })) {
            Button("OK") {}
        } message: { Text(linkFailure ?? "") }
    }

    @ViewBuilder private func content(_ block: ReadingBlock) -> some View {
        switch block {
        case .heading(let text, let level):
            Text(text)
                .font(level == 1 ? .title.weight(.semibold) : level == 2 ? .title2.weight(.semibold) : .headline)
                .padding(.top, 6)
                .accessibilityAddTraits(.isHeader)
        case .paragraph(let text):
            Text(text)
        case .code(let code):
            ScrollView(.horizontal) {
                Text(code).font(.callout.monospaced()).fixedSize()
            }
        case .table(let rows):
            ScrollView(.horizontal) {
                Grid(alignment: .topLeading, horizontalSpacing: 0, verticalSpacing: 0) {
                    ForEach(rows.indices, id: \.self) { row in
                        GridRow(alignment: .top) {
                            ForEach(rows[row].indices, id: \.self) { column in
                                Text(rows[row][column])
                                    .font(.callout.weight(row == 0 ? .semibold : .regular))
                                    .frame(maxWidth: 265, alignment: .leading)
                                    .fixedSize(horizontal: false, vertical: true)
                                    .padding(7)
                            }
                        }
                        .background(row.isMultiple(of: 2) ? Color.secondary.opacity(0.08) : .clear)
                    }
                }
            }
        }
    }

    private func handle(_ url: URL) -> OpenURLAction.Result {
        if ["http", "https"].contains(url.scheme?.lowercased()) { return .systemAction }
        do {
            let target = try file.linked(url)
            if ProjectFile.text.contains(target.type) {
                if target != file {
                    blocks = nil
                    history.append(target)
                }
                anchor = url.fragment(percentEncoded: false)?.lowercased()
            } else {
                target.reveal()
            }
        } catch { linkFailure = error.localizedDescription }
        return .handled
    }
}
