# SignalField Privacy Policy

SignalField (desktop application and browser companion extension) is built to operate **100% locally on your device**.

## Data We Do Not Collect

SignalField collects **zero** personal data, usage analytics, crash telemetry, advertisements, or tracking identifiers:

- We do **not** collect your browsing history, page contents, search queries, IP address, or device fingerprints.
- We do **not** operate user accounts, cloud sync servers, or analytics endpoints.
- We do **not** sell, rent, trade, or share any user data with third parties.

## How the Browser Extension Uses Data Locally

When enabled, the SignalField browser extension (`Chrome`, `Edge`, `Brave`, `Firefox`, and `Zen`) inspects download events solely on your machine in order to hand eligible downloads off to the SignalField desktop app:

- **Download URLs and transfer metadata** (`URL`, `filename`, `file size`, `MIME type`, `referrer`, `User-Agent`, and temporary session cookies needed by a file server to authorize an ongoing download) are transmitted **exclusively over local browser Native Messaging (`stdio` -> local named pipe)** to the installed `SignalField` desktop application on your computer.
- **Session cookies** retrieved via the `cookies` API are only attached in memory to direct download requests or explicitly refreshed sources stored in your operating system's local credential store (Windows Credential Manager / Keyring) and are never sent to external servers or across unrelated origins.
- **Extension settings** (capture toggle, silent mode, minimum size filter, allowed/excluded extensions, and ignored sites) are saved only in local browser extension storage (`chrome.storage.local` / `browser.storage.local`).

## Optional Desktop Features Initiated by You

- **Antivirus hash lookup:** If you explicitly configure a VirusTotal API key in Completion Settings, SHA-256 file hashes (never file contents) are queried against VirusTotal using the key stored locally in your OS credential manager.
- **Filehost resolvers:** When you intentionally paste or capture a supported filehost link (such as FuckingFast, DataNodes, FileKeeper, Pixeldrain, MediaFire, GoFile, or Dropbox), SignalField connects directly from your machine to that host to obtain the download file.
- **Support link:** Opening the optional **Support on Ko-fi** link opens `https://ko-fi.com/atomic57681` in your default web browser only when clicked.

## Contact & Source Transparency

SignalField executes locally on your machine with SQLite storage (`WAL`) inside your local app data folder. Uninstalling SignalField removes the application binary and browser native messaging registrations from your user profile.
