# Cleanup: cutting long recordings down

Long recordings of meetings and co-working rooms (a Google Meet recording of one to three hours,
say) contain stretches nobody wants to watch again: minutes of silence, "can you see my screen?",
"my microphone doesn't work", waiting for someone to come back. Text panel ▸ **Cleanup** finds
such stretches, lists each with a reason, lets you accept or reject them, and then cuts the
accepted ones in one undoable step. The result stays an editable sequence.

Nothing is cut without your decision: every range is a *suggestion* until you accept it.

## Workflow

1. Import the recording, make a sequence from it, and give it a transcript, in one of two ways:
   - **Google Meet transcript** (fast, no speech model): download the meeting's transcript doc
     from Google Drive (it arrives as Word, `.docx`; plain text `.txt` and Markdown `.md` work
     too). In FilmCraft, Text ▸ Transcript (or Cleanup) ▸ **Import Google Meet transcript…** and
     pick the file. See
     [Google Meet transcripts](#google-meet-transcripts).
   - **Transcribe** (word-accurate): Text ▸ Transcript ▸ Transcribe. Speech recognition needs a
     build with the `whisper` feature: `cargo run --release -p filmcraft --features whisper`.
     The first time, the tab shows **Download Whisper … (n MB)** instead: one click downloads
     the speech model in the background (with progress and Cancel); then Transcribe appears.
     Set the language to German in Settings ▸ Media Analysis & Transcription if
     auto-detection guesses wrong.
2. Text ▸ **Cleanup** ▸ **Find pauses**: proposes every silence of at least the shown length
   (20 s by default) in which the **screen does not change either**. A silent stretch in which
   someone types, scrolls or demonstrates something is kept.
3. Let Claude mark the irrelevant talk (technical trouble, waiting). See
   [With Claude](#with-claude) below; it uses your Claude subscription, no API key.
4. Review. Each row shows time, length, category, reason and what is said. Click a row to jump
   there and watch it. ✔ cuts a range, ✖ keeps it (click again to undecide). The coloured chips
   accept all open suggestions of one category, **Accept all** accepts every open one. On the
   Timeline the same ranges are tinted in their category colour (stronger once accepted); drag
   the ends of the strip at the top of the tracks to move a range's start or end.
5. **Cut n accepted** ripple-deletes the accepted ranges on all unlocked tracks. One undo
   restores them. Rejected and undecided suggestions stay and move with the edit, so you can
   continue reviewing.

Categories and colours: **Pause** (blue), **Technical / setup** (red), **Waiting / idle**
(yellow), **Other** (violet).

## With Claude

FilmCraft's MCP server lets Claude Code (or the Claude desktop app) drive the running app; it runs
on your Claude plan, so there are no API costs. Once, build the binaries:

```sh
cargo build --release -p filmcraft-cli -p filmcraft --features filmcraft/whisper
```

Each session:

```sh
export FILMCRAFT_CONTROL_TOKEN="$(python3 -c 'import secrets; print(secrets.token_hex(32))')"
./target/release/filmcraft --control 9876 &
claude          # in this repository: the `filmcraft` MCP server from .mcp.json connects to the app
```

Then open and transcribe the recording, and ask Claude for example *"Markiere im offenen Video die
Technikprobleme und Wartezeiten"*. The project skill `meeting-cleanup`
(`.claude/skills/meeting-cleanup/SKILL.md`) tells Claude how: it reads the transcript in pages
with `cleanup.transcript`, decides which passages are setup trouble or waiting, and adds them with
`cleanup.suggest`. It never accepts or cuts anything itself; the decisions stay with you in the
Cleanup tab.

If you imported the Google Meet transcript, the speakers already carry the participants' names.

## Google Meet transcripts

Google Meet writes a transcript into a Google Doc: the participants, then `Name: text` turns with
a timestamp heading (`00:05:00`) roughly every five minutes, and a closing line
(`Besprechung beendet nach 03:11:01`). `transcript.importMeet` reads the doc as Word (`.docx`, the
format Google Drive downloads it in), plain text or Markdown and turns it into a word transcript of the
clip's media:

- Each turn keeps its speaker's name.
- Inside each timestamp block the words are placed on the stretches of the recording where
  someone speaks (the audio is measured in 100 ms frames), in proportion to their length. So the
  silences of the recording stay free of words, which is what **Find pauses** needs. The word
  times are approximate (seconds, not frames); for frame-accurate word cuts transcribe instead.
- If the recording started later or earlier than the meeting, set `offsetSeconds` (the meeting
  time of the recording's first frame, negative when the recording started first). The result
  warns when the meeting's length and the recording's length differ by more than two minutes.

Params: `path` or `text`, `item` (else the targeted clip's media), `offsetSeconds`, `language`
(default `de`), `align` (default true; false spreads each block evenly). One undo step.

## Commands

| Command | What it does |
|---|---|
| `transcript.importMeet` | Import a Google Meet transcript (`.docx`, `.txt` or `.md`) as the clip's transcript, see above. |
| `transcript.downloadModel` | Download the speech model; `background: true` returns a `job` id at once (progress in `jobs.list`, stop with `jobs.cancel`). |
| `cleanup.findPauses` | Propose silences in the transcript (before the first word, between words, after the last) of at least `minSeconds` (20) with `keepSeconds` (0.5) of air left on each side, split where the picture changes. The picture is sampled every `stepSeconds` (1) at 1/8 size; a sample counts as a change when more than `motionArea` (0.002, about one cell of a 32×18 grid) of the grid cells changed their mean brightness by more than `motionLevel` (6 of 255). `motion: false` uses the sound alone. Replaces the pending automatic pauses; decided ones stay. |
| `cleanup.transcript` | The sequence transcript as numbered chunks (`from`/`to` word indices, `at` time, `speaker`, `text`), paged with `offset`/`limit`; `next` is the following page's offset. For agents. |
| `cleanup.suggest` | Add suggestions: each with `from`/`to` (word indices), `start`/`end` (ticks) or `startSeconds`/`endSeconds`, plus `category` (`technical`, `waiting`, `pause`, `other`), `reason` and optionally `excerpt` (else the words in the range). `replace: true` first drops the pending agent suggestions. Invalid entries are reported in `errors`, the rest are added. |
| `cleanup.list` | All suggestions (times in ticks and seconds, category, reason, excerpt, status, source) and per-category totals. |
| `cleanup.setStatus` | `status` (`accepted`, `rejected`, `pending`) for `ids`, or for every suggestion matching `category` and/or `from` (current status), or `all: true`. |
| `cleanup.update` | Change one suggestion's `start`/`end` (or `startSeconds`/`endSeconds`), `category`, `reason`, `status`. `merge` joins repeated updates into one undo step (a drag). |
| `cleanup.remove` | Delete suggestions (`ids`, `category`, `from`; none = all). |
| `cleanup.apply` | Ripple-delete the accepted ranges (merged) on all unlocked tracks, drop them from the list and move the rest with the edit. |

Suggestions are stored with the sequence (`Sequence::cleanup`, in sequence time), so they are saved
with the project and survive closing it mid-review. Every change is one undo step.

## Limits

- Pauses come from the transcript. If speech recognition invents words in a silence (Whisper
  sometimes does in long quiet stretches), that silence is split there; check the transcript.
- In a Meet recording that shows the participants' cameras, moving faces count as a picture
  change and keep a silence. Raise `motionLevel` / `motionArea`, or use `motion: false`, if too
  little is found.
