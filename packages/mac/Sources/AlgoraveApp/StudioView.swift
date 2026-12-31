import AlgoraveCore
import SwiftUI

struct StudioView: View {
    @ObservedObject var viewModel: StudioViewModel
    @Binding var columnVisibility: NavigationSplitViewVisibility
    @FocusState private var promptFocused: Bool
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        NavigationSplitView(columnVisibility: $columnVisibility) {
            sidebarView
                .navigationSplitViewColumnWidth(min: 236, ideal: 276, max: 330)
        } detail: {
            stageView
        }
        .toolbar {
            ToolbarItem(placement: .navigation) {
                Button {
                    viewModel.showModelSheet = true
                } label: {
                    HStack(spacing: 6) {
                        Circle()
                            .fill(viewModel.modelBadgeHealthy ? Color.green : Color.orange)
                            .frame(width: 7, height: 7)
                        Text(viewModel.modelBadgeLabel)
                            .font(.callout)
                            .foregroundStyle(.secondary)
                    }
                    .padding(.horizontal, 6)
                }
                .buttonStyle(.borderless)
                .help("Choose AI DJ engine")
            }

            ToolbarItem(placement: .principal) {
                HStack(spacing: 8) {
                    TextField("Pattern title", text: $viewModel.titleText)
                        .textFieldStyle(.plain)
                        .font(.headline)
                        .frame(minWidth: 160, maxWidth: 260)
                        .onChange(of: viewModel.titleText) { _, _ in
                            viewModel.onTitleChanged()
                        }

                    Text("\(viewModel.estimatedBPM) BPM")
                        .font(.system(size: 11.5, weight: .medium, design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 6)
                }
            }

            ToolbarItemGroup(placement: .primaryAction) {
                Button(viewModel.playButtonTitle) {
                    viewModel.playEditor()
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.regular)
                .help("Play or apply pattern (⌘↩)")

                Button {
                    viewModel.stopPlayback()
                } label: {
                    Image(systemName: "stop.fill")
                }
                .disabled(!viewModel.playback.isActive)
                .help("Stop playback (⌘.)")

                Button {
                    viewModel.showAmbientPopover.toggle()
                } label: {
                    Image(systemName: "headphones")
                }
                .popover(isPresented: $viewModel.showAmbientPopover) {
                    AmbientLayersPopoverView(viewModel: viewModel)
                }
                .help("Ambient noise layers and volume")

                Button {
                    viewModel.showSkillsSheet = true
                } label: {
                    Image(systemName: "book")
                }
                .help("Browse built-in Strudel skills (⌘2)")

                Button {
                    viewModel.saveCurrentPattern()
                } label: {
                    Image(systemName: "square.and.arrow.down")
                }
                .help("Save pattern to library (⌘S)")

                Button {
                    viewModel.exportCurrentPattern()
                } label: {
                    Image(systemName: "arrow.up.doc")
                }
                .help("Export pattern as .strudel file (⇧⌘E)")
            }
        }
        .sheet(isPresented: $viewModel.showModelSheet) {
            AIEngineSheetView(viewModel: viewModel)
        }
        .sheet(isPresented: $viewModel.showSkillsSheet) {
            SkillsSheetView(guides: viewModel.guides)
        }
        .onReceive(NotificationCenter.default.publisher(for: .algoraveFocusPrompt)) { _ in
            promptFocused = true
        }
    }

    // MARK: - Sidebar

