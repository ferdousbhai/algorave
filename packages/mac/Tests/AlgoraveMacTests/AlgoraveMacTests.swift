import AlgoraveCore
import Darwin
import Foundation
import XCTest

final class AlgoraveMacTests: XCTestCase {
    private func makeTempDir() throws -> URL {
        let dir = URL(fileURLWithPath: NSTemporaryDirectory(), isDirectory: true)
            .appendingPathComponent("algorave-mac-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        addTeardownBlock {
            try? FileManager.default.removeItem(at: dir)
        }
        return dir
    }

    func testControlSocketPathMatchesRustContract() {
        XCTAssertEqual(
            ControlSocketPath.resolve(
                explicit: " /tmp/custom.sock ",
                runtimeDir: "/run/user/1000",
                tempDir: "/var/folders/ab/cd/T/",
                uid: 501
            ),
            "/tmp/custom.sock"
        )
        XCTAssertEqual(
            ControlSocketPath.resolve(
                explicit: nil,
                runtimeDir: "/run/user/1000/",
                tempDir: "/var/folders/ab/cd/T/",
                uid: 1000
            ),
            "/run/user/1000/algorave/control.sock"
        )
        // macOS default (no XDG_RUNTIME_DIR): strips trailing slash and appends algorave-<uid>/control.sock
        XCTAssertEqual(
            ControlSocketPath.resolve(
                explicit: nil,
                runtimeDir: nil,
                tempDir: "/var/folders/ab/cd12345/T/",
                uid: 501
            ),
            "/var/folders/ab/cd12345/T/algorave-501/control.sock"
        )
        XCTAssertEqual(
            ControlSocketPath.resolve(explicit: "", runtimeDir: nil, tempDir: "/tmp", uid: 501),
            "/tmp/algorave-501/control.sock"
        )
    }

    func testControlFramingParsesCommandsAndRejectsInvalidPayloads() {
        let playJSON = Data("{\"cmd\":\"play\",\"code\":\"s(\\\"bd*4\\\").cpm(132/4)\",\"title\":\"Opening\",\"transition\":\"handoff\",\"cycles\":6}".utf8)
        XCTAssertEqual(
            ControlFraming.parseCommand(from: playJSON),
            .success(.play(code: "s(\"bd*4\").cpm(132/4)", title: "Opening", transition: .handoff, cycles: 6))
        )

        let sleepJSON = Data("{\"cmd\":\"sleep\",\"bars\":16,\"note\":\"Hold groove\"}".utf8)
        XCTAssertEqual(
            ControlFraming.parseCommand(from: sleepJSON),
            .success(.sleep(bars: 16, seconds: nil, note: "Hold groove"))
        )

        let stateJSON = Data("{\"cmd\":\"state\"}".utf8)
        XCTAssertEqual(ControlFraming.parseCommand(from: stateJSON), .success(.state))

        let stopJSON = Data("{\"cmd\":\"stop\"}".utf8)
        XCTAssertEqual(ControlFraming.parseCommand(from: stopJSON), .success(.stop))

        let badPlay = Data("{\"cmd\":\"play\",\"code\":\"   \"}".utf8)
        if case .failure(let err) = ControlFraming.parseCommand(from: badPlay) {
            XCTAssertTrue(err.message.contains("non-empty"))
        } else {
            XCTFail("Expected empty play code to fail")
        }

        let badCycles = Data("{\"cmd\":\"play\",\"code\":\"s(\\\"bd\\\")\",\"cycles\":0}".utf8)
        if case .failure(let err) = ControlFraming.parseCommand(from: badCycles) {
            XCTAssertTrue(err.message.contains("positive integer"))
        } else {
            XCTFail("Expected cycles=0 to fail")
        }

        let badSleepSecs = Data("{\"cmd\":\"sleep\",\"seconds\":-2}".utf8)
        if case .failure(let err) = ControlFraming.parseCommand(from: badSleepSecs) {
            XCTAssertTrue(err.message.contains("positive finite"))
        } else {
            XCTFail("Expected negative sleep seconds to fail")
        }
    }

    func testControlSocketServerRoundtripsAllCommandsAndCleansUpSocket() throws {
        // Use short /tmp path to stay well inside macOS 104-byte sun_path limit.
        let shortDir = URL(fileURLWithPath: "/tmp/ar-\(UUID().uuidString.prefix(8))", isDirectory: true)
        try FileManager.default.createDirectory(at: shortDir, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: shortDir) }

        let sockPath = shortDir.appendingPathComponent("control.sock").path
        let server = try ControlSocketServer(path: sockPath) { cmd in
            switch cmd {
            case .state:
                return .success(["playbackState": "playing", "bpm": 132])
            case .validate(let code):
                return .success(["valid": !code.contains("bad"), "problems": code.contains("bad") ? ["bad sound"] : []])
            case .play(_, let title, let transition, _):
                return .success(["message": "Playing \"\(title ?? "Untitled")\" (\(transition.rawValue))."])
            case .sleep(let bars, _, _):
                return .success(["wokenBy": "elapsed", "bars": bars ?? 16])
            case .stop:
                return .success(["message": "Stopped playback."])
            }
        }

