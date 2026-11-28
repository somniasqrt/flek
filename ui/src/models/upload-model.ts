// Keep these bounded staging limits in sync with core::sync::upload.
export const MAX_UPLOAD_BYTES = 100 * 1024 * 1024;
export const MAX_PREVIEW_BYTES = 25 * 1024 * 1024;
export const MAX_UPLOAD_FILES = 10;
export const UPLOAD_CHUNK_BYTES = 256 * 1024;
const PREVIEWABLE_IMAGE_TYPES = new Set([
  "image/png",
  "image/jpeg",
  "image/gif",
  "image/webp",
  "image/bmp",
]);
export type UploadProgress = { stage: "staging" | "preparing" | "uploading" | "completing" | "syncing"; sent: number; total: number; file_id?: string | null };
export function uploadFileError(file: Pick<File, "name" | "size">): "upload_empty" | "upload_too_large" | "upload_bad_name" | null {
  if (!Number.isSafeInteger(file.size) || file.size <= 0) return "upload_empty";
  if (file.size > MAX_UPLOAD_BYTES) return "upload_too_large";
  if (!file.name || new TextEncoder().encode(file.name).length > 255 || /[\p{Cc}/\\]/u.test(file.name)) return "upload_bad_name";
  return null;
}
export function isPreviewableImage(file: Pick<File, "type" | "size">): boolean {
  const mime = file.type.split(";")[0].trim().toLowerCase();
  return PREVIEWABLE_IMAGE_TYPES.has(mime) && Number.isSafeInteger(file.size) && file.size > 0 && file.size <= MAX_PREVIEW_BYTES;
}
export function uploadPercent(progress: UploadProgress | undefined): number {
  return progress?.total ? Math.min(100, Math.max(0, Math.floor(progress.sent / progress.total * 100))) : 0;
}
export const uploadDisplayName = (name: string) => name.replace(/[\u200e\u200f\u202a-\u202e\u2066-\u2069]/g, "");
export function uploadExtension(name: string): string {
  const clean = uploadDisplayName(name);
  const dot = clean.lastIndexOf(".");
  if (dot <= 0 || dot === clean.length - 1) return "";
  return clean.slice(dot + 1).toUpperCase();
}
export type DropDepthAction = "enter" | "leave" | "reset";
export function nextDropDepth(depth: number, action: DropDepthAction): number {
  if (action === "enter") return Math.max(0, depth) + 1;
  if (action === "leave") return Math.max(0, depth - 1);
  return 0;
}
export function hasDraggedFiles(types: Iterable<string> | ArrayLike<string> | null | undefined): boolean {
  if (!types) return false;
  for (const kind of Array.from(types)) if (kind === "Files") return true;
  return false;
}
export function isWindowDragLeave(
  e: { relatedTarget: EventTarget | null; target: EventTarget | null; clientX: number; clientY: number },
  viewport: { width: number; height: number },
  rootTargets?: readonly (EventTarget | null | undefined)[],
): boolean {
  if (e.relatedTarget !== null) return false;
  if (rootTargets?.includes(e.target)) return true;
  return e.clientX <= 0 || e.clientY <= 0 || e.clientX >= viewport.width || e.clientY >= viewport.height;
}
