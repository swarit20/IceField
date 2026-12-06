import {execFileSync} from "node:child_process";
import {mkdirSync, mkdtempSync, renameSync, rmSync} from "node:fs";
import {join, resolve} from "node:path";
import assert from "node:assert/strict";
import {files, stageExtension} from "./extension-files.mjs";

mkdirSync("target", {recursive:true});
const temp = mkdtempSync(resolve("target", "store-extensions-"));
try {
  for (const [folder, name, firefox] of [
    ["ChromeWebStore-Submission","SignalField-Chrome-Edge",false],
    ["FirefoxAMO-Submission","SignalField-Firefox-Zen",true],
  ]) {
    stageExtension(temp, firefox, {stripKey: !firefox});
    const zip = join(temp, name + ".zip");
    const tar = (args) => execFileSync("tar", args, {encoding:"utf8",windowsHide:true});
    tar(["-acf",zip,"-C",temp,...files]);
    assert.deepEqual(tar(["-tf",zip]).trim().split(/\r?\n/).sort(), [...files].sort());
    const manifest = JSON.parse(tar(["-xOf",zip,"manifest.json"]));
    assert.equal(manifest.manifest_version,3);
    if (firefox) {
      assert.deepEqual(manifest.background,{scripts:["background.js"],persistent:false});
      assert.deepEqual(manifest.browser_specific_settings.gecko,{id:"signalfield@signalfield.app",strict_min_version:"140.0",data_collection_permissions:{required:["none"]}});
    } else {
      assert.deepEqual(manifest.background,{service_worker:"background.js"});
      assert.equal(manifest.key,undefined);
      assert.equal(manifest.browser_specific_settings,undefined);
    }
    const dir = resolve("outputs",folder);
    mkdirSync(dir,{recursive:true});
    const out = join(dir,name+".zip");
    renameSync(zip,out);
    console.log(out, "v"+manifest.version);
  }
} finally {
  rmSync(temp,{recursive:true,force:true});
}
