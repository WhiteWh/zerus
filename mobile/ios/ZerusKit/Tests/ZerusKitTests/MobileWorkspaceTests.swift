import XCTest
@testable import ZerusKit

final class MobileWorkspaceTests: XCTestCase {
    let target = Target(computerId: "desktop", session: "codex/example/design", run: "r", conversation: "c",
                        sessionId: "11111111-1111-4111-8111-111111111111")
    let project = ProjectKey(connectionId: "demo", swarmId: "swarm", id: "project")
    var row: Session {
        Session(target: target, title: "Design", agent: "Codex", status: "running", project: "Example",
                preview: "Preview", pendingCount: 0, raw: ["run_id": "r", "conversation_id": "c", "session_id": .string(target.sessionId!),
                                                         "favorite": false, "favorite_revision": 5], projectKey: project)
    }

    var request: SessionAction {
        SessionAction(requestId: "original", target: target, operation: SessionFavorites.operation, arguments: SessionFavorites.payload(row)!)
    }

    func receipt(_ changes: JSONObject = [:]) -> JSONObject {
        let reply: JSONObject = ["ok": true, "applied": true, "run_id": "r", "conversation_id": "c",
                                 "session_id": .string(target.sessionId!), "favorite": true, "revision": 6]
        return ["request_id": "original", "state": "completed", "result": .object(changes.reduce(reply) { $0.putting($1.0, $1.1) })]
    }

    func testFavoriteRequiresExactRevisionAndIdentity() {
        XCTAssertEqual(request.arguments, ["session_id": .string(target.sessionId!), "run_id": "r", "conversation_id": "c",
                                           "favorite": true, "expected_revision": 5])
        for (field, invalid) in [("run_id", JSON.string("old")), ("conversation_id", "x"), ("session_id", "x"),
                                 ("favorite", "false"), ("favorite_revision", -1), ("favorite_revision", .double(5.5))] {
            var value = row
            value.raw[field] = invalid
            XCTAssertNil(SessionFavorites.payload(value))
        }
        var child = row
        child.target.agentId = "child"
        XCTAssertNil(SessionFavorites.payload(child))
        child.target = target.with(archiveId: "archive")
        XCTAssertNil(SessionFavorites.payload(child))
        child.target = target
        child.target.sessionId = nil
        XCTAssertNil(SessionFavorites.read(child))
    }

    func testFavoriteUnknownAndTypedRefusalStayDistinct() {
        let settled = SessionActionPolicies.result(request, receipt())
        XCTAssertEqual(settled.status, "completed")
        XCTAssertEqual(settled.confirmedFavoriteRevision, 6)
        XCTAssertEqual(SessionActionPolicies.result(request, receipt(["applied": false, "revision": 5])).confirmedFavoriteRevision, 5)
        let refusal: JSONObject = ["request_id": "original", "state": "completed", "result": ["ok": false, "error": "conflict"]]
        XCTAssertEqual(SessionActionPolicies.result(request, refusal).status, "failed")
        for bad in [receipt(["session_id": "other"]), receipt(["run_id": "late"]), receipt(["conversation_id": "old"]),
                    receipt(["applied": false]), receipt(["favorite": false]), receipt(["revision": true]),
                    receipt(["revision": 7]), receipt(["ok": false, "error": "conflict"]), receipt().putting("request_id", "other"),
                    receipt().putting("state", "failed")] {
            let result = SessionActionPolicies.result(request, bad)
            XCTAssertEqual(result.status, "uncertain")
            XCTAssertNil(result.confirmedFavoriteRevision)
            XCTAssertNotNil(SessionFavorites.pending([result], for: target.with(session: "renamed", run: "new")))
        }
        var last = request
        last.arguments["expected_revision"] = .int(Int64.max)
        XCTAssertEqual(SessionActionPolicies.result(last, receipt()).status, "uncertain")
    }

    func testSlowCatalogCannotRollBackFavoriteOrTransplantItToAnotherMachine() throws {
        let settled = SessionActionPolicies.result(request, receipt())
        let restored = try JSONDecoder().decode(SessionAction.self, from: JSONEncoder().encode(settled))
        var renamed = row
        renamed.target = target.with(session: "renamed", run: "next")
        renamed.raw["run_id"] = "next"
        var other = row
        other.target.computerId = "other"
        var newer = row
        newer.raw["favorite_revision"] = 7
        var unsupported = row
        unsupported.raw["favorite"] = nil
        let merged = SessionFavorites.merge([renamed, other, newer, unsupported], retained: [], actions: [restored])
        XCTAssertEqual(merged.map { SessionFavorites.read($0)?.on }, [true, false, false, nil])
        XCTAssertEqual(merged[0].target, renamed.target)
        XCTAssertEqual(SessionFavorites.merge([row], retained: [merged[0]], actions: [])[0].raw["favorite_revision"], 6)
        let list = SessionListPresentation.prepare(sessions: Array(merged.prefix(2)), machines: [], projects: [], selectedMachines: [],
            query: "", project: project, filter: .all, drafts: [], favoritesOnly: true)
        XCTAssertEqual(list.projectCounts[project], 2)
        XCTAssertEqual(list.visibleCount, 1)
        XCTAssertEqual(list.counts[.all], 1)
        XCTAssertEqual(list.groups.first?.sessions.first?.target, renamed.target)
    }

