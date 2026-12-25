import AlgoraveCore
import AppKit
import Foundation
import SwiftUI
import WebKit

struct PlayConfirmation {
    let playback: PlaybackState
    let activeCode: String
    let cycle: Double
    let cps: Double
}

enum ValidateAndPlayOutcome {
    case played(PlayConfirmation)
    case rejected([String])
}

enum EngineEvent {
    case ready
    case state(playback: PlaybackState, activeCode: String, error: String?, cycle: Double)
    case frame(AudioFrame)
    case error(String)
}

private final class WeakScriptMessageHandler: NSObject, WKScriptMessageHandler {
    weak var target: WKScriptMessageHandler?
    init(_ target: WKScriptMessageHandler) {
        self.target = target
    }
    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        target?.userContentController(userContentController, didReceive: message)
    }
}

/// Hidden 1x1 `WKWebView` strictly hosting the shared Strudel 1.3 + Superdough 1.4
/// Web Audio synth engine over loopback `http://127.0.0.1:<port>/index.html`.
@MainActor
final class WebAudioEngine: NSObject, WKScriptMessageHandler, WKNavigationDelegate {
    let webView: WKWebView
    private let allowedOrigin: URL
    private let indexURL: URL
    private let onEvent: (EngineEvent) -> Void

    private var nextCommandID: UInt64 = 1
    private var pending: [UInt64: (Result<[String: Any], ControlError>) -> Void] = [:]
    private var isReady = false
    private var rapidCrashes = 0

    init(indexURL: URL, allowedOrigin: URL, onEvent: @escaping (EngineEvent) -> Void) {
        self.indexURL = indexURL
        self.allowedOrigin = allowedOrigin
        self.onEvent = onEvent

        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.mediaTypesRequiringUserActionForPlayback = []
        config.defaultWebpagePreferences.allowsContentJavaScript = true

        let view = WKWebView(frame: NSRect(x: 0, y: 0, width: 1, height: 1), configuration: config)
        view.setValue(false, forKey: "drawsBackground")
        self.webView = view

        super.init()

        config.userContentController.add(WeakScriptMessageHandler(self), name: "algorave")
        view.navigationDelegate = self
        view.load(URLRequest(url: indexURL))
    }

    func cleanup() {
        webView.stopLoading()
        webView.configuration.userContentController.removeScriptMessageHandler(forName: "algorave")
    }

    func validate(code: String, completion: @escaping (Result<[String], ControlError>) -> Void) {
        sendCommand(["cmd": "validate", "code": code]) { reply in
            switch reply {
            case .success(let data):
                let ok = (data["ok"] as? Bool) ?? false
                if ok {
                    completion(.success([]))
                } else {
                    let problems = (data["problems"] as? [String]) ?? ["Pattern failed validation."]
                    completion(.success(problems))
                }
            case .failure(let err):
                completion(.failure(err))
            }
        }
    }

    func validateAndPlay(
        code: String,
        style: TransitionStyle,
        cycles: Int?,
        completion: @escaping (Result<ValidateAndPlayOutcome, ControlError>) -> Void
    ) {
        var payload: [String: Any] = [
            "cmd": "validate_and_play",
            "code": code,
            "style": style.rawValue,
        ]
        if let cycles {
            payload["cycles"] = cycles
        }
        sendCommand(payload) { reply in
            switch reply {
            case .success(let val):
                if let valid = val["valid"] as? Bool, !valid {
                    let probs = (val["problems"] as? [String]).flatMap { $0.isEmpty ? nil : $0 }
                        ?? ["Pattern failed validation."]
                    completion(.success(.rejected(probs)))
                    return
                }
                let stateRaw = (val["playbackState"] as? String) ?? "playing"
                let playback = PlaybackState(rawValue: stateRaw) ?? .playing
                let activeCode = (val["activeCode"] as? String) ?? code
                let cycle = (val["cycle"] as? Double) ?? 0.0
                let cps = (val["cps"] as? Double) ?? 0.5
                completion(.success(.played(PlayConfirmation(
                    playback: playback,
                    activeCode: activeCode,
                    cycle: cycle,
                    cps: cps
                ))))
            case .failure(let err):
                completion(.failure(err))
            }
        }
    }

    func play(
        code: String,
        style: TransitionStyle,
        cycles: Int?,
        completion: @escaping (Result<Void, ControlError>) -> Void
    ) {
        var payload: [String: Any] = [
            "cmd": "play",
            "code": code,
            "style": style.rawValue,
        ]
        if let cycles {
            payload["cycles"] = cycles
        }
        sendCommand(payload) { reply in
            switch reply {
            case .success: completion(.success(()))
            case .failure(let err): completion(.failure(err))
            }
        }
    }

    func stop() {
        sendCommand(["cmd": "stop"]) { _ in }
    }

    func setAmbient(_ ambient: AmbientSettings) {
        guard isReady else { return }
        sendCommand([
            "cmd": "set_ambient",
            "ambient": [
                "rain": ambient.rain,
                "brown": ambient.brown,
                "pink": ambient.pink,
                "white": ambient.white,
            ],
        ]) { _ in }
    }

    func setMasterGain(_ gain: Double) {
        guard isReady else { return }
        sendCommand(["cmd": "set_master_gain", "gain": gain]) { _ in }
    }

    func setVisible(_ visible: Bool) {
        guard isReady else { return }
        sendCommand(["cmd": "set_visible", "visible": visible]) { _ in }
    }

