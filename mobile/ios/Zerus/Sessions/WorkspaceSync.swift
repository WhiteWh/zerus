import SwiftUI
import ZerusKit

/// Keep the summary in a stable slot. A normal five-second poll changes
/// neither the row height nor the status while the previous view is usable.
struct WorkspaceSync: View {
    @Environment(AppModel.self) private var app
    var target: Target?
    @State private var details = false

    private var summary: (String, String, Color) {
        if app.demo { return ("eye", "Preview", Theme.amber) }
        if target != nil {
            let model = app.conversation!
            if model.olderLoading { return ("clock.arrow.circlepath", "History", Theme.mint) }
            if !model.detailFailure.isEmpty {
                return ("wifi.exclamationmark", model.activity == nil ? "Retry" : "Saved", Theme.amber)
            }
            if model.activityVerified && !model.detailProgress { return ("checkmark.icloud", "Live", Theme.mint) }
            if model.historyCached { return ("clock", model.detailBusy ? "Updating" : "Saved", Theme.amber) }
            return ("arrow.triangle.2.circlepath", model.activity == nil ? "Opening" : "Updating", Theme.mint)
        }
        let count = app.machines.filter { $0.online && !$0.lastKnown }.count
        if app.catalogProgress || app.catalogBusy && app.catalogObservedAt.isEmpty {
            return ("arrow.triangle.2.circlepath", "Syncing", Theme.mint)
        }
        if !app.catalogFailures.isEmpty || app.machines.contains(where: \.lastKnown) {
            return ("wifi.exclamationmark", count == 0 ? "Saved" : "Partial", Theme.amber)
        }
        if app.catalogObservedAt.isEmpty { return ("clock", "Saved", Theme.amber) }
        return ("checkmark.icloud", "\(count)/\(app.machines.count) online", Theme.mint)
    }

    var body: some View {
        let (icon, label, tint) = summary
        Button { details = true } label: {
            HStack(spacing: 5) {
                Image(systemName: icon)
                if target == nil { Text(label).monospacedDigit().lineLimit(1) }
            }
            .font(target == nil ? .caption.weight(.medium) : .callout)
            .foregroundStyle(tint)
            .frame(minWidth: 42, minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Sync details, \(label)")
        .sheet(isPresented: $details) {
            NavigationStack {
                List {
                    if target != nil {
                        let model = app.conversation!
                        Section("Conversation") {
                            Label(label, systemImage: icon).foregroundStyle(tint)
                            if let at = model.displayedObservation { observation(at) }
                            if !model.detailFailure.isEmpty { Text(model.detailFailure).foregroundStyle(Theme.amber) }
                            if !model.activityVerified && !app.demo {
                                Text("Saved messages are available to read. Actions require a fresh check.").foregroundStyle(Theme.muted)
                            }
                            if !app.demo {
                                Button("Refresh conversation") { model.refreshActivity(explicit: true) }
                                    .disabled(model.detailBusy)
                            }
                        }
                    }
                    ForEach(app.connections.filter { target == nil || $0.id == target?.connectionId }) { connection in
                        Section(connection.displayName) {
                            Label(connection.protocolVersion == 2 ? "Encrypted relay" : "Legacy relay",
                                  systemImage: connection.protocolVersion == 2 ? "lock.shield" : "network")
                            Text(connection.endpoint).font(.caption).foregroundStyle(Theme.muted)
                            if let at = app.catalogObservedAt[connection.id] { observation(at) }
                            if let error = app.catalogFailures[connection.id] { Text(error).foregroundStyle(Theme.amber) }
                            ForEach(app.machines.filter { $0.connectionId == connection.id }, id: \.key) { machine in
                                LabeledContent(machine.name, value: machine.lastKnown ? "Saved" : machine.online ? "Online" : "Offline")
                            }
                        }
                    }
                    if app.demo { Text("Preview data. Pair a workspace to sync.") }
                    else { Button("Refresh workspace") { app.refresh(explicit: true) }.disabled(app.catalogBusy) }
                }
                .font(.subheadline)
                .zerusScreen()
                .navigationTitle("Sync details")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { details = false } } }
            }
            .presentationDetents([.medium, .large])
        }
    }

    private func observation(_ at: Int64) -> some View {
        LabeledContent("Last checked") {
            Text(Date(timeIntervalSince1970: Double(at) / 1000).formatted(date: .abbreviated, time: .standard))
                .monospacedDigit().font(.caption)
        }
    }
}

struct FavoriteAction: View {
    @Environment(AppModel.self) private var app
    let row: Session

    var body: some View {
        let model = app.conversation!
        if let star = SessionFavorites.read(row), !SessionFilters.archived(row) {
            if let action = SessionFavorites.pending(model.sessionActions, for: row.target) {
                Button { model.checkSessionAction(action) } label: {
                    Label("Check favorite change", systemImage: "clock.arrow.circlepath")
                }
                .disabled(model.actionFlights.contains(action.requestId))
            } else {
                Button {
                    if app.demo { app.togglePreviewFavorite(row.target) }
                    else { model.toggleFavorite(row) }
                } label: {
                    Label(star.on ? "Remove from favorites" : "Add to favorites", systemImage: star.on ? "star.slash" : "star")
                }
                .disabled(!app.demo && (!model.canChangeFavorite(row) || model.preparingTargets.contains(row.target.key)))
            }
        }
    }
}
