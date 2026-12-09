import SwiftUI

/// Dense overview: the numbers, the one action, then where the space is and the biggest items.
struct OverviewView: View {
    @Environment(Store.self) private var store
    @Environment(Navigation.self) private var nav
    @AppStorage("overviewItems") private var itemScope = "all"
    /// "grouped" (sections by what a clean costs), "ranked" (bars scaled to the biggest area)
    /// or "classic" (part of each area's total).
    @AppStorage("overviewAreaStyle") private var areaStyle = "grouped"

    struct Area: Identifiable {
        var bucket: BucketSummary
        var group: String
        var reclaim: UInt64
        var total: UInt64
        var count: Int
        var id: String { bucket.id + "/" + group }
    }

    var body: some View {
        ScrollView {
            if let r = store.report {
                VStack(alignment: .leading, spacing: 18) {
                    summary(r)
                        .zIndex(1)
                    if r.items.allSatisfy(\.isReportOnly) {
                        ContentUnavailableView {
                            Label("No dev storage found", systemImage: "internaldrive")
                        } description: {
                            Text(r.roots.isEmpty ? "Poo looked in your dev folders and your tool caches." : "Poo looked in \(r.roots.map(Fmt.tilde).joined(separator: ", ")) and your tool caches.")
                        } actions: {
                            DevFoldersButton()
                        }
                        .frame(maxWidth: .infinity, minHeight: 240)
                    } else {
                        areas(r)
                        topItems(r)
                    }
                    footnotes(r)
                }
                // Readable on wide windows, like a System Settings pane.
                .frame(maxWidth: 1040)
                .frame(maxWidth: .infinity)
                .padding(.horizontal, 20)
                .padding(.vertical, 16)
            } else {
                NoReportView()
                    .frame(maxWidth: .infinity, minHeight: 460)
            }
        }
        .navigationTitle("Overview")
        .toolbar { ToolbarItem { AskAgentButton(target: "overview", title: String(localized: "Ask")) } }
        .task {
            await store.loadLight()
            await store.loadPurgeable()
        }
        .freshSubtitle(store.report.map { Fmt.items($0.items.count) } ?? "")
    }

    // MARK: Summary

