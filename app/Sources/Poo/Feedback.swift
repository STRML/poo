import AppKit
import Foundation

/// Help › Report a Problem… shows diagnostics for review and copying into a GitHub issue.
enum ProblemReport {
    static let repo = "morajabi/poo"
    static let issueURL = URL(string: "https://github.com/\(repo)/issues/new")!

    @MainActor
    static func start() {
        Task {
            let doctor = (try? await PooCLI.run(["doctor", "--text"])).flatMap { String(data: $0, encoding: .utf8) } ?? "(poo doctor did not run)"
            present(body(doctor: doctor))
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
        alert.messageText = "Report a Problem"
        alert.informativeText = "Review and edit the report, then use Copy to save it to your clipboard. On GitHub, paste the text you want to share into a blank issue."
        let scroll = NSTextView.scrollableTextView()
        scroll.frame = NSRect(x: 0, y: 0, width: 520, height: 260)
        if let tv = scroll.documentView as? NSTextView {
            tv.string = body
            tv.font = .monospacedSystemFont(ofSize: 11, weight: .regular)
            tv.isRichText = false
            tv.textContainerInset = NSSize(width: 4, height: 6)
        }
        alert.accessoryView = scroll
        alert.addButton(withTitle: "Open GitHub Issue")
        alert.addButton(withTitle: "Copy")
        alert.addButton(withTitle: "Cancel")
        NSApp.activate()
        let response = alert.runModal()
        switch response {
        case .alertFirstButtonReturn:
            NSWorkspace.shared.open(issueURL)
        case .alertSecondButtonReturn:
            let text = (scroll.documentView as? NSTextView)?.string ?? body
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(text, forType: .string)
        default:
            break
        }
    }
}
