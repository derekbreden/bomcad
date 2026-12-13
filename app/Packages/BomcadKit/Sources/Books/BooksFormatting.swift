import AppKit
import Design
import Engine
import Foundation
import SwiftUI

// MARK: - Density & Appearance (Synced with Enterprise ERP Preferences)

public enum BooksDensity: String, CaseIterable, Identifiable, Hashable, Sendable {
    case comfortable
    case dense

    public static let defaultsKey = "bomcad.erp.density"
    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .comfortable: "Comfortable"
        case .dense: "Dense"
        }
    }

    public var metrics: BooksMetrics { BooksMetrics(density: self) }
}

public enum BooksAppearance: String, CaseIterable, Identifiable, Hashable, Sendable {
    case light
    case dark
    case system

    public static let defaultsKey = "bomcad.erp.appearance"
    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .light: "Light"
        case .dark: "Dark"
        case .system: "System"
        }
    }

    public var colorScheme: ColorScheme? {
        switch self {
        case .light: .light
        case .dark: .dark
        case .system: nil
        }
    }
}

public struct BooksMetrics: Equatable, Sendable {
    public let density: BooksDensity

    public init(density: BooksDensity = .comfortable) {
        self.density = density
    }

    public var isDense: Bool { density == .dense }
    public var pagePadding: CGFloat { isDense ? 14 : 22 }
    public var sectionSpacing: CGFloat { isDense ? 12 : 20 }
    public var cardPadding: CGFloat { isDense ? 10 : 16 }
    public var cardRadius: CGFloat { isDense ? 8 : 12 }
    public var rowVerticalPadding: CGFloat { isDense ? 4 : 9 }
    public var kpiValueFont: Font { isDense ? .title3.weight(.semibold) : .title2.weight(.semibold) }
    public var bodyFont: Font { isDense ? .callout : .body }
    public var captionFont: Font { isDense ? .caption2 : .caption }
}

private struct BooksMetricsKey: EnvironmentKey {
    static let defaultValue = BooksMetrics(density: .comfortable)
}

extension EnvironmentValues {
    public var booksMetrics: BooksMetrics {
        get { self[BooksMetricsKey.self] }
        set { self[BooksMetricsKey.self] = newValue }
    }
}

// MARK: - Owner Sections

public enum BooksSection: String, CaseIterable, Identifiable, Hashable, Sendable {
    case review
    case moneyOut
    case moneyIn
    case builds
    case reconcile

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .review: "Review"
        case .moneyOut: "Money Out"
        case .moneyIn: "Money In"
        case .builds: "Stock & Builds"
        case .reconcile: "Reconcile & Close"
        }
    }

    public var symbol: String {
        switch self {
        case .review: "chart.bar.doc.horizontal"
        case .moneyOut: "arrow.up.right.circle"
        case .moneyIn: "arrow.down.left.circle"
        case .builds: "shippingbox"
        case .reconcile: "checkmark.shield"
        }
    }
}

// MARK: - Exact Decimal Money Formatting (Zero Float Coercion)

public enum BooksDecimal {
    /// Parses a decimal string strictly with Foundation.Decimal (POSIX locale).
    public static func parse(_ raw: String?) -> Decimal? {
        guard let raw else { return nil }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        return Decimal(string: trimmed, locale: Locale(identifier: "en_US_POSIX"))
    }

    /// True iff `raw` parses to an exact mathematical zero (handles "0", "0.00", "-0.00").
    public static func isZero(_ raw: String?) -> Bool {
        guard let d = parse(raw) else { return false }
        return d == 0
    }

    /// True iff `raw` parses strictly greater than zero.
    public static func isPositive(_ raw: String?) -> Bool {
        guard let d = parse(raw) else { return false }
        return d > 0
    }

    /// Formats integer cents to an exact 2-decimal string (e.g. 132500 -> "1325.00", -500 -> "-5.00").
    public static func centsToDecimalString(_ cents: Int64) -> String {
        let negative = cents < 0
        let absVal = cents == Int64.min ? UInt64(Int64.max) + 1 : UInt64(abs(cents))
        let whole = absVal / 100
        let frac = absVal % 100
        return "\(negative ? "-" : "")\(whole).\(frac < 10 ? "0" : "")\(frac)"
    }

