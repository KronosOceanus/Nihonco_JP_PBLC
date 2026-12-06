import { useState } from "react";
import type { AppConfig_Serialize, OnboardingProfile } from "../../bindings";
import { fieldStyle, primaryButton } from "./PathPicker";
import { AssetDownloadControls, type VoiceAssets } from "./VoiceAssets";
import {
  getOnboardingAssets, initialAppliedOnboarding, onboardingSelectionMatchesApplied, type HeavyAsrChoice, type LightAsrChoice, type OnboardingAsrChoice,
} from "./onboardingModel";
import { useSettingsNav } from "./settingsNav";

const button = `${fieldStyle} cursor-pointer bg-white disabled:opacity-40`;

export function OnboardingWizard({ config, resources, saving, status, onApply, onFinish, onCollapse, onFillApiKey }: {
  config: AppConfig_Serialize;
  resources: VoiceAssets;
  saving: boolean;
  status: string;
  onApply: (profile: OnboardingProfile, asrChoice?: OnboardingAsrChoice) => Promise<boolean>;
  onFinish: (status: "completed" | "skipped") => void;
  onCollapse: () => void;
  onFillApiKey: () => void;
}) {
  const navigate = useSettingsNav();
  const [profile, setProfile] = useState<OnboardingProfile>(config.onboarding.selectedProfile ?? "lightweight");
  const [lightAsr, setLightAsr] = useState<LightAsrChoice>(
    config.asr.providerMode === "localWhisper" && config.asr.modelId === "ggml-small-q5_1" ? "whisperSmall" : "reazonInt8",
  );
  const [heavyAsr, setHeavyAsr] = useState<HeavyAsrChoice>(
    config.asr.providerMode === "localWhisper" && config.asr.modelId === "ggml-large-v3-turbo-q5_0" ? "whisperLargeTurbo" : "reazonFp32",
  );
  const asrChoice = profile === "lightweight" ? lightAsr : profile === "heavy" ? heavyAsr : undefined;
  const [applied, setApplied] = useState<{ profile: OnboardingProfile; asrChoice?: OnboardingAsrChoice } | null>(
    () => initialAppliedOnboarding(config),
  );
  const appliedMatches = onboardingSelectionMatchesApplied(profile, asrChoice, applied);
  const { missing, installed } = getOnboardingAssets(profile, asrChoice, resources.assets);

  async function applySelection() {
    if (await onApply(profile, asrChoice)) setApplied({ profile, asrChoice });
  }

  function cardClass(value: OnboardingProfile) {
    const selection = profile === value ? "border-teal-700 ring-1 ring-teal-700" : "border-slate-200";
    return `space-y-2 rounded-lg border bg-white p-3 ${selection}`;
  }

  return <section id="onboarding" tabIndex={-1} aria-labelledby="onboarding-heading"
    className="space-y-4 rounded-xl border border-teal-200 bg-teal-50 p-4 text-sm outline-none">
    <header className="flex flex-wrap items-center justify-between gap-2">
      <h3 id="onboarding-heading" className="text-base font-semibold text-teal-950">新手引导</h3>
      <button type="button" className={button} onClick={onCollapse}>收起引导</button>
    </header>

    <fieldset className="grid gap-3" disabled={saving}>
      <legend className="mb-2 font-medium text-teal-950">选择语音方案</legend>
      <div className={cardClass("cloud")}>
        <label className="flex w-fit cursor-pointer items-center gap-2 font-semibold">
          <input type="radio" name="onboarding-profile" checked={profile === "cloud"} onChange={() => setProfile("cloud")} />
          纯云端
        </label>
        <p className="text-slate-700">磁盘约 0 MB · 内存几乎零增量 · 需联网与云端额度</p>
        <p className="text-slate-600">填写对话模型 API Key 后，默认可在主对话、云端配音和云端识别中共用。</p>
      </div>
      <div className={cardClass("lightweight")}>
        <label className="flex w-fit cursor-pointer items-center gap-2 font-semibold">
          <input type="radio" name="onboarding-profile" checked={profile === "lightweight"} onChange={() => setProfile("lightweight")} />
          轻量版（推荐）
        </label>
        <p className="text-slate-700">磁盘约 350–400 MB · 内存占用低 · 1 分钟内开聊</p>
        <fieldset className="space-y-1.5 border-t border-slate-200 pt-2">
          <legend className="pr-2 text-slate-600">语音识别</legend>
          <label className="flex w-fit cursor-pointer items-center gap-2">
            <input type="radio" name="onboarding-light-asr" checked={lightAsr === "reazonInt8"}
              onChange={() => { setProfile("lightweight"); setLightAsr("reazonInt8"); }} />
            纯日语极速 · ReazonSpeech int8 约 160 MB
          </label>
          <label className="flex w-fit cursor-pointer items-center gap-2">
            <input type="radio" name="onboarding-light-asr" checked={lightAsr === "whisperSmall"}
              onChange={() => { setProfile("lightweight"); setLightAsr("whisperSmall"); }} />
            中文与双语 · Whisper small 约 190 MB
          </label>
        </fieldset>
      </div>
      <div className={cardClass("heavy")}>
        <label className="flex w-fit cursor-pointer items-center gap-2 font-semibold">
          <input type="radio" name="onboarding-profile" checked={profile === "heavy"} onChange={() => setProfile("heavy")} />
          重量版 · 高品质本地配音与识别
        </label>
        <ul className="space-y-1.5 rounded-lg border border-amber-300 bg-amber-50 p-3 text-amber-950">
          <li><strong>磁盘预留约 3.8–4.0 GB</strong>。AivisSpeech 引擎和首次下载的声线约 3.0 GB，ASR 约 0.6 GB。可选 NVIDIA CUDA 加速另需约 2.6 GB。</li>
          <li><strong>内存约 2.2–2.6 GB</strong>（AivisSpeech 常驻），启用 GPU 加速另占约 <strong>1.2 GB 显存</strong>。</li>
          <li><strong>首次启动约 2–5 分钟</strong>。AivisSpeech 需联网自动下载约 1.2 GB 的默认声线，之后启动约十余秒。</li>
          <li>启用 Whisper 显卡识别时，首次开口需编译加速组件（<strong>10–45 秒</strong>），之后识别约 <strong>0.2 秒</strong>。</li>
          <li className="font-semibold">8 GB 内存或轻薄本推荐改选轻量版或纯云端。</li>
        </ul>
        <fieldset className="space-y-1.5 border-t border-slate-200 pt-2">
          <legend className="pr-2 text-slate-600">语音识别</legend>
          <label className="flex w-fit cursor-pointer items-center gap-2">
            <input type="radio" name="onboarding-heavy-asr" checked={heavyAsr === "reazonFp32"}
              onChange={() => { setProfile("heavy"); setHeavyAsr("reazonFp32"); }} />
            纯日语极速 · ReazonSpeech fp32 约 615 MB
          </label>
          <label className="flex w-fit cursor-pointer items-center gap-2">
            <input type="radio" name="onboarding-heavy-asr" checked={heavyAsr === "whisperLargeTurbo"}
              onChange={() => { setProfile("heavy"); setHeavyAsr("whisperLargeTurbo"); }} />
            中日全能 · Whisper large-v3-turbo 约 574 MB
          </label>
        </fieldset>
      </div>
    </fieldset>
    <button type="button" className={primaryButton} disabled={saving} onClick={() => void applySelection()}>应用此方案</button>

    <div className="space-y-2 border-t border-teal-200 pt-3">
      <h4 className="font-semibold text-teal-950">准备清单</h4>
      <ul className="divide-y divide-slate-200 rounded-lg border border-slate-200 bg-white px-3">
        <li className="flex flex-wrap items-center justify-between gap-2 py-2">
          <span>对话模型 API Key</span>
          {config.llm.apiKey.trim() ? <span className="text-teal-800">✓ 已配置</span>
            : <button type="button" className={button} onClick={onFillApiKey}>去填写 API Key</button>}
        </li>
        {profile === "heavy" && <li className="flex flex-wrap items-center justify-between gap-2 py-2">
          <span>AivisSpeech Engine</span>
          {config.tts.aivis.engineDir?.trim() ? <div className="flex flex-wrap items-center gap-2">
            <span className="text-teal-800">✓ 已关联引擎</span>
            {config.tts.mode === "externalHttp" && !config.tts.aivis.autoStart
              && <button type="button" className={button} onClick={() => navigate("voice-tts")}>前往语音设置启动引擎</button>}
          </div> : <button type="button" className={button}
            onClick={() => navigate("aivis-resources")}>前往资源中心下载或选择目录</button>}
        </li>}
        {missing.map((item) => <li key={item.id} className="space-y-1 py-2">
          <p>{item.name}</p>
          <AssetDownloadControls item={item} resources={resources} />
        </li>)}
        {installed.map((item) => <li key={item.id} className="space-y-1 py-2">
          <div className="flex flex-wrap justify-between gap-2">
            <span>{item.name}</span>
            <span className="text-teal-800">✓ 已安装</span>
          </div>
          {resources.downloads[item.id]?.failed && <AssetDownloadControls item={item} resources={resources} />}
        </li>)}
      </ul>
      {profile !== "cloud" && !resources.assetsScanned && <p role="status" className="text-slate-700">{resources.scanStatus}</p>}
    </div>

    <footer className="flex flex-wrap items-center gap-2 border-t border-teal-200 pt-3">
      <button type="button" className={primaryButton} disabled={saving || !appliedMatches}
        onClick={() => onFinish("completed")}>完成并收起引导</button>
      {!appliedMatches && <p className="text-amber-900">请先应用当前所选方案；切换方案或识别选项后需要重新应用。</p>}
      <button type="button" className={button} disabled={saving} onClick={() => onFinish("skipped")}>暂不需要，跳过</button>
      <p role="status" className="text-slate-700">{status}</p>
    </footer>
  </section>;
}
