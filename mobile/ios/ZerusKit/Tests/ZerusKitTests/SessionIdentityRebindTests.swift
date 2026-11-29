import Foundation
import XCTest
@testable import ZerusKit

final class SessionIdentityRebindTests: XCTestCase {
    private let id = "11111111-1111-4111-8111-111111111111"
    private let replacementID = "22222222-2222-4222-8222-222222222222"
    private let request = "33333333-3333-4333-8333-333333333333"
    private let machineID = "44444444-4444-4444-8444-444444444444"
    private let old = Target(computerId: "computer", session: "claude/project/old", run: "run", conversation: "conversation",
                             connectionId: "gateway")
    private var renamed: Target {
        var next = old.with(session: "claude/project/renamed")
        next.sessionId = id
        return next
    }
    private var replacement: Target {
        var next = old
        next.sessionId = replacementID
        return next
    }
    private let attachment = Attachment(id: "55555555-5555-4555-8555-555555555555", name: "note.txt", mime: "text/plain",
                                        bytes: 5, sha256: SendReceiptRecovery.hash("hello"))

    private func row(_ target: Target, lastKnown: Bool = false) -> Session {
        Session(target: target, title: target.session, agent: "claude", status: "ready", project: "", preview: "",
                pendingCount: 0, raw: ["last_known": .bool(lastKnown)])
    }

    func testCatalogAndCodableKeepAnOptionalIDAndVersionedStorageKey() throws {
        let connection = Connection(id: "gateway", label: "Fixture", url: "https://gateway.example.test", token: "synthetic")
        let native: JSONObject = ["name": .string(renamed.session), "run_id": .string(renamed.run),
                                    "conversation_id": .string(renamed.conversation), "session_id": .string(id)]
        let payload: JSONObject = ["id": "computer", "snapshot": .object(["sessions": .array([.object(native)])])]
        XCTAssertEqual(NativeSessions.sessions(connection, payload).first?.target, renamed)
        let oldData = try JSONEncoder().encode(old)
        XCTAssertNil(try JSONDecoder().decode(Target.self, from: oldData).sessionId)
        XCTAssertEqual(old.key, JSON(["gateway", "computer", old.session, "run", "conversation"]).compact)
        XCTAssertEqual(renamed.key, renamed.with(session: old.session).key)
        XCTAssertNotEqual(renamed.key, replacement.key)
        XCTAssertNotEqual(renamed.key, renamed.with(run: "new-run").key)
        XCTAssertNotEqual(renamed.key, renamed.with(archiveId: "archive").key)
        XCTAssertNotEqual(renamed.key, renamed.with(agentId: "child", parentConversation: "parent").key)
    }

    func testLegacyDraftAndViewportMigrateOnUniqueFreshProofWithoutChangingIntent() throws {
        let editor = Draft(target: old, text: "Private draft", attachments: [attachment])
        let uncertain = Draft(target: old, text: "Frozen question", status: "uncertain", requestId: request, questionId: "question")
        let outgoing = OutgoingMessage(requestId: request, target: old, text: "Frozen message", attachments: [attachment], createdAt: 1,
                                       status: "uncertain")
        let messages = MessageState(drafts: [editor, uncertain], outgoing: [outgoing])
        let reading = ConversationReadState().viewed(old, ["event"]).viewport(old, eventId: "event", offset: 40, cursor: "cursor", epoch: "epoch")
        let proof = SessionIdentityRebind(catalog: [row(renamed), row(replacement.with(run: "other"))])
        let rebound = proof.messages(messages)
        let restarted = try JSONDecoder().decode(MessageState.self, from: JSONEncoder().encode(rebound))
        let composer = try XCTUnwrap(restarted.composerDraft(renamed.with(session: "claude/project/again")))
        XCTAssertEqual(composer.text, editor.text)
        XCTAssertEqual(composer.generation, editor.generation)
        XCTAssertEqual(composer.attachments, editor.attachments)
        XCTAssertEqual(restarted.drafts.last, uncertain)
        XCTAssertEqual(restarted.outgoing, [outgoing])
        let reboundRead = proof.reading(reading)
        XCTAssertEqual(reboundRead.record(renamed)?.viewport, reading.record(old)?.viewport)
        XCTAssertEqual(reboundRead.record(renamed.with(session: "another-label"))?.seen, ["event"])
        XCTAssertNil(reboundRead.record(replacement))
    }