    /// Formats an exact decimal string with thousand separators and currency symbol without IEEE-754 float coercion.
    public static func formatMoney(_ raw: String?, currency: String = "USD") -> String {
        guard let raw, !raw.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            return "—"
        }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard parse(trimmed) != nil else { return trimmed }

        let negative = trimmed.hasPrefix("-")
        let unsigned = negative ? String(trimmed.dropFirst()) : (trimmed.hasPrefix("+") ? String(trimmed.dropFirst()) : trimmed)
        let parts = unsigned.split(separator: ".", maxSplits: 1, omittingEmptySubsequences: false)
        let intPart = String(parts.first ?? "0")
        let fracPart: String
        if parts.count > 1 {
            let rawFrac = String(parts[1])
            fracPart = rawFrac.count == 1 ? rawFrac + "0" : (rawFrac.isEmpty ? "00" : rawFrac)
        } else {
            fracPart = "00"
        }

        let grouped = groupThousands(intPart)
        let prefix = currencySymbol(currency)
        let sign = negative && !(parse(trimmed) == 0) ? "−" : ""
        if prefix.isEmpty {
            return "\(sign)\(grouped).\(fracPart) \(currency)"
        }
        return "\(sign)\(prefix)\(grouped).\(fracPart)"
    }

    /// Formats a plain quantity string cleanly (strips trailing .0000 zeros while keeping meaningful decimals).
    public static func formatQty(_ raw: String?) -> String {
        guard let raw else { return "—" }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, parse(trimmed) != nil else { return trimmed.isEmpty ? "—" : trimmed }
        if !trimmed.contains(".") { return groupThousands(trimmed) }
        let parts = trimmed.split(separator: ".", maxSplits: 1, omittingEmptySubsequences: false)
        let intPart = groupThousands(String(parts[0]))
        let trimmedFrac = String(parts[1]).reversed().drop(while: { $0 == "0" }).reversed()
        return trimmedFrac.isEmpty ? intPart : "\(intPart).\(String(trimmedFrac))"
    }

    private static func groupThousands(_ digits: String) -> String {
        guard digits.count > 3 else { return digits }
        var out = ""
        let chars = Array(digits)
        for (idx, ch) in chars.enumerated() {
            if idx > 0 && (chars.count - idx) % 3 == 0 {
                out.append(",")
            }
            out.append(ch)
        }
        return out
    }

    private static func currencySymbol(_ code: String) -> String {
        switch code.uppercased() {
        case "USD": "$"
        case "EUR": "€"
        case "GBP": "£"
        case "MXN": "MX$"
        case "CAD": "CA$"
        default: ""
        }
    }
}

// MARK: - Danger-First Word-Bounded Status Tone (Audit C6-02 / C6-08)

public enum BooksStatusTone: Equatable, Sendable {
    case pass
    case warning
    case danger
    case neutral

    /// Evaluates danger and warning tokens BEFORE pass tokens using strict word/separator boundaries
    /// so `invalid`, `unbalanced`, `unreconciled`, and `decommissioned` never render green.
    public static func classify(_ raw: String?) -> BooksStatusTone {
        guard let raw else { return .neutral }
        let tokens = raw
            .lowercased()
            .components(separatedBy: CharacterSet.alphanumerics.inverted)
            .filter { !$0.isEmpty }
        guard !tokens.isEmpty else { return .neutral }
        let tokenSet = Set(tokens)

        let dangerTokens: Set<String> = [
            "invalid", "unbalanced", "unreconciled", "decommissioned", "failed", "fail",
            "error", "mismatch", "overdue", "blocked", "rejected", "corrupt", "tampered",
            "void", "voided", "broken", "revoked", "unverified", "incomplete", "unapproved",
            "shortage", "clash", "deficit", "discrepancy", "modified"
        ]
        if !tokenSet.isDisjoint(with: dangerTokens) { return .danger }

        let warningTokens: Set<String> = [
            "unmatched", "pending", "partial", "partially", "open", "draft", "review",
            "needs", "reopened", "unposted", "warning", "uncertain", "sandbox", "fixture",
            "unsupported", "difference", "outstanding", "missing"
        ]
        if !tokenSet.isDisjoint(with: warningTokens) { return .warning }

        let passTokens: Set<String> = [
            "valid", "balanced", "reconciled", "matched", "paid", "closed", "complete",
            "completed", "verified", "approved", "posted", "ok", "pass", "passed",
            "settled", "active", "ready", "clean", "clear", "cleared"
        ]
        if !tokenSet.isDisjoint(with: passTokens) { return .pass }

        return .neutral
    }

