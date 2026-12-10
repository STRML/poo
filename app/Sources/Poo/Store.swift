import AppKit
import Foundation
import Observation
import SwiftUI

@MainActor
@Observable
final class Store {
    var report: Report?
    var scanning = false
    var progress: ScanProgress?
    /// Something the user asked for failed (a setting, a clean, a backup). Scans never clear it.
    var error: String?
    /// The last scan failed. The next scan clears it.
    var scanError: String?
    var lastClean: CleanResult?
    var busy = false
    var catalog: Catalog?
    var integrations: [IntegrationTarget] = []
    var roots: RootsInfo?
    var schedules: [ScheduleEntry] = []
    var presets: [SchedulePreset] = []
    var backups: BackupList?
    /// False when the CLI does not know `poo backups` yet.
    var backupsAvailable = true
    var backupConfig: BackupConfig?
    var backupNote: String?
    var hooks: HookStatus?
    var hooksAvailable = true
    /// Free space is below the low-disk guard's threshold.
    var lowDisk = false
    @ObservationIgnored private var diskGuard: LowDiskGuard?
    var launchers: LauncherList?
    /// Bytes poo freed in the last 7 days (`poo history`).
    var freedThisWeek: UInt64 = 0
    /// A clean started from the menu bar panel, shown in the panel.
    var menuSession: CleanSession?
    /// Shown briefly after "Copy prompt".
    var toast: String?

    /// Item ids the user ticked in the window.
    var selection: Set<String> = []

    // MARK: Live sync state
    /// `poo watch` is running and watching the dev roots.
    var watching = false
    /// `poo watch` saw changes and is scanning them.
    var pendingChanges = false
    /// `[menubar]` from config.toml.
    var menubar = MenubarSettings.cached()
    /// Areas left out of the menu bar panel's clean (bucket/group keys).
    var menuExcludedAreas: Set<String> = []
    @ObservationIgnored private(set) var live: LiveSync?
    /// Identifies the report on screen, so reloading the same file is a no-op.
    @ObservationIgnored private var reportKey: String?

    /// A scan or a watched change is being picked up.
    var refreshing: Bool { scanning || pendingChanges }

    /// What the banners show: an action that failed, else a scan that failed.
    var shownError: String? { error ?? scanError }

    func dismissErrors() {
        error = nil
        scanError = nil
    }

    /// The low-disk guard is running a schedule right now.
    var autoCleaning = false

    /// Nothing is scanning or cleaning, so an update may relaunch the app.
    var isIdle: Bool { !busy && !scanning && !autoCleaning && menuSession == nil }

    // MARK: Derived from the report, computed once per report instead of in every view body

    /// Areas with something not in use, biggest first (overview, menu bar panel).
    private(set) var areas: [AreaSummary] = []
    /// Cleanable items nothing is using, biggest first.
    private(set) var notInUse: [Item] = []
    /// The biggest items Poo can act on, for the overview.
    private(set) var largest: [Item] = []
    /// Report-only items (Elsewhere on This Mac), biggest first.
    private(set) var reportOnly: [Item] = []
    /// Big downloads marked check first (simulator runtimes, SDKs, models), biggest first.
    /// Nothing removes these on its own; the Big Downloads section lets the user pick.
    private(set) var bigDownloads: [Item] = []
    /// Items by id, for selection and inspector lookups.
    @ObservationIgnored private var itemIndex: [String: Int] = [:]
    /// Bumps with every new report, so caches keyed on it go stale.
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var groupsCache: (key: String, value: [BrowseView.ItemGroup])?
    @ObservationIgnored private var projectItemsCache: (gen: Int, value: [String: [Item]])?

    private func derive() {
        generation += 1
        groupsCache = nil
        projectItemsCache = nil
        guard let r = report else {
            areas = []; notInUse = []; reportOnly = []; bigDownloads = []; largest = []; itemIndex = [:]
            return
        }
        largest = Array(r.items.filter { !$0.isReportOnly }.sorted { $0.total_bytes > $1.total_bytes }.prefix(12))
        reportOnly = r.items.filter(\.isReportOnly).sorted { $0.total_bytes > $1.total_bytes }
        bigDownloads = r.items.filter(\.isBigDownload).sorted { $0.total_bytes > $1.total_bytes }
        areas = AreaSummary.notInUse(r)
        notInUse = r.items.filter { $0.status == .notInUse && $0.isCleanable }.sorted { $0.total_bytes > $1.total_bytes }
        var idx: [String: Int] = [:]
        idx.reserveCapacity(r.items.count)
        for (n, i) in r.items.enumerated() { idx[i.id] = n }
        itemIndex = idx
    }

