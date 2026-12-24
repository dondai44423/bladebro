# Tool guide

[Bladebro README](../README.md) · [Setup](setup.md) · [Architecture](architecture.md)

MCP exposes exactly five tools. The CLI uses the same handlers and adds shell-friendly shortcuts such as `nav`. Run `bladebro help --json` for the installed binary's schemas or `bladebro help act --json` for the action catalog.

## Act

Target a control by ref, selector, label, text, or coordinates. Use a fresh ref after navigation or a tab switch. Open shadow roots are covered by selector matching. When equally ranked matches are returned, use a ref, a unique selector, or a one-based `nth`.

| Goal | MCP action or option |
|---|---|
| Open or revisit a page | `navigate`, `back`, `forward`, `reload` |
| Interact with controls | `click` (`button`, `double`/`click_count`, `modifiers`), `drag`, `check`/`uncheck`, `type` (`append`), `fill`, `clear`, `select`, `press` |
| Inspect a live value | `read` with `format: "json"` for control values and options |
| Reveal or wait for content | `hover`, `scroll` (`direction`, target `ref`/`selector`), `wait` (`text-gone`, `selector-gone`, `element-gone`, `url-change`, `network-idle`) |
| Work with files | `upload` (single or `paths` array, hidden dropzones, label addressing), `download`, `pdf` |
| Read across a list | `collect` for scrolling lists (supports `format: "json"` and `block`), `paginate` for a Next control |
| Run page scripts | `eval` (supports top-level `await`, `ref`/`selector`, `format: "json"`) |
| Combine a fixed series | `batch`; use `run` for branches, loops, and `save_as`/`{{var}}` interpolation |

```sh
bladebro act click --text 'Continue'
bladebro act click --selector '#item' --button right
bladebro act drag --selector '#card' --to-selector '#done'
bladebro act check --label 'Accept terms'
bladebro act scroll down
bladebro act read --label 'Country' --format json
bladebro act wait text-gone 'Loading...'
```

Use `url` (and optional `block`) on supported actions to navigate before interacting. Targeted key presses check focus and only activate a background tab; `press` supports `F1`–`F12` and macOS editing chords (`Meta+a`/`c`/`v`/`x`/`z`/`Shift+z`). `Plus` types `+`. An invalid follow-up key stops a composed action before typing. `type` with `append: true` appends without clearing, fails fast on `readonly` fields, and drives range sliders, color pickers, and date/time inputs natively. `check` and `uncheck` are idempotent on native and ARIA checkboxes/switches. `drag` drags from any element or coordinates to any destination element (including non-button cards and dropzones) or coordinates with biometric pointer motion. Use `act click` for pointer input. When the center is covered, Bladebro checks exposed parts of the same control, including wrapped lines and frame boundaries. Calling `element.click()` in `eval` sends a synthetic event. An accepted click or submit dispatches once, even if the DOM stays quiet. If a disconnect makes a mutation's outcome unknown, inspect its destination before sending another action. Navigation failures caused by empty-body HTTP error responses report the exact status code, reason, and `Retry-After` header when present; landed 4xx/5xx pages attach an `http:` notice. `fill` fields accept optional `nth` and `role`, and `submit` accepts refs, text, or `selector=`/`ref=`/`text=` prefixes.

Wait for a specific selector, control or text when a page loads in stages. A page marked `settling` can still change. `settle` requires DOMContentLoaded and 110 ms without structural or text changes. `network-idle` and `network` require 300 ms with no tracked requests. WebSockets and EventSource streams are excluded. A timeout fails the step or takes its `else` branch in a plan. A disappearance check that reaches 20,000 nodes or 400 shadow and frame roots without proving absence reports the limit.

