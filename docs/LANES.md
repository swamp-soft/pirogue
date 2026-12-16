# Working with agent lanes

[Home](../README.md) · [Tabs and windows](SESSIONS.md) · [Hogwatch setup](REFERENCE.md#hogwatch-integration) · [Safety model](../SECURITY.md)

A **lane** is a saved way to open a project. It has a name, working folder, client and optional resume ID. A **tab** holds a running terminal. A **Hogwatch task** is a separate agreement between workers about capacity. You can use any of the three independently.

## Try a lane with a local shell

From a trusted project folder, save a definition and review it.

```sh
piro lane add checks --workspace Demo --title "Checks" --client piro --cwd . --color 63B8A5 --cores 2 --memory-mib 4096
pirogue --lane checks
```

Confirm the directory in **Lanes**, then start the shell from the review. The command above saves a lane without executing any project commands. Press **Ctrl+Shift+L** to return to the board. Use **Ctrl+F** to search.

In the new shell, try these signals one at a time. Watch the board between commands.

```sh
piro lane status --json
piro lane notify running --progress 25
piro lane notify waiting --progress 50
piro lane notify done --progress 100
```

Use **Focus** to return to a running tab. The split button puts it alongside the active tab. A blue dot marks unread output, amber marks a bell or waiting state, and red can mean a failed process or a resource warning. A quiet shell can still have running work.

After closing the test shell, run these from another terminal if you want to edit or forget the definition.

```sh
piro lane list --workspace Demo --json
piro lane edit checks --title "Local checks" --memory-mib 2048
piro lane remove checks --confirm checks
```

Removing a closed lane keeps the working directory and the client's conversation files. Open lanes are protected. Each lane can have one active owner at a time.

## Move an existing conversation

Run `piro lane guide` to print a handoff prompt. Paste it into the existing session. It asks for the exact resume ID, working folder, checkpoint, outstanding workers and next action.

1. Wait for a safe checkpoint. Keep existing workers running. Record the folder, client and exact conversation ID.
2. In **Lanes → New lane**, choose **Codex**, **Claude** or **agy**. Verify the executable and working folder. Use the conversation's full UUID for a resume. If the ID is unknown, use the client's own session selector.
3. Review the launch details. Confirm the conversation, project, branch and live workers after resuming. Stop if anything differs.
4. Transfer responsibility once. Close the old interactive session only when the replacement is verified and the old terminal has no work that must stay connected.

For the CLI, replace `UUID` with the actual identifier before saving. Omitting `--session` creates a fresh launch definition. The client must already be installed, signed in and reachable from Pirogue.

```text
piro lane add review --client codex --cwd . --session UUID --workspace Team
pirogue --lane review
```

| Client | Resume arguments |
| --- | --- |
| Codex | `resume UUID` |
| Claude Code | `--resume UUID` |
| agy | `--conversation UUID` |

## Check the receiving session

Launching the client does not grant it access to a project or drive. In Codex, use
`/status` to check the working directory, writable roots and approval policy.
Use [the client's permission controls](https://learn.chatgpt.com/docs/developer-commands?surface=cli)
to review access. If the agent is already in the project directory, launch
`codex` directly. The optional `-C` flag needs a directory argument.

## Understand budgets

Add `--cores`, `--memory-mib`, `--gpu-pct` or `--vram-mib` to `add` or `edit`. Use `none` to clear a field. These values drive warnings. They impose no quotas and reserve no capacity.

For live readings, install a matching Hogwatch build that supports `--agents --roots`. Each monitoring window shares one report stream across its tracked terminals. Overlapping trees are counted once. CPU is measured in logical cores. The GPU figure reflects the busiest reported member. Missing or stale readings are unavailable. A Mac has no live GPU or dedicated VRAM counters in this preview.

For joint scheduling, use `hogwatch-tui --agent-guide` and `hogwatch-tui --queue status`. A lane notification never claims, renews or finishes a queue task.

## Local state

Definitions and status live under `%LOCALAPPDATA%\Pirogue\lanes` on Windows and `$XDG_STATE_HOME/pirogue/lanes` on Unix, defaulting to `~/.local/state/pirogue/lanes`. Keep this directory private. Saved folders and resume IDs are sensitive. The list and status reports omit them, but lane keys, custom titles and workspace names can still identify a project.

Signals use the current run's identity. Send them from inside the intended lane. Avoid putting credentials in names, titles or handoff text.