    func testSavedWorkspacePreservesEmptyProjectsAndNeverGrantsAuthority() throws {
        let machine = Machine(connectionId: "demo", id: "desktop", name: "Desktop", online: true)
        let summary = ProjectSummary(key: project, name: "Example", color: "#112233", folders: [], computers: [])
        var empty = summary
        empty.key.id = "empty"
        var state = MessageState(conversationIndex: ConversationIndex.capture([row], [machine]))
        state.savedWorkspace = SavedWorkspace(machines: [machine], projects: [summary, empty], observedAt: ["demo": 1234])
        let decoded = try JSONDecoder().decode(MessageState.self, from: JSONEncoder().encode(state))
        let saved = try XCTUnwrap(decoded.savedWorkspace)
        XCTAssertEqual(saved.projects.map(\.key), [project, empty.key])
        XCTAssertTrue(saved.projects.allSatisfy(\.stale))
        XCTAssertTrue(saved.machines.allSatisfy { $0.lastKnown && !$0.online })
        XCTAssertTrue(saved.restored(for: []).projects.isEmpty)
        XCTAssertTrue(saved.restored(for: []).observedAt.isEmpty)
        let cached = try XCTUnwrap(decoded.conversationIndex.first?.session())
        XCTAssertEqual(cached.projectKey, project)
        XCTAssertEqual(SessionFavorites.read(cached)?.revision, 5)
        XCTAssertNil(SessionFavorites.payload(cached))
        XCTAssertNil(try JSONDecoder().decode(MessageState.self, from: JSONEncoder().encode(MessageState())).savedWorkspace)
    }

    func testLateStarSurvivesLargeCatalogAndRetainsOrder() {
        var rows = (0..<5000).map { index in
            var value = row
            value.target.run = String(index)
            value.raw["run_id"] = .string(value.target.run)
            return value
        }
        rows[4999].raw["favorite"] = true
        let result = ConversationIndex.capture(rows, [])
        XCTAssertEqual(result.count, 1000)
        XCTAssertEqual(result.first?.target.run, "0")
        XCTAssertEqual(result.last?.target.run, "4999")
        XCTAssertEqual(result.last?.star?.on, true)
    }

    func testFailedRemovalIsExactAndUnknownKeepsOriginalUntilReceipt() throws {
        let failed = OutgoingMessage(requestId: "one", target: target, text: "original", attachments: [], createdAt: 1, status: "failed")
        var uncertain = failed
        uncertain.requestId = "two"
        uncertain.status = "uncertain"
        let state = MessageState(outgoing: [failed, uncertain])
        let removed = try OutgoingRecoveryPolicies.removeFromDrafts(state, failed)
        XCTAssertEqual(removed.outgoing, [uncertain])
        let hidden = try OutgoingRecoveryPolicies.removeFromDrafts(removed, uncertain)
        let afterRestart = try JSONDecoder().decode(MessageState.self, from: JSONEncoder().encode(hidden)).recovered()
        var saved = try XCTUnwrap(afterRestart.outgoing.first)
        XCTAssertFalse(saved.listedInDrafts)
        XCTAssertFalse(saved.blocksSending)
        XCTAssertEqual(saved.requestId, "two")
        XCTAssertEqual(saved.text, "original")
        XCTAssertEqual(saved.status, "uncertain")
        saved.status = "failed"
        XCTAssertTrue(saved.listedInDrafts)
        XCTAssertThrowsError(try OutgoingRecoveryPolicies.removeFromDrafts(hidden, uncertain))
        var stale = failed
        stale.text = "changed"
        XCTAssertThrowsError(try OutgoingRecoveryPolicies.removeFromDrafts(state, stale))
        stale.status = "sending"
        XCTAssertThrowsError(try OutgoingRecoveryPolicies.removeFromDrafts(MessageState(outgoing: [stale]), stale))
        XCTAssertThrowsError(try OutgoingRecoveryPolicies.removeFromDrafts(MessageState(outgoing: [failed, failed]), failed))
    }

    @MainActor
    func testCancelledWaiterLeavesOtherReadersAndFirstReleaseWakesThem() async throws {
        let slots = ReadAvailability()
        let first = Task { try await slots.wait() }
        let second = Task { try await slots.wait() }
        while slots.count < 2 { await Task.yield() }
        first.cancel()
        do { try await first.value; XCTFail("Cancelled waiter was admitted") } catch is CancellationError {}
        XCTAssertEqual(slots.count, 1)
        slots.changed()
        try await second.value
        XCTAssertEqual(slots.count, 0)
    }

    func testCatalogFanOutIsBoundedAndStable() async {
        actor Count {
            var pending = 0, maximum = 0
            func enter() { pending += 1; maximum = max(maximum, pending) }
            func leave() { pending -= 1 }
        }
        let count = Count()
        let expected = Array(0..<9)
        let rows = await WorkspaceReads.ordered(expected) { value in
            await count.enter()
            try? await Task.sleep(for: .milliseconds(value == 0 ? 50 : 5))
            await count.leave()
            return value
        }
        let maximum = await count.maximum
        XCTAssertEqual(maximum, 3)
        XCTAssertEqual(rows, expected)
    }
}
