import Darwin
import Foundation

public enum PlaybackState: String, Codable, Equatable, Sendable {
    case stopped
    case loading
    case playing
    case transitioning
    case error

    public var isActive: Bool {
        switch self {
        case .loading, .playing, .transitioning:
            return true
        case .stopped, .error:
            return false
        }
    }

    public var badgeLabel: String {
        switch self {
        case .playing: return "LIVE"
        case .transitioning: return "CROSSFADING"
        case .loading: return "LOADING"
        case .error: return "ERROR"
        case .stopped: return "STOPPED"
        }
    }
}

public enum TransitionStyle: String, Codable, Equatable, Sendable {
    case blend
    case handoff
    case cut

    public static func parse(_ raw: String?) -> TransitionStyle {
        switch raw?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "handoff": return .handoff
        case "cut": return .cut
        default: return .blend
        }
    }
}

public enum DjBackend: String, Codable, Equatable, CaseIterable, Sendable {
    case auto
    case local
    case cloud

    public var displayTitle: String {
        switch self {
        case .auto: return "Auto"
        case .local: return "Local AI"
        case .cloud: return "Cloud agent"
        }
    }
}

public struct VibeSuggestion: Codable, Equatable, Identifiable, Sendable {
    public let id: String
    public let title: String
    public let subtitle: String
    public let bpm: Int
    public let tag: String
    public let prompt: String
}

public struct PresetPattern: Codable, Equatable, Identifiable, Sendable {
    public let id: String
    public let title: String
    public let mood: String
    public let bpm: Int
    public let code: String
}

public struct PresetCatalog: Codable, Equatable, Sendable {
    public let vibes: [VibeSuggestion]
    public let patterns: [PresetPattern]

    public static let empty = PresetCatalog(vibes: [], patterns: [])
}

public struct LiveNudge: Identifiable, Equatable, Sendable {
    public let id: String
    public let label: String
    public let prompt: String

    public static let all: [LiveNudge] = [
        LiveNudge(
            id: "evolve",
            label: "Evolve",
            prompt: "Smoothly evolve the current pattern into a fresh next variation keeping the same tempo and groove."
        ),
        LiveNudge(
            id: "build-up",
            label: "Build Up",
            prompt: "Raise the energy: open the filters, add tension or a riser, and push toward a peak drop while keeping the same tempo."
        ),
        LiveNudge(
            id: "drop",
            label: "Drop",
            prompt: "Hit a high-energy peak drop right now with full punchy drums, driving bass, and a standout hook (use transition: \"cut\" or short 2-cycle blend)."
        ),
        LiveNudge(
            id: "breakdown",
            label: "Breakdown",
            prompt: "Drop into an atmospheric breakdown: pull back the kick, widen the reverb and delay trails, and let the chords or motif breathe."
        ),
        LiveNudge(
            id: "more-acid",
            label: "More Acid",
            prompt: "Weave a squelching high-resonance TB-303 ladder-filter acid bassline into the current groove."
        ),
        LiveNudge(
            id: "half-time",
            label: "Half-Time",
            prompt: "Shift the groove into a heavy half-time pocket with deep sub bass and sparse swung percussion."
        ),
        LiveNudge(
            id: "ambient-out",
            label: "Ambient Out",
            prompt: "Melt the drums away and transition smoothly into a lush, expressive ambient piano and pluck drift."
        ),
    ]
}

public struct SavedPattern: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var title: String
    public var code: String
    public var updatedAt: UInt64

    enum CodingKeys: String, CodingKey {
        case id, title, code
        case updatedAt = "updated_at"
    }

    public init(id: String, title: String, code: String, updatedAt: UInt64) {
        self.id = id
        self.title = title
        self.code = code
        self.updatedAt = updatedAt
    }
}

public struct AmbientSettings: Codable, Equatable, Sendable {
    public var rain: Double
    public var brown: Double
    public var pink: Double
    public var white: Double

    public init(rain: Double = 0, brown: Double = 0, pink: Double = 0, white: Double = 0) {
        self.rain = rain
        self.brown = brown
        self.pink = pink
        self.white = white
    }
}

