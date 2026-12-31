import SwiftUI
import UIKit

/// Cells of the chat list. Each draws one small row with Auto Layout; text is laid out by TextKit 1, which is the
/// fastest UIKit path for selectable, linked text on older iPhones.
enum ChatLayout {
    static let margin: CGFloat = 16
    static let rowSpacing: CGFloat = 6
    static let bubbleRadius: CGFloat = 14
}

class ChatCell: UICollectionViewCell {
    override init(frame: CGRect) {
        super.init(frame: frame)
        setUp()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("cells are made in code") }

    func setUp() {}

    func pin(_ view: UIView, insets: UIEdgeInsets = UIEdgeInsets(top: ChatLayout.rowSpacing / 2, left: ChatLayout.margin, bottom: ChatLayout.rowSpacing / 2, right: ChatLayout.margin)) {
        view.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(view)
        NSLayoutConstraint.activate([
            view.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: insets.left),
            view.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -insets.right),
            view.topAnchor.constraint(equalTo: contentView.topAnchor, constant: insets.top),
            view.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -insets.bottom),
        ])
    }
}

/// A text view that sizes to its text and never scrolls; links open through the list's handler.
final class ChatTextView: UITextView {
    init() {
        super.init(frame: .zero, textContainer: nil)
        isEditable = false
        isScrollEnabled = false
        backgroundColor = .clear
        textContainerInset = .zero
        textContainer.lineFragmentPadding = 0
        adjustsFontForContentSizeCategory = true
        dataDetectorTypes = []
        setContentCompressionResistancePriority(.required, for: .vertical)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("made in code") }
}

final class PromptCell: ChatCell {
    private let label = UILabel()
    private let bubble = UIView()

    override func setUp() {
        bubble.backgroundColor = Palette.accentSoft
        bubble.layer.cornerRadius = ChatLayout.bubbleRadius
        bubble.layer.cornerCurve = .continuous
        label.numberOfLines = 0
        label.font = .preferredFont(forTextStyle: .body)
        label.adjustsFontForContentSizeCategory = true
        label.translatesAutoresizingMaskIntoConstraints = false
        bubble.addSubview(label)
        bubble.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(bubble)
        NSLayoutConstraint.activate([
            label.leadingAnchor.constraint(equalTo: bubble.leadingAnchor, constant: 12),
            label.trailingAnchor.constraint(equalTo: bubble.trailingAnchor, constant: -12),
            label.topAnchor.constraint(equalTo: bubble.topAnchor, constant: 8),
            label.bottomAnchor.constraint(equalTo: bubble.bottomAnchor, constant: -8),
            bubble.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -ChatLayout.margin),
            bubble.leadingAnchor.constraint(greaterThanOrEqualTo: contentView.leadingAnchor, constant: ChatLayout.margin * 3),
            bubble.topAnchor.constraint(equalTo: contentView.topAnchor, constant: ChatLayout.margin),
            bubble.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -ChatLayout.rowSpacing),
        ])
    }

    func show(prompt: String, attachments: [HubAttachment]) {
        let files = attachments.map { "📎 \($0.name)" }.joined(separator: "\n")
        label.text = files.isEmpty ? prompt : "\(prompt)\n\(files)"
    }
}

final class HeaderCell: ChatCell {
    private let label = UILabel()
    private let spinner = UIActivityIndicatorView(style: .medium)

    override func setUp() {
        label.font = .preferredFont(forTextStyle: .subheadline)
        label.adjustsFontForContentSizeCategory = true
        label.textColor = .secondaryLabel
        let row = UIStackView(arrangedSubviews: [label, spinner, UIView()])
        row.spacing = 6
        pin(row)
    }

    func show(label text: String, model: String?, status: HubStatus) {
        label.text = [text, model].compactMap { $0 }.joined(separator: " · ") + (status.isFinished ? "" : " — \(status.label)")
        if status.isFinished { spinner.stopAnimating() } else { spinner.startAnimating() }
    }
}

final class TextBlockCell: ChatCell {
    let textView = ChatTextView()

    override func setUp() {
        pin(textView)
    }

    func show(_ text: NSAttributedString, delegate: UITextViewDelegate) {
        textView.attributedText = text
        textView.delegate = delegate
    }
}

