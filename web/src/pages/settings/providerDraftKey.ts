export function providerDraftKey(main: { baseUrl: string; apiKey: string }, address?: string | null, key?: string | null) {
  if (key?.trim()) return key.trim();
  try {
    const target = new URL(address?.trim() || main.baseUrl);
    return ["http:", "https:"].includes(target.protocol) && target.origin === new URL(main.baseUrl).origin
      ? main.apiKey.trim() : "";
  } catch {
    return "";
  }
}