public struct StudioPrefs: Codable, Equatable, Sendable {
    public var autoEvolve: Bool
    public var djBackend: DjBackend
    public var masterGain: Double
    public var ambient: AmbientSettings
    public var lastTitle: String
    public var lastCode: String
    public var lastVibe: String

    enum CodingKeys: String, CodingKey {
        case autoEvolve = "auto_evolve"
        case djBackend = "dj_backend"
        case masterGain = "master_gain"
        case ambient
        case lastTitle = "last_title"
        case lastCode = "last_code"
        case lastVibe = "last_vibe"
    }

    public init(
        autoEvolve: Bool = true,
        djBackend: DjBackend = .auto,
        masterGain: Double = 0.9,
        ambient: AmbientSettings = AmbientSettings(),
        lastTitle: String = "",
        lastCode: String = "",
        lastVibe: String = ""
    ) {
        self.autoEvolve = autoEvolve
        self.djBackend = djBackend
        self.masterGain = masterGain
        self.ambient = ambient
        self.lastTitle = lastTitle
        self.lastCode = lastCode
        self.lastVibe = lastVibe
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.autoEvolve = try c.decodeIfPresent(Bool.self, forKey: .autoEvolve) ?? true
        self.djBackend = try c.decodeIfPresent(DjBackend.self, forKey: .djBackend) ?? .auto
        self.masterGain = try c.decodeIfPresent(Double.self, forKey: .masterGain) ?? 0.9
        self.ambient = try c.decodeIfPresent(AmbientSettings.self, forKey: .ambient) ?? AmbientSettings()
        self.lastTitle = try c.decodeIfPresent(String.self, forKey: .lastTitle) ?? ""
        self.lastCode = try c.decodeIfPresent(String.self, forKey: .lastCode) ?? ""
        self.lastVibe = try c.decodeIfPresent(String.self, forKey: .lastVibe) ?? ""
    }
}

public struct AudioFrame: Equatable, Sendable {
    public let spectrum: [UInt8]
    public let waveform: [UInt8]
    public let cycle: Double
    public let ranges: [(Int, Int)]

    public init(spectrum: [UInt8], waveform: [UInt8], cycle: Double, ranges: [(Int, Int)]) {
        self.spectrum = spectrum
        self.waveform = waveform
        self.cycle = cycle
        self.ranges = ranges
    }

    public static func == (lhs: AudioFrame, rhs: AudioFrame) -> Bool {
        lhs.spectrum == rhs.spectrum &&
            lhs.waveform == rhs.waveform &&
            lhs.cycle == rhs.cycle &&
            lhs.ranges.count == rhs.ranges.count &&
            zip(lhs.ranges, rhs.ranges).allSatisfy { $0.0 == $1.0 && $0.1 == $1.1 }
    }
}

public struct SkillGuide: Identifiable, Equatable, Sendable {
    public let id: String
    public let title: String
    public let body: String

    public init(id: String, title: String, body: String) {
        self.id = id
        self.title = title
        self.body = body
    }

    public static let topics: [(id: String, title: String)] = [
        ("vocabulary", "Vocabulary"),
        ("composition", "Composition"),
        ("genres", "Genres"),
        ("transitions", "Transitions"),
    ]

    public static func loadAll(from skillsDir: URL) -> [SkillGuide] {
        topics.compactMap { topic in
            let url = skillsDir.appendingPathComponent("\(topic.id).md")
            guard let body = try? String(contentsOf: url, encoding: .utf8), !body.isEmpty else {
                return nil
            }
            return SkillGuide(id: topic.id, title: topic.title, body: body)
        }
    }
}

public enum StrudelCodeParser {
    /// Extract estimated BPM from `.cpm(bpm/beats)` or `.cpm(n)` matching Rust `presets::extract_bpm`.
    public static func extractBPM(_ code: String) -> Int? {
        guard let cpmRange = code.range(of: ".cpm(", options: .backwards) else {
            return nil
        }
        let rest = code[cpmRange.upperBound...]
        guard let endIdx = rest.firstIndex(of: ")") else {
            return nil
        }
        let expr = rest[..<endIdx].trimmingCharacters(in: .whitespacesAndNewlines)
        if let slash = expr.firstIndex(of: "/") {
            let numStr = expr[..<slash].trimmingCharacters(in: .whitespacesAndNewlines)
            let denStr = expr[expr.index(after: slash)...].trimmingCharacters(in: .whitespacesAndNewlines)
            guard let n = Double(numStr), let d = Double(denStr), n.isFinite, d.isFinite, n > 0, d > 0 else {
                return nil
            }
            let rounded = n.rounded()
            guard rounded >= 1, rounded <= Double(UInt16.max) else { return nil }
            return Int(rounded)
        }
        guard let cpm = Double(expr), cpm.isFinite, cpm > 0 else {
            return nil
        }
        let rounded = (cpm * 4.0).rounded()
        guard rounded >= 1, rounded <= Double(UInt16.max) else { return nil }
        return Int(rounded)
    }

