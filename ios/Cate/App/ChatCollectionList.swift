import SwiftUI

struct ChatCollectionRow {
    let id: String
    let revision: AnyHashable
    let content: AnyView
}

extension EnvironmentValues {
    /// Runs a change that opens or closes part of a chat row: the row's height
    /// and the rows below move on the same curve as its content.
    @Entry var resizeChatRow: @MainActor (() -> Void) -> Void = { change in withAnimation(.smooth) { change() } }
}

/// A row's content at the top of whatever height the row has at the moment:
/// a hosting view would centre it while the row opens or closes.
private struct TopOfRow: Layout {
    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let size = subviews[0].sizeThatFits(ProposedViewSize(width: proposal.width, height: nil))
        // Being measured, it is as tall as its content.
        guard let height = proposal.height, height < 100_000 else { return size }
        return CGSize(width: size.width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews[0].place(at: bounds.origin, proposal: ProposedViewSize(width: bounds.width, height: nil))
    }
}

/// A chat has one scroll owner and measured row heights. Preparing a page
/// yields between new rows; scrolling reuses their cached layout heights.
/// It fills the screen: what covers its edges (header, composer, keyboard)
/// is an inset, so messages scroll on behind the glass.
struct ChatCollectionList: UIViewRepresentable {
    var rows: [ChatCollectionRow]
    let firstMessageId: String?
    let ready: Bool
    let scrollRequest: Int
    let insets: EdgeInsets
    /// The chat whose row heights are kept for the next time it opens.
    var heightsKey: String? = nil
    let onFollowing: (Bool) -> Void
    let onApplied: (String?) -> Void
    var onPositions: (([String: CGRect]) -> Void)? = nil

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> UICollectionView {
        let collection = ChatCollectionView(frame: .zero, collectionViewLayout: ChatCollectionLayout())
        collection.backgroundColor = .clear
        collection.alwaysBounceVertical = true
        collection.keyboardDismissMode = .interactive
        collection.contentInsetAdjustmentBehavior = .never
        collection.automaticallyAdjustsScrollIndicatorInsets = false
        // The chat draws its own fades (ChatEdgeFades).
        collection.topEdgeEffect.isHidden = true
        collection.bottomEdgeEffect.isHidden = true
        context.coordinator.install(collection)
        collection.widthChanged = { [weak coordinator = context.coordinator] in coordinator?.prepare() }
        collection.viewportChanged = { [weak coordinator = context.coordinator] in coordinator?.viewportResized() }
        collection.positionsUpdated = { [weak coordinator = context.coordinator] in coordinator?.publishPositions() }
        return collection
    }

    func updateUIView(_ collection: UICollectionView, context: Context) {
        context.coordinator.model = self
        let covered = UIEdgeInsets(top: insets.top, left: 0, bottom: insets.bottom, right: 0)
        if collection.contentInset != covered {
            collection.contentInset = covered
            collection.verticalScrollIndicatorInsets = covered
            collection.setNeedsLayout()
        }
        context.coordinator.prepare()
    }

    static func dismantleUIView(_ collection: UICollectionView, coordinator: Coordinator) {
        coordinator.stop()
    }

    @MainActor
    final class Coordinator: NSObject, UICollectionViewDelegate, UICollectionViewDataSourcePrefetching {
        var model: ChatCollectionList?
        weak var collection: UICollectionView?
        var preparation: Task<Void, Never>?
        private var dataSource: UICollectionViewDiffableDataSource<Int, String>!
        private var displayed: [String: ChatCollectionRow] = [:]
        private var heights: [String: (revision: AnyHashable, height: CGFloat)] = [:]
        private var width: CGFloat = 0
        private var positioned = false
        private var following = true
        private var scrollRequest = 0
        private var applying = false
        private var userScrolling = false
        private var prepareAfterApply = false
        private var pendingSizes: [String: CGFloat] = [:]
        private var resizing = false
        /// Rows a tap is opening or closing, whose next height glides.
        private var toggled: Set<String> = []
        /// The row whose height is on its way, a frame at a time.
        private var glide: (id: String, from: CGFloat, to: CGFloat, start: CFTimeInterval)?
        private var glideLink: CADisplayLink?
        private static let glideSpring = Spring(duration: 0.35, bounce: 0)
        private final class Renderer {
            let host: UIHostingController<AnyView>
            init(_ host: UIHostingController<AnyView>) { self.host = host }
        }
        private var renderers: [String: Renderer] = [:]
        private var rendererOrder: [String] = []
        private var prefetches: [String: Task<Void, Never>] = [:]

