import {stageExtension} from "./extension-files.mjs";
import { sanitizedRustEnv } from "./rust-env.mjs";
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { resolve, join } from "node:path";
if (process.platform === "win32") {
  const target = resolve(process.env.CARGO_TARGET_DIR || "target");
  const result = spawnSync("cargo", ["build", "--release", "-p", "swiftfetch-native-host", "--target-dir", target], {
    stdio: "inherit",
    windowsHide: true,
    env: sanitizedRustEnv(),
  });
  if (result.status !== 0) process.exit(result.status ?? 1);
  const dest = "src-tauri/windows/generated";
  const firefox = join(dest, "browser-extension-firefox");
  stageExtension(firefox,true);
  mkdirSync(dest, { recursive:true });
  copyFileSync(join(target, "release/swiftfetch-native-host.exe"), join(dest, "swiftfetch-native-host.exe"));
}
