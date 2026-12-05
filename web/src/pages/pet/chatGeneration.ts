// The core assigns generations under its history lock. Decimal strings preserve u64 across IPC.
export const CHAT_CLEARED_EVENT = "chat-history-cleared";
export class ChatGeneration {
  current = "0";

  observe(next: string, invalidate: () => void): boolean {
    if (typeof next !== "string" || !/^(0|[1-9]\d{0,19})$/.test(next)) return false;
    if (next === this.current) return true;
    const value = BigInt(next);
    if (value > 0xffffffffffffffffn || value < BigInt(this.current)) return false;
    this.current = next;
    invalidate();
    return true;
  }
}

// Native microphone commands share one recorder, including across a React remount.
export class MicCommandQueue {
  private tail: Promise<void> = Promise.resolve();

  run<T>(work: () => Promise<T>): Promise<T> {
    const next = this.tail.then(work);
    this.tail = next.then(() => undefined, () => undefined);
    return next;
  }
}
