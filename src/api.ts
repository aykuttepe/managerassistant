import { invoke } from "@tauri-apps/api/core";
import type {
  AppError,
  ConnectionReport,
  Observation,
  Profile,
  ProfileInfo,
  ProposalResult,
  TaskOutcome,
  WindowEntry,
} from "./types";

export const api = {
  previewPrompt: (observationId: string, goal: string) =>
    invoke<string>("preview_prompt", { observationId, goal }),
  shortcut: () => invoke<string | null>("shortcut_label"),
  stopShortcut: () => invoke<string | null>("stop_shortcut_label"),
  talkShortcut: () => invoke<string | null>("talk_shortcut_label"),
  runTask: (profile: Profile, goal: string, hwnd: number) =>
    invoke<TaskOutcome>("run_task", { profile, goal, hwnd }),
  resumeTask: (profile: Profile, instruction: string) =>
    invoke<TaskOutcome>("resume_task", { profile, instruction }),
  pauseTask: () => invoke<string | null>("pause_task"),
  defaultProfiles: () => invoke<ProfileInfo[]>("default_profiles"),
  listWindows: () => invoke<WindowEntry[]>("list_windows"),
  setWindowSelected: (hwnd: number, selected: boolean) =>
    invoke<void>("set_window_selected", { hwnd, selected }),
  observeWindow: (hwnd: number) => invoke<Observation>("observe_window", { hwnd }),
  testConnection: (profile: Profile) => invoke<ConnectionReport>("test_connection", { profile }),
  proposeStep: (profile: Profile, goal: string, observationId: string) =>
    invoke<ProposalResult>("propose_step", { profile, goal, observationId }),
  cancelTask: () => invoke<string | null>("cancel_task"),
};

export function errorText(e: unknown): string {
  if (e && typeof e === "object" && "message" in e) {
    const err = e as AppError;
    return err.kind ? `[${err.kind}] ${err.message}` : err.message;
  }
  return String(e);
}
