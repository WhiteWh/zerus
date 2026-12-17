import SwiftUI
import ZerusKit

/// Private unsent compositions and deliveries to review, kept per exact conversation.
struct DraftsScreen: View {
    @Environment(AppModel.self) private var app
    @Binding var settings: Bool
    let onOpen: (Target) -> Void
    @State private var review: Draft?
    @State private var reviewOutgoing: OutgoingMessage?
    @State private var removeOutgoing: OutgoingMessage?
    @State private var expanded: String?
    @State private var discard: Draft?
    @State private var reviewContext: ContextOperation?
    @State private var reviewAction: SessionAction?

    private var model: ConversationModel { app.conversation }

    var body: some View {
        NavigationStack {
            draftListWithConfirmation
                .zerusScreen()
                .reviewDialogs(review: $review, reviewOutgoing: $reviewOutgoing, discard: $discard)
                .alert("Review context command", isPresented: Binding(get: { reviewContext != nil }, set: { if !$0 { reviewContext = nil } }), presenting: reviewContext) { operation in
                    Button("Mark reviewed") { model.reviewContextOperation(operation) }
                    Button("Cancel", role: .cancel) {}
                } message: { operation in
                    Text("\(ActionText.context(operation.operation, operation.status))\n\nThe command may already have changed \(operation.target.session). Check its original receipt and the native conversation before allowing another context command. Reviewing does not repeat the command or send a message.")
                }
                .alert("Review native action?", isPresented: Binding(get: { reviewAction != nil }, set: { if !$0 { reviewAction = nil } }), presenting: reviewAction) { action in
                    Button("Mark reviewed") { model.reviewSessionAction(action) }
                    Button("Cancel", role: .cancel) {}
                } message: { action in
                    Text(action.needsProjectReview
                         ? "\(action.resultTarget?.session ?? "")\nThe session was created. Review its project placement before dismissing this notice. Marking reviewed never creates another session."
                         : "\(ActionText.title(action))\nThis action may already have changed the machine. Check its original receipt and native state first. Marking it reviewed does not undo or repeat it.")
                }
        }
    }

    private var draftListWithConfirmation: some View {
        let title: String = removeOutgoing?.status == "failed" ? "Delete unsent message?" : "Remove from Drafts?"
        let presented = Binding<Bool>(
            get: { removeOutgoing != nil },
            set: { if !$0 { removeOutgoing = nil } }
        )
        return draftList
            .alert(title, isPresented: presented, presenting: removeOutgoing) { message in
                removalButtons(message)
            } message: { message in
                removalExplanation(message)
            }
    }

    @ViewBuilder
    private func removalButtons(_ message: OutgoingMessage) -> some View {
        let label: String = message.status == "failed" ? "Delete" : "Remove from Drafts"
        Button(label, role: .destructive) {
            Task { await model.removeFromDrafts(message) }
        }
        Button("Cancel", role: .cancel) {}
    }

    private func removalExplanation(_ message: OutgoingMessage) -> Text {
        if message.status == "failed" {
            return Text("Delete this unsent message for \(message.target.session) and its unshared files from this phone?")
        }
        return Text("The message to \(message.target.session) may already have arrived. This clears the warning on this phone. You can still check the original receipt in Activity. Nothing is cancelled or resent.")
    }

    private var draftList: some View {
        let unsent = savedDrafts
        let unresolved = model.normalizedOutgoing.filter(\.listedInDrafts).sorted { $0.createdAt > $1.createdAt }
        let contexts = contextCommands
        let actions = nativeActions
        let reviewable = app.voice.outgoing.contains(where: \.needsDraftReview)
        let empty = unsent.isEmpty && unresolved.isEmpty && contexts.isEmpty && actions.isEmpty
        return List {
            Section {
                Text("Private to this phone")
                    .font(.footnote).foregroundStyle(Theme.muted)
                    .listRowBackground(Color.clear)
            }
            if !model.actionResultNotice.isEmpty {
                Text(model.actionResultNotice).font(.footnote).foregroundStyle(Theme.amber)
            }
            messageSections(unsent, unresolved)
            commandSections(contexts, actions)
            voiceSections(reviewable: reviewable)
            if empty && !reviewable && app.voice.draft == nil {
                ContentUnavailableView("No saved drafts", systemImage: "square.and.pencil",
                                       description: Text("Your unsent messages will appear here."))
                    .listRowBackground(Color.clear)
            }
        }
        .toolbar { MainToolbar(settings: $settings) }
        .navigationTitle("Drafts")
        .navigationBarTitleDisplayMode(.inline)
        .listSectionSpacing(.compact)
        .font(.footnote)
    }

    private var savedDrafts: [Draft] {
        model.drafts.filter { draft in
            let hasContent = !draft.text.isEmpty || !draft.attachments.isEmpty || !draft.answers.isEmpty
            return hasContent && !["submitted", "recorded"].contains(draft.status) && draft.questionId != "__interrupt"
        }.sorted { $0.updatedAt > $1.updatedAt }
    }

    private var contextCommands: [ContextOperation] {
        model.contextOperations.filter {
            ["sending", "submitted", "uncertain", "failed"].contains($0.status)
        }.sorted { $0.createdAt > $1.createdAt }
    }

