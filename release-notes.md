<!--
Release notes for the next release. Fill this in as features land.
It is published as the GitHub release text and shown on rusting-animation.org.
The release workflow resets this file after each release. See docs/releasing.md.

Format:
- First line: one sentence that starts with a verb, e.g. "Adds frame tags and sprite sheet export."
- Sections, in this order, leaving out empty ones: ### New, ### Improved, ### Fixed
- Bullets: - **Feature name**: one sentence. [Docs page](https://rusting-animation.org/docs/...)
-->

Adds an update check, reversing frames and copying and pasting frames in the timeline.

### New
- **Update check**: at launch Rusting tells you when a newer version is out, with a download link or the `brew upgrade` command, and Help → Check for Updates… checks on demand.
- **Reverse frames**: select a block of frames and right-click → Reverse Frames to play them backwards. [Timeline and layers](https://rusting-animation.org/docs/timeline-and-layers)
- **Copy and paste frames**: copy a block of frames with `Cmd/Ctrl+C` and paste it at the playhead or on any frame cell with `Cmd/Ctrl+V`. [Timeline and layers](https://rusting-animation.org/docs/timeline-and-layers)

### Improved
- **Save before closing**: the unsaved-changes dialog shown before quitting, opening or starting a new document now offers Save next to Discard changes and Cancel.
