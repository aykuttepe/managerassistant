// TEST-ONLY bridge, runs on the HOST. Windows Sandbox cannot reach the host's loopback, so the
// sandbox side (sandbox/lmstudio-bridge.ps1) drops request files into a mapped folder and this
// script forwards them to LM Studio on 127.0.0.1:1234. Nothing listens on the network here.
// Files are deleted as soon as they are handled. Usage: node tools/lmstudio-bridge-host.mjs <dir>
import { mkdir, readdir, readFile, rename, unlink, writeFile } from "node:fs/promises";
import path from "node:path";

const dir = path.resolve(process.argv[2] ?? "sandbox/bridge");
const TARGET = "http://127.0.0.1:1234";
const ALLOWED = new Set(["GET /v1/models", "POST /v1/chat/completions"]);
const MAX_BODY = 1024 * 1024;
const TIMEOUT_MS = 300_000;
// LM Studio token stays on the host: read from the environment, added only to requests to
// TARGET, never written to the bridge folder or logged.
const TOKEN = process.env.LMSTUDIO_API_KEY?.trim() || null;

await mkdir(dir, { recursive: true });
console.log(`bridge: ${dir} -> ${TARGET} (token: ${TOKEN ? "set" : "not set"})`);

async function handle(file) {
  const work = path.join(dir, file.replace(/\.json$/, ".work"));
  try {
    await rename(path.join(dir, file), work);
  } catch {
    return; // already taken
  }
  let id = "unknown";
  let response;
  try {
    const req = JSON.parse(await readFile(work, "utf8"));
    id = String(req.id).replace(/[^a-zA-Z0-9-]/g, "");
    const key = `${req.method} ${req.path}`;
    if (!ALLOWED.has(key)) {
      response = { status: 403, body: JSON.stringify({ error: `bridge: ${key} not allowed` }) };
    } else if ((req.body ?? "").length > MAX_BODY) {
      response = { status: 413, body: JSON.stringify({ error: "bridge: body too large" }) };
    } else {
      const started = Date.now();
      const r = await fetch(TARGET + req.path, {
        method: req.method,
        headers: {
          "content-type": "application/json",
          ...(TOKEN ? { authorization: `Bearer ${TOKEN}` } : {}),
        },
        body: req.method === "POST" ? req.body : undefined,
        signal: AbortSignal.timeout(TIMEOUT_MS),
        redirect: "error",
      });
      response = { status: r.status, body: await r.text() };
      console.log(`${key} -> ${r.status} (${Date.now() - started} ms)`);
    }
  } catch (e) {
    response = { status: 502, body: JSON.stringify({ error: `bridge: ${e.message}` }) };
    console.log(`error: ${e.message}`);
  }
  const tmp = path.join(dir, `res-${id}.tmp`);
  await writeFile(tmp, JSON.stringify(response), "utf8");
  await rename(tmp, path.join(dir, `res-${id}.json`));
  await unlink(work).catch(() => {});
}

for (;;) {
  try {
    const files = (await readdir(dir)).filter((f) => /^req-[a-zA-Z0-9-]+\.json$/.test(f));
    await Promise.all(files.map(handle));
  } catch (e) {
    console.log(`scan error: ${e.message}`);
  }
  await new Promise((r) => setTimeout(r, 150));
}