    public var foreground: Color {
        switch self {
        case .pass: Palette.pass
        case .warning: Palette.warning
        case .danger: Palette.fail
        case .neutral: Color.secondary
        }
    }

    public var fill: Color {
        switch self {
        case .pass: Palette.pass.opacity(0.14)
        case .warning: Palette.warning.opacity(0.16)
        case .danger: Palette.fail.opacity(0.15)
        case .neutral: Color.primary.opacity(0.07)
        }
    }

    public var symbol: String {
        switch self {
        case .pass: "checkmark.circle.fill"
        case .warning: "exclamationmark.circle.fill"
        case .danger: "xmark.octagon.fill"
        case .neutral: "circle.fill"
        }
    }
}

public struct BooksStatusPill: View {
    public let text: String
    public let tone: BooksStatusTone

    public init(_ text: String, tone: BooksStatusTone? = nil) {
        self.text = text
        self.tone = tone ?? BooksStatusTone.classify(text)
    }

    public var body: some View {
        HStack(spacing: 4) {
            Image(systemName: tone.symbol)
                .font(.caption2)
                .accessibilityHidden(true)
            Text(text)
                .font(.caption.weight(.medium))
                .lineLimit(1)
        }
        .foregroundStyle(tone.foreground)
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .background(tone.fill, in: Capsule())
        .fixedSize(horizontal: true, vertical: false)
    }
}

// MARK: - Shared Card & KPI Chrome

public struct BooksCard<Content: View>: View {
    @Environment(\.booksMetrics) private var metrics
    private let title: String?
    private let subtitle: String?
    private let trailing: AnyView?
    private let content: Content

    public init(
        _ title: String? = nil,
        subtitle: String? = nil,
        @ViewBuilder content: () -> Content
    ) {
        self.title = title
        self.subtitle = subtitle
        self.trailing = nil
        self.content = content()
    }

    public init<Trailing: View>(
        _ title: String,
        subtitle: String? = nil,
        @ViewBuilder trailing: () -> Trailing,
        @ViewBuilder content: () -> Content
    ) {
        self.title = title
        self.subtitle = subtitle
        self.trailing = AnyView(trailing())
        self.content = content()
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: metrics.isDense ? 8 : 12) {
            if title != nil || trailing != nil {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    VStack(alignment: .leading, spacing: 2) {
                        if let title {
                            Text(title)
                                .font(metrics.isDense ? .subheadline.weight(.semibold) : .headline)
                        }
                        if let subtitle {
                            Text(subtitle)
                                .font(metrics.captionFont)
                                .foregroundStyle(.secondary)
                        }
                    }
                    Spacer(minLength: 8)
                    if let trailing { trailing }
                }
            }
            content
        }
        .padding(metrics.cardPadding)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.background.secondary, in: RoundedRectangle(cornerRadius: metrics.cardRadius, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: metrics.cardRadius, style: .continuous)
                .strokeBorder(Color.primary.opacity(0.08), lineWidth: 1)
        )
    }
}

public struct BooksKpiTile: View {
    @Environment(\.booksMetrics) private var metrics
    public let label: String
    public let value: String
    public let detail: String?
    public let tone: BooksStatusTone

    public init(label: String, value: String, detail: String? = nil, tone: BooksStatusTone = .neutral) {
        self.label = label
        self.value = value
        self.detail = detail
        self.tone = tone
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: metrics.isDense ? 2 : 4) {
            Text(label)
                .font(metrics.captionFont.weight(.medium))
                .foregroundStyle(.secondary)
                .lineLimit(1)
            Text(value)
                .font(metrics.kpiValueFont)
                .numberRole()
                .foregroundStyle(tone == .neutral ? Color.primary : tone.foreground)
                .lineLimit(1)
                .minimumScaleFactor(0.8)
            if let detail, !detail.isEmpty {
                Text(detail)
                    .font(metrics.captionFont)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
        }
        .padding(metrics.cardPadding)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.background.secondary, in: RoundedRectangle(cornerRadius: metrics.cardRadius, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: metrics.cardRadius, style: .continuous)
                .strokeBorder(tone == .danger || tone == .warning ? tone.foreground.opacity(0.45) : Color.primary.opacity(0.08), lineWidth: 1)
        )
        .accessibilityElement(children: .combine)
    }
}
