# MCP server for AI assistants

`flek mcp` lets an MCP client such as Claude Desktop read the local Flek archive
and send messages as you. It speaks MCP over stdio: the client starts it, and
there is no network port. The code is in `crates/mcp` (`flek-mcp`).

## Connect Claude

In the installed macOS app, open **Preferences → Claude** and click **Connect**,
then quit Claude Desktop completely and open it again. Flek adds itself to
`claude_desktop_config.json`, keeps everything else there and saves the previous
version as `claude_desktop_config.json.flek-backup`. A file it cannot parse is
left unchanged. An existing `flek` entry keeps its options; only its command
changes. The same page has the command for Claude Code.

The app and the bundled `flek` are separate programs to the Keychain, so the first
message sent through Claude may ask for access. Reading never does.

## Connect Claude Desktop by hand (macOS)

1. Install the CLI and note its absolute path:

   ```sh
   cargo install --path crates/cli --locked
   which flek
   ```

2. Fill the archive with the app or `flek sync`. The server never syncs by itself.
3. Add this to `~/Library/Application Support/Claude/claude_desktop_config.json`,
   keeping any servers already there:

   ```json
   {
     "mcpServers": {
       "flek": {
         "command": "/Users/you/.cargo/bin/flek",
         "args": ["mcp"]
       }
     }
   }
   ```

4. Quit Claude Desktop completely and open it again.

With several workspaces in the archive, use `"args": ["mcp", "--team", "T0FAKE"]`.
The global `--db`, `--agent-config` and `--agent-log` options work too.

## Tools

| Tool | Arguments | Result |
|---|---|---|
| `list_channels` | `archived` (default false) | Channels and DMs you are a member of |
| `read_channel` | `channel`, `limit` (1-100, default 30), `before` | Messages, and `next_cursor` when older ones exist |
| `read_thread` | `channel`, `ts` of the root or a reply | The root and stored replies |
| `search` | `query` with Slack filters, `limit` (1-50, default 20) | Matches from the whole archive |
| `send_message` | `channel`, `text` (up to 4000 characters), `thread_ts` | `ts` and `permalink` |

`before` is a Slack timestamp and includes that message. Channels need an exact
name or id; an ambiguous name returns an error with candidates.

The four reading tools are offline: no Slack request and no Keychain access.
They return what is stored, so new messages appear only while the app or
`flek sync --follow` is running. What a tool returns goes to the assistant and
its provider.

## Sending

Each `send_message` call opens a macOS dialog with the destination, workspace and
exact text. Cancel is the default button. Nothing is sent when you cancel, when 60
seconds pass, or when the dialog cannot be shown. The dialog follows `LC_ALL` or
`LANG` and is in English otherwise; for Ukrainian, add
`"env": {"LANG": "uk_UA.UTF-8"}` to the server entry.

After you confirm, Flek reads the session from the Keychain, which may prompt the
first time. The rate limit and the action log (`flek log`) are shared with the CLI.
Threads in the read-only archive cannot be replied to.

`agent.toml` can only narrow what MCP may do. Without a rule for sending in this
workspace, any destination is allowed once you confirm. With one or more such
rules, only the channels they list are allowed, even after confirmation.

On Windows the reading tools are expected to work but are untested. `send_message`
always refuses there: its dialog is on a separate branch and not merged.

## The CLI is a separate path

The dialog protects MCP only. An assistant with a terminal can run
`flek send ... --yes`, which sends without a dialog. That is intended, so that
agents can write as the owner. To be asked first, make the agent's own permission
settings ask before `flek send` and the other write commands.
