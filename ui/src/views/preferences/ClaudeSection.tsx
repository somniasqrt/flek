import { createSignal, Show } from "solid-js";
import { api, type ClaudeInfo } from "../../api";
import { t } from "../../i18n/index";
import { Card, Row } from "./controls";
import type { PrefsContext } from "./context";

function Command(props: { text: string; ctx: PrefsContext }) {
  const [copied, setCopied] = createSignal(false);
  return (
    <div class="pref-path">
      <code>{props.text}</code>
      <button
        type="button"
        class="pref-button"
        onClick={() =>
          props.ctx.run(async () => {
            await navigator.clipboard.writeText(props.text);
            setCopied(true);
          })
        }
      >
        {copied() ? t("Copied") : t("Copy")}
      </button>
    </div>
  );
}

export default function ClaudeSection(props: {
  ctx: PrefsContext;
  info: ClaudeInfo;
  refresh: () => unknown;
}) {
  const [justConnected, setJustConnected] = createSignal(false);
  const note = () => {
    if (props.info.movable) return t("Move Flek to Applications first, then open it from there.");
    if (!props.info.installed) return t("Claude Desktop was not found on this computer.");
    if (justConnected()) return t("Connected. Quit Claude completely and open it again.");
    return t("Claude can search your local archive. Before sending a message it asks you in a separate window.");
  };
  const connect = () =>
    props.ctx.run(async () => {
      await api.connectClaude();
      setJustConnected(true);
      await props.refresh();
    });
  return (
    <>
      <Card>
        <Row label="Claude Desktop" description={note()}>
          <Show
            when={!props.info.connected}
            fallback={<span class="pref-pill">{t("Connected")}</span>}
          >
            <button
              type="button"
              class="pref-button"
              disabled={props.ctx.busy() || props.info.movable || !props.info.installed}
              onClick={connect}
            >
              {t("Connect")}
            </button>
          </Show>
        </Row>
      </Card>
      <p class="pref-note">{t("What Claude reads from the archive is sent to Anthropic.")}</p>
      <Show when={!props.info.movable}>
        <Card title={t("For the terminal")}>
          <Row
            stacked
            label={t("The flek command")}
            description={t("Run this once to use flek in any terminal. It asks for your Mac password.")}
          >
            <Command
              ctx={props.ctx}
              text={`sudo mkdir -p /usr/local/bin && sudo ln -sf "${props.info.cli}" /usr/local/bin/flek`}
            />
          </Row>
          <Row stacked label="Claude Code" description={t("Adds the same tools to Claude Code.")}>
            <Command
              ctx={props.ctx}
              text={`claude mcp add --scope user flek -- "${props.info.cli}" mcp`}
            />
          </Row>
        </Card>
      </Show>
    </>
  );
}
