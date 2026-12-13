import Foundation
import PDFKit
import UIKit
import Vision

/// On-device local OCR and text extraction for captured receipt photos, PDFs, and text files.
/// Never sends receipt content to any third-party or cloud OCR service.
enum ReceiptOCRService {
    static func extractText(fromImageData data: Data) async -> String {
        guard let image = UIImage(data: data), let cgImage = image.cgImage else {
            return ""
        }
        return await withCheckedContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                let request = VNRecognizeTextRequest()
                request.recognitionLevel = .accurate
                request.usesLanguageCorrection = true
                let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
                do {
                    try handler.perform([request])
                    let lines = (request.results ?? [])
                        .compactMap { $0.topCandidates(1).first?.string }
                    continuation.resume(returning: lines.joined(separator: "\n"))
                } catch {
                    continuation.resume(returning: "")
                }
            }
        }
    }

    static func extractText(fromPDFData data: Data) -> String {
        guard let document = PDFDocument(data: data) else { return "" }
        var pages: [String] = []
        for idx in 0..<min(document.pageCount, 12) {
            if let text = document.page(at: idx)?.string?.trimmingCharacters(in: .whitespacesAndNewlines),
               !text.isEmpty
            {
                pages.append(text)
            }
        }
        return pages.joined(separator: "\n\n")
    }
}
