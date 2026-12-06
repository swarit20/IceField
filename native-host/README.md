# Native messaging host

Build the two release programs from the repository root.

```sh
npm ci
npm run build
cargo build --workspace --locked --release --features custom-protocol
```

Keep the host and the desktop executable together. On Windows the desktop filename is **SwiftFetch.exe** and the companion is **swiftfetch-native-host.exe**. Place **Register Browser Connection.cmd** alongside them and double-click it. The host writes per-user Chromium and Firefox manifests into the local app data directory and registers their absolute paths under the browser-specific HKCU keys.

On macOS, place **swiftfetch-native-host** beside **SwiftFetch.app** or the **swiftfetch** executable. Copy **Register Browser Connection.command** into that folder, run `chmod +x "Register Browser Connection.command"` once, then open it in Finder. Linux users can run `./swiftfetch-native-host --register` from the binary directory. These platforms install per-user native messaging manifests for Chrome, Edge, Brave, Chromium and Firefox. Load the extension after registration. See [browser setup](../extension/README.md).

## Protocol

A browser opens one stdio connection per intercepted download. The host checks the extension identity, switches Windows stdio to binary mode, reads a native-endian 32-bit length and at most 64 KiB of JSON, and validates the offer. A ping checks the host installation and desktop executable without waking the app. If the app is offline, a download starts the sibling executable with the fixed argument `--browser-wake`. Concurrent cold launches share a startup lock. The host retries local IPC for up to five seconds while the app initializes. No URL is placed on the command line.

On Windows, peers use an owner-restricted local named pipe. On Unix, a private mode-0700 socket directory is shared by the two processes. The endpoint records per-instance proofs verified before the host sends an offer. The current extension sends a capture request and keeps a port open. The always-on-top popup signals ready after first paint. An explicit browser decision asks the originating extension to download its saved original URL. The popup closes after the browser returns a download ID. A rejected request leaves the popup open for another attempt. Older single-message intercept requests receive an opened acknowledgement. A host failure sends a framed error message. Older extensions can still use the two-stage protocol for browser downloads they paused. Windows uses the GUI subsystem and sets both inherited streams to binary mode. Diagnostics go to stderr. [Chrome native messaging protocol](https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging)

## Tests

```sh
npm run test:browser
cargo build -p swiftfetch-native-host --bins --example bridge_fixture
node --test tests/native-host.test.mjs
```

The native test uses a temporary profile, launches a separate fixture peer through the real host, and checks cold launch, reuse, concurrent offers, invalid frames and both browser identity formats.
