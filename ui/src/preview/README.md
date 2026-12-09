# Synthetic reading preview

Run `npm run dev` from `ui/`, then open `/preview.html`. This is the synthetic
IPC entry point; it does not launch Tauri, access Keychain or contact Slack.
`?lang=uk` switches to Ukrainian.

- `/preview.html?signin&lang=uk` shows a synthetic rejected session. **Clear saved
  session** asks for confirmation; Cancel keeps it, confirmation uses mocked
  sign-out and clears local drafts/outbox while preserving UI preferences.
  Choosing **Slack app on this computer** and then **Continue** imports a synthetic session.
- On `/preview.html?signin`, expand **Advanced** for manual session entry. Use
  invented values only: the mock ignores credentials and succeeds after 700 ms.
  Add `&manualFail`, `&manualNetwork`, or `&manualSaveFail` to exercise rejected
  credentials, validation failure, or credential-store failure. Check that both
  masked fields clear, repeat attempts work, and alternate sign-in actions are
  disabled while waiting. Check collapse/reopen, keyboard focus, scrolling in a
  short window, both themes and `&lang=uk`. Success opens the synthetic workspace;
  Preferences → Account shows a manual session source. No supplied values are
  recorded or printed by the mock.
- `/preview.html?settingsError&preferences&lang=uk` shows the settings-read
  warning in Preferences and refuses settings saves. In the console,
  `__settingsError(false)` clears the diagnostic through mocked settings/change
  events; `__settingsError(true)` restores it. Both flags also work with `lang=en`.

- The newest **general** messages include XLSX (three sheet tabs including an
  empty sheet), DOCX (heading, bold/italic/underline, list, table, embedded PNG),
  a truncated spreadsheet, a broken DOCX and an over-limit fallback. Try each
  card in the timeline and **Files**, plus the files in the existing thread.
  Test sheet Left/Right/Home/End keys, scrolling to row 1000, Esc, both languages
  and themes. The XLSX has a cached formula result, never formula evaluation;
  the Word hyperlink becomes inert text. The Budget sheet demonstrates narrow
  file column widths (F is hidden), a merged title at A4:H5, a hidden row 6,
  bordered tables with bold blue headers, theme/indexed colours, wrapped text at
  A7:C7 and text spilling from A9 up to H9. Saved row heights remain visible while
  scrolling; Notes demonstrates the default 64 px columns. Verify column letters
  and row numbers remain sticky in both scroll directions. The large fixture
  shares this layout and reaches row 1000 / column CV (100 columns) with the
  truncation notice. `window.__openedFile` records mocked
  “Open in default app” actions. Fixtures are generated locally in documents.ts;
  no fixture fetch or real IPC is needed. Native WebKit worker loading, layout
  and default-app launching remain owner QA.
- In **general**, the newest messages include all supported read-only Block Kit
  types, a two-second blue MP4, a video download card, a huddle and an unsupported
  attachment. Downloads update the synthetic store and emit a message change.
- The newest **general** messages also show a cached JPEG, an undownloaded JPEG
  with a thumbnail, two SVG previews and a JPEG that always fails to download. Click
  each in the timeline and **Files**; the existing thread includes the first
  four and a cached video too. The JPEG download card has no permalink. Downloads have a 600 ms mock delay, then return a fresh synthetic
  stored-file view. The failure shows localized copy and remains retryable.
  Expand the inline MP4 using its filename or expand button, then close with Esc,
  backdrop or the close button. Inline playback pauses when the viewer opens;
  closing releases the viewer player. SVG uses the same bounded-IPC contract as
  documents and only an `<img>` Blob URL; the OS action records a reveal request.
  FSVG has no Slack thumbnail: it loads generated SVG bytes through
  `document_data` with `inlinePreview=true` only near the viewport. FSVG_THUMB
  has a cached Slack PNG thumbnail and no cached original; its tile uses
  `/preview-svg-thumb.png` without a document IPC read, then downloads on click
  before opening the viewer. Both have reserved 320×240 dimensions, appear in
  threads and Files, and honor `image_previews`. Disable image previews to see
  cards/icons and verify neither SVG shows the false cannot-open notice. The
  viewer's OS action still reads “Show in Finder” on macOS. Toggle settings or
  unmount the tile during IPC to check cleanup. Native IPC enforces the inline
  1 MiB cap; this small synthetic fixture does not exercise that Rust limit.
  The preview mocks `download_file` and `reveal_download` too.