    func testAmbiguityStaleCatalogForeignScopeAndExistingDestinationPreserveLegacyData() throws {
        let legacy = Draft(target: old, text: "legacy")
        let messages = MessageState(drafts: [legacy])
        let read = ConversationReadState().viewport(old, eventId: "old", offset: 1)
        for rows in [[row(renamed), row(old)], [row(renamed), row(replacement)],
                     [row(renamed, lastKnown: true)], [row(renamed.with(connectionId: "foreign"))],
                     [row(renamed.with(computerId: "foreign"))]] {
            let proof = SessionIdentityRebind(catalog: rows)
            XCTAssertEqual(proof.messages(messages).drafts, [legacy])
            XCTAssertEqual(proof.reading(read), read)
        }
        let proof = SessionIdentityRebind(catalog: [row(renamed)])
        let occupied = MessageState(drafts: [legacy, Draft(target: renamed, text: "newer")])
        XCTAssertEqual(proof.messages(occupied), occupied)
        let occupiedRead = read.viewport(renamed, eventId: "current", offset: 2)
        XCTAssertEqual(proof.reading(occupiedRead), occupiedRead)

        let staleIndex = ConversationIndex.capture([row(renamed)], [])
        let conflict = SessionIdentityRebind(catalog: [row(replacement)], retained: staleIndex).messages(messages)
        let restarted = try JSONDecoder().decode(MessageState.self, from: JSONEncoder().encode(conflict))
        let repeated = SessionIdentityRebind(catalog: [row(replacement)], conflicts: restarted.legacyIdentityConflicts)
        XCTAssertEqual(repeated.messages(restarted).drafts, [legacy])
        XCTAssertEqual(repeated.reading(read), read)
    }

    func testRenamedComposerAndBlockersRetainOriginalTargetsAndAllowDistinctUUID() throws {
        let original = renamed.with(session: old.session)
        let draft = Draft(target: original, text: "Saved text", attachments: [attachment])
        let action = SessionAction(requestId: request, target: original, operation: "settings", arguments: ["effort": "low"], status: "uncertain")
        XCTAssertEqual(MessageState(drafts: [draft]).composerDraft(renamed), draft)
        let newID = "66666666-6666-4666-8666-666666666666"
        for state in [MessageState(drafts: [draft], sessionActions: [action]), MessageState(drafts: [draft], pickerDraft: draft, pickerId: request)] {
            XCTAssertThrowsError(try state.enqueue(draft, requestId: newID, at: 2, currentTarget: renamed))
            XCTAssertTrue(state.outgoing.isEmpty)
            XCTAssertEqual(state.drafts, [draft])
            let other = try state.enqueue(Draft(target: replacement, text: "Different session"), requestId: newID, at: 2)
            XCTAssertEqual(other.outgoing.first?.target, replacement)
            XCTAssertEqual(other.sessionActions, state.sessionActions)
            XCTAssertEqual(other.pickerDraft, state.pickerDraft)
        }
        let fixture = OutgoingMessage(requestId: newID, target: renamed, text: draft.text, attachments: draft.attachments, createdAt: 2)
        var payload = try renamed.json()
        payload["request_id"] = .string(newID)
        payload["text"] = .string(draft.text)
        payload["attachments"] = .array([.object(["name": "note.txt", "mime": "text/plain", "data_base64": "aGVsbG8="])])
        let frozen = try XCTUnwrap(NativeSendOutcome.freeze(fixture, payload: payload, provider: "claude", machineId: machineID,
                                                          sessionId: id, encoding: "compact"))
        XCTAssertNil(NativeSendOutcome.freeze(fixture, payload: payload, provider: "claude", machineId: machineID,
                                             sessionId: replacementID, encoding: "compact"))
        let sent = try MessageState(drafts: [draft]).enqueue(draft, requestId: newID, at: 2, nativeSendIntent: frozen, currentTarget: renamed)
        XCTAssertEqual(sent.outgoing.first?.nativeSendIntent, frozen)
        XCTAssertEqual(sent.outgoing.first?.target, renamed)
        XCTAssertEqual(sent.drafts.first?.target, renamed)
        XCTAssertEqual(sent.drafts.first?.text, "")
    }

    func testFirstConversationCannotBindToAConflictingOrUnprovedID() {
        let initial = renamed.with(session: old.session, conversation: "")
        XCTAssertTrue(initial.resolves(to: renamed))
        XCTAssertFalse(initial.resolves(to: replacement))
        XCTAssertFalse(old.with(conversation: "").resolves(to: renamed))
    }

