import SwiftUI
import UIKit

@main
struct LockerRemoteApp: App {
    @StateObject private var model = RemoteModel()

    var body: some Scene {
        WindowGroup {
            Root().environmentObject(model).preferredColorScheme(.light).tint(Paint.ink)
        }
    }
}

/// "phone" on an iPhone, "iPad" on an iPad.
let thisDevice = UIDevice.current.userInterfaceIdiom == .pad ? "iPad" : "phone"

extension Service: Identifiable {
    public var id: String { "\(project)/\(name)" }
}

extension View {
    /// Paper background and the brand title in the navigation bar.
    func page(_ title: String, logo: Bool = false) -> some View {
        background { Paint.paper.ignoresSafeArea() }
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbarBackground(Paint.paper, for: .navigationBar)
            .toolbar {
                ToolbarItem(placement: .principal) {
                    HStack(spacing: 10) {
                        if logo { Image("peek").resizable().frame(width: 30, height: 30).accessibilityHidden(true) }
                        Text(title).font(Face.round(20)).foregroundStyle(Paint.ink).lineLimit(1)
                    }
                }
            }
    }
}

struct Root: View {
    @EnvironmentObject private var model: RemoteModel

    var body: some View {
        NavigationStack(path: $model.path) {
            Home()
                .navigationDestination(for: Route.self) { route in
                    switch route {
                    case .add: Add()
                    case let .verify(draft, seen): Verify(draft: draft, seen: seen)
                    case let .machine(index): MachineScreen(index: index)
                    case let .logs(index, service): Logs(index: index, service: service)
                    }
                }
        }
        .overlay(alignment: .bottom) {
            if let notice = model.notice {
                Text(notice).font(Face.body()).foregroundStyle(Paint.ivory).multilineTextAlignment(.center)
                    .frame(maxWidth: .infinity)
                    .padding(.horizontal, 22)
                    .padding(.vertical, 14)
                    .background(Paint.ink, in: RoundedRectangle(cornerRadius: 26))
                    .shadow(color: .black.opacity(0.18), radius: 8, y: 3)
                    .padding(.horizontal, 20)
                    .padding(.bottom, 12)
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }
        }
        .animation(.easeOut(duration: 0.2), value: model.notice)
    }
}

@MainActor private func copyKey(_ device: Device, _ model: RemoteModel) {
    UIPasteboard.general.string = device.key
    model.tell("Key copied")
}

struct Home: View {
    @EnvironmentObject private var model: RemoteModel
    @State private var showKey = false

    var body: some View {
        let machines = model.listing?.machines ?? []
        ScrollView {
            VStack(spacing: 12) {
                if machines.isEmpty {
                    Stage(
                        pose: "pip-plug-in", title: "No machines yet",
                        text: "Add a Linux machine that runs Locker to watch and control its services from here."
                    )
                    .padding(.top, 56)
                } else {
                    ForEach(Array(machines.enumerated()), id: \.offset) { index, machine in
                        NavigationLink(value: Route.machine(index)) { MachineCard(machine: machine) }.buttonStyle(.plain)
                    }
                    HStack(spacing: 14) {
                        Image("pip-stargazing").resizable().scaledToFit().frame(width: 72, height: 72).accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Clusters are next").font(Face.body(15, bold: true)).foregroundStyle(Paint.ink)
                            Text("Native clusters stay in Locker Desktop for now.").font(Face.body(14)).foregroundStyle(Paint.soft)
                        }
                        Spacer(minLength: 0)
                    }
                    .padding(14)
                    .background(Paint.panel, in: RoundedRectangle(cornerRadius: 20))
                    .padding(.top, 14)
                }
            }
            .padding(.horizontal, 20)
            .padding(.top, 8)
            .padding(.bottom, 24)
        }
        .safeAreaInset(edge: .bottom) {
            Button { model.startAdding() } label: { Label("Add a machine", systemImage: "plus") }
                .buttonStyle(Pill())
                .shadow(color: .black.opacity(0.18), radius: 8, y: 3)
                .padding(.horizontal, 20)
                .padding(.bottom, 12)
        }
        .page("Locker Remote", logo: true)
        .toolbar {
            ToolbarItem(placement: .navigationBarTrailing) {
                Button { showKey = true } label: { Image(systemName: "key") }.accessibilityLabel("This \(thisDevice)’s key")
            }
        }
        .sheet(isPresented: $showKey) {
            if let device = model.listing?.device {
                DeviceSheet(device: device).environmentObject(model).presentationDetents([.medium, .large])
            }
        }
    }
}

