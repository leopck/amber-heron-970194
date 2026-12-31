import AgentHubKit
import UIKit

/// What a chat row draws for one Markdown block.
enum RenderedBlock {
    /// Wrapped text: paragraphs, headings, lists, quotes.
    case text(NSAttributedString)
    /// Text that keeps its lines and scrolls sideways: code and tables.
    case preformatted(NSAttributedString, caption: String?)
    case image(url: String, alt: String)
    case rule
    case question(text: String, options: [String])
}

/// Turns the core's Markdown blocks into attributed strings with Dynamic Type fonts. Results are cached by block id
/// and version, so scrolling back to a row costs nothing; the cache is emptied when the text size setting changes.
@MainActor
final class BlockRenderer {
    private let cache = NSCache<NSString, Box>()
    private let linkBase: URL
    private var category = UIApplication.shared.preferredContentSizeCategory

    init(linkBase: URL) {
        self.linkBase = linkBase
        cache.countLimit = 2000
    }

    func render(_ item: BlockItem) -> RenderedBlock {
        let current = UIApplication.shared.preferredContentSizeCategory
        if current != category {
            cache.removeAllObjects()
            category = current
        }
        let key = "\(item.id):\(item.version)" as NSString
        if let cached = cache.object(forKey: key) { return cached.value }
        let rendered = render(item.block)
        cache.setObject(Box(rendered), forKey: key)
        return rendered
    }

    private func render(_ block: MdBlock) -> RenderedBlock {
        switch block {
        case .code(let code):
            return .preformatted(Self.code(code), caption: code.lang)
        case .table(let table):
            return .preformatted(table.attributed(), caption: nil)
        case .image(let image):
            return .image(url: image.url, alt: image.alt)
        case .rule:
            return .rule
        case .question(let question):
            return .question(text: question.question, options: question.options)
        default:
            let text = NSMutableAttributedString()
            append(block, depth: 0, to: text)
            return .text(text)
        }
    }

    // MARK: Text blocks

    private func append(_ block: MdBlock, depth: Int, to text: NSMutableAttributedString) {
        if text.length > 0 { text.append(NSAttributedString(string: "\n")) }
        switch block {
        case .paragraph(let content):
            text.append(inline(content, style: .body, indent: depth))
        case .heading(let level, let content):
            text.append(inline(content, style: Self.headingStyle(level), indent: depth, bold: true))
        case .list(let list):
            appendList(list, depth: depth, to: text)
        case .quote(let blocks):
            let quoted = NSMutableAttributedString()
            for inner in blocks { append(inner, depth: depth + 1, to: quoted) }
            quoted.addAttribute(.foregroundColor, value: UIColor.secondaryLabel, range: NSRange(location: 0, length: quoted.length))
            text.append(quoted)
        case .code(let code):
            text.append(Self.code(code))
        case .table(let table):
            text.append(table.attributed())
        case .image(let image):
            text.append(NSAttributedString(string: image.alt, attributes: [.font: UIFont.preferredFont(forTextStyle: .body)]))
        case .rule:
            text.append(NSAttributedString(string: "———", attributes: [.foregroundColor: UIColor.separator]))
        case .question(let question):
            text.append(NSAttributedString(string: question.question, attributes: [.font: UIFont.preferredFont(forTextStyle: .body)]))
        }
    }

    private func appendList(_ list: MdList, depth: Int, to text: NSMutableAttributedString) {
        for (index, item) in list.items.enumerated() {
            let marker: String
            if let done = item.task {
                marker = done ? "☑︎" : "☐"
            } else if let start = list.start {
                marker = "\(start + UInt64(index))."
            } else {
                marker = "•"
            }
            let entry = NSMutableAttributedString()
            for inner in item.blocks { append(inner, depth: depth + 1, to: entry) }
            entry.insert(NSAttributedString(string: "\(marker)\t", attributes: [.font: UIFont.preferredFont(forTextStyle: .body)]), at: 0)
            entry.addAttribute(.paragraphStyle, value: Self.indented(depth + 1), range: NSRange(location: 0, length: entry.length))
            if text.length > 0 { text.append(NSAttributedString(string: "\n")) }
            text.append(entry)
        }
    }

    private func inline(_ content: MdInline, style: UIFont.TextStyle, indent: Int, bold: Bool = false) -> NSAttributedString {
        let base = UIFont.preferredFont(forTextStyle: style)
        let font = bold ? base.adding(.traitBold) : base
        let text = NSMutableAttributedString(string: content.text, attributes: [
            .font: font, .foregroundColor: UIColor.label, .paragraphStyle: Self.indented(indent),
        ])
        let offsets = TextOffsets.utf16Offsets(in: content.text, utf8Offsets: content.spans.flatMap { [Int($0.start), Int($0.end)] })
        for (index, span) in content.spans.enumerated() {
            let range = NSRange(location: offsets[index * 2], length: offsets[index * 2 + 1] - offsets[index * 2])
            guard range.length > 0 else { continue }
            text.addAttributes(attributes(span, base: font, links: content.links), range: range)
        }
        return text
    }

