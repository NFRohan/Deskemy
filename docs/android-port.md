# Android

Deskemy on tablets (and phones held sideways): the same Rust app and Slint UI
as on the desktop, in an APK of its own from GitHub releases. No Play Store, no
sync with the desktop app. Developed on the `android` branch and tested on a
Xiaomi Pad 5 (Android 13).

## How it's put together

- **One crate.** `app/` is a library with a thin `main.rs`; Android loads it as
  `libdeskemy_app.so` through NativeActivity. `src/desktop.rs` and
  `src/android/` are the two sides of `platform::…`; everything else is shared.
- **Java** (`app/android/java`): `DeskemyActivity` (what needs the activity:
  permissions, floating window, bars, opening files), `PlaybackService` (the
  media session and notification) and `FileProvider` (lending files to other
  apps). Rust calls `call(op, arg)`; Java answers through `onEvent(name, value)`.
  The Rust UI thread never waits on Java's UI thread: Java's lifecycle calls
  wait on the Rust one.
- **Video**: libmpv from mpv-android's release, rendering into Slint's OpenGL
  context as on the desktop, decoding with `mediacodec`.
- **UI**: `ui/device.slint` holds what the UI needs to know: `touch`, `android`,
  `compact` (narrower than 900 px: the sidebar is icons only, the course panel
  goes under the video), the system bars' insets and the keyboard's height.
- **Files**: Android's folder picker gives no paths, and a course is played,
  indexed and watched by its path. So the app asks for access to all files and
  has a browser of its own (`src/files.rs`). It also shows folders that would
  open in Explorer on Windows.
- **Vendored**: `app/patches/i-slint-backend-android-activity` is Slint's Android
  backend with three changes, each marked "Deskemy": mouse-wheel scrolling, the
  window going away and coming back, and the back gesture.

minSdk 30 (Android 11), targetSdk 35, arm64 only.

## Building

    app/scripts/get-android-libs.sh        # once: libmpv, PDFium
    ANDROID_HOME=… app/scripts/build-apk.sh [--dev]

`--dev` gives "Deskemy Dev" with an id of its own, beside a released copy, signed
with a throwaway key. A release needs `ANDROID_KEYSTORE` and
`ANDROID_KEYSTORE_PASSWORD`: `keys/deskemy-android.p12` and the password in
`keys/deskemy-android.pass`, on the release machine and in its backups, never in
git. **The release key can never be replaced**: Android only updates an app
signed with the same one. The script checks that a release has its certificate
(SHA-256 `4229bc12…5d339578`).

## License

Deskemy's own code is MIT, as elsewhere. The APK as a whole is under the
**GPL, version 3 or later**: the FFmpeg in it is built that way, and Slint is
used under its GPL option. The licenses are in the APK (Settings, Licenses);
`app/android/licenses/README-android.txt` says what's in it and where its source
is. A release's notes say so too.

The touch layout renders offscreen on a computer, like the other snapshots:
`DESKEMY_SNAPSHOT_TOUCH=1` with `DESKEMY_SNAPSHOT_WIDTH`/`_HEIGHT` (the Pad 5 is
1138×711, or 711×1138 upright).

## Compared with the desktop app

| Desktop | Android |
| --- | --- |
| Library, search, tracks, plans, stats, bookmarks, history | The same |
| Add Folder, drag & drop | Add Folder, with the app's own browser; no drag & drop |
| Player: resume, chapters, subtitles, audio tracks, speed, A–B loop, sleep timer | The same |
| Keyboard shortcuts | Work with a keyboard; on touch, a tap shows the controls and a double tap skips 10 s |
| Volume and mute in the player | The device's volume keys |
| Mini player | Android's floating window |
| Screen kept awake | The same |
| – | Background play (Settings): a floating window over other apps, the sound alone with the screen off; media notification. Off, leaving pauses |
| Player in a window or fullscreen | Always fullscreen, sideways for a wide video; a button turns it upright, with the course's contents under the video |
| PDF viewer | The same, with pinch to zoom |
| Other resources | Open in other apps; folders in the app's browser |
| Paste a cover (Ctrl+V) | A Paste button |
| Backup export and import | The same; a backup from a computer keeps its paths, so its courses need "Locate" |
| Updates | Downloads the APK, checks its signature, and Android installs it |
| Auto-rescan | While the app is open |

## Releasing

Not done yet. A release also needs `latest-android.json` (`version`, `url`,
`signature`), kept apart from `latest.json`: desktop copies already out there
refuse a manifest with a format they don't know, so an entry in it would stop
their updates.

## Checklist on a device

- [ ] First run: permission asked for, given, and the browser goes on by itself
- [ ] The folder browser in a folder of hundreds: its names at once, swipes that glide, both ends reached only by going there
- [ ] Import one course, several at once, and one from an SD card
- [ ] Play, seek, speed, subtitles (two languages), chapters, audio tracks, 4:3 and 9:16
- [ ] A lecture opens fullscreen, sideways if it's wide; the rotate button; Back goes to the course
- [ ] Background play on: Home gives the floating window, closing it pauses, back to the app with the picture there; screen off keeps the sound; notification and headset buttons
- [ ] Background play off: Home and screen off pause it, no window, no notification
- [ ] A call or another player pauses it
- [ ] PDF: scroll, pinch (in, out and moving both fingers: the spot stays under them), double tap, links; opening other files and folders
- [ ] Text fields stay above the keyboard
- [ ] Back closes the topmost thing, and leaves the app only from the library
- [ ] Turned both ways on every page, light and dark
- [ ] Backup exported and imported (restarts itself)
- [ ] Update from the previous release
