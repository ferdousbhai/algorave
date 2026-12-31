import AlgoraveCore
import AppKit
import Foundation
import SwiftUI
import UniformTypeIdentifiers

enum SidebarTab: String, CaseIterable {
    case vibes = "Vibes"
    case presets = "Presets"
    case saved = "Saved"
}

struct ToolPill: Identifiable, Equatable {
    let id = UUID()
    var summary: String
    var status: Status

    enum Status: Equatable {
        case running
        case ok
        case error
    }
}

private struct PlayedSectionRecord {
    let title: String
    let bpm: Int
    let startedAt: Date
    var endedAt: Date?
}

/// Main studio coordinator bridging native SwiftUI views, hidden `WKWebView` Strudel engine,
/// loopback `EngineAssetServer`, owner-private Unix `ControlSocketServer`, and the bundled
/// Rust `algorave` AI DJ / status helper.
@MainActor
final class StudioViewModel: ObservableObject {
    @Published var sidebarTab: SidebarTab = .vibes
    @Published var titleText: String
    @Published var editorCode: String
    @Published var promptText: String = ""
    @Published var playback: PlaybackState = .stopped
    @Published var activeCode: String = ""
    @Published var currentVibe: String = ""
    @Published var activeHighlightRanges: [(Int, Int)] = []

    @Published var djStatus: String = ""
    @Published var djRunning: Bool = false
    @Published var djTools: [ToolPill] = []
    @Published var showNextNowButton: Bool = false
    @Published var errorMessage: String?
    @Published var toastMessage: String?
    @Published var undoDeletedPattern: SavedPattern?

    @Published var prefs: StudioPrefs
    @Published var library: Result<[SavedPattern], Error>
    @Published var catalog: PresetCatalog
    @Published var guides: [SkillGuide]

    @Published var localModelName: String?
    @Published var localModelContext: Int?
    @Published var cloudAgentName: String?
    @Published var modelChecked: Bool = false

    @Published var showModelSheet: Bool = false
    @Published var showSkillsSheet: Bool = false
    @Published var showAmbientPopover: Bool = false

    let visualizer = VisualizerModel()
    let socketPath: String
    let resources: EngineResourcePaths

    private let store: StudioStore
    private var assetServer: EngineAssetServer?
    private(set) var engine: WebAudioEngine?
    private var controlServer: ControlSocketServer?

    private var sessionStartedAt: Date?
    private var patternStartedAt: Date?
    private var setLog: [PlayedSectionRecord] = []
    private var recentTitles: [String] = []
    private var manualEditSinceLastTool: Bool = false
    private var singleStartedAt: Date?
    private var singleEvolveTriggered: Bool = false

    private var activeSleepCoordinator: SleepCoordinator?
    private var djProcess: Process?
    private var djSessionID: String?
    private var djHistoryFile: URL
    private var djGeneration: UInt64 = 0
    private var streamedDjText: String = ""
    private var prefsSaveWorkItem: DispatchWorkItem?
    private var toastWorkItem: DispatchWorkItem?
    private var autoEvolveTimer: Timer?

    private let singleTrackEvolveSeconds: TimeInterval = 45.0
    private let agentSetLogTail = 20

    init() {
        self.resources = EngineResourcePaths.resolve()
        self.store = StudioStore.openDefault()
        self.socketPath = ControlSocketPath.defaultPath()

        let loadedCatalog = resources.loadPresetCatalog()
        let loadedPrefs = store.loadPrefs()
        let loadedLibrary = Result { [store] in try store.loadLibrary() }
        let loadedGuides = SkillGuide.loadAll(from: resources.skillsDir)

        let starter = loadedCatalog.patterns.first
        let initialTitle = loadedPrefs.lastTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? (starter?.title ?? "Untitled Pattern")
            : loadedPrefs.lastTitle
        let initialCode = loadedPrefs.lastCode.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? (starter?.code ?? "stack(s(\"bd*4\").bank(\"RolandTR909\")).cpm(128/4)")
            : loadedPrefs.lastCode

        self.catalog = loadedCatalog
        self.prefs = loadedPrefs
        self.library = loadedLibrary
        self.guides = loadedGuides
        self.titleText = initialTitle
        self.editorCode = initialCode
        self.currentVibe = loadedPrefs.lastVibe
        self.djHistoryFile = URL(fileURLWithPath: NSTemporaryDirectory())
            .appendingPathComponent("algorave-dj-history-\(getpid()).json")

        startEngineAndServers()
        refreshModelStatus()
        startAutoEvolveTimer()
    }

