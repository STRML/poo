import SwiftUI

/// The app's text size (Settings › General, View › Make Text Bigger). SwiftUI on macOS does
/// not scale text styles with Dynamic Type, so views set fonts with `.textStyle(.caption)`
/// instead of `.font(.caption)`, and widths that hold text with `.scaledFrame(width:)`.
/// At the default size both are exactly the system fonts and widths.
/// Stored as `app.text_size` in config.toml; UserDefaults mirrors it for the first frame.
enum TextSize: String, CaseIterable, Identifiable {
    case standard = "default", large, larger, largest

    static let key = "textSize"

    var id: String { rawValue }

    var title: String {
        switch self {
        case .standard: String(localized: "Default")
        case .large: String(localized: "Large")
        case .larger: String(localized: "Larger")
        case .largest: String(localized: "Largest")
        }
    }

    var scale: CGFloat {
        switch self {
        case .standard: 1
        case .large: 1.15
        case .larger: 1.3
        case .largest: 1.5
        }
    }

    static var current: TextSize { TextSize(rawValue: UserDefaults.standard.string(forKey: key) ?? "") ?? .standard }

    /// The next size up (1) or down (-1), nil at either end.
    func step(_ by: Int) -> TextSize? {
        let all = Self.allCases
        guard let i = all.firstIndex(of: self), all.indices.contains(i + by) else { return nil }
        return all[i + by]
    }

    /// Shows the new size at once and saves it to config.toml.
    @MainActor static func set(_ s: TextSize) {
        UserDefaults.standard.set(s.rawValue, forKey: key)
        AppPrefsSync.write("app.text_size", s.rawValue)
    }
}

private struct TextScaleKey: EnvironmentKey {
    static let defaultValue: CGFloat = 1
}

extension EnvironmentValues {
    var textScale: CGFloat {
        get { self[TextScaleKey.self] }
        set { self[TextScaleKey.self] = newValue }
    }
}

extension Font.TextStyle {
    /// macOS point sizes (NSFont.preferredFont(forTextStyle:)).
    var points: CGFloat {
        switch self {
        case .largeTitle: 26
        case .title: 22
        case .title2: 17
        case .title3: 15
        case .headline, .body: 13
        case .callout: 12
        case .subheadline: 11
        case .footnote, .caption, .caption2: 10
        @unknown default: 13
        }
    }

    var system: Font {
        switch self {
        case .largeTitle: .largeTitle
        case .title: .title
        case .title2: .title2
        case .title3: .title3
        case .headline: .headline
        case .subheadline: .subheadline
        case .body: .body
        case .callout: .callout
        case .footnote: .footnote
        case .caption: .caption
        case .caption2: .caption2
        @unknown default: .body
        }
    }
}

extension Font {
    /// A text style at the app's text size: the system style itself at the default size.
    static func scaled(_ style: Font.TextStyle, _ scale: CGFloat, weight: Font.Weight? = nil, design: Font.Design? = nil) -> Font {
        if scale == 1 {
            var f = style.system
            if let weight { f = f.weight(weight) }
            if design == .monospaced { f = f.monospaced() }
            return f
        }
        let w = weight ?? (style == .headline ? .bold : .regular)
        return .system(size: (style.points * scale).rounded(), weight: w, design: design ?? .default)
    }
}

private struct ScaledTextStyle: ViewModifier {
    @Environment(\.textScale) private var scale
    let style: Font.TextStyle
    let weight: Font.Weight?
    let design: Font.Design?

    func body(content: Content) -> some View {
        content.font(.scaled(style, scale, weight: weight, design: design))
    }
}

private struct ScaledFrame: ViewModifier {
    @Environment(\.textScale) private var scale
    let width: CGFloat?
    let minWidth: CGFloat?
    let idealWidth: CGFloat?
    let maxWidth: CGFloat?
    let height: CGFloat?
    let alignment: Alignment

    func body(content: Content) -> some View {
        if minWidth != nil || idealWidth != nil || maxWidth != nil {
            content.frame(minWidth: minWidth.map { $0 * scale }, idealWidth: idealWidth.map { $0 * scale },
                          maxWidth: maxWidth.map { $0 == .infinity ? $0 : $0 * scale }, alignment: alignment)
        } else {
            content.frame(width: width.map { $0 * scale }, height: height.map { $0 * scale }, alignment: alignment)
        }
    }
}

/// Sets the text size for a window's views: the scale, a body font that follows it, and
/// larger controls at the two biggest sizes.
/// Small controls (row buttons, chips) turn regular from the Large size up, so their
/// labels grow with the text around them.
private struct ScaledControlSize: ViewModifier {
    @Environment(\.textScale) private var scale
    let size: ControlSize

    func body(content: Content) -> some View {
        content.controlSize(scale > 1 && (size == .small || size == .mini) ? .regular : size)
    }
}

private struct TextScaleRoot: ViewModifier {
    @AppStorage(TextSize.key) private var stored = TextSize.standard.rawValue

    func body(content: Content) -> some View {
        let scale = (TextSize(rawValue: stored) ?? .standard).scale
        content
            .environment(\.textScale, scale)
            .font(scale == 1 ? nil : .scaled(.body, scale))
            .controlSize(scale >= 1.3 ? .large : .regular)
    }
}

extension View {
    /// `.font(.caption)` that follows the app's text size.
    func textStyle(_ style: Font.TextStyle, weight: Font.Weight? = nil, design: Font.Design? = nil) -> some View {
        modifier(ScaledTextStyle(style: style, weight: weight, design: design))
    }

    /// A fixed width (or height) that grows with the app's text size, for columns and
    /// panels that hold text.
    func scaledFrame(width: CGFloat? = nil, height: CGFloat? = nil, alignment: Alignment = .center) -> some View {
        modifier(ScaledFrame(width: width, minWidth: nil, idealWidth: nil, maxWidth: nil, height: height, alignment: alignment))
    }

    func scaledFrame(minWidth: CGFloat? = nil, idealWidth: CGFloat? = nil, maxWidth: CGFloat? = nil, alignment: Alignment = .center) -> some View {
        modifier(ScaledFrame(width: nil, minWidth: minWidth, idealWidth: idealWidth, maxWidth: maxWidth, height: nil, alignment: alignment))
    }

    func scaledControlSize(_ size: ControlSize) -> some View { modifier(ScaledControlSize(size: size)) }

    /// Applies the app's text size to a window's content.
    func appTextSize() -> some View { modifier(TextScaleRoot()) }
}
