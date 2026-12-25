import AppKit
import Darwin
import SwiftUI

@MainActor
final class AlgoraveAppDelegate: NSObject, NSApplicationDelegate {
    let viewModel = StudioViewModel()

    func applicationDidFinishLaunching(_ notification: Notification) {
        // Prevent SIGPIPE from terminating the app if an external CLI client disconnects mid-sleep.
        Darwin.signal(SIGPIPE, SIG_IGN)
        NSApp.setActivationPolicy(.regular)
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationWillTerminate(_ notification: Notification) {
        viewModel.shutdown()
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }
}

@main
struct AlgoraveApp: App {
    @NSApplicationDelegateAdaptor(AlgoraveAppDelegate.self) private var appDelegate
    @State private var columnVisibility: NavigationSplitViewVisibility = .all

    var body: some Scene {
        WindowGroup("Algorave") {
            StudioView(
                viewModel: appDelegate.viewModel,
                columnVisibility: $columnVisibility
            )
            .frame(minWidth: 820, minHeight: 560)
        }
        .defaultSize(width: 1140, height: 760)
        .commands {
            CommandGroup(replacing: .saveItem) {
                Button("Save Pattern to Library") {
                    appDelegate.viewModel.saveCurrentPattern()
                }
                .keyboardShortcut("s", modifiers: .command)

                Button("Export as .strudel…") {
                    appDelegate.viewModel.exportCurrentPattern()
                }
                .keyboardShortcut("e", modifiers: [.command, .shift])
            }

            CommandMenu("Transport") {
                Button("Play or Apply Pattern") {
                    appDelegate.viewModel.playEditor()
                }
                .keyboardShortcut(.return, modifiers: .command)

                Button("Stop Playback") {
                    appDelegate.viewModel.stopPlayback()
                }
                .keyboardShortcut(".", modifiers: .command)

                Divider()

                Button("Evolve Set / Next Now") {
                    appDelegate.viewModel.triggerEvolutionNow()
                }
                .keyboardShortcut("e", modifiers: .command)

                Button("Focus DJ Prompt") {
                    NotificationCenter.default.post(name: .algoraveFocusPrompt, object: nil)
                }
                .keyboardShortcut("l", modifiers: .command)
            }

            CommandMenu("Studio") {
                Button("Toggle Sidebar") {
                    columnVisibility = (columnVisibility == .detailOnly) ? .all : .detailOnly
                }
                .keyboardShortcut("b", modifiers: .command)

                Button("AI DJ Engine…") {
                    appDelegate.viewModel.showModelSheet = true
                }
                .keyboardShortcut("1", modifiers: .command)

                Button("Built-In Strudel Skills…") {
                    appDelegate.viewModel.showSkillsSheet = true
                }
                .keyboardShortcut("2", modifiers: .command)
            }
        }
    }
}