`read` inspects live control values, including toggle state and select labels. With `format: "json"`, a field can also report a failed constraint such as `patternMismatch` and the applicable pattern, length, range, step or accepted file types. Large results can be offloaded. Select choices include blank options and identify the current choice even beyond the preview. Model changes, nearby controls and automatic typing reports hide password values. An explicit `act read` can return the actual password. An upload resolves hidden `<input type="file">` dropzones, accepts multiple files via `paths`, and verifies delivery in the page. A popup opened by a click or `eval` reports its tab ID. Switch tabs explicitly before acting in it. Refresh refs after switching.

`act pdf --path report.pdf` resolves a relative path in the calling directory, including inside CLI plans. An existing file is never replaced. Use a new filename for each export.

`paginate` takes a Next target such as `text=Next`, an extraction mode, and a page cap, forwarding `nth`/`role` and reporting live URLs. `collect` scrolls a list (falling back to nested scrollable containers when the window does not scroll), honors `block` and `format: "json"`, and deduplicates the records it observes. `download` saves a browser attachment by default (honoring `timeout` and deduplicating conflicting filenames). For an HTTP response body without browser credentials, use `body: true` (32 MiB max, respects `timeout`).

`slim: true` requests verdict-only output for successful input actions. It can be inherited by batch or run steps. Explicit reads and failures keep their detail. Batch stops on the first runtime error.

## See

| Read | MCP options |
|---|---|
| List controls and their refs | `mode: "model"` (default), optional `filter` |
| Read main text | `mode: "content"` |
| Scan headings | `mode: "outline"` |
| Find text or inspect a subtree | `find`, `scope` |
| Extract records | `extract: "auto"`, `"links"`, `"forms"`, or `"json"` with a template |
| Inspect changes or logs | `changes: true`, `logs: "console"`, `"network"`, or `"xhr"` |

```sh
bladebro see content https://example.com
bladebro see model --json
bladebro see extract links --json
```

Pass `url` (and optional `block`) on `see` to navigate and read/extract in a single call. The model can fold navigation/footer items and list omitted controls by role. Use `filter` for roles, names, landmarks or control states. Comma-separated filters match any entry.

- `bladebro see --filter :invalid` shows fields with a failed native constraint or an ARIA error, without firing validation events. The model covers controls in and near the viewport.
- `:focused`, `:required`, `:checked` and `:disabled` select the corresponding controls. `extract: "forms"` includes field requirements and errors without field values or custom validation messages.
- `find` searches beyond the viewport. If more than 30 controls match, JSON includes the best 30, the full `total` and `complete: false`.

Auto extraction has site-aware paths for Reddit, X, GitHub (repos, issues, PRs, releases, search), Hacker News (stories and comment threads), YouTube (search, feeds, watch pages), Google/DuckDuckGo/Bing search, Stack Overflow/Stack Exchange, Wikipedia, Amazon search, arXiv/PyPI/npm/crates.io, products, and schema.org JSON-LD detail pages. A partial thread carries completeness and fallback information. `preview: true` shows an auto extraction's detected fields before you request rows.

`logs: "xhr"` lists the deduplicated fetch/XHR endpoints a page called — method, status, the full URL with its query intact, and request header names only — with failures first. `format: "json"` returns structured JSON for `extract`, `artifact`, `changes`, `find`, and all `logs` (`console`, `network`, `xhr`); `clear: true` empties the selected log ring, and reads past 30 endpoints (or 12 KB in JSON mode) offload to an artifact.

Choose one read per call. Combine `mode: "content"` with `scope` for Markdown from one subtree. Conflicting reads fail before navigation or log clearing. Templates traverse open shadow roots and same-origin frames. Rendered text is the default. A field with `raw: true` includes hidden text. Check `__blade_meta` for incomplete scans or row limits.

Large reads return a file path. Top-level `see` can page that file without starting Chrome. Use `artifact` with `format: "json"` to receive a `data` string and a character offset. Join the strings before parsing. For JSON lists, add `items: true` to page whole rows, up to 500 rows or 200,000 bytes of row data per call. Follow the returned `next_offset` until null. JSON notices can wrap a result as `{data,note}`.

## State

