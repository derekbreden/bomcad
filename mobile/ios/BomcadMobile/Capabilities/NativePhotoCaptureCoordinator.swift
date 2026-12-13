import PhotosUI
import UIKit
import BomcadMobileCore

/// Native UIImagePickerController / PHPickerViewController coordinator serving
/// `window.bomcadNative.captureReceiptPhoto(options)`.
/// Guarantees upright EXIF normalization, downscaling, and binary-safe RFC 4648 JPEG base64 output.
@MainActor
final class NativePhotoCaptureCoordinator: NSObject {
    enum CaptureOutcome: Sendable {
        case captured(ReceiptPhotoResponse)
        case cancelled
        case failed(code: String, message: String)
    }

    private let quality: Double
    private let maxDimension: Int
    private var completion: ((CaptureOutcome) -> Void)?
    private weak var presenter: UIViewController?
    private var didFinish = false

    init(
        quality: Double,
        maxDimension: Int,
        completion: @escaping (CaptureOutcome) -> Void
    ) {
        self.quality = min(1.0, max(0.1, quality))
        self.maxDimension = min(4096, max(256, maxDimension))
        self.completion = completion
        super.init()
    }

    func present(from viewController: UIViewController, source: ReceiptPhotoSource) {
        self.presenter = viewController
        let cameraAvailable = UIImagePickerController.isSourceTypeAvailable(.camera)

        switch source {
        case .camera:
            if cameraAvailable {
                presentCamera(from: viewController)
            } else {
                finish(with: .failed(code: "CAMERA_UNAVAILABLE", message: "Camera hardware is not available on this device."))
            }
        case .library:
            presentPhotoLibrary(from: viewController)
        case .prompt:
            if !cameraAvailable {
                presentPhotoLibrary(from: viewController)
                return
            }
            let sheet = UIAlertController(
                title: "Capture Receipt Photo",
                message: "Take a photo or choose an image from your library.",
                preferredStyle: .actionSheet
            )
            sheet.addAction(UIAlertAction(title: "Take Photo", style: .default) { [weak self] _ in
                guard let self, let presenter = self.presenter else { return }
                self.presentCamera(from: presenter)
            })
            sheet.addAction(UIAlertAction(title: "Choose from Photo Library", style: .default) { [weak self] _ in
                guard let self, let presenter = self.presenter else { return }
                self.presentPhotoLibrary(from: presenter)
            })
            sheet.addAction(UIAlertAction(title: "Cancel", style: .cancel) { [weak self] _ in
                self?.finish(with: .cancelled)
            })
            if let popover = sheet.popoverPresentationController {
                popover.sourceView = viewController.view
                popover.sourceRect = CGRect(
                    x: viewController.view.bounds.midX,
                    y: viewController.view.bounds.midY,
                    width: 1,
                    height: 1
                )
                popover.permittedArrowDirections = []
            }
            viewController.present(sheet, animated: true)
        }
    }

    private func presentCamera(from viewController: UIViewController) {
        let picker = UIImagePickerController()
        picker.sourceType = .camera
        picker.cameraCaptureMode = .photo
        picker.allowsEditing = false
        picker.delegate = self
        viewController.present(picker, animated: true)
    }

    private func presentPhotoLibrary(from viewController: UIViewController) {
        var config = PHPickerConfiguration(photoLibrary: .shared())
        config.selectionLimit = 1
        config.filter = .images
        config.preferredAssetRepresentationMode = .compatible
        let picker = PHPickerViewController(configuration: config)
        picker.delegate = self
        viewController.present(picker, animated: true)
    }

    private func processImage(_ image: UIImage) {
        let quality = self.quality
        let maxDimension = self.maxDimension
        Task { [weak self] in
            guard let self else { return }
            do {
                let (jpegData, pixelWidth, pixelHeight) = try Self.encodeNormalizedJPEG(
                    image: image,
                    quality: quality,
                    maxDimension: maxDimension
                )
                let cleanBase64 = try NativeBridgeProtocol.encodeCleanBase64JPEG(jpegData)
                let ocrText = await ReceiptOCRService.extractText(fromImageData: jpegData)
                let response = ReceiptPhotoResponse(
                    filename: "receipt-\(Self.timestampSlug()).jpg",
                    mimeType: "image/jpeg",
                    base64: cleanBase64,
                    byteLength: jpegData.count,
                    width: pixelWidth,
                    height: pixelHeight,
                    ocrText: ocrText.isEmpty ? nil : ocrText
                )
                self.finish(with: .captured(response))
            } catch {
                self.finish(with: .failed(code: "ENCODE_FAILED", message: error.localizedDescription))
            }
        }
    }

