import AppKit
import Design
import Engine
import SwiftUI

/// An amount in the plan's currency, or a plain number when the project states none.
func money(_ value: Double, _ currency: String?) -> String {
    guard let currency else { return value.formatted(.number.precision(.fractionLength(2))) }
    return value.formatted(.currency(code: currency))
}
private func units(_ value: Double, _ unit: String) -> String {
    let label = unit == "pieces" && value == 1 ? "piece" : unit
    return value.formatted(.number.precision(.fractionLength(0...4))) + (label == "ea" ? "" : " " + label)
}

struct BuildPlan: Decodable, Sendable {
    struct Assembly: Decodable, Sendable, Identifiable {
        let id, name: String
        let model: Bool
    }

    struct Row: Decodable, Sendable, Identifiable {
        let id, name, unit, kind: String
        let quantity: Double
        let cost, unitCost: Double?
        let printable, assembly: Bool
        let view: ViewSpec?
        let usedIn: [String]
        var group: String {
            switch kind {
            case "made": return "Make"
            case "bought": return "Buy"
            case "tool": return "Tools"
            case "assembly": return "Assemblies"
            default: return assembly ? "Assemblies" : "Other"
            }
        }
    }

    /// What to buy of one part: whole packs from its first priced seller.
    struct Order: Decodable, Sendable {
        let packs, pack, quantity: Double
        let cost, leadDays: Double?
        let from, number, url: String?
    }

    struct Resource: Decodable, Sendable, Identifiable {
        let id, name, unit: String
        let available, needed, shortage: Double?
        let incoming: Double
        let estimated: Bool
        let location, counted: String?
        let order: Order?
    }

    struct ToBuy: Decodable, Sendable {
        let cost: Double?
        let unpriced, lines, sellers: Int
    }

    struct Buildable: Decodable, Sendable {
        struct Limit: Decodable, Sendable, Identifiable {
            let id, name: String
        }
        let quantity: Int
        let limitedBy: [Limit]
        let unknown: Int
    }

    let id, name: String
    let costRoot, currency: String?
    let quantity, missing, unpriced, unpricedLines: Int
    let partial: Bool
    let cost, minutes, hourlyRate: Double?
    let rows: [Row]
    let assemblies: [Assembly]
    let stock: [Resource]
    let toBuy: ToBuy?
    let buildable: Buildable?
    let view: ViewSpec

    var groups: [(String, [Row])] {
        let grouped = Dictionary(grouping: rows, by: \.group)
        return ["Make", "Buy", "Assemblies", "Tools", "Other"].compactMap { title in
            grouped[title].map { (title, $0) }
        }
    }
    var planned: [Resource] { stock.filter { $0.needed != nil } }
    var shortages: [Resource] { planned.filter { ($0.shortage ?? 0) > 0 } }
    var orders: [Resource] { stock.filter { $0.order != nil } }
    func money(_ value: Double) -> String { Places.money(value, currency) }

    /// One line of an order: the part, the seller's number, the packs, what they hold, the cost
    /// and the seller's page.
    func orderLine(_ row: Resource) -> String {
        guard let order = row.order else { return "" }
        var parts = [row.name]
        if let number = order.number { parts.append(number) }
        parts.append(Self.packs(order, unit: row.unit))
        if order.pack != 1 { parts.append(units(order.quantity, row.unit)) }
        parts.append(order.cost.map(money) ?? "Price unknown")
        if let url = order.url { parts.append(url) }
        return parts.joined(separator: " · ")
    }

    static func packs(_ order: Order, unit: String) -> String {
        if order.pack == 1 { return units(order.packs, unit) }
        let count = order.packs.formatted(.number.precision(.fractionLength(0...4)))
        return "\(count) \(order.packs == 1 ? "pack" : "packs") of \(units(order.pack, unit))"
    }

    /// The secondary line under a stock row that should be bought.
    func buyLine(_ row: Resource) -> String? {
        guard let order = row.order else { return nil }
        var parts = ["Buy " + Self.packs(order, unit: row.unit)]
        if let cost = order.cost { parts.append(money(cost)) }
        if let from = order.from { parts.append(from) }
        if let days = order.leadDays { parts.append(days == 1 ? "1 day" : "\(days.formatted()) days") }
        return parts.joined(separator: " · ")
    }

