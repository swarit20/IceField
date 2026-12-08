import { sanitizedRustEnv } from "./rust-env.mjs";
import { spawnSync } from "node:child_process";
import { closeSync, openSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const cli = require.resolve("@tauri-apps/cli/tauri.js");
const rawArgs = process.argv.slice(2);
const skipInstaller = rawArgs.includes("--skip-installer");
const command = rawArgs.filter(a => a !== "--skip-installer");
const separator = command.indexOf("--", 1);
const options = separator < 0 ? command : command.slice(0, separator);
const shouldVersion = process.platform === "win32" &&
  command[0] === "build" &&
  !options.some(option => ["-h", "--help", "-V", "--version"].includes(option));

function run(args) {
  const result = spawnSync(process.execPath, [cli, ...args], {
    stdio: "inherit",
    env: sanitizedRustEnv(),
  });
  if (result.error) throw result.error;
  return result.status ?? 1;
}

function build() {
  const configFile = new URL("../src-tauri/tauri.conf.json", import.meta.url);
  const pendingFile = new URL("../src-tauri/tauri.conf.json.next", import.meta.url);
  // Reserve the version before reading it so concurrent builds cannot reuse it.
  closeSync(openSync(pendingFile, "wx"));
  try {
    const config = JSON.parse(readFileSync(configFile, "utf8"));
    const version = /^(\d+)\.(\d+)\.(\d+)$/.exec(config.version);
    if (!version) throw new Error("Expected a major.minor.patch version in tauri.conf.json");
    const next = `${version[1]}.${version[2]}.${Number(version[3]) + 1}`;
    writeFileSync(pendingFile, JSON.stringify({ ...config, version: next }, null, 2) + "\n");
    console.log(`Building SignalField v${next}`);
    const buildOptions = options.some(o => o === "--no-bundle" || o === "--bundles" || o === "-b")
      ? options
      : [...options, "--no-bundle"];
    const runnerArgs = separator < 0 ? [] : command.slice(separator);
    const status = run([...buildOptions, "--config", JSON.stringify({ version: next }), ...runnerArgs]);
    if (status === 0) {
      renameSync(pendingFile, configFile);
      if (process.platform === "win32" && !skipInstaller) {
        const inst = spawnSync(process.execPath, [fileURLToPath(new URL("./build-installer.mjs", import.meta.url))], {
          stdio: "inherit",
        });
        if (inst.error) throw inst.error;
        return inst.status ?? 1;
      }
    }
    return status;
  } finally {
    rmSync(pendingFile, { force: true });
  }
}

try {
  process.exitCode = shouldVersion ? build() : run(command);
} catch (error) {
  console.error(error.message);
  process.exitCode = 1;
}