    var estimatedBPM: Int {
        StrudelCodeParser.extractBPM(editorCode) ?? 120
    }

    var localModelAvailable: Bool { localModelName != nil }
    var cloudAgentAvailable: Bool { cloudAgentName != nil }

    var modelBadgeLabel: String {
        if !modelChecked { return "Checking model…" }
        switch prefs.djBackend {
        case .auto:
            if let m = localModelName { return m }
            if let a = cloudAgentName { return "\(a) (CLI)" }
            return "Offline · presets"
        case .local:
            return localModelName ?? "Local AI offline"
        case .cloud:
            return cloudAgentName.map { "\($0) (CLI)" } ?? "No cloud agent"
        }
    }

    var modelBadgeHealthy: Bool {
        switch prefs.djBackend {
        case .auto: return localModelAvailable || cloudAgentAvailable
        case .local: return localModelAvailable
        case .cloud: return cloudAgentAvailable
        }
    }

    var localModelStatusLine: String {
        if let m = localModelName {
            let ctx = localModelContext.map { " (\($0) tokens)" } ?? ""
            return "Local: \(m)\(ctx)"
        }
        return "Local: not running (start litert-lm serve on 127.0.0.1:9379 or llama-server)"
    }

    var cloudAgentStatusLine: String {
        if let a = cloudAgentName {
            return "Agent CLI: \(a)"
        }
        return "Agent CLI: none found in PATH (install agy, claude, or codex)"
    }

    var playButtonTitle: String {
        let unapplied = playback == .playing
            && editorCode.trimmingCharacters(in: .whitespacesAndNewlines) != activeCode.trimmingCharacters(in: .whitespacesAndNewlines)
        if unapplied { return "Apply" }
        switch playback {
        case .transitioning: return "Fading…"
        case .playing: return "Restart"
        default: return "Play"
        }
    }

    // MARK: - Startup & Shutdown

    private func startEngineAndServers() {
        do {
            let srv = try EngineAssetServer(resources: resources)
            self.assetServer = srv
            self.engine = WebAudioEngine(indexURL: srv.indexURL, allowedOrigin: srv.originURL) { [weak self] ev in
                self?.onEngineEvent(ev)
            }
        } catch {
            errorMessage = "Audio asset server failed: \(error.localizedDescription)"
        }

        do {
            let control = try ControlSocketServer(path: socketPath) { [weak self] cmd in
                guard let self else { return .failure(ControlError("Algorave window is closed.")) }
                return self.handleControlCommand(cmd)
            }
            self.controlServer = control
        } catch {
            errorMessage = "Control socket failed: \(error.localizedDescription)"
        }
    }

    func shutdown() {
        autoEvolveTimer?.invalidate()
        autoEvolveTimer = nil
        cancelAgent()
        activeSleepCoordinator?.abort()
        activeSleepCoordinator = nil
        controlServer?.stop()
        controlServer = nil
        engine?.stop()
        engine?.cleanup()
        engine = nil
        assetServer?.stop()
        assetServer = nil

        prefs.lastCode = editorCode
        prefs.lastTitle = titleText
        prefs.lastVibe = currentVibe
        try? store.savePrefs(prefs)
        try? FileManager.default.removeItem(at: djHistoryFile)
    }

    // MARK: - Engine Events

    private func onEngineEvent(_ event: EngineEvent) {
        switch event {
        case .ready:
            engine?.setMasterGain(prefs.masterGain)
            engine?.setAmbient(prefs.ambient)
            engine?.setVisible(true)
        case .state(let nextPlayback, let nextActiveCode, let err, let cycle):
            playback = nextPlayback
            activeCode = nextActiveCode
            visualizer.setState(nextPlayback, cycle: cycle)
            if !nextPlayback.isActive {
                activeHighlightRanges = []
            }
            if let err, !err.isEmpty {
                errorMessage = err
            } else {
                errorMessage = nil
            }
        case .frame(let frame):
            visualizer.pushFrame(frame)
            if playback == .playing
                && editorCode.trimmingCharacters(in: .whitespacesAndNewlines) == activeCode.trimmingCharacters(in: .whitespacesAndNewlines)
            {
                activeHighlightRanges = frame.ranges
            } else if !activeHighlightRanges.isEmpty {
                activeHighlightRanges = []
            }
        case .error(let err):
            errorMessage = err
        }
    }

    // MARK: - Transport & Editing

    func onEditorEditedByUser() {
        activeHighlightRanges = []
        manualEditSinceLastTool = true
        prefs.lastCode = editorCode
        schedulePrefsSave()
    }