    func item(_ id: String) -> Item? {
        guard let n = itemIndex[id], let r = report, n < r.items.count else { return nil }
        return r.items[n]
    }

    /// Browse's groups for a filter, cached until the report or the filter changes.
    func groups(filter: BrowseFilter, bucket: String?) -> [BrowseView.ItemGroup] {
        let key = "\(generation)|\(filter.grouping.rawValue)|\(filter.sorting.rawValue)|\(filter.query)|\(filter.statuses.map(\.rawValue).sorted())|\(bucket ?? "")|\(filter.group ?? "")"
        if let c = groupsCache, c.key == key { return c.value }
        let g = BrowseView.groups(report: report, filter: filter, bucket: bucket)
        groupsCache = (key, g)
        return g
    }

    /// Items per project path, biggest first.
    var itemsByProject: [String: [Item]] {
        if let c = projectItemsCache, c.gen == generation { return c.value }
        var acc: [String: [Item]] = [:]
        for i in report?.items ?? [] { if let p = i.project { acc[p, default: []].append(i) } }
        for k in acc.keys { acc[k]!.sort { $0.total_bytes > $1.total_bytes } }
        projectItemsCache = (generation, acc)
        return acc
    }

    init() {
        // First frame from the cached report; rescan in the background when stale.
        report = PooCLI.cachedReport()
        reportKey = report.map(Self.key)
        derive()
        if let f = FreeSpace.read() { applyFree(f.free, total: f.total, animated: false) }
        // No scan before setup: the first scan waits for dev folders and permissions.
        Task {
            await AppPrefsSync.migrate()
            await loadAppPrefs()
        }
        if Onboarding.isDone {
            Task { await refreshIfStale() }
            Task { await loadCleaning() }
            diskGuard = LowDiskGuard(store: self)
            diskGuard?.start()
            startLive()
        }
    }

    func loadMenubar() async {
        do {
            let m = try await PooCLI.json(MenubarSettings.self, ["config", "get", "menubar"])
            if m != menubar { withAnimation(.snappy) { menubar = m } }
            m.cache()
        } catch {
            // A CLI without `[menubar]`: keep what's cached.
        }
    }

    /// Changes one `menubar.*` key through the CLI, showing it right away.
    func setMenubar(_ key: String, _ value: String, local: (inout MenubarSettings) -> Void) async {
        var m = menubar
        local(&m)
        withAnimation(.snappy) { menubar = m }
        m.cache()
        if let e = await writeConfig(["config", "set", "menubar.\(key)", value]) {
            self.error = Self.saveFailure(e)
            await loadMenubar()
        }
    }

    enum SpaceLevel { case ok, low, critical }

    /// Low below the menu bar threshold; critical below half of it. Never tinted when warnings are off.
    var spaceLevel: SpaceLevel {
        guard menubar.warn, let d = report?.disk, let t = menubar.threshold(total: d.total) else { return .ok }
        if d.free < t / 2 { return .critical }
        return d.free < t ? .low : .ok
    }

    /// Free space is below the menu bar's warning threshold.
    var menubarWarns: Bool {
        guard menubar.warn, let d = report?.disk, let t = menubar.threshold(total: d.total) else { return false }
        return d.free < t
    }

    func startLive() {
        guard live == nil else { return }
        live = LiveSync(store: self)
        Task { await loadMenubar() }
        // After the first frame, so window/panel lookups see real windows.
        DispatchQueue.main.async { self.live?.start() }
    }

    private static func key(_ r: Report) -> String {
        "\(r.scanned_at)/\(r.duration_ms)/\(r.total_bytes)/\(r.items.count)"
    }

