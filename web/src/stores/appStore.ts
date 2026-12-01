import { create } from "zustand";
import type { AppHealth, AppMode, ChatTurnResponse } from "../bindings";

interface AppStoreState {
  mode: AppMode;
  health: AppHealth | null;
  turns: ChatTurnResponse[];
  setMode: (mode: AppMode) => void;
  setHealth: (health: AppHealth) => void;
  appendTurn: (turn: ChatTurnResponse) => void;
}

export const useAppStore = create<AppStoreState>((set) => ({
  mode: "chat",
  health: null,
  turns: [],
  setMode: (mode) => set({ mode }),
  setHealth: (health) => set({ health }),
  appendTurn: (turn) => set((state) => ({ turns: [...state.turns, turn] })),
}));