final class PreformattedCell: ChatCell {
    private let caption = UILabel()
    private let scroll = UIScrollView()
    private let label = UILabel()

    override func setUp() {
        caption.font = .preferredFont(forTextStyle: .caption1)
        caption.textColor = .secondaryLabel
        label.numberOfLines = 0
        label.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(label)
        scroll.showsHorizontalScrollIndicator = true
        scroll.alwaysBounceHorizontal = false
        NSLayoutConstraint.activate([
            label.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor, constant: 10),
            label.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor, constant: -10),
            label.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 8),
            label.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -8),
            label.topAnchor.constraint(equalTo: scroll.frameLayoutGuide.topAnchor, constant: 8),
            label.bottomAnchor.constraint(equalTo: scroll.frameLayoutGuide.bottomAnchor, constant: -8),
        ])
        let box = UIStackView(arrangedSubviews: [caption, scroll])
        box.axis = .vertical
        box.spacing = 2
        scroll.backgroundColor = Palette.panelRaised
        scroll.layer.cornerRadius = 8
        pin(box)
        let copy = UIContextMenuInteraction(delegate: self)
        scroll.addInteraction(copy)
    }

    func show(_ text: NSAttributedString, caption title: String?) {
        label.attributedText = text
        caption.text = title
        caption.isHidden = title?.isEmpty ?? true
        scroll.contentOffset = .zero
    }
}

extension PreformattedCell: UIContextMenuInteractionDelegate {
    func contextMenuInteraction(_ interaction: UIContextMenuInteraction, configurationForMenuAtLocation location: CGPoint) -> UIContextMenuConfiguration? {
        let text = label.attributedText?.string ?? ""
        return UIContextMenuConfiguration(actionProvider: { _ in
            UIMenu(children: [UIAction(title: String(localized: "Copy"), image: UIImage(systemName: "doc.on.doc")) { _ in
                UIPasteboard.general.string = text
            }])
        })
    }
}

final class ImageBlockCell: ChatCell {
    /// Pictures in answers are shown at most this wide, so one does not fill a whole iPad screen.
    static let maxWidth: CGFloat = 480
    private let picture = UIImageView()
    private var aspect: NSLayoutConstraint?
    private var loading: Task<Void, Never>?

    override func setUp() {
        picture.contentMode = .scaleAspectFit
        picture.backgroundColor = Palette.panelRaised
        picture.layer.cornerRadius = 8
        picture.clipsToBounds = true
        picture.isAccessibilityElement = true
        picture.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(picture)
        let fullWidth = picture.widthAnchor.constraint(equalTo: contentView.widthAnchor, constant: -2 * ChatLayout.margin)
        fullWidth.priority = .defaultHigh
        NSLayoutConstraint.activate([
            picture.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: ChatLayout.margin),
            picture.topAnchor.constraint(equalTo: contentView.topAnchor, constant: ChatLayout.rowSpacing / 2),
            picture.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -ChatLayout.rowSpacing / 2),
            picture.widthAnchor.constraint(lessThanOrEqualToConstant: Self.maxWidth),
            fullWidth,
        ])
        setAspect(0.6)
    }

    override func prepareForReuse() {
        super.prepareForReuse()
        loading?.cancel()
        picture.image = nil
    }

    /// The picture is fetched at the width it is shown, in pixels; the row takes its height once it is there.
    func show(url: String, alt: String, images: ImageLoader, width: CGFloat, onSized: @escaping @MainActor () -> Void) {
        picture.accessibilityLabel = alt
        let pixels = UInt32(max(1, width * traitCollection.displayScale))
        if let image = images.cached(url, maxPixels: pixels) { return display(image) }
        loading = Task { [weak self] in
            guard let image = try? await images.image(url, maxPixels: pixels), !Task.isCancelled else { return }
            self?.display(image)
            onSized()
        }
    }

    private func display(_ image: UIImage) {
        picture.image = image
        if image.size.width > 0 { setAspect(image.size.height / image.size.width) }
    }

    private func setAspect(_ ratio: CGFloat) {
        aspect?.isActive = false
        aspect = picture.heightAnchor.constraint(equalTo: picture.widthAnchor, multiplier: ratio)
        aspect?.priority = .defaultHigh
        aspect?.isActive = true
    }
}

