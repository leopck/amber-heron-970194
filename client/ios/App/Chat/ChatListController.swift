import AgentHubKit
import SwiftUI
import UIKit

/// The chat list: a collection view with one self-sizing row per prompt, header, Markdown block, tool call and note.
/// Rows come from `ConversationModel.rows`; only rows whose version changed are configured again. While the person is
/// at the bottom, new text keeps it there; scrolling up stops that, and loading earlier turns keeps the reading
/// position.
@MainActor
final class ChatListController: UIViewController, UICollectionViewDelegate, UITextViewDelegate {
    private let model: ConversationModel
    private let renderer: BlockRenderer
    private let images: ImageLoader
    private let openURL: (URL) -> Void
    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Int, ChatRowID>!
    private var shownRows: [ChatRow] = []
    private var didScrollToEnd = false
    #if DEBUG
    private var frameRecorder: FrameRecorder?
    #endif

    init(model: ConversationModel, renderer: BlockRenderer, images: ImageLoader, openURL: @escaping (URL) -> Void) {
        self.model = model
        self.renderer = renderer
        self.images = images
        self.openURL = openURL
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("made in code") }

    override func viewDidLoad() {
        super.viewDidLoad()
        collectionView = UICollectionView(frame: view.bounds, collectionViewLayout: Self.layout())
        collectionView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        collectionView.backgroundColor = Palette.background
        // Scrolling or tapping the chat puts the keyboard away, also in a chat too short to scroll.
        collectionView.keyboardDismissMode = .onDrag
        collectionView.alwaysBounceVertical = true
        let tap = UITapGestureRecognizer(target: self, action: #selector(hideComposerKeyboard))
        tap.cancelsTouchesInView = false
        collectionView.addGestureRecognizer(tap)
        collectionView.delegate = self
        collectionView.selfSizingInvalidation = .enabledIncludingConstraints
        collectionView.accessibilityIdentifier = "chat"
        view.addSubview(collectionView)
        dataSource = makeDataSource()
        observeRows()
        #if DEBUG
        if UserDefaults.standard.bool(forKey: "AgentHubFrameLog") { frameRecorder = FrameRecorder(reportingIn: view) }
        #endif
    }

    /// A tap on a question's own answer field gives that field the keyboard, which must then stay.
    @objc private func hideComposerKeyboard() {
        guard !collectionView.holdsFirstResponder else { return }
        view.window?.endEditing(true)
    }

    /// Lines stay readable on an iPad or a wide window: the chat column is at most this wide, centred.
    private static let maxColumnWidth: CGFloat = 820

    private static func layout() -> UICollectionViewLayout {
        UICollectionViewCompositionalLayout { _, environment in
            let size = NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .estimated(44))
            let item = NSCollectionLayoutItem(layoutSize: size)
            let group = NSCollectionLayoutGroup.vertical(layoutSize: size, subitems: [item])
            let section = NSCollectionLayoutSection(group: group)
            let side = max(0, (environment.container.effectiveContentSize.width - maxColumnWidth) / 2)
            section.contentInsets = NSDirectionalEdgeInsets(top: 0, leading: side, bottom: 12, trailing: side)
            return section
        }
    }

    // MARK: Rows

    private func observeRows() {
        withObservationTracking {
            _ = model.rows
        } onChange: { [weak self] in
            Task { @MainActor in
                guard let self else { return }
                self.observeRows()
            }
        }
        show(model.rows)
    }

    private func show(_ rows: [ChatRow]) {
        let update = ChatTimeline.update(from: shownRows, to: rows)
        let wasAtBottom = isAtBottom
        let anchor = prependAnchor(newIDs: update.ids)
        var snapshot = NSDiffableDataSourceSnapshot<Int, ChatRowID>()
        snapshot.appendSections([0])
        snapshot.appendItems(update.ids)
        snapshot.reconfigureItems(update.changed)
        shownRows = rows
        dataSource.apply(snapshot, animatingDifferences: false)
        if let anchor {
            restore(anchor)
        } else if (wasAtBottom || !didScrollToEnd) && !rows.isEmpty {
            scrollToEnd()
            didScrollToEnd = true
        }
    }

    private var isAtBottom: Bool {
        ScrollFollow.isAtBottom(contentHeight: collectionView.contentSize.height, offsetY: collectionView.contentOffset.y,
                                viewportHeight: collectionView.bounds.height, bottomInset: collectionView.adjustedContentInset.bottom)
    }

