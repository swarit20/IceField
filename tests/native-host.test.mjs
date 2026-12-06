// Run after building the host and bridge_fixture. The fixture cannot open desktop windows.
import test from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { tmpdir, endianness } from "node:os";
import fs from "node:fs";
import path from "node:path";
const chromium = ["chrome-extension://odomcleifglpabckcoimdofackljkcne/"];
const chromiumDev = ["chrome-extension://egdgdmmkgijbibhhambdgobibmifihnn/"];
const firefox = [
  "/example/native-host.json",
  "signalfield@signalfield.app",
  "--parent-window=0",
];
const win = process.platform === "win32",
  ext = win ? ".exe" : "",
  little = endianness() === "LE";
function frame(req) {
  const body = Buffer.from(JSON.stringify(req));
  const prefix = Buffer.alloc(4);
  prefix[little ? "writeUInt32LE" : "writeUInt32BE"](body.length);
  return Buffer.concat([prefix, body]);
}
function exchange(host, args, packet, profile, disconnectAfterReply = false, verifyReply = () => {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(host, args, {
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
      env: { ...process.env, SWIFTFETCH_DATA_DIR: profile },
    });
    let buf = Buffer.alloc(0);
    const statuses = [];
    child.stdout.on("data", (c) => {
      try {
        buf = Buffer.concat([buf,c]);
        while (buf.length >= 4) {
          const n = buf[little ? "readUInt32LE" : "readUInt32BE"]();
          assert(n > 0 && n <= 65536);
          if (buf.length < n+4) break;
          const reply = JSON.parse(buf.subarray(4,4+n));
          assert.equal(reply.version,1);
          assert.equal(reply.ok,reply.status !== "unavailable");
          if (!reply.ok) assert(reply.error?.length);
          statuses.push(reply.status);
          verifyReply(reply, (ack) => child.stdin.write(frame(ack)));
          buf = buf.subarray(n+4);
          if (disconnectAfterReply) child.stdin.end();
        }
      } catch(e) { child.kill(); reject(e); }
    });
    child.stderr.resume();
    child.on("error", reject);
    child.stdin.on("error", () => {});
    child.stdin.write(packet);
    const timer = setTimeout(() => {
      child.kill();
      reject(Error("Host timeout"));
    }, 46000);
    child.on("close", (code) => {
      clearTimeout(timer);
      try {
        assert.equal(buf.length,0,"Incomplete native message");
        resolve({ code, statuses });
      } catch (e) {
        reject(e);
      }
    });
  });
}
test("native framing, cold wake, warm reuse, decisions and invalid messages", async () => {
  const target = path.resolve(process.env.CARGO_TARGET_DIR || "target");
  const hostSrc =
    process.env.SWIFTFETCH_TEST_HOST ||
    path.join(target, "debug", "swiftfetch-native-host" + ext);
  const fixture = path.join(target, "debug/examples", "bridge_fixture" + ext);
  const root = fs.mkdtempSync(path.join(tmpdir(), "swiftfetch-test-"));
  // Keep a short, private socket address on Unix.
  const profile = path.join(root, "p");
  fs.mkdirSync(profile, { mode: 0o700 });
  const pid = path.join(profile, "fixture.pid");
  const host = path.join(root, "swiftfetch-native-host" + ext);
  fs.copyFileSync(hostSrc, host);
  fs.copyFileSync(
    fixture,
    path.join(root, win ? "SwiftFetch-Ice.exe" : "swiftfetch-ice"),
  );
  const ping = frame({ version: 1, action: "ping" });
  const offer = (filename, action = "download") =>
    frame({
      version: 1,
      action,
      offer: {
        url: "https://test.invalid/build",
        size: 2147483665,
        filename,
        mime: "application/zip",
        agent: "Fixture",
        referrer: "",
      },
    });
  try {
    assert.deepEqual(await exchange(host, chromium, ping, profile), {
      code: 0,
      statuses: ["installed"],
    });
    assert.deepEqual(await exchange(host, chromiumDev, ping, profile), {
      code: 0,
      statuses: ["installed"],
    });
    assert.deepEqual((await exchange(host, firefox, ping, profile)).statuses, [
      "installed",
    ]);
    assert(!fs.existsSync(pid));
    assert.equal(
      (await exchange(host, ["chrome-extension://unknown/"], ping, profile))
        .code,
      2,
    );
    assert.deepEqual(
      (
        await exchange(
          host,
          chromium,
          Buffer.from([255, 255, 255, 255]),
          profile,
        )
      ).statuses,
      ["unavailable"],
    );
    assert.deepEqual(
      (await exchange(host, chromium, offer("../bad.zip"), profile)).statuses,
      ["unavailable"],
    );
    assert(!fs.existsSync(pid));
    const cold = await Promise.all([
      exchange(host, chromium, offer("first.zip", "intercept"), profile,false,reply=>assert.ok(reply.ok,reply.error)),
      exchange(host, chromium, offer("second.zip", "intercept"), profile),
    ]);
    assert.deepEqual(
      cold.map((r) => r.statuses),
      [["opened"], ["opened"]],
    );
    assert.equal(
      fs.readFileSync(path.join(profile, "launches"), "utf8").trim().split("\n")
        .length,
      1,
    );
    assert.deepEqual(
      (await exchange(host, chromium, offer("queue.zip"), profile)).statuses,
      ["presented", "claimed"],
    );
    const owner = fs.readFileSync(pid, "utf8");
    const warm = await Promise.all([
      exchange(host, firefox, offer("cancel.zip"), profile),
      exchange(host, chromium, offer("browser.zip"), profile),
    ]);
    assert.deepEqual(
      warm.map((r) => r.statuses),
      [
        ["presented", "cancelled"],
        ["presented", "browser"],
      ],
    );
    assert.equal(fs.readFileSync(pid, "utf8"), owner);
    let attempts = 0;
    const session = await exchange(host,chromium,offer("session.zip","capture"),profile,false,(reply,ack) => {
      if (reply.status !== "browser") return;
      attempts++;
      ack(attempts === 1 ? {version:1,status:"unavailable",ok:false,error:"Download failed"} :
        {version:1,status:"claimed",ok:true});
    });
    assert.deepEqual(session.statuses,["ready","browser","browser","claimed"]);
    const abandoned = await exchange(
      host,
      chromium,
      offer("hold.zip"),
      profile,
      true,
    );
    assert.deepEqual(abandoned.statuses, ["presented"]);
    const offline = path.join(root, "offline");
    fs.mkdirSync(offline,{mode:0o700});
    fs.writeFileSync(path.join(offline,"exit-before-listen"),"");
    const failed = await exchange(host, chromium, offer("offline.zip","intercept"), offline, false, reply => {
      assert.equal(reply.ok,false);
      assert.match(reply.error,/within 5 seconds/);
    });
    assert.deepEqual(failed.statuses,["unavailable"]);
  } finally {
    if (fs.existsSync(pid)) {
      try {
        process.kill(Number(fs.readFileSync(pid, "utf8")));
      } catch {}
    }
    await new Promise((r) => setTimeout(r, 150));
    assert.equal(path.dirname(root), tmpdir());
    assert(path.basename(root).startsWith("swiftfetch-test-"));
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 3 });
  }
});
