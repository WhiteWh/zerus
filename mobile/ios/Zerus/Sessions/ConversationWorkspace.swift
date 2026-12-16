import SwiftUI
import ZerusKit

/// Keep one reader alive across rotation. Only an explicit session switch
/// replaces its local scroll, review and editor state.
struct ConversationWorkspace: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dynamicTypeSize) private var typeSize
    let route: SessionRoute
    @State private var switched: SessionRoute?
    @State private var collapsed = false

    var body: some View {
        let selection = switched ?? route
        GeometryReader { bounds in
            let wide = bounds.size.width >= 680 && !typeSize.isAccessibilitySize
            HStack(spacing: 0) {
                if wide && !collapsed {
                    SessionSidebar { row in
                        guard row.target != app.conversation.selected?.target else { return }
                        app.conversation.open(row, preserveProject: true)
                        switched = SessionRoute(target: row.target)
                    }
                    .frame(width: min(300, max(218, bounds.size.width * 0.30)))
                    Divider()
                }
                ConversationView(route: selection)
                    .id(selection.target)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .toolbar {
                if wide {
                    ToolbarItem(placement: .topBarLeading) {
                        Button { collapsed.toggle() } label: { Image(systemName: "sidebar.left") }
                            .accessibilityLabel(collapsed ? "Show sessions" : "Hide sessions")
                    }
                }
            }
        }
        .background(Theme.background.ignoresSafeArea())
        .toolbar(.hidden, for: .tabBar)
    }
}

private struct SessionSidebar: View {
    @Environment(AppModel.self) private var app
    let open: (Session) -> Void

    var body: some View {
        let selected = app.conversation.selected?.target
        List {
            ForEach(app.listPresentation.groups) { group in
                Section {
                    ForEach(group.cards) { entry in
                        let row = entry.session
                        let active = selected.map { row.target.sameDurableIdentity(as: $0) } ?? false
                        Button { open(row) } label: {
                            VStack(alignment: .leading, spacing: 4) {
                                HStack(spacing: 6) {
                                    ProviderBadge(agent: row.agent, size: 15)
                                    Text(SessionFilters.label(row)).font(.footnote.weight(.semibold))
                                        .foregroundStyle(active ? Theme.mint : Theme.onSurface).lineLimit(1)
                                    Spacer(minLength: 0)
                                    if SessionFavorites.read(row)?.on == true {
                                        Image(systemName: "star.fill").font(.caption2).foregroundStyle(Theme.amber)
                                    }
                                }
                                HStack(spacing: 6) {
                                    SessionStatusBadge(session: row, online: app.online(row))
                                    Text(app.machineName(row.target.machineKey, fallback: row.target.computerId))
                                        .font(.caption2).foregroundStyle(Theme.muted).lineLimit(1)
                                }
                            }
                            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                            .padding(.leading, CGFloat(min(3, entry.depth)) * 8)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityAddTraits(active ? .isSelected : [])
                        .listRowInsets(EdgeInsets(top: 5, leading: 10, bottom: 5, trailing: 8))
                        .listRowBackground(active ? Theme.selection : Theme.background)
                        .contextMenu { FavoriteAction(row: row) }
                    }
                } header: {
                    Text(group.name).font(.caption.weight(.semibold)).foregroundStyle(Theme.muted).textCase(nil)
                }
            }
        }
        .listStyle(.plain)
        .zerusScreen()
        .refreshable { app.refresh(explicit: true) }
    }
}
