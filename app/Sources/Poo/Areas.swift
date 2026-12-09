import SwiftUI

/// What's not in use, grouped by area (bucket + group), shared by the overview and the panel.
/// The views that show it are interchangeable: `overviewAreaStyle` and `menuAreaStyle`
/// (user defaults) pick one, so another layout can be swapped in without touching the data.
struct AreaSummary: Identifiable, Hashable {
    var bucket: BucketSummary
    var group: String
    /// Bytes not in use (junk, unused, idle).
    var reclaim: UInt64
    /// Everything in this area, in use or not.
    var total: UInt64
    /// Items not in use.
    var count: Int
    /// A plain-language line: why it's not in use, where, and what happens if you clean it.
    var note: String
    /// A shorter line for the menu bar panel: "Build output in orbit-ios".
    var shortNote: String
    /// The items not in use, for reviewing a whole area or section.
    var items: [Item] = []

    /// "Swift build output", "Node packages", "DerivedData".
    var title: String { Self.title(bucket: bucket.id, group: group) }

    static func title(bucket: String, group: String) -> String {
        switch bucket {
        case "build": return String(localized: "\(group) build output")
        case "deps": return String(localized: "\(group) packages")
        case "caches": return group.lowercased().hasSuffix("cache") ? group : String(localized: "\(group) cache")
        default: return group
        }
    }

    /// "2 folders in orbit-ios and web-dash · last used 2w ago"
    var detail: String {
        let what = String(localized: "\(count) folders")
        let place = Self.place(items).map { " " + $0 } ?? ""
        let last = items.compactMap(\.lastUsedDate).max().map { " · " + String(localized: "last used \(Fmt.ago($0))") } ?? ""
        return what + place + last
    }

    /// What cleaning this area costs you, for grouping.
    var cost: AreaCost { AreaCost.of(items) }

    var id: String { Self.key(bucket: bucket.id, group: group) }
    static func key(bucket: String, group: String) -> String { bucket + "/" + group }
    static func key(_ i: Item) -> String { key(bucket: i.bucket, group: i.group) }

    /// Areas with something not in use, biggest first.
    static func notInUse(_ r: Report) -> [AreaSummary] {
        let visible = Dictionary(uniqueKeysWithValues: r.visibleBuckets.map { ($0.id, $0) })
        var totals: [String: UInt64] = [:]
        var unused: [String: [Item]] = [:]
        var buckets: [String: BucketSummary] = [:]
        for i in r.items {
            guard let b = visible[i.bucket], !i.isReportOnly else { continue }
            let k = key(i)
            buckets[k] = b
            totals[k, default: 0] += i.bytes
            if i.status == .notInUse { unused[k, default: []].append(i) }
        }
        return unused.compactMap { k, items -> AreaSummary? in
            guard let b = buckets[k], let first = items.first else { return nil }
            let reclaim = items.reduce(0) { $0 + $1.freeable }
            guard reclaim > 0 else { return nil }
            return AreaSummary(bucket: b, group: first.group, reclaim: reclaim, total: totals[k] ?? reclaim,
                               count: items.count, note: note(for: items),
                               shortNote: shortNote(items), items: items)
        }
        .sorted { $0.reclaim != $1.reclaim ? $0.reclaim > $1.reclaim : $0.id < $1.id }
    }

    /// "Not used lately in 4 projects · comes back with swift build"
    static func note(for items: [Item]) -> String {
        let tiers = Set(items.map(\.tier))
        let why: String
        if tiers == [.junk] { why = String(localized: "Leftovers nothing needs") }
        else if !tiers.contains(.idle) { why = String(localized: "Unused for a while") }
        else { why = String(localized: "Not used lately") }

        let place = place(items)

        let back: String
        if items.allSatisfy(\.isWorktree) {
            back = String(localized: "branches and commits stay")
        } else if tiers == [.junk] {
            back = String(localized: "nothing to rebuild")
        } else if let cmd = commonRebuild(items) {
            back = String(localized: "comes back with \(cmd)")
        } else {
            back = String(localized: "comes back when needed")
        }
        return [why + (place.map { " " + $0 } ?? ""), back].joined(separator: " · ")
    }