| Area | Operations |
|---|---|
| Tabs | `tabs`, `open-tab`, `switch-tab`, `close-tab` |
| Cookies | `cookies`, `set-cookie`, `del-cookie` |
| Web storage | `ls`, `ss`, `set-ls`, `set-ss`, `rm-ls`, `rm-ss` |
| Named sessions | `save`, `load` |
| Resources and output | `block`, `compress` |

```sh
bladebro state tabs
bladebro state open-tab https://example.com
bladebro state compress status
```

Named sessions save cookies and storage. Return to the saved origin before loading, then reload as needed. Cookie and storage reads keep full values, using artifacts for large results. Passing a bare domain to `state cookies` (for example `bladebro state cookies example.edu` or MCP `domain: "example.edu"`) reads browser-wide cookies for that domain, its subdomains, and matching wildcard parent cookies; passing a full URL (`https://...`) reads cookies sent to that URL; omitting both reads the current page's cookies. Treat browser profiles, named sessions, and artifacts as private. An empty string is a valid explicit value for a storage write.

## Run

Use `act batch` for a straight sequence. Use `run` for conditions, loops, or reads and tab changes in the same plan. For example, save these steps in `steps.json`.

```json
[
  {"action":"navigate","url":"https://example.com"},
  {"action":"wait","condition":"text","text":"Example Domain","timeout":10},
  {"action":"see","mode":"content"}
]
```

```sh
bladebro run @steps.json
```

For MCP, wrap the array in a `steps` field. Plans validate every static step before the first effect, including unchosen branches. A plan accepts up to 1,000 static steps and 32 nesting levels. A `while` requires a test and step array and accepts a maximum of 100 iterations. `optional: true` allows a runtime failure to be recorded and execution to continue locally. Completed actions remain in effect if a later step stops.

Use `condition: "text"` for page prose and `condition: "element"` for a control name or role. A loop resolves `{{name}}` again each iteration. `save_as` captures a step result, including the full value from `eval` or the tab ID from `open-tab` and `switch-tab`. A plan holds up to 8 MiB of saved values. Each step can insert up to 8 MiB of substitutions.

A saved JSON result supports scalar lookups using JSON Pointer. This plan inspects the highest-ranked match in one call.

```json
[
  {"action":"see","find":"Country","format":"json","save_as":"fields"},
  {"action":"read","ref":"{{fields#/matches/0/ref}}","format":"json"}
]
```

Array indexes start at zero. Escape `~` as `~0` and `/` as `~1` inside a key. Strings, numbers and booleans become text. A missing path, null, array or object fails the step before it acts. For an artifact, page the data first.

For machine output, MCP `format: "json"` on `run` reports overall `completed` or `stopped` status with one-based top-level steps and their outcomes. Set formats on individual reads when you also need structured step data. CLI `--json` controls the outer command envelope.

## Vision

```sh
bladebro vision --marks --format webp --quality 75 --json
bladebro vision --full-page
bladebro vision --ref e12
```

MCP returns an image block (`png`, `jpeg`, or `webp`). The CLI saves the image with the matching extension and reports `image_path`. Use `format` (`png` default, `jpeg`, `webp`) and `quality` (1–100) to shrink screenshots, `full_page: true` to capture the full scrollable document, `ref`/`selector` to crop to a single element, and `marks: true` to overlay numbered ref badges. Use `see` when text and element refs suffice.

## CLI results and lifetime

On Linux and macOS the CLI shares a daemon by default. If the connection fails, the command reports the failure. `--no-daemon` requests a separate browser explicitly. Windows CLI commands run separately. Use MCP to retain tabs on Windows. With the `--json` flag, stdout contains one object with `ok`, `is_error`, and `text`, plus `image_path` for a saved screenshot. Exit codes are 0 for success, 1 for execution failure, and 2 for usage errors. Logs go to stderr.

On Unix, `bladebro stop` closes the daemon and its owned browser. A running daemon retains its launch settings, so stop it after changing browser configuration. For an independently running debug browser, use the attach workflow described in [Browser modes](browser-modes.md).
