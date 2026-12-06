import { commands, type AppConfig_Serialize } from "../../bindings";
import { errorMessage } from "../../errors";
import { setPetExpression } from "./petSession";
import type { PetState } from "./usePetState";
import type { useLive2dBridge } from "./useLive2dBridge";
import type { usePetChat } from "./usePetChat";

export type Binding = AppConfig_Serialize["voiceCommands"]["bindings"][number];
export type CommandControls = Pick<ReturnType<typeof useLive2dBridge>, "zoomBy" | "resetZoom">
  & Pick<ReturnType<typeof usePetChat>, "chooseMode" | "peekScreen">;

export function usePetCommands(state: PetState, controls: CommandControls, endContinuous: () => void,
  applyMute: (muted: boolean, seq?: number | null) => void) {
  async function stopContinuous() {
    if (!state.capture.current.continuous) return;
    await commands.stopContinuousConversation();
    endContinuous();
  }

  return async function executeVoiceCommand(binding: Binding, spokenText: string) {
    const runtime = state.session.current;
    if (!runtime?.alive || state.capture.current.muted || state.studyMode) return;
    const { action } = binding;
    state.setTranscript("");
    state.setError("");
    state.setVoiceNotice(binding.label || spokenText);
    try {
      switch (action.kind) {
        case "mediaNext": case "mediaPrev": case "mediaPause": case "mediaPlay": case "mediaNowPlaying": {
          const result = await commands.executeSmtcCommand(action);
          if (runtime.alive) state.setVoiceNotice(result.message);
          return;
        }
        case "openVocab": case "openPattern": case "peekScreen":
          await stopContinuous();
          if (!runtime.alive || state.capture.current.muted) return;
          if (action.kind === "peekScreen") await controls.peekScreen(false);
          else controls.chooseMode(action.kind === "openVocab" ? "vocab" : "pattern");
          return;
        case "openSettings": await commands.openSettingsWindow(null); return;
        case "hideBubble":
          state.setVoiceNotice("");
          state.setAvatarError("");
          state.setReply(undefined);
          state.setScreenReply(undefined);
          state.setTouchReaction(undefined);
          return;
        case "zoomIn": await controls.zoomBy(1.15); return;
        case "zoomOut": await controls.zoomBy(0.87); return;
        case "resetZoom": await controls.resetZoom(); return;
        case "setExpression":
          setPetExpression(runtime, action.expression);
          state.setVoiceNotice(`表情：${action.expression}`);
          return;
        case "playMotion": {
          const names = runtime.avatar.getCapabilities?.().motionGroups ?? [];
          const lower = action.group.trim().toLowerCase();
          const matched = names.find(g => g.toLowerCase() === lower)
            ?? names.find(g => g.toLowerCase().includes(lower));
          if (matched) runtime.avatar.playMotion(matched);
          state.setVoiceNotice(matched ? `动作：${matched}` : `当前模型没有动作「${action.group}」`);
          return;
        }
        case "stopContinuous": await stopContinuous(); return;
        case "hardMute":
          applyMute(true);
          try {
            const status = await commands.setHardMute(true);
            applyMute(status.hardMuted, status.muteSeq);
          } catch (failure) {
            await commands.getMicStatus().then(s => applyMute(s.hardMuted, s.muteSeq)).catch(console.error);
            throw failure;
          }
          return;
      }
    } catch (failure) {
      if (runtime.alive) state.setError(errorMessage(failure));
    }
  };
}
