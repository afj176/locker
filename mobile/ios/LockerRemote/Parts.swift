import SwiftUI
import UIKit

/// Pip has the floor: empty, waiting and failed states.
struct Stage<More: View>: View {
    let pose: String
    let title: String
    var text: String?
    /// Screens with a form keep Pip small so the fields stay above the keyboard.
    var small = false
    @ViewBuilder var more: () -> More

    var body: some View {
        let ring: CGFloat = small ? 132 : 216
        VStack(spacing: 10) {
            ZStack {
                Circle().fill(Paint.mint.opacity(0.14)).frame(width: ring, height: ring)
                Circle().fill(Paint.mint.opacity(0.32)).frame(width: ring * 0.68, height: ring * 0.68)
                Image(pose).resizable().scaledToFit().frame(width: ring * 0.82, height: ring * 0.82)
                    .accessibilityHidden(true)
            }
            Text(title).font(Face.round(24)).foregroundStyle(Paint.ink).multilineTextAlignment(.center)
                .padding(.top, 4).accessibilityAddTraits(.isHeader)
            if let text {
                Text(text).font(Face.body()).foregroundStyle(Paint.soft).multilineTextAlignment(.center)
            }
            more()
        }
        .frame(maxWidth: .infinity)
        .padding(.horizontal, 6)
        .padding(.vertical, small ? 4 : 18)
    }
}

extension Stage where More == EmptyView {
    init(pose: String, title: String, text: String? = nil) {
        self.init(pose: pose, title: title, text: text, more: { EmptyView() })
    }
}

/// The wide rounded buttons: `go` for the main step, `quiet` beside it,
/// `risk` and `plain` for something destructive, `armed` once it is primed.
struct Pill: ButtonStyle {
    enum Kind { case go, quiet, risk, plain, armed }
    var kind = Kind.go

    func makeBody(configuration: Configuration) -> some View {
        Look(kind: kind, pressed: configuration.isPressed, label: configuration.label)
    }

    /// A view of its own, so it can ask whether the button is enabled.
    private struct Look: View {
        let kind: Kind
        let pressed: Bool
        let label: ButtonStyleConfiguration.Label
        @Environment(\.isEnabled) var enabled

        var colors: (back: Color, front: Color) {
            switch kind {
            case .go: return (Paint.ink, Paint.ivory)
            case .quiet: return (Paint.panel, Paint.ink)
            case .risk: return (Paint.dangerSoft, Paint.danger)
            case .plain: return (.clear, Paint.danger)
            case .armed: return (Paint.danger, .white)
            }
        }

        var body: some View {
            label
                .font(Face.body(17, bold: true))
                .foregroundStyle(colors.front)
                .multilineTextAlignment(.center)
                .frame(maxWidth: .infinity, minHeight: 54)
                .padding(.horizontal, 22)
                .background(colors.back, in: Capsule())
                .opacity(enabled ? (pressed ? 0.8 : 1) : 0.5)
        }
    }
}

/// Destructive actions take two taps: the first one arms the button for a moment.
struct Armed: View {
    let label: String
    let confirm: String
    var kind = Pill.Kind.quiet
    let action: () -> Void
    @State private var armed = false

    init(label: String, confirm: String, kind: Pill.Kind = .quiet, action: @escaping () -> Void) {
        self.label = label
        self.confirm = confirm
        self.kind = kind
        self.action = action
    }

    var body: some View {
        Button(armed ? confirm : label) {
            if armed {
                armed = false
                action()
            } else {
                armed = true
            }
        }
        .buttonStyle(Pill(kind: armed ? .armed : kind))
        .task(id: armed) {
            guard armed else { return }
            try? await Task.sleep(nanoseconds: 3_200_000_000)
            if !Task.isCancelled { armed = false }
        }
    }
}