        XCTAssertTrue(ControlSocketClient.isRunning(socketPath: sockPath))

        // Verify socket permissions are owner-private (0600).
        var st = stat()
        XCTAssertEqual(stat(sockPath, &st), 0)
        XCTAssertEqual(st.st_mode & 0o777, 0o600)

        let stateRes = try ControlSocketClient.send(socketPath: sockPath, request: ["cmd": "state"]).get()
        XCTAssertEqual(stateRes["playbackState"] as? String, "playing")
        XCTAssertEqual(stateRes["bpm"] as? Int, 132)

        let validRes = try ControlSocketClient.send(socketPath: sockPath, request: ["cmd": "validate", "code": "s(\"bd*4\")"]).get()
        XCTAssertEqual(validRes["valid"] as? Bool, true)

        let playRes = try ControlSocketClient.send(socketPath: sockPath, request: [
            "cmd": "play",
            "title": "Acid",
            "transition": "cut",
            "code": "s(\"bd*4\").cpm(132/4)",
        ]).get()
        XCTAssertEqual(playRes["message"] as? String, "Playing \"Acid\" (cut).")

        let sleepRes = try ControlSocketClient.send(socketPath: sockPath, request: ["cmd": "sleep", "bars": 8]).get()
        XCTAssertEqual(sleepRes["wokenBy"] as? String, "elapsed")
        XCTAssertEqual(sleepRes["bars"] as? Int, 8)

        let stopRes = try ControlSocketClient.send(socketPath: sockPath, request: ["cmd": "stop"]).get()
        XCTAssertEqual(stopRes["message"] as? String, "Stopped playback.")

        let errRes = ControlSocketClient.send(socketPath: sockPath, request: ["cmd": "bogus"])
        if case .failure(let err) = errRes {
            XCTAssertTrue(err.message.contains("unknown control command"))
        } else {
            XCTFail("Expected unknown command error")
        }

        server.stop()
        XCTAssertFalse(FileManager.default.fileExists(atPath: sockPath))

