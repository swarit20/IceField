import test from "node:test";
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { readdirSync, readFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
const dir = new URL("../src-tauri/migrations/", import.meta.url);
const migration = readdirSync(dir)
  .filter((p) => p.endsWith(".sql"))
  .sort()
  .map((p) => readFileSync(new URL(p, dir), "utf8"))
  .join("\n");

function fixture(t, path = ":memory:") {
  const db = new DatabaseSync(path);
  db.exec("PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL;");
  db.exec(migration);
  db.exec(`INSERT INTO downloads(id,source_url,display_name,destination_path,part_path,total_bytes,created_ms,updated_ms)
  VALUES (1,'https://example.test/file','file','out/file','out/file.part',1000,0,0);`);
  t.after(() => db.close());
  return db;
}
test("fresh policy is off and references the single open period", (t) => {
  const db = fixture(t);
  assert.equal(db.prepare("SELECT enabled FROM quota_policy").get().enabled, 0);
  assert.throws(() =>
    db.exec("INSERT INTO usage_periods VALUES(2,'daily',1,NULL)"),
  );
  assert.throws(() => db.exec("UPDATE quota_policy SET warn_first=97"));
});
test("chunk ranges can be split atomically and never overlap", (t) => {
  const db = fixture(t);
  db.exec("INSERT INTO chunks VALUES(1,1,0,1000,313)");
  db.exec(
    "BEGIN; UPDATE chunks SET end_byte=700 WHERE id=1; INSERT INTO chunks VALUES(2,1,700,1000,700); COMMIT;",
  );
  assert.throws(() => db.exec("UPDATE chunks SET start_byte=699 WHERE id=2"));
  assert.throws(() => db.exec("INSERT INTO chunks VALUES(3,1,1000,1010,1000)"));
  assert.throws(() => db.exec("UPDATE chunks SET next_byte=701 WHERE id=1"));
  assert.throws(() => db.exec("UPDATE downloads SET total_bytes=600"));
});
test("usage persists after deleting a transfer and rejects duplicate checkpoints", (t) => {
  const db = fixture(t);
  db.exec("INSERT INTO usage_ledger VALUES(1,1,1,'task-1:1',313,1)");
  assert.throws(() =>
    db.exec("INSERT INTO usage_ledger VALUES(2,1,1,'task-1:1',313,2)"),
  );
  db.exec("DELETE FROM downloads");
  const row = db.prepare("SELECT bytes,download_id FROM usage_ledger").get();
  assert.equal(row.bytes, 313);
  assert.equal(row.download_id, null);
});
test("independent connection sees only committed offsets and byte charges", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "swiftfetch-schema-"));
  const path = join(dir, "test.sqlite3");
  const db = fixture(t, path);
  db.exec("INSERT INTO chunks VALUES(1,1,0,1000,0)");
  const reader = new DatabaseSync(path);
  const read = () =>
    reader
      .prepare(
        "SELECT next_byte,(SELECT COALESCE(SUM(bytes),0) FROM usage_ledger) AS used FROM chunks",
      )
      .get();
  try {
    db.exec(
      "BEGIN; UPDATE chunks SET next_byte=400; INSERT INTO usage_ledger VALUES(1,1,1,'task-1:1',400,1);",
    );
    assert.deepEqual({ ...read() }, { next_byte: 0, used: 0 });
    db.exec("COMMIT");
    assert.deepEqual({ ...read() }, { next_byte: 400, used: 400 });
    assert.equal(
      reader.prepare("PRAGMA integrity_check").get().integrity_check,
      "ok",
    );
  } finally {
    reader.close();
    t.after(() => rmSync(dir, { recursive: true, force: true }));
  }
});
