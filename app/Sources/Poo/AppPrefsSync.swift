import AppKit
import ServiceManagement

/// Poo.app's preferences live in config.toml with everything else, so you, your agent
/// (`poo config set menubar.show false`) and the app all change the same file:
/// `menubar.show`, `[app]` (text size included) and `[updates]`. UserDefaults only mirrors them, for `@AppStorage`
/// views and the first frame. Window state (selected tab, expanded rows) stays in UserDefaults.
@MainActor
enum AppPrefsSync {
    private static let migratedKey = "prefsMovedToConfig"

    /// Applies config.toml's values to the mirrors, Sparkle and the login item.
    static func apply(_ p: AppPrefs) async {
        let d = UserDefaults.standard
        if let show = p.menubar?.show, d.object(forKey: "showInMenuBar") as? Bool != show {
            d.set(show, forKey: "showInMenuBar")
            let windowOpen = NSApp.windows.contains { $0.isVisible && $0.styleMask.contains(.titled) }
            AppDelegate.updateActivationPolicy(windowOpen: windowOpen)
        }
        if let v = p.app?.overview_items, d.string(forKey: "overviewItems") != v { d.set(v, forKey: "overviewItems") }
        if let v = p.app?.overview_area_style, d.string(forKey: "overviewAreaStyle") != v { d.set(v, forKey: "overviewAreaStyle") }
        if let v = p.app?.text_size, d.string(forKey: TextSize.key) != v { d.set(v, forKey: TextSize.key) }
        if let u = p.updates { Updater.shared?.follow(check: u.check ?? true, auto: u.auto ?? true) }
        await LoginItem.sync(config: p.app?.open_at_login)
    }

    /// Writes one key from a click in the app. Errors show nowhere: the next config load
    /// puts the control back to what the file says.
    static func write(_ key: String, _ value: String) {
        Task { _ = try? await PooCLI.run(["config", "set", key, value]) }
    }

    static func write(_ key: String, _ on: Bool) { write(key, on ? "true" : "false") }

    /// Once per Mac: preferences this app kept in UserDefaults move into config.toml. Only
    /// values that differ from the defaults are written.
    static func migrate() async {
        let d = UserDefaults.standard
        guard !d.bool(forKey: migratedKey) else { return }
        var sets: [(String, String)] = []
        if d.object(forKey: "showInMenuBar") != nil, !d.bool(forKey: "showInMenuBar") { sets.append(("menubar.show", "false")) }
        if let v = d.string(forKey: "overviewItems"), v != "all" { sets.append(("app.overview_items", "not_in_use")) }
        if let v = d.string(forKey: "overviewAreaStyle"), ["ranked", "classic"].contains(v) { sets.append(("app.overview_area_style", v)) }
        if let u = Updater.shared, u.enabled {
            if !u.automaticallyChecks { sets.append(("updates.check", "false")) }
            if !u.automaticallyDownloads { sets.append(("updates.auto", "false")) }
        }
        for (k, v) in sets {
            // An older CLI without these keys: try again after it updates.
            guard (try? await PooCLI.run(["config", "set", k, v])) != nil else { return }
        }
        d.set(true, forKey: migratedKey)
    }
}

/// Open at login. macOS has the last word: System Settings › General › Login Items can turn
/// Poo off without Poo knowing, and Poo never turns itself back on behind that.
/// `app.open_at_login` in config.toml follows what macOS has; a change made to the file
/// (an agent, `poo config`, an editor) is applied once.
@MainActor
enum LoginItem {
    enum State: Equatable {
        case on, off, needsApproval, unavailable
        /// Registered, even if macOS still waits for approval.
        var isOn: Bool { self == .on || self == .needsApproval }
    }

    static var state: State {
        guard Onboarding.isBundled else { return .unavailable }
        switch SMAppService.mainApp.status {
        case .enabled: return .on
        case .requiresApproval: return .needsApproval
        default: return .off
        }
    }

    static let approvalHint = String(localized: "Allow Poo in System Settings › General › Login Items.")

    static func openSettings() { SMAppService.openSystemSettingsLoginItems() }

    /// What config.toml held when Poo and macOS last agreed.
    private static let syncedKey = "openAtLoginSynced"

    /// Turns it on or off, then writes `app.open_at_login` as macOS has it. Returns what went wrong.
    static func set(_ on: Bool) async -> String? {
        guard Onboarding.isBundled else { return String(localized: "Available when Poo runs from Applications.") }
        var failure: String?
        do {
            if on { try SMAppService.mainApp.register() } else { try await SMAppService.mainApp.unregister() }
        } catch {
            // Registering can throw while macOS waits for approval; the state says which.
            if !(on && state == .needsApproval) { failure = error.localizedDescription }
        }
        let now = state.isOn
        _ = try? await PooCLI.run(["config", "set", "app.open_at_login", now ? "true" : "false"])
        UserDefaults.standard.set(now, forKey: syncedKey)
        return failure
    }

    /// Lines up config.toml's `app.open_at_login` with macOS.
    static func sync(config want: Bool?) async {
        guard Onboarding.isBundled, let want else { return }
        let d = UserDefaults.standard
        let actual = state.isOn
        if want == actual {
            d.set(actual, forKey: syncedKey)
            return
        }
        if let last = d.object(forKey: syncedKey) as? Bool, last != want {
            // The file changed since Poo last matched it: someone asked for this.
            _ = await set(want)
        } else {
            // macOS changed (System Settings), or Poo can't tell: the file follows macOS.
            _ = try? await PooCLI.run(["config", "set", "app.open_at_login", actual ? "true" : "false"])
            d.set(actual, forKey: syncedKey)
        }
    }
}

/// Quits and opens Poo again, for permissions macOS applies only to a fresh process.
@MainActor
enum AppRelaunch {
    static func now() {
        let path = Bundle.main.bundlePath
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/sh")
        p.arguments = ["-c", "sleep 1; open \"\(path)\""]
        try? p.run()
        NSApp.terminate(nil)
    }

}
