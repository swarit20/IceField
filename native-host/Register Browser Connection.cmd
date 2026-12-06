@echo off
setlocal
start "" /wait "%~dp0swiftfetch-native-host.exe" --register
if errorlevel 1 goto failed
echo.
echo SignalField browser connection registered for this Windows account.
echo Chrome or Edge: enable Developer mode, then Load unpacked from browser-extension.
echo Firefox or Zen: open about:debugging and load browser-extension-firefox\manifest.json as a temporary add-on.
pause
exit /b 0
:failed
echo Keep this script, swiftfetch-native-host.exe and SignalField.exe together.
pause
exit /b 1