    private func summary(_ r: Report) -> some View {
        let stale = r.plan("stale")
        let d = DiskBreakdown(report: r)
        return VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text("\(Fmt.bytes(d.free)) free")
                    .textStyle(.title2, weight: .semibold)
                    .monospacedDigit()
                    .contentTransition(.numericText())
                    .foregroundStyle(store.menubarWarns ? Color.orange : Color.primary)
                Text("of \(Fmt.bytes(d.total))")
                    .textStyle(.callout)
                    .foregroundStyle(.secondary)
                    .help(d.caption + (d.trackedExceedsUsed ? ". " + String(localized: "Poo tracks some data on other volumes (simulator runtimes), so it can exceed what this disk reports as used.") : ""))
                Spacer(minLength: 8)
                plansMenu(r)
                if (stale?.count ?? 0) > 0 {
                    Button("Clean \(Fmt.bytes(stale?.bytes ?? 0))…") { nav.review(plan: "stale") }
                        .buttonStyle(.borderedProminent)
                        .disabled(store.busy)
                        .help(stale?.displayDescription ?? "")
                } else {
                    Label("Nothing to clean", systemImage: "checkmark.circle")
                        .foregroundStyle(.secondary)
                        .help("Everything Poo found is in use or needs your call.")
                }
            }
            DiskBreakdownBar(breakdown: d, onReview: { nav.review(plan: "stale") })
            // One row when it fits, otherwise two; labels never wrap mid-word. Empty segments
            // are left out, like in the bar, except Free.
            let shown = d.segments.filter { $0.bytes > 0 || $0.kind == .free }
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 18) {
                    ForEach(shown) { s in legend(s) }
                    Spacer(minLength: 0)
                }
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 18) { ForEach(shown.prefix(3)) { s in legend(s) } }
                    HStack(spacing: 18) { ForEach(shown.dropFirst(3)) { s in legend(s) } }
                }
            }
        }
        .padding(12)
        .card()
    }

    private func legend(_ s: DiskBreakdown.Segment) -> some View {
        let filter: Set<ItemStatus>? = {
            switch s.kind {
            case .notInUse: return [.notInUse]
            case .inUse: return [.inUse]
            case .checkKept: return [.needsLook]
            default: return nil
            }
        }()
        let label = HStack(spacing: 6) {
            LegendSwatch(kind: s.kind)
            Text(s.label).foregroundStyle(.secondary)
            Text(Fmt.bytes(s.bytes)).monospacedDigit().fontWeight(.medium)
                .contentTransition(.numericText())
        }
        .textStyle(.callout)
        .lineLimit(1)
        .fixedSize()
        .contentShape(Rectangle())
        return Group {
            if let filter {
                Button { nav.browse(statuses: filter) } label: { label }
                    .buttonStyle(.plain)
                    .help(s.help + " " + String(localized: "Click to browse."))
            } else {
                label.help(s.help)
            }
        }
    }

    private func plansMenu(_ r: Report) -> some View {
        Menu("More plans") {
            ForEach(r.plans.filter { $0.id != "stale" && $0.id != "emergency" }) { p in
                Button("\(p.displayName) · \(Fmt.bytes(p.bytes))…") { nav.review(plan: p.id) }
                    .disabled(p.count == 0)
            }
            Menu("Emergency: free up to…") {
                ForEach([10, 20, 50, 100], id: \.self) { gb in
                    Button("\(gb) GB") { nav.review(plan: "emergency", free: UInt64(gb) * 1_000_000_000) }
                }
            }
        }
        .fixedSize()
        .help("Bigger cleanups that also take things you use. Each one is reviewed first.")
    }

    // MARK: Areas

    static func areas(_ r: Report, limit: Int = 8) -> [Area] {
        let visible = Dictionary(uniqueKeysWithValues: r.visibleBuckets.map { ($0.id, $0) })
        var acc: [String: Area] = [:]
        for i in r.items {
            guard let b = visible[i.bucket] else { continue }
            let key = i.bucket + "/" + i.group
            var a = acc[key] ?? Area(bucket: b, group: i.group, reclaim: 0, total: 0, count: 0)
            a.total += i.bytes
            if i.status == .notInUse { a.reclaim += i.bytes; a.count += 1 }
            acc[key] = a
        }
        return acc.values.filter { $0.reclaim > 0 }.sorted { $0.reclaim > $1.reclaim }.prefix(limit).map { $0 }
    }

    @ViewBuilder
    private func areas(_ r: Report) -> some View {
        if areaStyle == "grouped" {
            let grouped = store.areas
            if !grouped.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    header("Not in use · \(Fmt.bytes(grouped.reduce(0) { $0 + $1.reclaim }))", action: "Browse all") { nav.browse(statuses: [.notInUse]) }
                    AreaGroupedList(areas: grouped, onOpen: { a in
                        nav.browse(bucket: a.bucket.id, group: a.group, statuses: [.notInUse])
                    }, onReview: { nav.review(items: $0) })
                }
            }
        } else if areaStyle == "ranked" {
            let ranked = store.areas
            if !ranked.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    header("Not in use, by area", action: "Browse all") { nav.browse(statuses: [.notInUse]) }
                    AreaRankList(areas: ranked, onOpen: { a in
                        nav.browse(bucket: a.bucket.id, group: a.group, statuses: [.notInUse])
                    }, onMore: { nav.browse(statuses: [.notInUse]) })
                }
            }
        } else if case let areas = Self.areas(r), !areas.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                header("Not in use, by area", action: "Browse all") { nav.browse(statuses: [.notInUse]) }
                DenseList(areas) { a in
                    AreaRow(area: a)
                        .contentShape(Rectangle())
                        .onTapGesture { nav.browse(bucket: a.bucket.id, group: a.group, statuses: [.notInUse]) }
                        .contextMenu {
                            Button("Show in Browse") { nav.browse(bucket: a.bucket.id, group: a.group) }
                        }
                }
            }
        }
    }

    // MARK: Items

    @ViewBuilder
    private func topItems(_ r: Report) -> some View {
        let items = itemScope == "all" ? store.largest : Array(store.notInUse.prefix(12))
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text("Largest items").textStyle(.headline)
                Picker("", selection: Binding(get: { itemScope == "all" ? "all" : "not_in_use" }, set: { v in
                    itemScope = v
                    AppPrefsSync.write("app.overview_items", v)
                })) {
                    Text("Not in use").tag("not_in_use")
                    Text("All").tag("all")
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .scaledControlSize(.small)
                .fixedSize()
                Spacer()
                Button("Browse all") { nav.browse(statuses: itemScope == "all" ? [] : [.notInUse]) }
                    .buttonStyle(.link)
            }
            if items.isEmpty {
                Text(itemScope == "all" ? "Nothing found yet." : "Nothing is sitting unused.")
                    .textStyle(.callout).foregroundStyle(.secondary).padding(.vertical, 6)
            } else {
                DenseList(items) { i in
                    DenseItemRow(item: i)
                }
            }
        }
    }

    private func header(_ title: LocalizedStringKey, action: LocalizedStringKey, perform: @escaping () -> Void) -> some View {
        HStack {
            Text(title).textStyle(.headline)
            Spacer()
            Button(action, action: perform).buttonStyle(.link)
        }
    }

    @ViewBuilder
    private func footnotes(_ r: Report) -> some View {
        // Full Disk Access notes live in Elsewhere on This Mac.
        let lines = r.warnings.filter { !$0.contains("Full Disk Access") && !$0.hasPrefix("no roots configured") && !$0.hasPrefix("poo walks the dev folders it found") && !$0.hasPrefix("No dev folders to walk") } + [store.lastClean?.snapshot_note].compactMap { $0 }
        if !lines.isEmpty || store.freedThisWeek > 0 {
            VStack(alignment: .leading, spacing: 3) {
                if store.freedThisWeek > 0 {
                    Text("\(Fmt.bytes(store.freedThisWeek)) freed this week")
                        .help(store.lastClean.map { "Last clean freed \(Fmt.bytes($0.freed_bytes)): \($0.cleaned) cleaned, \($0.skipped) skipped" } ?? "")
                }
                ForEach(lines, id: \.self) { Text($0) }
            }
            .textStyle(.caption)
            .foregroundStyle(.secondary)
        }
    }
}