    func testLegacyAdoptionKeepsPendingActionAndPickerWithTheRenamedDraft() throws {
        let draft = Draft(target: old, text: "Typed before Rename")
        let action = SessionAction(requestId: request, target: old, operation: "settings", arguments: ["effort": "low"], status: "uncertain")
        let state = MessageState(drafts: [draft], pickerDraft: draft, pickerId: "selection", sessionActions: [action])
        let adopted = SessionIdentityRebind(catalog: [row(renamed)]).messages(state)
        let restarted = try JSONDecoder().decode(MessageState.self, from: JSONEncoder().encode(adopted)).recovered()
        let current = try XCTUnwrap(restarted.composerDraft(renamed))
        XCTAssertEqual(restarted.sessionActions, [action])
        XCTAssertEqual(restarted.pickerDraft, draft)
        XCTAssertEqual(restarted.pickerId, state.pickerId)
        XCTAssertEqual(current.generation, draft.generation)
        XCTAssertTrue(restarted.pendingSessionAction(renamed))
        XCTAssertTrue(restarted.pendingAttachmentSelection(renamed))
        XCTAssertFalse(restarted.pendingSessionAction(replacement))
        XCTAssertFalse(restarted.pendingAttachmentSelection(replacement))

        let nextRequest = "66666666-6666-4666-8666-666666666666"
        XCTAssertThrowsError(try restarted.enqueue(current, requestId: nextRequest, at: 2))
        var settles = action
        settles.status = "completed"
        let pickerOnly = restarted.action(settles)
        XCTAssertThrowsError(try pickerOnly.enqueue(current, requestId: nextRequest, at: 2)) { error in
            XCTAssertEqual((error as? ZerusError)?.message, "Wait for the selected files to finish importing.")
        }

        let written = try pickerOnly.selectionResult(draft, [attachment])
        XCTAssertEqual(written.drafts.count, 1)
        XCTAssertEqual(written.composerDraft(renamed)?.attachments, [attachment])
        XCTAssertNil(written.pickerDraft)
        var edited = current
        edited.text = "Edited while picker was open"
        let acknowledged = MessageChanges.selectionAcknowledged(MessageChanges.draft(pickerOnly, edited), origin: draft, written: written,
                                                                 addedIds: [attachment.id], selectionId: "selection")
        let withFiles = try XCTUnwrap(acknowledged.composerDraft(renamed))
        XCTAssertEqual(withFiles.text, edited.text)
        XCTAssertEqual(withFiles.attachments, [attachment])
        XCTAssertTrue(acknowledged.drafts.allSatisfy { $0.detachedId.isEmpty })
        XCTAssertFalse(acknowledged.pendingAttachmentSelection(renamed))
        XCTAssertEqual(try acknowledged.enqueue(withFiles, requestId: nextRequest, at: 2).outgoing.first?.attachments, [attachment])
    }

    func testAdoptedPickerCannotFollowAReplacedSelectionOrComposer() throws {
        let draft = Draft(target: old, text: "Original")
        let state = MessageState(drafts: [draft], pickerDraft: draft, pickerId: "selection")
        let adopted = SessionIdentityRebind(catalog: [row(renamed)]).messages(state)
        var newSelection = adopted
        newSelection.pickerId = "new-selection"
        XCTAssertFalse(newSelection.pendingAttachmentSelection(renamed))
        let written = try adopted.selectionResult(draft, [attachment])
        let otherDraft = Draft(target: replacement, text: "Replacement")
        var replaced = adopted
        replaced.drafts = [otherDraft]
        let result = MessageChanges.selectionAcknowledged(replaced, origin: draft, written: written, addedIds: [attachment.id],
                                                           selectionId: "selection")
        XCTAssertEqual(result.composerDraft(replacement), otherDraft)
        XCTAssertTrue(result.drafts.contains { !$0.detachedId.isEmpty && $0.attachments == [attachment] })
    }

    func testPickerWriteBeforeAdoptionAcknowledgesToTheSameRenamedEditor() throws {
        let draft = Draft(target: old, text: "Original")
        let state = MessageState(drafts: [draft], pickerDraft: draft, pickerId: "selection")
        let written = try state.selectionResult(draft, [attachment])
        XCTAssertEqual(written.composerDraft(old)?.attachments, [attachment])
        XCTAssertNil(written.composerDraft(renamed))

        let adopted = SessionIdentityRebind(catalog: [row(renamed)]).messages(state)
        var editor = try XCTUnwrap(adopted.composerDraft(renamed))
        editor.text = "Typed after Rename"
        let edited = MessageChanges.draft(adopted, editor)
        let acknowledged = MessageChanges.selectionAcknowledged(edited, origin: draft, written: written,
                                                                 addedIds: [attachment.id], selectionId: "selection")
        let current = try XCTUnwrap(acknowledged.composerDraft(renamed))
        XCTAssertEqual(acknowledged.drafts, [current])
        XCTAssertEqual(current.generation, draft.generation)
        XCTAssertEqual(current.text, editor.text)
        XCTAssertEqual(current.attachments, [attachment])
        XCTAssertFalse(acknowledged.pendingAttachmentSelection(renamed))

        let replacementEditor = Draft(target: renamed, text: "New composition")
        let newPicker = edited.withAttachmentPicker(editor, id: "new-selection")
        let replaced = MessageChanges.draft(edited, replacementEditor)
        for changed in [newPicker, replaced] {
            let result = MessageChanges.selectionAcknowledged(changed, origin: draft, written: written,
                                                               addedIds: [attachment.id], selectionId: "selection")
            XCTAssertEqual(result.composerDraft(renamed), changed.composerDraft(renamed))
            XCTAssertEqual(result.pickerId, changed.pickerId == "selection" ? "" : changed.pickerId)
            let detached = try XCTUnwrap(result.drafts.first { !$0.detachedId.isEmpty })
            XCTAssertEqual(detached.target, old)
            XCTAssertEqual(detached.attachments, [attachment])
        }
    }
}
