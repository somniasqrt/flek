import { For, Show } from "solid-js";
import { t, plural } from "../i18n/index";
import type { Message } from "../api";
import { openProfile } from "../stores/profile";
import Avatar from "./Avatar";
import { author, timeLabel } from "./MessageRow";

const SHOWN = 2;
const FACES = 4;

// A run of "has joined the channel" messages as one row: a few faces, the
// first names and a count; expanding lists everyone with their time. The
// timeline owns the open state, because virtual rows unmount while scrolling.
export default function JoinRun(props: { joins: Message[]; open: boolean; onToggle: () => void }) {
  const first = () => props.joins[0];
  const last = () => props.joins[props.joins.length - 1];
  const names = () => props.joins.slice(0, SHOWN).map(author).join(", ");
  const rest = () => props.joins.length - SHOWN;
  return (
    <article class="msg join-run" data-ts={first().ts} data-last={last().ts} tabIndex={0}>
      <div class="gutter">
        <div class="join-faces">
          <For each={props.joins.slice(0, FACES)}>
            {(m) => <Avatar id={m.user_id} name={author(m)} size={18} />}
          </For>
        </div>
      </div>
      <div class="body">
        <button class="join-summary" type="button" aria-expanded={props.open} onClick={props.onToggle}>
          <span>
            {rest() > 0
              ? t("{names} and {others} joined the channel", { names: names(), others: plural("others", rest()) })
              : t("{names} joined the channel", { names: names() })}
          </span>
          <time class="muted">
            {timeLabel(first().ts)}
            <Show when={first().ts !== last().ts}>–{timeLabel(last().ts)}</Show>
          </time>
        </button>
        <Show when={props.open}>
          <ul class="join-list">
            <For each={props.joins}>
              {(m) => (
                <li>
                  <button
                    class="author-button"
                    type="button"
                    disabled={!m.user_id}
                    onClick={() => m.user_id && openProfile(m.user_id)}
                  >
                    <Avatar id={m.user_id} name={author(m)} size={20} />
                    <span>{author(m)}</span>
                  </button>
                  <time class="muted">{timeLabel(m.ts)}</time>
                </li>
              )}
            </For>
          </ul>
        </Show>
      </div>
    </article>
  );
}
