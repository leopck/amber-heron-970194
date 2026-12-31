# AgentHub for the Mac: building AgentHub.app

```sh
client/packaging/macos/build-app.sh            # → client/target/macos/AgentHub.app and AgentHub-<version>-macos-arm64.zip
```

The script needs only Apple's command line tools (`sips`, `iconutil`, `codesign`, `plutil`, `ditto`) and the Rust
toolchain of `client/rust-toolchain.toml`. It builds for Apple silicon. The same commit and toolchain give the same
bytes: file times are the last commit's, build paths are not in the binary, and the signature has no time stamp.
The script prints SHA-256 sums to compare two builds.

What the bundle contains:

- `Contents/MacOS/AgentHub`, the release build of `crates/desktop`.
- `Contents/Resources/AgentHub.icns`, made from `web/public/icon-512.png`.
- `Contents/Info.plist` from `Info.plist.in`: the bundle identifier (default `org.agenthub.desktop`, or
  `AGENTHUB_BUNDLE_ID`), the version of `client/Cargo.toml`, macOS 13 or newer, the Screen Recording text, and
  `LSUIElement`: AgentHub is a menu-bar app. It starts without a Dock icon, takes one while a window is open, and
  keeps running in the menu bar when its last window closes (Quit is in the menu-bar menu).

## Signing

By default the app is signed ad hoc (`codesign --sign -`). That needs no Apple account, and Gatekeeper still asks on
the first open of a downloaded copy (right-click → Open, or System Settings → Privacy & Security → Open Anyway).

To sign with a real identity, put its name in `AGENTHUB_SIGN_IDENTITY`:

```sh
AGENTHUB_SIGN_IDENTITY="Developer ID Application: …" client/packaging/macos/build-app.sh
```

This is the one place to change; the script then also turns on the hardened runtime. A Developer ID certificate
(paid Apple Developer Program) additionally allows notarization, which removes the Gatekeeper question.

### Why ad-hoc signing loses permissions after every update

macOS remembers Screen Recording and Accessibility (and Keychain access to the saved login) for a *code signing
requirement*, not for a path. An ad-hoc signature has no certificate, so its requirement is the exact hash of the
binary. Every new build has a different hash, so after each update macOS treats AgentHub as a different app:
Screen Recording and Accessibility show as off again (the old entry stays in the list but no longer applies), and
the Keychain asks once more before it hands over the saved login.

The simplest fix without a paid account is a self-made code signing certificate that stays the same from build to
build. The requirement then names that certificate and the bundle identifier, so updates signed with it keep their
permissions:

1. Keychain Access → Keychain Access menu → Certificate Assistant → Create a Certificate…
2. Name `AgentHub Local Signing`, Identity Type *Self Signed Root*, Certificate Type *Code Signing*. Create.
3. Build with `AGENTHUB_SIGN_IDENTITY="AgentHub Local Signing" client/packaging/macos/build-app.sh`.

The certificate lives only in the keychain of the Mac that builds; copies built elsewhere need the same certificate
(export it with its private key as a .p12 and import it there). It does not make Gatekeeper trust the app on other
Macs; for that a Developer ID and notarization are needed. Grant Screen Recording and Accessibility once after the
first build signed this way; later builds keep them.
