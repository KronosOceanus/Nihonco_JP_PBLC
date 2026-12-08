import { commands } from "../bindings";

export type WakeStatus = Awaited<ReturnType<typeof commands.getWakeStatus>>;
export type WakeHit = { sessionGen: number; seq: number; language: string; label: string; hasContinuation: boolean; chimeEnabled: boolean };
const reasons: Record<string, string> = {
  micModeNotAlwaysOn: "已暂停，请在语音输入中将麦克风设为常开",
  bluetoothDowngraded: "已暂停，蓝牙麦克风已自动降级为按需开启",
  hardMuted: "已彻底闭麦，解除闭麦后可恢复",
  exclusiveMode: "已暂停，当前操作正在占用语音通道",
  modelMissing: "请安装运行库与所选模型，并启用至少一个词条",
  micUnavailable: "请检查系统默认麦克风",
  engineUnavailable: "唤醒模型未能加载，请检查资源安装",
  disabled: "语音唤醒已关闭",
};
export function wakeStatusText(status?: WakeStatus) {
  if (!status) return "正在读取唤醒状态";
  return status.standbyActive ? "语音唤醒待命中" : reasons[status.pauseReason ?? ""] ?? "正在准备唤醒模型";
}