    private func finish(with outcome: CaptureOutcome) {
        guard !didFinish else { return }
        didFinish = true
        let callback = completion
        completion = nil
        callback?(outcome)
    }

    /// Normalizes EXIF orientation, downscales to `maxDimension`, and compresses as clean JPEG bytes
    /// under `NativeBridgeProtocol.maxReceiptPhotoBytes`.
    static func encodeNormalizedJPEG(
        image: UIImage,
        quality: Double,
        maxDimension: Int
    ) throws -> (Data, Int, Int) {
        let pixelW = max(1, image.size.width * image.scale)
        let pixelH = max(1, image.size.height * image.scale)
        let longest = max(pixelW, pixelH)
        let scaleFactor = longest > CGFloat(maxDimension) ? (CGFloat(maxDimension) / longest) : 1.0
        let targetSize = CGSize(
            width: max(1, floor(pixelW * scaleFactor)),
            height: max(1, floor(pixelH * scaleFactor))
        )

        let format = UIGraphicsImageRendererFormat()
        format.scale = 1.0
        format.opaque = true
        let renderer = UIGraphicsImageRenderer(size: targetSize, format: format)
        let rendered = renderer.image { ctx in
            UIColor.white.setFill()
            ctx.fill(CGRect(origin: .zero, size: targetSize))
            image.draw(in: CGRect(origin: .zero, size: targetSize))
        }

        var currentQuality = min(1.0, max(0.1, quality))
        var jpeg = rendered.jpegData(compressionQuality: currentQuality)
        while let data = jpeg, data.count > NativeBridgeProtocol.maxReceiptPhotoBytes, currentQuality > 0.25 {
            currentQuality -= 0.15
            jpeg = rendered.jpegData(compressionQuality: currentQuality)
        }
        guard let finalData = jpeg else {
            throw NativeBridgeError.invalidJPEGData
        }
        return (finalData, Int(targetSize.width), Int(targetSize.height))
    }

    private static func timestampSlug() -> String {
        let formatter = DateFormatter()
        formatter.dateFormat = "yyyyMMdd-HHmmss"
        formatter.locale = Locale(identifier: "en_US_POSIX")
        return formatter.string(from: Date())
    }
}

extension NativePhotoCaptureCoordinator: UIImagePickerControllerDelegate, UINavigationControllerDelegate {
    func imagePickerController(
        _ picker: UIImagePickerController,
        didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]
    ) {
        let captured = info[.originalImage] as? UIImage
        picker.dismiss(animated: true) { [weak self] in
            guard let self else { return }
            if let captured {
                self.processImage(captured)
            } else {
                self.finish(with: .failed(code: "CAPTURE_FAILED", message: "No image returned from camera."))
            }
        }
    }

    func imagePickerControllerDidCancel(_ picker: UIImagePickerController) {
        picker.dismiss(animated: true) { [weak self] in
            self?.finish(with: .cancelled)
        }
    }
}

extension NativePhotoCaptureCoordinator: PHPickerViewControllerDelegate {
    func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
        picker.dismiss(animated: true) { [weak self] in
            guard let self else { return }
            guard let result = results.first else {
                self.finish(with: .cancelled)
                return
            }
            let provider = result.itemProvider
            guard provider.canLoadObject(ofClass: UIImage.self) else {
                self.finish(with: .failed(code: "UNSUPPORTED_IMAGE", message: "Selected item could not be loaded as an image."))
                return
            }
            provider.loadObject(ofClass: UIImage.self) { [weak self] object, error in
                let loadedImage = object as? UIImage
                let errorMessage = error?.localizedDescription
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    if let loadedImage {
                        self.processImage(loadedImage)
                    } else {
                        self.finish(with: .failed(code: "LOAD_FAILED", message: errorMessage ?? "Could not read selected photo."))
                    }
                }
            }
        }
    }
}
