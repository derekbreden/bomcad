import Design
import SwiftUI

/// Dedicated show-once pairing sheet.
///
/// The pairing URL and QR code are displayed only while this sheet is open and waiting for a
/// device to claim the offer. As soon as `remote.paired` arrives — or the sheet is closed —
/// the secret is immediately dropped from memory and cannot be viewed again.
public struct PairingSheet: View {
    private let model: RemoteModel
    @Environment(\.dismiss) private var dismiss

    @State private var deviceLabel = ""
    @State private var lastSavedLabel = ""
    @State private var revoking = false

    public init(model: RemoteModel) {
        self.model = model
    }

    public var body: some View {
        Group {
            switch model.pairingSession {
            case .idle, .creating:
                creatingBody
            case .waiting(let offer):
                waitingBody(offer: offer)
                    .transition(.opacity)
            case .paired(let device):
                pairedBody(device: device)
                    .transition(.opacity.combined(with: .scale(scale: 0.96)))
            case .failed(let message):
                failedBody(message: message)
            }
        }
        .animation(.spring(duration: 0.32), value: statePhase)
        .frame(width: 430)
        .task {
            if model.pairingSession == .idle {
                await model.beginPairing()
            } else if case .waiting(let offer) = model.pairingSession {
                deviceLabel = offer.label
                lastSavedLabel = offer.label
            }
        }
        .onChange(of: model.pairingSession) { _, next in
            if case .waiting(let offer) = next {
                if deviceLabel.isEmpty || lastSavedLabel != offer.label {
                    deviceLabel = offer.label
                    lastSavedLabel = offer.label
                }
            }
        }
        .task(id: deviceLabel) {
            guard case .waiting(let offer) = model.pairingSession else { return }
            let trimmed = deviceLabel.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty, trimmed != lastSavedLabel else { return }
            try? await Task.sleep(for: .milliseconds(400))
            guard !Task.isCancelled else { return }
            await commitLabelRename(for: offer.id)
        }
        .onDisappear {
            model.endPairingSession()
        }
    }

    private var statePhase: Int {
        switch model.pairingSession {
        case .idle, .creating: 0
        case .waiting: 1
        case .paired: 2
        case .failed: 3
        }
    }

    // MARK: Creating

    private var creatingBody: some View {
        VStack(spacing: Spacing.l) {
            sheetHeader(subtitle: "Generating a one-time encrypted pairing key…")
            ProgressView()
                .controlSize(.regular)
                .padding(.vertical, Spacing.xl)
            Divider()
            HStack {
                Spacer()
                Button("Cancel") {
                    model.endPairingSession()
                    dismiss()
                }
                .keyboardShortcut(.cancelAction)
            }
        }
        .padding(Spacing.xl)
    }

    // MARK: State 1 — Waiting for scan

    private func waitingBody(offer: PairingOffer) -> some View {
        VStack(alignment: .leading, spacing: Spacing.l) {
            sheetHeader(subtitle: "Connect a device to \(model.hostName).")

            VStack(alignment: .leading, spacing: Spacing.xs) {
                Text("Device name")
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(.secondary)
                TextField("e.g. Workshop iPad", text: $deviceLabel)
                    .textFieldStyle(.roundedBorder)
                    .accessibilityLabel("Device name")
                    .onSubmit {
                        Task { await commitLabelRename(for: offer.id) }
                    }
            }

            TimelineView(.periodic(from: .now, by: 1)) { context in
                let remaining = max(0, Int(ceil(offer.expiresDate.timeIntervalSince(context.date))))
                if remaining > 0 {
                    activeOfferContent(offer: offer, remainingSeconds: remaining)
                } else {
                    expiredOfferContent()
                }
            }

            Divider()

            HStack {
                Button(role: .destructive) {
                    guard !revoking else { return }
                    revoking = true
                    Task {
                        await model.revokeDevice(id: offer.id)
                        dismiss()
                    }
                } label: {
                    Text("Revoke Link")
                        .foregroundStyle(Palette.fail)
                }
                .disabled(revoking)
                Spacer()
                Button("Done") {
                    Task {
                        await commitLabelRename(for: offer.id)
                        model.endPairingSession()
                        dismiss()
                    }
                }
                .keyboardShortcut(.defaultAction)
                .buttonStyle(.borderedProminent)
                .tint(Palette.enamel)
            }
        }
        .padding(Spacing.xl)
    }