/// Rows in a rounded box with hairline separators, like a grouped table.
struct DenseList<Data: RandomAccessCollection, Row: View>: View where Data.Element: Identifiable {
    var data: Data
    var row: (Data.Element) -> Row

    init(_ data: Data, @ViewBuilder row: @escaping (Data.Element) -> Row) {
        self.data = data
        self.row = row
    }

    var body: some View {
        VStack(spacing: 0) {
            ForEach(Array(data.enumerated()), id: \.element.id) { idx, e in
                if idx > 0 { Divider().padding(.leading, 10) }
                row(e)
                    .padding(.horizontal, 10)
                    .frame(minHeight: 30)
            }
        }
        .padding(.vertical, 2)
        .card()
    }
}

struct AreaRow: View {
    var area: OverviewView.Area

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: area.bucket.symbol)
                .foregroundStyle(area.bucket.swiftColor)
                .frame(width: 18)
            Text(area.group)
                .lineLimit(1)
                .frame(width: 190, alignment: .leading)
            Text(area.bucket.displayName)
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .frame(width: 170, alignment: .leading)
            PartBar(part: area.reclaim, whole: area.total, height: 5)
                .frame(minWidth: 80, maxWidth: 240)
            Text("\(area.count) items")
                .foregroundStyle(.secondary)
                .frame(width: 64, alignment: .trailing)
            Text(Fmt.bytes(area.reclaim))
                .monospacedDigit()
                .frame(width: 72, alignment: .trailing)
            Text("of \(Fmt.bytes(area.total))")
                .monospacedDigit()
                .foregroundStyle(.secondary)
                .frame(width: 84, alignment: .leading)
            Image(systemName: "chevron.right").textStyle(.caption2).foregroundStyle(.tertiary)
        }
        .textStyle(.callout)
    }
}

/// A one-line item row: checkbox, name, project, status, used, size.
struct DenseItemRow: View {
    @Environment(Store.self) private var store
    @Environment(Navigation.self) private var nav
    var item: Item

    var body: some View {
        HStack(spacing: 10) {
            SelectBox(item: item)
            Text(item.name)
                .lineLimit(1)
                .truncationMode(.middle)
                .frame(maxWidth: .infinity, alignment: .leading)
                .help(Fmt.tilde(item.path))
            Text(item.project.map { URL(fileURLWithPath: $0).lastPathComponent } ?? item.group)
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
                .frame(width: 170, alignment: .leading)
            TierBadge(tier: item.tier)
                .frame(width: 86, alignment: .leading)
            Text(Fmt.ago(item.lastUsedDate))
                .foregroundStyle(.secondary)
                .frame(width: 64, alignment: .trailing)
            SizeLabel(item: item)
                .frame(width: 96, alignment: .trailing)
        }
        .textStyle(.callout)
        .contentShape(Rectangle())
        .contextMenu { ItemContextMenu(item: item) }
    }
}

