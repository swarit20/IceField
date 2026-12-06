import os from "node:os";
import { join, resolve } from "node:path";

/**
 * Returns a child-process env with dynamic Cargo path remapping so compiled
 * binaries never embed local workspace or user home directory paths.
 */
export function sanitizedRustEnv(baseEnv = process.env) {
  const root = resolve(".");
  const home = resolve(os.homedir());
  const cargoHome = baseEnv.CARGO_HOME
    ? resolve(baseEnv.CARGO_HOME)
    : join(home, ".cargo");

  const flags = [
    `--remap-path-prefix=${root}=/build`,
    `--remap-path-prefix=${cargoHome}=/user/.cargo`,
    `--remap-path-prefix=${home}=/user`,
    "--remap-path-prefix=src-tauri=/build/src-tauri",
    "--remap-path-prefix=native-host=/build/native-host",
  ];
  if (process.platform === "win32") {
    flags.push("-C", "link-arg=/PDBALTPATH:%_PDB%");
  }

  const existing = baseEnv.CARGO_ENCODED_RUSTFLAGS
    ? baseEnv.CARGO_ENCODED_RUSTFLAGS.split("\x1f").filter(Boolean)
    : [];
  return {
    ...baseEnv,
    CARGO_ENCODED_RUSTFLAGS: [...existing, ...flags].join("\x1f"),
  };
}
