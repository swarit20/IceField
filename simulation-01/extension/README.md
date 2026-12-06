# SignalField browser extension

## Set up on Windows

1. Quit any older SwiftFetch or SignalField instance from the system tray, then run SignalField Setup. Setup registers the browser host for your Windows account.
2. For the portable edition, keep the files together and double-click **Register Browser Connection.cmd**. Run it again if you move the folder.
3. In Chrome, Edge or Brave, open the extensions page, enable **Developer mode**, choose **Load unpacked**, and select **browser-extension** in the SignalField folder. From source, select **extension**.
4. Click the SignalField wave icon beside the address bar, or open the puzzle-piece Extensions menu and click **SignalField**. Turn on **Capture downloads** and click **Test connection**. A successful test displays **Native host connected**.
5. Try a direct HTTP or HTTPS file download. SignalField opens **New download** above the browser. You can start, queue or cancel. Keep SignalField running for automatic capture. Right-click a link and choose **Download with SignalField** to open the app explicitly. Open the tray icon to see the dashboard.

In Firefox 140 or later, or a compatible Zen Browser release, open `about:debugging#/runtime/this-firefox`, select **Load Temporary Add-on** and choose **browser-extension-firefox/manifest.json** from the bundle. To load from source, copy the extension folder and replace its manifest.json with manifest.firefox.json in that copy. Reload it after restarting Firefox. A permanent install in standard Firefox requires a signed extension. [Mozilla temporary extension installation](https://extensionworkshop.com/documentation/develop/temporary-installation-in-firefox/)

## Capture controls

**Alt-click** an HTTP(S) link to keep that download in the browser. Set a comma-separated list such as `zip,7z,mp4` to capture selected types. A blank list captures eligible file types. Web assets such as PDF, images, scripts and text stay in the browser. The right-click action lets you send one of these links explicitly. Ignoring a domain also ignores its subdomains. A minimum size applies when the browser reports the file size.

When SignalField is connected, the extension pauses an eligible download during handoff. **Silent auto-queue** starts it with the desktop defaults. Otherwise, the app opens **New download**. Acceptance or explicit cancellation releases the original browser entry. Choosing the browser or losing the connection during handoff resumes the original browser download. If SignalField is disconnected before capture, the browser continues normally.

The local native host receives the URL, filename, file metadata, referrer, user agent and cookies scoped to the download URL when available. Private browsing downloads are skipped.

**Troubleshooting.** If the connection test fails, check that both executables and the registration script are together and rerun registration from the final folder. After moving the extension, load it again from its new folder. If the test succeeds but clicks use the browser, check capture settings and quit any earlier desktop version still in the tray.

[Chrome native messaging](https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging) · [Edge native messaging](https://learn.microsoft.com/en-us/microsoft-edge/extensions-chromium/developer-guide/native-messaging) · [Firefox native messaging](https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Native_messaging)
