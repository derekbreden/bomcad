import Design
import Foundation
import SwiftUI

/// A block of a change's prose.
enum ProseBlock: Hashable {
    case paragraph(AttributedString)
    /// A list's items; `ordered` lists are numbered from `start`.
    case list(ordered: Bool, start: Int, items: [AttributedString])
    case heading(AttributedString)
}

/// Reads the small Markdown a change's `entry.md` is written in: paragraphs separated by blank
/// lines, `-`, `*` and `1.` lists, `#` headings, and inline emphasis, links and code. Lines
/// within a paragraph or an item join with a space.
func prose(_ text: String) -> [ProseBlock] {
    var blocks: [ProseBlock] = []
    var paragraph: [String] = []
    var items: [String] = []
    var ordered = false
    var start = 1

    func flushParagraph() {
        guard !paragraph.isEmpty else { return }
        blocks.append(.paragraph(inline(paragraph.joined(separator: " "))))
        paragraph = []
    }
    func flushList() {
        guard !items.isEmpty else { return }
        blocks.append(.list(ordered: ordered, start: start, items: items.map(inline)))
        items = []
    }

    for raw in text.components(separatedBy: .newlines) {
        let line = raw.trimmingCharacters(in: .whitespaces)
        if line.isEmpty {
            flushParagraph()
            flushList()
            continue
        }
        if let heading = headingText(line) {
            flushParagraph()
            flushList()
            blocks.append(.heading(inline(heading)))
        } else if let item = listItem(line) {
            flushParagraph()
            if !items.isEmpty && item.ordered != ordered { flushList() }
            if items.isEmpty {
                ordered = item.ordered
                start = item.number ?? 1
            }
            items.append(item.text)
        } else if !items.isEmpty && raw.first?.isWhitespace == true {
            items[items.count - 1] += " " + line
        } else {
            flushList()
            paragraph.append(line)
        }
    }
    flushParagraph()
    flushList()
    return blocks
}

private func headingText(_ line: String) -> String? {
    let hashes = line.prefix { $0 == "#" }.count
    guard (1...6).contains(hashes), line.dropFirst(hashes).first == " " else { return nil }
    return line.dropFirst(hashes + 1).trimmingCharacters(in: .whitespaces)
}

private func listItem(_ line: String) -> (ordered: Bool, number: Int?, text: String)? {
    for marker in ["- ", "* ", "+ "] where line.hasPrefix(marker) {
        return (false, nil, String(line.dropFirst(2)))
    }
    let digits = line.prefix(while: \.isNumber)
    guard !digits.isEmpty, digits.count <= 9 else { return nil }
    let rest = line.dropFirst(digits.count)
    guard rest.hasPrefix(". ") || rest.hasPrefix(") ") else { return nil }
    return (true, Int(digits), String(rest.dropFirst(2)))
}

/// Emphasis, links and code within one block; text that does not read as Markdown stays as written.
func inline(_ text: String) -> AttributedString {
    let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace, failurePolicy: .returnPartiallyParsedIfPossible)
    return (try? AttributedString(markdown: text, options: options)) ?? AttributedString(text)
}

/// A change's prose, drawn with system type.
struct ProseView: View {
    let blocks: [ProseBlock]

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { _, block in
                switch block {
                case .paragraph(let text):
                    Text(text)
                        .textSelection(.enabled)
                case .heading(let text):
                    Text(text).font(.headline)
                        .accessibilityAddTraits(.isHeader)
                case .list(let ordered, let start, let items):
                    VStack(alignment: .leading, spacing: Spacing.xs) {
                        ForEach(Array(items.enumerated()), id: \.offset) { index, item in
                            HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
                                Text(ordered ? "\(start + index)." : "•")
                                    .numberRole()
                                    .foregroundStyle(.secondary)
                                    .accessibilityHidden(true)
                                Text(item)
                                    .textSelection(.enabled)
                            }
                        }
                    }
                }
            }
        }
        .fixedSize(horizontal: false, vertical: true)
    }
}