private struct MachineCard: View {
    let machine: Machine

    var body: some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 8) {
                    Text(machine.name).font(Face.round(19)).foregroundStyle(Paint.ink).lineLimit(1)
                    if machine.demo { DemoTag() }
                }
                Text("\(machine.user)@\(machine.address)\(machine.port == 22 ? "" : ":\(machine.port)")")
                    .font(Face.mono()).foregroundStyle(Paint.soft).lineLimit(1)
            }
            Spacer(minLength: 8)
            Image(systemName: "chevron.right").font(.body.weight(.semibold)).foregroundStyle(Paint.soft)
        }
        .padding(.leading, 18)
        .padding(.trailing, 14)
        .padding(.vertical, 16)
        .background(Paint.card, in: RoundedRectangle(cornerRadius: 20))
        .overlay(RoundedRectangle(cornerRadius: 20).stroke(Paint.rule, lineWidth: 1.5))
        .contentShape(RoundedRectangle(cornerRadius: 20))
    }
}

private struct DeviceSheet: View {
    let device: Device
    @EnvironmentObject private var model: RemoteModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                Text("This \(thisDevice)’s key").font(Face.round()).foregroundStyle(Paint.ink)
                Text("Machines trust this \(thisDevice) by this key. It was made on this device, and its private half never leaves it.")
                    .font(Face.body()).foregroundStyle(Paint.soft)
                Print(label: "Public key", value: device.key)
                Text(device.fingerprint).font(Face.mono()).foregroundStyle(Paint.soft)
                // The "Key copied" notice is drawn under a sheet, so close this one first.
                Button { copyKey(device, model); dismiss() } label: { Label("Copy key", systemImage: "doc.on.doc") }
                    .buttonStyle(Pill())
            }
            .padding(20)
            .padding(.top, 8)
        }
        .background { Paint.paper.ignoresSafeArea() }
    }
}

struct Add: View {
    @EnvironmentObject private var model: RemoteModel

    private var ready: Bool {
        let blank = { (text: String) in text.trimmingCharacters(in: .whitespaces).isEmpty }
        return !model.working && !blank(model.draft.name) && !blank(model.draft.address) && !blank(model.draft.user)
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                Text("Use the address and account you sign in to with SSH. The machine needs Locker installed for that account.")
                    .font(Face.body()).foregroundStyle(Paint.soft)
                Field(label: "Name", text: $model.draft.name, placeholder: "Build box", keyboard: .default, sentence: true, limit: 40)
                HStack(alignment: .top, spacing: 12) {
                    Field(label: "Address", text: $model.draft.address, placeholder: "192.168.1.20", keyboard: .URL)
                    Field(label: "Port", text: $model.draft.port, keyboard: .numberPad, limit: 5).frame(width: 104)
                }
                Field(label: "Account", text: $model.draft.user, placeholder: "deploy", submit: .go, limit: 32)
                    .onSubmit { if ready { model.probe() } }
                if let error = model.formError { Warn(text: error) }
                Button(model.working ? "Asking for its key…" : "Check this machine") { model.probe() }
                    .buttonStyle(Pill())
                    .disabled(!ready)
                VStack(spacing: 8) {
                    Text("No machine yet?").font(Face.body(15, bold: true)).foregroundStyle(Paint.ink)
                    Button("Try the demo") { model.tryDemo() }.buttonStyle(Pill(kind: .quiet)).disabled(model.working)
                    Text("A sample machine built into the app. It connects to nothing.")
                        .font(Face.body(14)).foregroundStyle(Paint.soft).multilineTextAlignment(.center)
                }
                .frame(maxWidth: .infinity)
                .padding(.top, 14)
            }
            .padding(.horizontal, 20)
            .padding(.top, 8)
            .padding(.bottom, 24)
        }
        .scrollDismissesKeyboard(.interactively)
        .page("Add a machine")
    }
}

struct Verify: View {
    let draft: Draft
    let seen: HostKey
    @EnvironmentObject private var model: RemoteModel

