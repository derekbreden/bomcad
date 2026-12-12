import Engine
import Foundation
import Testing
@testable import Remote

@Test func decodesRemoteStatusAndDevicesMatchingProtocol() throws {
    let json = Data(
        """
        {
          "on": true,
          "state": "connected",
          "error": null,
          "host_id": "m9K2xQ7pL4vN8wR1tY6zBc",
          "host_name": "Derek's MacBook Air",
          "relay_url": "wss://relay.bomcad.com",
          "web_url": "https://bomcad.com/remote/",
          "local_relay_port": null,
          "connected_count": 1,
          "devices": [
            {
              "id": "dev_1",
              "prefix": "bcr_d_8f3a",
              "label": "Workshop iPad",
              "status": "connected",
              "platform": "iPadOS",
              "browser": "Safari",
              "created_at": 1765500000.0,
              "last_seen": 1765500120.0,
              "expires_at": null,
              "requests": 14
            },
            {
              "id": "pair_2",
              "prefix": "bcr_p_4a7d",
              "label": "Bench Phone",
              "status": "pending",
              "platform": null,
              "browser": null,
              "created_at": 1765500100.0,
              "last_seen": null,
              "expires_at": 1765500700.0,
              "requests": 0
            }
          ],
          "since": 1765500000.0,
          "requests": 14
        }
        """.utf8
    )

    let status = try JSONDecoder().decode(RemoteStatus.self, from: json)
    #expect(status.on == true)
    #expect(status.state == .connected)
    #expect(status.error == nil)
    #expect(status.hostId == "m9K2xQ7pL4vN8wR1tY6zBc")
    #expect(status.hostName == "Derek's MacBook Air")
    #expect(status.relayUrl == "wss://relay.bomcad.com")
    #expect(status.webUrl == "https://bomcad.com/remote/")
    #expect(status.localRelayPort == nil)
    #expect(status.connectedCount == 1)
    #expect(status.requests == 14)
    #expect(status.devices.count == 2)

    let ipad = status.devices[0]
    #expect(ipad.id == "dev_1")
    #expect(ipad.prefix == "bcr_d_8f3a")
    #expect(ipad.status == .connected)
    #expect(ipad.platformSymbol == "ipad")
    #expect(ipad.environmentSummary == "iPadOS · Safari")

    let pending = status.devices[1]
    #expect(pending.status == .pending)
    #expect(pending.platformSymbol == "key.horizontal")
    #expect(pending.environmentSummary == nil)
    #expect(pending.expiresAt == 1765500700.0)
}

@Test func decodesPairingOfferAndActivity() throws {
    let offerJSON = Data(
        """
        {
          "id": "pair_abc123",
          "prefix": "bcr_p_9f2a",
          "label": "Workshop iPad",
          "url": "https://bomcad.com/remote/#h=abc&pk=def&p=bcr_p_9f2aSECRET",
          "expires_at": 1765500600.0
        }
        """.utf8
    )
    let offer = try JSONDecoder().decode(PairingOffer.self, from: offerJSON)
    #expect(offer.id == "pair_abc123")
    #expect(offer.prefix == "bcr_p_9f2a")
    #expect(offer.label == "Workshop iPad")
    #expect(offer.url.contains("bcr_p_9f2aSECRET"))
    #expect(offer.expiresDate == Date(timeIntervalSince1970: 1765500600.0))

    let activityJSON = Data(
        """
        {
          "device_id": "dev_1",
          "label": "Workshop iPad",
          "action": "viewed",
          "detail": "Pump Mount",
          "at": 1765500120.0,
          "ok": true
        }
        """.utf8
    )
    let activity = try JSONDecoder().decode(RemoteActivity.self, from: activityJSON)
    #expect(activity.deviceId == "dev_1")
    #expect(activity.summary == "Viewed Pump Mount")
    #expect(activity.ok == true)
}

@Test func storageUsesDurableAppSupportAndIsolatedMemoryBacking() {
    #expect(RemoteStorage.app.dataDirectory.path.contains("Application Support"))
    #expect(!RemoteStorage.app.dataDirectory.path.contains("Caches"))

    let mem = RemoteStorage.memory(
        on: true,
        preventSleep: true,
        relayURL: "wss://custom.example/ws",
        webURL: "https://custom.example/remote/",
        useLocalRelay: true
    )
    #expect(mem.value(RemoteModel.Keys.on) as? Bool == true)
    #expect(mem.value(RemoteModel.Keys.preventSleep) as? Bool == true)
    #expect(mem.value(RemoteModel.Keys.relayURL) as? String == "wss://custom.example/ws")
    #expect(mem.value(RemoteModel.Keys.webURL) as? String == "https://custom.example/remote/")
    #expect(mem.value(RemoteModel.Keys.useLocalRelay) as? Bool == true)

    mem.set(false, for: RemoteModel.Keys.on)
    #expect(mem.value(RemoteModel.Keys.on) as? Bool == false)
}