    private var nativeActions: [SessionAction] {
        model.sessionActions.filter {
            ["sending", "uncertain", "failed"].contains($0.status) || $0.needsProjectReview
        }.sorted { $0.createdAt > $1.createdAt }
    }

    @ViewBuilder
    private func messageSections(_ unsent: [Draft], _ unresolved: [OutgoingMessage]) -> some View {
        if !unsent.isEmpty {
            Section("Saved drafts (\(unsent.count))") {
                ForEach(unsent, id: \.key) { draft in draftCard(draft) }
            }
        }
        if !unresolved.isEmpty {
            Section("Outgoing messages") {
                ForEach(unresolved, id: \.requestId) { message in outgoingCard(message) }
            }
        }
    }

    @ViewBuilder
    private func commandSections(_ contexts: [ContextOperation], _ actions: [SessionAction]) -> some View {
        if !contexts.isEmpty {
            Section("Context commands") {
                ForEach(contexts, id: \.requestId) { operation in contextCard(operation) }
            }
        }
        if !actions.isEmpty {
            Section("Native actions") {
                ForEach(actions, id: \.requestId) { action in actionCard(action) }
            }
        }
    }

    @ViewBuilder
    private func voiceSections(reviewable: Bool) -> some View {
        if app.voice.draft != nil || app.voice.recording || app.voice.savingRecording {
            Section("Voice recording") { VoiceComposerStatus() }
        }
        // Confirmed submitted recordings stay in conversation history and leave Saved drafts.
        if reviewable {
            Section("Voice and video messages") { VoiceSavedMessages() }
        }
    }

    private func session(for target: Target) -> Session? {
        app.sessions.first { $0.target == target } ?? app.sessions.first { ContextPolicies.sameSessionRun($0.target, target) }
    }