    var body: some View {
        ScrollView {
            Stage(
                pose: "pip-guard", title: "Is this your machine?",
                text: "Compare this fingerprint with the one the machine prints. Save only if every character matches."
            ) {
                Print(label: "Host key fingerprint", value: seen.fingerprint)
                Print(label: "On the machine, run", value: "ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub")
                Button("They match. Save") { model.save(draft, seen) }.buttonStyle(Pill()).disabled(model.working)
                Button("Cancel") { if !model.path.isEmpty { model.path.removeLast() } }.buttonStyle(Pill(kind: .quiet))
            }
            .padding(.horizontal, 20)
            .padding(.bottom, 24)
        }
        .demo(seen.demo ? "A sample machine built into the app, with no real key to compare. Save it to look around." : nil)
        .page(draft.name.trimmingCharacters(in: .whitespaces))
    }
}

struct MachineScreen: View {
    let index: Int
    @EnvironmentObject private var model: RemoteModel

    private var machine: Machine? {
        guard let machines = model.listing?.machines, machines.indices.contains(index) else { return nil }
        return machines[index]
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                if let machine {
                    switch model.machine {
                    case .busy:
                        Stage(pose: "pip-wave", title: "Calling \(machine.name)", text: "Opening a secure session.").padding(.top, 56)
                    case let .failed(trouble):
                        Problem(index: index, machine: machine, trouble: trouble)
                    case let .ready(view):
                        InventoryList(index: index, machine: machine, view: view) { model.picked = $0 }
                    }
                }
            }
            .padding(.horizontal, 20)
            .padding(.top, 8)
            .padding(.bottom, 24)
        }
        .scrollDismissesKeyboard(.interactively)
        .demo(machine?.demo == true ? "Sample data. Not a real machine, and nothing is sent anywhere." : nil)
        .page(machine?.name ?? "")
        .toolbar {
            ToolbarItem(placement: .navigationBarTrailing) {
                Button { model.load(index) } label: { Image(systemName: "arrow.clockwise") }.accessibilityLabel("Refresh")
            }
        }
        // Runs when the screen appears, also on the way back from the logs.
        .task { model.load(index) }
        .sheet(item: $model.picked) { service in
            ServiceSheet(index: index, service: service).environmentObject(model).presentationDetents([.medium, .large])
        }
    }
}

private struct Problem: View {
    let index: Int
    let machine: Machine
    let trouble: Trouble
    @EnvironmentObject private var model: RemoteModel
    /// Lives only while this screen is up: the password is never saved.
    @State private var password = ""

    private func trust() {
        guard !password.isEmpty, !model.working else { return }
        model.authorize(index, password: password)
        password = ""
    }

    private var again: some View {
        Button("Try again") { model.load(index) }.buttonStyle(Pill())
    }

    var body: some View {
        switch trouble {
        case .Key:
            Stage(
                pose: "pip-guard", title: "Trust this \(thisDevice)",
                text: "\(machine.name) doesn’t know this \(thisDevice)’s key yet. Enter the account password once and Locker Remote adds the key. The password is not saved.",
                small: true
            ) {
                Field(label: "Password for \(machine.user)", text: $password, keyboard: .default, secret: true, submit: .done)
                    .onSubmit(trust)
                Button(model.working ? "Signing in…" : "Add this \(thisDevice)’s key", action: trust)
                    .buttonStyle(Pill())
                    .disabled(password.isEmpty || model.working)
                Text("or add it yourself").font(Face.body(14)).foregroundStyle(Paint.soft).padding(.top, 6)
                Button {
                    if let device = model.listing?.device { copyKey(device, model) }
                } label: {
                    Label("Copy this \(thisDevice)’s key", systemImage: "doc.on.doc")
                }
                .buttonStyle(Pill(kind: .quiet))
                Text("Paste it as a new line in ~/.ssh/authorized_keys on the machine, then try again.")
                    .font(Face.mono()).foregroundStyle(Paint.soft).multilineTextAlignment(.center)
                Button("Try again") { model.load(index) }.buttonStyle(Pill(kind: .quiet))
            }
        case let .Changed(reason):
            Stage(pose: "pip-guard", title: "This isn’t the key you saved") {
                Warn(text: reason)
                Armed(label: "Forget this machine", confirm: "Tap again to forget it", kind: .risk) { model.forget(index) }
            }
        case .Missing:
            Stage(
                pose: "pip-investigate", title: "Locker isn’t installed here",
                text: "Install Locker for \(machine.user) on \(machine.name) with the guide on locker.wiki, or from Locker Desktop under Remotes, then try again."
            ) { again }
        case let .Unreachable(reason):
            Stage(pose: "pip-nap", title: "Can’t reach \(machine.name)", text: reason) { again }
        case .Password, .Other:
            Stage(pose: "pip-facepalm", title: "That didn’t work", text: trouble.reason) { again }
        }
    }
}

