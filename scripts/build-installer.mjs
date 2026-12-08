import { stageExtension } from "./extension-files.mjs";
import { sanitizedRustEnv } from "./rust-env.mjs";
import { execFileSync, spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readdirSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";

const root = resolve(".");
const outputsDir = join(root, "outputs", "IceField-Windows");
const installerAssets = join(root, "installer", "assets");
const payloadStaging = join(root, "target", "installer-payload-stage");
const payloadZip = join(installerAssets, "payload.zip");

function ensureDirClean(dir) {
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
}

function syncOutputs(stagedExe, nativeHostStaged, extSrc, tmpl, regCmd) {
  mkdirSync(outputsDir, { recursive: true });
  // Ensure IceField-Setup.exe is the sole installer in outputs/IceField-Windows
  for (const name of readdirSync(outputsDir)) {
    if (/^(?:IceField|SignalField)_\d.*-setup\.exe$/i.test(name) || name === "IceField-Setup.exe.WebView2") {
      rmSync(join(outputsDir, name), { recursive: true, force: true });
    }
  }
  copyFileSync(stagedExe, join(outputsDir, "IceField.exe"));
  for (const [srcName, dstName] of [
    ["yt-dlp-x86_64-pc-windows-msvc.exe", "yt-dlp.exe"],
    ["ffmpeg-x86_64-pc-windows-msvc.exe", "ffmpeg.exe"],
  ]) {
    const binPath = join(root, "src-tauri", "bin", srcName);
    if (existsSync(binPath)) {
      copyFileSync(binPath, join(outputsDir, dstName));
    }
  }
  const portableHost = join(outputsDir, "swiftfetch-native-host.exe");
  copyFileSync(nativeHostStaged, portableHost);
  execFileSync(portableHost, ["--write-manifests"], {windowsHide:true});
  if (existsSync(tmpl)) {
    copyFileSync(tmpl, join(outputsDir, "native-host.template.json"));
  }
  if (existsSync(regCmd)) {
    copyFileSync(regCmd, join(outputsDir, "Register Browser Connection.cmd"));
  }
  if (existsSync(extSrc)) {
    rmSync(join(outputsDir, "browser-extension"), { recursive: true, force: true });
    rmSync(join(outputsDir, "browser-extension-firefox"), { recursive: true, force: true });
    stageExtension(join(outputsDir, "browser-extension"), false);
    stageExtension(join(outputsDir, "browser-extension-firefox"), true);
  }
}

function buildPayloadZip() {
  ensureDirClean(payloadStaging);
  mkdirSync(installerAssets, { recursive: true });

  const cargoTarget = process.env.CARGO_TARGET_DIR
    ? resolve(process.env.CARGO_TARGET_DIR)
    : join(root, "target");

  const releaseExe = join(cargoTarget, "release", "IceField.exe");
  const stagedExe = releaseExe;

  const nativeHostRelease = join(cargoTarget, "release", "swiftfetch-native-host.exe");
  const nativeHostStaged = nativeHostRelease;

  if (!existsSync(stagedExe)) {
    throw new Error(`Missing IceField.exe at ${stagedExe}. Run Tauri build first.`);
  }
  if (!existsSync(nativeHostStaged)) {
    throw new Error(`Missing swiftfetch-native-host.exe at ${nativeHostStaged}.`);
  }

  copyFileSync(stagedExe, join(payloadStaging, "IceField.exe"));
  copyFileSync(nativeHostStaged, join(payloadStaging, "swiftfetch-native-host.exe"));
  for (const [srcName, dstName] of [
    ["yt-dlp-x86_64-pc-windows-msvc.exe", "yt-dlp.exe"],
    ["ffmpeg-x86_64-pc-windows-msvc.exe", "ffmpeg.exe"],
  ]) {
    const binPath = join(root, "src-tauri", "bin", srcName);
    if (existsSync(binPath)) {
      copyFileSync(binPath, join(payloadStaging, dstName));
    }
  }

  const tmpl = join(root, "src-tauri", "windows", "native-host.template.json");
  if (existsSync(tmpl)) {
    copyFileSync(tmpl, join(payloadStaging, "native-host.template.json"));
  }
  const regCmd = join(root, "native-host", "Register Browser Connection.cmd");
  if (existsSync(regCmd)) {
    copyFileSync(regCmd, join(payloadStaging, "Register Browser Connection.cmd"));
  }

  for (const name of ["signalfield.chromium.json","signalfield.mozilla.json"]) {
    copyFileSync(join(root,"src-tauri","windows",name),join(payloadStaging,name));
  }
  const iconPng = join(installerAssets, "icon.png");
  if (existsSync(iconPng)) {
    copyFileSync(iconPng, join(payloadStaging, "icon.png"));
  }

  const extSrc = join(root, "extension");
  if (existsSync(extSrc)) {
    stageExtension(join(payloadStaging, "browser-extension"), false);
    stageExtension(join(payloadStaging, "browser-extension-firefox"), true);
  }

  rmSync(payloadZip, { force: true });
  // Use .NET System.IO.Compression.ZipFile cleanly (no PowerShell Write-Progress console buffer error)
  const psCmd = [
    "Add-Type -AssemblyName System.IO.Compression.FileSystem;",
    `[System.IO.Compression.ZipFile]::CreateFromDirectory('${payloadStaging}', '${payloadZip}', [System.IO.Compression.CompressionLevel]::Optimal, $false);`,
  ].join(" ");
  execFileSync("powershell", ["-NoProfile", "-Command", psCmd], {
    stdio: "inherit",
    windowsHide: true,
  });
  if (!existsSync(payloadZip)) {
    throw new Error(`Failed creating payload archive at ${payloadZip}`);
  }
  rmSync(payloadStaging, { recursive: true, force: true });
  syncOutputs(stagedExe, nativeHostStaged, extSrc, tmpl, regCmd);
}

function buildInstallerBinary() {
  const cargoTarget = process.env.CARGO_TARGET_DIR
    ? resolve(process.env.CARGO_TARGET_DIR)
    : join(root, "target", "windows-installer");

  const args = [
    "build",
    "--release",
    "--manifest-path",
    join(root, "installer", "Cargo.toml"),
    "--target-dir",
    cargoTarget,
  ];
  const res = spawnSync("cargo", args, {
    stdio: "inherit",
    windowsHide: true,
    env: sanitizedRustEnv(),
  });
  if (res.status !== 0) {
    process.exit(res.status ?? 1);
  }

  const built = join(cargoTarget, "release", "icefield-setup.exe");
  mkdirSync(outputsDir, { recursive: true });
  const finalExe = join(outputsDir, "IceField-Setup.exe");
  copyFileSync(built, finalExe);
  console.log("Built main exe:", join(outputsDir, "IceField.exe"));
  console.log("Built sole installer:", finalExe);
}

buildPayloadZip();
buildInstallerBinary();
