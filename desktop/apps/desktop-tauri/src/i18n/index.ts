import { createSignal } from "solid-js";
import { APP_NAME } from "../config/branding";
import { en } from "./en";
import { pl } from "./pl";
import { saidInPolish } from "./said";

export type Key = keyof typeof en;
type Plural = { one: string; few?: string; many?: string; other: string };
export type Catalogue = { [K in Key]: (typeof en)[K] extends string ? string : Required<Plural> };

export type Language = "en" | "pl";
export type LanguageChoice = "auto" | Language;

const STORAGE_KEY = "wbeam.language.v1";

export function systemLanguage(preferred: string = globalThis.navigator?.language ?? ""): Language {
  return /^pl\b/i.test(preferred) ? "pl" : "en";
}

function savedChoice(): LanguageChoice {
  try {
    const saved = globalThis.localStorage?.getItem(STORAGE_KEY);
    return saved === "en" || saved === "pl" ? saved : "auto";
  } catch {
    return "auto";
  }
}

const [choice, setChoice] = createSignal<LanguageChoice>(savedChoice());

export const languageChoice = choice;

export function language(): Language {
  const chosen = choice();
  return chosen === "auto" ? systemLanguage() : chosen;
}

export function setLanguage(next: LanguageChoice): void {
  setChoice(next);
  try {
    globalThis.localStorage?.setItem(STORAGE_KEY, next);
  } catch {
    // Without storage the choice lasts until the window closes.
  }
}

// `count` picks the plural form.
export function t(key: Key, params: Record<string, string | number> = {}): string {
  const lang = language();
  const entry: string | Plural = (lang === "pl" ? pl : en)[key];
  const text = typeof entry === "string"
    ? entry
    : entry[new Intl.PluralRules(lang).select(Number(params.count)) as keyof Plural] ?? entry.other;
  const values: Record<string, string | number> = { app: APP_NAME, ...params };
  return text.replace(/\{(\w+)\}/g, (placeholder, name: string) => String(values[name] ?? placeholder));
}

// A sentence of the service, also in the middle of a longer message.
function translated(message: string): string {
  if (language() !== "pl") return message;
  return saidInPolish.reduce((text, [english, polish]) => {
    const parts = english.split("{}").map((part) => part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
    return text.replace(new RegExp(parts.join("(.+?)")), (_, ...filled: string[]) => polish.replace("{}", () => filled[0]));
  }, message);
}

// The Rust side sends "@code" or "@code|detail", or a sentence of its own.
export function say(message: string): string {
  const match = /^@([a-z-]+)(?:\|([\s\S]*))?$/.exec(message);
  const key = match ? `native.${match[1]}` : "";
  return Object.prototype.hasOwnProperty.call(en, key) ? t(key as Key, { detail: match?.[2] ?? "" }).trim() : translated(message);
}