        /// The row heights of the chats last on screen.
        private static var kept: [String: (width: CGFloat, heights: [String: (revision: AnyHashable, height: CGFloat)])] = [:]
        private static var keptOrder: [String] = []

        func stop() {
            if let key = model?.heightsKey, !heights.isEmpty {
                Self.kept[key] = (width, heights)
                Self.keptOrder.removeAll { $0 == key }
                Self.keptOrder.append(key)
                if Self.keptOrder.count > 20 { Self.kept[Self.keptOrder.removeFirst()] = nil }
            }
            glideLink?.invalidate()
            glideLink = nil
            preparation?.cancel()
            for task in prefetches.values { task.cancel() }
            prefetches.removeAll()
            for renderer in renderers.values {
                renderer.host.willMove(toParent: nil)
                renderer.host.view.removeFromSuperview()
                renderer.host.removeFromParent()
            }
            renderers.removeAll()
        }

        func install(_ collection: UICollectionView) {
            self.collection = collection
            collection.delegate = self
            collection.prefetchDataSource = self
            collection.register(ChatCollectionCell.self, forCellWithReuseIdentifier: "chat")
            dataSource = UICollectionViewDiffableDataSource<Int, String>(collectionView: collection) { [weak self] collection, path, id in
                let cell = collection.dequeueReusableCell(withReuseIdentifier: "chat", for: path)
                cell.clipsToBounds = true
                guard let self, let row = self.displayed[id] else { return cell }
                let renderer = self.renderers[id] ?? self.makeRenderer(row)
                if let renderer, let cell = cell as? ChatCollectionCell {
                    cell.show(renderer.host.view)
                }
                self.touch(id)
                return cell
            }
        }

        func prepare() {
            guard let collection, collection.window != nil, let model, collection.bounds.width > 32 else { return }
            if applying || userScrolling || glide != nil { prepareAfterApply = true; return }
            preparation?.cancel()
            let rowWidth = collection.bounds.width - 32
            if width != rowWidth {
                heights = model.heightsKey.flatMap { Self.kept[$0] }.flatMap { $0.width == rowWidth ? $0.heights : nil } ?? [:]
                width = rowWidth
            }
            // Nothing to measure (a chat opened again): it shows at once.
            if model.rows.allSatisfy({ heights[$0.id]?.revision == $0.revision }) { apply(model); return }
            preparation = Task { @MainActor [weak self] in
                guard let self else { return }
                var stale = model.rows.filter { self.heights[$0.id]?.revision != $0.revision }
                // A chat opens on its newest messages: a screenful shows as
                // soon as it is measured, what is above it follows.
                if self.displayed.keys.allSatisfy({ $0.hasPrefix("__") }) {
                    let screen = collection.bounds.height
                    var first = model.rows.count
                    var height: CGFloat = 0
                    while first > 0, height < screen {
                        let from = max(0, first - Self.measuredTogether)
                        guard await self.measure(model.rows[from..<first].filter { self.heights[$0.id]?.revision != $0.revision }, width: rowWidth) else { return }
                        height += model.rows[from..<first].reduce(0) { $0 + (self.heights[$1.id]?.height ?? 0) + 16 }
                        first = from
                    }
                    if first > 0 {
                        var newest = model
                        newest.rows = Array(model.rows[first...])
                        self.apply(newest)
                    }
                    stale = model.rows[..<first].filter { self.heights[$0.id]?.revision != $0.revision }
                }
                while !stale.isEmpty {
                    let next = Array(stale.suffix(Self.measuredTogether))
                    stale.removeLast(next.count)
                    guard await self.measure(next, width: rowWidth) else { return }
                }
                guard !Task.isCancelled else { return }
                self.apply(model)
            }
        }

        /// Rows kept laid out: several pages, so scrolling back and forth
        /// through them builds nothing.
        private static let keptRenderers = 200

