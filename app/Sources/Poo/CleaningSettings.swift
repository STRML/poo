import AppKit
import SwiftUI

/// Settings > Cleaning: when things count as active, in use, idle or unused, how far Poo
/// goes on its own, and what you always keep, check first or call disposable. Everything is
/// `[safety]` and `[scan]` in config.toml, so `poo config` and agents change the same values.
struct CleaningSettings: View {
    @Environment(Store.self) private var store

    private static let autoTiers: [(String, String)] = [
        ("junk", String(localized: "Junk only")),
        ("cold", String(localized: "Unused")),
        ("idle", String(localized: "Unused and idle")),
        ("warm", String(localized: "Anything not active now")),
    ]

    var body: some View {
        let s = store.safety ?? SafetyConfig()
        let w = store.scanWindows ?? ScanWindows()
        Form {
            Section {
                Picker(selection: Binding(get: { s.auto_max_tier ?? "idle" }, set: { v in Task { await store.setAutoTier(v) } })) {
                    ForEach(Self.autoTiers, id: \.0) { Text($0.1).tag($0.0) }
                } label: {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Schedules and the low-disk guard clean")
                        Text("How far routine cleanups go without asking.").textStyle(.caption).foregroundStyle(.secondary)
                    }
                }
                Picker(selection: Binding(get: { store.agentTier ?? "cold" }, set: { v in Task { await store.setAgentTier(v) } })) {
                    ForEach(Self.autoTiers, id: \.0) { Text($0.1).tag($0.0) }
                } label: {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Agents clean without asking")
                        Text("Coding agents ask you before cleaning anything beyond this.").textStyle(.caption).foregroundStyle(.secondary)
                    }
                }
            } header: {
                Text("On its own")
            } footer: {
                Text("If the disk is still nearly full after cleaning what nothing uses, the low-disk guard also cleans items in use, least regret first. Active, check-first and kept items are only cleaned when you pick them.")
                    .textStyle(.caption).foregroundStyle(.secondary)
            }

            Section {
                Picker("Pace", selection: Binding(get: { w.pace ?? "default" }, set: { v in Task { await store.setScan("pace", \.pace, v, text: v) } })) {
                    Text("Relaxed").tag("relaxed")
                    Text("Default").tag("default")
                    Text("Eager").tag("eager")
                }
                .pickerStyle(.segmented)
                window(.hot, "Used in the last", w.hot_minutes ?? 60, "hot_minutes", \.hot_minutes, unit: .minutes, range: 5...720, step: 5)
                window(.cold, "Untouched for", w.warm_days ?? 7, "warm_days", \.warm_days, unit: .days, range: 1...365)
                window(.idle, "Untouched, with nobody working there, for", w.idle_days ?? 3, "idle_days", \.idle_days, unit: .days, range: 1...90)
                window(.idle, "Builds of other checkouts of a repo, after", w.idle_hours ?? 6, "idle_hours", \.idle_hours, unit: .hours, range: 1...168)
                window(.warm, "Newest checkouts per repo that stay in use", w.keep_recent_checkouts ?? 2, "keep_recent_checkouts", \.keep_recent_checkouts, unit: .checkouts, range: 0...20)
                window(.cold, "Worktrees whose work landed, quiet for", w.landed_idle_hours ?? 1, "landed_idle_hours", \.landed_idle_hours, unit: .hours, range: 1...168)
                window(.idle, "Agent worktrees nobody has open, after", w.worktree_idle_hours ?? 4, "worktree_idle_hours", \.worktree_idle_hours, unit: .hours, range: 1...168)
            } header: {
                Text("When things count as unused")
            } footer: {
                Text("Relaxed doubles every window and eager halves it. A rule can set its own days in Rules.")
                    .textStyle(.caption).foregroundStyle(.secondary)
            }

            ForEach(SafetyList.allCases) { SafetyListSection(list: $0) }

            Section {
                LabeledContent("Saved in") {
                    HStack {
                        Text(Fmt.tilde(ConfigFile.url.path)).textStyle(.callout, design: .monospaced).textSelection(.enabled)
                        Button("Open") { ConfigFile.openInEditor() }
                        Button("Reveal") { NSWorkspace.shared.activateFileViewerSelecting([ConfigFile.url]) }
                    }
                }
                Text("Edit config.toml by hand, or ask your agent: it can run `poo config keys` and `poo config add safety.keep <folder>`. Poo picks up changes right away.")
                    .textStyle(.caption).foregroundStyle(.secondary)
            }
        }
        .formStyle(.grouped)
        .task { await store.loadCleaning() }
    }

    /// One window: which tier it decides, what it measures, and a stepper. Each click shows at
    /// once; the CLI saves the clicks in order and one rescan follows when they stop.
    private enum Unit {
        case minutes, hours, days, checkouts
        func text(_ n: Int) -> String {
            switch self {
            case .minutes: return String(localized: "\(n) minutes")
            case .hours: return String(localized: "\(n) hours")
            case .days: return String(localized: "\(n) days")
            case .checkouts: return String(localized: "\(n) checkouts")
            }
        }
    }

    private func window(_ tier: Tier, _ title: LocalizedStringKey, _ value: Int, _ key: String, _ path: WritableKeyPath<ScanWindows, Int?>,
                        unit: Unit, range: ClosedRange<Int>, step: Int = 1) -> some View {
        LabeledContent {
            Stepper(value: Binding(get: { value }, set: { v in Task { await store.setScan(key, path, v, text: "\(v)") } }), in: range, step: step) {
                Text(unit.text(value)).monospacedDigit()
            }
            .fixedSize()
        } label: {
            HStack(spacing: 6) {
                Text(tier.label)
                    .textStyle(.caption, weight: .medium)
                    .foregroundStyle(tier == .warm || tier == .hot ? Color.secondary : tier.color)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 1)
                    .background(.quaternary.opacity(0.6), in: Capsule())
                    .scaledFrame(width: 84, alignment: .leading)
                Text(title)
            }
        }
    }
}