    /// The order lines as plain text, grouped by seller.
    var orderList: String {
        let bySeller = Dictionary(grouping: orders) { $0.order?.from ?? "No seller recorded" }
        return bySeller.keys.sorted().map { seller in
            ([seller] + bySeller[seller, default: []].map { "  " + orderLine($0) }).joined(separator: "\n")
        }.joined(separator: "\n\n") + "\n"
    }

    var brief: String {
        var lines = ["\(quantity) × \(name) (\(id))"]
        if let cost { lines.append("Priced materials: \(money(cost)). \(unpriced) components have no direct price.") }
        if let minutes { lines.append("Labor: \(units(minutes, "min"))") }
        if !planned.isEmpty {
            let names = shortages.prefix(5).map(\.name).joined(separator: ", ")
            lines.append("\(shortages.count) shortages across \(planned.count) planned parts and supplies\(names.isEmpty ? "" : ": " + names).")
        }
        if let toBuy, toBuy.lines > 0 {
            let total = toBuy.cost.map(money) ?? "an unknown amount"
            lines.append("To buy: \(total) across \(toBuy.lines) order lines\(toBuy.unpriced > 0 ? ", \(toBuy.unpriced) without a price" : "").")
        }
        if let buildable {
            lines.append("Stock on hand covers \(buildable.quantity == 1 ? "1 build" : "\(buildable.quantity) builds").")
        }
        if partial || missing > 0 { lines.append("The parts list is incomplete.") }
        lines.append("Use Bomcad’s bom tool with plan set to true for this assembly and quantity.")
        return lines.joined(separator: "\n")
    }
}

@Observable @MainActor
public final class MaterialsWorkspace {
    var state: Loadable<BuildPlan> = .loading
    var inventory = false
    var shortagesOnly = false
    var query = ""
    var request = UUID()
    /// `stock` opens on the Stock tab.
    public init(stock: Bool = false) { inventory = stock }
}

struct MaterialsPage: View {
    let tab: TabModel
    @Environment(\.requests) private var injected
    @Environment(MaterialsWorkspace.self) private var shared: MaterialsWorkspace?
    @State private var local = MaterialsWorkspace()
    private var workspace: MaterialsWorkspace { shared ?? local }

    var body: some View {
        Group {
            switch workspace.state {
            case .loading:
                Waiting("Reading materials")
            case .failed(let error):
                FailureState("Couldn’t prepare this build", error: error) {
                    if tab.current.name != nil { tab.show(ViewSpec(view: "build")) }
                    else { Task { await load() } }
                }
            case .loaded(let plan):
                VStack(spacing: 0) {
                    controls(plan)
                    Divider()
                    if workspace.inventory, !plan.stock.isEmpty { inventory(plan) }
                    else { components(plan) }
                }
            }
        }
        .task(id: tab.current) { await load() }
        .onProjectChanged(tab) { await load() }
    }

    private func load() async {
        let view = tab.current
        let token = UUID()
        workspace.request = token
        let requests = PageRequests(injected: injected, tab: tab)
        var params = ["project": requests.project, "quantity": view.options["quantity"] ?? .number(1)]
        if let id = view.name { params["name"] = .string(id) }
        do {
            let plan: BuildPlan = try await requests.current.call("build.plan", params)
            guard !Task.isCancelled, workspace.request == token, tab.current == view else { return }
            if let shown = workspace.state.value, shown.id != plan.id {
                workspace.query = ""
                workspace.shortagesOnly = false
                workspace.inventory = false
            }
            workspace.state = .loaded(plan)
            tab.agentNote = plan.brief
        } catch {
            guard !Task.isCancelled, workspace.request == token, tab.current == view else { return }
            workspace.state = .failed(EngineError(error))
            tab.agentNote = nil
        }
    }