final class RuleCell: ChatCell {
    override func setUp() {
        let line = UIView()
        line.backgroundColor = .separator
        line.heightAnchor.constraint(equalToConstant: 1 / UIScreen.main.scale).isActive = true
        pin(line, insets: UIEdgeInsets(top: 10, left: ChatLayout.margin, bottom: 10, right: ChatLayout.margin))
    }
}

/// A folded tool call or thinking: one line until tapped, then its text (up to a preview; the full text opens in a
/// sheet).
final class DetailCell: ChatCell {
    static let previewCharacters = 4000
    private let title = UILabel()
    private let body = UILabel()
    private let chevron = UIImageView(image: UIImage(systemName: "chevron.right"))
    private let showAll = UIButton(configuration: .borderless())
    private var fullText = ""
    private var onShowAll: ((String) -> Void)?

    override func setUp() {
        title.font = .preferredFont(forTextStyle: .footnote)
        title.textColor = .secondaryLabel
        title.numberOfLines = 1
        title.lineBreakMode = .byTruncatingTail
        body.font = UIFontMetrics(forTextStyle: .footnote).scaledFont(for: .monospacedSystemFont(ofSize: 12, weight: .regular))
        body.numberOfLines = 0
        chevron.tintColor = .tertiaryLabel
        chevron.setContentHuggingPriority(.required, for: .horizontal)
        let header = UIStackView(arrangedSubviews: [chevron, title])
        header.spacing = 6
        showAll.configuration?.title = String(localized: "Show all")
        showAll.contentHorizontalAlignment = .leading
        showAll.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            onShowAll?(fullText)
        }, for: .primaryActionTriggered)
        let stack = UIStackView(arrangedSubviews: [header, body, showAll])
        stack.axis = .vertical
        stack.alignment = .leading
        stack.spacing = 4
        pin(stack)
    }

    func show(_ part: PartState, expanded: Bool, onShowAll: @escaping (String) -> Void) {
        let (heading, text) = Self.describe(part)
        title.text = heading
        fullText = text
        self.onShowAll = onShowAll
        body.text = expanded ? String(text.prefix(Self.previewCharacters)) : nil
        body.isHidden = !expanded
        showAll.isHidden = !expanded || text.count <= Self.previewCharacters
        chevron.transform = expanded ? CGAffineTransform(rotationAngle: .pi / 2) : .identity
    }

    static func describe(_ part: PartState) -> (heading: String, text: String) {
        switch part {
        case .tool(_, let tool): ("\(tool.name) \(tool.input)", tool.output)
        case .thinking(_, let text): (String(localized: "Thinking"), text)
        case .other(_, let summary): (summary, "")
        // Text parts are drawn block by block and never reach a detail row.
        case .text: ("", "")
        }
    }
}

final class NoteCell: ChatCell {
    private let label = UILabel()

    override func setUp() {
        label.numberOfLines = 0
        label.font = .preferredFont(forTextStyle: .footnote)
        label.adjustsFontForContentSizeCategory = true
        pin(label)
    }

    func show(_ text: String, color: UIColor) {
        label.text = text
        label.textColor = color
    }
}

final class LoadingCell: ChatCell {
    private let spinner = UIActivityIndicatorView(style: .medium)

    override func setUp() {
        spinner.hidesWhenStopped = false
        pin(spinner, insets: UIEdgeInsets(top: 12, left: 0, bottom: 12, right: 0))
    }

    func show(loading: Bool) {
        if loading { spinner.startAnimating() } else { spinner.stopAnimating() }
    }
}

/// The question card is interactive and rare, so it is SwiftUI inside the cell.
struct QuestionCard: View {
    let question: String
    let options: [String]
    let interactive: Bool
    let onAnswer: (String) -> Void
    @State private var answer = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label(question, systemImage: "questionmark.bubble").font(.headline)
            ForEach(options, id: \.self) { option in
                Button { onAnswer(option) } label: {
                    Text(option).frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.bordered)
                .disabled(!interactive)
            }
            if interactive {
                HStack {
                    TextField("Your answer", text: $answer, axis: .vertical)
                        .textFieldStyle(.roundedBorder)
                    Button("Send") { onAnswer(answer) }
                        .disabled(answer.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
        }
        .padding(12)
        .background(.hubPanel, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(Color(Palette.border)))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("question-card")
    }
}