    private func sendCommand(
        _ payload: [String: Any],
        completion: @escaping (Result<[String: Any], ControlError>) -> Void
    ) {
        let id = nextCommandID
        nextCommandID += 1
        var msg = payload
        msg["id"] = id
        pending[id] = completion

        guard let data = try? JSONSerialization.data(withJSONObject: msg, options: []),
              var jsonStr = String(data: data, encoding: .utf8)
        else {
            pending.removeValue(forKey: id)
            completion(.failure(ControlError("Failed to encode WebAudio command.")))
            return
        }
        jsonStr = jsonStr
            .replacingOccurrences(of: "\u{2028}", with: "\\u2028")
            .replacingOccurrences(of: "\u{2029}", with: "\\u2029")
        let script = "Boolean(window.__algorave && (window.__algorave.command(\(jsonStr)), true))"

        webView.evaluateJavaScript(script) { [weak self] result, error in
            Task { @MainActor [weak self] in
                guard let self else { return }
                if let error {
                    if let cb = self.pending.removeValue(forKey: id) {
                        cb(.failure(ControlError("WebKit JS bridge error: \(error.localizedDescription)")))
                    }
                    return
                }
                if let ok = result as? Bool, ok {
                    return
                }
                if let num = result as? NSNumber, num.boolValue {
                    return
                }
                if let cb = self.pending.removeValue(forKey: id) {
                    cb(.failure(ControlError("Audio engine is starting; try again shortly.")))
                }
            }
        }
    }

    // MARK: - WKScriptMessageHandler

    nonisolated func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage
    ) {
        guard let raw = message.body as? String,
              let data = raw.data(using: .utf8),
              let parsed = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else {
            return
        }
        Task { @MainActor [weak self] in
            self?.handleJSMessage(parsed)
        }
    }

    private func handleJSMessage(_ msg: [String: Any]) {
        let kind = (msg["type"] as? String) ?? ""
        switch kind {
        case "ready":
            isReady = true
            rapidCrashes = 0
            onEvent(.ready)
        case "reply":
            guard let idNum = msg["id"] as? NSNumber else { return }
            let id = idNum.uint64Value
            guard let cb = pending.removeValue(forKey: id) else { return }
            let ok = (msg["ok"] as? Bool) ?? false
            if ok {
                let data = (msg["data"] as? [String: Any]) ?? [:]
                cb(.success(data))
            } else {
                let err = (msg["error"] as? String) ?? "Audio command failed."
                cb(.failure(ControlError(err)))
            }
        case "state":
            let playbackRaw = (msg["playbackState"] as? String) ?? "stopped"
            let playback = PlaybackState(rawValue: playbackRaw) ?? .stopped
            let activeCode = (msg["activeCode"] as? String) ?? ""
            let error = msg["error"] as? String
            let cycle = (msg["cycle"] as? Double) ?? 0.0
            onEvent(.state(playback: playback, activeCode: activeCode, error: error, cycle: cycle))
        case "frame":
            let spectrum = ((msg["spectrum"] as? [NSNumber]) ?? []).map { UInt8(min(255, max(0, $0.intValue))) }
            let waveform = ((msg["waveform"] as? [NSNumber]) ?? []).map { UInt8(min(255, max(0, $0.intValue))) }
            let cycle = (msg["cycle"] as? Double) ?? 0.0
            var ranges: [(Int, Int)] = []
            if let rawRanges = msg["ranges"] as? [[NSNumber]] {
                ranges.reserveCapacity(rawRanges.count)
                for pair in rawRanges where pair.count >= 2 {
                    ranges.append((pair[0].intValue, pair[1].intValue))
                }
            }
            onEvent(.frame(AudioFrame(spectrum: spectrum, waveform: waveform, cycle: cycle, ranges: ranges)))
        case "error":
            let err = (msg["error"] as? String) ?? "Unknown audio engine error."
            onEvent(.error(err))
        default:
            break
        }
    }

    // MARK: - WKNavigationDelegate

    nonisolated func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        guard let url = navigationAction.request.url else {
            decisionHandler(.cancel)
            return
        }
        let sameOrigin = url.scheme == allowedOrigin.scheme
            && url.host == allowedOrigin.host
            && url.port == allowedOrigin.port
        decisionHandler(sameOrigin ? .allow : .cancel)
    }

    nonisolated func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        Task { @MainActor [weak self] in
            guard let self else { return }
            self.isReady = false
            let msg = "WebKit audio process terminated unexpectedly; restarting audio engine."
            let callbacks = Array(self.pending.values)
            self.pending.removeAll()
            for cb in callbacks {
                cb(.failure(ControlError(msg)))
            }
            self.onEvent(.state(playback: .stopped, activeCode: "", error: msg, cycle: 0))
            self.rapidCrashes += 1
            let delay = self.rapidCrashes == 1 ? 0.05 : Double(min(self.rapidCrashes, 6)) * 0.5
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self] in
                guard let self else { return }
                self.webView.load(URLRequest(url: self.indexURL))
            }
        }
    }
}

/// Mounts the hidden 1x1 `WKWebView` inside the window so macOS keeps `AudioWorklet` active.
struct WebAudioHostView: NSViewRepresentable {
    let webView: WKWebView

    func makeNSView(context: Context) -> NSView {
        let container = NSView(frame: NSRect(x: 0, y: 0, width: 1, height: 1))
        webView.frame = container.bounds
        webView.autoresizingMask = [.width, .height]
        container.addSubview(webView)
        return container
    }

    func updateNSView(_ nsView: NSView, context: Context) {}
}