/// One `[safety]` list with its entries, a field for globs and ids, and pickers for folders and buckets.
struct SafetyListSection: View {
    @Environment(Store.self) private var store
    var list: SafetyList
    @State private var draft = ""

    var body: some View {
        let entries = (store.safety ?? SafetyConfig()).entries(list)
        Section {
            ForEach(entries, id: \.self) { e in
                HStack {
                    Image(systemName: Self.symbol(e)).foregroundStyle(.secondary).frame(width: 18)
                    Text(display(e)).lineLimit(1).truncationMode(.middle)
                    if display(e) != e {
                        Text(e).textStyle(.caption, design: .monospaced).foregroundStyle(.tertiary).lineLimit(1)
                    }
                    Spacer()
                    Button {
                        Task { await store.setSafety(e, nil) }
                    } label: {
                        Image(systemName: "minus.circle")
                    }
                    .buttonStyle(.borderless)
                    .accessibilityLabel("Remove \(display(e))")
                }
                .contextMenu {
                    ForEach(SafetyList.allCases.filter { $0 != list }) { other in
                        Button("Move to \(other.title)") { Task { await store.setSafety(e, other) } }
                    }
                    Divider()
                    Button("Remove") { Task { await store.setSafety(e, nil) } }
                }
            }
            HStack {
                TextField("Add", text: $draft, prompt: Text("~/dev/app, ~/dev/**/fixtures, bucket:id, rule:id or tag:name"))
                    .labelsHidden()
                    .textFieldStyle(.roundedBorder)
                    .onSubmit(add)
                Menu {
                    Button("Folder…") { pickFolder() }
                    Menu("Bucket") {
                        ForEach(store.catalog?.buckets ?? []) { b in
                            Button(b.displayName) { Task { await store.setSafety("bucket:\(b.id)", list) } }
                        }
                    }
                } label: {
                    Image(systemName: "plus")
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .accessibilityLabel("Add to \(list.title)")
            }
        } header: {
            Label(list.title, systemImage: list.symbol)
        } footer: {
            Text(list.detail).textStyle(.caption).foregroundStyle(.secondary)
        }
    }

    private func add() {
        let e = draft.trimmingCharacters(in: .whitespaces)
        guard !e.isEmpty else { return }
        draft = ""
        Task { await store.setSafety(e, list) }
    }

    private func pickFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = true
        panel.prompt = String(localized: "Add")
        if panel.runModal() == .OK {
            Task { for url in panel.urls { await store.setSafety(Fmt.tilde(url.path), list) } }
        }
    }

    static func symbol(_ e: String) -> String {
        if e.hasPrefix("bucket:") { return "square.stack.3d.up" }
        if e.hasPrefix("rule:") { return "list.bullet.rectangle" }
        if e.hasPrefix("tag:") { return "tag" }
        return e.contains("*") || e.contains("?") ? "folder.badge.questionmark" : "folder"
    }

    /// "Bucket: Models", "Rule: Xcode DerivedData", or the path.
    private func display(_ e: String) -> String {
        if let id = e.stripping("bucket:") {
            return String(localized: "Bucket: \(store.catalog?.buckets.first { $0.id == id }?.displayName ?? id)")
        }
        if let id = e.stripping("rule:") {
            return String(localized: "Rule: \(store.catalog?.rules.first { $0.id == id }?.name ?? id)")
        }
        if let t = e.stripping("tag:") { return String(localized: "Tag: \(t)") }
        return e
    }
}

private extension String {
    func stripping(_ prefix: String) -> String? {
        hasPrefix(prefix) ? String(dropFirst(prefix.count)) : nil
    }
}

extension ConfigFile {
    /// Opens config.toml in the app that opens .toml files, or TextEdit.
    static func openInEditor() {
        let url = Self.url
        if !FileManager.default.fileExists(atPath: url.path) {
            try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? "# poo configuration. All keys: `poo config keys`.\n".write(to: url, atomically: true, encoding: .utf8)
        }
        let editor = NSWorkspace.shared.urlForApplication(toOpen: url)
            ?? NSWorkspace.shared.urlForApplication(withBundleIdentifier: "com.apple.TextEdit")
        guard let editor else { NSWorkspace.shared.open(url); return }
        NSWorkspace.shared.open([url], withApplicationAt: editor, configuration: NSWorkspace.OpenConfiguration())
    }
}
