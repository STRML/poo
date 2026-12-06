import AppKit
import ServiceManagement

/// Poo.app's preferences live in config.toml with everything else, so you, your agent
/// (`poo config set menubar.show false`) and the app all change the same file:
/// `menubar.show`, `[app]` and `[updates]`. UserDefaults only mirrors them, for `@AppStorage`
/// views and the first frame. Window state (selected tab, expanded rows) stays in UserDefaults.
@MainActor
enum AppPrefsSync {
    private static let migratedKey = "prefsMovedToConfig"

    /// Applies config.toml's values to the mirrors, Sparkle and the login item.
    static func apply(_ p: AppPrefs) {
        let d = UserDefaults.standard
        if let show = p.menubar?.show, d.object(forKey: "showInMenuBar") as? Bool != show {
            d.set(show, forKey: "showInMenuBar")
            let windowOpen = NSApp.windows.contains { $0.isVisible && $0.styleMask.contains(.titled) }
            AppDelegate.updateActivationPolicy(windowOpen: windowOpen)
        }
        if let v = p.app?.overview_items, d.string(forKey: "overviewItems") != v { d.set(v, forKey: "overviewItems") }
        if let v = p.app?.overview_area_style, d.string(forKey: "overviewAreaStyle") != v { d.set(v, forKey: "overviewAreaStyle") }
        if let u = p.updates { Updater.shared?.follow(check: u.check ?? true, auto: u.auto ?? true) }
        if let login = p.app?.open_at_login, Onboarding.isBundled, (SMAppService.mainApp.status == .enabled) != login {
            try? login ? SMAppService.mainApp.register() : SMAppService.mainApp.unregister()
        }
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
