import Foundation
import SwiftUI

struct Draft: Hashable {
    var name = ""
    var address = ""
    var port = "22"
    var user = ""
}

enum Route: Hashable {
    case add
    case verify(Draft, HostKey)
    case machine(Int)
    case logs(Int, Service)
}

enum Load<Value> {
    case busy
    case ready(Value)
    case failed(Trouble)
}

extension Trouble {
    var reason: String {
        switch self {
        case let .Unreachable(reason), let .Changed(reason), let .Key(reason), let .Password(reason),
            let .Missing(reason), let .Other(reason):
            return reason
        }
    }
}

/// How automation started the app, to take pictures of its screens:
///
///     xcrun simctl launch booted wiki.locker.remote -demo machine -as "Build box"
///
/// `-demo SCREEN` opens the sample machine at `machines`, `add`, `verify`, `machine`,
/// `service` or `logs`. `-as NAME` saves it under that name and leaves its DEMO labels
/// out, for a picture of the app in use.
///
/// Only a build for the simulator reads these. A build for an iPhone or an iPad has
/// neither, so nothing a person does there opens the demo unasked or hides its labels.
enum Automation {
    #if targetEnvironment(simulator)
    static let screen = value(after: "-demo")
    static let name = value(after: "-as")

    private static func value(after flag: String) -> String? {
        let asked = ProcessInfo.processInfo.arguments
        guard let at = asked.firstIndex(of: flag), asked.indices.contains(at + 1) else { return nil }
        return asked[at + 1]
    }
    #else
    static let screen: String? = nil
    static let name: String? = nil
    #endif

    /// Whether the demo machine's screens say that they are a demo.
    static var labelled: Bool { name == nil }
}

/// Runs every call into the Rust core in order, off the main thread.
final class Core: @unchecked Sendable {
    private let queue = DispatchQueue(label: "wiki.locker.remote.core")
    private var remote: Remote?  // Touched only on `queue`.

    func ask<Value>(_ request: @escaping (Remote) throws -> Value) async -> Result<Value, Trouble> {
        await withCheckedContinuation { continuation in
            queue.async {
                do {
                    let remote = try self.remote ?? Core.open()
                    self.remote = remote
                    continuation.resume(returning: .success(try request(remote)))
                } catch let trouble as Trouble {
                    continuation.resume(returning: .failure(trouble))
                } catch {
                    continuation.resume(returning: .failure(.Other(reason: error.localizedDescription)))
                }
            }
        }
    }

    /// The saved machines and this device's key live in the app's own folder,
    /// kept out of iCloud and computer backups so the key never leaves the device.
    private static func open() throws -> Remote {
        var folder = try FileManager.default
            .url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
            .appendingPathComponent("remote", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try folder.setResourceValues(values)
        return try Remote.open(dir: folder.path)
    }
}

/// Holds the screens and what they show.
@MainActor
final class RemoteModel: ObservableObject {
    private let core = Core()

    @Published var path: [Route] = []
    @Published var listing: Listing?
    @Published var draft = Draft()
    @Published var formError: String?
    @Published var working = false
    @Published var machine: Load<Inventory> = .busy
    /// The service whose details are up over its machine's screen.
    @Published var picked: Service?
    @Published var log: Load<Log> = .busy
    @Published var notice: String?
    private var noticeCount = 0

    init() {
        Task {
            switch await core.ask({ try $0.machines() }) {
            case let .success(listing): self.listing = listing
            case let .failure(trouble): tell(trouble.reason)
            }
            #if targetEnvironment(simulator)
            if let screen = Automation.screen { await stage(screen) }
            #endif
        }
    }

    func tell(_ text: String) {
        noticeCount += 1
        let mine = noticeCount
        notice = text
        Task {
            try? await Task.sleep(nanoseconds: 3_200_000_000)
            if mine == noticeCount { notice = nil }
        }
    }

    func startAdding() {
        draft = Draft()
        formError = nil
        path.append(.add)
    }

    /// Whether this saved machine is the sample one inside the app. Its screens say so.
    func demo(_ index: Int) -> Bool {
        guard let machines = listing?.machines, machines.indices.contains(index) else { return false }
        return machines[index].demo
    }

    /// Enter the sample machine the core carries, then check and save it as any other.
    /// The core answers for it from sample data and connects to nothing.
    func tryDemo() {
        guard !working else { return }
        Task {
            switch await core.ask({ _ in demoMachine() }) {
            case let .success(sample):
                draft = Draft(name: sample.name, address: sample.address, port: String(sample.port), user: sample.user)
                probe()
            case let .failure(trouble):
                tell(trouble.reason)
            }
        }
    }

    /// Ask the machine for its host key, so its owner can compare it before saving.
    func probe() {
        let entered = draft
        guard let port = UInt16(entered.port), port > 0 else {
            formError = "Enter a port from 1 to 65535"
            return
        }
        working = true
        formError = nil
        let address = entered.address.trimmingCharacters(in: .whitespaces)
        Task {
            switch await core.ask({ try $0.probe(address: address, port: port) }) {
            case let .success(seen):
                if path.last == .add { path[path.count - 1] = .verify(entered, seen) }
            case let .failure(trouble):
                formError = trouble.reason
            }
            working = false
        }
    }