    private func draftCard(_ draft: Draft) -> some View {
        let flight = draft.status == "submitting" || model.receiptFlights.contains(draft.key)
        let label = draft.questionId.isEmpty ? (draft.status == "editing" ? "Draft" : DeliveryLabel.text(draft.status))
            : "Answer " + (draft.status == "editing" ? "draft" : DeliveryLabel.text(draft.status).lowercased())
        return VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(draft.target.session).font(.subheadline.weight(.semibold)).lineLimit(1)
                Spacer()
                Tag(text: label, color: draft.status == "editing" ? Theme.mint : Theme.amber)
            }
            preview(draft.text.isEmpty && !draft.answers.isEmpty ? "Saved question answer" : draft.text,
                    key: draft.key, files: draft.attachments, target: draft.target)
            HStack(spacing: 8) {
                metadata(draft.target)
                Spacer(minLength: 0)
                if let session = session(for: draft.target) {
                    Button(session.target == draft.target ? "Open" : "Open current") { onOpen(session.target) }
                        .frame(minHeight: 44)
                }
                Menu {
                    if !draft.detachedId.isEmpty { Button("Restore") { model.restoreDetached(draft) } }
                    if let action = model.confirmedDraftAction(draft) {
                        Button("Restore to confirmed session") { model.restoreDraftToConfirmedResult(draft, action) }
                    }
                    if draft.status != "editing" { Button("Review") { review = draft }.disabled(flight) }
                    Button("Discard", systemImage: "trash", role: .destructive) { discard = draft }.disabled(flight)
                } label: { Image(systemName: "ellipsis").frame(width: 44, height: 44) }
                .accessibilityLabel("Draft actions")
            }
            .buttonStyle(.borderless)
            .font(.footnote.weight(.semibold))
        }
        .listRowInsets(EdgeInsets(top: 10, leading: 14, bottom: 1, trailing: 10))
        .listRowBackground(Theme.surface)
        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
            Button("Discard", systemImage: "trash", role: .destructive) { discard = draft }.disabled(flight)
        }
    }

    private func preview(_ text: String, key: String, files: [Attachment], target: Target) -> some View {
        let open = expanded == key
        return VStack(alignment: .leading, spacing: 4) {
            Button { expanded = open ? nil : key } label: {
                HStack(spacing: 8) {
                    if !text.isEmpty {
                        Text(verbatim: open ? text : String(text.prefix(280)))
                            .lineLimit(open ? nil : 2).multilineTextAlignment(.leading)
                    }
                    Spacer(minLength: 0)
                    if !files.isEmpty { Label("\(files.count)", systemImage: "paperclip").font(.caption) }
                    Image(systemName: open ? "chevron.up" : "chevron.down").font(.caption2)
                }
                .font(.footnote)
                .foregroundStyle(Theme.muted)
                .frame(minHeight: 32)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint(open ? "Collapse preview" : "Show complete message and files")
            if open {
                ForEach(files, id: \.id) { file in AttachmentRow(target: target, file: file.displayed()) }
                if !text.isEmpty {
                    Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = text }
                        .buttonStyle(.borderless)
                }
            }
        }
    }

    private func metadata(_ target: Target) -> some View {
        Text("\(app.machineName(target.machineKey, fallback: target.computerId)) · \(String(target.run.prefix(8)))")
            .font(.caption2).foregroundStyle(Theme.muted).lineLimit(1).truncationMode(.middle)
    }

    private func contextCard(_ operation: ContextOperation) -> some View {
        let flight = model.receiptFlights.contains("context:\(operation.requestId)")
        return VStack(alignment: .leading, spacing: 4) {
            Text(operation.target.session).font(.subheadline.weight(.semibold)).lineLimit(1)
            Text(ActionText.context(operation.operation, operation.status)).font(.caption).foregroundStyle(Theme.amber)
            if !operation.error.isEmpty { Text(operation.error).font(.footnote).foregroundStyle(Theme.amber) }
            Text("The original command identity is saved. It is never repeated automatically.").font(.caption).foregroundStyle(Theme.muted)
            HStack(spacing: 16) {
                if let session = app.sessions.first(where: { ContextPolicies.sameSessionRun($0.target, operation.target) }) {
                    Button("Open") { onOpen(session.target) }
                }
                if ["submitted", "uncertain"].contains(operation.status) {
                    Button("Check result") { model.checkContextOperation(operation) }
                        .disabled(flight || !app.connections.contains { $0.id == operation.target.connectionId })
                }
                if ["failed", "uncertain"].contains(operation.status) { Button("Review") { reviewContext = operation }.disabled(flight) }
            }
            .buttonStyle(.borderless)
            .font(.footnote.weight(.semibold))
        }
        .padding(.vertical, 4)
    }

    private func actionCard(_ action: SessionAction) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(ActionText.title(action)).font(.subheadline.weight(.semibold)).lineLimit(1)
            Text(action.needsProjectReview ? "Session created / Project assignment needs review" : "\(ActionText.label(action.operation)) / \(ActionText.status(action))")
                .font(.caption).foregroundStyle(Theme.amber)
            if !action.error.isEmpty { Text(action.error).font(.footnote).foregroundStyle(Theme.muted) }
            Text("The original request is saved. It is never repeated automatically.").font(.caption).foregroundStyle(Theme.muted)
            HStack(spacing: 16) {
                if action.needsProjectReview {
                    Button("Open created session") {
                        if let result = action.resultTarget { onOpen(result) }
                    }
                    .disabled(!app.connections.contains { $0.id == action.target.connectionId })
                    Button("Mark reviewed") { reviewAction = action }
                }
                if let session = app.sessions.first(where: { $0.target == action.target }) { Button("Open") { onOpen(session.target) } }
                if ["uncertain", "failed"].contains(action.status) {
                    if action.status == "uncertain" {
                        Button("Check original receipt") { model.checkSessionAction(action) }
                            .disabled(model.actionFlights.contains(action.requestId) || !app.connections.contains { $0.id == action.target.connectionId })
                    }
                    Button("Review") { reviewAction = action }.disabled(model.actionFlights.contains(action.requestId))
                }
            }
            .buttonStyle(.borderless)
            .font(.footnote.weight(.semibold))
        }
        .padding(.vertical, 4)
    }

    private func outgoingCard(_ message: OutgoingMessage) -> some View {
        let flight = model.deliveryFlights.contains(message.requestId) || model.receiptFlights.contains("outgoing:\(message.requestId)")
        let failed = message.status == "failed"
        return VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(message.target.session).font(.subheadline.weight(.semibold)).lineLimit(1)
                Spacer()
                Tag(text: DeliveryLabel.text(message.status), color: message.recoverable ? Theme.amber : Theme.mint)
            }
            preview(message.text, key: message.requestId, files: message.attachments, target: message.target)
            if !message.error.isEmpty && !message.deliveryDismissed {
                Text(message.error).font(.caption).foregroundStyle(Theme.amber).lineLimit(expanded == message.requestId ? nil : 2)
            }
            HStack(spacing: 8) {
                metadata(message.target)
                Spacer(minLength: 0)
                if let session = app.sessions.first(where: { message.belongs(to: $0.target) }) {
                    Button("Open") { onOpen(session.target) }.frame(minHeight: 44)
                }
                if message.recoverable {
                    if failed {
                        Button("Review") { reviewOutgoing = message }.disabled(flight)
                    } else {
                        Button("Check") { Task { await model.checkOutgoing(message) } }.disabled(flight)
                            .accessibilityLabel("Check delivery")
                    }
                    removeButton(message, failed: failed).disabled(flight)
                }
            }
            .buttonStyle(.borderless)
            .font(.footnote.weight(.semibold))
        }
        .listRowInsets(EdgeInsets(top: 10, leading: 14, bottom: 1, trailing: 10))
        .listRowBackground(Theme.surface)
        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
            if message.recoverable { removeButton(message, failed: failed).disabled(flight) }
        }
    }

    private func removeButton(_ message: OutgoingMessage, failed: Bool) -> some View {
        Button(role: .destructive) { removeOutgoing = message } label: {
            Image(systemName: failed ? "trash" : "tray.and.arrow.up").frame(width: 44, height: 44)
        }
        .accessibilityLabel(failed ? "Delete unsent message" : "Remove from Drafts")
    }
}
