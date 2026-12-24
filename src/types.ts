// Rust tarafındaki serde türlerinin aynası. Kimlikleri Rust üretir; arayüz yalnızca geri iletir.

export type ProviderKind = "lm_studio" | "open_ai" | "deep_seek";

export interface Profile {
  kind: ProviderKind;
  base_url: string;
  model: string;
  timeout_secs: number;
}

export interface ProfileInfo extends Profile {
  key_env: string;
  has_key: boolean;
  /** Otonom görev bu profille açık mı: yerel her zaman, bulut yalnızca test bayrağıyla (Rust karar verir). */
  autonomous: boolean;
}

export interface WindowEntry {
  hwnd: number;
  title: string;
  pid: number;
  process_name: string;
  elevated: boolean | null;
  selected: boolean;
  blocked_reason: string | null;
}

export interface Target {
  id: string;
  control_type: string;
  name: string;
  automation_id: string;
  value: string | null;
  text: string | null;
  depth: number;
  enabled: boolean;
}

export interface Observation {
  id: string;
  hwnd: number;
  pid: number;
  window_title: string;
  targets: Target[];
  truncated: boolean;
  redacted: number;
  elapsed_ms: number;
}

export interface ConnectionReport {
  reachable: boolean;
  models: string[];
  model_listed: boolean | null;
  structured_output: boolean | null;
  latency_ms: number;
  message: string;
}

export interface RawStep {
  action: string;
  items: { label: string; target_id: string; value: string }[];
  question: string | null;
  explanation: string;
}

export interface VerifiedItem {
  label: string;
  target_id: string;
  value: string;
  source_field: "name" | "value" | "text";
}

export type Step =
  | { action: "extract"; items: VerifiedItem[]; explanation: string }
  | { action: "ask_user"; question: string; explanation: string }
  | { action: "finish"; explanation: string };

export interface ProposalResult {
  task_id: string;
  observation_id: string;
  raw: RawStep;
  step: Step | null;
  rejections: string[];
  usage: { input_tokens: number | null; output_tokens: number | null; reasoning_chars: number | null };
  latency_ms: number;
}

export interface AppError {
  kind: string;
  message: string;
}

export interface TaskEvent {
  task_id: string;
  step: number;
  phase: "observe" | "think" | "act" | "rejected" | "resume";
  detail: string;
}

export interface TaskOutcome {
  task_id: string;
  /** paused: görev saklandı, resumeTask ile ek talimatla veya talimatsız sürdürülebilir. */
  status: "finished" | "asked" | "paused" | "stopped" | "failed";
  message: string;
  saved: { label: string; value: string }[];
  history: string[];
  steps: number;
  elapsed_ms: number;
}

/** Bas-konuş durumu. recording → transcribing → text | empty | error. */
export interface VoiceEvent {
  phase: "recording" | "transcribing" | "text" | "empty" | "error";
  text: string;
  /** Basış sırasında çalışan görev duraklatıldıysa (veya zaten duraklatılmışsa) kimliği. */
  interrupted_task: string | null;
}