    /// Extract beats per bar from `.cpm(bpm/beats)` (e.g. 3 for 3/4, 4 otherwise).
    public static func extractBeatsPerBar(_ code: String) -> Int {
        guard let cpmRange = code.range(of: ".cpm(", options: .backwards) else {
            return 4
        }
        let rest = code[cpmRange.upperBound...]
        guard let endIdx = rest.firstIndex(of: ")") else {
            return 4
        }
        let expr = rest[..<endIdx].trimmingCharacters(in: .whitespacesAndNewlines)
        if let slash = expr.firstIndex(of: "/") {
            let denStr = expr[expr.index(after: slash)...].trimmingCharacters(in: .whitespacesAndNewlines)
            if let d = Double(denStr), d.isFinite, d >= 1 {
                let rounded = d.rounded()
                if rounded <= Double(UInt8.max) {
                    return Int(rounded)
                }
            }
        }
        return 4
    }

    public static func patternFilename(title: String) -> String {
        var slug = ""
        var prevDash = false
        for ch in title.trimmingCharacters(in: .whitespacesAndNewlines) {
            if ch.isASCII && (ch.isLetter || ch.isNumber) {
                slug.append(ch.lowercased())
                prevDash = false
            } else if !prevDash && !slug.isEmpty {
                slug.append("-")
                prevDash = true
            }
            if slug.count >= 48 {
                break
            }
        }
        let trimmed = slug.trimmingCharacters(in: CharacterSet(charactersIn: "-"))
        let base = trimmed.isEmpty ? "algorave-pattern" : trimmed
        return "\(base).strudel"
    }

    public static func isStopCommand(_ prompt: String) -> Bool {
        let cleaned = prompt
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .trimmingCharacters(in: CharacterSet(charactersIn: ".!?"))
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .lowercased()
        return ["stop", "stop playback", "stop music", "stop the music", "silence", "hush", "mute"].contains(cleaned)
    }
}

public enum OfflinePresetMatcher {
    private static let boostPairs: [(String, [String])] = [
        ("warehouse-4am", ["berlin", "warehouse", "techno", "909", "dark", "hypnotic", "4am", "club"]),
        ("acid-basement", ["acid", "303", "squelch", "ladder", "rave", "tb", "peak", "drop"]),
        ("amen-sunrise", ["jungle", "dnb", "drum", "bass", "amen", "break", "breaks", "liquid", "168", "165"]),
        ("garage-skip", ["garage", "2step", "step", "ukg", "swing", "swung", "midnight", "organ"]),
        ("moon-pool", ["house", "deep", "focus", "minimal", "coding", "flow", "steady"]),
        ("dub-signal-garden", ["dub", "echo", "delay", "tape", "reggae", "chord", "707"]),
        ("euclid-circuit", ["euclid", "euclidean", "idm", "polyrhythm", "polyrhythmic", "glitch", "808"]),
        ("lagos-rooftop", ["afro", "afrobeat", "lagos", "perc", "rooftop", "tribal", "warm"]),
        ("tokyo-arcade", ["arcade", "chiptune", "chip", "8bit", "tokyo", "fm", "game", "retro", "joyful"]),
        ("neon-boulevard", ["synthwave", "synth", "neon", "80s", "linndrum", "retro", "drive"]),
        ("boom-bap-dust", ["lofi", "lo", "fi", "boom", "bap", "hiphop", "hip", "sp12", "dust", "rain", "vinyl"]),
        ("left-hand-waltz", ["waltz", "classical", "3/4", "solo"]),
        ("ambient-drift-keys", ["ambient", "drumless", "sleep", "serene", "meditation", "calm", "soft"]),
    ]

