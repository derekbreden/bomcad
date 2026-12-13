import AVFoundation
import UIKit
import BomcadMobileCore

/// Native AVFoundation Code128 / QR / DataMatrix / warehouse barcode scanner presented
/// when `web/app/` invokes `window.bomcadNative.scanBarcode(options)`.
@MainActor
final class BarcodeScannerViewController: UIViewController {
    enum ScanOutcome: Sendable {
        case scanned(BarcodeScanResponse)
        case cancelled
        case failed(code: String, message: String)
    }

    private let promptText: String
    private let requestedFormats: [BomcadBarcodeFormat]
    private var completion: ((ScanOutcome) -> Void)?

    private let captureSession = AVCaptureSession()
    private let sessionQueue = DispatchQueue(label: "com.bomcad.ios.barcode-scanner")
    private var previewLayer: AVCaptureVideoPreviewLayer?
    private var metadataBridge: MetadataDelegateBridge?
    private var didFinish = false
    private var isTorchEnabled = false

    private let torchButton = UIButton(type: .system)
    private let statusLabel = UILabel()

    init(
        prompt: String?,
        formats: [BomcadBarcodeFormat],
        completion: @escaping (ScanOutcome) -> Void
    ) {
        self.promptText = prompt ?? "Align bin, lot, MTR, or CNC traveler barcode inside the frame"
        self.requestedFormats = formats.isEmpty ? BomcadBarcodeFormat.defaultWarehouseFormats : formats
        self.completion = completion
        super.init(nibName: nil, bundle: nil)
        modalPresentationStyle = .fullScreen
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
        setupOverlayUI()
        authorizeAndStartCamera()
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        previewLayer?.frame = view.bounds
        updatePreviewOrientation()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        stopCaptureSession()
    }

    // MARK: - Camera Setup

