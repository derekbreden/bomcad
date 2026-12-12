import CoreImage
import CoreImage.CIFilterBuiltins
import SwiftUI

/// Renders a crisp QR code on a white quiet-zone card that scans reliably in both Light and Dark Mode.
public struct QRCodeView: View {
    public let text: String
    public let size: CGFloat

    private nonisolated static let context = CIContext()

    public init(text: String, size: CGFloat = 200) {
        self.text = text
        self.size = size
    }

    /// Generates an unscaled monochrome QR `CGImage` using `CIQRCodeGenerator` at correction level M.
    public nonisolated static func makeImage(from text: String) -> CGImage? {
        guard !text.isEmpty else { return nil }
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        filter.correctionLevel = "M"
        guard let output = filter.outputImage else { return nil }
        return context.createCGImage(output, from: output.extent)
    }

    public var body: some View {
        Group {
            if let cgImage = Self.makeImage(from: text) {
                Image(decorative: cgImage, scale: 1.0)
                    .interpolation(.none)
                    .resizable()
                    .scaledToFit()
                    .frame(width: size, height: size)
            } else {
                Image(systemName: "qrcode")
                    .font(.system(size: size * 0.45))
                    .foregroundStyle(Color.black.opacity(0.3))
                    .frame(width: size, height: size)
            }
        }
        .padding(14)
        .background(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .fill(Color.white)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .strokeBorder(Color.black.opacity(0.08), lineWidth: 1)
        )
        .shadow(color: Color.black.opacity(0.08), radius: 8, y: 2)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Pairing QR code")
    }
}
