import AppKit

/// About Poo: the standard panel with the version, what Poo is, and where it lives.
enum AboutPanel {
    static let site = URL(string: "https://poo.morajabi.com")!
    static let github = URL(string: "https://github.com/\(ProblemReport.repo)")!

    static var version: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "dev"
    }

    @MainActor
    static func show() {
        let center = NSMutableParagraphStyle()
        center.alignment = .center
        let small = NSFont.systemFont(ofSize: NSFont.smallSystemFontSize)
        let credits = NSMutableAttributedString(
            string: String(localized: "Frees disk space on developer Macs, safely.") + "\n",
            attributes: [.font: small, .foregroundColor: NSColor.secondaryLabelColor, .paragraphStyle: center]
        )
        for (i, (title, url)) in [("poo.morajabi.com", site), ("GitHub", github)].enumerated() {
            if i > 0 {
                credits.append(NSAttributedString(string: "  ·  ", attributes: [.font: small, .foregroundColor: NSColor.tertiaryLabelColor, .paragraphStyle: center]))
            }
            credits.append(NSAttributedString(string: title, attributes: [.font: small, .link: url, .paragraphStyle: center]))
        }
        NSApp.activate(ignoringOtherApps: true)
        NSApp.orderFrontStandardAboutPanel(options: [
            .applicationVersion: String(localized: "Version \(version)"),
            // The build number is the same as the version: don't show it twice.
            .version: "",
            .credits: credits,
        ])
    }
}
