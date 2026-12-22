import { createSignal } from "solid-js";
import { en, type Key } from "./en.ts";
import { uk } from "./uk.ts";

export type Locale = "en" | "uk";
export type Language = "system" | Locale;
export type Params = Record<string, string | number>;
export type { Key } from "./en.ts";
const [language, setLanguageSignal] = createSignal<Language>("system");
const [clock, setClock] = createSignal<boolean | null>(null);
export { setClock };

export function resolveLocale(preference: Language, system: string): Locale {
  return preference === "system"
    ? system.toLowerCase().startsWith("uk")
      ? "uk"
      : "en"
    : preference;
}

export function locale(): string {
  const system = typeof navigator === "undefined" ? "en" : navigator.language;
  const resolved = resolveLocale(language(), system);
  // Preserve a matching region, including its calendar/clock conventions.
  return system.toLowerCase().startsWith(resolved) ? system : resolved;
}

export function setLanguage(value: Language) {
  setLanguageSignal(value);
  if (typeof document !== "undefined") document.documentElement.lang = locale();
}

export function clock24(): boolean {
  return (
    clock() ?? !new Intl.DateTimeFormat(locale(), { hour: "numeric" }).resolvedOptions().hour12
  );
}

export function interpolate(text: string, params: Params = {}): string {
  return text.replace(/\{(\w+)\}/g, (match, key: string) => String(params[key] ?? match));
}

export function translate(lang: string, key: Key, params?: Params): string {
  return interpolate((lang.startsWith("uk") ? uk : en)[key], params);
}

export function t(key: Key, params?: Params): string {
  return translate(locale(), key, params);
}

export type PluralKey =
  | "members"
  | "replies"
  | "results"
  | "minutesShort"
  | "hoursShort"
  | "pixels"
  | "mentions"
  | "unread"
  | "others";
export function plural(key: PluralKey, n: number, lang: string = locale()): string {
  const rule = new Intl.PluralRules(lang).select(n);
  const form = rule === "one" || rule === "few" || rule === "many" ? rule : "other";
  return translate(lang, `${key}.${form}`, { n });
}

// Never expose an arbitrary Rust/network error as UI copy. Preserve only an API
// error code (not user content, paths, session values, or an English error body).
export function errorMessage(error: unknown): string {
  const raw = String(error);
  if (raw === "token_revoked" || raw === "invalid_auth") return t("Your Slack session has ended. Sign in again to continue.");
  if (raw === "manual_token_invalid") return t("Enter an xoxc-… session token.");
  if (raw === "manual_cookie_invalid") return t("Enter an xoxd-… cookie value or a d=… cookie string.");
  if (raw === "keychain: manual_session_save_failed") return t("Could not save the session in the system credential store. Check access permissions and retry.");
  if (raw === "Slack API error: invalid_auth") return t("Slack rejected this session. Copy fresh values from the same signed-in workspace and retry.");
  if (raw === "Slack API error: manual_validation_failed") return t("Could not validate the session. Check your connection and retry with fresh values.");
  if (raw === "claude_move_app") return t("Move Flek to Applications first, then open it from there.");
  if (raw === "claude_not_installed") return t("Claude Desktop was not found on this computer.");
  if (raw === "claude_config_unreadable") return t("Flek could not read Claude's settings file, so it was left unchanged.");
  if (raw === "claude_config_write") return t("Could not save Claude's settings file.");
  const code = raw.match(
    /^(?:Slack API error: )?([a-z]+(?:_[a-z0-9]+)+)(?: \(needed scope: [a-z:,]+\))?$/,
  )?.[1];
  if (raw === "operation forbidden") return t("You can only edit or delete your own messages.");
  if (code === "message_not_found" || raw === "Message is not stored in this workspace") return t("This message is no longer available.");
  if (["cant_update_message", "cant_delete_message", "edit_window_closed"].includes(code ?? "")) return t("The workspace does not allow this message to be changed.");
  if (code === "name_taken") return t("A channel with this name already exists.");
  if (code === "invalid_name_required") return t("Enter a channel name");
  if (code === "invalid_name_maxlength") return t("Channel names can have at most 80 characters");
  if (code?.startsWith("invalid_name")) return t("Use letters, numbers, hyphens and underscores");
  if (code === "restricted_action") {
    return t("You do not have permission to create or join this channel.");
  }
  if (code === "no_channel" || code === "channel_not_found") {
    return t("This channel is no longer available.");
  }
  return code ? t("Something went wrong ({code})", { code }) : t("Something went wrong");
}
