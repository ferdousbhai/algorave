import AlgoraveCore
import SwiftUI

struct AmbientLayersPopoverView: View {
    @ObservedObject var viewModel: StudioViewModel

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Mix & Ambient Layers")
                .font(.headline)

            sliderRow(title: "Master Volume", value: Binding(
                get: { viewModel.prefs.masterGain },
                set: { viewModel.setMasterGain($0) }
            ))
            Divider()
            sliderRow(title: "Rain", value: Binding(
                get: { viewModel.prefs.ambient.rain },
                set: { viewModel.setAmbient(rain: $0) }
            ))
            sliderRow(title: "Brown Noise", value: Binding(
                get: { viewModel.prefs.ambient.brown },
                set: { viewModel.setAmbient(brown: $0) }
            ))
            sliderRow(title: "Pink Noise", value: Binding(
                get: { viewModel.prefs.ambient.pink },
                set: { viewModel.setAmbient(pink: $0) }
            ))
            sliderRow(title: "White Noise", value: Binding(
                get: { viewModel.prefs.ambient.white },
                set: { viewModel.setAmbient(white: $0) }
            ))
        }
        .padding(14)
        .frame(width: 260)
    }

    private func sliderRow(title: String, value: Binding<Double>) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(title)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Spacer()
                Text("\(Int((value.wrappedValue * 100).rounded()))%")
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(.secondary)
            }
            Slider(value: value, in: 0...1, step: 0.02)
                .controlSize(.small)
        }
    }
}

struct AIEngineSheetView: View {
    @ObservedObject var viewModel: StudioViewModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("AI DJ Engine")
                .font(.title3.weight(.semibold))

            Picker("Engine", selection: Binding(
                get: { viewModel.prefs.djBackend },
                set: { viewModel.setDjBackend($0) }
            )) {
                ForEach(DjBackend.allCases, id: \.self) { backend in
                    Text(backend.displayTitle).tag(backend)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()

            VStack(alignment: .leading, spacing: 8) {
                Label(viewModel.localModelStatusLine, systemImage: viewModel.localModelAvailable ? "checkmark.circle.fill" : "circle.dashed")
                    .foregroundStyle(viewModel.localModelAvailable ? .primary : .secondary)
                    .font(.callout)
                Label(viewModel.cloudAgentStatusLine, systemImage: viewModel.cloudAgentAvailable ? "checkmark.circle.fill" : "circle.dashed")
                    .foregroundStyle(viewModel.cloudAgentAvailable ? .primary : .secondary)
                    .font(.callout)
                Text("Control socket: \(viewModel.socketPath)")
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            }

            HStack {
                Button("Refresh") {
                    viewModel.refreshModelStatus()
                }
                Spacer()
                Button("Done") {
                    dismiss()
                }
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 440)
    }
}

struct SkillsSheetView: View {
    let guides: [SkillGuide]
    @State private var selectedID: String
    @Environment(\.dismiss) private var dismiss

    init(guides: [SkillGuide]) {
        self.guides = guides
        _selectedID = State(initialValue: guides.first?.id ?? "vocabulary")
    }

    var body: some View {
        VStack(spacing: 12) {
            HStack {
                Text("Built-In Strudel Skills")
                    .font(.title3.weight(.semibold))
                Spacer()
                Button("Close") { dismiss() }
                    .keyboardShortcut(.cancelAction)
            }

            if guides.isEmpty {
                ContentUnavailableView(
                    "Guides unavailable",
                    systemImage: "book.closed",
                    description: Text("Run `algorave guide genres` from Terminal.")
                )
            } else {
                Picker("Topic", selection: $selectedID) {
                    ForEach(guides) { guide in
                        Text(guide.title).tag(guide.id)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()

                ScrollView {
                    Text(guides.first(where: { $0.id == selectedID })?.body ?? "")
                        .font(.system(size: 12.5, design: .monospaced))
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .textSelection(.enabled)
                        .padding(12)
                }
                .background(.quaternary.opacity(0.35), in: RoundedRectangle(cornerRadius: 8))
            }
        }
        .padding(18)
        .frame(width: 740, height: 540)
    }
}
