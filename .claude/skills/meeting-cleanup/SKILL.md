---
name: meeting-cleanup
description: Mark the irrelevant parts of a long meeting or co-working recording open in FilmCraft (technical and setup trouble such as screen sharing or microphone problems, waiting and idle time) as cleanup suggestions for the editor to review. Use when asked to clean up, shorten or "aufräumen" a recording, to mark technical problems, setup trouble, Technikprobleme, Einrichtungsprobleme, Wartezeiten or Leerlauf, or to suggest what to cut from a Google Meet recording.
---

# Meeting cleanup

You mark ranges of the open sequence for removal. The editor reviews them in FilmCraft's Text panel
▸ Cleanup tab and decides. **Never accept, reject or cut anything yourself** (no
`cleanup.setStatus`, `cleanup.apply`, `transcript.extract`) unless the user explicitly asks for it in
this conversation.

User guide and command reference: `docs/cleanup.md`.

## 1. Check the connection

Use the `filmcraft` MCP server (bridge to the running desktop app). Run the command
`cleanup.list` with `command_run` (`{"id": "cleanup.list", "params": {}}`).

- Tool missing or connection refused: the app is not running with the control channel, or the
  binaries are not built. Tell the user the steps in `docs/cleanup.md` § With Claude and stop.
- `no active sequence`: ask the user to open the recording's sequence.

## 2. Read the transcript

Run `cleanup.transcript` with `{"offset": 0, "limit": 150}` and keep requesting the page at `next`
until `next` is null. Each chunk has `from`/`to` (word indices), `at` (h:mm:ss), `speaker`, `text`.

If it fails with "no transcript", the recording needs one first. Ask the user which way:

- **Google Meet transcript** (quick): the user downloads the meeting's transcript doc from Google
  Drive (`.docx` is fine, as are `.txt` and `.md`) and either clicks Text ▸ Transcript ▸ Import Google
  Meet transcript…, or gives you the file path; then run `transcript.importMeet` with
  `{"path": "<file>"}`. If you can read the doc through a Google Drive/Docs connector, you can
  also pass its plain text as `{"text": "..."}`. Report the `warnings` of the result (a length
  mismatch means the recording started at a different time: ask for `offsetSeconds`).
- **Transcribe**: Text ▸ Transcript ▸ Transcribe (language German), or offer to run
  `transcript.generate` with `{"language": "de"}` (this takes a while for hours of audio). If the
  speech model is missing, the tab offers a download button, or run `transcript.downloadModel`
  with `{"background": true}`.

Imported Meet words have approximate times (placed on the voiced audio of each five-minute
block). Mark ranges by word indices as usual and keep a little margin; the editor checks the
edges in the Cleanup tab.

## 3. Decide what is irrelevant

The recordings are usually German. Mark only stretches that someone re-watching the meeting for
its content would skip:

- **technical**: setup and technical trouble. Screen sharing does not work ("ich kann meinen
  Bildschirm nicht teilen", "siehst du meinen Screen?"), microphone or audio ("hört ihr mich?",
  "du bist gemutet", "ich höre nichts"), camera, connection drops and rejoining, installing or
  configuring tools before the actual work starts, fighting with the meeting software, someone
  getting basic help with such a problem.
- **waiting**: waiting for people ("wir warten noch auf …", "ist X schon da?"), someone stepped
  away ("bin gleich wieder da"), breaks announced and taken, idle chatter while nothing happens.

Do **not** mark: the actual work and discussion, questions about the content (even simple ones),
decisions, explanations, demos, short jokes inside a discussion. When unsure, don't mark it.
Pauses (silence) are found by `cleanup.findPauses`; don't mark silence yourself.

Choose ranges generously around a problem: from the first sentence about the problem to the last
one before the conversation continues with content. Merge neighbouring chunks about the same
problem into one range. Skip ranges shorter than about 10 seconds.

## 4. Add the suggestions

Send them in batches of up to 50 with `cleanup.suggest`:

```json
{"id": "cleanup.suggest", "params": {"suggestions": [
  {"from": 812, "to": 1043, "category": "technical", "reason": "Bildschirmfreigabe von Anna funktioniert nicht, mehrere Versuche"},
  {"from": 2210, "to": 2398, "category": "waiting", "reason": "Warten auf Ben, Smalltalk"}
]}}
```

Write each `reason` in German, short and concrete (who, what). The first batch of a fresh run
may use `"replace": true` to drop your earlier pending suggestions; never use it on later
batches. Check the reply's `errors` and fix or drop those entries.

## 5. Report

Run `cleanup.list` and tell the user in German: how many ranges per category, how many minutes in
total, and the three longest with their reasons. Remind them to review in Text ▸ Cleanup (click a
row to watch it, ✔ to cut, ✖ to keep, then "… angenommene schneiden"), and that
"Pausen finden" adds the long silences.