    /// "web-dash · used 2w ago"
    static func shortNote(_ items: [Item]) -> String {
        let projects = Set(items.compactMap { $0.project.map { URL(fileURLWithPath: $0).lastPathComponent } })
        let where_: String? = projects.count == 1 ? projects.first : projects.count > 1 ? String(localized: "\(projects.count) projects") : nil
        let when = items.compactMap(\.lastUsedDate).max().map { String(localized: "used \(Fmt.ago($0))") }
        let parts = [where_, when].compactMap { $0 }
        return parts.isEmpty ? Fmt.items(items.count) : parts.joined(separator: " · ")
    }

    /// "in orbit-ios", "in a and b", "in 4 projects"
    static func place(_ items: [Item]) -> String? {
        let projects = Array(Set(items.compactMap { $0.project.map { URL(fileURLWithPath: $0).lastPathComponent } })).sorted()
        switch projects.count {
        case 0: return nil
        case 1: return String(localized: "in \(projects[0])")
        case 2: return String(localized: "in \(projects[0]) and \(projects[1])")
        default: return String(localized: "in \(projects.count) projects")
        }
    }

    /// The rebuild command most items share, when it reads like a short command.
    private static func commonRebuild(_ items: [Item]) -> String? {
        var counts: [String: Int] = [:]
        for i in items { if let r = i.rebuild { counts[r, default: 0] += 1 } }
        guard let top = counts.max(by: { $0.value < $1.value })?.key else { return nil }
        var cmd = top
        if let cut = cmd.range(of: " (") { cmd = String(cmd[..<cut.lowerBound]) }
        if let cut = cmd.range(of: " / ") { cmd = String(cmd[..<cut.lowerBound]) }
        guard !cmd.contains(";"), !cmd.contains("<"), cmd.split(separator: " ").count <= 4 else { return nil }
        return cmd
    }
}

/// Sections of the overview, by what a clean costs you. Calm, plain titles.
enum AreaCost: Int, CaseIterable, Identifiable {
    case nothing, rebuild, redownload, worktree, data
    var id: Int { rawValue }

    var title: String {
        switch self {
        case .nothing: return String(localized: "Nothing to redo")
        case .rebuild: return String(localized: "Rebuilds next time you build")
        case .redownload: return String(localized: "Downloads again when needed")
        case .worktree: return String(localized: "Worktrees you're done with")
        case .data: return String(localized: "Check before cleaning")
        }
    }

    var subtitle: String {
        switch self {
        case .nothing: return String(localized: "Logs, temp files and leftovers nothing needs.")
        case .rebuild: return String(localized: "Build output of projects you haven't built lately. Your code isn't touched.")
        case .redownload: return String(localized: "Installed packages and caches. They come back on the next install.")
        case .worktree: return String(localized: "Extra checkouts whose work landed or went quiet. Branches and commits stay.")
        case .data: return String(localized: "These may hold data you made. Review each one.")
        }
    }

    static func of(_ items: [Item]) -> AreaCost {
        if !items.isEmpty, items.allSatisfy(\.isWorktree) { return .worktree }
        let costs = Set(items.map(\.cost))
        if costs.contains("data") { return .data }
        if costs.contains("redownload") { return .redownload }
        if costs.contains("rebuild") { return .rebuild }
        return .nothing
    }
}

// MARK: - Grouped list (overview default), like the Storage list in System Settings

/// Areas in sections by what a clean costs, each row: icon, title, where and when, size, info.
struct AreaGroupedList: View {
    var areas: [AreaSummary]
    var onOpen: (AreaSummary) -> Void
    var onReview: ([Item]) -> Void

