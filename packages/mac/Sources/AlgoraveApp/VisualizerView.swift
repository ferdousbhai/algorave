import AlgoraveCore
import AppKit
import SwiftUI

private struct RGBColor {
    let r: Double
    let g: Double
    let b: Double

    func color(alpha: Double) -> Color {
        Color(.sRGB, red: r, green: g, blue: b, opacity: max(0, min(1, alpha)))
    }
}

private struct LuminousPalette {
    let phase: RGBColor
    let cool: RGBColor
    let warm: RGBColor
    let core: RGBColor
    let ink: RGBColor
    let isLight: Bool

    static func make(playback: PlaybackState, isLight: Bool) -> LuminousPalette {
        let accent = extractRGB(NSColor.controlAccentColor) ?? RGBColor(r: 0.98, g: 0.78, b: 0.12)
        let danger = extractRGB(NSColor.systemRed) ?? RGBColor(r: 0.95, g: 0.35, b: 0.45)
        let ink = isLight ? RGBColor(r: 0.14, g: 0.14, b: 0.17) : RGBColor(r: 0.92, g: 0.92, b: 0.96)
        let base: RGBColor
        switch playback {
        case .error: base = danger
        case .transitioning: base = hslShift(accent, turn: 0.05, lift: 0.03)
        default: base = accent
        }
        let warm = hslShift(base, turn: -0.095, lift: 0.0)
        let cool = hslShift(base, turn: 0.095, lift: 0.02)
        let core: RGBColor
        if isLight {
            core = scaleLightness(base, factor: 0.68)
        } else {
            let lifted = scaleLightness(base, factor: 1.85)
            core = lerpRGB(base, lifted, 0.65)
        }
        return LuminousPalette(phase: base, cool: cool, warm: warm, core: core, ink: ink, isLight: isLight)
    }

    private static func extractRGB(_ color: NSColor) -> RGBColor? {
        guard let srgb = color.usingColorSpace(.sRGB) else { return nil }
        return RGBColor(r: Double(srgb.redComponent), g: Double(srgb.greenComponent), b: Double(srgb.blueComponent))
    }
}

/// Smoothed audio telemetry state for the native SwiftUI Canvas visualizer.
@MainActor
final class VisualizerModel: ObservableObject {
    @Published private(set) var playback: PlaybackState = .stopped
    @Published private(set) var bpm: Int?
    @Published private(set) var cycle: Double = 0.0
    @Published private(set) var display: [Double] = Array(repeating: 0.0, count: 48)
    @Published private(set) var peaks: [Double] = Array(repeating: 0.0, count: 48)
    @Published private(set) var waveform: [Double] = Array(repeating: 0.0, count: 64)
    @Published private(set) var subEnergy: Double = 0.0
    @Published private(set) var midEnergy: Double = 0.0
    @Published private(set) var highEnergy: Double = 0.0

    func setState(_ playback: PlaybackState, bpm: Int?, cycle: Double) {
        self.playback = playback
        self.bpm = bpm
        self.cycle = cycle
        if !playback.isActive {
            display = Array(repeating: 0.0, count: 48)
            peaks = Array(repeating: 0.0, count: 48)
            waveform = Array(repeating: 0.0, count: 64)
            subEnergy = 0
            midEnergy = 0
            highEnergy = 0
        }
    }

