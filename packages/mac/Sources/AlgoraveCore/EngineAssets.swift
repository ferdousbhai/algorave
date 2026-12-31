import Darwin
import Foundation

public struct EngineResourcePaths: Equatable, Sendable {
    public let engineDir: URL
    public let manifestsDir: URL
    public let presetsFile: URL
    public let skillsDir: URL
    public let helperBinary: URL?

    public init(engineDir: URL, manifestsDir: URL, presetsFile: URL, skillsDir: URL, helperBinary: URL?) {
        self.engineDir = engineDir
        self.manifestsDir = manifestsDir
        self.presetsFile = presetsFile
        self.skillsDir = skillsDir
        self.helperBinary = helperBinary
    }

    public static func resolve(
        bundleResourceURL: URL? = Bundle.main.resourceURL,
        bundleURL: URL? = Bundle.main.bundleURL,
        environment: [String: String] = ProcessInfo.processInfo.environment,
        currentDirectory: URL = URL(fileURLWithPath: FileManager.default.currentDirectoryPath, isDirectory: true)
    ) -> EngineResourcePaths {
        let fm = FileManager.default

        func firstExisting(_ candidates: [URL], checkFile: String? = nil) -> URL? {
            for url in candidates {
                let probe = checkFile.map { url.appendingPathComponent($0) } ?? url
                if fm.fileExists(atPath: probe.path) {
                    return url
                }
            }
            return nil
        }

        // Candidate repository roots for `swift run` / `swift test` development checkouts.
        var repoRoots: [URL] = []
        for start in [currentDirectory.standardizedFileURL, URL(fileURLWithPath: #filePath).deletingLastPathComponent()] {
            var cursor = start
            for _ in 0..<6 {
                if !repoRoots.contains(cursor) {
                    repoRoots.append(cursor)
                }
                let parent = cursor.deletingLastPathComponent()
                if parent.path == cursor.path { break }
                cursor = parent
            }
        }

        var engineCandidates: [URL] = []
        if let override = environment["ALGORAVE_ENGINE_DIR"], !override.isEmpty {
            engineCandidates.append(URL(fileURLWithPath: override, isDirectory: true))
        }
        if let res = bundleResourceURL {
            engineCandidates.append(res.appendingPathComponent("engine", isDirectory: true))
        }
        for root in repoRoots {
            engineCandidates.append(root.appendingPathComponent("engine/dist", isDirectory: true))
        }

        var manifestCandidates: [URL] = []
        if let res = bundleResourceURL {
            manifestCandidates.append(res.appendingPathComponent("manifests", isDirectory: true))
        }
        for root in repoRoots {
            manifestCandidates.append(root.appendingPathComponent("data/manifests", isDirectory: true))
        }

        var presetCandidates: [URL] = []
        if let res = bundleResourceURL {
            presetCandidates.append(res.appendingPathComponent("presets.json"))
        }
        for root in repoRoots {
            presetCandidates.append(root.appendingPathComponent("data/presets.json"))
        }

        var skillsCandidates: [URL] = []
        if let res = bundleResourceURL {
            skillsCandidates.append(res.appendingPathComponent("skills", isDirectory: true))
        }
        for root in repoRoots {
            skillsCandidates.append(root.appendingPathComponent("skills/algorave/references", isDirectory: true))
        }

        var helperCandidates: [URL] = []
        if let override = environment["ALGORAVE_CLI_BIN"], !override.isEmpty {
            helperCandidates.append(URL(fileURLWithPath: override))
        }
        if let appBundle = bundleURL {
            helperCandidates.append(appBundle.appendingPathComponent("Contents/Helpers/algorave"))
        }
        for root in repoRoots {
            helperCandidates.append(root.appendingPathComponent("target/release/algorave"))
            helperCandidates.append(root.appendingPathComponent("target/debug/algorave"))
        }
        helperCandidates.append(URL(fileURLWithPath: "/opt/homebrew/bin/algorave"))
        helperCandidates.append(URL(fileURLWithPath: "/usr/local/bin/algorave"))
        if let home = environment["HOME"], !home.isEmpty {
            helperCandidates.append(URL(fileURLWithPath: home).appendingPathComponent(".local/bin/algorave"))
        }

        let engineDir = firstExisting(engineCandidates, checkFile: "engine.js")
            ?? engineCandidates.first
            ?? currentDirectory.appendingPathComponent("engine/dist", isDirectory: true)
        let manifestsDir = firstExisting(manifestCandidates, checkFile: "dirt.json")
            ?? manifestCandidates.first
            ?? currentDirectory.appendingPathComponent("data/manifests", isDirectory: true)
        let presetsFile = firstExisting(presetCandidates)
            ?? presetCandidates.first
            ?? currentDirectory.appendingPathComponent("data/presets.json")
        let skillsDir = firstExisting(skillsCandidates, checkFile: "genres.md")
            ?? skillsCandidates.first
            ?? currentDirectory.appendingPathComponent("skills/algorave/references", isDirectory: true)
        let helperBinary = helperCandidates.first { fm.isExecutableFile(atPath: $0.path) }

        return EngineResourcePaths(
            engineDir: engineDir,
            manifestsDir: manifestsDir,
            presetsFile: presetsFile,
            skillsDir: skillsDir,
            helperBinary: helperBinary
        )
    }

    public func loadPresetCatalog() -> PresetCatalog {
        guard let data = try? Data(contentsOf: presetsFile),
              let catalog = try? JSONDecoder().decode(PresetCatalog.self, from: data)
        else {
            return .empty
        }
        return catalog
    }
}

public enum SamplePathValidator {
    public static let dirtCommit = "c74fc80f8db8038f6a33648ffef5ac00a07ad402"
    public static let doughCommit = "9eacfc86ec4393e68a463ff52b01c19cfaa77f38"
    public static let drumMachinesCommit = "15eac73c5e878550f91d864a4863e014799403f1"
    public static let defaultUpstreamBase = "https://raw.githubusercontent.com"