        /// Rows wait for their layout to settle together, not one by one; few
        /// enough that a batch does not hold up a frame for long.
        private static let measuredTogether = 16

        /// Measures the rows; false when cancelled.
        private func measure(_ rows: [ChatCollectionRow], width: CGFloat) async -> Bool {
            let measures = rows.map { row in
                Task { @MainActor [weak self] in await self?.measure(row, width: width) }
            }
            return await withTaskCancellationHandler {
                for (row, task) in zip(rows, measures) {
                    let height = await task.value
                    if let height, !Task.isCancelled { heights[row.id] = (row.revision, height) }
                }
                return !Task.isCancelled && rows.allSatisfy { heights[$0.id]?.revision == $0.revision }
            } onCancel: {
                for task in measures { task.cancel() }
            }
        }

        private func content(_ row: ChatCollectionRow) -> AnyView {
            AnyView(TopOfRow {
                row.content.frame(maxWidth: .infinity, alignment: .leading)
                    .fixedSize(horizontal: false, vertical: true)
                    .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { [weak self] height in
                        self?.resize(row.id, height: height)
                    }
            }
            .environment(\.resizeChatRow) { [weak self] change in
                self?.toggled.insert(row.id)
                withAnimation(.spring(Self.glideSpring)) { change() }
            })
        }

        private func makeRenderer(_ row: ChatCollectionRow) -> Renderer? {
            guard let collection else { return nil }
            var responder: UIResponder? = collection
            while responder != nil, !(responder is UIViewController) { responder = responder?.next }
            guard let owner = responder as? UIViewController else { return nil }
            let host = UIHostingController(rootView: content(row))
            // The collection owns insets. A row must not gain safe-area
            // padding as its hosting view moves underneath the navigation bar.
            host.safeAreaRegions = []
            host.view.backgroundColor = .clear
            owner.addChild(host)
            host.didMove(toParent: owner)
            let renderer = Renderer(host)
            if renderers[row.id] == nil { renderers[row.id] = renderer }
            return renderer
        }

        private func measure(_ row: ChatCollectionRow, width: CGFloat) async -> CGFloat? {
            // A row that changed (a reply growing) is updated where it is, so
            // only what changed in it is laid out and drawn again.
            if let host = renderers[row.id]?.host {
                host.rootView = content(row)
                var previous: CGFloat = -1
                for attempt in 0..<6 {
                    if attempt > 0 { try? await Task.sleep(for: .milliseconds(8)) }
                    if Task.isCancelled { return nil }
                    let height = max(1, ceil(host.sizeThatFits(in: CGSize(width: width, height: .greatestFiniteMagnitude)).height))
                    if height == previous { break }
                    previous = height
                }
                touch(row.id)
                return previous
            }
            guard let collection, let renderer = makeRenderer(row) else { return nil }
            let host = renderer.host
            host.view.frame = CGRect(x: -width * 2, y: 0, width: width, height: 1)
            host.view.isUserInteractionEnabled = false
            host.view.accessibilityElementsHidden = true
            collection.addSubview(host.view)
            var result: CGFloat?
            var previous: CGFloat = -1
            for attempt in 0..<6 {
                try? await Task.sleep(for: .milliseconds(16))
                if Task.isCancelled { break }
                host.view.layoutIfNeeded()
                let height = max(1, ceil(host.sizeThatFits(in: CGSize(width: width, height: .greatestFiniteMagnitude)).height))
                if attempt > 0, height == previous { result = height; break }
                previous = height
            }
            if result == nil, !Task.isCancelled { result = previous }
            if host.view.superview === collection { host.view.removeFromSuperview() }
            host.view.isUserInteractionEnabled = true
            host.view.accessibilityElementsHidden = false
            touch(row.id)
            return result
        }

        private func touch(_ id: String) {
            rendererOrder.removeAll { $0 == id }
            rendererOrder.append(id)
        }