    var body: some View {
        let all = max(areas.reduce(0) { $0 + $1.reclaim }, 1)
        let sections = AreaCost.allCases.compactMap { c -> (AreaCost, [AreaSummary])? in
            let rows = areas.filter { $0.cost == c }
            return rows.isEmpty ? nil : (c, rows)
        }
        VStack(alignment: .leading, spacing: 14) {
            ForEach(sections, id: \.0) { cost, rows in
                let bytes = rows.reduce(0) { $0 + $1.reclaim }
                VStack(alignment: .leading, spacing: 6) {
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text(cost.title).textStyle(.subheadline, weight: .semibold)
                            .help(cost.subtitle)
                        Spacer()
                        Button("Clean \(Fmt.bytes(bytes))…") {
                            onReview(rows.flatMap(\.items).filter(\.isCleanable))
                        }
                        .scaledControlSize(.small)
                        .help("\(cost.subtitle) You review it before anything goes.")
                    }
                    VStack(spacing: 0) {
                        ForEach(Array(rows.enumerated()), id: \.element.id) { idx, a in
                            if idx > 0 { Divider().padding(.leading, 46) }
                            AreaListRow(area: a, share: Double(a.reclaim) / Double(all)) { onOpen(a) }
                                .contextMenu {
                                    Button("Clean \(Fmt.bytes(a.reclaim))…") { onReview(a.items.filter(\.isCleanable)) }
                                    Button("Show in Browse") { onOpen(a) }
                                    Divider()
                                    let paths = a.items.filter { !$0.isVirtual }.map { URL(fileURLWithPath: $0.path) }
                                    Button("Reveal in Finder") { NSWorkspace.shared.activateFileViewerSelecting(paths) }
                                        .disabled(paths.isEmpty)
                                    Button("Copy Paths") { Pasteboard.copy(paths.map(\.path).joined(separator: "\n")) }
                                        .disabled(paths.isEmpty)
                                }
                        }
                    }
                    .card()
                }
            }
        }
    }
}

struct AreaListRow: View {
    var area: AreaSummary
    /// Share of everything not in use, shown like "38%".
    var share: Double
    var onOpen: () -> Void
    @State private var hovering = false

