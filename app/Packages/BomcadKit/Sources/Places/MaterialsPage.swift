import Design
import Engine
import SwiftUI

private func money(_ value: Double) -> String { value.formatted(.currency(code: "USD")) }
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
        let usd: Double?
        let printable, assembly: Bool
        let view: ViewSpec?
        let usedIn: [String]
        var group: String {
            if assembly { return "Assemblies" }
            switch kind {
            case "made": return "Make"
            case "bought": return "Buy"
            case "tool": return "Tools"
            default: return "Other"
            }
        }
    }

    struct Resource: Decodable, Sendable, Identifiable {
        let id, name, unit: String
        let available, needed, shortage: Double?
        let incoming: Double
        let estimated: Bool
    }

    let id, name: String
    let costRoot: String?
    let quantity, missing, unpriced, unpricedLines: Int
    let partial: Bool
    let usd, minutes, hourlyRate: Double?
    let rows: [Row]
    let assemblies: [Assembly]
    let stock: [Resource]
    let view: ViewSpec

    var groups: [(String, [Row])] {
        let grouped = Dictionary(grouping: rows, by: \.group)
        return ["Make", "Buy", "Assemblies", "Tools", "Other"].compactMap { title in
            grouped[title].map { (title, $0) }
        }
    }
    var planned: [Resource] { stock.filter { $0.needed != nil } }
    var shortages: [Resource] { planned.filter { ($0.shortage ?? 0) > 0 } }
    var brief: String {
        var lines = ["\(quantity) × \(name) (\(id))"]
        if let usd { lines.append("Priced materials: \(money(usd)). \(unpriced) components have no direct price.") }
        if let minutes { lines.append("Labor: \(units(minutes, "min"))") }
        if !planned.isEmpty {
            lines.append("\(shortages.count) potential shortages across \(planned.count) planned supplies. Some balances are estimates.")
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
    public init() {}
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
            if workspace.state.value?.id != plan.id {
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
                            MaterialRow(tab: tab, row: row, priced: plan.usd != nil)
                            Divider()
                        }
                    } header: {
                        HStack {
                            Text("\(title) · \(rows.count)").fontWeight(.semibold)
                            Spacer()
                            Text("Needed").frame(width: 70, alignment: .trailing)
                            if plan.usd != nil { Text("Cost").frame(width: 84, alignment: .trailing).padding(.trailing, 18) }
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
            Text(plan.planned.isEmpty ? "This assembly has no stock allowances. Available quantities cover the whole project." : "Available excludes reservations and incoming orders. Needed uses this build’s stock allowances.")
                .foregroundStyle(.secondary).font(.callout).fixedSize(horizontal: false, vertical: true)
            HStack {
                Text("Supply").frame(maxWidth: .infinity, alignment: .leading)
                Text("Available").frame(width: 92, alignment: .trailing)
                Text("Needed").frame(width: 80, alignment: .trailing)
            }.font(.callout.weight(.medium)).foregroundStyle(.secondary)
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(matched) { row in
                        HStack {
                            VStack(alignment: .leading, spacing: 3) {
                                Text(row.name).lineLimit(3)
                                if row.incoming > 0 { Text("\(units(row.incoming, row.unit)) on order").foregroundStyle(.secondary).font(.callout) }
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
    let priced: Bool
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
                if priced {
                    Text(row.usd.map(money) ?? "—").foregroundStyle(row.usd == nil ? .secondary : .primary)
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
                    if let usd = plan.usd {
                        LabeledContent("Priced materials", value: money(usd))
                    } else {
                        Text("No prices recorded for this build.").foregroundStyle(.secondary)
                    }
                    if let minutes = plan.minutes {
                        LabeledContent("Work time", value: Duration.seconds(minutes * 60).formatted(.units(allowed: [.hours, .minutes], width: .abbreviated)))
                        if let rate = plan.hourlyRate {
                            let labor = minutes * rate / 60
                            LabeledContent("Labor", value: money(labor))
                            if let usd = plan.usd {
                                LabeledContent("Known costs", value: money(usd + labor)).fontWeight(.semibold)
                            }
                        }
                    }
                    if plan.usd != nil {
                        Text("Each row shows its direct cost. A dash means no direct price. Assembly costs exclude their listed components.")
                            .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                        if plan.unpricedLines > 0 {
                            Text("\(plan.unpricedLines) project ledger rows have no price.").font(.callout).foregroundStyle(.secondary)
                        }
                    }
                    if !plan.stock.isEmpty {
                        Divider()
                        Text("Project stock").font(.headline)
                        if !plan.planned.isEmpty {
                            LabeledContent("Supplies needed", value: plan.planned.count.formatted())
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
                .buttonStyle(.link).tint(Palette.marine)
                .padding(18).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}