    public static func match(query: String, catalog: PresetCatalog, excludeTitle: String? = nil) -> PresetPattern? {
        guard !catalog.patterns.isEmpty else { return nil }
        let q = query.lowercased()
        let tokens = q.split { !($0.isASCII && ($0.isLetter || $0.isNumber)) }
            .map(String.init)
            .filter { $0.count >= 2 }
        let targetBPM = tokens.compactMap { Int($0) }.first { (60...190).contains($0) }

        let wantsChill = ["ambient", "calm", "chill", "breakdown", "drift", "piano"].contains { q.contains($0) }
        let wantsHard = ["drop", "acid", "rave", "peak", "warehouse", "techno", "build"].contains { q.contains($0) }
        let wantsHalf = ["half-time", "halftime", "slow", "dub", "lofi", "lo-fi"].contains { q.contains($0) }

        var bestIdx = 0
        var bestScore = Int.min
        for (idx, p) in catalog.patterns.enumerated() {
            var score = 0
            let hay = "\(p.id) \(p.title) \(p.mood)".lowercased()
            for tok in tokens where hay.contains(tok) {
                score += 18
            }
            for (pid, words) in boostPairs where p.id == pid {
                for w in words where q.contains(w) {
                    score += 14
                }
            }
            if let tb = targetBPM {
                let diff = abs(p.bpm - tb)
                score += max(0, 30 - diff / 2)
            }
            if wantsChill && p.bpm <= 115 { score += 8 }
            if wantsHard && p.bpm >= 128 { score += 8 }
            if wantsHalf && p.bpm <= 110 { score += 8 }
            if let ex = excludeTitle, ex.caseInsensitiveCompare(p.title) == .orderedSame {
                score -= 40
            }
            if score > bestScore {
                bestScore = score
                bestIdx = idx
            }
        }
        return catalog.patterns[bestIdx]
    }
}

public enum StudioClock {
    public static let defaultSleepBars = 16

    public static func localClockInfo(date: Date = Date(), calendar: Calendar = .current) -> (hhmm: String, timeOfDay: String) {
        let comps = calendar.dateComponents([.hour, .minute], from: date)
        let hour = max(0, min(23, comps.hour ?? 0))
        let minute = max(0, min(59, comps.minute ?? 0))
        let label: String
        switch hour {
        case 0...4: label = "late night"
        case 5...7: label = "early morning"
        case 8...11: label = "morning"
        case 12...16: label = "afternoon"
        case 17...20: label = "evening"
        default: label = "night"
        }
        return (String(format: "%02d:%02d", hour, minute), label)
    }

    public static func resolveSleepDuration(
        bars: Int?,
        seconds: Double?,
        bpm: Double,
        beatsPerBar: Int
    ) -> (seconds: Double, bars: Int?) {
        let safeBPM = (bpm.isFinite && bpm > 0) ? bpm : 120.0
        let safeBeats = max(1, beatsPerBar)
        let barSecs = (60.0 / safeBPM) * Double(safeBeats)
        if let b = bars, b >= 1 {
            return (Double(b) * barSecs, b)
        }
        if let s = seconds, s.isFinite, s > 0 {
            let est = max(1, Int((s / barSecs).rounded()))
            return (s, est)
        }
        return (Double(defaultSleepBars) * barSecs, defaultSleepBars)
    }

    public static func formatSleepStatus(who: String, remainingSeconds: Int, bars: Int?, note: String) -> String {
        let timePart: String
        if remainingSeconds >= 60 {
            timePart = String(format: "%d:%02d", remainingSeconds / 60, remainingSeconds % 60)
        } else {
            timePart = "\(max(0, remainingSeconds))s"
        }
        var out = bars.map { "\(who) · \(timePart) left (\($0) bars)" } ?? "\(who) · \(timePart) left"
        let trimmed = note.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
            out += " — \(trimmed)"
        }
        return out
    }
}

public enum WakeReason: Equatable, Sendable {
    case elapsed
    case userNext
    case userSteer(String)
    case autoEvolveDisabled
    case stopped

