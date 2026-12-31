import Foundation
import Observation

/// The live assistant for one device: the person says what to do, an agent on one of their AgentHub accounts does it
/// on that device and can be corrected while it works. What it says streams in; what it does is listed.
@MainActor
@Observable
final class AssistantModel {
    struct Entry: Identifiable {
        enum Kind {
            case person
            case agent
            case action
            case problem
        }

        let id = UUID()
        let kind: Kind
        var text: String
    }

    let device: Device
    private(set) var entries: [Entry] = []
    private(set) var isWorking = false
    private(set) var assistID: String?
    var draft = ""
    var accountID: String?
    private let client: Client

    init(device: Device, client: Client) {
        self.device = device
        self.client = client
    }

    func say() async {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        draft = ""
        entries.append(Entry(kind: .person, text: text))
        isWorking = true
        do {
            if let assistID {
                try await client.assistSay(assist: assistID, text: text)
            } else {
                assistID = try await client.assistStart(device: device.id, account: accountID, model: nil, text: text)
            }
        } catch {
            entries.append(Entry(kind: .problem, text: error.localizedDescription))
            isWorking = false
        }
    }

    func stop() async {
        guard let assistID else { return }
        do { try await client.assistStop(assist: assistID) } catch {
            entries.append(Entry(kind: .problem, text: error.localizedDescription))
        }
    }

    func handle(_ event: AssistEvent, of assist: String) {
        guard assist == assistID else { return }
        switch event {
        case .started:
            isWorking = true
        case .delta(let text):
            if let last = entries.indices.last, entries[last].kind == .agent {
                entries[last].text += text
            } else {
                entries.append(Entry(kind: .agent, text: text))
            }
        case .action(let tool, _):
            entries.append(Entry(kind: .action, text: tool))
        case .idle(let error):
            isWorking = false
            if let error { entries.append(Entry(kind: .problem, text: error)) }
        case .error(let message):
            entries.append(Entry(kind: .problem, text: message))
        case .stopped(let reason):
            isWorking = false
            assistID = nil
            if let reason { entries.append(Entry(kind: .problem, text: reason)) }
        }
    }
}
