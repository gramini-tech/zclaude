---
description: Build an app, run it in the iOS Simulator and use it: launch, read the screen, tap, type, screenshots, logs. Needs a Mac with Xcode.
---
# iOS Simulator

`xcrun simctl` starts simulators and apps; `axe` reads the screen and touches it. Is `axe` missing,
ask the user for a yes to `brew install cameroncooke/axe/axe`. Without it you see, but touch nothing.

1. Pick one: `xcrun simctl list devices available -j`. A booted one comes first. Else
   `xcrun simctl boot <udid>` and `xcrun simctl bootstatus <udid> -b`. Name the udid in every command:
   `booted` picks any of several. Shut down at the end only what you booted.
2. Build into one folder: `xcodebuild -scheme <s> -destination 'id=<udid>' -derivedDataPath <the
   project's own build folder> build`. Errors stand at its end.
3. `xcrun simctl install <udid> <path>.app`, then `xcrun simctl launch --terminate-running-process
   <udid> <bundle id>`. The id is in the app: `plutil -extract CFBundleIdentifier raw <app>/Info.plist`.
4. Look: `axe describe-ui --minimal-keys --udid <udid>` gives the elements as JSON; `xcrun simctl io
   <udid> screenshot tmp/screen.png` a picture that `look` shows you. Read the elements first, and the
   picture for how it looks.
5. Touch: `axe tap --id <id> --udid <udid>` or `--label <text>`, with `--wait-timeout 5` for what comes
   late; `axe type '<text>'`, `axe gesture scroll-up`, `axe key 40` for Return. Places are points of the
   screen, never pixels of the picture. Nothing says that the app took it: look again.
6. Logs: `xcrun simctl spawn <udid> log show --last 2m --style compact --predicate
   'process == "<name>"'`. A crash: `~/Library/Logs/DiagnosticReports`.

Also: `simctl openurl` (links), `privacy grant` (permissions, before they are asked for), `ui <udid>
appearance dark`, `status_bar`, `push`. Done means that you saw the change in the running app.