        let regularPath = shortDir.appendingPathComponent("keep.txt").path
        try Data("keep".utf8).write(to: URL(fileURLWithPath: regularPath))
        XCTAssertThrowsError(try ControlSocketServer(path: regularPath) { _ in .success([:]) })
        XCTAssertEqual(try Data(contentsOf: URL(fileURLWithPath: regularPath)), Data("keep".utf8))
    }

    func testSamplePathValidatorRejectsTraversalAndResolvesPinnedCommits() {
        for bad in [
            "/samples/dirt/../etc/passwd",
            "/samples/dirt/%2e%2e/secret.wav",
            "/samples/dirt/a\\b.wav",
            "/samples/unknown/bd.wav",
            "/etc/passwd",
        ] {
            if case .success = SamplePathValidator.validate(requestPath: bad) {
                XCTFail("Expected unsafe path to be rejected: \(bad)")
            }
        }

        switch SamplePathValidator.validate(requestPath: "/samples/dirt/bd/BT0A0A7.wav") {
        case .success(let sample):
            XCTAssertEqual(sample.pack, "dirt")
            XCTAssertEqual(sample.segments, ["bd", "BT0A0A7.wav"])
            XCTAssertEqual(sample.mime, "audio/wav")
            XCTAssertTrue(sample.upstreamURL.absoluteString.contains(SamplePathValidator.dirtCommit))
        case .failure(let err):
            XCTFail("Unexpected failure: \(err)")
        }
    }

    func testEngineResourceLocatorAndLoopbackAssetServerServeSharedEngineBundle() throws {
        // Resolve directly from the repository checkout (packages/mac -> ../../engine/dist).
        let resources = EngineResourcePaths.resolve()
        XCTAssertTrue(FileManager.default.fileExists(atPath: resources.engineDir.appendingPathComponent("engine.js").path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: resources.engineDir.appendingPathComponent("superdough-worklets.js").path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: resources.manifestsDir.appendingPathComponent("dirt.json").path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: resources.presetsFile.path))

        let catalog = resources.loadPresetCatalog()
        XCTAssertGreaterThanOrEqual(catalog.vibes.count, 8)
        XCTAssertGreaterThanOrEqual(catalog.patterns.count, 12)
        for p in catalog.patterns {
            XCTAssertEqual(StrudelCodeParser.extractBPM(p.code), p.bpm, "BPM mismatch for \(p.title)")
        }

        let guides = SkillGuide.loadAll(from: resources.skillsDir)
        XCTAssertEqual(guides.count, 4)

        // Spin up loopback asset server and verify HTTP GET for index.html, engine.js, manifests, and 403 traversal block.
        let cacheDir = try makeTempDir()
        let server = try EngineAssetServer(resources: resources, cacheRoot: cacheDir, offlineOnly: true)
        defer { server.stop() }
        XCTAssertGreaterThan(server.port, 0)
        XCTAssertEqual(server.originURL.host, "127.0.0.1")

        let exp = expectation(description: "fetch engine index")
        URLSession.shared.dataTask(with: server.indexURL) { data, response, error in
            XCTAssertNil(error)
            let http = response as? HTTPURLResponse
            XCTAssertEqual(http?.statusCode, 200)
            XCTAssertNil(http?.value(forHTTPHeaderField: "Access-Control-Allow-Origin"))
            XCTAssertTrue((data?.count ?? 0) > 50)
            exp.fulfill()
        }.resume()
        wait(for: [exp], timeout: 5.0)

        let manifestRes = server.resolveAsset("/samples/manifests/dirt.json")
        if case .success(let asset) = manifestRes {
            XCTAssertEqual(asset.mime, "application/json")
            XCTAssertGreaterThan(asset.data.count, 10_000)
        } else {
            XCTFail("Expected dirt.json manifest to resolve")
        }

        let badRes = server.resolveAsset("/samples/dirt/%2e%2e/secret.wav")
        if case .success = badRes {
            XCTFail("Expected traversal to fail")
        }
    }

    func testPresetsParserOfflineMatcherAndAtomicStore() throws {
        XCTAssertEqual(StrudelCodeParser.extractBPM("stack(s(\"bd\")).cpm(132/4)"), 132)
        XCTAssertEqual(StrudelCodeParser.extractBPM("stack(s(\"piano\")).cpm(108/3)"), 108)
        XCTAssertEqual(StrudelCodeParser.extractBPM("stack(s(\"bd\")).cpm(30)"), 120)
        XCTAssertEqual(StrudelCodeParser.extractBeatsPerBar("stack(s(\"piano\")).cpm(108/3)"), 3)
        XCTAssertEqual(StrudelCodeParser.extractBeatsPerBar("stack(s(\"bd\")).cpm(132/4)"), 4)
        XCTAssertEqual(StrudelCodeParser.patternFilename(title: "Warehouse 4AM!"), "warehouse-4am.strudel")

        let catalog = EngineResourcePaths.resolve().loadPresetCatalog()
        XCTAssertEqual(OfflinePresetMatcher.match(query: "squelching 303 acid rave", catalog: catalog)?.id, "acid-basement")
        XCTAssertEqual(OfflinePresetMatcher.match(query: "168 bpm liquid jungle amen breaks", catalog: catalog)?.id, "amen-sunrise")
        XCTAssertEqual(OfflinePresetMatcher.match(query: "calm drumless ambient piano", catalog: catalog)?.id, "ambient-drift-keys")

        let dir = try makeTempDir()
        let store = StudioStore(dataDir: dir)
        let saved = try store.savePattern(title: "Mac Acid", code: "s(\"bd*4\").cpm(136/4)")
        XCTAssertEqual(try store.loadLibrary().count, 1)
        XCTAssertEqual(try store.loadLibrary().first?.title, "Mac Acid")

        var prefs = store.loadPrefs()
        XCTAssertTrue(prefs.autoEvolve)
        XCTAssertEqual(prefs.djBackend, .auto)
        prefs.autoEvolve = false
        prefs.djBackend = .local
        prefs.masterGain = 0.72
        prefs.ambient.rain = 0.35
        try store.savePrefs(prefs)
        XCTAssertEqual(store.loadPrefs(), prefs)

        let removed = try store.deletePattern(id: saved.id)
        XCTAssertNotNil(removed)
        XCTAssertTrue(try store.loadLibrary().isEmpty)
        try store.restorePattern(saved)
        XCTAssertEqual(try store.loadLibrary().count, 1)
    }

    func testDamagedLibraryThrowsAndIsNeverOverwritten() throws {
        let dir = try makeTempDir()
        let store = StudioStore(dataDir: dir)
        let saved = try store.savePattern(title: "Kept", code: "s(\"bd*4\")")
        let file = dir.appendingPathComponent("library.json")
        let damaged = Data("[{\"id\":\"pat-1\"}]".utf8)
        try damaged.write(to: file)

        XCTAssertThrowsError(try store.loadLibrary())
        XCTAssertThrowsError(try store.savePattern(title: "New", code: "s(\"hh*8\")"))
        XCTAssertThrowsError(try store.deletePattern(id: saved.id))
        XCTAssertThrowsError(try store.restorePattern(saved))
        XCTAssertEqual(try Data(contentsOf: file), damaged)
    }

    func testSleepCoordinatorWakesOnSteerAndNext() {
        let coord = SleepCoordinator(sleepScale: 0.05)
        let exp = expectation(description: "woken by steer")
        DispatchQueue.global().async {
            let (_, reason) = coord.waitFor(logicalSeconds: 10.0) { _ in }
            XCTAssertEqual(reason, .userSteer("more acid"))
            exp.fulfill()
        }
        DispatchQueue.global().asyncAfter(deadline: .now() + 0.05) {
            coord.steer("more acid")
        }
        wait(for: [exp], timeout: 3.0)
    }
}
