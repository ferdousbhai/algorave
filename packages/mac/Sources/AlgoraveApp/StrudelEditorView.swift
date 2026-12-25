import AppKit
import SwiftUI

private let strudelKeywords: Set<String> = [
    "stack", "cat", "seq", "arrange", "xfade", "signal", "note", "chord", "sound",
    "sine", "cosine", "saw", "tri", "square", "rand", "perlin", "irand", "brand",
    "brandBy", "choose", "chooseCycles", "wchoose", "run", "silence", "rev", "fast",
    "slow", "ply", "add", "sub", "mul", "div", "gain",
]

/// Native AppKit `NSTextView` Strudel pattern editor with lightweight syntax tinting and
/// real-time beat-synchronized active mini-notation token highlighting (`frame.ranges`).
struct StrudelEditorView: NSViewRepresentable {
    @Binding var text: String
    var highlightRanges: [(Int, Int)]
    var onUserEdit: () -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(self)
    }

    func makeNSView(context: Context) -> NSScrollView {
        let scrollView = NSScrollView()
        scrollView.hasVerticalScroller = true
        scrollView.hasHorizontalScroller = false
        scrollView.autohidesScrollers = true
        scrollView.drawsBackground = false
        scrollView.borderType = .noBorder

        let textView = NSTextView()
        textView.delegate = context.coordinator
        textView.isEditable = true
        textView.isSelectable = true
        textView.allowsUndo = true
        textView.isRichText = false
        textView.importsGraphics = false
        textView.usesFindBar = true
        textView.drawsBackground = false
        textView.isAutomaticQuoteSubstitutionEnabled = false
        textView.isAutomaticDashSubstitutionEnabled = false
        textView.isAutomaticTextReplacementEnabled = false
        textView.isAutomaticSpellingCorrectionEnabled = false
        textView.isContinuousSpellCheckingEnabled = false
        textView.isGrammarCheckingEnabled = false
        textView.textContainerInset = NSSize(width: 4, height: 8)
        textView.isHorizontallyResizable = false
        textView.isVerticallyResizable = true
        textView.autoresizingMask = [.width]
        textView.textContainer?.widthTracksTextView = true
        textView.font = NSFont.monospacedSystemFont(ofSize: 13.5, weight: .regular)
        textView.textColor = .labelColor
        textView.insertionPointColor = .controlAccentColor

        let paragraph = NSMutableParagraphStyle()
        paragraph.lineSpacing = 5
        textView.defaultParagraphStyle = paragraph
        textView.typingAttributes = [
            .font: NSFont.monospacedSystemFont(ofSize: 13.5, weight: .regular),
            .foregroundColor: NSColor.labelColor,
            .paragraphStyle: paragraph,
        ]

        textView.string = text
        context.coordinator.textView = textView
        context.coordinator.applySyntaxAndHighlights(text: text, ranges: highlightRanges)

        scrollView.documentView = textView
        return scrollView
    }

    func updateNSView(_ scrollView: NSScrollView, context: Context) {
        context.coordinator.parent = self
        guard let textView = context.coordinator.textView else { return }

        if textView.string != text {
            context.coordinator.programmatic = true
            let selected = textView.selectedRanges
            textView.string = text
            textView.selectedRanges = selected
            context.coordinator.programmatic = false
            context.coordinator.applySyntaxAndHighlights(text: text, ranges: highlightRanges)
        } else if !rangesEqual(context.coordinator.lastRanges, highlightRanges) {
            context.coordinator.applyActiveHighlightsOnly(ranges: highlightRanges)
        }
    }

    private func rangesEqual(_ a: [(Int, Int)], _ b: [(Int, Int)]) -> Bool {
        guard a.count == b.count else { return false }
        return zip(a, b).allSatisfy { $0.0 == $1.0 && $0.1 == $1.1 }
    }

    final class Coordinator: NSObject, NSTextViewDelegate {
        var parent: StrudelEditorView
        weak var textView: NSTextView?
        var programmatic = false
        var lastRanges: [(Int, Int)] = []

        init(_ parent: StrudelEditorView) {
            self.parent = parent
        }

        func textDidChange(_ notification: Notification) {
            guard let tv = textView else { return }
            let updated = tv.string
            if parent.text != updated {
                parent.text = updated
            }
            if !programmatic {
                lastRanges = []
                applySyntaxAndHighlights(text: updated, ranges: [])
                parent.onUserEdit()
            }
        }

        func applySyntaxAndHighlights(text: String, ranges: [(Int, Int)]) {
            guard let tv = textView, let storage = tv.textStorage else { return }
            let utf16Len = (text as NSString).length
            let fullRange = NSRange(location: 0, length: utf16Len)

            let baseFont = NSFont.monospacedSystemFont(ofSize: 13.5, weight: .regular)
            let boldFont = NSFont.monospacedSystemFont(ofSize: 13.5, weight: .semibold)
            let italicFont = NSFontManager.shared.convert(baseFont, toHaveTrait: .italicFontMask)
            let paragraph = NSMutableParagraphStyle()
            paragraph.lineSpacing = 5

            let textColor = NSColor.labelColor
            let accentColor = NSColor.controlAccentColor
            let commentColor = NSColor.secondaryLabelColor
            let numberColor = NSColor.labelColor.blended(withFraction: 0.5, of: accentColor) ?? accentColor

            storage.beginEditing()
            storage.setAttributes([
                .font: baseFont,
                .foregroundColor: textColor,
                .paragraphStyle: paragraph,
            ], range: fullRange)

            let chars = Array(text.utf16)
            let len = chars.count
            var i = 0
            while i < len {
                let c = chars[i]
                // Line comment `// ...`
                if c == 0x2F, i + 1 < len, chars[i + 1] == 0x2F {
                    let start = i
                    i += 2
                    while i < len && chars[i] != 0x0A { i += 1 }
                    storage.addAttributes([.foregroundColor: commentColor, .font: italicFont], range: NSRange(location: start, length: i - start))
                    continue
                }
                // Quoted string
                if c == 0x22 || c == 0x27 || c == 0x60 {
                    let quote = c
                    let start = i
                    i += 1
                    while i < len {
                        if chars[i] == 0x5C && i + 1 < len {
                            i += 2
                            continue
                        }
                        if chars[i] == quote {
                            i += 1
                            break
                        }
                        i += 1
                    }
                    storage.addAttribute(.foregroundColor, value: accentColor, range: NSRange(location: start, length: i - start))
                    continue
                }
                // Identifier / keyword
                if isASCIIAlpha(c) || c == 0x5F {
                    let start = i
                    i += 1
                    while i < len && (isASCIIAlnum(chars[i]) || chars[i] == 0x5F) { i += 1 }
                    let word = (text as NSString).substring(with: NSRange(location: start, length: i - start))
                    let isShortFn = (word == "s" || word == "n") && i < len && chars[i] == 0x28
                    if isShortFn || strudelKeywords.contains(word) {
                        storage.addAttribute(.font, value: boldFont, range: NSRange(location: start, length: i - start))
                    }
                    continue
                }
                // Numeric literal
                if isASCIIDigit(c) || (c == 0x2E && i + 1 < len && isASCIIDigit(chars[i + 1])) {
                    let prevIdent = i > 0 && (isASCIIAlnum(chars[i - 1]) || chars[i - 1] == 0x5F)
                    if !prevIdent {
                        let start = i
                        i += 1
                        while i < len && (isASCIIDigit(chars[i]) || chars[i] == 0x2E) { i += 1 }
                        storage.addAttribute(.foregroundColor, value: numberColor, range: NSRange(location: start, length: i - start))
                        continue
                    }
                }
                i += 1
            }

            applyActiveBackground(storage: storage, utf16Len: utf16Len, ranges: ranges)
            storage.endEditing()
            lastRanges = ranges
        }

        func applyActiveHighlightsOnly(ranges: [(Int, Int)]) {
            guard let tv = textView, let storage = tv.textStorage else { return }
            let utf16Len = (tv.string as NSString).length
            storage.beginEditing()
            storage.removeAttribute(.backgroundColor, range: NSRange(location: 0, length: utf16Len))
            applyActiveBackground(storage: storage, utf16Len: utf16Len, ranges: ranges)
            storage.endEditing()
            lastRanges = ranges
        }

        private func applyActiveBackground(storage: NSTextStorage, utf16Len: Int, ranges: [(Int, Int)]) {
            guard !ranges.isEmpty, utf16Len > 0 else { return }
            let activeBG = NSColor.controlAccentColor.withAlphaComponent(0.26)
            for (rawFrom, rawTo) in ranges {
                let from = max(0, min(utf16Len, rawFrom))
                let to = max(0, min(utf16Len, rawTo))
                guard to > from else { continue }
                storage.addAttribute(.backgroundColor, value: activeBG, range: NSRange(location: from, length: to - from))
            }
        }
    }
}

private func isASCIIAlpha(_ c: UInt16) -> Bool {
    (c >= 0x41 && c <= 0x5A) || (c >= 0x61 && c <= 0x7A)
}

private func isASCIIDigit(_ c: UInt16) -> Bool {
    c >= 0x30 && c <= 0x39
}

private func isASCIIAlnum(_ c: UInt16) -> Bool {
    isASCIIAlpha(c) || isASCIIDigit(c)
}