    private var sidebarView: some View {
        VStack(spacing: 10) {
            Picker("Library", selection: $viewModel.sidebarTab) {
                ForEach(SidebarTab.allCases, id: \.self) { tab in
                    Text(tab.rawValue).tag(tab)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .padding(.horizontal, 10)
            .padding(.top, 10)

            ScrollView {
                LazyVStack(spacing: 4) {
                    switch viewModel.sidebarTab {
                    case .vibes:
                        ForEach(viewModel.catalog.vibes) { vibe in
                            vibeRow(vibe)
                        }
                    case .presets:
                        ForEach(viewModel.catalog.patterns) { preset in
                            presetRow(preset)
                        }
                    case .saved:
                        switch viewModel.library {
                        case .failure(let error):
                            ContentUnavailableView(error.localizedDescription, systemImage: "exclamationmark.triangle")
                                .padding(.top, 36)
                        case .success(let saved) where saved.isEmpty:
                            ContentUnavailableView(
                                "No saved patterns yet",
                                systemImage: "doc.text",
                                description: Text("Press ⌘S to save the current pattern.")
                            )
                            .padding(.top, 36)
                        case .success(let saved):
                            ForEach(saved) { item in
                                savedRow(item)
                            }
                        }
                    }
                }
                .padding(.horizontal, 8)
                .padding(.bottom, 12)
            }
        }
    }

    private func vibeRow(_ vibe: VibeSuggestion) -> some View {
        let isPlaying = viewModel.playback.isActive && viewModel.currentVibe == vibe.title
        return Button {
            viewModel.playVibe(vibe)
        } label: {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(vibe.title)
                        .font(.callout.weight(isPlaying ? .semibold : .medium))
                        .lineLimit(1)
                    Spacer()
                    Text(vibe.tag.uppercased())
                        .font(.system(size: 10, weight: .semibold))
                        .tracking(0.8)
                        .foregroundStyle(.secondary)
                }
                Text(vibe.subtitle)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            .padding(.vertical, 8)
            .padding(.horizontal, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                RoundedRectangle(cornerRadius: 7)
                    .fill(isPlaying ? Color.accentColor.opacity(0.14) : Color.clear)
            )
            .overlay(alignment: .leading) {
                if isPlaying {
                    Capsule()
                        .fill(Color.accentColor)
                        .frame(width: 2.5, height: 18)
                }
            }
        }
        .buttonStyle(.plain)
    }

    private func presetRow(_ preset: PresetPattern) -> some View {
        let isPlaying = viewModel.playback.isActive && viewModel.titleText == preset.title
        return HStack(spacing: 6) {
            Button {
                viewModel.loadAndPlayPattern(title: preset.title, code: preset.code, style: .handoff)
            } label: {
                VStack(alignment: .leading, spacing: 2) {
                    Text(preset.title)
                        .font(.callout.weight(isPlaying ? .semibold : .medium))
                        .lineLimit(1)
                    Text("\(preset.mood) · \(preset.bpm) BPM")
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
                .padding(.vertical, 8)
                .padding(.horizontal, 10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(
                    RoundedRectangle(cornerRadius: 7)
                        .fill(isPlaying ? Color.accentColor.opacity(0.14) : Color.clear)
                )
            }
            .buttonStyle(.plain)

            Button("Riff") {
                viewModel.riffPreset(preset)
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .help("Play this preset and evolve it continuously with AI")
        }
    }

    private func savedRow(_ item: SavedPattern) -> some View {
        HStack(spacing: 6) {
            Button {
                viewModel.loadAndPlayPattern(title: item.title, code: item.code, style: .handoff)
            } label: {
                Text(item.title)
                    .font(.callout.weight(.medium))
                    .lineLimit(1)
                    .padding(.vertical, 8)
                    .padding(.horizontal, 10)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .buttonStyle(.plain)

            Button {
                viewModel.deleteSavedPattern(item)
            } label: {
                Image(systemName: "trash")
                    .foregroundStyle(.secondary)
            }
            .buttonStyle(.borderless)
            .help("Delete saved pattern")
        }
    }

    // MARK: - Main Stage

    private var stageView: some View {
        ZStack(alignment: .topTrailing) {
            // Hidden 1x1 WebKit Strudel AudioWorklet engine host (zero visible footprint).
            if let engine = viewModel.engine {
                WebAudioHostView(webView: engine.webView)
                    .frame(width: 1, height: 1)
                    .opacity(0.01)
                    .allowsHitTesting(false)
            }

            VStack(spacing: 14) {
                VisualizerView(model: viewModel.visualizer)

                if let err = viewModel.errorMessage {
                    HStack(spacing: 8) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .foregroundStyle(.red)
                        Text(err)
                            .font(.callout)
                            .lineLimit(3)
                        Spacer()
                        Button("Dismiss") { viewModel.errorMessage = nil }
                            .buttonStyle(.borderless)
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(Color.red.opacity(0.10), in: RoundedRectangle(cornerRadius: 8))
                }

                StrudelEditorView(
                    text: $viewModel.editorCode,
                    highlightRanges: viewModel.activeHighlightRanges,
                    onUserEdit: { viewModel.onEditorEditedByUser() }
                )
                .frame(maxWidth: .infinity, maxHeight: .infinity)

                djConsoleView
            }
            .padding(.horizontal, 22)
            .padding(.vertical, 16)

            if let toast = viewModel.toastMessage {
                HStack(spacing: 10) {
                    Text(toast)
                        .font(.callout)
                    if viewModel.undoDeletedPattern != nil {
                        Button("Undo") {
                            viewModel.restoreDeletedPattern()
                        }
                        .buttonStyle(.borderless)
                        .fontWeight(.semibold)
                    }
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .background(.regularMaterial, in: Capsule())
                .shadow(radius: 6, y: 2)
                .padding(16)
            }
        }
    }

    // MARK: - Raised DJ Console

    private var djConsoleView: some View {
        VStack(spacing: 10) {
            if !viewModel.djStatus.isEmpty || viewModel.djRunning || !viewModel.djTools.isEmpty || viewModel.showNextNowButton {
                HStack(spacing: 8) {
                    if viewModel.djRunning && !viewModel.showNextNowButton {
                        ProgressView()
                            .controlSize(.small)
                    }
                    Text(viewModel.djStatus)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                        .frame(maxWidth: .infinity, alignment: .leading)

                    ForEach(viewModel.djTools) { pill in
                        Text(pill.summary)
                            .font(.system(size: 11, design: .monospaced))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(
                                pill.status == .error ? Color.red.opacity(0.12) : Color.primary.opacity(0.06),
                                in: RoundedRectangle(cornerRadius: 5)
                            )
                            .foregroundStyle(pill.status == .error ? .red : .secondary)
                    }

                    if viewModel.showNextNowButton {
                        Button("Next now") {
                            _ = viewModel.wakeDjNow()
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.small)
                        .help("Wake the live DJ to transition now (⌘E)")
                    }
                }
            }

            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    ForEach(LiveNudge.all) { nudge in
                        Button(nudge.label) {
                            viewModel.submitPrompt(nudge.prompt, quietAuto: false)
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }
                }
            }

            HStack(spacing: 10) {
                Toggle("Auto-Evolve", isOn: Binding(
                    get: { viewModel.prefs.autoEvolve },
                    set: { viewModel.setAutoEvolve($0) }
                ))
                .toggleStyle(.switch)
                .controlSize(.small)
                .help("Automatically evolve and crossfade fresh variations in real time")

                TextField("Describe a vibe, tempo, mood, or live shift…", text: $viewModel.promptText)
                    .textFieldStyle(.plain)
                    .font(.body)
                    .focused($promptFocused)
                    .onSubmit {
                        viewModel.onSendOrCancel(fromEnter: true)
                    }

                Button(viewModel.djRunning && !viewModel.showNextNowButton ? "Cancel" : "Compose") {
                    viewModel.onSendOrCancel(fromEnter: false)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.regular)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 13)
        .background(
            RoundedRectangle(cornerRadius: 12)
                .fill(colorScheme == .dark ? Color(nsColor: .controlBackgroundColor) : Color(nsColor: .textBackgroundColor))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 12)
                .strokeBorder(
                    promptFocused ? Color.accentColor.opacity(0.55) : Color.primary.opacity(0.10),
                    lineWidth: 1
                )
        )
        .shadow(color: .black.opacity(colorScheme == .dark ? 0.35 : 0.08), radius: 14, y: 4)
    }
}

extension Notification.Name {
    static let algoraveFocusPrompt = Notification.Name("com.ferdousbhai.algorave.focusPrompt")
}