    func pushFrame(_ frame: AudioFrame) {
        if !frame.spectrum.isEmpty {
            let n = frame.spectrum.count
            if display.count != n {
                display = Array(repeating: 0.0, count: n)
                peaks = Array(repeating: 0.0, count: n)
            }
            for i in 0..<n {
                let target = Double(frame.spectrum[i]) / 255.0
                let rate = target > display[i] ? 0.42 : 0.12
                display[i] += (target - display[i]) * rate
                if display[i] >= peaks[i] {
                    peaks[i] = display[i]
                } else {
                    peaks[i] = max(display[i], peaks[i] - 0.011)
                }
            }
            let subEnd = max(1, n / 5)
            let midEnd = min(n, max(subEnd + 1, (n * 3) / 5))
            let sub = mean(display[..<subEnd])
            let mid = mean(display[subEnd..<midEnd])
            let high = mean(display[midEnd...])
            subEnergy += (sub - subEnergy) * 0.32
            midEnergy += (mid - midEnergy) * 0.28
            highEnergy += (high - highEnergy) * 0.30
        }
        if !frame.waveform.isEmpty {
            if waveform.count != frame.waveform.count {
                waveform = Array(repeating: 0.0, count: frame.waveform.count)
            }
            for i in 0..<frame.waveform.count {
                let norm = (Double(frame.waveform[i]) - 128.0) / 128.0
                waveform[i] += (norm - waveform[i]) * 0.58
            }
        }
        cycle = frame.cycle
    }
}