    private func controls(_ plan: BuildPlan) -> some View {
        @Bindable var workspace = workspace
        let quantity = Binding<Int>(
            get: { Int(tab.current.options["quantity"]?.number ?? Double(plan.quantity)) },
            set: { n in
                var view = plan.view
                view.options["quantity"] = .number(Double(n))
                tab.show(view)
            })
        return VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 12) {
                Menu {
                    ForEach(plan.assemblies) { part in
                        Button {
                            var target = plan.view
                            target.name = part.id
                            tab.show(target)
                        } label: {
                            if part.id == plan.id { Label(part.name, systemImage: "checkmark") }
                            else { Text(part.name) }
                        }
                    }
                } label: {
                    HStack(spacing: 6) {
                        Text(plan.name).font(.title2.weight(.semibold)).lineLimit(2)
                        Image(systemName: "chevron.down").foregroundStyle(.secondary)
                    }.contentShape(.rect)
                }
                .menuIndicator(.hidden).menuStyle(.button).buttonStyle(.plain)
                .help("Choose an assembly")
                Spacer(minLength: 4)
                Stepper(value: quantity, in: 1...1_000_000) {
                    Text("Build \(quantity.wrappedValue)").monospacedDigit()
                }.fixedSize()
            }
            HStack {
                if !plan.stock.isEmpty {
                    Picker("Show", selection: $workspace.inventory) {
                        Text("Parts").tag(false)
                        Text("Stock").tag(true)
                    }.pickerStyle(.segmented).labelsHidden().frame(maxWidth: 175)
                }
                Spacer(minLength: 0)
                SearchField(text: $workspace.query, prompt: workspace.inventory ? "Search stock" : "Find material")
                    .frame(maxWidth: 260)
            }
            if plan.partial || plan.missing > 0 {
                Label("Some parts couldn’t be read. These quantities are incomplete.", systemImage: "exclamationmark.triangle")
                    .font(.callout).foregroundStyle(.secondary)
            }
        }.padding(.horizontal, 20).padding(.vertical, 16)
    }

    private func components(_ plan: BuildPlan) -> some View {
        let groups = plan.groups.map { (title, rows) in
            (title, rows.filter { matches(workspace.query, [$0.id, $0.name, title]) })
        }.filter { !$0.1.isEmpty }
        return ScrollView {
            LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
                ForEach(groups, id: \.0) { title, rows in
                    Section {
                        ForEach(rows) { row in
                            MaterialRow(tab: tab, row: row, currency: plan.cost == nil ? nil : .some(plan.currency))
                            Divider()
                        }
                    } header: {
                        HStack {
                            Text("\(title) · \(rows.count)").fontWeight(.semibold)
                            Spacer()
                            Text("Needed").frame(width: 70, alignment: .trailing)
                            if plan.cost != nil { Text("Cost").frame(width: 84, alignment: .trailing).padding(.trailing, 18) }
                        }
                        .font(.callout).foregroundStyle(.secondary)
                        .padding(.vertical, 9).background(.background)
                    }
                }
            }.padding(.horizontal, 20)
        }
        .overlay { if groups.isEmpty { ContentUnavailableView.search(text: workspace.query) } }
        .id(plan.id)
    }

    private func inventory(_ plan: BuildPlan) -> some View {
        @Bindable var workspace = workspace
        let matched = (workspace.shortagesOnly ? plan.shortages : plan.stock).filter { matches(workspace.query, [$0.id, $0.name]) }
        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Project stock").font(.headline)
                Spacer()
                if !plan.planned.isEmpty {
                    Toggle("Shortages only", isOn: $workspace.shortagesOnly).toggleStyle(.checkbox)
                }
            }
            Text(plan.planned.isEmpty ? "This assembly has no stock allowances. Available quantities cover the whole project." : plan.buildable == nil ? "Available excludes reservations and incoming orders. Needed uses this build’s stock allowances." : "Available leaves out what is reserved or still on order. Needed is what this build takes once finished parts on the shelf are used.")
                .foregroundStyle(.secondary).font(.callout).fixedSize(horizontal: false, vertical: true)
            HStack {
                Text("Item").frame(maxWidth: .infinity, alignment: .leading)
                Text("Available").frame(width: 92, alignment: .trailing)
                Text("Needed").frame(width: 80, alignment: .trailing)
            }.font(.callout.weight(.medium)).foregroundStyle(.secondary)
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(matched) { row in
                        HStack {
                            VStack(alignment: .leading, spacing: 3) {
                                Text(row.name).lineLimit(3)
                                if let location = row.location { Text(location).foregroundStyle(.secondary).font(.callout) }
                                if row.incoming > 0 { Text("\(units(row.incoming, row.unit)) on order").foregroundStyle(.secondary).font(.callout) }
                                if let buy = plan.buyLine(row) { Text(buy).foregroundStyle(.secondary).font(.callout) }
                            }.frame(maxWidth: .infinity, alignment: .leading)
                            VStack(alignment: .trailing, spacing: 2) {
                                Text(row.available.map { units($0, row.unit) } ?? "Unknown")
                                if row.estimated, row.available != nil { Text("Estimate").font(.caption).foregroundStyle(.secondary) }
                            }.frame(width: 92, alignment: .trailing)
                            VStack(alignment: .trailing, spacing: 2) {
                                Text(row.needed.map { units($0, row.unit) } ?? "—")
                                if let short = row.shortage, short > 0 {
                                    Text("\(units(short, row.unit)) short").font(.caption.weight(.medium)).foregroundStyle(.red)
                                }
                            }.frame(width: 80, alignment: .trailing)
                        }.monospacedDigit().padding(.vertical, 9)
                        Divider()
                    }
                }
            }
            .overlay {
                if matched.isEmpty {
                    if workspace.query.isEmpty { Text("No recorded shortages").foregroundStyle(.secondary) }
                    else { ContentUnavailableView.search(text: workspace.query) }
                }
            }
        }.padding(.horizontal, 20).padding(.top, 12)
    }
}