- Use Command+K (Control+K on Windows/Linux) to filter channel, DM or group names;
  full display names of group members also match. Arrows select, Enter opens,
  Escape closes. Link formatting uses Command+Shift+U / Control+Shift+U.
  Test Option+Arrow and Option+Shift+Arrow outside editable fields,
  including after collapsing a section. The selected section opens on navigation.
- **timeline-10000** pages normally. Open `/preview.html?stress=1`, then choose
  that channel to load all 10,000 synthetic records at once. Only the visible
  rows and overscan should exist in the DOM. Inspect `.virtual-row` count while
  scrolling and use the browser performance panel to check frame rate.
- Day labels and the header kebab menu’s **Jump to date…** open the date picker. Test a populated day, a gap,
  a date before the archive and a future date. Date windows page both directions.
  Check author grouping/day boundaries, resizes, media layout changes and scroll
  anchoring on prepends; `__reply()` simulates a live thread update.
- Search results and thread roots still reveal their timeline message. Real
  opening via the OS is mocked: message/header/fallback actions write the URL to
  `window.__openedUrl`; they do not open Slack.

The checked-in `ui/public/preview-image.jpg` is a generated 32×24 solid blue JPEG
(about 650 bytes). It is used for FJPEG and FJPEG_DOWNLOAD; the cached thumbnail
uses the same tiny JPEG. The SVG is generated in assets.ts. `preview-svg-thumb.png` is a generated
320×240 PNG matching its blue background and white circle.

The checked-in `ui/public/preview-video.mp4` is generated from a two-second,
160x90 blue color source (H.264, no audio, no external content). The production
entry point does not import the preview modules; Vite copies the tiny public
fixture to build output.

Native WebKit video decoding, byte-range seeking over `flekfile`, OS deep-link
launching and sustained 60 fps require owner verification. Inline videos whose
codec is unsupported fall back to the file card; opening that card shows the
viewer with its localized failure and default-app action. To bound responder memory,
a request without a Range header for a video over 8 MiB also falls back to the
card; ranged responses are at most 8 MiB. Protocol containment, extension/MIME
checks, quarantine/download limits and active-document rejection remain in force.

## Downloads, object menus and row feedback (M3.5.10)

Use the same cached/uncached JPEG, both SVGs, inline MP4, document cards and thread
fixtures. Hover/focus a tile for its top-right Download button, use the viewer
header or Files Download, then choose the platform-specific reveal action on the
“Saved to Downloads” notice. No real file is written. `window.__downloadCalls`
records requested ids, `__savedDownload` records `{fileId, token}`, and
`__revealedDownload` records the id revealed by a valid receipt. The existing
`__openedFile` and `__openedUrl` still record OS/default-app/deep-link actions.
`__downloadFailure = "directory"` simulates a missing Downloads folder; `"save"`
simulates an unwritable/full folder. Set it to `undefined` to restore success.
FJPEG_FAIL exercises fetch failure, and hidden files have no download control.

Right-click file tiles, inline video, Files rows and the viewer stage; test
Shift+F10/ContextMenu on their focused controls/stage, arrow keys, Home/End,
Enter, Esc, outside click and window resize. Copy link only appears for stored
file permalinks (FJPEG_DOWNLOAD has none). Open in Slack needs message context.
Right-click message links and unfurl cards/images for Open link/Copy link.
Unselected plain areas must never show the browser Reload/Inspect menu. The
composer, other editable fields, and pointer hits on selected text keep native
editing/Copy. An unrelated selection elsewhere must not enable a native menu.
Message hover/focus-within should tint the row in both themes while active,
jump-flash and outbox states retain precedence. Resize the timeline to a narrow
pane with Ukrainian dates: both normal/sticky date pills remain centered and
ellipsize. `?platform=windows` / `?platform=linux` exercises OS wording only;
native Downloads resolution, disk errors/quarantine and reveal need native QA.

## Conversation header (M3.7.4)

- **general** is starred, has three cached members (two images and initials), and
  cannot be left. **course-project**, under collapsed **Muted**, is private and
  muted. **timeline-10000** has no cached membership, so its header omits the count
  and avatars. **Olena Koval** is a DM; **Olena, Taras** is a group DM.
- Click the star and bell choices to exercise the normal mocked directory-change
  flow. Notifications show **In Flek only** and the muted bell changes immediately
  after the store refresh. Sidebar right-click retains its notification submenu.
