import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { hasDraggedFiles, isWindowDragLeave, nextDropDepth } from "../models/upload-model";
import { Plus } from "./icons";

export function createFileDropZone(canDrop: () => boolean, onFiles: (files: File[]) => void) {
  const [depth, setDepth] = createSignal(0);
  const reset = () => setDepth(0);

  createEffect(() => {
    if (!canDrop()) reset();
  });

  const onWindowDragLeave = (e: DragEvent) => {
    if (
      isWindowDragLeave(
        e,
        { width: window.innerWidth, height: window.innerHeight },
        [window, document, document.documentElement],
      )
    ) {
      reset();
    }
  };
  window.addEventListener("drop", reset, true);
  window.addEventListener("dragend", reset, true);
  window.addEventListener("dragleave", onWindowDragLeave, true);
  onCleanup(() => {
    window.removeEventListener("drop", reset, true);
    window.removeEventListener("dragend", reset, true);
    window.removeEventListener("dragleave", onWindowDragLeave, true);
  });

  const handlers = {
    onDragEnter(e: DragEvent) {
      if (!hasDraggedFiles(e.dataTransfer?.types)) return;
      e.preventDefault();
      e.stopPropagation();
      if (!canDrop()) {
        if (e.dataTransfer) e.dataTransfer.dropEffect = "none";
        return;
      }
      setDepth((d) => nextDropDepth(d, "enter"));
    },
    onDragOver(e: DragEvent) {
      if (!hasDraggedFiles(e.dataTransfer?.types)) return;
      e.preventDefault();
      e.stopPropagation();
      if (e.dataTransfer) e.dataTransfer.dropEffect = canDrop() ? "copy" : "none";
    },
    onDragLeave(e: DragEvent) {
      if (!hasDraggedFiles(e.dataTransfer?.types)) return;
      e.stopPropagation();
      setDepth((d) => nextDropDepth(d, "leave"));
    },
    onDrop(e: DragEvent) {
      if (!hasDraggedFiles(e.dataTransfer?.types)) return;
      e.preventDefault();
      e.stopPropagation();
      reset();
      if (!canDrop()) return;
      onFiles(Array.from(e.dataTransfer?.files ?? []));
    },
  };

  const active = () => depth() > 0 && canDrop();
  return { active, handlers };
}

export function FileDropOverlay(props: { active: boolean; label: string }) {
  return (
    <Show when={props.active}>
      <div class="file-drop-overlay" aria-hidden="true">
        <div class="file-drop-frame">
          <span class="file-drop-icon">
            <Plus size={28} />
          </span>
          <span class="file-drop-label">{props.label}</span>
        </div>
      </div>
    </Show>
  );
}