@Test @MainActor func oneTimeSecretIsWipedImmediatelyOnPairAndOnDismiss() async throws {
    let model = RemoteModel.preview(.ready)
    #expect(model.pairingSession == .idle)

    // 1. Generating an offer shows it once and adds a pending key to devices.
    await model.beginPairing(label: "Bench iPad")
    let offer = try #require(model.pairingSession.activeOffer)
    #expect(offer.label == "Bench iPad")
    #expect(offer.url.contains("#h="))
    #expect(model.devices.contains { $0.id == offer.id && $0.status == .pending })

    // 2. Dismissing immediately drops the secret URL while keeping the pending key revocable.
    model.endPairingSession()
    #expect(model.pairingSession == .idle)
    #expect(model.pairingSession.activeOffer == nil)
    #expect(model.devices.contains { $0.id == offer.id && $0.status == .pending })

    // 3. Starting another pairing and receiving `remote.paired` immediately wipes the offer and shows confirmation.
    await model.beginPairing(label: "Shop iPad")
    let secondOffer = try #require(model.pairingSession.activeOffer)
    let pairedEventJSON = Data(
        """
        {
          "event": "remote.paired",
          "pair_id": "\(secondOffer.id)",
          "device": {
            "id": "dev_new_99",
            "prefix": "bcr_d_77aa",
            "label": "Shop iPad",
            "status": "connected",
            "platform": "iPadOS",
            "browser": "Safari",
            "created_at": 1765500200.0,
            "last_seen": 1765500200.0,
            "expires_at": null,
            "requests": 1
          }
        }
        """.utf8
    )
    model.handleEvent(name: "remote.paired", json: pairedEventJSON)

    #expect(model.pairingSession.activeOffer == nil)
    let paired = try #require(model.pairingSession.pairedDevice)
    #expect(paired.id == "dev_new_99")
    #expect(paired.prefix == "bcr_d_77aa")
    #expect(model.connectedCount == 1)
    #expect(!model.devices.contains { $0.id == secondOffer.id })
    #expect(model.devices.contains { $0.id == "dev_new_99" && $0.status == .connected })
}

@Test @MainActor func modelHandlesRenameRevokeActivityAndOpenViewEvents() async throws {
    let model = RemoteModel.preview(.connected)
    let initialCount = model.devices.count
    #expect(initialCount >= 2)
    #expect(model.sidebarStatusText == "1 connected")

    // Live rename updates device list cleanly.
    let targetId = try #require(model.devices.first?.id)
    await model.renameDevice(id: targetId, label: "Machining iPad")
    #expect(model.devices.first(where: { $0.id == targetId })?.label == "Machining iPad")

    // Revoking one device drops only that device.
    await model.revokeDevice(id: targetId)
    #expect(!model.devices.contains { $0.id == targetId })
    #expect(model.devices.count == initialCount - 1)

    // Activity list caps at 30 newest-first.
    for i in 0..<35 {
        let entry = RemoteActivity(label: "iPad", action: "viewed", detail: "Part \(i)", at: Double(1000 + i), ok: true)
        model.handleActivity(entry)
    }
    #expect(model.recentActivity.count == RemoteModel.activityLimit)
    #expect(model.recentActivity.first?.detail == "Part 34")

    // remote.open_view forwards project and ViewSpec to onOpenView handler.
    var openedProject: String?
    var openedView: ViewSpec?
    model.onOpenView = { project, view in
        openedProject = project
        openedView = view
    }
    let openJSON = Data(
        """
        {
          "event": "remote.open_view",
          "project": "p1",
          "view": { "view": "3d", "name": "bracket" }
        }
        """.utf8
    )
    model.handleEvent(name: "remote.open_view", json: openJSON)
    #expect(openedProject == "p1")
    #expect(openedView == ViewSpec(view: "3d", name: "bracket"))

    // Revoke all empties devices and resets connected count.
    await model.revokeAllDevices()
    #expect(model.devices.isEmpty)
    #expect(model.connectedCount == 0)

    // Turning off updates sidebar status text to Off.
    await model.setOn(false)
    #expect(!model.isOn)
    #expect(model.sidebarStatusText == "Off")
}

@Test @MainActor func previewPresetsAndConnectionSettingsTransitions() async {
    #expect(RemoteModel.preview(.off).sidebarStatusText == "Off")
    #expect(RemoteModel.preview(.ready).sidebarStatusText == "Ready")
    #expect(RemoteModel.preview(.connected).sidebarStatusText == "1 connected")
    #expect(RemoteModel.preview(.error).sidebarStatusText == "Error")
    #expect(RemoteModel.preview(.pairing).pairingSession.activeOffer != nil)
    #expect(RemoteModel.preview(.paired).pairingSession.pairedDevice != nil)

    let model = RemoteModel.preview(.ready)
    #expect(!model.hasCustomConnectionSettings)
    await model.setRelayURL("wss://dev-relay.local:8787")
    await model.setWebURL("http://localhost:8080/remote/")
    await model.setUseLocalRelay(true)
    #expect(model.hasCustomConnectionSettings)
    #expect(model.useLocalRelay)

    await model.resetConnectionDefaults()
    #expect(!model.hasCustomConnectionSettings)
    #expect(model.relayURL == RemoteModel.defaultRelayURL)
    #expect(model.webURL == RemoteModel.defaultWebURL)
    #expect(!model.useLocalRelay)
}

@Test func qrCodeViewGeneratesCrispImageAndSleepAssertionReleases() {
    let url = "https://bomcad.com/remote/#h=m9K2xQ7pL4vN8wR1tY6zBc&pk=BH7v8sN2qW9pK1mL5tR3xZ6cV0bY4nF8&p=bcr_p_4a7d9kM2nQ8vX1cZ"
    let image = QRCodeView.makeImage(from: url)
    #expect(image != nil)
    #expect((image?.width ?? 0) > 20)
    #expect(image?.width == image?.height)
    #expect(QRCodeView.makeImage(from: "") == nil)

    let assertion = SleepAssertion()
    #expect(!assertion.isActive)
    let acquired = assertion.acquire(reason: "Bomcad RemoteTests")
    if acquired {
        #expect(assertion.isActive)
        assertion.release()
        #expect(!assertion.isActive)
    }
}