    private func activeOfferContent(offer: PairingOffer, remainingSeconds: Int) -> some View {
        VStack(spacing: Spacing.m) {
            QRCodeView(text: offer.url, size: 200)
                .frame(maxWidth: .infinity)

            HStack(spacing: Spacing.s) {
                Text(offer.url)
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                CopyButton("Copy Link", text: offer.url)
                    .controlSize(.small)
            }
            .padding(.horizontal, Spacing.m)
            .padding(.vertical, Spacing.s)
            .background(Color.primary.opacity(0.04), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .strokeBorder(Color.primary.opacity(0.08), lineWidth: 1)
            )

            HStack(alignment: .top, spacing: Spacing.s) {
                Image(systemName: "key.fill")
                    .foregroundStyle(Palette.warning)
                    .font(.callout)
                    .padding(.top, 2)
                    .accessibilityHidden(true)
                Text("Shown once — scan this QR code or copy the link now. It stops working after one device connects and cannot be viewed again after you close this sheet.")
                    .font(.callout)
                    .foregroundStyle(.primary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .padding(Spacing.m)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Palette.warning.opacity(0.10), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .strokeBorder(Palette.warning.opacity(0.28), lineWidth: 1)
            )
            .accessibilityElement(children: .combine)

            HStack(spacing: Spacing.s) {
                ProgressView()
                    .controlSize(.small)
                Text("Waiting for device… Expires in \(Self.formatCountdown(remainingSeconds))")
                    .font(.callout)
                    .numberRole()
                    .foregroundStyle(.secondary)
                Spacer()
                Text("\(offer.prefix)…")
                    .idRole(beside: .callout)
            }
        }
    }

    private func expiredOfferContent() -> some View {
        VStack(spacing: Spacing.m) {
            Image(systemName: "clock.badge.exclamationmark")
                .font(.system(size: 36))
                .foregroundStyle(Palette.warning)
                .accessibilityHidden(true)
            Text("This pairing link expired")
                .font(.headline)
            Text("Generate a new one-time link to pair your phone or tablet.")
                .font(.callout)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
            Button("Generate New Link") {
                let currentName = deviceLabel
                Task { await model.beginPairing(label: currentName) }
            }
            .buttonStyle(.borderedProminent)
            .tint(Palette.enamel)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, Spacing.xl)
    }

    // MARK: State 2 — Paired confirmation

    private func pairedBody(device: RemoteDevice) -> some View {
        VStack(spacing: Spacing.l) {
            VStack(spacing: Spacing.m) {
                Image(systemName: "checkmark.circle.fill")
                    .font(.system(size: 56))
                    .foregroundStyle(Palette.pass)
                    .symbolRenderingMode(.hierarchical)
                    .accessibilityHidden(true)

                Text("Paired")
                    .font(.title2.weight(.semibold))

                Text(Self.pairedMessage(for: device))
                    .font(.body)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .fixedSize(horizontal: false, vertical: true)

                Text("Operations and Books are off. To share either, choose Access next to this device in Remote settings.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .fixedSize(horizontal: false, vertical: true)

                HStack(spacing: Spacing.xs) {
                    Image(systemName: "key.fill")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .accessibilityHidden(true)
                    Text("\(device.prefix)…")
                        .idRole(beside: .callout)
                }
                .padding(.horizontal, Spacing.m)
                .padding(.vertical, Spacing.xs)
                .background(.quaternary, in: Capsule())
                .accessibilityLabel("Key prefix \(device.prefix)")
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, Spacing.l)

            Divider()

            HStack {
                Spacer()
                Button("Done") {
                    model.endPairingSession()
                    dismiss()
                }
                .keyboardShortcut(.defaultAction)
                .buttonStyle(.borderedProminent)
                .tint(Palette.enamel)
            }
        }
        .padding(Spacing.xl)
    }

    // MARK: State 3 — Error

    private func failedBody(message: String) -> some View {
        VStack(alignment: .leading, spacing: Spacing.l) {
            sheetHeader(subtitle: nil)

            HStack(alignment: .top, spacing: Spacing.s) {
                Image(systemName: "exclamationmark.triangle.fill")
                    .foregroundStyle(Palette.warning)
                    .accessibilityHidden(true)
                Text(message)
                    .font(.callout)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .padding(Spacing.m)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Palette.warning.opacity(0.10), in: RoundedRectangle(cornerRadius: 10, style: .continuous))

            Divider()

            HStack {
                Button("Close") {
                    model.endPairingSession()
                    dismiss()
                }
                .keyboardShortcut(.cancelAction)
                Spacer()
                Button("Try Again") {
                    let currentName = deviceLabel
                    Task { await model.beginPairing(label: currentName) }
                }
                .buttonStyle(.borderedProminent)
                .tint(Palette.enamel)
            }
        }
        .padding(Spacing.xl)
    }

    // MARK: Helpers

    private func sheetHeader(subtitle: String?) -> some View {
        HStack(spacing: Spacing.m) {
            ZStack {
                RoundedRectangle(cornerRadius: 11, style: .continuous)
                    .fill(Palette.marine.opacity(0.14))
                    .frame(width: 40, height: 40)
                Image(systemName: "ipad.and.iphone")
                    .font(.system(size: 19, weight: .medium))
                    .foregroundStyle(Palette.marine)
                    .accessibilityHidden(true)
            }
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text("Pair a phone or tablet")
                    .font(.title3.weight(.semibold))
                if let subtitle {
                    Text(subtitle)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
            }
            Spacer(minLength: 0)
        }
    }

    private func commitLabelRename(for offerID: String) async {
        let trimmed = deviceLabel.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed != lastSavedLabel else { return }
        lastSavedLabel = trimmed
        await model.renameDevice(id: offerID, label: trimmed)
    }

    static func formatCountdown(_ seconds: Int) -> String {
        let clamped = max(0, seconds)
        let mins = clamped / 60
        let secs = clamped % 60
        return String(format: "%d:%02d", mins, secs)
    }

    static func pairedMessage(for device: RemoteDevice) -> String {
        if let env = device.environmentSummary {
            return "\(device.label) (\(env)) is now connected to your Mac."
        }
        return "\(device.label) is now connected to your Mac."
    }
}