    var body: some View {
        HStack(spacing: 10) {
            AreaIcon(symbol: area.bucket.symbol, color: area.bucket.swiftColor)
            VStack(alignment: .leading, spacing: 1) {
                HStack(spacing: 5) {
                    Text(area.title).lineLimit(1)
                    Text(Self.percent(share)).foregroundStyle(.secondary).monospacedDigit()
                }
                Text(area.detail)
                    .textStyle(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            Spacer(minLength: 8)
            Text(Fmt.bytes(area.reclaim))
                .monospacedDigit()
                .foregroundStyle(.secondary)
                .contentTransition(.numericText())
            Button(action: onOpen) { Image(systemName: "info.circle") }
                .buttonStyle(.borderless)
                .foregroundStyle(.secondary)
                .help("Show these items in Browse")
                .accessibilityLabel("Show in Browse")
        }
        .textStyle(.callout)
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(Color.primary.opacity(hovering ? 0.04 : 0))
        .contentShape(Rectangle())
        .onTapGesture(perform: onOpen)
        .onHover { hovering = $0 }
        .help(area.note)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(area.title), \(Fmt.bytes(area.reclaim)), \(area.detail)")
        .accessibilityAddTraits(.isButton)
        .accessibilityAction(.default, onOpen)
    }

    static func percent(_ f: Double) -> String {
        f < 0.001 ? "<0.1%" : f < 0.1 ? String(format: "%.1f%%", f * 100) : "\(Int((f * 100).rounded()))%"
    }
}

/// A small rounded tile with the bucket's symbol, like the icons in System Settings > Storage.
struct AreaIcon: View {
    var symbol: String
    var color: Color
    var size: CGFloat = 26

    var body: some View {
        RoundedRectangle(cornerRadius: size * 0.24, style: .continuous)
            .fill(color.gradient)
            .frame(width: size, height: size)
            .overlay(Image(systemName: symbol).font(.system(size: size * 0.5, weight: .medium)).foregroundStyle(.white))
    }
}

// MARK: - A: ranked by what you can free (overview)

/// One row per area, sorted by what it frees, with a bar scaled to the biggest.
struct AreaRankList: View {
    var areas: [AreaSummary]
    var limit = 7
    var onOpen: (AreaSummary) -> Void
    var onMore: () -> Void

    var body: some View {
        let shown = Array(areas.prefix(limit))
        let rest = areas.dropFirst(limit)
        let biggest = max(areas.first?.reclaim ?? 1, 1)
        VStack(spacing: 0) {
            ForEach(Array(shown.enumerated()), id: \.element.id) { idx, a in
                if idx > 0 { Divider().padding(.leading, 38) }
                AreaRankRow(area: a, fraction: Double(a.reclaim) / Double(biggest)) { onOpen(a) }
            }
            if !rest.isEmpty {
                Divider().padding(.leading, 38)
                Button(action: onMore) {
                    HStack {
                        Text("\(rest.count) more areas")
                        Spacer()
                        Text(Fmt.bytes(rest.reduce(0) { $0 + $1.reclaim })).monospacedDigit()
                        Image(systemName: "chevron.right").textStyle(.caption2).foregroundStyle(.tertiary)
                    }
                    .textStyle(.callout)
                    .foregroundStyle(.secondary)
                    .padding(.leading, 28)
                    .padding(.horizontal, 10)
                    .frame(minHeight: 30)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.vertical, 2)
        .card()
    }
}

struct AreaRankRow: View {
    var area: AreaSummary
    var fraction: Double
    var onOpen: () -> Void
    @State private var hovering = false

    var body: some View {
        Button(action: onOpen) {
            HStack(spacing: 10) {
                Image(systemName: area.bucket.symbol)
                    .foregroundStyle(area.bucket.swiftColor)
                    .frame(width: 18)
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        Text(area.group).fontWeight(.medium).lineLimit(1)
                        Text(area.bucket.displayName).foregroundStyle(.secondary).lineLimit(1)
                    }
                    Text(area.note)
                        .textStyle(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                .scaledFrame(minWidth: 220, maxWidth: 380, alignment: .leading)
                .layoutPriority(1)
                RankBar(fraction: fraction)
                    .frame(minWidth: 60)
                VStack(alignment: .trailing, spacing: 2) {
                    Text(Fmt.bytes(area.reclaim))
                        .fontWeight(.medium)
                        .monospacedDigit()
                        .contentTransition(.numericText())
                    Text("\(area.count) items")
                        .textStyle(.caption)
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                        .contentTransition(.numericText())
                }
                .scaledFrame(width: 76, alignment: .trailing)
                Image(systemName: "chevron.right").textStyle(.caption2).foregroundStyle(.tertiary)
            }
            .textStyle(.callout)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(Color.primary.opacity(hovering ? 0.04 : 0))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .help("\(Fmt.bytes(area.reclaim)) not in use of \(Fmt.bytes(area.total)) in \(area.group). Click to browse.")
    }
}

/// A calm horizontal bar on a faint track.
struct RankBar: View {
    var fraction: Double
    var height: CGFloat = 6

    var body: some View {
        GeometryReader { g in
            ZStack(alignment: .leading) {
                Capsule().fill(Color.primary.opacity(0.06))
                Capsule().fill(Palette.reclaim)
                    .frame(width: max(height, g.size.width * min(max(fraction, 0), 1)))
            }
        }
        .frame(height: height)
        .animation(.smooth, value: fraction)
    }
}

// MARK: - E: pick areas, see a running total, clean once (menu bar panel)

struct AreaPicker: View {
    @Environment(Store.self) private var store
    var areas: [AreaSummary]
    var limit = 6
    var disabled: Bool
    var onReview: (Set<String>?) -> Void
    /// The big button: cleans the ticked areas right away (nil = all of them).
    var onClean: (Set<String>?) -> Void
    var onOpen: (AreaSummary) -> Void
    var onOpenAll: () -> Void
    @AppStorage("menuAreasExpanded") private var expanded = false

    /// Rows past the limit share one checkbox.
    private static let restKey = "__rest__"

    var body: some View {
        let shown = Array(areas.prefix(limit))
        let rest = Array(areas.dropFirst(limit))
        let restBytes = rest.reduce(0) { $0 + $1.reclaim }
        let selected = areas.filter { !isExcluded($0, rest: rest) }
        let all = max(areas.reduce(0) { $0 + $1.reclaim }, 1)
        let total = selected.reduce(0) { $0 + $1.reclaim }
        VStack(alignment: .leading, spacing: 0) {
            if areas.isEmpty {
                Label("Nothing to clean", systemImage: "checkmark.circle")
                    .textStyle(.callout)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 14)
                    .padding(.bottom, 12)
            } else {
                Button { onClean(selected.count == areas.count ? nil : Set(selected.map(\.id))) } label: {
                    Text(total > 0 ? "Clean \(Fmt.bytes(total))" : "Pick what to clean")
                        .monospacedDigit()
                        .contentTransition(.numericText())
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .disabled(disabled || total == 0)
                .animation(.snappy, value: total)
                .padding(.horizontal, 14)
                .help("Cleans right away. Only items nothing is using, and only what's safe without a review.")
                disclosure(shown: shown, rest: rest)
                if expanded {
                    VStack(spacing: 0) {
                        ForEach(shown) { a in
                            row(id: a.id, symbol: a.bucket.symbol, color: a.bucket.swiftColor, title: a.title,
                                detail: a.shortNote, bytes: a.reclaim, share: Double(a.reclaim) / Double(all))
                            .help(a.note)
                            .contextMenu { menu(ids: [a.id], items: a.items, open: { onOpen(a) }) }
                        }
                        if !rest.isEmpty {
                            row(id: Self.restKey, symbol: "ellipsis.circle", color: .secondary,
                                title: String(localized: "\(rest.count) more"),
                                detail: rest.prefix(3).map(\.group).joined(separator: ", "), bytes: restBytes,
                                share: Double(restBytes) / Double(all))
                            .contextMenu { menu(ids: Set(rest.map(\.id)), items: rest.flatMap(\.items), open: onOpenAll) }
                        }
                    }
                    .padding(.horizontal, 5)
                    .padding(.bottom, 6)
                    .transition(.opacity.combined(with: .move(edge: .top)))
                }
            }
        }
    }

    /// "▸ 7 areas · DerivedData, Rust, Swift" — opens the checklist behind the button.
    private func disclosure(shown: [AreaSummary], rest: [AreaSummary]) -> some View {
        @Bindable var store = store
        let excluded = store.menuExcludedAreas.count
        return HStack(spacing: 6) {
            Button { withAnimation(.snappy) { expanded.toggle() } } label: {
                HStack(spacing: 5) {
                    Image(systemName: "chevron.right")
                        .textStyle(.caption2, weight: .semibold)
                        .rotationEffect(.degrees(expanded ? 90 : 0))
                        .frame(width: 10)
                    Text(excluded > 0 ? "\(areas.count - excluded) of \(areas.count) areas" : "\(areas.count) areas")
                    if !expanded {
                        Text(areas.prefix(3).map(\.group).joined(separator: ", "))
                            .foregroundStyle(.tertiary)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                    Spacer(minLength: 4)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(expanded ? "Hide areas" : "Show areas")
            if expanded {
                Button(store.menuExcludedAreas.isEmpty ? "None" : "All") {
                    store.menuExcludedAreas = store.menuExcludedAreas.isEmpty
                        ? Set(shown.map(\.id) + (rest.isEmpty ? [] : [Self.restKey])) : []
                }
                .buttonStyle(.link)
                .help(store.menuExcludedAreas.isEmpty ? "Untick every area" : "Tick every area")
            }
        }
        .textStyle(.caption)
        .foregroundStyle(.secondary)
        .padding(.horizontal, 14)
        .padding(.top, 8)
        .padding(.bottom, expanded ? 3 : 10)
    }

    @ViewBuilder
    private func menu(ids: Set<String>, items: [Item], open: @escaping () -> Void) -> some View {
        Button("Clean Only This…") { onReview(ids) }
            .disabled(disabled)
        Button("Show in Poo", action: open)
        let paths = items.filter { !$0.isVirtual }.map { URL(fileURLWithPath: $0.path) }
        Button("Reveal in Finder") { NSWorkspace.shared.activateFileViewerSelecting(paths) }
            .disabled(paths.isEmpty)
        Divider()
        Button("Copy Paths") {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(paths.map(\.path).joined(separator: "\n"), forType: .string)
        }
        .disabled(paths.isEmpty)
    }

    private func isExcluded(_ a: AreaSummary, rest: [AreaSummary]) -> Bool {
        if rest.contains(where: { $0.id == a.id }) { return store.menuExcludedAreas.contains(Self.restKey) }
        return store.menuExcludedAreas.contains(a.id)
    }

    private func row(id: String, symbol: String, color: Color, title: String, detail: String, bytes: UInt64, share: Double) -> some View {
        let on = !store.menuExcludedAreas.contains(id)
        return Button {
            if on { store.menuExcludedAreas.insert(id) } else { store.menuExcludedAreas.remove(id) }
        } label: {
            HStack(spacing: 8) {
                // Colored check circles, one color per area, like Telegram's storage screen.
                Image(systemName: on ? "checkmark.circle.fill" : "circle")
                    .foregroundStyle(on ? color : Color.secondary)
                    .textStyle(.title3)
                VStack(alignment: .leading, spacing: 0) {
                    Text(title).lineLimit(1)
                    Text(detail).textStyle(.caption).foregroundStyle(.secondary).lineLimit(1)
                }
                Spacer(minLength: 6)
                Text(Fmt.bytes(bytes))
                    .monospacedDigit()
                    .foregroundStyle(on ? .primary : .secondary)
                    .contentTransition(.numericText())
            }
            .padding(.horizontal, 9)
            .padding(.vertical, 4)
            .contentShape(Rectangle())
        }
        .buttonStyle(MenuRowStyle())
        .accessibilityAddTraits(on ? .isSelected : [])
        .accessibilityLabel("\(title), \(Fmt.bytes(bytes)), \(AreaListRow.percent(share)) of what you can clean")
    }
}

// MARK: - Freshness

/// "Updated 12s ago", with a small spinner while a scan or a watched change is picked up.
struct FreshnessLabel: View {
    @Environment(Store.self) private var store

    var body: some View {
        HStack(spacing: 5) {
            if store.refreshing {
                ProgressView().controlSize(.mini)
                    .transition(.opacity)
            }
            if let r = store.report {
                TimelineView(.periodic(from: .now, by: 1)) { ctx in
                    Text(store.refreshing ? "Updating…" : "Updated \(Self.age(r.scannedAt, now: ctx.date))")
                        .monospacedDigit()
                }
            }
        }
        .animation(.default, value: store.refreshing)
        .help(store.watching ? "Poo is watching your folders and updates as they change." : "")
    }

    static func age(_ d: Date, now: Date) -> String {
        let s = max(0, Int(now.timeIntervalSince(d)))
        switch s {
        case ..<5: return String(localized: "just now")
        case ..<60: return String(localized: "\(s)s ago")
        case ..<3600: return String(localized: "\(s / 60)m ago")
        case ..<86_400: return String(localized: "\(s / 3600)h ago")
        default: return String(localized: "\(s / 86_400)d ago")
        }
    }
}
