import AppKit
import Foundation
import Observation

/// Help › Report a Problem…: what's useful to debug (versions, `poo doctor`), home paths
/// shortened to ~, shown for review and editing. Poo copies the edited text and opens a
/// blank GitHub issue; nothing leaves the Mac until the person pastes and submits it.
enum ProblemReport {
    static let repo = "morajabi/poo"
    /// No prefilled body: text in the query reaches GitHub as soon as the page loads.
    static let issueURL = URL(string: "https://github.com/\(repo)/issues/new")!

    /// One report at a time: the menu items wait while `poo doctor` runs and the dialog is up.
    @MainActor @Observable
    final class State {
        var open = false
    }

    @MainActor static let state = State()

    @MainActor
    static func start() {
        guard !state.open else { return }
        state.open = true
        Task {
            let doctor = (try? await PooCLI.run(["doctor", "--text"], json: false)).flatMap { String(data: $0, encoding: .utf8) } ?? "(poo doctor did not run)"
            present(body(doctor: doctor))
            state.open = false
        }
    }

    static func body(doctor: String) -> String {
        let info = Bundle.main.infoDictionary ?? [:]
        let app = (info["CFBundleShortVersionString"] as? String) ?? "dev"
        let os = ProcessInfo.processInfo.operatingSystemVersionString
        var arch = "x86_64"
        #if arch(arm64)
        arch = "arm64"
        #endif
        let text = """
        ### What happened

        <!-- What did you do, what did you expect, what happened instead? Screenshots help. -->


        ### Environment

        - Poo \(app), macOS \(os), \(arch)

        <details><summary>poo doctor</summary>

        ```
        \(doctor.trimmingCharacters(in: .whitespacesAndNewlines))
        ```

        </details>
        """
        return scrub(text)
    }

    /// Home folder → ~, and the account name wherever else it appears.
    static func scrub(_ s: String) -> String {
        var out = s.replacingOccurrences(of: NSHomeDirectory(), with: "~")
        // Whole words only, so a short account name never eats parts of other words.
        let user = NSUserName()
        if user.count >= 3, let re = try? NSRegularExpression(pattern: "\\b\(NSRegularExpression.escapedPattern(for: user))\\b") {
            out = re.stringByReplacingMatches(in: out, range: NSRange(out.startIndex..., in: out), withTemplate: "<user>")
        }
        return out
    }

    @MainActor
    private static func present(_ body: String) {
        let alert = NSAlert()
        alert.messageText = String(localized: "Report a Problem")
        alert.informativeText = String(localized: "Edit anything you'd rather not share. Poo copies the text and opens a blank issue on GitHub: paste it there. Nothing is sent until you submit it.")
        let scroll = NSTextView.scrollableTextView()
        scroll.frame = NSRect(x: 0, y: 0, width: 520, height: 260)
        if let tv = scroll.documentView as? NSTextView {
            tv.string = body
            tv.font = .monospacedSystemFont(ofSize: 11, weight: .regular)
            tv.isRichText = false
            tv.textContainerInset = NSSize(width: 4, height: 6)
        }
        alert.accessoryView = scroll
        alert.addButton(withTitle: String(localized: "Copy and Open GitHub"))
        alert.addButton(withTitle: String(localized: "Copy"))
        alert.addButton(withTitle: String(localized: "Cancel"))
        NSApp.activate()
        let response = alert.runModal()
        let text = (scroll.documentView as? NSTextView)?.string ?? body
        switch response {
        case .alertFirstButtonReturn, .alertSecondButtonReturn:
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(text, forType: .string)
            if response == .alertFirstButtonReturn { NSWorkspace.shared.open(issueURL) }
        default:
            break
        }
    }
}
