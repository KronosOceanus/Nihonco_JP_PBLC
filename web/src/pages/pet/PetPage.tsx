import { useEffect } from "react";
import { commands } from "../../bindings";
import { useAppStore } from "../../stores/appStore";

export function PetPage() {
  const health = useAppStore((s) => s.health);
  const setHealth = useAppStore((s) => s.setHealth);

  useEffect(() => {
    commands
      .getAppHealth()
      .then((res) => {
        setHealth(res);
      })
      .catch(() => {
        // Ignore when previewed outside Tauri runtime.
      });
  }, [setHealth]);

  return (
    <main className="w-full h-full flex flex-col items-center justify-end p-4 text-slate-900">
      <div className="rounded-2xl bg-white/90 backdrop-blur px-4 py-3 shadow-lg border border-slate-200 text-xs space-y-1">
        <div className="font-semibold text-sm">Nihonco V2 Pet (M0 Scaffold)</div>
        <div>
          ASR: {health ? `${health.asr.kind} (${health.asr.deviceName})` : "connecting..."}
        </div>
        <div>TTS: {health ? health.ttsEngineId : "connecting..."}</div>
        <button
          type="button"
          className="mt-1 px-2.5 py-1 rounded-lg bg-slate-900 text-white hover:bg-slate-700 cursor-pointer"
          onClick={() => void commands.openSettingsWindow()}
        >
          打开设置
        </button>
      </div>
    </main>
  );
}
