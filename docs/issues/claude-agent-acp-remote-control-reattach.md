# Issue draft for agentclientprotocol/claude-agent-acp

To post at https://github.com/agentclientprotocol/claude-agent-acp/issues/new
(title on the first line, the rest is the body).

---

**Title:** `/remote-control` on a loaded session makes a new claude.ai session instead of reattaching the old one

**What happens**

An ACP client loads an earlier session (`session/load`) and sends
`/remote-control <name>`, as it did when the session was first created.
Each time, Claude Code creates a new Remote Control session at
claude.ai/code. The one from the previous run stays in the session list
too, offline, under the same name. A client that reopens its last chat at
every start (an editor, say) adds a duplicate per restart.

The Remote Control docs say a resumed conversation should go back to its
own session: "When you resume a conversation in Claude Desktop or an IDE
extension that had Remote Control on, Claude Code reattaches it to the
existing claude.ai session instead of adding a new one to the session
list."

**Why**

`dist/remote-control.js` (0.107.0) turns Remote Control on with a name
only:

```js
const result = await query.enableRemoteControl(true, command.name);
```

The SDK's `enableRemoteControl(enabled, name, options)` also takes
`options.reattachSessionId` (sent as `reattach_session_id`). Its answer
carries `bridge_session_id`, the id to reattach to next time. The adapter
never passes one, so there is nothing for Claude Code to reattach to.

The experimental v2 agent behaves the same: `dist/v2/remote-control.js`
calls the same `runRemoteControlCommand`, so a fix there covers both.

**To reproduce**

1. `session/new`, then a prompt `/remote-control My laptop`. Note the
   session URL in the answer.
2. Stop the adapter. Start it again, `session/load` the same session, and
   send `/remote-control My laptop`.
3. The answer has a different session URL, and claude.ai/code lists two
   "My laptop" sessions, the first offline.

**What would help**

Either of these:

- The adapter remembers the `bridge_session_id` per ACP session (for
  example beside the session's transcript). When Remote Control is turned
  on in a loaded session, it passes that id as `reattachSessionId`, as
  Claude Desktop does.
- Or the client can pass it: for example in the prompt's `_meta`, or as an
  argument such as `/remote-control <name> --reattach <session id>`. The
  client already sees the session URL in the answer.

**Versions**

`@agentclientprotocol/claude-agent-acp` 0.101.0 (0.107.0 has the same
code), `@anthropic-ai/claude-agent-sdk` 0.3.318, Linux.

**Workaround on the client side**

Kognit now sends `/remote-control off` before it stops the adapter.
Claude Code then archives the old session, so the list stays tidy, but
each start still gets a new session.
