import { createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { t } from "../../i18n/index";
import {
  attachmentError,
  draftAttachments,
  removeAttachment,
  retryUpload,
  type Attachment,
} from "../../stores/uploads";
import {
  isPreviewableImage,
  uploadDisplayName,
  uploadExtension,
  uploadPercent,
} from "../../models/upload-model";
import { Document } from "../icons";

export function uploadErrorText(error: string | undefined): string {
  if (error === "upload_empty") return t("Empty files cannot be uploaded.");
  if (error === "upload_too_large") return t("Files must be 100 MiB or smaller.");
  if (error === "upload_bad_name") return t("This filename cannot be uploaded.");
  if (error === "upload_queue_full") return t("Attach up to 10 files at a time.");
  return t("Upload failed. Check your connection and retry.");
}

function AttachmentTile(props: { entry: Attachment }) {
  const [failedUrl, setFailedUrl] = createSignal<string | null>(null);
  const previewUrl = createMemo(() => {
    const file = props.entry.file;
    if (!isPreviewableImage(file)) return null;
    const url = URL.createObjectURL(file);
    onCleanup(() => URL.revokeObjectURL(url));
    return url;
  });
  const name = () => uploadDisplayName(props.entry.file.name);
  const ext = () => uploadExtension(props.entry.file.name);
  const showImage = () => {
    const url = previewUrl();
    return !!url && failedUrl() !== url;
  };
  const sending = () => props.entry.state === "sending";
  const statusText = () =>
    props.entry.progress?.stage === "completing" || props.entry.progress?.stage === "syncing"
      ? t("Confirming upload…")
      : t("Uploading file");
  const removeDisabled = () =>
    sending() &&
    (props.entry.progress?.stage === "completing" || props.entry.progress?.stage === "syncing");

  return (
    <div
      class="compose-attachment"
      classList={{ failed: props.entry.state === "failed" }}
      aria-busy={sending()}
    >
      <Show
        when={showImage()}
        fallback={
          <div class="compose-attachment-card" title={name()}>
            <span class="compose-attachment-icon" aria-hidden="true">
              <Document size={20} />
            </span>
            <span class="compose-attachment-meta">
              <span class="compose-attachment-name">{name()}</span>
              <span class="compose-attachment-sub">
                {sending() ? statusText() : ext() || t("File")}
              </span>
            </span>
            <Show when={props.entry.state === "ready"}>
              <span class="sr-only">{t("Ready to upload")}</span>
            </Show>
            <Show when={sending()}>
              <progress
                class="compose-attachment-progress"
                max="100"
                value={uploadPercent(props.entry.progress)}
                aria-label={t("Uploading file")}
              />
            </Show>
          </div>
        }
      >
        <div class="compose-attachment-thumb" title={name()}>
          <img
            src={previewUrl()!}
            alt={name()}
            onError={() => setFailedUrl(previewUrl())}
          />
          <Show when={props.entry.state === "ready"}>
            <span class="sr-only">{t("Ready to upload")}</span>
          </Show>
          <Show when={sending()}>
            <span class="sr-only">{statusText()}</span>
            <progress
              class="compose-attachment-progress"
              max="100"
              value={uploadPercent(props.entry.progress)}
              aria-label={t("Uploading file")}
            />
          </Show>
        </div>
      </Show>
      <button
        type="button"
        class="compose-attachment-remove"
        onClick={() => removeAttachment(props.entry.id)}
        disabled={removeDisabled()}
        aria-label={t("Remove attachment {name}", { name: name() })}
      >
        ×
      </button>
    </div>
  );
}

export default function Attachments(props: { conversationId: string; threadTs?: string }) {
  const items = () => draftAttachments(props.conversationId, props.threadTs);
  const failed = () => items().filter((e) => e.state === "failed");
  return <>
    <Show when={items().length}>
      <div class="compose-attachments" aria-label={t("Attachments")}>
        <For each={items()}>{(entry) => <AttachmentTile entry={entry} />}</For>
      </div>
    </Show>
    <Show when={failed().length}>
      <div class="compose-attachment-errors">
        <For each={failed()}>
          {(entry) => (
            <div class="compose-attachment-error-row">
              <span class="compose-attachment-failed-name">{uploadDisplayName(entry.file.name)}</span>
              <span class="error" role="alert">{uploadErrorText(entry.error)}</span>
              <button type="button" onClick={() => retryUpload(entry.id)}>{t("Retry")}</button>
            </div>
          )}
        </For>
      </div>
    </Show>
    <Show when={attachmentError(props.conversationId, props.threadTs)}>
      <p class="error" role="alert">{uploadErrorText(attachmentError(props.conversationId, props.threadTs))}</p>
    </Show>
  </>;
}
