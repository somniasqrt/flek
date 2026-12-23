# Before a release

The automated tests use fake data and never contact Slack, so they cannot show
that Flek works for a person. Go through this by hand with the exact file that
will be shared, installed the way a new user would install it.

1. **Email sign-in** from a signed-out state. After "Open" the window should pass
   Slack's "Launching…" page and close on its own. `tests/signin_window.rs` covers
   Flek's side with a local fake page; only a real sign-in shows that Slack has
   not changed its pages.
2. **Slack desktop import**, after signing out.
3. **First sync** into an empty archive: channels, DMs, avatars, images.
4. **Messages to yourself**: send, edit, react, reply in a thread, delete.
5. **A file** sent to yourself and opened.
6. **Quit and reopen**, then once more without network: the archive is there.
7. **Preferences → Claude → Connect**, restart Claude Desktop, search the archive,
   and send yourself a message through the confirmation dialog.
8. **The download**: get the file through a browser on another Mac and follow the
   README, including "Open Anyway".

Write down what was not checked in the release notes. Windows has never been run
on a real machine; until someone does all of the above there, label its installer
as untested.
