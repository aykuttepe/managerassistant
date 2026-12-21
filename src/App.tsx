import { useEffect, useRef, useState } from "react";
import { Answer, ChromeButtons, Icon, Mark, Panel, Tool } from "./Controls";
import { minimize, native, onSummon, onTaskEvent, onVoiceEvent, passThrough, setLayout } from "./desktop";
import { api, errorText } from "./api";
import type {
  ConnectionReport,
  Observation,
  ProfileInfo,
  ProposalResult,
  ProviderKind,
  TaskEvent,
  TaskOutcome,
  VoiceEvent,
  WindowEntry,
} from "./types";

const PROVIDER_LABEL: Record<ProviderKind, string> = {
  lm_studio: "LM Studio (yerel)",
  open_ai: "OpenAI API",
};

const DEFAULT_GOAL = "Hata kodunu ve açıklamasını bul";

const STATUS_LABEL: Record<TaskOutcome["status"], string> = {
  finished: "Görev tamamlandı",
  asked: "Asistanın sorusu var",
  stopped: "Görev durduruldu",
  failed: "Görev tamamlanamadı",
};

export default function App() {
  const [profiles, setProfiles] = useState<ProfileInfo[]>([]);
  const [kind, setKind] = useState<ProviderKind>("lm_studio");
  const [report, setReport] = useState<ConnectionReport | null>(null);
  const [windows, setWindows] = useState<WindowEntry[]>([]);
  const [observation, setObservation] = useState<Observation | null>(null);
  const [goal, setGoal] = useState("");
  const [proposal, setProposal] = useState<ProposalResult | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const [view, setView] = useState<"bar" | "windows" | "settings" | "result" | "preview" | "task" | "developer">("bar");
  const [events, setEvents] = useState<TaskEvent[]>([]);
  const [outcome, setOutcome] = useState<TaskOutcome | null>(null);
  const [stopKey, setStopKey] = useState<string | null>(null);
  const [chosen, setChosen] = useState<WindowEntry | null>(null);
  const [suggestion, setSuggestion] = useState<number | null>(null);
  const [shortcut, setShortcut] = useState<string | null>(null);
  const [talkKey, setTalkKey] = useState<string | null>(null);
  const [voice, setVoice] = useState<VoiceEvent | null>(null);
  const [models, setModels] = useState<string[]>([]);
  const [preview, setPreview] = useState<string | null>(null);
  const field = useRef<HTMLInputElement>(null);
  const revision = useRef(0);
  const active = useRef(false);
  const isDeveloper = view === "developer";
  const layout = isDeveloper ? "developer" : view !== "bar" || error ? "panel" : "bar";
  const profile = profiles.find(p => p.kind === kind);
  const local = kind === "lm_studio";
  const valid = chosen && windows.find(w => w.hwnd === chosen.hwnd && w.pid === chosen.pid && w.selected && !w.blocked_reason);

  useEffect(() => {
    let alive = true;
    api.defaultProfiles().then(list => { if (alive) setProfiles(list); })
      .catch(e => { if (alive) setError(errorText(e)); });
    api.shortcut().then(label => { if (alive) setShortcut(label); }).catch(() => {});
    api.stopShortcut().then(label => { if (alive) setStopKey(label); }).catch(() => {});
    api.talkShortcut().then(label => { if (alive) setTalkKey(label); }).catch(() => {});
    if (!native) return () => { alive = false; };
    const progress = onTaskEvent<TaskEvent>(e => {
      if (alive) setEvents(list => [...list.slice(-7), e]);
    });
    // Bas-konuş: tanınan metin komut çubuğuna yazılır, Enter ile görev başlar. Yanlış tanınmış
    // bir komut kendiliğinden otonom göreve dönüşmesin diye otomatik gönderilmez.
    const speech = onVoiceEvent<VoiceEvent>(e => {
      if (!alive) return;
      setVoice(e.phase === "recording" || e.phase === "transcribing" ? e : null);
      if (e.phase === "error") setError("Bas-konuş: " + e.text);
      if (e.phase === "text") {
        setGoal(e.text);
        setProposal(null);
        requestAnimationFrame(() => field.current?.focus());
      }
    });
    const listener = onSummon(hwnd => {
      if (!alive || active.current) return;
      setSuggestion(hwnd);
      setView(v => v === "preview" || v === "developer" ? v : "bar");
      requestAnimationFrame(() => field.current?.focus());
    });
    return () => {
      alive = false;
      void listener.then(remove => remove());
      void progress.then(remove => remove());
      void speech.then(remove => remove());
    };
  }, []);

  useEffect(() => {
    const content = document.querySelector(".sheet-inner");
    function resize() {
      // Include the sheet title bar and borders, without leaving a transparent click target.
      const height = content ? content.getBoundingClientRect().height + 50 : 0;
      void setLayout(layout, height).catch(e => setError("Pencere boyutlandırılamadı. " + errorText(e)));
    }
    resize();
    if (view === "bar") field.current?.focus();
    if (!content) return;
    const observer = new ResizeObserver(resize);
    observer.observe(content);
    return () => observer.disconnect();
  }, [layout, view, error]);

  function dismiss() {
    setError(null);
    setPreview(null);
    setView("bar");
    field.current?.focus();
  }

  function invalidateProfileResults() {
    setReport(null);
    setProposal(null);
    setPreview(null);
    setError(null);
  }

  function changeKind(next: ProviderKind) {
    setKind(next);
    setModels([]);
    invalidateProfileResults();
  }

  function updateProfile(patch: Partial<ProfileInfo>) {
    setProfiles(ps => ps.map(p => p.kind === kind ? { ...p, ...patch } : p));
    if (patch.base_url !== undefined) setModels([]);
    invalidateProfileResults();
  }

  // A cancelled request must never advance from reading to sending, or replace a newer result.
  async function run(label: string, work: (current: () => boolean) => Promise<void>) {
    if (active.current) return;
    active.current = true;
    const id = ++revision.current;
    const current = () => revision.current === id;
    setError(null);
    setBusy(label);
    try {
      await work(current);
    } catch (e) {
      if (current()) setError(errorText(e));
    } finally {
      if (current()) {
        active.current = false;
        setBusy(null);
      }
    }
  }

  function stop() {
    if (!active.current || busy === "Pencere seçiliyor") return;
    // Otonom görev durdurulunca Rust yine bir sonuç döner; o sonuç gösterilir.
    if (busy === "Görev çalışıyor") {
      void api.cancelTask().catch(e => setError(errorText(e)));
      return;
    }
    ++revision.current;
    active.current = false;
    setBusy(null);
    if (busy === "Yanıt bekleniyor") void api.cancelTask().catch(e => setError(errorText(e)));
  }

  useEffect(() => {
    function key(e: KeyboardEvent) {
      if (e.key !== "Escape" || e.repeat || e.isComposing) return;
      if (busy) stop();
      else if (preview && isDeveloper) setPreview(null);
      else if (view !== "bar" || error) dismiss();
      else minimize();
    }
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  });

  function applyList(list: WindowEntry[]) {
    setWindows(list);
    if (chosen && !list.some(w => w.hwnd === chosen.hwnd && w.pid === chosen.pid && w.selected && !w.blocked_reason)) {
      setChosen(null);
    }
    if (observation && !list.some(w => w.hwnd === observation.hwnd && w.pid === observation.pid && w.selected && !w.blocked_reason)) {
      setObservation(null);
      setProposal(null);
      setPreview(null);
    }
  }

  function refreshWindows() {
    return run("Pencereler aranıyor", async current => {
      const list = await api.listWindows();
      if (current()) applyList(list);
    });
  }

  function openWindows() {
    setView("windows");
    setPreview(null);
    void refreshWindows();
  }

  function openSettings() {
    setError(null);
    setView("settings");
    setPreview(null);
    if (profile && local && !profile.model && !models.length) void testConnection();
  }

  function toggleWindow(w: WindowEntry, pick = false) {
    return run("Pencere seçiliyor", async () => {
      const select = pick || !w.selected;
      if (select !== w.selected) await api.setWindowSelected(w.hwnd, select);
      if (pick && valid && valid.hwnd !== w.hwnd) await api.setWindowSelected(valid.hwnd, false);
      setWindows(ws => ws.map(x => {
        if (x.hwnd === w.hwnd) return { ...x, selected: select };
        if (pick && valid && valid.hwnd === x.hwnd) return { ...x, selected: false };
        return x;
      }));
      if (select || chosen?.hwnd === w.hwnd) setChosen(select ? w : null);
      setObservation(null);
      setProposal(null);
      setPreview(null);
      if (pick) dismiss();
    });
  }

  function observe(w: WindowEntry) {
    return run("Pencere okunuyor", async current => {
      const obs = await api.observeWindow(w.hwnd);
      if (!current()) return;
      setChosen(w);
      setObservation(obs);
      setProposal(null);
      setPreview(null);
    });
  }

  function testConnection() {
    if (!profile) return;
    setReport(null);
    return run("Bağlantı sınanıyor", async current => {
      const result = await api.testConnection(profile);
      if (!current()) return;
      setModels(result.models);
      setReport(result);
    });
  }

  function submit(fromDeveloper = false, approved = false) {
    if (active.current || !profile || !goal.trim()) return;
    if (!profile.model.trim()) return openSettings();
    if (!fromDeveloper && !approved && !valid) return openWindows();
    if (approved && !preview) return;
    if (!fromDeveloper) setView("bar");
    setProposal(null);
    setPreview(null);
    return run("Pencere okunuyor", async current => {
      let obs = observation;
      if (!approved && !fromDeveloper && valid) {
        const list = await api.listWindows();
        if (!current()) return;
        applyList(list);
        if (!list.some(w => w.hwnd === valid.hwnd && w.pid === valid.pid && w.selected && !w.blocked_reason))
          throw new Error("Seçtiğin pencere artık kullanılamıyor. Yeniden seç.");
        obs = await api.observeWindow(valid.hwnd);
        if (!current()) return;
        setObservation(obs);
      }
      if (!obs) throw new Error("Önce bir pencere seç.");
      if (!local && !approved) {
        const text = await api.previewPrompt(obs.id, goal);
        if (!current()) return;
        setPreview(text);
        if (!fromDeveloper) setView("preview");
        return;
      }
      setBusy("Yanıt bekleniyor");
      const result = await api.proposeStep(profile, goal, obs.id);
      if (!current()) return;
      setProposal(result);
      if (!fromDeveloper) setView("result");
    });
  }

  // Yerel modelde komut otonom görev olarak çalışır. Bulutta ekran her adımda dışarı gideceği
  // için şimdilik önizlemeli tek adımlık okuma akışı kullanılır.
  function runAgent() {
    if (active.current || !profile || !goal.trim()) return;
    if (!local) return submit();
    if (!profile.model.trim()) return openSettings();
    if (!valid) return openWindows();
    setProposal(null);
    setOutcome(null);
    setEvents([]);
    setView("task");
    return run("Pencere okunuyor", async current => {
      const list = await api.listWindows();
      if (!current()) return;
      applyList(list);
      if (!list.some(w => w.hwnd === valid.hwnd && w.pid === valid.pid && w.selected && !w.blocked_reason))
        throw new Error("Seçtiğin pencere artık kullanılamıyor. Yeniden seç.");
      setBusy("Görev çalışıyor");
      await passThrough(true);
      try {
        const result = await api.runTask(profile, goal, valid.hwnd);
        if (!current()) return;
        setOutcome(result);
      } finally {
        await passThrough(false).catch(() => {});
      }
    });
  }

  const highlighted = new Set(
    proposal?.step?.action === "extract" ? proposal.step.items.map((i) => i.target_id) : [],
  );
  const sorted = [...windows].sort((a, b) => Number(b.hwnd === suggestion) - Number(a.hwnd === suggestion));
  const cloudPreview = preview && <div className="cloud-review">
    <p>Komutun ve aşağıdaki pencere metni OpenAI’a gönderilecek.</p>
    <pre>{preview}</pre>
    <div className="row"><button onClick={() => isDeveloper ? setPreview(null) : dismiss()}>Vazgeç</button>
      <button className="primary" onClick={() => submit(isDeveloper, true)}>OpenAI’a gönder</button></div>
  </div>;

  const profileForm = <fieldset className="profile-form" disabled={!!busy || !!preview}>
          <label>
            Sağlayıcı
            <select
              value={kind}
              disabled={!!busy}
              onChange={(e) => changeKind(e.target.value as ProviderKind)}
            >
              {profiles.map((p) => (
                <option key={p.kind} value={p.kind}>
                  {PROVIDER_LABEL[p.kind]}
                </option>
              ))}
            </select>
          </label>
          {profile && (
            <>
              <label>
                Temel adres
                <input
                  value={profile.base_url}
                  onChange={(e) => updateProfile({ base_url: e.target.value })}
                />
              </label>
              <label>
                Model
                <input list="known-models" value={profile.model}
                  placeholder="Listeden seç veya model kimliğini yaz"
                  onChange={e => updateProfile({ model: e.target.value })} />
                <datalist id="known-models">{models.map(m => <option value={m} key={m}/>)}</datalist>
              </label>
              <p className="hint">
                Anahtar: <code>{profile.key_env}</code> ortam değişkeni{" "}
                {profile.has_key ? "tanımlı" : "tanımlı değil"}
                {profile.kind === "lm_studio" && " (isteğe bağlı)"}. Değer arayüze gönderilmez.
              </p>
              <button onClick={testConnection} disabled={!!busy}>
                {profile.model ? "Bağlantıyı sına" : "Modelleri listele"}
              </button>
              {report && (
                <ul className="report">
                  <li>Erişim: {report.reachable ? "var" : "yok"}</li>
                  <li>Listelenen model: {report.models.length}</li>
                  <li>
                    Model listede:{" "}
                    {report.model_listed === null ? "—" : report.model_listed ? "evet" : "hayır"}
                  </li>
                  <li>
                    Şemalı çıktı:{" "}
                    {report.structured_output === null
                      ? "sınanmadı"
                      : report.structured_output
                        ? "geçti"
                        : "başarısız"}
                  </li>
                  <li>Süre: {report.latency_ms} ms</li>
                  <li>{report.message}</li>
                </ul>
              )}
            </>
          )}

    </fieldset>;

  if (!isDeveloper) return <main className="dock">
    {error && view !== "settings" && view !== "windows" ?
      <Panel title="İşlem tamamlanamadı" dismiss={dismiss}>
        <p role="alert" className="fault">{error}</p>
        <button onClick={openSettings}>Model ayarları</button>
      </Panel> :
      view === "settings" ? <Panel title="Ayarlar" dismiss={dismiss} tools={
        <button className="mode" onClick={() => { setView("developer"); void refreshWindows(); }} disabled={!!busy}>
          <Icon name="code" /> Geliştirici modu
        </button>
      }>
        <div className="preferences">
          {profileForm}
          {error && <p className="fault" role="alert">{error}</p>}
          <div className="pref-line">
            <span>Göster / küçült　<kbd>{shortcut ?? "Görev çubuğu"}</kbd>
              {talkKey && <>　Bas-konuş　<kbd>{talkKey}</kbd></>}</span>
            <button className="primary" disabled={!!busy} onClick={dismiss}>Tamam</button>
          </div>
        </div>
      </Panel> :
      view === "windows" ? <Panel title="Hangi pencereye bakayım?" dismiss={dismiss}
        tools={<Tool title="Listeyi yenile" icon="refresh" disabled={!!busy} onClick={refreshWindows} />}>
        {error && <p className="fault" role="alert">{error}</p>}
        {!busy && !sorted.length && !error && <p>Görünür pencere bulunamadı. Bir uygulama açıp listeyi yenile.</p>}
        {sorted.map(w => <button key={w.hwnd} className="choice" disabled={!!w.blocked_reason || !!busy}
          title={w.blocked_reason ?? w.title} onClick={() => toggleWindow(w, true)}>
          <Icon name={w.blocked_reason ? "lock" : "screen"} size={19} />
          <span><b>{w.title}</b><small>{w.process_name} {w.blocked_reason ? "· Erişim yok" : w.hwnd === suggestion ? "· Son aktif pencere" : ""}</small></span>
          {w.hwnd === valid?.hwnd && <Icon name="check" />}
        </button>)}
        {valid && <button className="forget" disabled={!!busy} onClick={() => toggleWindow(valid)}>Pencere seçimini kaldır</button>}
      </Panel> :
      view === "preview" ? <Panel title="Paylaşım önizlemesi" dismiss={dismiss}>{cloudPreview}</Panel> :
      view === "task" ? <Panel title={outcome ? STATUS_LABEL[outcome.status] : "Görev çalışıyor"} dismiss={dismiss}
        tools={outcome && <span className="timing">{outcome.steps} adım · {(outcome.elapsed_ms / 1000).toLocaleString("tr-TR", {maximumFractionDigits: 1})} sn</span>}>
        {!outcome && <p>Durdurmak için <kbd>{stopKey ?? "Esc"}</kbd>, fareyi oynatmak veya bir tuşa basmak yeterli.</p>}
        <ol className="task-log">
          {(outcome && !events.length ? outcome.history.map((detail, i) => ({ step: i + 1, phase: "act", detail })) : events)
            .map((e, i) => <li key={i} className={e.phase}><b>{e.step}</b> {e.detail}</li>)}
        </ol>
        {outcome && <p className={outcome.status === "failed" ? "fault" : ""} role="status">{outcome.message}</p>}
        {outcome && outcome.saved.length > 0 && <dl className="answer">{outcome.saved.map((s, i) =>
          <div key={i}><dt>{s.label.replaceAll("_", " ")}</dt><dd>{s.value}</dd></div>)}</dl>}
      </Panel> :
      view === "result" && proposal ? <Panel title={proposal.step ? "Yanıt" : "Yanıt doğrulanamadı"} dismiss={dismiss}
        tools={<span className="timing">{(proposal.latency_ms / 1000).toLocaleString("tr-TR", {maximumFractionDigits: 2})} sn</span>}>
        <Answer result={proposal} />
        {observation?.truncated && <p>Pencerenin yalnızca bir bölümü okunabildi.</p>}
      </Panel> : null}
    <div className="composer">
      <div className="grip" data-tauri-drag-region title={shortcut || "Taşımak için sürükle"} />
      <form onSubmit={e => { e.preventDefault(); if (!preview) void runAgent(); }}>
        <Mark active={!!busy} />
        <input aria-label="Komut" ref={field} value={goal} autoComplete="off" spellCheck={false}
          placeholder={(local ? "Ne yapayım?" : "Pencerede neyi bulayım?") + (talkKey ? ` · Konuşmak için ${talkKey} basılı tut` : "")} disabled={!!busy || !!preview}
          onChange={e => { setGoal(e.target.value); setProposal(null); if (view === "result") dismiss(); }} />
        {busy ? <button type="button" className="send stopping" aria-label="Durdur" title="Durdur (Esc)"
          disabled={busy === "Pencere seçiliyor"} onClick={stop}><Icon name="stop" size={20}/></button> :
          <button className="send" type="submit" aria-label="Gönder" title="Gönder (Enter)"
            disabled={!goal.trim() || !!preview || !profile}><Icon name="up" size={21}/></button>}
      </form>
      <footer>
        <button className="mini source" title={valid?.title ?? "Pencere seç"} disabled={!!busy}
          onClick={() => view === "windows" ? dismiss() : openWindows()}>
          <Icon name="screen" /><span>{valid?.title ?? "Pencere seç"}</span><Icon name="down" size={12}/></button>
        <button className="mini model" title={profile?.model || PROVIDER_LABEL[kind]} disabled={!!busy}
          onClick={() => view === "settings" ? dismiss() : openSettings()}>
          <Icon name={local ? "chip" : "cloud"}/><span>{local ? profile?.model?.split("/").pop() || "LM Studio" : "OpenAI · Bulut"}</span><Icon name="down" size={12}/></button>
        <div className="grow" data-tauri-drag-region />
        <span className="status" role="status" title={local && stopKey ? `Acil durdurma: ${stopKey}` : undefined}>
          {voice?.phase === "recording" ? <><Icon name="mic" size={14}/>Dinleniyor…</> :
            voice?.phase === "transcribing" ? "Ses çözülüyor…" :
            busy || (local ? <>Otonom{stopKey && <> · <kbd>{stopKey}</kbd></>}</> : <><Icon name="read" size={14}/>Salt okunur</>)}</span>
        <Tool title="Ayarlar" icon="settings" disabled={!!busy} onClick={() => view === "settings" ? dismiss() : openSettings()} />
        <ChromeButtons />
      </footer>
    </div>
  </main>;

  return (
    <div className="app">
      <header className="bar" data-tauri-drag-region>
        <button type="button" disabled={!!busy} onClick={dismiss}>← Komut çubuğu</button>
        <strong>Geliştirici modu</strong>
        <span className="pill">{profile ? PROVIDER_LABEL[profile.kind] : "—"}</span>
        <span className="pill">{profile?.model || "model seçilmedi"}</span>
        <span className="pill">
          {windows.filter((w) => w.selected).length} pencere izinli
        </span>
        <span className="pill muted">Salt okunur · eylem uygulanmaz</span>
        <span className="spacer" data-tauri-drag-region />
        {busy && <span className="busy">{busy}…</span>}
        <button className="danger" onClick={stop} disabled={!busy || busy === "Pencere seçiliyor"}>
          Durdur
        </button>
        <ChromeButtons />
      </header>

      {error && <div className="error">{error}</div>}

      <main className="grid">
        <section className="panel">
          <h2>Model profili</h2>
          {profileForm}
        </section>

        <section className="panel">
          <div className="row">
            <h2>Pencereler</h2>
            <button onClick={refreshWindows} disabled={!!busy}>
              Yenile
            </button>
          </div>
          <ul className="windows">
            {windows.map((w) => (
              <li key={w.hwnd} className={w.selected ? "selected" : ""}>
                <label title={w.blocked_reason ?? undefined}>
                  <input
                    type="checkbox"
                    checked={w.selected}
                    disabled={!!w.blocked_reason || !!busy}
                    onChange={() => toggleWindow(w)}
                  />
                  <span className="title">{w.title}</span>
                </label>
                <span className="meta">
                  {w.process_name || "?"} · pid {w.pid}
                  {w.blocked_reason && " · erişim engellendi"}
                </span>
                {w.selected && (
                  <button onClick={() => observe(w)} disabled={!!busy}>
                    Oku
                  </button>
                )}
              </li>
            ))}
          </ul>
        </section>

        <section className="panel wide">
          <h2>Gözlem</h2>
          {!observation && <p className="hint">İzin verilen bir pencereyi okuyun.</p>}
          {observation && (
            <>
              <p className="hint">
                <code>{observation.id}</code> · {observation.window_title} ·{" "}
                {observation.targets.length} hedef · {observation.elapsed_ms} ms
                {observation.redacted > 0 && ` · ${observation.redacted} parola alanı çıkarıldı`}
                {observation.truncated && " · sınıra takıldı"}
              </p>
              <div className="targets">
                <table>
                  <thead>
                    <tr>
                      <th>Kimlik</th>
                      <th>Tür</th>
                      <th>Ad</th>
                      <th>Değer / metin</th>
                    </tr>
                  </thead>
                  <tbody>
                    {observation.targets.map((t) => (
                      <tr key={t.id} className={highlighted.has(t.id) ? "hit" : ""}>
                        <td>
                          <code>{t.id}</code>
                        </td>
                        <td>{t.control_type}</td>
                        <td>{t.name}</td>
                        <td className="pre">{t.value ?? t.text ?? ""}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>

              <label>
                Amaç
                <input value={goal} placeholder={DEFAULT_GOAL} disabled={!!busy || !!preview} onChange={(e) => { setGoal(e.target.value); setProposal(null); }} />
              </label>
              <button onClick={() => submit(true)} disabled={!!busy || !profile?.model || !goal.trim() || !!preview}>
                Öneri al
              </button>
            </>
          )}

          {cloudPreview}
          {proposal && <ProposalView p={proposal} />}
        </section>
      </main>
    </div>
  );
}

function ProposalView({ p }: { p: ProposalResult }) {
  return (
    <div className={`proposal ${p.step ? "ok" : "rejected"}`}>
      <div className="row">
        <h3>{p.step ? "Doğrulanmış öneri" : "Öneri reddedildi"}</h3>
        <span className="hint">
          <code>{p.task_id}</code> · {p.latency_ms} ms
          {p.usage.input_tokens != null &&
            ` · ${p.usage.input_tokens}/${p.usage.output_tokens ?? "?"} token`}
        </span>
      </div>
      {p.step?.action === "extract" && (
        <ul>
          {p.step.items.map((i) => (
            <li key={i.label + i.target_id}>
              <strong>{i.label}</strong>: <code>{i.value}</code> ({i.target_id}.{i.source_field})
            </li>
          ))}
        </ul>
      )}
      {p.step?.action === "ask_user" && <p>Soru: {p.step.question}</p>}
      {p.step?.action === "finish" && <p>Model görevi bitirmek istiyor.</p>}
      {p.rejections.length > 0 && (
        <ul className="rejections">
          {p.rejections.map((r) => (
            <li key={r}>{r}</li>
          ))}
        </ul>
      )}
      <p className="hint">Gerekçe: {p.raw.explanation}</p>
      <details>
        <summary>Ham model çıktısı</summary>
        <pre>{JSON.stringify(p.raw, null, 2)}</pre>
      </details>
    </div>
  );
}