struct VisualizerView: View {
    @ObservedObject var model: VisualizerModel
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        VStack(spacing: 4) {
            HStack(spacing: 8) {
                Text(model.playback.badgeLabel)
                    .font(.system(size: 10.5, weight: .semibold, design: .monospaced))
                    .tracking(1.6)
                    .foregroundStyle(statusColor)
                Spacer()
                Text(metaText)
                    .font(.system(size: 11, weight: .regular, design: .monospaced))
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
            }
            .padding(.horizontal, 2)

            Canvas { context, size in
                drawVisualizer(context: &context, size: size)
            }
            .frame(height: 140)
            .accessibilityLabel("Audio spectrum and oscilloscope visualizer")
        }
    }

    private var statusColor: Color {
        switch model.playback {
        case .playing: return .accentColor
        case .transitioning: return .orange
        case .error: return .red
        default: return .secondary
        }
    }

    private var metaText: String {
        guard model.playback.isActive else {
            return "Press Play or pick a vibe"
        }
        let bpmVal = model.bpm ?? 120
        return String(format: "%d BPM  ·  Cycle %.1f", bpmVal, model.cycle)
    }

    private func drawVisualizer(context: inout GraphicsContext, size: CGSize) {
        let w = Double(size.width)
        let h = Double(size.height)
        guard w > 2, h > 2 else { return }

        let midY = h * 0.52
        let pal = LuminousPalette.make(playback: model.playback, isLight: colorScheme == .light)

        guard model.playback.isActive else {
            drawIdleHorizon(context: &context, w: w, h: h, midY: midY, pal: pal)
            return
        }

        let energy = mean(model.display[...])
        let pulse = max(0.35, min(1.35, 0.35 + energy * 1.15 + model.subEnergy * 0.35))
        let turn = model.cycle * 2.0 * Double.pi
        let transitioning = model.playback == .transitioning

        drawAmbientAir(context: &context, w: w, h: h, midY: midY, pal: pal, pulse: pulse)
        drawHarmonicRibbons(context: &context, w: w, h: h, midY: midY, pal: pal, turn: turn, pulse: pulse, transitioning: transitioning)
        drawSpectrumField(context: &context, w: w, h: h, midY: midY, pal: pal)
        drawOscilloscopeTrace(context: &context, w: w, h: h, midY: midY, pal: pal, pulse: pulse)
        drawFloatingMotes(context: &context, w: w, h: h, midY: midY, pal: pal, energy: energy, turn: turn)
    }

    private func drawIdleHorizon(context: inout GraphicsContext, w: Double, h: Double, midY: Double, pal: LuminousPalette) {
        let center = CGPoint(x: w * 0.5, y: midY)
        let grad = Gradient(stops: [
            .init(color: pal.phase.color(alpha: pal.isLight ? 0.055 : 0.065), location: 0.0),
            .init(color: pal.phase.color(alpha: 0.0), location: 1.0),
        ])
        context.drawLayer { layer in
            layer.translateBy(x: center.x, y: center.y)
            layer.scaleBy(x: 1.0, y: max(0.08, min(0.5, (h * 0.42) / w)))
            let r = w * 0.36
            let rect = CGRect(x: -r, y: -r, width: r * 2, height: r * 2)
            layer.fill(Path(ellipseIn: rect), with: .radialGradient(grad, center: .zero, startRadius: 0, endRadius: r))
        }

        var line = Path()
        line.move(to: CGPoint(x: 0, y: midY))
        line.addLine(to: CGPoint(x: w, y: midY))
        let horizon = Gradient(stops: [
            .init(color: pal.ink.color(alpha: 0.0), location: 0.0),
            .init(color: pal.ink.color(alpha: 0.11), location: 0.16),
            .init(color: pal.phase.color(alpha: pal.isLight ? 0.32 : 0.36), location: 0.50),
            .init(color: pal.ink.color(alpha: 0.11), location: 0.84),
            .init(color: pal.ink.color(alpha: 0.0), location: 1.0),
        ])
        context.stroke(
            line,
            with: .linearGradient(horizon, startPoint: CGPoint(x: 0, y: midY), endPoint: CGPoint(x: w, y: midY)),
            lineWidth: 1.0
        )
    }

    private func drawAmbientAir(context: inout GraphicsContext, w: Double, h: Double, midY: Double, pal: LuminousPalette, pulse: Double) {
        let scale = pal.isLight ? 0.55 : 1.0
        let grad = Gradient(stops: [
            .init(color: pal.phase.color(alpha: min(0.24, 0.16 * pulse * scale)), location: 0.0),
            .init(color: pal.phase.color(alpha: min(0.13, 0.085 * pulse * scale)), location: 0.36),
            .init(color: pal.cool.color(alpha: min(0.06, 0.035 * pulse * scale)), location: 0.70),
            .init(color: pal.warm.color(alpha: 0.0), location: 1.0),
        ])
        context.drawLayer { layer in
            layer.translateBy(x: w * 0.5, y: midY)
            layer.scaleBy(x: 1.0, y: max(0.08, min(0.6, (0.68 * h) / w)))
            let r = w * 0.52
            let rect = CGRect(x: -r, y: -r, width: r * 2, height: r * 2)
            layer.fill(Path(ellipseIn: rect), with: .radialGradient(grad, center: .zero, startRadius: 0, endRadius: r))
        }
    }

    private func drawHarmonicRibbons(
        context: inout GraphicsContext,
        w: Double,
        h: Double,
        midY: Double,
        pal: LuminousPalette,
        turn: Double,
        pulse: Double,
        transitioning: Bool
    ) {
        let ampMax = h * 0.40
        let steps = 64
        let tones = [pal.cool, pal.warm, pal.phase]
        let bands = [
            max(0.14, min(1.0, 0.14 + model.highEnergy * 0.86)),
            max(0.18, min(1.0, 0.18 + model.subEnergy * 0.92)),
            max(0.16, min(1.0, 0.16 + model.midEnergy * 0.88)),
        ]
        let freqs = [2.6, 1.35, 1.95]
        let speeds = [1.55, -0.85, 1.15]
        let boost = transitioning ? 1.32 : 1.0

        for r in 0..<3 {
            let tone = tones[r]
            let band = bands[r]
            let freq = freqs[r]
            let speed = speeds[r]
            let phaseOff = Double(r) * 2.094

            var pts: [CGPoint] = []
            pts.reserveCapacity(steps + 1)
            for i in 0...steps {
                let u = Double(i) / Double(steps)
                let x = u * w
                let spec = sampleDisplay(model.display, u: u)
                let env = taper(u)
                let carrier = sin(u * 2.0 * Double.pi * freq + turn * speed + phaseOff)
                let harmonic = 0.34 * sin(u * 2.0 * Double.pi * (freq * 2.0 + 0.5) - turn * speed * 1.7 + phaseOff)
                let yOff = env * ampMax * boost * (0.22 * band + 0.64 * spec) * (carrier + harmonic)
                pts.append(CGPoint(x: x, y: midY + yOff))
            }

            var veilPath = Path()
            veilPath.move(to: CGPoint(x: 0, y: midY))
            for pt in pts { veilPath.addLine(to: pt) }
            veilPath.addLine(to: CGPoint(x: w, y: midY))
            veilPath.closeSubpath()

            let veilAlpha = (pal.isLight ? 0.055 : 0.075) * (0.55 + 0.45 * band)
            let veilGrad = Gradient(stops: [
                .init(color: tone.color(alpha: 0.0), location: 0.0),
                .init(color: tone.color(alpha: veilAlpha * 0.65), location: 0.20),
                .init(color: tone.color(alpha: veilAlpha), location: 0.50),
                .init(color: tone.color(alpha: veilAlpha * 0.65), location: 0.80),
                .init(color: tone.color(alpha: 0.0), location: 1.0),
            ])
            context.fill(
                veilPath,
                with: .linearGradient(veilGrad, startPoint: .zero, endPoint: CGPoint(x: w, y: 0))
            )

            var strokePath = Path()
            if let first = pts.first {
                strokePath.move(to: first)
                for pt in pts.dropFirst() { strokePath.addLine(to: pt) }
            }

            let sleeves: [(Double, Double)] = pal.isLight
                ? [(7.0, 0.045), (3.0, 0.11), (1.15, 0.44)]
                : [(8.5, 0.055), (3.6, 0.14), (1.2, 0.56)]
            let centerTone = lerpRGB(tone, pal.core, 0.35)
            for (widthPx, alphaBase) in sleeves {
                let a = min(0.95, alphaBase * (0.55 + 0.45 * pulse))
                let along = Gradient(stops: [
                    .init(color: tone.color(alpha: 0.0), location: 0.0),
                    .init(color: tone.color(alpha: a * 0.62), location: 0.18),
                    .init(color: centerTone.color(alpha: a), location: 0.50),
                    .init(color: tone.color(alpha: a * 0.62), location: 0.82),
                    .init(color: tone.color(alpha: 0.0), location: 1.0),
                ])
                context.stroke(
                    strokePath,
                    with: .linearGradient(along, startPoint: .zero, endPoint: CGPoint(x: w, y: 0)),
                    style: StrokeStyle(lineWidth: widthPx, lineCap: .round, lineJoin: .round)
                )
            }
        }
    }

    private func drawSpectrumField(context: inout GraphicsContext, w: Double, h: Double, midY: Double, pal: LuminousPalette) {
        let bars = max(1, model.display.count)
        let barAmp = h * 0.39
        let step = w / Double(bars)
        let barW = max(1.5, min(4.5, step * 0.34))
        let capR = min(2.5, barW * 0.5)

        for (idx, level) in model.display.enumerated() {
            let u = (Double(idx) + 0.5) / Double(bars)
            let edgeSin = sin(Double.pi * u)
            let edgeLift = 0.40 + 0.60 * pow(max(0, edgeSin), 0.55)
            let edgeAlpha = pow(max(0, edgeSin), 0.35)
            let scaled = max(0.0, min(1.0, level * edgeLift))
            let halfH = max(1.2, scaled * barAmp)
            let x = Double(idx) * step + (step - barW) * 0.5
            let y = midY - halfH
            let totalH = halfH * 2.0

            let barRGB = spectrumColor(pal, u: u)
            let bodyRGB = lerpRGB(barRGB, pal.core, 0.18 * scaled)
            let bodyA = (pal.isLight ? (0.22 + 0.44 * scaled) : (0.20 + 0.52 * scaled)) * edgeAlpha
            let rect = CGRect(x: x, y: y, width: barW, height: totalH)
            context.fill(Path(roundedRect: rect, cornerRadius: capR), with: .color(bodyRGB.color(alpha: bodyA)))

            let peakLvl = (idx < model.peaks.count ? model.peaks[idx] : 0.0) * edgeLift
            if peakLvl > 0.08 {
                let peakOff = max(halfH + 2.5, peakLvl * barAmp)
                let glintH = 1.8
                let glintA = max(0, min(0.9, (peakLvl - 0.05) * (pal.isLight ? 0.72 : 0.85) * edgeAlpha))
                let topRect = CGRect(x: x, y: midY - peakOff - glintH * 0.5, width: barW, height: glintH)
                context.fill(Path(roundedRect: topRect, cornerRadius: 0.9), with: .color(pal.core.color(alpha: glintA)))

                let botRect = CGRect(x: x, y: midY + peakOff - glintH * 0.5, width: barW, height: glintH)
                context.fill(Path(botRect), with: .color(pal.core.color(alpha: glintA * 0.45)))
            }
        }
    }

    private func drawOscilloscopeTrace(context: inout GraphicsContext, w: Double, h: Double, midY: Double, pal: LuminousPalette, pulse: Double) {
        let waveAmp = h * 0.27
        var wavePath = Path()
        if model.waveform.count >= 2 {
            let denom = Double(model.waveform.count - 1)
            func pt(_ i: Int) -> CGPoint {
                let u = Double(i) / denom
                let pinch = pow(max(0, sin(Double.pi * u)), 0.45)
                return CGPoint(x: u * w, y: midY + model.waveform[i] * waveAmp * pinch)
            }
            wavePath.move(to: pt(0))
            for i in 1..<model.waveform.count {
                let prev = pt(i - 1)
                let curr = pt(i)
                let mid = CGPoint(x: (prev.x + curr.x) * 0.5, y: (prev.y + curr.y) * 0.5)
                wavePath.addQuadCurve(to: mid, control: prev)
            }
            wavePath.addLine(to: pt(model.waveform.count - 1))
        } else {
            wavePath.move(to: CGPoint(x: 0, y: midY))
            wavePath.addLine(to: CGPoint(x: w, y: midY))
        }

        let sleeves: [(Double, RGBColor, Double)] = pal.isLight
            ? [(7.0, pal.phase, 0.11 * min(1.1, pulse)), (2.8, pal.core, 0.28), (1.3, pal.ink, 0.80)]
            : [(8.0, pal.phase, 0.10 * min(1.2, pulse)), (3.2, pal.core, 0.28), (1.35, lerpRGB(pal.core, pal.ink, 0.55), 0.92)]

        for (widthPx, rgb, alpha) in sleeves {
            context.stroke(
                wavePath,
                with: .color(rgb.color(alpha: alpha)),
                style: StrokeStyle(lineWidth: widthPx, lineCap: .round, lineJoin: .round)
            )
        }
    }

    private func drawFloatingMotes(context: inout GraphicsContext, w: Double, h: Double, midY: Double, pal: LuminousPalette, energy: Double, turn: Double) {
        guard energy >= 0.06 else { return }
        let specks = [pal.cool, pal.core, pal.warm]
        let visScale = max(0, min(1, (energy - 0.06) * 2.2))
        for m in 0..<8 {
            let mf = Double(m)
            let lap = positiveMod((turn * 0.045) * (1.0 + Double(m % 3) * 0.35) + mf * 0.173, 1.0)
            let u = max(0.12, min(0.88, 0.14 + 0.72 * positiveMod(mf * 0.61803398875 + turn * 0.012, 1.0)))
            let dir = (m % 2 == 0) ? -1.0 : 1.0
            let mx = u * w
            let my = midY + dir * (h * 0.08 + h * 0.34 * lap * taper(u))
            let lit = sin(Double.pi * lap) * visScale * (pal.isLight ? 0.55 : 0.78)
            let radius = 1.05 + Double(m % 3) * 0.35
            let rgb = specks[m % 3]

            let haloR = radius * 2.8
            context.fill(
                Path(ellipseIn: CGRect(x: mx - haloR, y: my - haloR, width: haloR * 2, height: haloR * 2)),
                with: .color(rgb.color(alpha: lit * 0.18))
            )
            context.fill(
                Path(ellipseIn: CGRect(x: mx - radius, y: my - radius, width: radius * 2, height: radius * 2)),
                with: .color(rgb.color(alpha: lit))
            )
        }
    }
}

