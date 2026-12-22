import { createSignal, Match, Show, Switch } from "solid-js";
import { t, errorMessage } from "../i18n/index";
import T from "../i18n/T";
import { api, type Status } from "../api";
import { isMac } from "../platform";
import { signOut } from "../stores/session";

type Source = "desktop" | "browser";

function DesktopIcon() {
  return (
    <svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <rect x="3" y="4" width="18" height="12" rx="2" />
      <path d="M8 20h8M12 16v4" />
    </svg>
  );
}

function BrowserIcon() {
  return (
    <svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <circle cx="12" cy="12" r="9" />
      <path d="M3 12h18M12 3c2.5 2.6 3.7 5.6 3.7 9s-1.2 6.4-3.7 9c-2.5-2.6-3.7-5.6-3.7-9S9.5 5.6 12 3z" />
    </svg>
  );
}

function SourceChooser(props: { desktop: boolean; reason: string | null; onClear: () => void }) {
  const [source, setSource] = createSignal<Source>(props.desktop ? "desktop" : "browser");
  const [submitting, setSubmitting] = createSignal(false);
  const [error, setError] = createSignal<unknown>(null);
  const submit = async () => {
    if (submitting()) return;
    setSubmitting(true);
    setError(null);
    try {
      if (source() === "desktop") await api.importDesktop();
      else await api.signIn();
    } catch (e) {
      setError(e);
      setSubmitting(false);
    }
  };
  return (
    <form class="chooser" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
      <h2>{t("How do you use Slack?")}</h2>
      <p class="muted">
        {t("Flek signs in as you. The session stays in the system credential store, and the history stays on this computer.")}
      </p>
      <Show when={props.reason}>
        <p class="error" role="alert">{errorMessage(props.reason)}</p>
      </Show>
      <fieldset class="options">
        <legend class="sr-only">{t("Choose how Flek gets your session")}</legend>
        <label class="option" classList={{ selected: source() === "desktop", unavailable: !props.desktop }}>
          <input
            type="radio"
            name="session-source"
            value="desktop"
            checked={source() === "desktop"}
            disabled={!props.desktop || submitting()}
            onChange={() => setSource("desktop")}
          />
          <span class="option-icon"><DesktopIcon /></span>
          <span class="option-text">
            <strong>{t("Slack app on this computer")}</strong>
            <span class="muted">
              {props.desktop
                ? t("Takes the session from the app. Nothing to type.")
                : t("Not found on this computer.")}
            </span>
          </span>
          <Show when={props.desktop}>
            <span class="option-badge">{t("Found")}</span>
          </Show>
        </label>
        <label class="option" classList={{ selected: source() === "browser" }}>
          <input
            type="radio"
            name="session-source"
            value="browser"
            checked={source() === "browser"}
            disabled={submitting()}
            onChange={() => setSource("browser")}
          />
          <span class="option-icon"><BrowserIcon /></span>
          <span class="option-text">
            <strong>{t("Sign in with email")}</strong>
            <span class="muted">{t("Opens a separate Flek sign-in window. Flek cannot take a session from Chrome or Safari.")}</span>
            <span class="muted hint">{t("An email code works best.")}</span>
          </span>
        </label>
      </fieldset>
      <Show when={error()}>
        <p class="error" role="alert">{errorMessage(error())}</p>
      </Show>
      <button class="primary" type="submit" disabled={submitting()}>
        {t("Continue")}
      </button>
      <button class="link" type="button" disabled={submitting()} onClick={props.onClear}>
        {t("Clear saved session")}
      </button>
    </form>
  );
}

/// First launch and lost sessions: pick the session source, then sign in.
export default function Onboarding(props: { status: Status }) {
  const [confirmClear, setConfirmClear] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<unknown>(null);
  const cancelClear = () => setConfirmClear(false);
  const clearSession = async () => {
    if (busy()) return;
    setBusy(true);
    setError(null);
    try {
      await signOut();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
      cancelClear();
    }
  };
  return (
    <main class="onboarding" data-tauri-drag-region>
      <div class="card">
        <img class="logo" src="/icon.png" alt="" />
        <h1>Flek</h1>
        <Switch>
          <Match when={props.status.phase === "starting"}>
            <p class="muted">{t("Starting…")}</p>
          </Match>
          <Match when={props.status.phase === "importing"}>
            <p>{t("Taking your session from the Slack desktop app.")}</p>
            <Show when={isMac()}>
              <p class="muted">
                <T
                  k="macOS will ask to allow access to “Slack Safe Storage”. Choose <b>Always Allow</b>: Flek only reads the session cookie with it."
                  tags={{ b: (text) => <b>{text}</b> }}
                />
              </p>
            </Show>
            <div class="spinner" />
          </Match>
          <Match when={props.status.phase === "signing_in"}>
            <p>{t("Sign in to Slack in the window that just opened.")}</p>
            <p class="muted">
              {t(
                "Signing in with a code sent to your email works best. Flek takes over as soon as you are in.",
              )}
            </p>
            <div class="spinner" />
          </Match>
          <Match when={props.status.phase === "sign_in" && props.status}>
            {(s) => {
              const st = () => s() as Extract<Status, { phase: "sign_in" }>;
              return (
                <>
                  <Show when={!confirmClear()} fallback={
                    <div role="alertdialog" aria-modal="true" aria-label={t("Clear saved session?")}
                      class="clear-confirm"
                      onKeyDown={(e) => {
                        if (e.key === "Escape" && !busy()) {
                          e.stopPropagation();
                          cancelClear();
                        }
                      }}>
                      <p>{t("This removes saved sessions and message drafts from Flek. The local archive is kept.")}</p>
                      <Show when={error()}>
                        <p class="error" role="alert">{errorMessage(error())}</p>
                      </Show>
                      <button class="link" disabled={busy()} onClick={cancelClear}
                        ref={(el) => queueMicrotask(() => el.focus())}>
                        {t("Cancel")}
                      </button>
                      <button class="primary" disabled={busy()} onClick={clearSession}>
                        {t("Clear saved session")}
                      </button>
                    </div>
                  }>
                    <SourceChooser
                      desktop={st().desktop}
                      reason={st().reason}
                      onClear={() => setConfirmClear(true)}
                    />
                  </Show>
                </>
              );
            }}
          </Match>
        </Switch>
      </div>
    </main>
  );
}