    private func authorizeAndStartCamera() {
        guard AVCaptureDevice.default(for: .video) != nil else {
            finish(with: .failed(code: "CAMERA_UNAVAILABLE", message: "No camera hardware is available on this device."))
            return
        }

        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized:
            configureAndStartCapture()
        case .notDetermined:
            AVCaptureDevice.requestAccess(for: .video) { [weak self] granted in
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    if granted {
                        self.configureAndStartCapture()
                    } else {
                        self.finish(with: .failed(code: "PERMISSION_DENIED", message: "Camera permission is required to scan barcodes."))
                    }
                }
            }
        case .denied, .restricted:
            finish(with: .failed(code: "PERMISSION_DENIED", message: "Camera access is disabled in iOS Settings."))
        @unknown default:
            finish(with: .failed(code: "CAMERA_UNAVAILABLE", message: "Camera authorization state is unsupported."))
        }
    }

    private func configureAndStartCapture() {
        guard let device = AVCaptureDevice.default(for: .video) else {
            finish(with: .failed(code: "CAMERA_UNAVAILABLE", message: "No rear camera device found."))
            return
        }

        do {
            let input = try AVCaptureDeviceInput(device: device)
            let output = AVCaptureMetadataOutput()

            captureSession.beginConfiguration()
            guard captureSession.canAddInput(input), captureSession.canAddOutput(output) else {
                captureSession.commitConfiguration()
                finish(with: .failed(code: "CAMERA_CONFIG_ERROR", message: "Could not configure camera barcode output."))
                return
            }
            captureSession.addInput(input)
            captureSession.addOutput(output)

            let bridge = MetadataDelegateBridge { [weak self] value, format in
                Task { @MainActor [weak self] in
                    self?.handleDecodedBarcode(value: value, format: format)
                }
            }
            self.metadataBridge = bridge
            output.setMetadataObjectsDelegate(bridge, queue: sessionQueue)

            let desiredTypes = Self.avMetadataObjectTypes(for: requestedFormats)
            let supported = Set(output.availableMetadataObjectTypes)
            let activeTypes = desiredTypes.filter { supported.contains($0) }
            output.metadataObjectTypes = activeTypes.isEmpty ? Array(supported) : activeTypes
            captureSession.commitConfiguration()

            let preview = AVCaptureVideoPreviewLayer(session: captureSession)
            preview.videoGravity = .resizeAspectFill
            preview.frame = view.bounds
            view.layer.insertSublayer(preview, at: 0)
            previewLayer = preview
            updatePreviewOrientation()

            torchButton.isHidden = !device.hasTorch

            let session = captureSession
            sessionQueue.async {
                session.startRunning()
            }
        } catch {
            finish(with: .failed(code: "CAMERA_START_ERROR", message: error.localizedDescription))
        }
    }

    private func stopCaptureSession() {
        setTorch(enabled: false)
        let session = captureSession
        sessionQueue.async {
            if session.isRunning {
                session.stopRunning()
            }
        }
    }

    private func updatePreviewOrientation() {
        guard let connection = previewLayer?.connection else { return }
        let angle: CGFloat
        switch view.window?.windowScene?.interfaceOrientation {
        case .landscapeLeft: angle = 180
        case .landscapeRight: angle = 0
        case .portraitUpsideDown: angle = 270
        default: angle = 90
        }
        if connection.isVideoRotationAngleSupported(angle) {
            connection.videoRotationAngle = angle
        }
    }

    // MARK: - Overlay UI

    private func setupOverlayUI() {
        let reticle = UIView()
        reticle.translatesAutoresizingMaskIntoConstraints = false
        reticle.backgroundColor = .clear
        reticle.layer.borderColor = UIColor(red: 0.0, green: 0.478, blue: 0.463, alpha: 0.95).cgColor
        reticle.layer.borderWidth = 2.5
        reticle.layer.cornerRadius = 16
        reticle.isUserInteractionEnabled = false
        view.addSubview(reticle)

        let topBar = UIStackView()
        topBar.axis = .horizontal
        topBar.distribution = .equalSpacing
        topBar.alignment = .center
        topBar.translatesAutoresizingMaskIntoConstraints = false

        var cancelConfig = UIButton.Configuration.filled()
        cancelConfig.title = "Cancel"
        cancelConfig.baseBackgroundColor = UIColor.black.withAlphaComponent(0.65)
        cancelConfig.baseForegroundColor = .white
        cancelConfig.cornerStyle = .capsule
        let cancelButton = UIButton(configuration: cancelConfig)
        cancelButton.addAction(UIAction { [weak self] _ in
            self?.finish(with: .cancelled)
        }, for: .touchUpInside)

        var torchConfig = UIButton.Configuration.filled()
        torchConfig.image = UIImage(systemName: "flashlight.off.fill")
        torchConfig.baseBackgroundColor = UIColor.black.withAlphaComponent(0.65)
        torchConfig.baseForegroundColor = .white
        torchConfig.cornerStyle = .capsule
        torchButton.configuration = torchConfig
        torchButton.isHidden = true
        torchButton.addAction(UIAction { [weak self] _ in
            self?.toggleTorch()
        }, for: .touchUpInside)

        topBar.addArrangedSubview(cancelButton)
        topBar.addArrangedSubview(torchButton)
        view.addSubview(topBar)

        let promptPill = UIView()
        promptPill.translatesAutoresizingMaskIntoConstraints = false
        promptPill.backgroundColor = UIColor.black.withAlphaComponent(0.72)
        promptPill.layer.cornerRadius = 14

        statusLabel.translatesAutoresizingMaskIntoConstraints = false
        statusLabel.text = promptText
        statusLabel.textColor = .white
        statusLabel.font = .preferredFont(forTextStyle: .subheadline)
        statusLabel.textAlignment = .center
        statusLabel.numberOfLines = 3
        promptPill.addSubview(statusLabel)
        view.addSubview(promptPill)

        NSLayoutConstraint.activate([
            topBar.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor, constant: 12),
            topBar.leadingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.leadingAnchor, constant: 16),
            topBar.trailingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.trailingAnchor, constant: -16),

            reticle.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            reticle.centerYAnchor.constraint(equalTo: view.centerYAnchor, constant: -16),
            reticle.widthAnchor.constraint(equalTo: view.widthAnchor, multiplier: 0.78),
            reticle.heightAnchor.constraint(equalTo: reticle.widthAnchor, multiplier: 0.62),

            promptPill.topAnchor.constraint(equalTo: reticle.bottomAnchor, constant: 24),
            promptPill.leadingAnchor.constraint(greaterThanOrEqualTo: view.safeAreaLayoutGuide.leadingAnchor, constant: 20),
            promptPill.trailingAnchor.constraint(lessThanOrEqualTo: view.safeAreaLayoutGuide.trailingAnchor, constant: -20),
            promptPill.centerXAnchor.constraint(equalTo: view.centerXAnchor),

            statusLabel.topAnchor.constraint(equalTo: promptPill.topAnchor, constant: 10),
            statusLabel.bottomAnchor.constraint(equalTo: promptPill.bottomAnchor, constant: -10),
            statusLabel.leadingAnchor.constraint(equalTo: promptPill.leadingAnchor, constant: 14),
            statusLabel.trailingAnchor.constraint(equalTo: promptPill.trailingAnchor, constant: -14),
        ])
    }

    private func toggleTorch() {
        setTorch(enabled: !isTorchEnabled)
    }

    private func setTorch(enabled: Bool) {
        guard let device = AVCaptureDevice.default(for: .video), device.hasTorch else { return }
        do {
            try device.lockForConfiguration()
            device.torchMode = enabled ? .on : .off
            device.unlockForConfiguration()
            isTorchEnabled = enabled
            var cfg = torchButton.configuration
            cfg?.image = UIImage(systemName: enabled ? "flashlight.on.fill" : "flashlight.off.fill")
            torchButton.configuration = cfg
        } catch {}
    }

    // MARK: - Result Delivery

    private func handleDecodedBarcode(value: String, format: String) {
        guard !didFinish else { return }
        UINotificationFeedbackGenerator().notificationOccurred(.success)
        let response = BarcodeScanResponse(value: value, format: format)
        finish(with: .scanned(response))
    }

    private func finish(with outcome: ScanOutcome) {
        guard !didFinish else { return }
        didFinish = true
        stopCaptureSession()
        let callback = completion
        completion = nil
        if presentingViewController != nil {
            dismiss(animated: true) {
                callback?(outcome)
            }
        } else {
            callback?(outcome)
        }
    }

    // MARK: - Format Mapping

    static func avMetadataObjectTypes(for formats: [BomcadBarcodeFormat]) -> [AVMetadataObject.ObjectType] {
        formats.map { format in
            switch format {
            case .code128: return .code128
            case .qr: return .qr
            case .datamatrix: return .dataMatrix
            case .code39: return .code39
            case .ean13: return .ean13
            case .ean8: return .ean8
            case .upce: return .upce
            case .pdf417: return .pdf417
            }
        }
    }

    static func normalizedFormatName(for type: AVMetadataObject.ObjectType) -> String {
        switch type {
        case .code128: return BomcadBarcodeFormat.code128.rawValue
        case .qr: return BomcadBarcodeFormat.qr.rawValue
        case .dataMatrix: return BomcadBarcodeFormat.datamatrix.rawValue
        case .code39: return BomcadBarcodeFormat.code39.rawValue
        case .ean13: return BomcadBarcodeFormat.ean13.rawValue
        case .ean8: return BomcadBarcodeFormat.ean8.rawValue
        case .upce: return BomcadBarcodeFormat.upce.rawValue
        case .pdf417: return BomcadBarcodeFormat.pdf417.rawValue
        default: return type.rawValue
        }
    }
}

private final class MetadataDelegateBridge: NSObject, AVCaptureMetadataOutputObjectsDelegate, @unchecked Sendable {
    private let onCode: @Sendable (String, String) -> Void
    private var delivered = false

    init(onCode: @escaping @Sendable (String, String) -> Void) {
        self.onCode = onCode
    }

    func metadataOutput(
        _ output: AVCaptureMetadataOutput,
        didOutput metadataObjects: [AVMetadataObject],
        from connection: AVCaptureConnection
    ) {
        guard !delivered else { return }
        for obj in metadataObjects {
            guard let readable = obj as? AVMetadataMachineReadableCodeObject,
                  let value = readable.stringValue,
                  !value.isEmpty
            else {
                continue
            }
            delivered = true
            let format = Self.normalizedFormat(readable.type)
            onCode(value, format)
            return
        }
    }

    private static func normalizedFormat(_ type: AVMetadataObject.ObjectType) -> String {
        switch type {
        case .code128: return "code128"
        case .qr: return "qr"
        case .dataMatrix: return "datamatrix"
        case .code39: return "code39"
        case .ean13: return "ean13"
        case .ean8: return "ean8"
        case .upce: return "upce"
        case .pdf417: return "pdf417"
        default: return type.rawValue
        }
    }
}