    private func attributes(_ span: MdSpan, base: UIFont, links: [String]) -> [NSAttributedString.Key: Any] {
        let style = MdStyle(rawValue: span.style)
        var traits: UIFontDescriptor.SymbolicTraits = []
        if style.contains(.bold) { traits.insert(.traitBold) }
        if style.contains(.italic) { traits.insert(.traitItalic) }
        var attributes: [NSAttributedString.Key: Any] = [:]
        if style.contains(.code) {
            attributes[.font] = UIFont.monospacedSystemFont(ofSize: base.pointSize * 0.92, weight: .regular)
            attributes[.backgroundColor] = UIColor.secondarySystemFill
        } else if !traits.isEmpty {
            attributes[.font] = base.adding(traits)
        }
        if style.contains(.strike) { attributes[.strikethroughStyle] = NSUnderlineStyle.single.rawValue }
        if let index = span.link.map(Int.init), index < links.count, let url = URL(string: links[index], relativeTo: linkBase) {
            attributes[.link] = url.absoluteURL
        }
        return attributes
    }

    // MARK: Code

    static func code(_ code: MdCode) -> NSAttributedString {
        let font = UIFontMetrics(forTextStyle: .body).scaledFont(for: .monospacedSystemFont(ofSize: 14, weight: .regular))
        let text = NSMutableAttributedString(string: code.text, attributes: [.font: font, .foregroundColor: UIColor.label])
        let offsets = TextOffsets.utf16Offsets(in: code.text, utf8Offsets: code.spans.flatMap { [Int($0.start), Int($0.end)] })
        for (index, token) in code.spans.enumerated() {
            let range = NSRange(location: offsets[index * 2], length: offsets[index * 2 + 1] - offsets[index * 2])
            guard range.length > 0 else { continue }
            text.addAttribute(.foregroundColor, value: color(token.kind), range: range)
        }
        return text
    }

    private static func color(_ kind: TokenKind) -> UIColor {
        switch kind {
        case .keyword: .systemPink
        case .type: .systemTeal
        case .string: .systemRed
        case .number: .systemBlue
        case .comment: .secondaryLabel
        case .function: .systemIndigo
        case .constant: .systemPurple
        case .attribute: .systemBrown
        case .inserted: .systemGreen
        case .deleted: .systemRed
        }
    }

    // MARK: Layout helpers

    private static func headingStyle(_ level: UInt8) -> UIFont.TextStyle {
        switch level {
        case 1: .title2
        case 2: .title3
        default: .headline
        }
    }

    private static func indented(_ depth: Int) -> NSParagraphStyle {
        let style = NSMutableParagraphStyle()
        let indent = CGFloat(depth) * 18
        style.headIndent = indent
        style.firstLineHeadIndent = max(0, indent - 18)
        style.tabStops = [NSTextTab(textAlignment: .left, location: indent)]
        style.paragraphSpacing = 4
        return style
    }
}

private final class Box {
    let value: RenderedBlock
    init(_ value: RenderedBlock) { self.value = value }
}

/// The core's style bits (`markdown::Style`).
struct MdStyle: OptionSet {
    let rawValue: UInt8
    static let bold = MdStyle(rawValue: 1)
    static let italic = MdStyle(rawValue: 2)
    static let strike = MdStyle(rawValue: 4)
    static let code = MdStyle(rawValue: 8)
    static let link = MdStyle(rawValue: 16)
}

private extension UIFont {
    func adding(_ traits: UIFontDescriptor.SymbolicTraits) -> UIFont {
        guard let descriptor = fontDescriptor.withSymbolicTraits(fontDescriptor.symbolicTraits.union(traits)) else { return self }
        return UIFont(descriptor: descriptor, size: 0)
    }
}

private extension MdTable {
    /// Columns padded to their widest cell in a monospaced font, so the table keeps its shape and scrolls sideways.
    func attributed() -> NSAttributedString {
        let allRows = (header.map { [$0] } ?? []) + rows
        let columns = allRows.map(\.count).max() ?? 0
        var widths = [Int](repeating: 0, count: columns)
        for row in allRows {
            for (column, cell) in row.enumerated() { widths[column] = max(widths[column], cell.text.count) }
        }
        let font = UIFontMetrics(forTextStyle: .body).scaledFont(for: .monospacedSystemFont(ofSize: 14, weight: .regular))
        let bold = UIFontMetrics(forTextStyle: .body).scaledFont(for: .monospacedSystemFont(ofSize: 14, weight: .semibold))
        let text = NSMutableAttributedString()
        for (index, row) in allRows.enumerated() {
            let isHeader = header != nil && index == 0
            let cells = (0..<columns).map { column -> String in
                let value = column < row.count ? row[column].text : ""
                return pad(value, to: widths[column], align: column < align.count ? align[column] : .none)
            }
            if text.length > 0 { text.append(NSAttributedString(string: "\n")) }
            text.append(NSAttributedString(string: cells.joined(separator: "  │  "), attributes: [.font: isHeader ? bold : font, .foregroundColor: UIColor.label]))
            if isHeader {
                let rule = widths.map { String(repeating: "─", count: $0) }.joined(separator: "──┼──")
                text.append(NSAttributedString(string: "\n" + rule, attributes: [.font: font, .foregroundColor: UIColor.separator]))
            }
        }
        return text
    }

    private func pad(_ value: String, to width: Int, align: MdAlign) -> String {
        let room = max(0, width - value.count)
        switch align {
        case .right: return String(repeating: " ", count: room) + value
        case .center: return String(repeating: " ", count: room / 2) + value + String(repeating: " ", count: room - room / 2)
        case .left, .none: return value + String(repeating: " ", count: room)
        }
    }
}