- Name and member buttons open cached channel details; DM names open a profile.
  The magnifier focuses global search with the channel/DM `in:` filter and a
  trailing space. Kebab opens a right-aligned menu; Copy opens its submenu.
- Check light/dark themes, English/Ukrainian, long names and narrow panes, keyboard
  arrows/Home/End/Escape, focus return, menu clamping and avatar loading without
  layout shift. Header/menu membership reads never request fresh data.

## Search materials (M5.1.4)

Focus global search, select **Links and files**, then choose **Browse links and
files** with an empty field to see the whole local catalogue. Enter and the normal
query row also submit filters/words in this mode. Results can switch back to
**Messages** without changing the submitted query.

- Try `in:#general`, `from:U2`, `has:link`, `has:file`, `practice`, and
  `in:#timeline-10000 after:2025-01-01`; date filters use UTC day boundaries as
  message search does. Combine `in:`/`from:`/`after:`/`before:` filters.
- The fixture adds 125 labelled links to actual **timeline-10000** messages,
  alongside file shares and general/thread materials. Use **Load more**, all
  three sort orders and changes of query/sort while loading.
- Click a material name or activate it with Enter/Space: the existing timeline
  jump should reveal the source message, opening the thread for a reply. Hidden
  archive materials can still jump; this table does not download or open files.
- Check empty/error states (`before:2024-`), English/Ukrainian, both themes,
  narrow panes, long URLs/filenames and keyboard access to the mode/sort controls.
  A synthetic `__reply()` change refreshes the catalogue through the existing
  workspace revision. There is no new remote endpoint or image fetch.

The preview filters are synthetic approximations; parser, FTS stemming and cursor
correctness belong to the core. Native capability delivery and visual interaction
remain owner QA.

File upload preview (M6.1.2): attach a local synthetic file with the + button,
drop onto the timeline or the existing thread, or paste a clipboard image into
the editor. Files remain local to the preview; the mock does not retain bytes.
Send with/without formatted text, remove a chip before sending, cancel during
progress, navigate between channel/thread drafts and verify the stored mock
message replaces its optimistic row. A filename containing `fail` fails the
first transfer and succeeds on Retry; `uncertain` simulates a lost completion
response with no automatic retry. Empty/>100 MiB files and an eleventh queued
file produce localized validation errors. Use both `?lang=en`/`?lang=uk`, narrow
panels and both themes. Native OS drop/file chooser/clipboard behavior and real
Slack scan/share delays require owner checks; the preview cannot verify them.

## Own-message writes (M4.5, M4.7.5, M4.7.11)

Messages by **Me** expose Edit and
Delete in the message menu. Hover a message with focus outside an input and press
E or Delete (Backspace also works on macOS); menu shortcuts use physical keys.
Up-arrow in an empty timeline/thread composer finds the latest own message in
that pane, including outside a timeline page. Inline editing reuses the rich
composer, its Enter preference, Shift+Enter, formatting and autocomplete. Esc or
Cancel discards only the edit; the normal composer draft remains intact. Saving
text containing `fail` simulates an edit-window error and retains the draft.
Delete opens an alert dialog with the message preview and Cancel initially
focused. Confirmed changes mutate the synthetic store before emitting change
notifications. There is no real Slack request. Verify English/Ukrainian, both
themes, timeline plus thread root/replies, files/reactions surviving an edit,
confirmation cancel/Esc/Tab, and absence of both menu actions on other authors.

Message menu completion (M4.7 / M8.4.6): right-click a stored row or use the
hover bar. R/T/F/U/P/L and primary+C / primary+Shift+S work over the hovered or
focused row, except while editing, composing with IME, selecting text for native
copy, or using another modal. T focuses the reply composer even if that thread
is already open. F searches cached channels, people and groups; add a comment,
choose a recipient, and Forward. Text containing `fail` exercises send refusal.
Saved state lasts for this preview session and is explicitly local to Flek.
Pin/unpin immediately changes the cached details panel; the existing thread root
starts pinned. U moves the synthetic cursor backward and pauses automatic read
tracking until leaving the timeline; check sidebar unread counts, the New line,
scroll/focus, and leaving/reopening the conversation. L copies an HTTPS message
link; Open in Slack still records a deep link in `window.__openedUrl`. Copy
message resolves stored mrkdwn to plain text and preserves full link targets.
Check these actions in a thread, both languages/themes, and a short/narrow window.
The preview is an in-memory IPC simulation, not evidence of live API compatibility.
