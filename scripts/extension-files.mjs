import {copyFileSync, mkdirSync, readFileSync, writeFileSync} from "node:fs";
import {join} from "node:path";

export const files = ["manifest.json", "background.js", "bypass.js", "popup.html", "popup.js", "popup.css", "icon32.png", "icon128.png"];

export function stageExtension(destination, firefox, {stripKey = false} = {}) {
  mkdirSync(destination, {recursive:true});
  for (const name of files) {
    const source = firefox && name === "manifest.json" ? "manifest.firefox.json" : name;
    const destPath = join(destination, name);
    if (!firefox && stripKey && name === "manifest.json") {
      const manifest = JSON.parse(readFileSync(join("extension", source), "utf8"));
      delete manifest.key;
      writeFileSync(destPath, JSON.stringify(manifest, null, 2) + "\n", "utf8");
    } else {
      copyFileSync(join("extension", source), destPath);
    }
  }
}