    public var wireValue: String {
        switch self {
        case .elapsed: return "elapsed"
        case .userNext: return "user_next"
        case .userSteer: return "user_steer"
        case .autoEvolveDisabled: return "auto_evolve_disabled"
        case .stopped: return "stopped"
        }
    }
}

/// Thread-safe interruptible musical hold mirroring Rust `SessionControl::wait_for`.
public final class SleepCoordinator: @unchecked Sendable {
    private let cond = NSCondition()
    private var aborted = false
    private var sleeping = false
    private var wakeReason: WakeReason?
    private var steerMessage: String?
    private let sleepScale: Double

    public init(sleepScale: Double? = nil) {
        let envScale = ProcessInfo.processInfo.environment["ALGORAVE_SLEEP_SCALE"]
            .flatMap { Double($0.trimmingCharacters(in: .whitespacesAndNewlines)) }
            .flatMap { ($0.isFinite && $0 > 0) ? $0 : nil }
        let chosen = sleepScale ?? envScale ?? 1.0
        self.sleepScale = min(10.0, max(0.0005, chosen))
    }

    public var isSleeping: Bool {
        cond.lock()
        defer { cond.unlock() }
        return sleeping
    }

    public func wake(_ reason: WakeReason) {
        cond.lock()
        wakeReason = reason
        cond.broadcast()
        cond.unlock()
    }

    public func steer(_ message: String) {
        cond.lock()
        steerMessage = message
        cond.broadcast()
        cond.unlock()
    }

    public func abort() {
        cond.lock()
        aborted = true
        wakeReason = .stopped
        cond.broadcast()
        cond.unlock()
    }

    public func waitFor(logicalSeconds: Double, onTick: (Int) -> Void) -> (sleptSeconds: Double, reason: WakeReason) {
        guard logicalSeconds.isFinite && logicalSeconds > 0 else {
            return (0, .elapsed)
        }
        let scaled = logicalSeconds * sleepScale
        let start = Date()
        let deadline = start.addingTimeInterval(scaled)

        cond.lock()
        sleeping = true
        defer {
            sleeping = false
            cond.unlock()
        }

        var lastTick: Int?
        while true {
            if aborted {
                let elapsed = min(logicalSeconds, Date().timeIntervalSince(start) / sleepScale)
                return (elapsed, .stopped)
            }
            if let msg = steerMessage {
                steerMessage = nil
                let elapsed = min(logicalSeconds, Date().timeIntervalSince(start) / sleepScale)
                return (elapsed, .userSteer(msg))
            }
            if let reason = wakeReason {
                wakeReason = nil
                let elapsed = min(logicalSeconds, Date().timeIntervalSince(start) / sleepScale)
                return (elapsed, reason)
            }
            let now = Date()
            if now >= deadline {
                return (logicalSeconds, .elapsed)
            }
            let remReal = deadline.timeIntervalSince(now)
            let remLogical = Int(ceil(remReal / sleepScale))
            if lastTick != remLogical {
                lastTick = remLogical
                cond.unlock()
                onTick(remLogical)
                cond.lock()
                continue
            }
            let step = min(remReal, 0.25)
            cond.wait(until: now.addingTimeInterval(step))
        }
    }
}

/// Owner-private atomic JSON persistence (`~/.local/share/algorave/{library,session}.json`)
/// sharing the exact layout and schema with the Rust `algorave` CLI.
public final class StudioStore: @unchecked Sendable {
    public let dataDir: URL

    public init(dataDir: URL) {
        self.dataDir = dataDir
    }

    public static func openDefault(environment: [String: String] = ProcessInfo.processInfo.environment) -> StudioStore {
        let base: URL
        if let xdg = environment["XDG_DATA_HOME"], xdg.hasPrefix("/") {
            base = URL(fileURLWithPath: xdg, isDirectory: true)
        } else {
            let home = environment["HOME"].flatMap { $0.isEmpty ? nil : $0 } ?? NSHomeDirectory()
            base = URL(fileURLWithPath: home, isDirectory: true)
                .appendingPathComponent(".local/share", isDirectory: true)
        }
        return StudioStore(dataDir: base.appendingPathComponent("algorave", isDirectory: true))
    }

    private var libraryURL: URL { dataDir.appendingPathComponent("library.json") }
    private var prefsURL: URL { dataDir.appendingPathComponent("session.json") }

