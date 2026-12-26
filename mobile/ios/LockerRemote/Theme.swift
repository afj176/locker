import CoreText
import SwiftUI
import UIKit

extension Color {
    init(hex: UInt32, opacity: Double = 1) {
        self.init(
            .sRGB, red: Double((hex >> 16) & 0xFF) / 255, green: Double((hex >> 8) & 0xFF) / 255,
            blue: Double(hex & 0xFF) / 255, opacity: opacity)
    }
}

/// The same paper, ink and type as Locker Desktop.
enum Paint {
    static let ink = Color(hex: 0x082D39)
    static let text = Color(hex: 0x111F2A)
    static let soft = Color(hex: 0x4D6068)
    static let dot = Color(hex: 0x13851D)
    static let mint = Color(hex: 0x62E4B2)
    static let amber = Color(hex: 0xFFBE44)
    static let rule = Color(hex: 0xCFE0D8)
    static let paper = Color(hex: 0xFCF9F5)
    static let panel = Color(hex: 0xEEF7EC)
    static let card = Color(hex: 0xFFFEFA)
    static let ivory = Color(hex: 0xFFFEF5)
    static let danger = Color(hex: 0xA3341F)
    static let dangerSoft = Color(hex: 0xFBEEE8)
    static let warn = Color(hex: 0xFFF3D6)
    static let onInk = Color(hex: 0xD9FFF0)
}

/// The three brand typefaces. Each file is one variable font, so a cut is the
/// family plus a point on its weight axis. Sizes follow Dynamic Type.
enum Face {
    private static let weightAxis = 0x7767_6874  // 'wght'

    private static func cut(_ family: String, _ weight: CGFloat, _ size: CGFloat, _ style: UIFont.TextStyle) -> Font {
        let descriptor = UIFontDescriptor(fontAttributes: [
            .family: family,
            UIFontDescriptor.AttributeName(rawValue: kCTFontVariationAttribute as String): [weightAxis: weight],
        ])
        let plain = UIFont(descriptor: descriptor, size: size)
        #if DEBUG
        // A family iOS cannot find is replaced by the system font without a word.
        if plain.familyName != family { print("Locker Remote: no font named \(family), using \(plain.familyName)") }
        #endif
        let font = UIFontMetrics(forTextStyle: style).scaledFont(for: plain)
        return Font(font as CTFont)
    }

    static func body(_ size: CGFloat = 17, bold: Bool = false) -> Font {
        cut("DM Sans 9pt", bold ? 700 : 500, size, .body)
    }
    static func round(_ size: CGFloat = 22) -> Font { cut("Fredoka Light", 700, size, .title2) }
    static func mono(_ size: CGFloat = 13) -> Font { cut("JetBrains Mono", 500, size, .footnote) }
}