    public struct ValidatedSample: Equatable, Sendable {
        public let pack: String
        public let segments: [String]
        public let upstreamURL: URL
        public let mime: String
    }

    public static func validate(
        requestPath: String,
        upstreamBase: String = defaultUpstreamBase
    ) -> Result<ValidatedSample, ControlError> {
        let clean = requestPath.split(whereSeparator: { $0 == "?" || $0 == "#" }).first.map(String.init) ?? "/"
        guard clean.hasPrefix("/samples/") else {
            return .failure(ControlError("Unknown asset path: \(clean)"))
        }
        let rest = String(clean.dropFirst("/samples/".count))
        guard let slash = rest.firstIndex(of: "/") else {
            return .failure(ControlError("Missing sample pack in \(clean)"))
        }
        let pack = String(rest[..<slash])
        let encodedRel = String(rest[rest.index(after: slash)...])
        guard let decodedRel = percentDecode(encodedRel) else {
            return .failure(ControlError("Invalid percent encoding in sample path"))
        }
        guard case .success(let segments) = sanitizeSegments(decodedRel) else {
            return .failure(ControlError("Unsafe sample path"))
        }

        let base = upstreamBase.hasSuffix("/") ? String(upstreamBase.dropLast()) : upstreamBase
        let prefix: String
        switch pack {
        case "dirt":
            prefix = "\(base)/tidalcycles/Dirt-Samples/\(dirtCommit)"
        case "machines":
            prefix = "\(base)/ritchse/tidal-drum-machines/\(drumMachinesCommit)/machines"
        case "piano":
            prefix = "\(base)/felixroos/dough-samples/\(doughCommit)/piano"
        default:
            return .failure(ControlError("Unknown sample pack: \(pack)"))
        }

        let encodedPath = segments.map(percentEncodeSegment).joined(separator: "/")
        guard let url = URL(string: "\(prefix)/\(encodedPath)") else {
            return .failure(ControlError("Invalid upstream sample URL"))
        }
        let last = segments.last ?? ""
        return .success(ValidatedSample(pack: pack, segments: segments, upstreamURL: url, mime: audioMime(for: last)))
    }

    public static func sanitizeSegments(_ rel: String) -> Result<[String], ControlError> {
        if rel.isEmpty || rel.count > 500 || rel.hasPrefix("/") || rel.contains("\\") {
            return .failure(ControlError("Unsafe sample path."))
        }
        var out: [String] = []
        for rawSeg in rel.split(separator: "/", omittingEmptySubsequences: false) {
            let seg = String(rawSeg)
            if seg.isEmpty || seg == "." || seg == ".." {
                return .failure(ControlError("Unsafe sample path segment."))
            }
            if seg.unicodeScalars.contains(where: { $0.value <= 0x1F || ($0.value >= 0x7F && $0.value <= 0x9F) }) {
                return .failure(ControlError("Unsafe control character in sample path."))
            }
            out.append(seg)
        }
        guard !out.isEmpty else {
            return .failure(ControlError("Empty sample path."))
        }
        return .success(out)
    }

