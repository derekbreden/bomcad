import Foundation

/// Exports a live `EngineeringMaterialsPlan` to RFC 4180 CSV for sharing or saving to iOS Files.
public enum MaterialsCSVExporter {
    public static func csvData(for plan: EngineeringMaterialsPlan, projectName: String) -> Data {
        var lines: [String] = []
        lines.append([
            "Project", "Assembly", "Build Quantity", "Part ID", "Name", "Group", "Kind",
            "Unit", "Gross Need", "Net Need", "Available", "On Order", "Shortage",
            "Unit Cost", "Line Cost", "Currency", "Supplier", "Lead Days",
        ].map(escape).joined(separator: ","))

        for row in plan.rows {
            lines.append([
                projectName,
                plan.part,
                String(plan.quantity),
                row.part,
                row.name,
                row.groupTitle,
                row.kind,
                row.unit ?? "",
                formatNumber(row.need),
                formatNumber(row.netNeed),
                formatOptional(row.available),
                formatOptional(row.onOrder),
                formatOptional(row.shortage),
                formatOptional(row.unitCost),
                formatOptional(row.cost),
                plan.currency ?? "",
                row.supplier ?? "",
                formatOptional(row.leadDays),
            ].map(escape).joined(separator: ","))
        }

        return Data((lines.joined(separator: "\r\n") + "\r\n").utf8)
    }

    public static func suggestedFilename(for plan: EngineeringMaterialsPlan) -> String {
        WebNavigationPolicy.sanitizeFilename(
            "\(plan.part)-materials-x\(plan.quantity).csv",
            mimeType: "text/csv",
            fallbackBase: "materials.csv"
        )
    }

    private static func escape(_ value: String) -> String {
        // Neutralize spreadsheet formula prefixes to keep exported CSVs safe in Excel/Numbers.
        var safe = value
        if let first = safe.first, first == "=" || first == "+" || first == "-" || first == "@" {
            safe = "'" + safe
        }
        if safe.contains(",") || safe.contains("\"") || safe.contains("\n") || safe.contains("\r") {
            return "\"" + safe.replacingOccurrences(of: "\"", with: "\"\"") + "\""
        }
        return safe
    }

    private static func formatNumber(_ value: Double) -> String {
        if value == floor(value) {
            return String(format: "%.0f", value)
        }
        return String(value)
    }

    private static func formatOptional(_ value: Double?) -> String {
        guard let value else { return "" }
        return formatNumber(value)
    }
}