/// Shared context menu for an item.
struct ItemContextMenu: View {
    @Environment(Store.self) private var store
    @Environment(Navigation.self) private var nav
    @Environment(\.openSettings) private var openSettings
    var item: Item

    var body: some View {
        Button("Clean…") { nav.review(items: [item]) }
            .disabled(!item.isCleanable)
        Button(store.selection.contains(item.id) ? "Deselect" : "Select") { store.toggle(item.id) }
            .disabled(!item.isCleanable)
        Divider()
        Button("Reveal in Finder") { store.reveal(item) }.disabled(item.isVirtual)
        Button("Open in Terminal") { Terminal.open(item.path) }.disabled(item.isVirtual)
        Button("Copy Path") { Pasteboard.copy(item.path) }
        if let p = item.project {
            Divider()
            Menu("Project “\(URL(fileURLWithPath: p).lastPathComponent)”") {
                Picker("Policy", selection: Binding(
                    get: { store.report?.projects.first { $0.path == p }?.policy ?? "auto" },
                    set: { new in Task { await store.setPolicy(p, new) } }
                )) {
                    ForEach(["auto", "active", "stale", "protected"], id: \.self) { Text(ProjectRow.policyLabel($0)).tag($0) }
                }
                .pickerStyle(.inline)
                Divider()
                ProjectRow.menu(p)
            }
        }
        Divider()
        Menu("Safety") {
            if !item.isVirtual {
                SafetyPicker(entry: Fmt.tilde(item.path), title: String(localized: "This Folder"))
            }
            SafetyPicker(entry: "rule:\(item.rule)", title: String(localized: "Every “\(store.catalog?.rules.first { $0.id == item.rule }?.name ?? item.rule)” Item"))
            Divider()
            Button("Cleaning Settings…") {
                UserDefaults.standard.set("cleaning", forKey: "settingsTab")
                openSettings()
            }
        }
        Divider()
        Button("Show All “\(item.group)”") { nav.browse(bucket: item.bucket, group: item.group) }
        Button("Turn Off Rule “\(store.catalog?.rules.first { $0.id == item.rule }?.name ?? item.rule)”") {
            Task { await store.configure(["rules", "disable", item.rule], rescan: true) }
        }
            .help("Poo stops listing this kind of item. Turn it back on in Settings › Rules.")
    }
}

/// Which `[safety]` list an entry is in, as an inline picker for context menus.
struct SafetyPicker: View {
    @Environment(Store.self) private var store
    var entry: String
    var title: String

    var body: some View {
        Picker(title, selection: Binding(
            get: { store.safety?.list(for: entry)?.rawValue ?? "auto" },
            set: { v in Task { await store.setSafety(entry, SafetyList(rawValue: v)) } }
        )) {
            Text("Poo Decides").tag("auto")
            ForEach(SafetyList.allCases) { Text($0.menuTitle).tag($0.rawValue) }
        }
        .pickerStyle(.inline)
    }
}

/// Right-click on a bucket in the sidebar.
struct BucketContextMenu: View {
    @Environment(Store.self) private var store
    @Environment(Navigation.self) private var nav
    var bucket: BucketSummary

    var body: some View {
        let notInUse = store.notInUse.filter { $0.bucket == bucket.id }
        Button("Clean \(Fmt.bytes(notInUse.reduce(0) { $0 + $1.total_bytes }))…") { nav.review(items: notInUse) }
            .disabled(notInUse.isEmpty || store.busy)
        Button("Select Not in Use") { store.select(notInUse, true) }
            .disabled(notInUse.isEmpty)
        Button("Show Not in Use") {
            nav.browse.statuses = [.notInUse]
            nav.section = .bucket(bucket.id)
        }
        Divider()
        Button("Hide Bucket") { Task { await store.configure(["buckets", "rm", bucket.id], rescan: true) } }
            .help("Hides it from Poo. Bring it back in Settings › Buckets.")
    }
}

enum Terminal {
    /// Opens the folder (or the file's folder) in Terminal.
    static func open(_ path: String) {
        var url = URL(fileURLWithPath: path)
        var isDir: ObjCBool = false
        if FileManager.default.fileExists(atPath: path, isDirectory: &isDir), !isDir.boolValue { url.deleteLastPathComponent() }
        guard let app = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "com.apple.Terminal") else { return }
        NSWorkspace.shared.open([url], withApplicationAt: app, configuration: NSWorkspace.OpenConfiguration())
    }
}