    public static func audioMime(for filename: String) -> String {
        switch (filename as NSString).pathExtension.lowercased() {
        case "wav": return "audio/wav"
        case "mp3": return "audio/mpeg"
        case "flac": return "audio/flac"
        case "ogg", "oga": return "audio/ogg"
        case "m4a", "mp4": return "audio/mp4"
        case "json": return "application/json"
        default: return "application/octet-stream"
        }
    }

    private static func percentDecode(_ input: String) -> String? {
        let bytes = Array(input.utf8)
        var out: [UInt8] = []
        out.reserveCapacity(bytes.count)
        var i = 0
        while i < bytes.count {
            if bytes[i] == 0x25 { // '%'
                guard i + 2 < bytes.count,
                      let hi = hexVal(bytes[i + 1]),
                      let lo = hexVal(bytes[i + 2])
                else {
                    return nil
                }
                out.append((hi << 4) | lo)
                i += 3
            } else {
                out.append(bytes[i])
                i += 1
            }
        }
        return String(bytes: out, encoding: .utf8)
    }

    private static func hexVal(_ b: UInt8) -> UInt8? {
        switch b {
        case 0x30...0x39: return b - 0x30
        case 0x61...0x66: return b - 0x61 + 10
        case 0x41...0x46: return b - 0x41 + 10
        default: return nil
        }
    }

    private static func percentEncodeSegment(_ seg: String) -> String {
        var out = ""
        for b in seg.utf8 {
            let unreserved = (b >= 0x30 && b <= 0x39)
                || (b >= 0x41 && b <= 0x5A)
                || (b >= 0x61 && b <= 0x7A)
                || b == 0x2D || b == 0x5F || b == 0x2E || b == 0x7E
            if unreserved {
                out.append(Character(UnicodeScalar(b)))
            } else {
                out += String(format: "%%%02X", b)
            }
        }
        return out
    }
}

/// Loopback-only (`127.0.0.1:0`) HTTP/1.1 server hosting the exact shared Strudel `engine/`
/// bundle, commit-pinned sample manifests, and disk-cached audio samples for macOS `WKWebView`.
///
/// Serving over `http://127.0.0.1:<port>/` guarantees a W3C Secure Context (`window.isSecureContext`)
/// so `AudioContext.audioWorklet` loads `superdough-worklets.js` same-origin with zero errors.
public final class EngineAssetServer: @unchecked Sendable {
    public let port: UInt16
    public let originURL: URL
    public let indexURL: URL

    private let resources: EngineResourcePaths
    private let cacheRoot: URL
    private let offlineOnly: Bool
    private let upstreamBase: String
    private let listenFd: Int32
    private let stopLock = NSLock()
    private var stopped = false
    private let acceptQueue = DispatchQueue(label: "com.ferdousbhai.algorave.assets.accept", qos: .userInitiated)
    private let clientQueue = DispatchQueue(label: "com.ferdousbhai.algorave.assets.client", qos: .userInitiated, attributes: .concurrent)
    private let acceptDone = DispatchSemaphore(value: 0)
    private let maxSampleBytes = 16 * 1024 * 1024

