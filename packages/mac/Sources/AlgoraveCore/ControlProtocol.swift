import Darwin
import Foundation

public struct ControlError: Error, LocalizedError, Equatable, Sendable {
    public let message: String

    public init(_ message: String) {
        self.message = message
    }

    public var errorDescription: String? { message }
}

/// Cross-platform Unix socket path resolution matching Rust `src/control.rs::resolve_socket_path`
/// byte-for-byte across Finder, LaunchAgents, Terminal, and Ghost E2B:
/// 1. `ALGORAVE_SOCKET` (trimmed, non-empty)
/// 2. `$XDG_RUNTIME_DIR/algorave/control.sock` (when absolute)
/// 3. `<temp_dir>/algorave-<uid>/control.sock` (`$TMPDIR`, else `_CS_DARWIN_USER_TEMP_DIR`, else `/tmp`)
public enum ControlSocketPath {
    public static func defaultPath(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        uid: uid_t = Darwin.getuid()
    ) -> String {
        let explicit = environment["ALGORAVE_SOCKET"]
        let runtime = environment["XDG_RUNTIME_DIR"].flatMap { $0.hasPrefix("/") ? $0 : nil }
        let tempBase = platformTempDir(environment: environment)
        return resolve(explicit: explicit, runtimeDir: runtime, tempDir: tempBase, uid: uid)
    }

    public static func resolve(
        explicit: String?,
        runtimeDir: String?,
        tempDir: String,
        uid: uid_t
    ) -> String {
        if let raw = explicit?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty {
            return raw
        }
        if let rt = runtimeDir, rt.hasPrefix("/") {
            let base = normalizeBase(rt)
            return (base == "/" ? "" : base) + "/algorave/control.sock"
        }
        let base = normalizeBase(tempDir)
        return (base == "/" ? "" : base) + "/algorave-\(uid)/control.sock"
    }

    public static func normalizeBase(_ path: String) -> String {
        var s = path
        while s.count > 1 && s.hasSuffix("/") {
            s.removeLast()
        }
        return s.isEmpty ? "/" : s
    }

    public static func platformTempDir(environment: [String: String] = ProcessInfo.processInfo.environment) -> String {
        if let tmp = environment["TMPDIR"], tmp.hasPrefix("/") {
            return normalizeBase(tmp)
        }
        if let darwin = darwinUserTempDir() {
            return normalizeBase(darwin)
        }
        return "/tmp"
    }

    private static func darwinUserTempDir() -> String? {
        var buf = [CChar](repeating: 0, count: Int(PATH_MAX))
        let len = Darwin.confstr(_CS_DARWIN_USER_TEMP_DIR, &buf, buf.count)
        guard len > 0 && len <= buf.count else { return nil }
        let str = String(cString: buf)
        return str.hasPrefix("/") ? str : nil
    }
}

public enum ControlCommand: Equatable, Sendable {
    case state
    case validate(code: String)
    case play(code: String, title: String?, transition: TransitionStyle, cycles: Int?)
    case sleep(bars: Int?, seconds: Double?, note: String)
    case stop
}

public enum ControlFraming {
    public static func parseCommand(from lineData: Data) -> Result<ControlCommand, ControlError> {
        guard let obj = try? JSONSerialization.jsonObject(with: lineData) as? [String: Any] else {
            return .failure(ControlError("invalid JSON request"))
        }
        return parseCommand(from: obj)
    }