        private func pruneRenderers() {
            guard let collection else { return }
            let visible = Set(collection.indexPathsForVisibleItems.compactMap { dataSource.itemIdentifier(for: $0) })
            for id in rendererOrder where !visible.contains(id) && prefetches[id] == nil {
                guard renderers.count > Self.keptRenderers || displayed[id] == nil else { continue }
                if let renderer = renderers.removeValue(forKey: id) {
                    renderer.host.willMove(toParent: nil)
                    renderer.host.view.removeFromSuperview()
                    renderer.host.removeFromParent()
                }
            }
            rendererOrder.removeAll { renderers[$0] == nil }
        }

        func collectionView(_ collectionView: UICollectionView, prefetchItemsAt indexPaths: [IndexPath]) {
            for path in indexPaths {
                guard let id = dataSource.itemIdentifier(for: path), renderers[id] == nil,
                      prefetches[id] == nil, let row = displayed[id] else { continue }
                prefetches[id] = Task { @MainActor [weak self] in
                    guard let self else { return }
                    if let height = await self.measure(row, width: self.width) { self.resize(id, height: height) }
                    self.prefetches.removeValue(forKey: id)
                    self.pruneRenderers()
                }
            }
        }

        private func anchor() -> (id: String, y: CGFloat)? {
            guard let collection else { return nil }
            return collection.indexPathsForVisibleItems.sorted().compactMap { path -> (String, CGFloat)? in
                guard let id = dataSource.itemIdentifier(for: path), !id.hasPrefix("__"),
                      let frame = collection.layoutAttributesForItem(at: path)?.frame,
                      frame.maxY > collection.contentOffset.y + collection.adjustedContentInset.top else { return nil }
                return (id, frame.minY - collection.contentOffset.y)
            }.first
        }

        private func restore(_ anchor: (id: String, y: CGFloat)?, atEnd: Bool) {
            guard let collection else { return }
            collection.layoutIfNeeded()
            if atEnd {
                let y = max(-collection.adjustedContentInset.top,
                            collection.contentSize.height - collection.bounds.height + collection.adjustedContentInset.bottom)
                collection.setContentOffset(CGPoint(x: 0, y: y), animated: false)
            } else if let anchor, let path = dataSource.indexPath(for: anchor.id),
                      let frame = collection.layoutAttributesForItem(at: path)?.frame {
                collection.setContentOffset(CGPoint(x: 0, y: frame.minY - anchor.y), animated: false)
            }
            collection.setNeedsLayout()
            collection.layoutIfNeeded()
            publishPositions()
        }

        private func apply(_ model: ChatCollectionList) {
            guard let collection, let layout = collection.collectionViewLayout as? ChatCollectionLayout else { return }
            if applying || userScrolling || glide != nil { prepareAfterApply = true; return }
            let anchor = anchor()
            let requested = scrollRequest != model.scrollRequest
            let atEnd = following || (!positioned && model.ready) || requested
            let oldIds = dataSource.snapshot().itemIdentifiers
            let newIds = model.rows.map(\.id)
            let changed = model.rows.filter { displayed[$0.id]?.revision != $0.revision }.map(\.id)
            if oldIds == newIds, changed.isEmpty {
                if requested { following = true; restore(nil, atEnd: true); model.onFollowing(true) }
                scrollRequest = model.scrollRequest
                return
            }
            applying = true
            displayed = Dictionary(uniqueKeysWithValues: model.rows.map { ($0.id, $0) })
            heights = heights.filter { displayed[$0.key] != nil }
            layout.heights = model.rows.map { heights[$0.id]?.height ?? 1 }
            if atEnd {
                let height = 16 + layout.heights.reduce(0) { $0 + $1 + 16 }
                layout.updateOffset = CGPoint(x: 0, y: max(-collection.adjustedContentInset.top, height - collection.bounds.height + collection.adjustedContentInset.bottom))
            } else if let anchor, let index = newIds.firstIndex(of: anchor.id) {
                let y = 16 + layout.heights.prefix(index).reduce(0) { $0 + $1 + 16 }
                layout.updateOffset = CGPoint(x: 0, y: y - anchor.y)
            }
            layout.invalidateLayout()
            var snapshot = NSDiffableDataSourceSnapshot<Int, String>()
            snapshot.appendSections([0])
            snapshot.appendItems(newIds)
            let existing = Set(oldIds)
            snapshot.reconfigureItems(changed.filter { existing.contains($0) })
            UIView.performWithoutAnimation {
                dataSource.apply(snapshot, animatingDifferences: false) { [weak self] in
                    guard let self else { return }
                    self.restore(anchor, atEnd: atEnd)
                    layout.updateOffset = nil
                    self.applying = false
                    self.pruneRenderers()
                    self.positioned = self.positioned || model.ready
                    self.scrollRequest = model.scrollRequest
                    if requested { self.following = true; model.onFollowing(true) }
                    model.onApplied(model.firstMessageId)
                    self.applySizes()
                    if self.prepareAfterApply {
                        self.prepareAfterApply = false
                        self.prepare()
                    }
                }
            }
        }