    /// Shows a newer report without blanking: numbers animate from the old values.
    private func show(_ new: Report) {
        let k = Self.key(new)
        guard k != reportKey else { return }
        reportKey = k
        var new = new
        // Keep the live free-space reading; the report's is from scan time.
        if let old = report, Self.sameVolume(old, new) {
            new.disk = old.disk
        }
        withAnimation(.smooth(duration: 0.45)) {
            report = new
            derive()
        }
        if !selection.isEmpty { selection = selection.filter { itemIndex[$0] != nil } }
        updateFreeSpace()
    }

    private static func sameVolume(_ a: Report, _ b: Report) -> Bool { a.disk.total == b.disk.total }

    /// Reloads `report.json` after the CLI rewrote it. Decodes off the main thread.
    func reloadCachedReport() async {
        let url = PooCLI.reportURL
        let r = await Task.detached(priority: .userInitiated) { () -> Report? in
            guard let d = try? Data(contentsOf: url) else { return nil }
            return try? JSONDecoder().decode(Report.self, from: d)
        }.value
        if let r { show(r) }
    }

    /// Space macOS can reclaim on its own (purgeable caches, local snapshots): what it offers
    /// "for important use" beyond what `statfs` counts as free.
    var purgeable: UInt64 = 0

    func loadPurgeable() async {
        let p = await Task.detached(priority: .utility) { () -> UInt64 in
            guard let f = FreeSpace.read(),
                  let v = try? URL(fileURLWithPath: NSHomeDirectory()).resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey]),
                  let important = v.volumeAvailableCapacityForImportantUsage, important > 0 else { return 0 }
            let i = UInt64(important)
            return i > f.free ? i - f.free : 0
        }.value
        if p != purgeable { purgeable = p }
    }

    /// Reads free space with `statfs` (a cheap syscall) and updates the numbers if they moved.
    func updateFreeSpace() {
        guard let f = FreeSpace.read() else { return }
        applyFree(f.free, total: f.total, animated: true)
    }

    private func applyFree(_ free: UInt64, total: UInt64, animated: Bool) {
        guard var r = report, r.disk.total == total || r.disk.total == 0 else { return }
        // Ignore wobble below what the UI shows, so views don't redraw for nothing.
        let delta = free > r.disk.free ? free - r.disk.free : r.disk.free - free
        guard delta >= 5_000_000 else { return }
        r.disk.free = free
        r.disk.used = total > free ? total - free : 0
        if animated {
            withAnimation(.smooth) { report = r }
        } else {
            report = r
        }
    }

    var freeText: String {
        guard let r = report else { return "poo" }
        return Fmt.bytes(r.disk.free)
    }

    func refreshIfStale() async {
        let age = report.map { Date().timeIntervalSince($0.scannedAt) } ?? .infinity
        if age > 30 * 60 {
            await scan()
        }
    }

    /// A scan asked for while one runs: one more runs after it, full if any request was.
    @ObservationIgnored private var scanQueued = false
    @ObservationIgnored private var scanQueuedFull = false
    @ObservationIgnored private var scanWaiters: [CheckedContinuation<Void, Never>] = []

    /// Incremental by default (the CLI replays FSEvents since the last scan); `full` walks everything.
    /// Asked for while a scan runs, it runs once more afterwards (a folder added mid-scan, a setting
    /// changed) and returns when that one is done.
    func scan(full: Bool = false) async {
        if scanning {
            scanQueued = true
            scanQueuedFull = scanQueuedFull || full
            await withCheckedContinuation { scanWaiters.append($0) }
            return
        }
        scanning = true
        var full = full
        while true {
            await scanOnce(full: full)
            guard scanQueued else { break }
            full = scanQueuedFull
            scanQueued = false
            scanQueuedFull = false
        }
        scanning = false
        progress = nil
        let waiters = scanWaiters
        scanWaiters = []
        waiters.forEach { $0.resume() }
    }

    private func scanOnce(full: Bool) async {
        scanError = nil
        progress = nil
        do {
            let data: Data
            do {
                data = try await runScan(full ? ["scan", "--progress", "--full"] : ["scan", "--progress"])
            } catch let f as PooCLI.Failure where full && f.kind == "usage" {
                // A CLI from before incremental scans always walks everything.
                data = try await runScan(["scan", "--progress"])
            }
            let r = try await Task.detached(priority: .userInitiated) {
                try JSONDecoder().decode(Report.self, from: data)
            }.value
            show(r)
        } catch {
            scanError = error.localizedDescription
        }
    }

    private func runScan(_ args: [String]) async throws -> Data {
        try await PooCLI.run(args) { line in
                guard let d = line.data(using: .utf8),
                      let obj = try? JSONSerialization.jsonObject(with: d) as? [String: Any],
                      obj["event"] as? String == "progress",
                      let p = obj["progress"],
                      let pd = try? JSONSerialization.data(withJSONObject: p),
                      let prog = try? JSONDecoder().decode(ScanProgress.self, from: pd) else { return }
                Task { @MainActor in self.progress = prog }
            }
    }

    func items(in bucket: String) -> [Item] {
        report?.items.filter { $0.bucket == bucket } ?? []
    }

    @ObservationIgnored private var lastLightLoad: Date?

    /// History and schedules for the panel and overview, at most once a minute (and after
    /// every clean), so opening the panel doesn't spawn the CLI each time.
    func loadLight() async {
        if let t = lastLightLoad, Date().timeIntervalSince(t) < 60 { return }
        lastLightLoad = Date()
        await loadHistory()
        await loadSchedules()
    }

    func loadHistory() async {
        guard let h = try? await PooCLI.json(HistoryList.self, ["history"]) else { return }
        let since = Int64(Date().timeIntervalSince1970) - 7 * 86_400
        freedThisWeek = h.history.filter { $0.at >= since }.reduce(0) { $0 + $1.bytes }
    }

    func plan(_ id: String, free: UInt64? = nil, bucket: String? = nil) async throws -> PlanResult {
        var args = ["plan", id]
        if let bucket { args.append(bucket) }
        if let free { args += ["--free", "\(free)"] }
        return try await PooCLI.json(PlanResult.self, args)
    }

    func clean(ids: [String], mode: CleanMode = .safe) async {
        guard !ids.isEmpty else { return }
        busy = true
        defer { busy = false }
        var args = ["clean"] + ids + ["--yes"]
        if let flag = mode.flag { args.append(flag) }
        await runClean(args)
    }

    /// Starts a clean with live progress. The sheet shows the returned session.
    func startClean(_ items: [Item], mode: CleanMode, dryRun: Bool = false) -> CleanSession {
        let session = CleanSession(items: items, freeBefore: report?.disk.free)
        session.dryRun = dryRun
        busy = true
        Task {
            var args = ["clean"] + items.map(\.id) + ["--yes"]
            if let flag = mode.flag { args.append(flag) }
            if dryRun { args.append("--dry-run") }
            do {
                var data: Data
                do {
                    data = try await runStreaming(args + ["--progress"], session)
                } catch let f as PooCLI.Failure where f.kind == "usage" && f.message.contains("--progress") {
                    // Older CLI without progress: same clean, no stream (it never started).
                    session.status = "working"
                    data = try await runStreaming(args, session)
                } catch let f as PooCLI.Failure where f.kind == "partial" && f.output != nil {
                    // Some items failed: the rest were cleaned, and the result says which and why.
                    data = f.output!
                }
                let r = try JSONDecoder().decode(CleanResult.self, from: data)
                if !r.dry_run { lastClean = r }
                session.finish(r)
            } catch {
                session.phase = .failed(error.localizedDescription)
            }
            busy = false
            if !dryRun {
                await reloadCachedReport()
                selection.subtract(items.map(\.id))
                await loadHistory()
                await scan()
            }
        }
        return session
    }

    private func runStreaming(_ args: [String], _ session: CleanSession) async throws -> Data {
        try await PooCLI.run(args, onStderrLine: { line in
            guard let d = line.data(using: .utf8),
                  let obj = try? JSONSerialization.jsonObject(with: d) as? [String: Any],
                  obj["event"] as? String == "clean-progress",
                  let e = try? JSONDecoder().decode(CleanProgressEvent.self, from: d) else { return }
            Task { @MainActor in session.apply(e) }
        }, onStart: { p in
            Task { @MainActor in session.attach(p) }
        })
    }

    func clean(plan: String, free: UInt64? = nil) async {
        busy = true
        defer { busy = false }
        var args = ["clean", "--plan", plan, "--yes"]
        if let free { args += ["--free", "\(free)"] }
        await runClean(args)
    }

    private func runClean(_ args: [String]) async {
        do {
            let data = try await PooCLI.run(args)
            lastClean = try JSONDecoder().decode(CleanResult.self, from: data)
        } catch let f as PooCLI.Failure where f.kind == "partial" {
            if let out = f.output, let r = try? JSONDecoder().decode(CleanResult.self, from: out) { lastClean = r }
            self.error = f.message
        } catch {
            self.error = error.localizedDescription
        }
        // The CLI already removed cleaned items from the cached report.
        await reloadCachedReport()
        selection.removeAll()
        updateFreeSpace()
        await loadHistory()
        await scan()
    }

    /// Below the low-disk guard's threshold, or under 10% free.
    var isLowOnSpace: Bool {
        if lowDisk { return true }
        guard let d = report?.disk, d.total > 0 else { return false }
        return d.free < d.total / 10
    }

    var selectedItems: [Item] {
        selection.compactMap(item).sorted { $0.total_bytes > $1.total_bytes }
    }

    func toggle(_ id: String) {
        if selection.contains(id) { selection.remove(id) } else { selection.insert(id) }
    }

    func select(_ items: [Item], _ on: Bool) {
        let ids = items.filter(\.isCleanable).map(\.id)
        if on { selection.formUnion(ids) } else { selection.subtract(ids) }
    }

    // MARK: Backups (made by the CLI before it removes worktrees, stashes, branches)

    func loadBackups() async {
        do {
            backups = try await PooCLI.json(BackupList.self, ["backups", "ls"])
            backupsAvailable = true
        } catch {
            backups = nil
            backupsAvailable = false
        }
    }

    func pruneBackups(ids: [String]) async {
        guard !ids.isEmpty else { return }
        await pruneBackups(["backups", "prune"] + ids + ["--yes"])
    }

    func pruneBackups(olderThanDays days: Int) async {
        await pruneBackups(["backups", "prune", "--older-than", "\(days)d", "--yes"])
    }

    private func pruneBackups(_ args: [String]) async {
        struct PruneResult: Decodable {
            var pruned: [String]
            var failed: [[String]]
        }
        await backupCommand(args) { data in
            let result = try JSONDecoder().decode(PruneResult.self, from: data)
            let summary = String(localized: "Pruned \(result.pruned.count) backups")
            let failures = result.failed.map { $0.joined(separator: " · ") }
            return ([summary] + failures).joined(separator: "\n")
        }
    }

    func restoreBackup(_ id: String) async {
        await backupCommand(["backups", "restore", id, "--yes"]) { _ in
            String(localized: "Restored backup \(id)")
        }
    }

    private func backupCommand(_ args: [String], note: (Data) throws -> String) async {
        busy = true
        defer { busy = false }
        do {
            backupNote = try note(await PooCLI.run(args))
        } catch {
            self.error = error.localizedDescription
        }
        await loadBackups()
    }

    /// Anonymous error reports (`telemetry.enabled`), nil until loaded.
    var telemetryEnabled: Bool?

    func loadTelemetry() async {
        struct T: Codable { var enabled: Bool? }
        telemetryEnabled = (try? await PooCLI.json(T.self, ["config", "get", "telemetry"]))?.enabled ?? false
    }

    func setTelemetry(_ on: Bool) async {
        telemetryEnabled = on
        if let e = await writeConfig(["config", "set", "telemetry.enabled", on ? "true" : "false"]) {
            self.error = Self.saveFailure(e)
        }
        await loadTelemetry()
    }

    // MARK: Cleaning rules: [safety] and the [scan] windows in config.toml

    var safety: SafetyConfig?
    var scanWindows: ScanWindows?
    /// `agents.auto_clean_max_tier`.
    var agentTier: String?
    @ObservationIgnored private var rescanTask: Task<Void, Never>?

    func loadCleaning() async {
        struct Agents: Codable { var auto_clean_max_tier: String? }
        if let s = try? await PooCLI.json(SafetyConfig.self, ["config", "get", "safety"]), s != safety { safety = s }
        if let w = try? await PooCLI.json(ScanWindows.self, ["config", "get", "scan"]), w != scanWindows { scanWindows = w }
        agentTier = (try? await PooCLI.json(Agents.self, ["config", "get", "agents"]))?.auto_clean_max_tier ?? "cold"
    }

    /// Changes one key. Changes to how items are tiered rescan once the edits settle.
    func setConfig(_ key: String, _ value: String, retier: Bool = true) async {
        await editConfig(["config", "set", key, value], retier: retier)
    }

    /// Changes one `[scan]` key, showing the new value before the CLI has saved it.
    func setScan<V>(_ key: String, _ path: WritableKeyPath<ScanWindows, V?>, _ value: V, text: String) async {
        var w = scanWindows ?? ScanWindows()
        w[keyPath: path] = value
        scanWindows = w
        await editConfig(["config", "set", "scan.\(key)", text])
    }

    /// `safety.auto_max_tier`, shown right away.
    func setAutoTier(_ tier: String) async {
        var s = safety ?? SafetyConfig()
        s.auto_max_tier = tier
        safety = s
        await editConfig(["config", "set", "safety.auto_max_tier", tier], retier: false)
    }

    /// `agents.auto_clean_max_tier`, shown right away.
    func setAgentTier(_ tier: String) async {
        agentTier = tier
        await editConfig(["config", "set", "agents.auto_clean_max_tier", tier], retier: false)
    }

    /// Puts an entry in one safety list, or in none (poo decides).
    func setSafety(_ entry: String, _ list: SafetyList?) async {
        if let list {
            await editConfig(["config", "add", list.key, entry])
        } else if let current = safety?.list(for: entry) {
            await editConfig(["config", "rm", current.key, entry])
        }
    }

    private func editConfig(_ args: [String], retier: Bool = true) async {
        if let e = await writeConfig(args) { self.error = Self.saveFailure(e) }
        // Reading back mid-burst would put older values over newer clicks.
        if pendingWrites == 0 { await loadCleaning() }
        if retier { scheduleRescan() }
    }

    // MARK: Config writes, one at a time

    @ObservationIgnored private var writeChain: Task<Void, Never>?
    /// Writes queued or running. Reads that would show older values wait for zero.
    @ObservationIgnored private(set) var pendingWrites = 0

    /// Runs a command that changes config.toml after the ones before it, so quick clicks never
    /// race each other on the file. Returns the error, if any.
    @discardableResult
    func writeConfig(_ args: [String]) async -> Error? {
        pendingWrites += 1
        defer { pendingWrites -= 1 }
        let previous = writeChain
        let run = Task { () -> Error? in
            await previous?.value
            do { _ = try await PooCLI.run(args); return nil } catch { return error }
        }
        writeChain = Task { _ = await run.value }
        return await run.value
    }

    /// "Couldn't save that setting: <what the CLI said>".
    static func saveFailure(_ e: Error) -> String {
        String(localized: "Couldn't save that setting: \(e.localizedDescription)")
    }

    /// One rescan after a burst of edits (stepper clicks), to re-tier items.
    func scheduleRescan() {
        rescanTask?.cancel()
        rescanTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(1.5))
            guard !Task.isCancelled else { return }
            await self?.scan()
        }
    }

    /// config.toml changed (the app, `poo config`, an agent or an editor).
    func configChanged() async {
        // The app's own writes land here too; read back once they settle.
        guard pendingWrites == 0 else { return }
        await loadMenubar()
        await loadAppPrefs()
        if safety != nil || scanWindows != nil { await loadCleaning() }
        // Schedules live in config.toml too (an agent or `poo schedule` may change them).
        if schedulesLoaded { await loadSchedules() }
    }

    /// `app.notify_cleans`: a notification when a routine or the guard cleans something.
    var notifyCleans = true

    func loadAppPrefs() async {
        guard let p = try? await PooCLI.json(AppPrefs.self, ["config", "show"]) else { return }
        let n = p.app?.notify_cleans ?? true
        if n != notifyCleans { notifyCleans = n }
        await AppPrefsSync.apply(p)
    }

    func setNotifyCleans(_ on: Bool) async {
        notifyCleans = on
        if let e = await writeConfig(["config", "set", "app.notify_cleans", on ? "true" : "false"]) {
            self.error = Self.saveFailure(e)
            await loadAppPrefs()
        }
    }

    // MARK: Full Disk Access

    var fullDiskAccess = Onboarding.hasFullDiskAccess

    /// Reads Full Disk Access again. When it just came on, folders that were hidden are
    /// readable: one full rescan counts them. Returns true then.
    @discardableResult
    func refreshAccess() -> Bool {
        let now = Onboarding.hasFullDiskAccess
        guard now != fullDiskAccess else { return false }
        fullDiskAccess = now
        guard now else { return false }
        Task { await scan(full: true) }
        return true
    }

    func loadBackupConfig() async {
        backupConfig = try? await PooCLI.json(BackupConfig.self, ["config", "get", "backup"])
    }

    func setBackup(_ key: String, _ value: String) async {
        if let e = await writeConfig(["config", "set", "backup.\(key)", value]) {
            self.error = Self.saveFailure(e)
        }
        if pendingWrites == 0 { await loadBackupConfig() }
    }

    func startGuard() {
        guard diskGuard == nil else { return }
        diskGuard = LowDiskGuard(store: self)
        diskGuard?.start()
        startLive()
    }

    // MARK: Ask your agent

    func loadLaunchers(force: Bool = false) async {
        guard force || launchers == nil else { return }
        launchers = try? await PooCLI.json(LauncherList.self, ["ask", "--list"])
    }

    /// Opens an agent with poo's brief about `target` (item id, project:<path>, bucket:<id>, overview).
    func ask(_ target: String, with launcher: String) async {
        do {
            _ = try await PooCLI.run(["ask", target, "--with", launcher])
        } catch let f as PooCLI.Failure where f.kind == "not_found" || f.kind == "usage" {
            // An older CLI that doesn't know this target: hand over a prompt built here.
            copy(localPrompt(target))
            let name = launchers?.launchers.first { $0.id == launcher }?.name ?? String(localized: "your agent")
            flash(String(localized: "Prompt copied. Paste it into \(name)."))
        } catch {
            self.error = error.localizedDescription
        }
    }

    func copyPrompt(_ target: String) async {
        let text = (try? await PooCLI.json(AgentPrompt.self, ["prompt", target]))?.prompt ?? localPrompt(target)
        copy(text)
        flash(String(localized: "Prompt copied. Paste it into your agent."))
    }

    private func copy(_ s: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(s, forType: .string)
    }

    /// A brief built from the cached report, for targets the CLI can't describe yet.
    func localPrompt(_ target: String) -> String {
        guard let r = report else { return "Help me review my disk use with poo (run `poo overview`)." }
        let outro = "\n\nUse `poo show <id>` for details and look at the folders yourself. Tell me what each one really is and what's safe to clean. Don't delete anything; I'll clean through Poo after reviewing."
        func line(_ i: Item) -> String {
            "- \(Fmt.bytes(i.total_bytes)) \(i.name) [\(i.tier.cliWord)] \(Fmt.tilde(i.path)): \(i.reasons.joined(separator: "; ")) (poo id \(i.id))"
        }
        if target.hasPrefix("items:") {
            let ids = Set(target.dropFirst(6).split(separator: ",").map(String.init))
            let items = r.items.filter { ids.contains($0.id) }.sorted { $0.total_bytes > $1.total_bytes }
            return "poo, my disk-space tool, found these \(items.count) items (\(Fmt.bytes(items.reduce(0) { $0 + $1.total_bytes }))). Help me review them.\n\n" + items.map(line).joined(separator: "\n") + outro
        }
        if target == "projects" {
            let ps = r.projects.sorted { $0.artifact_bytes > $1.artifact_bytes }.prefix(60)
            return "poo, my disk-space tool, found these projects with build output and caches. Help me decide which I still need.\n\n" + ps.map { p in
                "- \(Fmt.bytes(p.artifact_bytes)) \(p.name) (\(Fmt.tilde(p.path))) \(p.kind), \(p.status), last active \(Fmt.agoEnglish(p.last_activity.map { Date(timeIntervalSince1970: TimeInterval($0)) })), stacks: \(p.stacks.joined(separator: ", "))"
            }.joined(separator: "\n") + outro
        }
        if target == "worktrees" {
            let ws = r.projects.filter { $0.kind == "worktree" }.sorted { $0.artifact_bytes > $1.artifact_bytes }
            return "poo, my disk-space tool, found these git worktrees. I don't remember what all of them are. Check each one (branch, uncommitted work, whether it landed in main) and tell me which I can remove.\n\n" + ws.map { p in
                var flags: [String] = [p.branch ?? "detached"]
                if p.dirty == true { flags.append("uncommitted changes") }
                if p.merged == true { flags.append("merged") }
                if let a = p.agent { flags.append("made by \(a)") }
                return "- \(Fmt.bytes(p.artifact_bytes)) \(Fmt.tilde(p.path)) (\(flags.joined(separator: ", "))), repo \(p.repo.map(Fmt.tilde) ?? "?")"
            }.joined(separator: "\n") + outro
        }
        return "Help me review my disk use with poo. Run `poo overview` and `poo prompt \(target)` for details." + outro
    }

    func flash(_ message: String) {
        toast = message
        Task {
            try? await Task.sleep(for: .seconds(2.5))
            if toast == message { toast = nil }
        }
    }

    // MARK: Agent hooks

    func loadHooks() async {
        do {
            hooks = try await PooCLI.json(HookStatus.self, ["hooks", "status"])
            hooksAvailable = true
        } catch {
            hooks = nil
            hooksAvailable = false
        }
    }

    func setHook(_ id: String, installed: Bool) async {
        await configure(["hooks", installed ? "install" : "uninstall", id], failure: installed ? String(localized: "Couldn't install the hook") : String(localized: "Couldn't remove the hook"))
        await loadHooks()
    }

    func setHooksMode(_ value: String) async {
        await configure(["config", "set", "hooks.on_agent_done", value])
        await loadHooks()
    }

    /// Adds or replaces the low-disk guard schedule.
    func setGuard(below: String, target: String, enabled: Bool) async {
        if schedules.contains(where: { $0.id == "guard" }) {
            _ = try? await PooCLI.run(["schedule", "rm", "guard"])
        }
        await configure(["schedule", "add", "guard", "--preset", "guard", "--when-free-below", below, "--target-free", target])
        if !enabled { await configure(["schedule", "disable", "guard"]) }
        await loadSchedules()
    }

    // MARK: Configuration (all through the CLI so config.toml stays the source of truth)

    /// Runs a command that changes configuration, then reloads what Settings shows. `rescan`
    /// rescans once a burst of changes settles. `failure` starts the message if it fails.
    func configure(_ args: [String], rescan: Bool = false, failure: String = String(localized: "Couldn't save that setting")) async {
        if let e = await writeConfig(args) {
            self.error = "\(failure): \(e.localizedDescription)"
            return
        }
        if pendingWrites == 0 { await loadSettings() }
        if rescan { scheduleRescan() }
    }

    /// Changes rules (on or off, bucket, days), showing the change before the CLI has saved it.
    /// Rules decide what a scan finds, so one rescan follows once the clicks settle.
    func editRules(_ args: [String], where match: (CatalogRule) -> Bool, _ local: (inout CatalogRule) -> Void) async {
        if var c = catalog {
            for i in c.rules.indices where match(c.rules[i]) { local(&c.rules[i]) }
            catalog = c
        }
        if let e = await writeConfig(args) { self.error = Self.saveFailure(e) }
        if pendingWrites == 0, let c = try? await PooCLI.json(Catalog.self, ["catalog"]) { catalog = c }
        scheduleRescan()
    }

    func setPolicy(_ project: String, _ policy: String) async {
        await configure(["projects", "set", project, policy], rescan: true)
    }

    func loadSettings() async {
        catalog = try? await PooCLI.json(Catalog.self, ["catalog"])
        integrations = (try? await PooCLI.json(IntegrationStatus.self, ["integration", "status"]))?.targets ?? []
        roots = try? await PooCLI.json(RootsInfo.self, ["roots"])
        await loadSchedules()
    }

    /// `schedule ls` answered at least once (the list may well be empty).
    @ObservationIgnored private(set) var schedulesLoaded = false

    func loadSchedules() async {
        if let list = try? await PooCLI.json(ScheduleList.self, ["schedule", "ls"]) {
            if list.schedules != schedules { schedules = list.schedules }
            schedulesLoaded = true
        }
        if presets.isEmpty {
            presets = (try? await PooCLI.json(PresetList.self, ["schedule", "presets"]))?.presets ?? []
        }
    }

    /// Stacks and tools poo detected, for adapting what it shows.
    var detected: Set<String> { Set(report?.detected ?? []) }

    func reveal(_ item: Item) {
        guard !item.isVirtual else { return }
        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: item.path)])
    }
}
