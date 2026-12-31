# AgentHub for iPhone and iPad

SwiftUI app (iOS 17+) on the shared Rust core (`client/crates/core`, UniFFI module `AgentHubCore`), plus a ReplayKit
broadcast extension that shares this iPhone's screen. iOS lets no app tap or type in other apps, so the iPhone can
only be watched; it can view and control your other devices.

## Layout

| Path | What |
|---|---|
| `App/` | the app |
| `Broadcast/` | the screen broadcast extension |
| `Shared/` | code of both (keychain, shared settings, Darwin signals) |
| `AgentHubKit/` | logic without UIKit or the core, tested with `swift test` |
| `UITests/` | walk through the app with screenshots and scroll frame times |
| `Config/` | build settings; personal ones in `Config/Local.xcconfig` (not in git) |
| `project.py` | writes `AgentHub.xcodeproj`; run it after changing targets or settings files |
| `scripts/build-core.sh` | builds the core for devices and the simulator, with its Swift bindings |
| `scripts/test-kit.sh` | runs the logic tests, also with only the Command Line Tools |
| `ci/simulator-tests.sh` | simulator build and UI tests on iPhone and iPad, light and dark |

## On your own iPhone or iPad

1. Open Xcode once and accept its licence; for the simulator also install the iOS platform (Settings → Components).
2. Xcode → Settings → Accounts: add your Apple ID.
3. Create `Config/Local.xcconfig`:
   ```
   DEVELOPMENT_TEAM = <your team id>
   AGENTHUB_BUNDLE_ID = com.<yourname>.agenthub
   ```
   Add `AGENTHUB_PUSH = YES` only with a paid Apple Developer Program membership.
4. `scripts/build-core.sh`
5. `open AgentHub.xcodeproj`, choose the connected device (Developer Mode on), Run. On the device, trust the developer
   certificate under Settings → General → VPN & Device Management.

With a free Apple ID: no push notifications (they come while the app runs and on background refreshes), builds
expire after 7 days, at most 3 such apps per device. Screen sharing needs the app group; if it cannot be signed, the
app says so at launch.

## Checks only a real device can do

- **Sharing the screen:** Devices → Allow viewing → Share this screen; open the iPhone from the Mac. The picture
  follows the screen, rotating the iPhone turns the picture, and nothing can be tapped from the Mac.
- **Who is watching:** while sharing, open the iPhone from the Mac: a notification names the Mac at once and
  disappears when the Mac closes it; an agent's look gives "An agent is looking at this iPhone".
- **Lock screen:** start sharing, lock the iPhone, and look from the other device: neither the lock screen nor a
  notification on it may be visible.
- **Agents:** with Allow agents to look, let an agent ask to look; the iPhone shows Allow / Refuse as a notification,
  and no answer within 2 minutes refuses.
- **Stop agents now:** while an agent looks, the button ends it at once, also while the screen is being shared.
- **Memory:** a broadcast of several minutes stays under the extension's limit (about 50 MB; Xcode's memory gauge
  on the extension process).
- **Push:** with `AGENTHUB_PUSH = YES`, a question from an agent arrives as a notification while the app is closed,
  and tapping it opens the conversation.