private struct InventoryList: View {
    let index: Int
    let machine: Machine
    let view: Inventory
    let pick: (Service) -> Void
    @EnvironmentObject private var model: RemoteModel

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("\(machine.user)@\(machine.address)\(machine.port == 22 ? "" : ":\(machine.port)")").font(Face.mono()).foregroundStyle(Paint.soft)
            HStack(spacing: 8) {
                Chip(count: "\(view.services.filter { up($0.state) }.count)/\(view.services.count)", label: "running")
                Chip(count: "\(view.images)", label: view.images == 1 ? "image" : "images")
                Chip(count: "\(view.volumes)", label: view.volumes == 1 ? "volume" : "volumes")
            }
            .padding(.top, 6)
            .padding(.bottom, 20)
            if view.services.isEmpty && view.unread.isEmpty {
                Stage(pose: "pip-nap", title: "Nothing is deployed here yet", text: "Projects you start on this machine show up here.")
            }
            ForEach(view.projects, id: \.self) { project in
                let rows = view.services.filter { $0.project == project }
                if !rows.isEmpty {
                    Text(project.uppercased()).font(Face.body(12, bold: true)).kerning(1.1).foregroundStyle(Paint.soft)
                        .padding(.leading, 4)
                        .padding(.bottom, 10)
                    VStack(spacing: 0) {
                        ForEach(Array(rows.enumerated()), id: \.element.id) { at, service in
                            if at > 0 { Rectangle().fill(Paint.rule).frame(height: 1.5) }
                            Button { pick(service) } label: { ServiceRow(service: service) }.buttonStyle(.plain)
                        }
                    }
                    .background(Paint.card)
                    .clipShape(RoundedRectangle(cornerRadius: 20))
                    .overlay(RoundedRectangle(cornerRadius: 20).stroke(Paint.rule, lineWidth: 1.5))
                    .padding(.bottom, 22)
                } else if view.unread.contains(project) {
                    Text(project.uppercased()).font(Face.body(12, bold: true)).kerning(1.1).foregroundStyle(Paint.soft)
                        .padding(.leading, 4)
                        .padding(.bottom, 10)
                    Text("Can’t read this project right now. It is busy, or an older Locker started it.")
                        .font(Face.body()).foregroundStyle(Paint.soft)
                        .padding(.leading, 4)
                        .padding(.bottom, 22)
                }
            }
            Armed(label: "Forget this machine", confirm: "Tap again to forget it", kind: .plain) { model.forget(index) }
                .padding(.top, 20)
        }
    }
}

private struct Chip: View {
    let count: String
    let label: String

    var body: some View {
        HStack(spacing: 4) {
            Text(count).font(Face.round(15))
            Text(label).font(Face.body(15))
        }
        .foregroundStyle(Paint.ink)
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(Paint.panel, in: RoundedRectangle(cornerRadius: 14))
    }
}

// A service with a health check reports "healthy" where one without reports "running".
private func up(_ state: String) -> Bool { state == "running" || state == "healthy" }
private func idle(_ state: String) -> Bool { state == "stopped" || state == "exited" }

private struct ServiceRow: View {
    let service: Service

    private var dot: Color {
        if up(service.state) { return Paint.dot }
        if idle(service.state) { return Color(hex: 0xB9C4C2) }
        return service.state == "unhealthy" ? Paint.danger : Paint.amber
    }

    var body: some View {
        HStack(spacing: 12) {
            ZStack {
                Circle().fill(idle(service.state) ? Color.clear : dot.opacity(0.16)).frame(width: 20, height: 20)
                Circle().fill(dot).frame(width: 12, height: 12)
            }
            .accessibilityLabel(service.state)
            VStack(alignment: .leading, spacing: 2) {
                Text(service.name).font(Face.body(17, bold: true)).foregroundStyle(Paint.ink).lineLimit(1)
                Text(service.image ?? "").font(Face.mono()).foregroundStyle(Paint.soft).lineLimit(1)
            }
            Spacer(minLength: 8)
            Text(up(service.state) ? readable(service.memoryBytes) : service.state).font(Face.mono()).foregroundStyle(Paint.soft)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .frame(minHeight: 68)
        .contentShape(Rectangle())
    }
}

private struct ServiceSheet: View {
    let index: Int
    let service: Service
    @EnvironmentObject private var model: RemoteModel
    @Environment(\.dismiss) private var dismiss