    /// Rows near the end are measured only once they are laid out, so the first jump lands on estimated heights; the
    /// second one, after those rows took their real size, reaches the end.
    private func scrollToEnd() {
        let count = collectionView.numberOfItems(inSection: 0)
        guard count > 0 else { return }
        let last = IndexPath(item: count - 1, section: 0)
        for _ in 0..<2 {
            collectionView.layoutIfNeeded()
            collectionView.scrollToItem(at: last, at: .bottom, animated: false)
        }
    }

    private struct Anchor {
        let id: ChatRowID
        let distanceFromTop: CGFloat
    }

    /// When earlier turns go in above, the first visible row stays where it is on screen.
    private func prependAnchor(newIDs: [ChatRowID]) -> Anchor? {
        guard let oldFirst = shownRows.first(where: { $0.id != .earlier })?.id,
              let newFirst = newIDs.first(where: { $0 != .earlier }), oldFirst != newFirst,
              let visible = collectionView.indexPathsForVisibleItems.min(),
              let id = dataSource.itemIdentifier(for: visible),
              let frame = collectionView.layoutAttributesForItem(at: visible)?.frame else { return nil }
        return Anchor(id: id, distanceFromTop: frame.minY - collectionView.contentOffset.y)
    }

    private func restore(_ anchor: Anchor) {
        collectionView.layoutIfNeeded()
        guard let indexPath = dataSource.indexPath(for: anchor.id),
              let frame = collectionView.layoutAttributesForItem(at: indexPath)?.frame else { return }
        collectionView.setContentOffset(CGPoint(x: 0, y: frame.minY - anchor.distanceFromTop), animated: false)
    }

    // MARK: Cells

    private func makeDataSource() -> UICollectionViewDiffableDataSource<Int, ChatRowID> {
        let prompt = UICollectionView.CellRegistration<PromptCell, ChatRowID> { [unowned self] cell, _, id in
            if case .prompt(let text, let attachments)? = model.content(of: id) { cell.show(prompt: text, attachments: attachments) }
        }
        let header = UICollectionView.CellRegistration<HeaderCell, ChatRowID> { [unowned self] cell, _, id in
            if case .header(let label, let modelName, let status)? = model.content(of: id) { cell.show(label: label, model: modelName, status: status) }
        }
        let text = UICollectionView.CellRegistration<TextBlockCell, ChatRowID> { [unowned self] cell, _, id in
            if case .block(let block, _)? = model.content(of: id), case .text(let string) = renderer.render(block) {
                cell.show(string, delegate: self)
            }
        }
        let preformatted = UICollectionView.CellRegistration<PreformattedCell, ChatRowID> { [unowned self] cell, _, id in
            if case .block(let block, _)? = model.content(of: id), case .preformatted(let string, let caption) = renderer.render(block) {
                cell.show(string, caption: caption)
            }
        }
        let image = UICollectionView.CellRegistration<ImageBlockCell, ChatRowID> { [unowned self] cell, _, id in
            if case .block(let block, _)? = model.content(of: id), case .image(let url, let alt) = renderer.render(block) {
                let width = min(ImageBlockCell.maxWidth, min(collectionView.bounds.width, Self.maxColumnWidth) - 2 * ChatLayout.margin)
                cell.show(url: url, alt: alt, images: images, width: width) { [weak self] in self?.reload(id) }
            }
        }
        let rule = UICollectionView.CellRegistration<RuleCell, ChatRowID> { _, _, _ in }
        let question = UICollectionView.CellRegistration<UICollectionViewCell, ChatRowID> { [unowned self] cell, _, id in
            guard case .block(let block, let interactive)? = model.content(of: id),
                  case .question(let text, let options) = renderer.render(block) else { return }
            cell.contentConfiguration = UIHostingConfiguration {
                QuestionCard(question: text, options: options, interactive: interactive) { [weak self] answer in
                    guard let self else { return }
                    Task { await self.model.answer(answer) }
                }
            }
        }
        let detail = UICollectionView.CellRegistration<DetailCell, ChatRowID> { [unowned self] cell, _, id in
            if case .detail(let part, let expanded)? = model.content(of: id) {
                cell.show(part, expanded: expanded) { [weak self] full in self?.showFullText(full) }
            }
        }
        let note = UICollectionView.CellRegistration<NoteCell, ChatRowID> { [unowned self] cell, _, id in
            switch model.content(of: id) {
            case .footer(let text)?: cell.show(text, color: .systemRed)
            case .files(let files)?:
                let lines = files.map { file in
                    "📄 \(file.path)" + (file.size.map { " · " + ByteCountFormatter.string(fromByteCount: Int64($0), countStyle: .file) } ?? "")
                }
                cell.show(lines.joined(separator: "\n"), color: .secondaryLabel)
            default: break
            }
        }
        let loading = UICollectionView.CellRegistration<LoadingCell, ChatRowID> { [unowned self] cell, _, id in
            if case .earlier(let busy)? = model.content(of: id) { cell.show(loading: busy) }
        }

        return UICollectionViewDiffableDataSource(collectionView: collectionView) { [unowned self] view, indexPath, id in
            switch id {
            case .earlier: return view.dequeueConfiguredReusableCell(using: loading, for: indexPath, item: id)
            case .prompt: return view.dequeueConfiguredReusableCell(using: prompt, for: indexPath, item: id)
            case .header: return view.dequeueConfiguredReusableCell(using: header, for: indexPath, item: id)
            case .detail: return view.dequeueConfiguredReusableCell(using: detail, for: indexPath, item: id)
            case .footer, .files: return view.dequeueConfiguredReusableCell(using: note, for: indexPath, item: id)
            case .block:
                guard case .block(let block, _)? = model.content(of: id) else {
                    return view.dequeueConfiguredReusableCell(using: rule, for: indexPath, item: id)
                }
                switch renderer.render(block) {
                case .text: return view.dequeueConfiguredReusableCell(using: text, for: indexPath, item: id)
                case .preformatted: return view.dequeueConfiguredReusableCell(using: preformatted, for: indexPath, item: id)
                case .image: return view.dequeueConfiguredReusableCell(using: image, for: indexPath, item: id)
                case .rule: return view.dequeueConfiguredReusableCell(using: rule, for: indexPath, item: id)
                case .question: return view.dequeueConfiguredReusableCell(using: question, for: indexPath, item: id)
                }
            }
        }
    }