        /// A row's height came out different. All that come in one turn are
        /// applied together: each one alone would lay the list out again.
        private func resize(_ id: String, height: CGFloat) {
            pendingSizes[id] = max(1, ceil(height))
            guard !resizing else { return }
            resizing = true
            Task { @MainActor [weak self] in
                self?.resizing = false
                self?.applySizes()
            }
        }

        private func applySizes() {
            if applying || userScrolling || glide != nil { return }
            guard let collection, let layout = collection.collectionViewLayout as? ChatCollectionLayout else { return }
            let sizes = pendingSizes
            pendingSizes.removeAll()
            let changed = sizes.compactMap { id, height -> (Int, String, CGFloat)? in
                guard displayed[id] != nil, let old = heights[id], abs(old.height - height) > 0.5,
                      let path = dataSource.indexPath(for: id) else { return nil }
                return (path.item, id, height)
            }
            if changed.isEmpty { return }
            if let (_, id, height) = changed.first(where: { toggled.contains($0.1) }), !UIAccessibility.isReduceMotionEnabled {
                for (_, other, height) in changed where other != id { pendingSizes[other] = height }
                startGlide(id, to: height)
                return
            }
            toggled.removeAll()
            let anchor = anchor()
            for (index, id, height) in changed {
                heights[id]?.height = height
                layout.heights[index] = height
            }
            layout.invalidateLayout()
            restore(anchor, atEnd: following)
        }

        /// Takes a row to its new height frame by frame, its top where it is:
        /// everything below moves with it, and nothing is laid out twice.
        private func startGlide(_ id: String, to height: CGFloat) {
            guard let from = heights[id]?.height else { return }
            toggled.remove(id)
            heights[id]?.height = height
            // The reader looks at this row now, not at the end.
            following = false
            glide = (id, from, height, CACurrentMediaTime())
            let link = CADisplayLink(target: self, selector: #selector(glideStep))
            link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
            link.add(to: .main, forMode: .common)
            glideLink = link
        }

        @objc private func glideStep(_ link: CADisplayLink) {
            guard let glide, let collection, let layout = collection.collectionViewLayout as? ChatCollectionLayout,
                  let index = dataSource.indexPath(for: glide.id)?.item, layout.heights.indices.contains(index) else { return endGlide() }
            let time = max(0, link.targetTimestamp - glide.start)
            let done = time >= Self.glideSpring.settlingDuration || abs(glide.to - glide.from) < 1
            let part = done ? 1 : Self.glideSpring.value(target: 1.0, time: time)
            layout.heights[index] = glide.from + (glide.to - glide.from) * part
            layout.invalidateLayout()
            collection.layoutIfNeeded()
            let end = max(-collection.adjustedContentInset.top,
                          collection.contentSize.height - collection.bounds.height + collection.adjustedContentInset.bottom)
            if !userScrolling, collection.contentOffset.y > end {
                collection.contentOffset.y = end
                collection.layoutIfNeeded()
            }
            if done { endGlide() }
        }

        private func endGlide() {
            glideLink?.invalidate()
            glideLink = nil
            glide = nil
            // What waited for it.
            if !userScrolling { scrollingEnded() }
        }

        func scrollViewWillBeginDragging(_ scrollView: UIScrollView) {
            userScrolling = true
            following = false
            model?.onFollowing(false)
        }

        func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate decelerate: Bool) {
            if !decelerate { scrollingEnded() }
        }

        func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) { scrollingEnded() }