    public static func parseCommand(from req: [String: Any]) -> Result<ControlCommand, ControlError> {
        let cmd = (req["cmd"] as? String) ?? ""
        switch cmd {
        case "state":
            return .success(.state)
        case "validate":
            guard let raw = req["code"] as? String else {
                return .failure(ControlError("validate requires non-empty `code`"))
            }
            let code = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !code.isEmpty else {
                return .failure(ControlError("validate requires non-empty `code`"))
            }
            return .success(.validate(code: code))
        case "play":
            guard let raw = req["code"] as? String else {
                return .failure(ControlError("play requires non-empty `code`"))
            }
            let code = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !code.isEmpty else {
                return .failure(ControlError("play requires non-empty `code`"))
            }
            let title = (req["title"] as? String)
                .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                .flatMap { $0.isEmpty ? nil : $0 }
            let transition = TransitionStyle.parse(req["transition"] as? String)
            let cycles: Int?
            switch parseOptionalPositiveInt(req, field: "cycles") {
            case .success(let c): cycles = c
            case .failure(let err): return .failure(err)
            }
            return .success(.play(code: code, title: title, transition: transition, cycles: cycles))
        case "sleep":
            let bars: Int?
            switch parseOptionalPositiveInt(req, field: "bars") {
            case .success(let b): bars = b
            case .failure(let err): return .failure(err)
            }
            let seconds: Double?
            switch parseOptionalPositiveDouble(req, field: "seconds") {
            case .success(let s): seconds = s
            case .failure(let err): return .failure(err)
            }
            let note = (req["note"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            return .success(.sleep(bars: bars, seconds: seconds, note: note))
        case "stop":
            return .success(.stop)
        default:
            return .failure(ControlError("unknown control command \"\(cmd)\""))
        }
    }

    public static func encodeReply(ok: Bool, result: [String: Any]? = nil, error: String? = nil) -> Data {
        var envelope: [String: Any] = ["ok": ok]
        if ok {
            envelope["result"] = result ?? [:]
        } else {
            envelope["error"] = error ?? "studio request failed"
        }
        guard var data = try? JSONSerialization.data(withJSONObject: envelope, options: []) else {
            return Data("{\"ok\":false,\"error\":\"failed to encode JSON reply\"}\n".utf8)
        }
        data.append(0x0A)
        return data
    }

    public static func encodeRequest(_ payload: [String: Any]) throws -> Data {
        var data = try JSONSerialization.data(withJSONObject: payload, options: [])
        data.append(0x0A)
        return data
    }

    public static func decodeReply(_ lineData: Data) -> Result<[String: Any], ControlError> {
        guard let obj = try? JSONSerialization.jsonObject(with: lineData) as? [String: Any] else {
            return .failure(ControlError("invalid studio JSON reply"))
        }
        if let ok = obj["ok"] as? Bool, ok {
            let res = (obj["result"] as? [String: Any]) ?? [:]
            return .success(res)
        }
        let msg = (obj["error"] as? String) ?? "studio request failed"
        return .failure(ControlError(msg))
    }

    private static func parseOptionalPositiveInt(_ req: [String: Any], field: String) -> Result<Int?, ControlError> {
        guard let raw = req[field], !(raw is NSNull) else {
            return .success(nil)
        }
        if let num = raw as? NSNumber {
            // Reject booleans masquerading as NSNumber.
            if CFGetTypeID(num) == CFBooleanGetTypeID() {
                return .failure(ControlError("\(field) must be a positive integer (>= 1)"))
            }
            let d = num.doubleValue
            if d.isFinite && floor(d) == d && d >= 1 && d <= Double(UInt32.max) {
                return .success(Int(d))
            }
        }
        return .failure(ControlError("\(field) must be a positive integer (>= 1)"))
    }

    private static func parseOptionalPositiveDouble(_ req: [String: Any], field: String) -> Result<Double?, ControlError> {
        guard let raw = req[field], !(raw is NSNull) else {
            return .success(nil)
        }
        if let num = raw as? NSNumber {
            if CFGetTypeID(num) == CFBooleanGetTypeID() {
                return .failure(ControlError("\(field) must be a positive finite number"))
            }
            let d = num.doubleValue
            if d.isFinite && d > 0 {
                return .success(d)
            }
        }
        return .failure(ControlError("\(field) must be a positive finite number"))
    }
}

private func makeUnixAddr(path: String) throws -> sockaddr_un {
    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let pathBytes = Array(path.utf8)
    let capacity = MemoryLayout.size(ofValue: addr.sun_path)
    guard pathBytes.count < capacity else {
        throw ControlError("control socket path exceeds macOS sun_path limit (\(capacity - 1) bytes): \(path)")
    }
    addr.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
    withUnsafeMutableBytes(of: &addr.sun_path) { buf in
        buf.initializeMemory(as: UInt8.self, repeating: 0)
        for (idx, byte) in pathBytes.enumerated() {
            buf[idx] = byte
        }
    }
    return addr
}

private func setNoSigPipe(_ fd: Int32) {
    var one: Int32 = 1
    _ = Darwin.setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
}

private func setSocketTimeout(_ fd: Int32, option: Int32, seconds: Double?) {
    var tv = timeval()
    if let secs = seconds, secs.isFinite, secs > 0 {
        tv.tv_sec = Int(secs)
        tv.tv_usec = Int32((secs - floor(secs)) * 1_000_000)
    }
    _ = Darwin.setsockopt(fd, SOL_SOCKET, option, &tv, socklen_t(MemoryLayout<timeval>.size))
}

private func writeAll(fd: Int32, data: Data) -> Bool {
    data.withUnsafeBytes { raw in
        guard let base = raw.baseAddress else { return true }
        var sent = 0
        while sent < raw.count {
            let n = Darwin.write(fd, base.advanced(by: sent), raw.count - sent)
            if n < 0 {
                if errno == EINTR { continue }
                return false
            }
            if n == 0 { return false }
            sent += n
        }
        return true
    }
}

private func readLineBounded(fd: Int32, maxBytes: Int) -> Data? {
    var out = Data()
    var byte: UInt8 = 0
    while out.count < maxBytes {
        let n = Darwin.read(fd, &byte, 1)
        if n < 0 {
            if errno == EINTR { continue }
            return nil
        }
        if n == 0 {
            return out.isEmpty ? nil : out
        }
        if byte == 0x0A {
            return out
        }
        out.append(byte)
    }
    return nil
}

/// Owner-only Unix domain socket bridge speaking the exact newline-delimited JSON protocol
/// as Rust `src/control.rs::ControlServer`.
public final class ControlSocketServer: @unchecked Sendable {
    public typealias Handler = @Sendable (ControlCommand) -> Result<[String: Any], ControlError>

    public let path: String
    private let listenFd: Int32
    private let handler: Handler
    private let stopLock = NSLock()
    private var stopped = false
    private let acceptQueue = DispatchQueue(label: "com.ferdousbhai.algorave.control.accept", qos: .userInitiated)
    private let clientQueue = DispatchQueue(label: "com.ferdousbhai.algorave.control.client", qos: .userInitiated, attributes: .concurrent)
    private let acceptDone = DispatchSemaphore(value: 0)

    public init(path: String, handler: @escaping Handler) throws {
        self.path = path
        self.handler = handler

        let parent = (path as NSString).deletingLastPathComponent
        if !parent.isEmpty {
            try FileManager.default.createDirectory(
                atPath: parent,
                withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700]
            )
            _ = Darwin.chmod(parent, 0o700)
        }

        var existing = stat()
        if Darwin.lstat(path, &existing) == 0 {
            guard (existing.st_mode & mode_t(S_IFMT)) == mode_t(S_IFSOCK) else {
                throw ControlError("refusing to replace non-socket path \(path)")
            }
            if ControlSocketClient.isRunning(socketPath: path) {
                throw ControlError("another Algorave studio is already listening on \(path)")
            }
            _ = Darwin.unlink(path)
        }

        let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else {
            throw ControlError("socket() failed: errno \(errno)")
        }
        setNoSigPipe(fd)

        var addr = try makeUnixAddr(path: path)
        let bindRes = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.bind(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard bindRes == 0 else {
            let err = errno
            Darwin.close(fd)
            throw ControlError("bind(\(path)) failed: errno \(err)")
        }
        guard Darwin.chmod(path, 0o600) == 0 else {
            let err = errno
            Darwin.close(fd)
            _ = Darwin.unlink(path)
            throw ControlError("chmod(\(path)) failed: errno \(err)")
        }

        guard Darwin.listen(fd, 16) == 0 else {
            let err = errno
            Darwin.close(fd)
            _ = Darwin.unlink(path)
            throw ControlError("listen(\(path)) failed: errno \(err)")
        }

        self.listenFd = fd
        startAcceptLoop()
    }

    deinit {
        stop()
    }

    private func isStopped() -> Bool {
        stopLock.lock()
        defer { stopLock.unlock() }
        return stopped
    }

    private func startAcceptLoop() {
        acceptQueue.async { [weak self] in
            guard let self else { return }
            defer { self.acceptDone.signal() }
            while !self.isStopped() {
                var clientAddr = sockaddr_un()
                var clientLen = socklen_t(MemoryLayout<sockaddr_un>.size)
                let clientFd = withUnsafeMutablePointer(to: &clientAddr) { ptr in
                    ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                        Darwin.accept(self.listenFd, sockPtr, &clientLen)
                    }
                }
                if clientFd < 0 {
                    if errno == EINTR { continue }
                    break
                }
                if self.isStopped() {
                    Darwin.close(clientFd)
                    break
                }
                let handler = self.handler
                self.clientQueue.async {
                    Self.handleClient(fd: clientFd, handler: handler)
                }
            }
        }
    }

    private static func handleClient(fd: Int32, handler: Handler) {
        defer { Darwin.close(fd) }
        setNoSigPipe(fd)
        setSocketTimeout(fd, option: SO_RCVTIMEO, seconds: 5.0)
        setSocketTimeout(fd, option: SO_SNDTIMEO, seconds: 10.0)

        guard let line = readLineBounded(fd: fd, maxBytes: 4 * 1024 * 1024) else {
            return
        }
        let reply: Data
        switch ControlFraming.parseCommand(from: line) {
        case .success(let command):
            switch handler(command) {
            case .success(let result):
                reply = ControlFraming.encodeReply(ok: true, result: result)
            case .failure(let err):
                reply = ControlFraming.encodeReply(ok: false, error: err.message)
            }
        case .failure(let err):
            reply = ControlFraming.encodeReply(ok: false, error: err.message)
        }
        _ = writeAll(fd: fd, data: reply)
    }

    public func stop() {
        stopLock.lock()
        if stopped {
            stopLock.unlock()
            return
        }
        stopped = true
        stopLock.unlock()

        // Self-connect wakes the blocking accept() immediately before closing and unlinking.
        let woke = Self.selfConnect(path: path)
        Darwin.shutdown(listenFd, SHUT_RDWR)
        Darwin.close(listenFd)
        if woke {
            _ = acceptDone.wait(timeout: .now() + .milliseconds(300))
        }
        _ = Darwin.unlink(path)
    }

    private static func selfConnect(path: String) -> Bool {
        guard var addr = try? makeUnixAddr(path: path) else { return false }
        let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { return false }
        defer { Darwin.close(fd) }
        let rc = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.connect(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        return rc == 0
    }
}

public enum ControlSocketClient {
    public static func isRunning(socketPath: String) -> Bool {
        guard var addr = try? makeUnixAddr(path: socketPath) else { return false }
        let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { return false }
        defer { Darwin.close(fd) }
        let rc = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.connect(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        return rc == 0
    }

    public static func send(
        socketPath: String,
        request: [String: Any],
        timeoutSeconds: Double? = 20.0
    ) -> Result<[String: Any], ControlError> {
        let addr: sockaddr_un
        do {
            addr = try makeUnixAddr(path: socketPath)
        } catch let err as ControlError {
            return .failure(err)
        } catch {
            return .failure(ControlError(error.localizedDescription))
        }

        let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else {
            return .failure(ControlError("failed to create Unix socket"))
        }
        defer { Darwin.close(fd) }
        setNoSigPipe(fd)
        setSocketTimeout(fd, option: SO_RCVTIMEO, seconds: timeoutSeconds)
        setSocketTimeout(fd, option: SO_SNDTIMEO, seconds: 5.0)

        var mutableAddr = addr
        let rc = withUnsafePointer(to: &mutableAddr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.connect(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard rc == 0 else {
            return .failure(ControlError("studio window is not running (nothing played/changed). Try: algorave open && sleep 1 && algorave status"))
        }

        guard let encoded = try? ControlFraming.encodeRequest(request) else {
            return .failure(ControlError("failed to encode control request"))
        }
        guard writeAll(fd: fd, data: encoded) else {
            return .failure(ControlError("failed writing to studio socket"))
        }
        guard let line = readLineBounded(fd: fd, maxBytes: 4 * 1024 * 1024) else {
            return .failure(ControlError("studio closed the control connection before replying"))
        }
        return ControlFraming.decodeReply(line)
    }
}
