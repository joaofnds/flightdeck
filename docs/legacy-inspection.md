# Inspect a recording made by Flightdeck 0.3.54

Use the [0.3.54 release](https://github.com/joaofnds/flightdeck/releases/tag/0.3.54)
on Apple silicon running macOS 14.4 or later. This reader opens recordings
saved by that version in the ring and saved-minute format. The default root
was `~/Library/Application Support/Flightdeck/flightdeck.recording`.
The files recorder uses a separate directory. For another version, use
its matching reader.

Quit the old app and let its recorder finish saving. Keep a private backup of
the **entire** recording before upgrading. Inspect a copy of that backup. The
copy needs the registry, retention metadata and saved minutes, including
their hard links. The backup can only show readings saved to disk.

Even in **Saved recording** mode, 0.3.54 advances the saved retention clock
and applies the old retention period. It can show an empty chart without
an error even when the readings are still on disk. A longer period in the
new app's Settings has no effect on this reader.

The commands below temporarily move `retention/clock` out of the disposable
copy so the reader shows all surviving readings, including those past the old
limit. They verify the copy before and after viewing, restore its clock and
compare both directories with the original backup manifest. **Never move
the clock in your recording or backup.** This cannot recover deleted files.

In Terminal, replace the example path with the absolute path of your backup.
The commands use a separate temporary directory, check the release archive's
SHA-256 before extraction and verify the copy against the backup. No installation
is needed. Stop if the backup contains symbolic links or special files.

```sh
(
  set -e
  set -o pipefail
  umask 077
  backup="/path/to/backup/flightdeck.recording"
  test -d "$backup" && test ! -L "$backup" || exit 1
  unusual=$(find "$backup" ! -type d ! -type f -print -quit)
  test -z "$unusual" || exit 1
  work=$(mktemp -d "${TMPDIR:-/tmp}/flightdeck-inspect.XXXXXXXX")
  printf 'Private inspection directory %s\n' "$work"
  cd "$work"
  archive=Flightdeck_0.3.54_aarch64.zip
  curl --fail --location --output "$archive" \
    "https://github.com/joaofnds/flightdeck/releases/download/0.3.54/$archive"
  echo "c1d475a58e6bc73f4e36610a75db95e6062092e7e65944cefb77afb853e1be0a  $archive" | shasum -a 256 -c -
  unzip -q "$archive"
  copy="$work/copy.recording"
  mkdir "$copy"
  mtree -c -p "$backup" -k type,sha256digest,mode,nlink > manifest
  tar -cf - -C "$backup" . | tar -xpf - -C "$copy"
  mtree -p "$copy" -f manifest

  clock="$copy/retention/clock"
  if test -e "$clock"; then
    test -f "$clock"
    mv "$clock" "$work/saved-clock"
  fi
  mtree -c -p "$copy" -k type,sha256digest,mode,nlink > inspection
  result=0
  HOME="$work" CFFIXED_USER_HOME="$work" TMPDIR="$work" \
    Flightdeck.app/Contents/MacOS/flightdeck --recording "$copy" --page cpu --seconds 600 || result=$?
  mtree -p "$copy" -f inspection || result=1

  if test -f "$work/saved-clock"; then
    test ! -e "$clock"
    mv "$work/saved-clock" "$clock"
  fi
  mtree -p "$copy" -f manifest
  mtree -p "$backup" -f manifest
  exit "$result"
)
```

Launch the executable with `--recording` every time. Opening the bundle directly
or adding `--start-collector` can start recording. Confirm the window says
**Saved recording**. In **CPU & Processes**, hover over a spike and click to
pin its second. A brief spike can look smaller on the 15-minute chart.
Use Left and Right to step through the individual seconds and Return to pin
one. With VoiceOver, adjust the **CPU activity history inspection** slider.
Check the reading and time against the event you remember.
The time limit keeps this reader from using your current desktop preferences.

Quit the reader or wait ten minutes for the final comparison. A successful
`mtree` comparison prints nothing. If the check reports a difference or the
reader shows a gap or an error, keep the backup intact. If interrupted,
quit the reader and start again from the backup. Never use the temporary
copy for recording. Remove only the printed inspection directory when you
finish or abandon an attempt. It contains private data.
