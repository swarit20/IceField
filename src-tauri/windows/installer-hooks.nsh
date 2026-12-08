!define CHROME_STORE_URL "https://chromewebstore.google.com/detail/signalfield/odomcleifglpabckcoimdofackljkcne"
!define MUI_FINISHPAGE_TEXT_LARGE
!define MUI_FINISHPAGE_TEXT 'Installation complete! Download the Chrome extension from the Chrome Web Store, then check the $\"Connected$\" pill in the top-right bar of SignalField to confirm your browser is linked and ready.'
!define MUI_FINISHPAGE_LINK "Download Extension from Chrome Web Store"
!define MUI_FINISHPAGE_LINK_LOCATION "${CHROME_STORE_URL}"

; Keep the native protocol identity stable for already-installed extensions.
!define SF_HOST_KEY "NativeMessagingHosts\app.swiftfetch.ice"
!macro SF_REGISTER VENDOR MANIFEST
  WriteRegStr HKCU "Software\${VENDOR}\${SF_HOST_KEY}" "" "$INSTDIR\${MANIFEST}"
!macroend
!macro SF_REMOVE VENDOR MANIFEST
  ReadRegStr $0 HKCU "Software\${VENDOR}\${SF_HOST_KEY}" ""
  StrCmp $0 "$INSTDIR\${MANIFEST}" 0 +2
  DeleteRegKey HKCU "Software\${VENDOR}\${SF_HOST_KEY}"
!macroend
!macro SF_BROWSERS ACTION
  !insertmacro ${ACTION} "Google\Chrome" signalfield.chromium.json
  !insertmacro ${ACTION} "Microsoft\Edge" signalfield.chromium.json
  !insertmacro ${ACTION} "BraveSoftware\Brave-Browser" signalfield.chromium.json
  !insertmacro ${ACTION} Mozilla signalfield.mozilla.json
!macroend
!macro NSIS_HOOK_POSTINSTALL
  ClearErrors
  ExecWait '"$INSTDIR\swiftfetch-native-host.exe" --write-manifests' $0
  IfErrors sf_manifest_failed
  StrCmp $0 0 sf_register
  sf_manifest_failed:
    Abort "SignalField could not create its browser manifests."
  sf_register:
    SetRegView 32
    !insertmacro SF_BROWSERS SF_REGISTER
    SetRegView 64
    !insertmacro SF_BROWSERS SF_REGISTER
!macroend
!macro NSIS_HOOK_POSTUNINSTALL
  SetRegView 32
  !insertmacro SF_BROWSERS SF_REMOVE
  SetRegView 64
  !insertmacro SF_BROWSERS SF_REMOVE
  Delete "$INSTDIR\signalfield.chromium.json"
  Delete "$INSTDIR\signalfield.mozilla.json"
  RMDir "$INSTDIR"
!macroend