private struct MaterialRow: View {
    let tab: TabModel
    let row: BuildPlan.Row
    /// The plan's currency when the build is priced; `nil` when it is not.
    let currency: String??
    @State private var hovering = false
    var body: some View {
        Button {
            if let target = row.view { open(target, in: tab) }
        } label: {
            HStack {
                VStack(alignment: .leading, spacing: 3) {
                    Text(row.name).multilineTextAlignment(.leading).lineLimit(2)
                    Text(row.id).font(.system(.caption, design: .monospaced)).foregroundStyle(.secondary)
                }.frame(maxWidth: .infinity, alignment: .leading)
                if row.printable { Image(systemName: "printer").foregroundStyle(.secondary) }
                Text(units(row.quantity, row.unit)).frame(width: 70, alignment: .trailing)
                if let currency {
                    Text(row.cost.map { money($0, currency) } ?? "—").foregroundStyle(row.cost == nil ? .secondary : .primary)
                        .frame(width: 84, alignment: .trailing)
                }
                Image(systemName: "chevron.right").font(.caption).foregroundStyle(.tertiary)
            }.monospacedDigit().padding(.vertical, 9)
                .background(hovering ? Palette.marine.opacity(0.07) : .clear)
                .contentShape(.rect)
        }
        .buttonStyle(.plain).disabled(row.view == nil).onHover { hovering = $0 }
        .help("Used in " + row.usedIn.joined(separator: ", "))
        .contextMenu {
            if let target = row.view { LinkMenu(tab: tab, view: target) }
            if row.printable { Button("Show Print") { tab.show(ViewSpec(view: "print", name: row.id)) } }
            if row.assembly { Button("Show Materials") { tab.show(ViewSpec(view: "build", name: row.id)) } }
        }
    }
}

public struct MaterialsInspector: View {
    let tab: TabModel
    let workspace: MaterialsWorkspace
    public init(tab: TabModel, workspace: MaterialsWorkspace) {
        self.tab = tab
        self.workspace = workspace
    }

