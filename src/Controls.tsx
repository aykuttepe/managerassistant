import type { ReactNode } from "react";
import { closeApp, minimize } from "./desktop";
import type { ProposalResult } from "./types";

const paths = {
  up: "M12 20V4m-7 7 7-7 7 7",
  down: "m6 9 6 6 6-6",
  close: "M6 6l12 12M18 6 6 18",
  minimize: "M5 12h14",
  stop: "M6 6h12v12H6z",
  mic: "M12 3a3 3 0 0 1 3 3v6a3 3 0 0 1-6 0V6a3 3 0 0 1 3-3M5 11a7 7 0 0 0 14 0M12 18v3",
  screen: "M4 4h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2M9 21h6m-3-3v3",
  settings: "M3 6h4m4 0h10M3 18h10m4 0h4M3 12h10m4 0h4M11 6a2 2 0 1 1-4 0 2 2 0 0 1 4 0M17 12a2 2 0 1 1-4 0 2 2 0 0 1 4 0M17 18a2 2 0 1 1-4 0 2 2 0 0 1 4 0",
  refresh: "M20 5v6h-6m6 0a8 8 0 1 0-1.5 6",
  code: "m7 7-5 5 5 5m10-10 5 5-5 5m-3-14-4 18",
  lock: "M7 10V7a5 5 0 0 1 10 0v3M5 10h14v11H5zM12 14v3",
  check: "m4 12 5 5L20 6",
  cloud: "M7 18a5 5 0 0 1-.6-10A6.5 6.5 0 0 1 19 10a4 4 0 0 1-1 8H7z",
  chip: "M5 5h14v14H5zM9 9h6v6H9zM9 2v3m6-3v3M9 19v3m6-3v3M2 9h3m-3 6h3m14-6h3m-3 6h3",
  read: "M2 12Q12-3 22 12 12 27 2 12ZM15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0",
  back: "m11 5-7 7 7 7m-7-7h16",
};
export function Icon({ name, size = 16 }: { name: keyof typeof paths; size?: number }) {
  return <svg width={size} height={size} viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor"
    strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round"><path d={paths[name]} /></svg>;
}

export function Tool({ title, icon, onClick, disabled }: {
  title: string; icon: keyof typeof paths; onClick: () => void; disabled?: boolean;
}) {
  return <button type="button" className="tool" disabled={disabled} aria-label={title} title={title} onClick={onClick}>
    <Icon name={icon} size={17} />
  </button>;
}

export function ChromeButtons() {
  return <><Tool title="Küçült" icon="minimize" onClick={minimize} />
    <Tool title="Uygulamayı kapat" icon="close" onClick={closeApp} /></>;
}

export function Mark({ active }: { active: boolean }) {
  return <div className={active ? "mark active" : "mark"} data-tauri-drag-region title="ManagerAssistant · Taşımak için sürükle">
    <svg width="42" height="42" viewBox="0 0 42 42" aria-hidden="true">
      <defs><linearGradient id="ribbon" x1="0" y1="0" x2="1" y2=".7">
        <stop stopColor="#8bfff2"/><stop offset=".55" stopColor="#86bcff"/><stop offset="1" stopColor="#bb9cff"/>
      </linearGradient></defs>
      <g fill="none" stroke="url(#ribbon)" strokeWidth="1.45">
        {Array.from({length: 8}, (_, i) => <ellipse key={i} cx="21" cy="21" rx="18" ry="9.6" transform={`rotate(${22.5*i+10} 21 21)`} />)}
      </g>
    </svg>
  </div>;
}

export function Panel({ title, tools, children, dismiss }: {
  title: string; tools?: ReactNode; children: ReactNode; dismiss: () => void;
}) {
  return <section className="sheet" aria-label={title}>
    <header data-tauri-drag-region><h2>{title}</h2><div className="grow" data-tauri-drag-region />
      {tools}<Tool title="Paneli kapat" icon="close" onClick={dismiss} />
    </header>
    <div className="sheet-body"><div className="sheet-inner">{children}</div></div>
  </section>;
}

export function Answer({ result }: { result: ProposalResult }) {
  const step = result.step;
  if (!step) return <p role="alert">{result.rejections.join(" ") || "Yanıt doğrulanamadı."}</p>;
  if (step.action === "ask_user") return <p>{step.question}</p>;
  if (step.action === "finish") return <p>{step.explanation || "İnceleme tamamlandı."}</p>;
  return <dl className="answer">{step.items.map((item, i) =>
    <div key={i}><dt>{item.label.replaceAll("_"," ")}</dt><dd>{item.value}</dd></div>
  )}</dl>;
}