    private func reload(_ id: ChatRowID) {
        var snapshot = dataSource.snapshot()
        guard snapshot.indexOfItem(id) != nil else { return }
        let wasAtBottom = isAtBottom
        snapshot.reconfigureItems([id])
        dataSource.apply(snapshot, animatingDifferences: false)
        if wasAtBottom { scrollToEnd() }
    }

    private func showFullText(_ text: String) {
        let viewer = UIViewController()
        let textView = UITextView()
        textView.isEditable = false
        textView.font = UIFontMetrics(forTextStyle: .footnote).scaledFont(for: .monospacedSystemFont(ofSize: 12, weight: .regular))
        textView.text = text
        viewer.view = textView
        viewer.sheetPresentationController?.detents = [.medium(), .large()]
        present(viewer, animated: true)
    }

    // MARK: Delegate

    func collectionView(_ collectionView: UICollectionView, willDisplay cell: UICollectionViewCell, forItemAt indexPath: IndexPath) {
        guard dataSource.itemIdentifier(for: indexPath) == .earlier else { return }
        Task { await model.loadEarlier() }
    }

    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        switch dataSource.itemIdentifier(for: indexPath) {
        case let id? where { if case .detail = id { true } else { false } }():
            Task { await model.toggle(id) }
        case .footer(let turn, let response)? where model.isInterrupted(turn: turn, response: response):
            Task { await model.continueTurn(turn) }
        default:
            break
        }
        return false
    }

    func collectionView(_ collectionView: UICollectionView, contextMenuConfigurationForItemsAt indexPaths: [IndexPath], point: CGPoint) -> UIContextMenuConfiguration? {
        guard let indexPath = indexPaths.first, let id = dataSource.itemIdentifier(for: indexPath),
              let text = model.text(of: id) else { return nil }
        return UIContextMenuConfiguration(actionProvider: { _ in
            UIMenu(children: [UIAction(title: String(localized: "Copy answer"), image: UIImage(systemName: "doc.on.doc")) { _ in
                UIPasteboard.general.string = text
            }])
        })
    }

    #if DEBUG
    func scrollViewWillBeginDragging(_ scrollView: UIScrollView) {
        frameRecorder?.start()
    }

    func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) {
        frameRecorder?.pause()
    }
    #endif

    func textView(_ textView: UITextView, primaryActionFor textItem: UITextItem, defaultAction: UIAction) -> UIAction? {
        guard case .link(let url) = textItem.content else { return defaultAction }
        return UIAction { [weak self] _ in self?.openURL(url) }
    }
}

/// The chat list inside SwiftUI.
struct ChatList: UIViewControllerRepresentable {
    let model: ConversationModel
    let renderer: BlockRenderer
    let images: ImageLoader
    @Environment(\.openURL) private var openURL

    func makeUIViewController(context: Context) -> ChatListController {
        ChatListController(model: model, renderer: renderer, images: images) { url in openURL(url) }
    }

    func updateUIViewController(_ controller: ChatListController, context: Context) {}
}

private extension UIView {
    var holdsFirstResponder: Bool { isFirstResponder || subviews.contains(where: \.holdsFirstResponder) }
}
