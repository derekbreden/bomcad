import Design
import Engine
import SwiftUI

struct ApplicationAccessSheet: View {
    let model: RemoteModel
    let device: RemoteDevice
    let projects: [ProjectInfo]

    @Environment(\.dismiss) private var dismiss
    @State private var projectID = ""
    @State private var draft = AccessDraft()
    @State private var loaded: (project: String, options: ApplicationOptions)?
    @State private var review: ApplicationAccess?
    @State private var busy = false
    @State private var error: String?
    @State private var retry = 0

    private var grants: [ApplicationAccess] {
        model.applications.filter { $0.deviceID == device.id }
    }

    private var available: [ProjectInfo] {
        projects.filter { info in !grants.contains { $0.project == info.project } }
    }

    private var selection: ProjectInfo? { available.first { $0.project == projectID } }
    private var options: ApplicationOptions? { loaded?.project == selection?.project ? loaded?.options : nil }

    private var proposal: ApplicationAccess? {
        guard let selection, let options, let connection = device.connectionID,
            let scope = draft.scope(in: options) else { return nil }
        return ApplicationAccess(deviceID: device.id, connectionID: connection, project: selection.project, scope: scope)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: Spacing.m) {
                Image(systemName: device.platformSymbol)
                    .font(.title)
                    .foregroundStyle(Palette.marine)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 3) {
                    Text(review == nil ? "Access for \(device.label)" : "Allow \(device.label) to use this project?")
                        .font(.headline)
                    Text([device.environmentSummary, "\(device.prefix)…"].compactMap { $0 }.joined(separator: " · "))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .padding(Spacing.l)

            Divider()
            Form {
                if !model.isConnected(device) {
                    Text("This connection ended. Choose Access again after the device reconnects.")
                } else if let review, let project = selection, proposal == review {
                    reviewSection(project, scope: review.scope)
                } else {
                    if !grants.isEmpty { activeSection }
                    if projects.isEmpty {
                        Text("Open a project on this Mac to share Operations or Books.")
                    } else if !available.isEmpty {
                        projectSection
                        if let options, selection != nil {
                            AccessChoices(options: options, draft: $draft)
                        }
                    }
                }
            }
            .formStyle(.grouped)
            .disabled(busy)
            Divider()
            footer
                .padding(Spacing.l)
        }
        .frame(width: 490, height: 535)
        .interactiveDismissDisabled(busy)
        .task(id: [selection?.project ?? "", String(retry)]) { await loadOptions() }
        .onChange(of: selection?.project) { reset() }
        .onChange(of: model.isConnected(device)) { _, connected in
            if !connected { reset() }
        }
    }

    private var projectSection: some View {
        Section(grants.isEmpty ? "Project" : "Share another project") {
            Picker("Open project", selection: $projectID) {
                Text("Choose a project").tag("")
                ForEach(available, id: \.project) { project in
                    let duplicate = available.contains { $0.name == project.name && $0.project != project.project }
                    Text(duplicate ? "\(project.name) · \(project.root)" : project.name).tag(project.project)
                }
            }
            if let selection {
                Text(selection.root)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                if options == nil && error == nil {
                    ProgressView("Reading project…").controlSize(.small)
                }
            }
        }
    }

    private var activeSection: some View {
        Section("Allowed on this connection") {
            ForEach(grants, id: \.project) { entry in
                let project = projects.first { $0.project == entry.project }
                VStack(alignment: .leading, spacing: Spacing.xs) {
                    HStack {
                        Text(project?.name ?? entry.project).font(.headline)
                        Spacer()
                        Button("End Access", role: .destructive) { change(entry, grant: false) }
                            .accessibilityLabel("End access to \(project?.name ?? entry.project)")
                    }
                    if let project { Text(project.root).font(.caption).foregroundStyle(.secondary) }
                    Text(entry.scope.description).font(.callout)
                }
                .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private func reviewSection(_ project: ProjectInfo, scope: ApplicationScope) -> some View {
        Section("Review access") {
            VStack(alignment: .leading, spacing: 4) {
                Text(project.name).font(.headline)
                Text(project.root).font(.caption).foregroundStyle(.secondary)
            }
            Text(scope.description)
            if let company = options?.companies.first(where: { scope.companies.contains($0.code) }),
                scope.operations != nil
            {
                let plant = options?.plants.first { scope.plants.contains($0.id) }
                Text([company.name, plant?.name].compactMap { $0 }.joined(separator: " · "))
            }
            if let file = options?.vaults.first(where: { $0.slug == scope.vault }) {
                Text(file.label)
            }
            if draft.changes.isEmpty {
                Label("View records only", systemImage: "eye")
            } else {
                Label(draft.changes, systemImage: "exclamationmark.triangle")
                    .foregroundStyle(Palette.warning)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private var footer: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            if let error {
                Text(error).font(.callout).foregroundStyle(Palette.fail).fixedSize(horizontal: false, vertical: true)
            }
            if model.isConnected(device) {
                Text("Access ends when the device disconnects, the project closes or Remote stops. The device stays paired.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                if busy { ProgressView().controlSize(.small) }
                Spacer()
                Button(review == nil ? "Done" : "Back") {
                    if review == nil { dismiss() } else { review = nil; error = nil }
                }
                .keyboardShortcut(.cancelAction)
                if model.isConnected(device) && !available.isEmpty {
                    if options == nil && error != nil && selection != nil {
                        Button("Try Again") { retry += 1 }
                    } else if let review {
                        Button("Allow Access") { change(review, grant: true) }
                            .buttonStyle(.borderedProminent)
                            .tint(Palette.enamel)
                            .disabled(proposal != review)
                    } else {
                        Button("Review Access…") { review = proposal }
                            .buttonStyle(.borderedProminent)
                            .tint(Palette.enamel)
                            .disabled(proposal == nil)
                    }
                }
            }
            .disabled(busy)
        }
    }

    private func reset() {
        draft = AccessDraft()
        review = nil
        loaded = nil
        error = nil
    }

    private func loadOptions() async {
        guard let selection, model.isConnected(device) else { return }
        error = nil
        do {
            let choices = try await model.applicationOptions(project: selection.project)
            guard !Task.isCancelled, selection.project == projectID, model.isConnected(device) else { return }
            loaded = (selection.project, choices)
        } catch {
            if !Task.isCancelled { self.error = RemoteModel.describe(error) }
        }
    }

    private func change(_ entry: ApplicationAccess, grant: Bool) {
        guard !busy, !grant || (entry == proposal && entry == review) else { return }
        busy = true
        error = nil
        Task {
            defer { busy = false }
            do {
                try await model.changeAccess(entry, for: device, grant: grant)
                if grant { projectID = ""; reset() }
            } catch {
                self.error = RemoteModel.describe(error)
            }
        }
    }
}

private struct AccessChoices: View {
    let options: ApplicationOptions
    @Binding var draft: AccessDraft

    private var files: [ApplicationOptions.Vault] {
        guard draft.operations != nil else { return options.vaults }
        switch draft.limit {
        case .plant: return []
        case .company(let code): return options.vaults.filter { $0.companyCode == code }
        default: return options.vaults
        }
    }

    var body: some View {
        Section("Operations") {
            Picker("Role", selection: $draft.operations) {
                Text("Off").tag(nil as ApplicationRole?)
                ForEach(ApplicationRole.allCases, id: \.self) { role in Text(role.name).tag(role) }
            }
            .accessibilityLabel("Operations role")
            .onChange(of: draft.operations) { draft.limit = nil }
            if draft.operations != nil { limitPicker }
        }
        Section("Books") {
            if options.vaults.isEmpty {
                Text("This project has no company files.").foregroundStyle(.secondary)
            } else if files.isEmpty {
                Text("Books requires a matching company and access to all its plants.")
                    .foregroundStyle(.secondary)
            } else {
                Picker("Role", selection: $draft.books) {
                    Text("Off").tag(nil as ApplicationRole?)
                    Text(ApplicationRole.auditor.name).tag(ApplicationRole.auditor)
                    Text(ApplicationRole.accountant.name).tag(ApplicationRole.accountant)
                }
                .accessibilityLabel("Books role")
                .onChange(of: draft.books) { draft.vault = nil }
                if draft.books != nil {
                    Picker("Company file", selection: $draft.vault) {
                        Text("Choose a file").tag(nil as String?)
                        ForEach(files, id: \.slug) { file in Text("\(file.label) · \(file.slug)").tag(file.slug) }
                    }
                    if let file = files.first(where: { $0.slug == draft.vault }) {
                        Text("\(file.label) · \(file.slug)").font(.caption).foregroundStyle(.secondary)
                    }
                }
            }
        }
    }

    private var limitPicker: some View {
        Picker("Scope", selection: $draft.limit) {
            Text("Choose what to share").tag(nil as AccessDraft.Limit?)
            ForEach(options.plants, id: \.id) { plant in
                Text("\(plant.name) · \(plant.id) · \(plant.company)").tag(AccessDraft.Limit.plant(plant.id))
            }
            if !options.plants.isEmpty { Divider() }
            ForEach(options.companies, id: \.code) { company in
                Text("\(company.name) · \(company.code) · All plants").tag(AccessDraft.Limit.company(company.code))
            }
            Divider()
            Text("All companies and plants").tag(AccessDraft.Limit.project)
        }
        .onChange(of: draft.limit) {
            if files.isEmpty { draft.books = nil }
            if !files.contains(where: { $0.slug == draft.vault }) { draft.vault = nil }
        }
    }
}