    public var body: some View {
        ScrollView {
            if let plan = workspace.state.value {
                VStack(alignment: .leading, spacing: 13) {
                    Label("Build summary", systemImage: "list.bullet.rectangle").font(.headline)
                    Text("\(plan.quantity) × \(plan.name)").font(.title3.weight(.semibold))
                    if let item = plan.assemblies.first(where: { $0.id == plan.id }) {
                        Button(item.model ? "View in 3D" : "Open part", systemImage: item.model ? "cube" : "arrow.up.right") {
                            tab.show(ViewSpec(view: item.model ? "3d" : "parts", name: plan.id))
                        }
                    }
                    Divider()
                    Text("Bill of materials").font(.headline)
                    ForEach(plan.groups, id: \.0) { title, rows in
                        LabeledContent(title, value: rows.count.formatted())
                    }
                    Text("Counts show distinct items. Quantities include every level of the assembly.")
                        .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    Divider()
                    Text("Cost for this build").font(.headline)
                    if let cost = plan.cost {
                        LabeledContent("Priced materials", value: plan.money(cost))
                    } else {
                        Text("No prices recorded for this build.").foregroundStyle(.secondary)
                    }
                    if let minutes = plan.minutes {
                        LabeledContent("Work time", value: Duration.seconds(minutes * 60).formatted(.units(allowed: [.hours, .minutes], width: .abbreviated)))
                        if let rate = plan.hourlyRate {
                            let labor = minutes * rate / 60
                            LabeledContent("Labor", value: plan.money(labor))
                            if let cost = plan.cost {
                                LabeledContent("Known costs", value: plan.money(cost + labor)).fontWeight(.semibold)
                            }
                        }
                    }
                    if plan.cost != nil {
                        Text("Each row shows its direct cost. A dash means no direct price. Assembly costs exclude their listed components.")
                            .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                        if plan.unpricedLines > 0 {
                            Text("\(plan.unpricedLines) rows of the project’s cost tables have no price.").font(.callout).foregroundStyle(.secondary)
                        }
                    }
                    if !plan.stock.isEmpty {
                        Divider()
                        Text("Project stock").font(.headline)
                        if let buildable = plan.buildable {
                            LabeledContent("Stock covers", value: buildable.quantity == 1 ? "1 build" : "\(buildable.quantity.formatted()) builds")
                            if !buildable.limitedBy.isEmpty {
                                Text("Limited by " + buildable.limitedBy.map(\.name).formatted(.list(type: .and)))
                                    .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                            }
                        }
                        if let toBuy = plan.toBuy {
                            LabeledContent("To buy", value: toBuy.lines == 0 ? "Nothing" : toBuy.cost.map(plan.money) ?? "Unknown")
                            if toBuy.unpriced > 0 {
                                Text(toBuy.unpriced == 1 ? "1 item to buy has no price." : "\(toBuy.unpriced) items to buy have no price.")
                                    .font(.callout).foregroundStyle(.secondary)
                            }
                            if toBuy.lines > 0 {
                                Button("Copy order list") {
                                    NSPasteboard.general.clearContents()
                                    NSPasteboard.general.setString(plan.orderList, forType: .string)
                                }
                            }
                        }
                        if !plan.planned.isEmpty {
                            LabeledContent("Items needed", value: plan.planned.count.formatted())
                            LabeledContent("Unknown balances", value: plan.planned.filter { $0.available == nil }.count.formatted())
                            Button("Review \(plan.shortages.count) possible shortages") {
                                workspace.query = ""
                                workspace.shortagesOnly = true
                                workspace.inventory = true
                            }
                        } else if let root = plan.assemblies.first(where: { $0.id == plan.costRoot }), root.id != plan.id {
                            Button("Plan \(root.name)") {
                                var target = plan.view
                                target.name = root.id
                                tab.show(target)
                            }
                        }
                        Button("See all stock") {
                            workspace.query = ""
                            workspace.shortagesOnly = false
                            workspace.inventory = true
                        }
                    }
                    Divider()
                    Button("Copy build link", systemImage: "link") { tab.copyLink(plan.view) }
                }
                .monospacedDigit()
                .buttonStyle(MarineLink())
                .padding(18).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}