private func positiveMod(_ a: Double, _ m: Double) -> Double {
    let r = a.truncatingRemainder(dividingBy: m)
    return r >= 0 ? r : r + m
}

private func mean(_ slice: ArraySlice<Double>) -> Double {
    guard !slice.isEmpty else { return 0 }
    return slice.reduce(0, +) / Double(slice.count)
}

private func taper(_ u: Double) -> Double {
    let s = sin(Double.pi * max(0, min(1, u)))
    return s * s
}

private func sampleDisplay(_ display: [Double], u: Double) -> Double {
    guard !display.isEmpty else { return 0 }
    let pos = max(0, min(1, u)) * Double(display.count - 1)
    let idx = Int(floor(pos))
    let frac = pos - Double(idx)
    let a = display[idx]
    let b = display[min(display.count - 1, idx + 1)]
    return a + (b - a) * frac
}

private func spectrumColor(_ pal: LuminousPalette, u: Double) -> RGBColor {
    u < 0.5 ? lerpRGB(pal.warm, pal.phase, u * 2.0) : lerpRGB(pal.phase, pal.cool, (u - 0.5) * 2.0)
}

private func lerpRGB(_ a: RGBColor, _ b: RGBColor, _ t: Double) -> RGBColor {
    let clamped = max(0, min(1, t))
    return RGBColor(
        r: a.r + (b.r - a.r) * clamped,
        g: a.g + (b.g - a.g) * clamped,
        b: a.b + (b.b - a.b) * clamped
    )
}