    private func act(_ action: String, _ done: String) {
        model.act(index, service, action, done: done)
        dismiss()
    }

    private func tally(_ label: String, _ value: String) -> some View {
        VStack(spacing: 2) {
            Text(label.uppercased()).font(Face.body(11, bold: true)).kerning(0.8).foregroundStyle(Paint.soft).lineLimit(1)
            Text(value).font(Face.round(16)).foregroundStyle(Paint.ink).lineLimit(1).minimumScaleFactor(0.7)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 10)
        .padding(.horizontal, 4)
        .background(Paint.panel, in: RoundedRectangle(cornerRadius: 14))
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                Text(service.name).font(Face.round()).foregroundStyle(Paint.ink)
                Text("\(service.project) · \(service.image ?? "unknown image")").font(Face.mono()).foregroundStyle(Paint.soft)
                    .padding(.bottom, 4)
                if model.demo(index) { DemoNote(text: "Sample data. Starting and stopping here changes nothing real.") }
                HStack(spacing: 8) {
                    tally("State", service.state)
                    tally("Memory", readable(service.memoryBytes))
                    tally("Tasks", service.tasks.map { "\($0)" } ?? "–")
                    tally("Restarts", service.restarts.map { "\($0)" } ?? "–")
                }
                .padding(.bottom, 8)
                Button("View logs") {
                    dismiss()
                    model.path.append(.logs(index, service))
                }
                .buttonStyle(Pill(kind: .quiet))
                if idle(service.state) {
                    Button("Start") { act("start", "Started") }.buttonStyle(Pill()).disabled(model.working)
                } else {
                    Armed(label: "Restart", confirm: "Tap again to restart \(service.name)") { act("restart", "Restarted") }
                    Armed(label: "Stop", confirm: "Tap again to stop \(service.name)", kind: .risk) { act("stop", "Stopped") }
                }
            }
            .padding(20)
            .padding(.top, 8)
        }
        .background { Paint.paper.ignoresSafeArea() }
    }
}

struct Logs: View {
    let index: Int
    let service: Service
    @EnvironmentObject private var model: RemoteModel

    var body: some View {
        Group {
            switch model.log {
            case .busy:
                ScrollView { Stage(pose: "pip-investigate", title: "Fetching the log").padding(.top, 56).padding(.horizontal, 20) }
            case let .failed(trouble):
                ScrollView {
                    Stage(pose: "pip-facepalm", title: "Couldn’t read the log", text: trouble.reason).padding(.top, 56).padding(.horizontal, 20)
                }
            case let .ready(log):
                if log.text.isEmpty {
                    ScrollView {
                        Stage(pose: "pip-investigate", title: "No log lines yet", text: "This service hasn’t written anything.")
                            .padding(.top, 56)
                            .padding(.horizontal, 20)
                    }
                } else {
                    ScrollViewReader { proxy in
                        ScrollView {
                            VStack(alignment: .leading, spacing: 12) {
                                if let error = log.error { Warn(text: error) }
                                Text(log.text).font(Face.mono(12.5)).foregroundStyle(Color(hex: 0xE6FFF5)).textSelection(.enabled)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                Color.clear.frame(height: 1).id("end")
                            }
                            .padding(.horizontal, 20)
                            .padding(.vertical, 16)
                        }
                        // The dark panel stops below the navigation bar. Above it the title, the
                        // buttons and the status bar stay on paper, as on every other screen.
                        .background(Paint.ink, ignoresSafeAreaEdges: [.horizontal, .bottom])
                        // A scroll view that touches the bar slides its lines up behind it.
                        // One point of paper between them keeps the lines in the panel.
                        .padding(.top, 1)
                        .onAppear { proxy.scrollTo("end", anchor: .bottom) }
                    }
                }
            }
        }
        .demo(model.demo(index) ? "Sample log lines from the demo machine." : nil)
        .page(service.name)
        .toolbar {
            ToolbarItem(placement: .navigationBarTrailing) {
                Button { model.readLogs(index, service) } label: { Image(systemName: "arrow.clockwise") }.accessibilityLabel("Refresh")
            }
        }
        .task { model.readLogs(index, service) }
    }
}
