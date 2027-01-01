<p align="center"><img src="docs/images/glaux-logo.png" alt="Glaux" width="480"></p>

# Glaux: A Lightweight DAW for Making Music with AI

[日本語](README.md) | English

**A simple, lightweight desktop DAW for making music together with AI** (Rust + Tauri + Svelte 5).
Ask in the chat — "write a 4-bar bassline", "make only the chorus bigger" — and the AI edits the project directly, with changes showing up on the timeline right away.

<p align="center">
  <a href="#features">Features</a> ·
  <a href="#getting-started-windows">Getting started</a> ·
  <a href="https://cetusk.github.io/Glaux/?lang=en">User Manual</a> ·
  <a href="#connect-from-an-mcp-client">MCP</a> ·
  <a href="#use-it-in-godot-4">Godot</a> ·
  <a href="#structure">Structure</a> ·
  <a href="#bundled-components-and-license">License</a>
</p>

![The timeline with the AI chat and edit history (the UI is in Japanese)](docs/images/screenshot-timeline.png)

> [!NOTE]
> This is an experimental personal project, mainly tested on Windows 11 (on Linux only the core and engine are built and tested; macOS is untested).
> Features and the file format may change without notice. The UI defaults to Japanese, and the in-code documentation is in Japanese.
> Click **English** at the top right of the main window to switch the whole app and the AI's replies to English (also in Settings → General → Language).

## Features

The screenshots show the Japanese UI; the whole app can be switched to English.

### Compose with AI

Work with Claude (Claude Code), GPT (Codex CLI), or Gemini (Gemini CLI). The AI edits the project directly through Glaux's own tools, and the results show up on screen right away.

- **One shared history** — Human and AI edits sit in the same history, and you can undo an AI's whole turn at once. For any edit, you can compare before and now at matched loudness
- **The AI can listen** — It measures loudness, frequency balance, key and chords, rhythm, timbre and clashing notes by itself, and checks its work before reporting
- **It asks before writing** — When the key decisions are unclear, the AI asks with multiple-choice questions first (or type `/goal` to leave it up to the AI). You can edit and resend a message; the conversation and the song rewind to just before it
- **Narrow the target** — Select a section, part or clip before asking, and the request applies only there
- The UI and the AI's replies can be in Japanese or English

### Design the song

