import SwiftUI
import UIKit

/// The website's colours (web/src/styles.css, dark `:root` and light `[data-theme='light']`), so the app looks like
/// AgentHub on every platform rather than like a default iOS app.
enum Palette {
    static let background = dynamic(light: 0xf6f7fb, dark: 0x0b0c10)
    static let panel = dynamic(light: 0xffffff, dark: 0x14161d)
    static let panelRaised = dynamic(light: 0xeef0f5, dark: 0x1f232d)
    static let border = dynamic(light: 0xe3e6ee, dark: 0x252933)
    static let text = dynamic(light: 0x171923, dark: 0xe9eaf0)
    static let muted = dynamic(light: 0x6f7687, dark: 0x7d8394)
    static let accent = dynamic(light: 0x6552f5, dark: 0x8b7bff)
    static let accentSoft = UIColor { traits in
        traits.userInterfaceStyle == .dark
            ? UIColor(rgb: 0x8b7bff).withAlphaComponent(0.18) : UIColor(rgb: 0x6552f5).withAlphaComponent(0.10)
    }

    private static func dynamic(light: UInt32, dark: UInt32) -> UIColor {
        UIColor { $0.userInterfaceStyle == .dark ? UIColor(rgb: dark) : UIColor(rgb: light) }
    }
}

extension UIColor {
    convenience init(rgb: UInt32) {
        self.init(red: CGFloat((rgb >> 16) & 0xff) / 255, green: CGFloat((rgb >> 8) & 0xff) / 255,
                  blue: CGFloat(rgb & 0xff) / 255, alpha: 1)
    }
}

extension View {
    /// Lists and forms on the website's page colour, with rows on its panel colour.
    // The background also fills the keyboard's area: a list shrinks above the keyboard, and the window's white showed below it.
    func hubListStyle() -> some View {
        scrollContentBackground(.hidden).hubPageBackground()
    }

    func hubPageBackground() -> some View {
        background { Color.hubBackground.ignoresSafeArea() }
    }
}

extension ShapeStyle where Self == Color {
    static var hubBackground: Color { Color(Palette.background) }
    static var hubPanel: Color { Color(Palette.panel) }
    static var hubPanelRaised: Color { Color(Palette.panelRaised) }
    static var hubAccentSoft: Color { Color(Palette.accentSoft) }
}
