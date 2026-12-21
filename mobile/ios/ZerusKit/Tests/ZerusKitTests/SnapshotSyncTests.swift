import Foundation
import XCTest
@testable import ZerusKit

final class SnapshotSyncTests: XCTestCase {
    func testSharedRustFramesAndMissedUpdates() throws {
        let f = try XCTUnwrap(SharedFixture.json("snapshot-sync-v1.json").object)
        let sync = SnapshotSync()
        func header(route: String = "gateway", phone: String = "phone", generation: UInt8 = 0) throws -> WorkspaceHeader {
            try WorkspaceHeader(workspaceId: "workspace", senderDeviceId: "gateway", recipientDeviceId: phone,
                senderKeyGeneration: 1, recipientKeyGeneration: 1, gatewayId: "gateway", routeId: route,
                requestId: "request", kind: "snapshot", operationClass: "read", expiresAt: 300, membershipRevision: 1,
                membershipHead: WorkspaceProtocol.encode(Data(repeating: generation, count: 32)))
        }
        let full = try XCTUnwrap(f.object("full")), patch = try XCTUnwrap(f.object("delta1"))
        func decode(_ frame: JSONObject, _ h: WorkspaceHeader? = nil) throws -> Data? {
            try sync.decode(frame, connection: "connection", header: h ?? header(), machine: "machine")
        }
        func summary(_ packet: JSONObject) throws -> String {
            let row = try XCTUnwrap(JSON.parse(XCTUnwrap(decode(packet))).object)
            return try XCTUnwrap(row.object("snapshot")).objects("sessions")[30].string("summary")
        }
        XCTAssertNil(try decode(patch))
        XCTAssertEqual(try summary(full), "initial")
        XCTAssertEqual(try summary(patch), "changed 🐈")
        XCTAssertEqual(try summary(XCTUnwrap(f.object("delta0"))), "first")
        XCTAssertNil(try decode(patch, header(route: "other")))
        XCTAssertNil(try decode(patch, header(phone: "other")))
        XCTAssertNil(try decode(patch, header(generation: 1)))
        XCTAssertThrowsError(try sync.decode(full, connection: "connection", header: header(), machine: "other"))
        XCTAssertEqual(WorkspaceProtocol.operationClass("snapshot_base_v1"), "read")
        for key in ["truncated", "outside", "zero", "literal", "overrun", "tooLong", "hash", "trailing"] {
            var broken = patch
            switch key {
            case "hash": broken["hash"] = .string(String(repeating: "0", count: 64))
            case "trailing": broken["zlib"] = .string(WorkspaceProtocol.encode(try WorkspaceProtocol.decode(patch.string("zlib")) + Data([0])))
            default: broken["zlib"] = f[key]
            }
            XCTAssertThrowsError(try decode(broken), key)
        }
        XCTAssertEqual(try summary(patch), "changed 🐈")
    }
}
