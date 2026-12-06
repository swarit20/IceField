import {copyFileSync, mkdirSync} from "node:fs";
import {join} from "node:path";

export const files = ["manifest.json", "background.js", "bypass.js", "popup.html", "popup.js", "popup.css", "icon32.png", "icon128.png"];

export function stageExtension(destination, firefox) {
  mkdirSync(destination, {recursive:true});
  for (const name of files) {
    const source = firefox && name === "manifest.json" ? "manifest.firefox.json" : name;
    copyFileSync(join("extension",source), join(destination,name));
  }
}