    func save(_ draft: Draft, _ seen: HostKey) {
        working = true
        let address = draft.address.trimmingCharacters(in: .whitespaces)
        let user = draft.user.trimmingCharacters(in: .whitespaces)
        let port = UInt16(draft.port) ?? 22
        Task {
            switch await core.ask({ try $0.add(name: draft.name, address: address, port: port, user: user, key: seen.key) }) {
            case let .success(listing):
                self.listing = listing
                // The machine screen loads itself when it appears.
                path = [.machine(0)]
            case let .failure(trouble):
                tell(trouble.reason)
            }
            working = false
        }
    }

    private var loads = 0
    private var reads = 0

    func load(_ index: Int) {
        guard let revision = listing?.revision else { return }
        loads += 1
        let mine = loads
        machine = .busy
        Task {
            let result = await core.ask { try $0.view(index: UInt32(index), revision: revision) }
            // A slow answer from the machine opened before this one must not fill its screen.
            guard mine == loads else { return }
            switch result {
            case let .success(view): machine = .ready(view)
            case let .failure(trouble): machine = .failed(trouble)
            }
        }
    }

    /// Start, stop or restart. The core refuses if the service changed since this view.
    func act(_ index: Int, _ service: Service, _ action: String, done: String) {
        guard case let .ready(view) = machine else { return }
        working = true
        Task {
            let result = await core.ask {
                try $0.service(
                    index: UInt32(index), revision: view.revision, project: service.project, instance: service.name, action: action)
            }
            switch result {
            case .success: tell("\(done) \(service.name)")
            case let .failure(trouble): tell(trouble.reason)
            }
            working = false
            load(index)
        }
    }

    func readLogs(_ index: Int, _ service: Service) {
        guard case let .ready(view) = machine else { return }
        reads += 1
        let mine = reads
        log = .busy
        Task {
            let result = await core.ask {
                try $0.logs(index: UInt32(index), revision: view.revision, project: service.project, instance: service.name)
            }
            guard mine == reads else { return }
            switch result {
            case let .success(log): self.log = .ready(log)
            case let .failure(trouble): self.log = .failed(trouble)
            }
        }
    }

    /// Sign in once with the account password so the machine accepts this phone's key.
    func authorize(_ index: Int, password: String) {
        guard let revision = listing?.revision else { return }
        working = true
        Task {
            switch await core.ask({ try $0.authorize(index: UInt32(index), revision: revision, password: password) }) {
            case .success:
                tell("This phone is trusted")
                load(index)
            case let .failure(trouble):
                tell(trouble.reason)
            }
            working = false
        }
    }

    func forget(_ index: Int) {
        guard let revision = listing?.revision else { return }
        Task {
            switch await core.ask({ try $0.forget(index: UInt32(index), revision: revision) }) {
            case let .success(listing):
                self.listing = listing
                path = []
                tell("Machine forgotten")
            case let .failure(trouble):
                tell(trouble.reason)
            }
        }
    }
}

#if targetEnvironment(simulator)
extension RemoteModel {
    /// Open the sample machine at the screen automation named, by the steps a person
    /// takes to reach it. A file in the app's temporary folder then says the screen is up.
    fileprivate func stage(_ screen: String) async {
        let unsaved = ["add", "verify"].contains(screen)
        let asked = await core.ask { remote -> (Draft, HostKey, Listing?) in
            let sample = demoMachine()
            let draft = Draft(
                name: Automation.name ?? sample.name, address: sample.address, port: String(sample.port), user: sample.user)
            let seen = try remote.probe(address: sample.address, port: sample.port)
            if unsaved { return (draft, seen, nil) }
            let listing = try remote.add(
                name: draft.name, address: sample.address, port: sample.port, user: sample.user, key: seen.key)
            return (draft, seen, listing)
        }
        guard case let .success(found) = asked else { return }
        let (draft, seen, listing) = found
        if let listing { self.listing = listing }
        switch screen {
        case "machines":
            break
        case "add":
            startAdding()
        case "verify":
            path = [.verify(draft, seen)]
        case "machine", "service", "logs":
            // A machine just saved is the first in the list. Its screen asks for its services.
            path = [.machine(0)]
            while case .busy = machine { try? await Task.sleep(nanoseconds: 50_000_000) }
            guard case let .ready(view) = machine,
                let service = view.services.first(where: { $0.id == "shop/api" }) ?? view.services.first
            else { return }
            // Let the screen finish sliding in before anything opens over it.
            try? await Task.sleep(nanoseconds: 800_000_000)
            if screen == "service" { picked = service }
            if screen == "logs" {
                path.append(.logs(0, service))
                while case .busy = log { try? await Task.sleep(nanoseconds: 50_000_000) }
            }
        default:
            return
        }
        let mark = FileManager.default.temporaryDirectory.appendingPathComponent("staged-\(screen)")
        FileManager.default.createFile(atPath: mark.path, contents: nil)
    }
}
#endif