    func onTitleChanged() {
        prefs.lastTitle = titleText
        schedulePrefsSave()
    }

    func playEditor() {
        let code = editorCode.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !code.isEmpty else {
            showToast("Write or select a Strudel pattern first.")
            return
        }
        singleStartedAt = Date()
        singleEvolveTriggered = false
        recordSectionStarted(title: titleText, code: code, manualEdit: true)
        engine?.play(code: code, style: .cut, cycles: nil) { [weak self] res in
            if case .failure(let err) = res {
                self?.errorMessage = err.message
            }
        }
    }

    func loadAndPlayPattern(title: String, code: String, style: TransitionStyle) {
        titleText = title
        editorCode = code
        prefs.lastTitle = title
        prefs.lastCode = code
        schedulePrefsSave()
        singleStartedAt = Date()
        singleEvolveTriggered = false
        recordSectionStarted(title: title, code: code, manualEdit: false)
        engine?.play(code: code, style: style, cycles: nil) { [weak self] res in
            if case .failure(let err) = res {
                self?.errorMessage = err.message
            }
        }
    }

    func riffPreset(_ preset: PresetPattern) {
        loadAndPlayPattern(title: preset.title, code: preset.code, style: .handoff)
        currentVibe = preset.title
        let prompt = "Riff continuously from the currently playing \"\(preset.title)\" (\(preset.bpm) BPM) pattern: smoothly evolve 1-2 layers with transition: \"blend\" and hold_bars: 24, keeping its tempo and sonic world while taking the groove on a live arc."
        submitPrompt(prompt, quietAuto: true)
    }

    func playVibe(_ vibe: VibeSuggestion) {
        currentVibe = vibe.title
        prefs.lastVibe = vibe.title
        schedulePrefsSave()
        submitPrompt(vibe.prompt, quietAuto: false)
    }

    func stopPlayback() {
        cancelAgent()
        sessionStartedAt = nil
        patternStartedAt = nil
        setLog.removeAll()
        recentTitles.removeAll()
        manualEditSinceLastTool = false
        singleStartedAt = nil
        singleEvolveTriggered = false
        activeSleepCoordinator?.abort()
        activeSleepCoordinator = nil
        showNextNowButton = false
        engine?.stop()
    }

    // MARK: - Ambient & Prefs

    func setMasterGain(_ value: Double) {
        prefs.masterGain = value
        engine?.setMasterGain(value)
        schedulePrefsSave()
    }

    func setAmbient(rain: Double? = nil, brown: Double? = nil, pink: Double? = nil, white: Double? = nil) {
        if let rain { prefs.ambient.rain = rain }
        if let brown { prefs.ambient.brown = brown }
        if let pink { prefs.ambient.pink = pink }
        if let white { prefs.ambient.white = white }
        engine?.setAmbient(prefs.ambient)
        schedulePrefsSave()
    }

    func setAutoEvolve(_ active: Bool) {
        prefs.autoEvolve = active
        savePrefsNow()
        if !active, let sleep = activeSleepCoordinator, sleep.isSleeping {
            sleep.wake(.autoEvolveDisabled)
        }
    }

    func setDjBackend(_ backend: DjBackend) {
        guard prefs.djBackend != backend else { return }
        prefs.djBackend = backend
        savePrefsNow()
        cancelAgent()
    }