    /// Only a missing file is an empty library. One that can't be read throws, so no write replaces it.
    public func loadLibrary() throws -> [SavedPattern] {
        var items: [SavedPattern]
        do {
            items = try JSONDecoder().decode([SavedPattern].self, from: Data(contentsOf: libraryURL))
        } catch CocoaError.fileReadNoSuchFile {
            return []
        } catch {
            throw NSError(domain: "AlgoraveStore", code: 2, userInfo: [NSLocalizedDescriptionKey: "Can't read saved patterns in \(libraryURL.path): \(error.localizedDescription)"])
        }
        items.sort { $0.updatedAt > $1.updatedAt }
        return items
    }

    @discardableResult
    public func savePattern(title: String, code: String) throws -> SavedPattern {
        let cleanCode = code.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanCode.isEmpty else {
            throw NSError(domain: "AlgoraveStore", code: 1, userInfo: [NSLocalizedDescriptionKey: "Cannot save an empty pattern."])
        }
        let cleanTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        let finalTitle = cleanTitle.isEmpty ? "Untitled Pattern" : cleanTitle
        let now = UInt64(Date().timeIntervalSince1970 * 1000.0)
        var items = try loadLibrary()

        if let idx = items.firstIndex(where: { $0.title.caseInsensitiveCompare(finalTitle) == .orderedSame }) {
            items[idx].title = finalTitle
            items[idx].code = cleanCode
            items[idx].updatedAt = now
            let saved = items[idx]
            items.sort { $0.updatedAt > $1.updatedAt }
            try writeLibrary(items)
            return saved
        }

        let item = SavedPattern(id: "pat-\(now)", title: finalTitle, code: cleanCode, updatedAt: now)
        items.insert(item, at: 0)
        try writeLibrary(items)
        return item
    }

    public func deletePattern(id: String) throws -> SavedPattern? {
        var items = try loadLibrary()
        guard let idx = items.firstIndex(where: { $0.id == id }) else { return nil }
        let removed = items.remove(at: idx)
        try writeLibrary(items)
        return removed
    }

    public func restorePattern(_ item: SavedPattern) throws {
        var items = try loadLibrary()
        items.removeAll { $0.id == item.id }
        items.append(item)
        items.sort { $0.updatedAt > $1.updatedAt }
        try writeLibrary(items)
    }

    public func loadPrefs() -> StudioPrefs {
        guard let data = try? Data(contentsOf: prefsURL),
              let prefs = try? JSONDecoder().decode(StudioPrefs.self, from: data)
        else {
            return StudioPrefs()
        }
        return prefs
    }

    public func savePrefs(_ prefs: StudioPrefs) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        let data = try encoder.encode(prefs)
        try Self.atomicWrite(data: data, to: prefsURL)
    }

    private func writeLibrary(_ items: [SavedPattern]) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        let data = try encoder.encode(items)
        try Self.atomicWrite(data: data, to: libraryURL)
    }

    public static func atomicWrite(data: Data, to url: URL) throws {
        let parent = url.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: parent, withIntermediateDirectories: true)
        let tmp = parent.appendingPathComponent(".\(url.lastPathComponent).\(Darwin.getpid()).\(UUID().uuidString).tmp")
        let fd = Darwin.open(tmp.path, O_WRONLY | O_CREAT | O_EXCL, S_IRUSR | S_IWUSR)
        guard fd >= 0 else {
            throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
        }
        defer {
            if fd >= 0 { Darwin.close(fd) }
        }
        try data.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return }
            var written = 0
            while written < raw.count {
                let n = Darwin.write(fd, base.advanced(by: written), raw.count - written)
                if n < 0 {
                    if errno == EINTR { continue }
                    let err = errno
                    _ = Darwin.unlink(tmp.path)
                    throw POSIXError(POSIXErrorCode(rawValue: err) ?? .EIO)
                }
                written += n
            }
        }
        _ = Darwin.fsync(fd)
        if Darwin.rename(tmp.path, url.path) != 0 {
            let err = errno
            _ = Darwin.unlink(tmp.path)
            throw POSIXError(POSIXErrorCode(rawValue: err) ?? .EIO)
        }
    }
}