/// A value to read back or copy exactly: fingerprints, keys, commands.
struct Print: View {
    let label: String
    let value: String

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label.uppercased()).font(Face.mono(11)).foregroundStyle(Color(hex: 0x8FC9B6))
            Text(value).font(Face.mono(14)).foregroundStyle(Paint.onInk).textSelection(.enabled)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 16)
        .padding(.vertical, 14)
        .background(Paint.ink, in: RoundedRectangle(cornerRadius: 16))
    }
}

struct Warn: View {
    let text: String

    var body: some View {
        Text(text).font(Face.body(15)).foregroundStyle(Color(hex: 0x4A3400))
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 16)
            .padding(.vertical, 12)
            .background(Paint.warn, in: RoundedRectangle(cornerRadius: 16))
            .overlay(RoundedRectangle(cornerRadius: 16).stroke(Paint.amber, lineWidth: 1.5))
    }
}

/// Marks the sample machine the app carries, wherever it is named.
/// Only automation taking pictures in the simulator can leave it out: see `Automation`.
struct DemoTag: View {
    var body: some View {
        if Automation.labelled {
            Text("DEMO").font(Face.body(11, bold: true)).kerning(1.1).foregroundStyle(Paint.ink).lineLimit(1)
                .padding(.horizontal, 8)
                .padding(.vertical, 2)
                .background(Paint.mint, in: RoundedRectangle(cornerRadius: 8))
        }
    }
}

/// Says that what is shown is sample data. Every screen of the demo machine carries one.
struct DemoNote: View {
    let text: String

    var body: some View {
        if Automation.labelled {
            HStack(spacing: 10) {
                DemoTag()
                Text(text).font(Face.body(14)).foregroundStyle(Paint.ink)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
            .background(Paint.mint.opacity(0.22), in: RoundedRectangle(cornerRadius: 16))
            .overlay(RoundedRectangle(cornerRadius: 16).stroke(Paint.mint, lineWidth: 1.5))
        }
    }
}

extension View {
    /// Keeps a note above a screen of the demo machine, however far the screen scrolls.
    /// Pass nil on any other machine's screen.
    func demo(_ note: String?) -> some View {
        VStack(spacing: 0) {
            if let note, Automation.labelled {
                DemoNote(text: note)
                    .padding(.horizontal, 20)
                    .padding(.top, 8)
                    .padding(.bottom, 6)
            }
            self
        }
    }
}

struct Field: View {
    let label: String
    @Binding var text: String
    var placeholder = ""
    var keyboard = UIKeyboardType.asciiCapable
    var secret = false
    var sentence = false
    var submit = SubmitLabel.next
    var limit = 253

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(label).font(Face.body(15, bold: true)).foregroundStyle(Paint.ink)
            Group {
                if secret {
                    SecureField(placeholder, text: $text).textContentType(.password)
                } else {
                    TextField(placeholder, text: $text)
                }
            }
            .font(Face.body())
            .foregroundStyle(Paint.text)
            .keyboardType(keyboard)
            .textInputAutocapitalization(sentence ? .sentences : .never)
            .autocorrectionDisabled()
            .submitLabel(submit)
            .padding(.horizontal, 16)
            .frame(minHeight: 54)
            .background(Paint.card, in: RoundedRectangle(cornerRadius: 16))
            .overlay(RoundedRectangle(cornerRadius: 16).stroke(Paint.rule, lineWidth: 1.5))
            .onChange(of: text) { value in
                if value.count > limit { text = String(value.prefix(limit)) }
            }
        }
    }
}

func readable(_ bytes: UInt64?) -> String {
    guard let bytes else { return "–" }
    let value = Double(bytes)
    switch bytes {
    case ..<1_048_576: return "\(Int(value / 1024)) KB"
    case ..<10_485_760: return String(format: "%.1f MB", value / 1_048_576)
    case ..<1_073_741_824: return "\(Int(value / 1_048_576)) MB"
    default: return String(format: "%.1f GB", value / 1_073_741_824)
    }
}
