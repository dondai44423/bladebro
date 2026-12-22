# Browser modes

[Bladebro README](../README.md) · [Configuration](configuration.md)

Bladebro can start its own profile, import a copy of an existing one, launch a live profile, or attach to a browser you've started. All modes expose the same five tools.

## Agent browser

The default browser is owned by Bladebro and uses a dedicated profile. Browser state can persist across orderly shutdowns. To isolate a task from your ordinary Bladebro data, set a separate `BLADE_HOME` before launching the CLI or MCP server. `BLADE_FRESH=1` requests an ephemeral profile. Incognito compatibility is a separate mode with different storage behavior. [Storage options](configuration.md#data-and-profiles).

## Your browser

```sh
bladebro rb use
bladebro rb status
bladebro rb on
```

Real-browser mode uses your Chromium-family binary and selected profile. It disables page injection. `rb status` and `rb on` show the display setting. With `rb visible off`, a browser launched by Bladebro runs headless and can report `HeadlessChrome` to sites. Use `rb visible on` to request a window. On Linux without a display, Chrome still launches headless. Attach leaves the running browser’s display unchanged. Page perception, element refs, actions, and the CLI/MCP interface remain available.

| `rb mode` | What Bladebro does |
|---|---|
| `auto` · default | Attaches if a live, reachable debug endpoint is available, otherwise imports and uses a clone. |
| `clone` | Imports your profile into a separate Bladebro-owned copy and automatically refreshes whenever your real browser writes newer logins, cookies, or storage to disk. The source profile can stay open and is left untouched; installed web-app registries are excluded and Linux clones isolate `XDG_DATA_HOME` so desktop `.desktop` launchers stay intact. Persistent disk-flushed logins carry over, while memory-only session/SSO cookies (for example SAML/Shibboleth sessions kept only in a running browser's RAM) do not copy — log in once inside the clone, or use `attach` to share live in-memory sessions. |
| `profile` | Launches on your live profile. Close the browser first. Branded Chrome 136+ refuses remote debugging on its default data directory. |
| `attach` | Connects to an existing debug endpoint (including `DevToolsActivePort`, Chrome 144+ `chrome://inspect#remote-debugging`, and fixed-port Linux browsers). When using the inspect switch, click **Allow** in Chrome within 60 seconds of each new connection. The browser remains caller-owned and stays open when Bladebro detaches. |

For a given install, use `bladebro rb use <id>` and `bladebro rb profile <key>` to select a browser and profile. Recognized Chromium-family installs include Chromium, Chrome (Stable/Beta/Canary), Ungoogled Chromium, Brave, Helium, Arc, Edge, Vivaldi, Opera, Opera GX, and Thorium — including PATH installs and Linux Flatpak exports. Recognition and full runtime verification differ by engine. See the [support matrix](../SUPPORT-MATRIX.md).

For a portable binary or AppImage, launch it once to create the profile, then use `bladebro rb use --binary /absolute/path/to/browser` (and `bladebro rb profile /absolute/path/to/profile` if stored in a custom location). `bladebro rb refresh` forces an immediate re-import and bumps the clone generation — the CLI daemon stops immediately, and any running MCP session relaunches onto the refreshed clone on its next tool call. `bladebro rb forget` removes the imported copy (and refuses while a live clone session is open). If a running browser locks `Cookies` during a clone import (common on Windows), Bladebro surfaces a warning so you can close the browser and run `bladebro rb refresh`. `bladebro rb status --json` exposes `context` (`isolated_agent`, `existing_browser`, or `separate_clone`), `effective_mode`, `clone_generation`, and `live_clone_sessions`.

## Pause and switch back

```sh
bladebro rb pause
bladebro rb resume
bladebro rb off
```

Pause blocks input, navigation, downloads, collection, and tab operations while you take control. Reads, waits, and eval remain available. Resume re-enables input. Turning the mode off switches back to the agent browser. On Unix, switching modes restarts the CLI daemon. MCP applies the change on the next browser call, even if the old tab has closed. It relaunches an owned browser or detaches from a caller-owned one. `rb status --json` reports the current selection and live state.

Real-browser mode can act in authenticated sessions. Choose the profile and account you want the agent to use before handing it control. To leave a caller-owned browser open, use attach mode. Owned launches (both agent and real-browser modes) mute audio by default so media players never produce unexpected sound; opt in with `bladebro audio on` (or `BLADE_AUDIO=1`). For visual and idle behavior run `bladebro help rb` or inspect the current settings with `rb status`.