        private func scrollingEnded() {
            guard let collection else { return }
            userScrolling = false
            following = collection.contentSize.height - collection.contentOffset.y - collection.bounds.height + collection.adjustedContentInset.bottom <= 2
            model?.onFollowing(following)
            applySizes()
            if prepareAfterApply { prepareAfterApply = false; prepare() }
        }

        func viewportResized() {
            guard let collection, positioned, !applying else { return }
            // Where the end is once the keyboard went: an older position that
            // is now past it comes back to it.
            let end = collection.contentSize.height - collection.bounds.height + collection.adjustedContentInset.bottom
            let past = !userScrolling && collection.contentOffset.y > max(-collection.adjustedContentInset.top, end)
            if following || past { restore(nil, atEnd: true) }
        }

        func scrollViewDidScroll(_ scrollView: UIScrollView) {
            publishPositions()
        }

        func publishPositions() {
            guard let collection, let callback = model?.onPositions else { return }
            var frames: [String: CGRect] = [:]
            for path in collection.indexPathsForVisibleItems {
                if let id = dataSource.itemIdentifier(for: path), !id.hasPrefix("__"),
                   let frame = collection.layoutAttributesForItem(at: path)?.frame {
                    frames[id] = frame.offsetBy(dx: 0, dy: -collection.contentOffset.y)
                }
            }
            callback(frames)
        }
    }
}

private final class ChatCollectionView: UICollectionView {
    var widthChanged: (() -> Void)?
    var viewportChanged: (() -> Void)?
    var positionsUpdated: (() -> Void)?
    private var lastWidth: CGFloat = 0
    private var lastHeight: CGFloat = 0
    private var lastInset = UIEdgeInsets.zero

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil { widthChanged?() }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        if bounds.width != lastWidth {
            lastWidth = bounds.width
            widthChanged?()
        }
        if bounds.height != lastHeight || contentInset != lastInset {
            lastHeight = bounds.height
            lastInset = contentInset
            viewportChanged?()
        }
        positionsUpdated?()
    }
}

/// The layout owns heights; hosting configuration must not supply a second
/// competing self-sizing estimate during batch updates.
private final class ChatCollectionCell: UICollectionViewCell {
    private weak var hosted: UIView?

    func show(_ view: UIView) {
        if hosted !== view, hosted?.superview === contentView { hosted?.removeFromSuperview() }
        hosted = view
        view.frame = contentView.bounds
        view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        if view.superview !== contentView { contentView.addSubview(view) }
    }

    override func prepareForReuse() {
        super.prepareForReuse()
        if hosted?.superview === contentView { hosted?.removeFromSuperview() }
        hosted = nil
    }

    override func preferredLayoutAttributesFitting(_ layoutAttributes: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        layoutAttributes
    }
}

/// Frames use measured heights, never provisional estimates that change
/// when a page boundary scrolls into view.
private final class ChatCollectionLayout: UICollectionViewLayout {
    var heights: [CGFloat] = []
    var updateOffset: CGPoint?
    private var attributes: [UICollectionViewLayoutAttributes] = []
    private var size = CGSize.zero

    override func prepare() {
        guard let collectionView else { return }
        var y: CGFloat = 16
        attributes = heights.enumerated().map { index, height in
            let value = UICollectionViewLayoutAttributes(forCellWith: IndexPath(item: index, section: 0))
            value.frame = CGRect(x: 16, y: y, width: max(1, collectionView.bounds.width - 32), height: height)
            y += height + 16
            return value
        }
        size = CGSize(width: collectionView.bounds.width, height: y)
    }

    override var collectionViewContentSize: CGSize { size }
    override func targetContentOffset(forProposedContentOffset proposedContentOffset: CGPoint) -> CGPoint {
        updateOffset ?? proposedContentOffset
    }
    override func layoutAttributesForElements(in rect: CGRect) -> [UICollectionViewLayoutAttributes]? {
        attributes.filter { $0.frame.intersects(rect) }
    }
    override func layoutAttributesForItem(at indexPath: IndexPath) -> UICollectionViewLayoutAttributes? {
        attributes.indices.contains(indexPath.item) ? attributes[indexPath.item] : nil
    }
    override func shouldInvalidateLayout(forBoundsChange newBounds: CGRect) -> Bool {
        newBounds.width != collectionView?.bounds.width
    }
}
