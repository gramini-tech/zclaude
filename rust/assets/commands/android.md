---
description: Build an app, run it in the Android emulator or on a connected phone and use it: launch, read the screen, tap, type, screenshots, logs.
---
# Android

`adb` and `emulator` are in `$ANDROID_HOME`, else `~/Library/Android/sdk` (macOS), `~/Android/Sdk`
(Linux) or `%LOCALAPPDATA%\Android\Sdk`, below `platform-tools` and `emulator`.

1. `adb devices -l`. Is there none, `emulator -list-avds`, then start one with `setsid` or as a
   background command: `emulator -avd <name> -no-snapshot-save`. Ready when `adb -s <id> shell getprop
   sys.boot_completed` says 1. Name the device in every command (`-s <id>`). A phone is the user's own:
   install there only what they asked for. Stop at the end only the emulator that you started.
2. `./gradlew installDebug` builds and installs; `adb -s <id> shell monkey -p <package> 1` launches.
3. Look: `adb -s <id> exec-out uiautomator dump /dev/tty` gives the elements with their `bounds`;
   `adb -s <id> exec-out screencap -p > tmp/screen.png` a picture that `look` shows you.
4. Touch the middle of an element's bounds: `adb -s <id> shell input tap <x> <y>`; `input text
   '<words with %s for each space>'`, `input keyevent KEYCODE_BACK`, `input swipe x1 y1 x2 y2 300`.
   Nothing says that the app took it: look again.
5. Logs: `adb -s <id> logcat -d -t 500 --pid=$(adb -s <id> shell pidof <package>)`; a crash is in
   `logcat -d -b crash`.

Also: `am start -a android.intent.action.VIEW -d <link>`, `pm grant <package> <permission>`, `cmd
uimode night yes`. Done means that you saw the change in the running app.