![The design view: the plan for the whole song and for each section (energy, each part's register and role) next to what the song actually does](docs/images/screenshot-design.png)

See the plan for the whole song (genre, mood, the shape of the energy) and, per section, the energy curve, each part's register and each part's role,
side by side with what the song actually does, and edit them in place.
The AI reads where the song drifts from the plan when it writes and revises, and keeps the notes you locked and the bars you edited by hand.

### Compare proposals by ear

![Switching between the current song and the AI's proposals at matched loudness](docs/images/screenshot-proposals.png)

For changes that come down to taste, the AI leaves the song untouched and offers "proposals". Switch between the current song and up to four proposals
at matched loudness without losing your place, then adopt the one you like. An adoption can be undone in one step from any screen.

### Write and record

![The piano roll with the other parts shown faintly behind](docs/images/screenshot-pianoroll.png)

- Piano roll (other parts shown behind, velocity, hand-drawn pitch curves, quantize, swing), drum kit, guitar fretboard
- MIDI keyboard input and recording, MIDI file import/export
- Audio recording, humming-to-MIDI, stem separation, tempo-following audio clips

### Make sounds

![The sound editor: shaping a wavetable while watching how the waveform and harmonics change](docs/images/screenshot-sound-editor.png)

- **15 built-in instruments** — subtractive, FM, 4-operator FM, wavetable, additive, granular, drums, plucked string, acoustic strings (modeled pianos, acoustic guitars and upright bass), bowed strings (modeled violin to double bass), winds and brass (modeled flute, clarinet, sax, trumpet and French horn), acoustic percussion and foley (modeled snare, kick and toms, cymbals, timpani, marimba, struck objects, footsteps), electric guitar & bass (modeled Strat, Les Paul, Tele, semi-hollow, Jazz & Precision bass), sampler, SoundFont / SFZ
- **Sound editor** — Shape wavetable, additive, 4-operator FM, granular, sampler and SFZ sounds while watching the waveform, harmonics and modulation routing. You can also ask the AI in words, like "make it fatter"
- **Acoustic instruments** — A General MIDI SoundFont (128 instruments) is installed automatically on first launch. Free SFZ instruments can be downloaded from the instrument picker
- **Plugins** — CLAP / VST3 support. Free plugins such as Surge XT, Dexed and OB-Xf can be installed from their authors' official releases with "Get free plugins" (Windows)

### Mix and finish

![The mixer and the effect node view](docs/images/screenshot-mixer.png)

- **Mixer** — See every track as a vertical strip with volume, pan, sends and meters
- **44 effects** — EQ, 8-band EQ, dynamic EQ, resonance suppressor, virtual bass, compressor, analog compressor (1176 FET / LA-2A optical / SSL VCA), multiband compressor (with OTT-style upward compression), transient shaper, limiter, clipper, gate, de-esser, saturation, stereo width, reverb (with metallic, ducking and freeze modes), spring / plate reverb, convolution reverb, delay, tape / BBD delay, chorus, phaser, trance gate, ring modulator, disperser, frequency shifter, metallic resonator, pitch correction, harmonizer, vocoder, granular delay, tube amp (WDF, 5 cabinets), drive pedals (TS / RAT / Fuzz Face / Klon), recording studio and microphones (room, placement, mic type, distance), and more
- **Node view** — Effects are cards you place freely and connect with cables, including splitting and merging (e.g. dry + reverb in parallel). Good settings can be saved as effect presets for other songs
- **Monitor** — See the stereo image (goniometer and correlation) and listen in mono, side only, swapped, or with headphone crossfeed (never included in exports)
- **Export** — WAV / FLAC (full mix or per-track stems), loudness targets for streaming and broadcast (-14 / -16 / -23 LUFS), MIDI, for games, and as a sound-effect song

### Play it in games

A Godot 4 extension plays your songs in-game and syncs enemies or hit judgement to the beat. Sound effects can follow the chords of the background music ([details below](#use-it-in-godot-4)).

### Designed for AI

A project is a folder of readable JSON. Every edit goes through the same command API with full undo, and the built-in MCP server lets other MCP clients edit the same song.
See [`docs/CAPABILITIES.md`](docs/CAPABILITIES.md) (Japanese) for what the AI can do and which genres it can make.

## Getting started (Windows)

### Use the app

Download one of these from [Releases](https://github.com/cetusk/Glaux/releases). The only runtime requirement is WebView2 (included in Windows 10 / 11).

| File | What it is |
|---|---|
| `Glaux-<version>-windows-x64.exe` | Standalone executable (put it anywhere) |
| `Glaux-<version>-windows-x64-setup.exe` | Installer (per-user, no admin rights, adds a Start menu entry) |

The files are not code-signed, so Windows may show "Windows protected your PC" the first time. Click "More info" → "Run anyway".

On first launch, Glaux automatically downloads a General MIDI SoundFont (128 sounds such as piano, strings and brass).
A setup check also shows whether audio output, the AI chat CLI and a SoundFont are available, and lets you
fix what is missing on the spot (for example, download a General MIDI SoundFont). You can also open the demo song from there.
A walkthrough (in Japanese) is in [`docs/GETTING_STARTED.md`](docs/GETTING_STARTED.md), the full user manual in [Online User Manual (GitHub Pages)](https://cetusk.github.io/Glaux/?lang=en) / [`docs/USER_MANUAL.md`](docs/USER_MANUAL.md) (offline HTML: [`docs/USER_MANUAL.html`](docs/USER_MANUAL.html)), and common problems in [`docs/TROUBLESHOOTING.md`](docs/TROUBLESHOOTING.md).

### Build it yourself

```bat
scripts\build-release.bat
```

This creates the standalone executable and the installer in `release\`.

### Run from source

Requirements: [Rust](https://rustup.rs) 1.89+ / [Node.js](https://nodejs.org) LTS

```bat
scripts\glaux-app.bat [C:\path\to\MySong.glaux]
```

### Set up the AI chat

The chat uses a CLI installed and signed in on your PC. Switch between them at the top left of the chat panel.

| Partner | CLI | Setup |
|---|---|---|
| Claude | [Claude Code](https://claude.com/claude-code) | Install and sign in |
| GPT | [Codex CLI](https://github.com/openai/codex) | `npm i -g @openai/codex` → `codex login` |
| Gemini | [Gemini CLI](https://github.com/google-gemini/gemini-cli) | `npm i -g @google/gemini-cli` → run `gemini` once and sign in |

Pick a model from the list. For a new model that isn't listed yet, enter its name in Settings > AI or with "Enter a model name…" above the chat ("Get list from CLI" in Settings also adds the models that CLI can use).

The AI can only use Glaux's tools — it cannot read or write files on your PC or run commands.

## Connect from an MCP client

While the app is running, an HTTP MCP server listens at `http://127.0.0.1:41920/mcp`
(when several Glaux windows run at once, the later ones take the next free port, 41921 and up; the "MCP" item in the status bar shows it).

```bat
claude mcp add --transport http glaux http://127.0.0.1:41920/mcp
```

For Codex, add `[mcp_servers.glaux]` with `url = "http://127.0.0.1:41920/mcp"` to `~/.codex/config.toml`.
To use it without the app, run the stdio server: `scripts\glaux-mcp.bat <song folder>` (the same song can't be open in the app at the same time).

<details>
<summary>Tools (129)</summary>

| Group | Tools |
|---|---|
| Basics | `get_project` `apply_commands` `undo` `redo` `checkpoint` `revert_to` `revert` `get_history` `get_changes` `list_params` `get_guide` `ask_user` |
| Arrangement | `set_song_plan` `get_design` `propose_design` `suggest_progression` `write_transition` `duplicate_clips` `insert_bars` `delete_bars` `change_meter` `metric_modulation` `hemiola` `shape_automation` `write_wobble` `bounce_track` `resample_to_sampler` `export_audio` `export_midi` `export_musicxml` |
| Analysis | `critique_arrangement` `critique_mix` `critique_melody` `analyze_melody` `analyze_audio` `check_distortion` `compare_mix` `review_edits` `master_mix` `analyze_harmony` `check_clashes` `analyze_rhythm` `analyze_beats` `analyze_reference` `analyze_reference_skeleton` `compare_with_reference` `transcribe_reference` `infer_physical_performance` `analyze_sound` `compare_sounds` `match_sound` `refine_by_words` |
| Notes | `transpose_notes` `shift_notes` `swing_notes` `quantize_notes` `scale_velocity` `transform_notes` `develop_motif` `write_melody` `write_drums` `write_chords` `write_arpeggio` `write_bassline` `apply_groove` `add_ghost_notes` `write_polyrhythm` `write_polymeter` `set_meter_feel` `pitch_gesture` `set_vibrato` `add_ornament` `melody_lead` `note_dynamics` `strum_chord` `drum_rudiment` `articulate_notes` `tremolo` `glissando` `shape_phrase` `write_tihai` `sustain_pedal` `set_note_condition` |
| Sounds | `recommend_sound` `design_sound` `mutate_sound` `shape_sound` `set_character` `apply_recipe` `modulate` `set_layer` `set_macro` `list_presets` `save_preset` `load_preset` `delete_preset` `find_similar_presets` `list_soundfonts` `set_soundfont_instrument` `make_wavetable` `describe_wavetable` `wavetable_library` |
| Effect presets | `list_effect_presets` `save_effect_preset` `load_effect_preset` `delete_effect_preset` |
| CLAP | `list_plugins` `list_plugin_presets` `load_plugin_preset` `plugin_state` `refine_plugin_params` |
| Melody plans | `plan_melody` `realize_melody` `revise_melody` `save_plan` `edit_plan` `delete_plan` `get_plan` `plan_log` `undo_plan` |
| Audio | `import_sample` `import_wavetable` `import_ir` `import_audio_clip` `import_midi` `import_musicxml` `transcribe_audio` `separate_audio` `edit_audio_clip` |

</details>

## Use it in Godot 4

The `GlauxPlayer` node plays a `.glaux` song and emits beats, markers and notes as signals, timed to what the player actually hears.
It can also play sound effects in the key and chord of the background music. Songs that use CLAP plugins or SFZ can be exported
with Export → For games, which writes a copy with those tracks rendered to audio into your game's `songs/`. Unzip `glaux-godot-addon-<version>.zip` (Windows and Linux)
from [Releases](https://github.com/cetusk/Glaux/releases) and put `addons/glaux` in your game project.
See [`docs/GODOT.md`](docs/GODOT.md) for building the add-on yourself
and the add-on's [`README`](godot/demo/addons/glaux/README.md) for using it in a game (both in Japanese).

## Structure

```
crates/
  glaux-core    Project model, commands, history, harmony and rhythm analysis
  glaux-mcp     MCP server, session, presets
  glaux-engine  Real-time playback, recording, MIDI input, export, audio analysis
  glaux-dsp     Built-in instruments and effects
  glaux-ml      Model inference (transcription, pitch, beats, timbre)
  glaux-clap    CLAP / VST3 plugin host
  glaux-godot   Godot 4.3+ extension
app/            Desktop app (Tauri + Svelte 5)
godot/          Godot demo and add-on build
```

Development: `cargo test --workspace` / `cargo clippy --workspace --all-targets`. Docs and comments are in Japanese; the project is developed together with AI (Claude Code).

## Bundled components and license

The source code and documentation are dual-licensed under **MIT or Apache-2.0** ([LICENSE-MIT](LICENSE-MIT) / [LICENSE-APACHE](LICENSE-APACHE)).

| Component | Distribution | License |
|---|---|---|
| Models (basic-pitch / SwiftF0 / Beat This!) | Bundled ([sources](crates/glaux-ml/models/README.md)) | Apache-2.0 / MIT / MIT |
| Timbre vocabulary (from LAION-CLAP text embeddings) | Bundled | Apache-2.0 |
| Groove templates (aggregated and adapted from Google Magenta's [Groove MIDI Dataset](https://magenta.withgoogle.com/datasets/groove); `crates/glaux-core/data/grooves.json`) | Bundled | CC BY 4.0 |
| LAION-CLAP audio model | Downloaded on first use | Apache-2.0 |
| YourMT3+ multi-instrument transcription model (ONNX) | Downloaded on demand | Apache-2.0 |
| UI icons (Lucide) | Bundled ([full text](app/LICENSE-lucide.txt)) | ISC (partly MIT) |
| General MIDI SoundFont (GeneralUser GS v2.0.3 by S. Christian Collins) | Not bundled; downloaded automatically on first launch (also from the setup check) | GeneralUser GS License v2.0 |
| Free SFZ instruments (8 from [sfzinstruments](https://github.com/sfzinstruments): Osiris Piano by Versilian Studios and Karoryfer Samples, E-Pianos by Greg Sullivan, Big Rusty Drums / Swagbass / Emilyguitar by Karoryfer Samples, Cello by Karoryfer Samples and Bigcat Instruments, MTG Solo Saxophones by MTG, Ixox Flute by Xavier Hosxe) | Not bundled; can be downloaded from the instrument picker (authors and licenses in each folder's `CREDITS.txt`) | CC0-1.0 / CC-BY-3.0 / CC-BY-4.0 |
| Demo song (CyberNeon) | Bundled (made only with the built-in instruments and effects) | Same as above (MIT / Apache-2.0) |
| Other SoundFonts, CLAP / VST3 plugins, Demucs | Not bundled (get them yourself; Surge XT, Dexed, OB-Xf, Six Sines and Dragonfly Reverb can be downloaded from their official releases via "Get free plugins" in the instrument picker) | Their own licenses |
| **Logos and icons** | `assets/` and others | **Not covered by the license above** |

The logos and icons (the Glaux logo, the owl artwork, and images made from them) may only be used to refer to Glaux itself.
Do not modify them or use them as the logo of your own product or fork; if you distribute a fork, give it a different name and logo.
See [`assets/BRAND_GUIDE.md`](assets/BRAND_GUIDE.md) for usage.