    private func schedulePrefsSave() {
        prefsSaveWorkItem?.cancel()
        let snapshot = prefs
        let storeRef = store
        let item = DispatchWorkItem {
            try? storeRef.savePrefs(snapshot)
        }
        prefsSaveWorkItem = item
        DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + 0.3, execute: item)
    }

    private func savePrefsNow() {
        prefsSaveWorkItem?.cancel()
        let snapshot = prefs
        let storeRef = store
        DispatchQueue.global(qos: .utility).async {
            try? storeRef.savePrefs(snapshot)
        }
    }

    // MARK: - Library & Export

    func saveCurrentPattern() {
        do {
            let saved = try store.savePattern(title: titleText, code: editorCode)
            library = Result { try store.loadLibrary() }
            showToast("Saved \"\(saved.title)\"")
        } catch {
            showToast(error.localizedDescription)
        }
    }

    func deleteSavedPattern(_ pattern: SavedPattern) {
        do {
            if let removed = try store.deletePattern(id: pattern.id) {
                library = Result { try store.loadLibrary() }
                undoDeletedPattern = removed
                showToast("Deleted \"\(removed.title)\"")
            }
        } catch {
            showToast(error.localizedDescription)
        }
    }

    func restoreDeletedPattern() {
        guard let item = undoDeletedPattern else { return }
        undoDeletedPattern = nil
        do {
            try store.restorePattern(item)
            library = Result { try store.loadLibrary() }
            showToast("Restored \"\(item.title)\"")
        } catch {
            showToast(error.localizedDescription)
        }
    }

    func exportCurrentPattern() {
        let code = editorCode.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !code.isEmpty else {
            showToast("Nothing to export.")
            return
        }
        let panel = NSSavePanel()
        panel.title = "Export Strudel Pattern"
        panel.nameFieldStringValue = StrudelCodeParser.patternFilename(title: titleText)
        panel.allowedContentTypes = [.plainText]
        panel.allowsOtherFileTypes = true
        if panel.runModal() == .OK, let url = panel.url {
            do {
                try StudioStore.atomicWrite(data: Data(editorCode.utf8), to: url)
                showToast("Exported \(url.lastPathComponent)")
            } catch {
                showToast("Export failed: \(error.localizedDescription)")
            }
        }
    }

    private func showToast(_ msg: String) {
        toastMessage = msg
        toastWorkItem?.cancel()
        let item = DispatchWorkItem { [weak self] in
            self?.toastMessage = nil
            self?.undoDeletedPattern = nil
        }
        toastWorkItem = item
        DispatchQueue.main.asyncAfter(deadline: .now() + 4.5, execute: item)
    }

    // MARK: - AI DJ & Model Discovery

    func refreshModelStatus() {
        guard let helper = resources.helperBinary else {
            modelChecked = true
            localModelName = nil
            localModelContext = nil
            cloudAgentName = nil
            return
        }
        let sock = socketPath
        DispatchQueue.global(qos: .utility).async { [weak self] in
            let proc = Process()
            proc.executableURL = helper
            proc.arguments = ["status"]
            var env = ProcessInfo.processInfo.environment
            env["ALGORAVE_SOCKET"] = sock
            proc.environment = env
            let pipe = Pipe()
            proc.standardOutput = pipe
            proc.standardError = FileHandle.nullDevice
            do {
                try proc.run()
                let data = pipe.fileHandleForReading.readDataToEndOfFile()
                proc.waitUntilExit()
                guard let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
                    Task { @MainActor [weak self] in self?.modelChecked = true }
                    return
                }
                let localObj = obj["localModel"] as? [String: Any]
                let localAvail = (localObj?["available"] as? Bool) ?? false
                let localName = localAvail ? (localObj?["model"] as? String) : nil
                let localCtx = localAvail ? (localObj?["context"] as? Int) : nil

                let agentObj = (obj["defaultAgent"] as? [String: Any]) ?? (obj["defaultOmarchyAgent"] as? [String: Any])
                let agentAvail = (agentObj?["available"] as? Bool) ?? false
                let agentName = agentAvail ? (agentObj?["name"] as? String) : nil

                Task { @MainActor [weak self] in
                    guard let self else { return }
                    self.modelChecked = true
                    self.localModelName = localName
                    self.localModelContext = localCtx
                    self.cloudAgentName = agentName
                    if !self.djRunning && self.activeSleepCoordinator == nil {
                        if !self.modelBadgeHealthy {
                            self.djStatus = "Offline — prompts play matching presets."
                        } else if self.djStatus == "Offline — prompts play matching presets." {
                            self.djStatus = ""
                        }
                    }
                }
            } catch {
                Task { @MainActor [weak self] in self?.modelChecked = true }
            }
        }
    }

    func onSendOrCancel(fromEnter: Bool) {
        let text = promptText.trimmingCharacters(in: .whitespacesAndNewlines)
        let sleeping = activeSleepCoordinator?.isSleeping ?? false
        if djRunning && !fromEnter && (text.isEmpty || !sleeping) {
            cancelAgent()
            djStatus = "Cancelled."
            return
        }
        guard !text.isEmpty else { return }
        promptText = ""
        currentVibe = text
        prefs.lastVibe = text
        schedulePrefsSave()
        submitPrompt(text, quietAuto: false)
    }

    func wakeDjNow() -> Bool {
        if let sleep = activeSleepCoordinator, sleep.isSleeping {
            sleep.wake(.userNext)
            showNextNowButton = false
            djStatus = "Transitioning to next variation…"
            return true
        }
        return false
    }

    func triggerEvolutionNow() {
        if wakeDjNow() { return }
        let bpm = StrudelCodeParser.extractBPM(activeCode) ?? StrudelCodeParser.extractBPM(editorCode) ?? 126
        if !modelBadgeHealthy && modelChecked {
            let query = currentVibe.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? titleText : currentVibe
            playOfflineFallback(prompt: query, preferDifferent: true)
            return
        }
        let vibeHint = currentVibe.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "" : " (vibe: \(currentVibe))"
        let prompt = "Auto-Evolve: we have been playing \"\(titleText)\" at \(bpm) BPM\(vibeHint). Smoothly evolve 1-2 layers with transition: \"blend\" and hold_bars: 24 at \(bpm) BPM to keep the live DJ session moving."
        submitPrompt(prompt, quietAuto: true)
    }

    func cancelAgent() {
        djGeneration &+= 1
        djRunning = false
        streamedDjText = ""
        if let proc = djProcess, proc.isRunning {
            proc.terminate()
        }
        djProcess = nil
        if let sleep = activeSleepCoordinator {
            sleep.abort()
            activeSleepCoordinator = nil
        }
        showNextNowButton = false
    }

    func submitPrompt(_ prompt: String, quietAuto: Bool) {
        if !quietAuto && StrudelCodeParser.isStopCommand(prompt) {
            stopPlayback()
            djStatus = "Stopped."
            return
        }

        if let sleep = activeSleepCoordinator, sleep.isSleeping {
            sleep.steer(prompt)
            showNextNowButton = false
            djStatus = "Steering live DJ…"
            return
        }

        if modelChecked && !modelBadgeHealthy {
            if !quietAuto {
                playOfflineFallback(prompt: prompt, preferDifferent: false)
            }
            return
        }

        guard let helper = resources.helperBinary else {
            if !quietAuto {
                playOfflineFallback(prompt: prompt, preferDifferent: false)
            }
            return
        }

        cancelAgent()
        djGeneration &+= 1
        let myGen = djGeneration
        djRunning = true
        streamedDjText = ""
        djTools = []
        showNextNowButton = false
        djStatus = quietAuto ? "Auto-evolving next sections…" : "Composing with AI DJ…"

        var args = ["dj", "--backend", prefs.djBackend.rawValue, "--stream-json", "--history-file", djHistoryFile.path]
        if !prefs.autoEvolve {
            args.append("--once")
        }
        if let sid = djSessionID {
            args += ["--session-id", sid]
        }
        // Pass prompt via stdin (`-`) so hyphen-prefixed prompts (e.g. "-5 BPM, darker")
        // are never parsed as flags and user prompts never appear in process argv.
        args.append("-")

        let proc = Process()
        proc.executableURL = helper
        proc.arguments = args
        var env = ProcessInfo.processInfo.environment
        env["ALGORAVE_SOCKET"] = socketPath
        let existingPath = env["PATH"] ?? "/usr/bin:/bin:/usr/sbin:/sbin"
        let extraPaths = [helper.deletingLastPathComponent().path, "/opt/homebrew/bin", "/usr/local/bin", NSHomeDirectory() + "/.local/bin"]
        env["PATH"] = (extraPaths + [existingPath]).joined(separator: ":")
        proc.environment = env

        let stdinPipe = Pipe()
        let stdoutPipe = Pipe()
        let stderrPipe = Pipe()
        proc.standardInput = stdinPipe
        proc.standardOutput = stdoutPipe
        proc.standardError = stderrPipe
        self.djProcess = proc

        let promptData = Data(prompt.utf8)

        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            do {
                try proc.run()
            } catch {
                try? stdinPipe.fileHandleForWriting.close()
                Task { @MainActor [weak self] in
                    guard let self, self.djGeneration == myGen else { return }
                    self.djRunning = false
                    self.djProcess = nil
                    if !quietAuto {
                        self.playOfflineFallback(prompt: prompt, preferDifferent: false)
                    }
                }
                return
            }

            // Deliver prompt on stdin and close write end immediately so the child sees EOF.
            DispatchQueue.global(qos: .userInitiated).async {
                if !promptData.isEmpty {
                    try? stdinPipe.fileHandleForWriting.write(contentsOf: promptData)
                }
                try? stdinPipe.fileHandleForWriting.close()
            }

            // Drain stderr concurrently so verbose stderr never fills the pipe buffer and deadlocks stdout.
            let stderrGroup = DispatchGroup()
            let stderrLock = NSLock()
            var stderrCollected = Data()
            stderrGroup.enter()
            DispatchQueue.global(qos: .utility).async {
                let data = stderrPipe.fileHandleForReading.readDataToEndOfFile()
                stderrLock.lock()
                stderrCollected = data
                stderrLock.unlock()
                stderrGroup.leave()
            }

            let handle = stdoutPipe.fileHandleForReading
            var buffer = Data()
            while true {
                let chunk = handle.availableData
                if chunk.isEmpty { break }
                buffer.append(chunk)
                while let nl = buffer.firstIndex(of: 0x0A) {
                    let lineData = buffer.subdata(in: buffer.startIndex..<nl)
                    buffer.removeSubrange(buffer.startIndex...nl)
                    guard let obj = try? JSONSerialization.jsonObject(with: lineData) as? [String: Any] else { continue }
                    let evType = (obj["type"] as? String) ?? ""
                    Task { @MainActor [weak self] in
                        guard let self, self.djGeneration == myGen else { return }
                        self.handleDjStreamEvent(type: evType, payload: obj, quietAuto: quietAuto)
                    }
                }
            }

            proc.waitUntilExit()
            stderrGroup.wait()
            stderrLock.lock()
            let errData = stderrCollected
            stderrLock.unlock()
            let errStr = String(data: errData, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            Task { @MainActor [weak self] in
                guard let self, self.djGeneration == myGen else { return }
                if self.djRunning {
                    self.djRunning = false
                    self.djProcess = nil
                    if proc.terminationStatus != 0 && !errStr.isEmpty {
                        self.djStatus = errStr
                        if !quietAuto { self.errorMessage = errStr }
                    }
                    self.refreshModelStatus()
                }
            }
        }
    }

    private func handleDjStreamEvent(type: String, payload: [String: Any], quietAuto: Bool) {
        switch type {
        case "status":
            if let text = payload["text"] as? String { djStatus = text }
        case "thinking":
            if streamedDjText.isEmpty { djStatus = "Thinking…" }
        case "text":
            if let delta = payload["delta"] as? String {
                streamedDjText += delta.replacingOccurrences(of: "\n", with: " ")
                let clean = streamedDjText.trimmingCharacters(in: .whitespacesAndNewlines)
                if !clean.isEmpty { djStatus = clean }
            }
        case "tool_start":
            if let summary = payload["summary"] as? String {
                while djTools.count >= 2 { djTools.removeFirst() }
                djTools.append(ToolPill(summary: summary, status: .running))
            }
        case "tool_end":
            if !djTools.isEmpty {
                let ok = (payload["ok"] as? Bool) ?? true
                djTools[djTools.count - 1].status = ok ? .ok : .error
            }
        case "sleep_done":
            streamedDjText = ""
            showNextNowButton = false
            djStatus = "Planning next transition…"
        case "done":
            djRunning = false
            streamedDjText = ""
            djProcess = nil
            showNextNowButton = false
            if let sid = payload["sessionId"] as? String, !sid.isEmpty {
                djSessionID = sid
            }
            let reply = (payload["reply"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let model = (payload["model"] as? String) ?? "AI DJ"
            djStatus = reply.isEmpty ? "Set updated by \(model)" : reply.replacingOccurrences(of: "\n", with: " ")
            refreshModelStatus()
        case "aborted":
            djRunning = false
            streamedDjText = ""
            djProcess = nil
            showNextNowButton = false
            djStatus = "Cancelled."
        case "error":
            djRunning = false
            streamedDjText = ""
            djProcess = nil
            showNextNowButton = false
            let err = (payload["error"] as? String) ?? "AI DJ error"
            djStatus = err
            if !quietAuto { errorMessage = err }
            refreshModelStatus()
        default:
            break
        }
    }

    private func playOfflineFallback(prompt: String, preferDifferent: Bool) {
        let prevBPM = StrudelCodeParser.extractBPM(activeCode) ?? StrudelCodeParser.extractBPM(editorCode)
        let exclude = (preferDifferent || playback == .playing) ? titleText : nil
        guard let matched = OfflinePresetMatcher.match(query: prompt, catalog: catalog, excludeTitle: exclude) else {
            return
        }
        let style: TransitionStyle
        if playback != .playing {
            style = .cut
        } else if let pb = prevBPM, abs(pb - matched.bpm) <= 4 {
            style = .blend
        } else {
            style = .handoff
        }
        loadAndPlayPattern(title: matched.title, code: matched.code, style: style)
        djStatus = "Offline — playing preset \"\(matched.title)\" (\(matched.bpm) BPM)."
    }

    private func startAutoEvolveTimer() {
        autoEvolveTimer = Timer.scheduledTimer(withTimeInterval: 1.0, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.tickAutoEvolve()
            }
        }
    }

    private func tickAutoEvolve() {
        guard playback == .playing,
              prefs.autoEvolve,
              !singleEvolveTriggered,
              !djRunning,
              activeSleepCoordinator == nil,
              modelBadgeHealthy,
              let started = singleStartedAt,
              Date().timeIntervalSince(started) >= singleTrackEvolveSeconds
        else {
            return
        }
        singleEvolveTriggered = true
        triggerEvolutionNow()
    }

    // MARK: - Section History & State Snapshot

    private func recordSectionStarted(title: String, code: String, manualEdit: Bool) {
        let now = Date()
        if sessionStartedAt == nil { sessionStartedAt = now }
        patternStartedAt = now
        if !setLog.isEmpty && setLog[setLog.count - 1].endedAt == nil {
            setLog[setLog.count - 1].endedAt = now
        }
        let cleanTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        let finalTitle = cleanTitle.isEmpty ? "Untitled" : cleanTitle
        let bpm = StrudelCodeParser.extractBPM(code) ?? 120
        setLog.append(PlayedSectionRecord(title: finalTitle, bpm: bpm, startedAt: now, endedAt: nil))
        manualEditSinceLastTool = manualEdit
        if recentTitles.last != finalTitle {
            recentTitles.append(finalTitle)
        }
    }

    private func stateSnapshot(clearManualEdit: Bool) -> [String: Any] {
        let codeRef = activeCode.isEmpty ? editorCode : activeCode
        let bpm = StrudelCodeParser.extractBPM(codeRef) ?? StrudelCodeParser.extractBPM(editorCode)
        let beatsPerBar = StrudelCodeParser.extractBeatsPerBar(codeRef)
        let bpmF = Double(bpm ?? 120)
        let barSecs = (60.0 / bpmF) * Double(beatsPerBar)
        let now = Date()
        let sessionElapsed = sessionStartedAt.map { Int(max(0, now.timeIntervalSince($0))) } ?? 0
        let patElapsed = patternStartedAt.map { max(0.0, now.timeIntervalSince($0)) } ?? 0.0
        let patBars = ((patElapsed / barSecs) * 10.0).rounded() / 10.0
        let clockInfo = StudioClock.localClockInfo(date: now)

        let logStart = max(0, setLog.count - agentSetLogTail)
        let serializedLog: [[String: Any]] = setLog[logStart...].map { rec in
            let playedS = Int(max(0, (rec.endedAt ?? now).timeIntervalSince(rec.startedAt)))
            var item: [String: Any] = ["title": rec.title, "bpm": rec.bpm, "playedSeconds": playedS]
            if rec.endedAt == nil { item["active"] = true }
            return item
        }
        let titlesStart = max(0, recentTitles.count - agentSetLogTail)
        let serializedTitles = Array(recentTitles[titlesStart...])

        let manualEdit = manualEditSinceLastTool
        if clearManualEdit { manualEditSinceLastTool = false }

        var payload: [String: Any] = [
            "playbackState": playback.rawValue,
            "title": titleText,
            "activeCode": codeRef,
            "vibe": currentVibe,
            "autoEvolve": prefs.autoEvolve,
            "djBackend": prefs.djBackend.rawValue,
            "manualEditSinceLastTool": manualEdit,
            "clock": [
                "localTime": clockInfo.hhmm,
                "timeOfDay": clockInfo.timeOfDay,
                "beatsPerBar": beatsPerBar,
                "barDurationSeconds": (barSecs * 100.0).rounded() / 100.0,
                "sessionElapsedSeconds": sessionElapsed,
                "currentPatternElapsedSeconds": Int(patElapsed.rounded()),
                "currentPatternBars": patBars,
                "transitionsPlayed": setLog.count,
                "setLogTotal": setLog.count,
                "setLog": serializedLog,
            ] as [String: Any],
            "recentTitles": serializedTitles,
        ]
        if let bpm {
            payload["bpm"] = bpm
        }
        return payload
    }

    // MARK: - Unix Control Socket RPC Dispatch (runs on background client queue)

    private nonisolated func handleControlCommand(_ command: ControlCommand) -> Result<[String: Any], ControlError> {
        switch command {
        case .state:
            return .success(DispatchQueue.main.sync {
                MainActor.assumeIsolated { self.stateSnapshot(clearManualEdit: true) }
            })

        case .stop:
            DispatchQueue.main.sync {
                MainActor.assumeIsolated { self.stopPlayback() }
            }
            return .success(["message": "Stopped playback."])

        case .validate(let code):
            let sem = DispatchSemaphore(value: 0)
            var outcome: Result<[String: Any], ControlError> = .failure(ControlError("Validation timed out."))
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    guard let eng = self.engine else {
                        outcome = .failure(ControlError("Audio engine is not initialized."))
                        sem.signal()
                        return
                    }
                    eng.validate(code: code) { res in
                        switch res {
                        case .success(let problems):
                            outcome = .success(["valid": problems.isEmpty, "problems": problems])
                        case .failure(let err):
                            outcome = .failure(err)
                        }
                        sem.signal()
                    }
                }
            }
            _ = sem.wait(timeout: .now() + .seconds(20))
            return outcome

        case .play(let code, let title, let transition, let cycles):
            let sem = DispatchSemaphore(value: 0)
            var outcome: Result<[String: Any], ControlError> = .failure(ControlError("Playback timed out."))
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    guard let eng = self.engine else {
                        outcome = .failure(ControlError("Audio engine is not initialized."))
                        sem.signal()
                        return
                    }
                    eng.validateAndPlay(code: code, style: transition, cycles: cycles) { res in
                        switch res {
                        case .failure(let err):
                            outcome = .failure(ControlError("Playback failed: \(err.message)"))
                        case .success(.rejected(let problems)):
                            let msg = "Pattern rejected — fix these and call play again:\n- " + problems.joined(separator: "\n- ")
                            outcome = .failure(ControlError(msg))
                        case .success(.played(let conf)):
                            let finalTitle = title ?? self.titleText
                            self.titleText = finalTitle
                            self.editorCode = conf.activeCode
                            self.playback = conf.playback
                            self.activeCode = conf.activeCode
                            self.singleStartedAt = Date()
                            self.singleEvolveTriggered = false
                            self.recordSectionStarted(title: finalTitle, code: conf.activeCode, manualEdit: false)
                            let snap = self.stateSnapshot(clearManualEdit: false)
                            outcome = .success(["message": "Playing \"\(finalTitle)\".", "state": snap])
                        }
                        sem.signal()
                    }
                }
            }
            _ = sem.wait(timeout: .now() + .seconds(600))
            return outcome

        case .sleep(let reqBars, let reqSecs, let note):
            let pre = DispatchQueue.main.sync {
                MainActor.assumeIsolated { self.stateSnapshot(clearManualEdit: false) }
            }
            if (pre["playbackState"] as? String) == PlaybackState.stopped.rawValue {
                return .failure(ControlError(
                    "Nothing is playing right now. Try: algorave play --title \"Opening\" --transition cut 'stack(s(\"bd*4\")).cpm(128/4)'"
                ))
            }
            let bpm = (pre["bpm"] as? Double) ?? Double((pre["bpm"] as? Int) ?? 120)
            let beats = ((pre["clock"] as? [String: Any])?["beatsPerBar"] as? Int) ?? 4
            let (targetSecs, resolvedBars) = StudioClock.resolveSleepDuration(
                bars: reqBars,
                seconds: reqSecs,
                bpm: bpm,
                beatsPerBar: beats
            )

            let coordinator = SleepCoordinator()
            let who = DispatchQueue.main.sync { () -> String in
                MainActor.assumeIsolated {
                    self.activeSleepCoordinator?.abort()
                    self.activeSleepCoordinator = coordinator
                    self.showNextNowButton = true
                    return self.djRunning ? "Live DJ" : "External DJ"
                }
            }
            let (sleptSecs, wake) = coordinator.waitFor(logicalSeconds: targetSecs) { remaining in
                let status = StudioClock.formatSleepStatus(who: who, remainingSeconds: remaining, bars: resolvedBars, note: note)
                DispatchQueue.main.async {
                    MainActor.assumeIsolated {
                        guard self.activeSleepCoordinator === coordinator else { return }
                        self.showNextNowButton = true
                        self.djStatus = status
                    }
                }
            }

            let post = DispatchQueue.main.sync { () -> [String: Any] in
                MainActor.assumeIsolated {
                    if self.activeSleepCoordinator === coordinator {
                        self.activeSleepCoordinator = nil
                    }
                    self.showNextNowButton = false
                    return self.stateSnapshot(clearManualEdit: true)
                }
            }

            var payload: [String: Any] = [
                "sleptSeconds": (sleptSecs * 10.0).rounded() / 10.0,
                "requestedSeconds": (targetSecs * 10.0).rounded() / 10.0,
                "wokenBy": wake.wireValue,
                "state": post,
            ]
            if let resolvedBars {
                payload["bars"] = resolvedBars
            }
            if case .userSteer(let msg) = wake {
                payload["userMessage"] = msg
            }
            return .success(payload)
        }
    }
}
