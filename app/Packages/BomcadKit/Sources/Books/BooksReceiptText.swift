import Foundation
import ImageIO
import PDFKit
import Vision

enum BooksReceiptText {
    /// Read only the selected evidence. The owner reviews the extracted fields before posting.
    static func read(_ data: Data, mime: String) async -> String {
        await Task.detached(priority: .userInitiated) {
            switch mime {
            case "application/pdf":
                guard let doc = PDFDocument(data: data), !doc.isLocked, doc.pageCount <= 12 else {
                    return ""
                }
                return (0..<doc.pageCount).compactMap { index -> String? in
                    autoreleasepool {
                        guard let page = doc.page(at: index) else { return nil }
                        let text = page.string?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
                        if !text.isEmpty { return text }
                        let box = page.bounds(for: .cropBox)
                        guard box.width > 0, box.height > 0 else { return nil }
                        let scale = 2200 / max(box.width, box.height)
                        let size = CGSize(width: box.width * scale, height: box.height * scale)
                        let scan = page.thumbnail(of: size, for: .cropBox)
                        guard let image = scan.cgImage(forProposedRect: nil, context: nil, hints: nil) else {
                            return nil
                        }
                        return recognize(image)
                    }
                }.joined(separator: "\n")
            case "image/jpeg", "image/png":
                let options: [CFString: Any] = [
                    kCGImageSourceCreateThumbnailFromImageAlways: true,
                    kCGImageSourceCreateThumbnailWithTransform: true,
                    kCGImageSourceThumbnailMaxPixelSize: 2400
                ]
                guard let source = CGImageSourceCreateWithData(data as CFData, nil),
                      let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
                else { return "" }
                return recognize(image)
            default:
                return String(data: data, encoding: .utf8) ?? ""
            }
        }.value
    }

    private static func recognize(_ image: CGImage) -> String {
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        request.usesLanguageCorrection = false
        do {
            try VNImageRequestHandler(cgImage: image).perform([request])
        } catch {
            return ""
        }
        // Vision can return a label and its price as separate observations on one row.
        let observations = (request.results ?? []).sorted { $0.boundingBox.midY > $1.boundingBox.midY }
        var rows: [[VNRecognizedTextObservation]] = []
        for item in observations {
            if let previous = rows.last?.first?.boundingBox,
               abs(previous.midY - item.boundingBox.midY) < min(previous.height, item.boundingBox.height) * 0.55 {
                rows[rows.count - 1].append(item)
            } else {
                rows.append([item])
            }
        }
        return rows.map { row in
            row.sorted { $0.boundingBox.minX < $1.boundingBox.minX }
                .compactMap { $0.topCandidates(1).first?.string }
                .joined(separator: " ")
        }.joined(separator: "\n")
    }
}
