import assert from "node:assert/strict";
import test from "node:test";
import {
  MAX_PREVIEW_BYTES,
  MAX_UPLOAD_BYTES,
  hasDraggedFiles,
  isPreviewableImage,
  isWindowDragLeave,
  nextDropDepth,
  uploadDisplayName,
  uploadExtension,
  uploadFileError,
  uploadPercent,
} from "./upload-model.ts";

test("uploadFileError enforces the core staging limits", () => {
  assert.equal(uploadFileError({ name: "a.txt", size: 1 }), null);
  assert.equal(uploadFileError({ name: "a.txt", size: MAX_UPLOAD_BYTES }), null);
  assert.equal(uploadFileError({ name: "a.txt", size: 0 }), "upload_empty");
  assert.equal(uploadFileError({ name: "a.txt", size: -1 }), "upload_empty");
  assert.equal(uploadFileError({ name: "a.txt", size: Number.NaN }), "upload_empty");
  assert.equal(uploadFileError({ name: "a.txt", size: MAX_UPLOAD_BYTES + 1 }), "upload_too_large");
});

test("uploadFileError rejects names core would refuse", () => {
  for (const name of ["", "a/b", "a\\b", "tab\there", "nul\u0000", "x".repeat(256)]) {
    assert.equal(uploadFileError({ name, size: 5 }), "upload_bad_name", JSON.stringify(name));
  }
  assert.equal(uploadFileError({ name: "x".repeat(255), size: 5 }), null);
  // The limit is in UTF-8 bytes, like core's `filename.len()`.
  assert.equal(uploadFileError({ name: "я".repeat(128), size: 5 }), "upload_bad_name");
  assert.equal(uploadFileError({ name: "звіт 2026.pdf", size: 5 }), null);
});

test("uploadPercent clamps and tolerates missing progress", () => {
  assert.equal(uploadPercent(undefined), 0);
  assert.equal(uploadPercent({ stage: "uploading", sent: 0, total: 0 }), 0);
  assert.equal(uploadPercent({ stage: "uploading", sent: 50, total: 200 }), 25);
  assert.equal(uploadPercent({ stage: "uploading", sent: 999, total: 200 }), 100);
  assert.equal(uploadPercent({ stage: "uploading", sent: -5, total: 200 }), 0);
});

test("uploadDisplayName strips bidirectional controls only", () => {
  assert.equal(uploadDisplayName("fi‮txt.exe"), "fitxt.exe");
  assert.equal(uploadDisplayName("⁦x⁩.pdf‎"), "x.pdf");
  assert.equal(uploadDisplayName("звіт.pdf"), "звіт.pdf");
});

test("isPreviewableImage accepts supported raster types up to 25 MiB and rejects others", () => {
  for (const type of ["image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp"]) {
    assert.equal(isPreviewableImage({ type, size: 1 }), true, type);
    assert.equal(isPreviewableImage({ type, size: MAX_PREVIEW_BYTES }), true, type);
  }
  assert.equal(isPreviewableImage({ type: "IMAGE/PNG", size: 128 }), true);
  assert.equal(isPreviewableImage({ type: "image/png; charset=binary", size: 128 }), true);

  for (const [type, size] of [
    ["image/svg+xml", 128],
    ["", 128],
    ["image/heic", 128],
    ["application/pdf", 128],
    ["image/png", MAX_PREVIEW_BYTES + 1],
    ["image/png", 0],
    ["image/png", -1],
    ["image/png", Number.NaN],
  ] as const) {
    assert.equal(isPreviewableImage({ type, size }), false, `${type} (${size})`);
  }
});

test("uploadExtension extracts uppercase extension and ignores dotfiles or missing extensions", () => {
  assert.equal(uploadExtension("report.pdf"), "PDF");
  assert.equal(uploadExtension("archive.tar.gz"), "GZ");
  assert.equal(uploadExtension("Makefile"), "");
  assert.equal(uploadExtension(".gitignore"), "");
  assert.equal(uploadExtension("trailing."), "");
  assert.equal(uploadExtension("fi‮txt.exe"), "EXE");
});

test("nextDropDepth tracks nested drag enter/leave without going negative", () => {
  assert.equal(nextDropDepth(0, "enter"), 1);
  assert.equal(nextDropDepth(1, "enter"), 2);
  assert.equal(nextDropDepth(2, "leave"), 1);
  assert.equal(nextDropDepth(1, "leave"), 0);
  assert.equal(nextDropDepth(0, "leave"), 0);
  assert.equal(nextDropDepth(3, "reset"), 0);
  assert.equal(nextDropDepth(-2, "enter"), 1);
});

test("hasDraggedFiles detects Files drags only", () => {
  assert.equal(hasDraggedFiles(["Files"]), true);
  assert.equal(hasDraggedFiles(["text/plain", "Files"]), true);
  assert.equal(hasDraggedFiles(["text/plain", "text/uri-list"]), false);
  assert.equal(hasDraggedFiles([]), false);
  assert.equal(hasDraggedFiles(null), false);
  assert.equal(hasDraggedFiles(undefined), false);
});

test("isWindowDragLeave distinguishes window exit from internal child transitions", () => {
  const doc = {} as EventTarget;
  const child = {} as EventTarget;
  const viewport = { width: 1000, height: 800 };

  assert.equal(
    isWindowDragLeave({ relatedTarget: child, target: child, clientX: 0, clientY: 0 }, viewport, [doc]),
    false,
  );
  assert.equal(
    isWindowDragLeave({ relatedTarget: null, target: child, clientX: 200, clientY: 200 }, viewport, [doc]),
    false,
  );
  assert.equal(
    isWindowDragLeave({ relatedTarget: null, target: doc, clientX: 200, clientY: 200 }, viewport, [doc]),
    true,
  );
  assert.equal(
    isWindowDragLeave({ relatedTarget: null, target: child, clientX: 0, clientY: 200 }, viewport, [doc]),
    true,
  );
  assert.equal(
    isWindowDragLeave({ relatedTarget: null, target: child, clientX: 1000, clientY: 200 }, viewport, [doc]),
    true,
  );
  assert.equal(
    isWindowDragLeave({ relatedTarget: null, target: child, clientX: 200, clientY: 800 }, viewport, [doc]),
    true,
  );
});
