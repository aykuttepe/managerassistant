// Exercise the production React bundle with synthetic Tauri replies in a temporary browser profile.
// Run after npm run build. No model, desktop, network or API key is needed.
import { existsSync, mkdtempSync, readFileSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { spawnSync } from "node:child_process";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const browser = [
  process.env.TEST_BROWSER,
  "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
  "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
  "/usr/bin/chromium",
].find(p => p && existsSync(p));
if (!browser) throw Error("Set TEST_BROWSER to a Chrome or Edge executable.");
const dir = mkdtempSync(join(tmpdir(), "ma-ui-"));
const html = readFileSync("dist/index.html", "utf8");
const asset = suffix => readFileSync("dist" + html.match(new RegExp('(/assets/[^"]+\\.' + suffix + ')"'))[1], "utf8");

async function verify() {
  const $ = sel => document.querySelector(sel);
  const pause = (ms = 45) => new Promise(r => setTimeout(r, ms));
  const check = (ok, reason) => { if (!ok) throw Error(reason); };
  const click = async sel => {
    const b = $(sel);
    check(b && !b.disabled, "unavailable " + sel);
    b.click();
    await pause();
  };
  const set = async (selector, value) => {
    const el = $(selector);
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), "value").set.call(el, value);
    el.dispatchEvent(new Event(el.tagName === "INPUT" ? "input" : "change", { bubbles: true }));
    await pause();
  };
  const profile = { model: "", base_url: "http://127.0.0.1:1234/v1", key_env: "LOCAL_KEY", kind: "lm_studio" };
  const target = { hwnd: 42, pid: 32, selected: false, title: "Kurulum Hatası", process_name: "demo.exe" };
  let sent = 0, slow = false, aborted = 0;
  window.__TAURI_INTERNALS__ = { invoke: async (cmd, args) => {
    switch (cmd) {
      case "default_profiles": return [profile, { ...profile, model: "test-api", kind: "open_ai", has_key: true, base_url: "https://api.openai.com/v1" }];
      case "shortcut_label": return "Ctrl + Shift + Space";
      case "test_connection": return { reachable: true, models: ["google/gemma-4-e2b"], message: "Hazır", structured_output: null, latency_ms: 2 };
      case "list_windows": return [{...target}, { ...target, hwnd: 90, title: "Korumalı", blocked_reason: "Engelli" }];
      case "set_window_selected": target.selected = args.selected; return null;
      case "observe_window": return { ...target, id:"obs1", targets:[], window_title:target.title };
      case "preview_prompt": return "TEST ÖNİZLEME";
      case "cancel_task": aborted++; return "task1";
      case "propose_step":
        sent++;
        if (slow) await pause(280);
        return { latency_ms: 5032, raw: {}, usage: {}, rejections: [], step: { action:"extract", items:[
          { label:"hata_kodu", value:"0x80070643" }, {label:"açıklama", value:"Yükleme sırasında önemli bir hata oluştu."}
        ]}};
      default: throw Error(cmd);
    }
  }};
  try {
    await pause(200);
    check($(".composer") && !$(".app"), "first view");
    check($(".composer").scrollWidth <= $(".composer").clientWidth, "horizontal overflow");
    if (location.hash === "#bar") return;
    await click(".model");
    check($("datalist option")?.value === "google/gemma-4-e2b", "model list");
    await set("input[list]", "google/gemma-4-e2b");
    await click(".preferences .primary");
    await click(".source");
    check($(".choice:disabled"), "blocked window");
    await click(".choice");
    await set("form input", "Hata kodunu ve açıklamasını bul");
    await click(".send");
    check($(".answer")?.innerText.includes("0x80070643"), "extract");
    if (location.hash === "#result") return;
    slow = true;
    await click(".send");
    await click(".stopping");
    await pause(330);
    check(aborted === 1 && !$(".answer"), "cancelled result");
    slow = false;
    await click(".model");
    await set("select", "open_ai");
    await click(".preferences .primary");
    await click(".send");
    check($(".cloud-review") && sent === 2, "cloud consent");
    await click(".cloud-review .primary");
    check(sent === 3 && $(".answer"), "approved once");
    await click(".model");
    await click(".sheet .mode");
    check($(".app .targets"), "developer view");
    await click(".app .bar button");
    check($(".composer"), "return to bar");
    document.body.dataset.outcome = "passed";
  } catch (e) {
    document.body.dataset.outcome = String(e);
  }
}

try {
  const file = join(dir, "ui.html");
  writeFileSync(file, '<!doctype html><meta charset="utf-8"><style>' + asset("css") +
    '</style><div id="root"></div><script>(' + verify.toString() + ')()</script><script type="module">' +
    asset("js").replace(/<\/script/gi, "<\\/script") + '</script>');
  const mode = process.argv[2] || "test";
  const screenshot = mode === "bar" || mode === "result";
  const run = spawnSync(browser, [
    "--headless", "--no-first-run", "--disable-background-networking", "--disable-extensions",
    "--user-data-dir=" + join(dir, "profile"), "--virtual-time-budget=6500",
    "--window-size=640," + (mode === "bar" ? "132" : "472"),
    ...(screenshot ? ["--default-background-color=00000000", "--screenshot=" + process.argv[3]] : []),
    "--dump-dom", pathToFileURL(file).href + "#" + mode,
  ], { encoding:"utf8", windowsHide:true, timeout:30000, maxBuffer:4000000 });
  const result = run.stdout?.match(/<body[^>]*data-outcome="([^"]+)"/)?.[1];
  if (run.error || run.status || (!screenshot && result !== "passed") || (screenshot && result)) {
    console.error(run.status, run.stderr?.slice(-750), run.stdout?.match(/<body[^>]*>/)?.[0]);
    throw run.error ?? Error(result || "Browser test did not finish");
  }
  console.log(screenshot ? mode : "PASS: model, window policy, extraction, cancel, cloud consent, developer view");
} finally {
  rmSync(dir, { recursive: true, force: true, maxRetries: 3, retryDelay: 200 });
}
