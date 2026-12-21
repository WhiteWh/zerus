import CryptoKit
import Foundation
import Synchronization
import zlib

/// Only independently decodable, authenticated full frames can be patch sources.
final class SnapshotSync: Sendable {
    static let field = "snapshot_sync_v1"
    private static let limit = 1024 * 1024

    private struct Key: Hashable {
        let connection, workspace, head, gateway, route, recipient, machine: String
    }
    private struct Base {
        let key: Key
        let hash: String
        let bytes: Data
    }
    private let bases = Mutex<[Base]>([])

    func decode(_ frame: JSONObject, connection: String, header: WorkspaceHeader, machine: String) throws -> Data? {
        try WorkspaceProtocol.fields(frame, ["machine_id", "base", "hash", "zlib"])
        try WorkspaceProtocol.identifier(machine)
        let hash = try WorkspaceProtocol.string(frame, "hash")
        guard try WorkspaceProtocol.string(frame, "machine_id") == machine, Self.valid(hash) else { throw Self.invalid }
        let key = Key(connection: connection, workspace: header.workspaceId, head: header.membershipHead,
                      gateway: header.gatewayId, route: header.routeId, recipient: header.recipientDeviceId, machine: machine)
        var source: Data?
        if frame["base"]?.isNull != true {
            let expected = try WorkspaceProtocol.string(frame, "base")
            guard Self.valid(expected) else { throw Self.invalid }
            source = bases.withLock { $0.first { $0.key == key && $0.hash == expected }?.bytes }
            guard source != nil else { return nil }
        }
        let packed = try WorkspaceProtocol.decode(WorkspaceProtocol.string(frame, "zlib"), max: Self.limit)
        let data = try Self.inflate(packed)
        let bytes = try source.map { try Self.patch(data, base: $0) } ?? data
        guard SHA256.hash(data: bytes).map({ String(format: "%02x", $0) }).joined() == hash else { throw Self.invalid }
        if source == nil {
            bases.withLock { frames in
                frames.removeAll { $0.key == key }
                if frames.count >= 16 { frames.removeFirst() }
                frames.append(Base(key: key, hash: hash, bytes: bytes))
            }
        }
        return bytes
    }

    private static var invalid: ZerusError { .invalid("Invalid compressed computer snapshot.") }

    private static func valid(_ hash: String) -> Bool {
        hash.utf8.count == 64 && hash.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
    }

    private static func inflate(_ source: Data) throws -> Data {
        guard !source.isEmpty else { throw invalid }
        var result = Data(count: limit)
        var size = uLongf(limit), consumed = uLong(source.count)
        let status = result.withUnsafeMutableBytes { output in
            source.withUnsafeBytes { input in
                uncompress2(output.bindMemory(to: Bytef.self).baseAddress, &size,
                            input.bindMemory(to: Bytef.self).baseAddress, &consumed)
            }
        }
        guard status == Z_OK, consumed == source.count else { throw invalid }
        result.count = Int(size)
        return result
    }

    private static func patch(_ input: Data, base: Data) throws -> Data {
        var result = Data(), cursor = 0, records = 0
        func word() -> Int {
            defer { cursor += 4 }
            return Int(UInt32(bigEndian: input.withUnsafeBytes { $0.loadUnaligned(fromByteOffset: cursor, as: UInt32.self) }))
        }
        while cursor < input.count {
            records += 1
            guard input.count - cursor >= 8, records <= 16385 else { throw invalid }
            let offset = word(), length = word()
            guard length > 0, length <= limit - result.count else { throw invalid }
            if offset == Int(UInt32.max) {
                guard length <= input.count - cursor else { throw invalid }
                result.append(input[cursor..<(cursor + length)])
                cursor += length
            } else {
                guard length <= base.count - offset else { throw invalid }
                result.append(base[offset..<(offset + length)])
            }
        }
        return result
    }
}