    public init(
        resources: EngineResourcePaths,
        cacheRoot: URL? = nil,
        offlineOnly: Bool? = nil,
        upstreamBase: String = SamplePathValidator.defaultUpstreamBase
    ) throws {
        self.resources = resources
        self.upstreamBase = upstreamBase

        let env = ProcessInfo.processInfo.environment
        self.offlineOnly = offlineOnly ?? (env["ALGORAVE_OFFLINE_SAMPLES"] == "1")
        if let explicitCache = cacheRoot {
            self.cacheRoot = explicitCache
        } else if let xdgCache = env["XDG_CACHE_HOME"], xdgCache.hasPrefix("/") {
            self.cacheRoot = URL(fileURLWithPath: xdgCache, isDirectory: true)
                .appendingPathComponent("algorave/samples", isDirectory: true)
        } else {
            let home = env["HOME"].flatMap { $0.isEmpty ? nil : $0 } ?? NSHomeDirectory()
            self.cacheRoot = URL(fileURLWithPath: home, isDirectory: true)
                .appendingPathComponent(".cache/algorave/samples", isDirectory: true)
        }

        let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else {
            throw ControlError("asset server socket() failed: errno \(errno)")
        }
        var one: Int32 = 1
        _ = Darwin.setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, socklen_t(MemoryLayout<Int32>.size))
        _ = Darwin.setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))

        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = 0
        addr.sin_addr = in_addr(s_addr: INADDR_LOOPBACK.bigEndian)

        let bindRc = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.bind(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard bindRc == 0 else {
            let err = errno
            Darwin.close(fd)
            throw ControlError("asset server bind() failed: errno \(err)")
        }
        guard Darwin.listen(fd, 32) == 0 else {
            let err = errno
            Darwin.close(fd)
            throw ControlError("asset server listen() failed: errno \(err)")
        }

        var boundAddr = sockaddr_in()
        var boundLen = socklen_t(MemoryLayout<sockaddr_in>.size)
        let nameRc = withUnsafeMutablePointer(to: &boundAddr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.getsockname(fd, sockPtr, &boundLen)
            }
        }
        guard nameRc == 0 else {
            let err = errno
            Darwin.close(fd)
            throw ControlError("asset server getsockname() failed: errno \(err)")
        }

        self.listenFd = fd
        self.port = UInt16(bigEndian: boundAddr.sin_port)
        self.originURL = URL(string: "http://127.0.0.1:\(self.port)")!
        self.indexURL = URL(string: "http://127.0.0.1:\(self.port)/index.html")!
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

    public func stop() {
        stopLock.lock()
        if stopped {
            stopLock.unlock()
            return
        }
        stopped = true
        stopLock.unlock()

        _ = Self.wakeLoopback(port: port)
        Darwin.shutdown(listenFd, SHUT_RDWR)
        Darwin.close(listenFd)
        _ = acceptDone.wait(timeout: .now() + .milliseconds(300))
    }

    private static func wakeLoopback(port: UInt16) -> Bool {
        let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { return false }
        defer { Darwin.close(fd) }
        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = port.bigEndian
        addr.sin_addr = in_addr(s_addr: INADDR_LOOPBACK.bigEndian)
        let rc = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
                Darwin.connect(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        return rc == 0
    }

    private func startAcceptLoop() {
        acceptQueue.async { [weak self] in
            guard let self else { return }
            defer { self.acceptDone.signal() }
            while !self.isStopped() {
                var clientAddr = sockaddr_in()
                var clientLen = socklen_t(MemoryLayout<sockaddr_in>.size)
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
                self.clientQueue.async {
                    self.handleHTTPClient(fd: clientFd)
                }
            }
        }
    }

    private func handleHTTPClient(fd: Int32) {
        defer { Darwin.close(fd) }
        var one: Int32 = 1
        _ = Darwin.setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
        var tv = timeval(tv_sec: 10, tv_usec: 0)
        _ = Darwin.setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
        _ = Darwin.setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))

        guard let reqLine = readRequestLine(fd: fd) else { return }
        let parts = reqLine.split(separator: " ", omittingEmptySubsequences: true)
        guard parts.count >= 2 else {
            sendHTTP(fd: fd, status: 400, reason: "Bad Request", mime: "text/plain", body: Data("Bad Request".utf8), headOnly: false)
            return
        }
        let method = String(parts[0])
        let rawTarget = String(parts[1])
        guard method == "GET" || method == "HEAD" else {
            sendHTTP(fd: fd, status: 405, reason: "Method Not Allowed", mime: "text/plain", body: Data("Method Not Allowed".utf8), headOnly: false)
            return
        }
        let headOnly = (method == "HEAD")

        switch resolveAsset(rawTarget) {
        case .success(let asset):
            sendHTTP(fd: fd, status: 200, reason: "OK", mime: asset.mime, body: asset.data, headOnly: headOnly)
        case .failure(let err):
            let status = err.message.contains("Unsafe") ? 403 : 404
            let reason = status == 403 ? "Forbidden" : "Not Found"
            sendHTTP(fd: fd, status: status, reason: reason, mime: "text/plain; charset=utf-8", body: Data(err.message.utf8), headOnly: headOnly)
        }
    }

    public func resolveAsset(_ rawPath: String) -> Result<(data: Data, mime: String), ControlError> {
        let path = rawPath.split(whereSeparator: { $0 == "?" || $0 == "#" }).first.map(String.init) ?? "/"
        switch path {
        case "/", "/index.html":
            return readFile(resources.engineDir.appendingPathComponent("index.html"), mime: "text/html; charset=utf-8")
        case "/engine.js":
            return readFile(resources.engineDir.appendingPathComponent("engine.js"), mime: "text/javascript; charset=utf-8")
        case "/superdough-worklets.js":
            return readFile(resources.engineDir.appendingPathComponent("superdough-worklets.js"), mime: "text/javascript; charset=utf-8")
        case "/samples/manifests/dirt.json":
            return readFile(resources.manifestsDir.appendingPathComponent("dirt.json"), mime: "application/json")
        case "/samples/manifests/machines.json":
            return readFile(resources.manifestsDir.appendingPathComponent("machines.json"), mime: "application/json")
        case "/samples/manifests/piano.json":
            return readFile(resources.manifestsDir.appendingPathComponent("piano.json"), mime: "application/json")
        case "/samples/manifests/aliases.json":
            return readFile(resources.manifestsDir.appendingPathComponent("aliases.json"), mime: "application/json")
        default:
            return resolveSample(path)
        }
    }

    private func readFile(_ url: URL, mime: String) -> Result<(data: Data, mime: String), ControlError> {
        guard let data = try? Data(contentsOf: url) else {
            return .failure(ControlError("Missing asset: \(url.lastPathComponent)"))
        }
        return .success((data, mime))
    }

    private func resolveSample(_ path: String) -> Result<(data: Data, mime: String), ControlError> {
        let validated: SamplePathValidator.ValidatedSample
        switch SamplePathValidator.validate(requestPath: path, upstreamBase: upstreamBase) {
        case .success(let v): validated = v
        case .failure(let err): return .failure(err)
        }

        var cacheURL = cacheRoot.appendingPathComponent(validated.pack, isDirectory: true)
        for seg in validated.segments {
            cacheURL.appendPathComponent(seg)
        }
        if let cached = try? Data(contentsOf: cacheURL), !cached.isEmpty {
            return .success((cached, validated.mime))
        }
        if offlineOnly {
            return .failure(ControlError("Sample not cached locally (offline mode): \(validated.pack)"))
        }

        let sem = DispatchSemaphore(value: 0)
        var fetched: Result<Data, ControlError> = .failure(ControlError("Sample fetch timed out"))
        var request = URLRequest(url: validated.upstreamURL, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 20)
        request.httpMethod = "GET"
        let task = URLSession.shared.dataTask(with: request) { [maxSampleBytes] data, response, error in
            defer { sem.signal() }
            if let error {
                fetched = .failure(ControlError("Failed fetching sample: \(error.localizedDescription)"))
                return
            }
            guard let http = response as? HTTPURLResponse, http.statusCode == 200, let data else {
                let status = (response as? HTTPURLResponse)?.statusCode ?? 0
                fetched = .failure(ControlError("Upstream returned HTTP \(status)"))
                return
            }
            if data.count > maxSampleBytes {
                fetched = .failure(ControlError("Sample exceeds size limit."))
                return
            }
            fetched = .success(data)
        }
        task.resume()
        _ = sem.wait(timeout: .now() + .seconds(22))

        switch fetched {
        case .success(let data):
            try? StudioStore.atomicWrite(data: data, to: cacheURL)
            return .success((data, validated.mime))
        case .failure(let err):
            return .failure(err)
        }
    }

    private func readRequestLine(fd: Int32) -> String? {
        var headerBytes = Data()
        var buf = [UInt8](repeating: 0, count: 1024)
        while headerBytes.count < 16_384 {
            let n = Darwin.read(fd, &buf, buf.count)
            if n < 0 {
                if errno == EINTR { continue }
                return nil
            }
            if n == 0 { break }
            headerBytes.append(buf, count: n)
            if headerBytes.range(of: Data([0x0D, 0x0A, 0x0D, 0x0A])) != nil ||
                headerBytes.range(of: Data([0x0A, 0x0A])) != nil
            {
                break
            }
        }
        guard let head = String(data: headerBytes, encoding: .utf8) else { return nil }
        return head.components(separatedBy: "\r\n").first ?? head.components(separatedBy: "\n").first
    }

    private func sendHTTP(fd: Int32, status: Int, reason: String, mime: String, body: Data, headOnly: Bool) {
        let head = "HTTP/1.1 \(status) \(reason)\r\n"
            + "Content-Type: \(mime)\r\n"
            + "Content-Length: \(body.count)\r\n"
            + "Connection: close\r\n\r\n"
        var payload = Data(head.utf8)
        if !headOnly {
            payload.append(body)
        }
        payload.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return }
            var sent = 0
            while sent < raw.count {
                let n = Darwin.write(fd, base.advanced(by: sent), raw.count - sent)
                if n <= 0 {
                    if n < 0 && errno == EINTR { continue }
                    break
                }
                sent += n
            }
        }
    }
}