private func rgbToHSL(_ c: RGBColor) -> (Double, Double, Double) {
    let hi = max(c.r, max(c.g, c.b))
    let lo = min(c.r, min(c.g, c.b))
    let l = (hi + lo) * 0.5
    let d = hi - lo
    if d < 1e-6 { return (0, 0, l) }
    let s = l > 0.5 ? d / (2.0 - hi - lo) : d / (hi + lo)
    let h: Double
    if abs(hi - c.r) < 1e-6 {
        h = ((c.g - c.b) / d + (c.g < c.b ? 6.0 : 0.0)) / 6.0
    } else if abs(hi - c.g) < 1e-6 {
        h = ((c.b - c.r) / d + 2.0) / 6.0
    } else {
        h = ((c.r - c.g) / d + 4.0) / 6.0
    }
    return (positiveMod(h, 1.0), max(0, min(1, s)), max(0, min(1, l)))
}

private func hslToRGB(_ h: Double, _ s: Double, _ l: Double) -> RGBColor {
    if s < 1e-6 { return RGBColor(r: l, g: l, b: l) }
    let q = l < 0.5 ? l * (1.0 + s) : l + s - l * s
    let p = 2.0 * l - q
    func hue(_ t0: Double) -> Double {
        let t = positiveMod(t0, 1.0)
        if t < 1.0 / 6.0 { return p + (q - p) * 6.0 * t }
        if t < 0.5 { return q }
        if t < 2.0 / 3.0 { return p + (q - p) * (2.0 / 3.0 - t) * 6.0 }
        return p
    }
    return RGBColor(r: hue(h + 1.0 / 3.0), g: hue(h), b: hue(h - 1.0 / 3.0))
}

private func hslShift(_ base: RGBColor, turn: Double, lift: Double) -> RGBColor {
    let (h, s, l) = rgbToHSL(base)
    let nextL = max(0, min(1, l + lift))
    let nextS = s < 0.06 ? s : min(1.0, s * 1.2 + 0.1)
    return hslToRGB(positiveMod(h + turn, 1.0), nextS, nextL)
}

private func scaleLightness(_ base: RGBColor, factor: Double) -> RGBColor {
    let (h, s, l) = rgbToHSL(base)
    return hslToRGB(h, s, max(0, min(1, l * factor)))
}
