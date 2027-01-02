# Debugging How a Page Renders

These environment variables help find out why a real page renders differently from a
browser. All of them are off by default. They only write to standard error or to paths you
choose, and never send anything over the network.

## Rendering a page

```sh
cargo run --release -p lumen-cli -- render https://example.org/ out.png --width 1280 --height 900 --settle 1500
```

`--settle` runs timers, transitions and animations for that many virtual milliseconds before
the final frame is taken, drawing up to four frames on the way so that entrance animations
start when their content appears. `--report-memory` prints the peak memory of the render as
`Peak memory: N bytes` (the peak working set on Windows, `VmHWM` on Linux), or
`Peak memory: unknown` where the system does not report it.

### Interpreting stalls and missing content

In `lumen-cli open`, the native window polls for input while a worker processes each page update. Input waits for the next update, so a responsive window may still show the previous frame. In `medium.jsonl`, `WINDOW_SLOW_FRAME` marks the first update still pending after one second. `WINDOW_INPUT_LIMIT` means a backlog filled the input buffer and excess events were dropped. Close requests take priority even when the buffer is full.

Check `medium.jsonl` for two diagnostics when a page stops updating or positions elements incorrectly.

- `SCRIPT_SLOW_TIMER` records the first callback per script context that takes at least one second of wall time, including the following microtasks and observers. When available, the script number matches the numeric prefix in `LUMEN_DUMP_SCRIPTS`. The byte offset locates the function body. The elapsed time can include waiting for resources.
- `SCRIPT_LAYOUT_BUDGET` records the first skipped synchronous layout per layout context. Scripts may temporarily read old rectangles. Layout resumes as the time allowance recovers.

For a possibly blank frame, check `CLI_POSSIBLE_BLANK_FRAME` in `low.jsonl`. A count of zero display items means the frame had no drawing commands. When there are commands, the glyph and zero-opacity group counts can help identify hidden content. These counts alone cannot confirm the cause.

The same note lists counts such as `SCRIPT_TYPE_IN_TRY=12` when a script raised diagnostics inside a `try` block. Look up that code in the low-tier log for the same render. A page can deliberately trigger these errors while checking for browser features. The counts cover the current render across worker threads and do not raise the warning total.

Use `LUMEN_TRACE` to compare individual frames. A completed PNG can still contain an empty app shell. Inspect the image and check for HTTP failures before attributing missing content to layout.

### Checking blurred backgrounds

Inspect `getComputedStyle(element, '::after').filter` when a decorative shape obscures text. A single `blur()` affects the solid background of an unmasked box, including rounded corners. Text, images, descendants and filter chains are outside this implementation. The renderer samples large blurs at a lower resolution and bounds the buffer by the viewport plus the filter margin. It applies the image and frame byte limits. A radius over `max_shadow_blur_px` is capped and produces `SHADOW_BLUR_PX`. Check `CSS_FILTER_UNSUPPORTED` for invalid or unsupported filters.

### Reproducing script failures

For `SCRIPT_HEAP_BYTES` during stream processing, preserve the chunk size, view offset and number of records in a local test. A script that searches for each separator with `Uint8Array.indexOf` should reuse the same buffer. The search consumes one script step per block of up to 256 bytes examined. A long scan can reach `SCRIPT_STEPS` even when heap use stays low. The script heap counter and the process peak reported by `--report-memory` measure different things.

For content revealed by `IntersectionObserver`, allow one tick to sample layout and a second to run the callback. Calling `takeRecords()` first drains the queue. The engine compares the target's rectangle with the viewport or an explicit root, including `rootMargin`. Intermediate clipping containers and occlusion are not modeled. The limit on active intersection observers is the value of `max_mutation_observers`, counted separately. Exceeding it records `SCRIPT_INTERSECTION_LIMIT`.

For `SCRIPT_REGEX_LIMIT`, keep the original flags and line breaks when reducing a failing input. A greedy lookahead such as `(?=.*word)` can reuse the last matching position on the current line. With the `s` flag the scan can span lines. Captures and backreferences use the general matcher. The per-match step limit still applies.

To test a script that inspects drag data, create a `DataTransfer` in the page. Both `items` and `files` update when entries change. Allow a timer tick for `getAsString()`. This exercises script-created data only and does not test dragging a file from the operating system.

## Variables

| Variable | Effect |
| --- | --- |
| `LUMEN_LOG_DIR` | Directory for the four error log files (see [limits and logging](../security/limits-and-logging.md)). |
| `LUMEN_TRACE` | Prints each script as it runs (`exec external script #N`), how long it took, and how long each timer frame took. For each frame it also prints its phases: whether the sheets were parsed again, whether the base styles were kept or for how many elements they were computed again (`frame styles (N elements computed)`, `(all computed)`), and the layout and paint times. It also shows each request a script made, with its kind, host, time and result, without the path or the query. |
| `LUMEN_EVAL` | A JavaScript expression evaluated after the page settles; its value is printed as `EVAL: ...`. Use it to inspect the DOM, computed styles or layout boxes. |
| `LUMEN_DUMP_BODY` | Prints the console messages and the final `document.body.innerHTML`. |
| `LUMEN_DUMP_SCRIPTS` | Directory where every script that runs is saved as `NNNN-name.js`, so the byte offsets in error messages can be looked up in the code that really ran. |
| `LUMEN_SCRIPT_OVERRIDES` | Directory of replacement scripts: a script whose URL ends in a file name found there runs that file instead, for adding logging to a page's own code. |
| `LUMEN_TRACE_ERRORS` | Prints every error object scripts create, including those a page catches and keeps to itself. Use it when a page fails silently. |
| `LUMEN_JS_PROFILE` | File the script profiler writes to when the page's script context ends (see below). |
| `LUMEN_TRACE_DOM` | Prints each DOM method a script calls, with a short description of its first argument. |

## Local probes

A few tests are ignored by default and only run when you ask for them. They read their input from
an environment variable and print what they find:

| Variable | Test | Effect |
| --- | --- | --- |
| `LUMEN_PARSE_PROBE` | `cargo test -p lumen-script --lib probe_parse_dir -- --ignored --nocapture` | Parses every `.js` file under the directory and prints the first syntax error of each, with the code around it. |
| `LUMEN_EVAL_PROBE` | `cargo test -p lumen-script --lib probe_eval -- --ignored --nocapture` | Runs the given script in an empty document and prints its result and console output. |
| `LUMEN_PROBE_URL`, `LUMEN_PROBE_JS` | `cargo test -p lumen-engine --test probe_session -- --ignored --nocapture` | Loads the page in a navigator session, then runs the optional script in it. |
| `LUMEN_PROBE_SCROLL` | `cargo test --release -p lumen-engine --test probe_session probe_scroll -- --ignored --nocapture` | Loads each page (URLs separated by spaces), scrolls it 40 steps and prints the median, 90th percentile and worst frame time, how many compositor tiles a frame paints again (median) and which of the 40 frames was the slowest. With `LUMEN_TRACE=1`, each frame's stages follow, so that frame's line shows where its time went. |
| `LUMEN_PROBE_DIFF` | `cargo test --release -p lumen-engine --test probe_session probe_scroll_diff -- --ignored --nocapture` | Loads the page, scrolls it twice by 40 pixels and prints, in page coordinates, the items of the second frame that the first did not draw the same way (`NEW`, `GONE`), then one `FIXED` line for each range of items drawn where it is in the viewport (fixed content and stuck sticky boxes, which the compositor draws over the page's tiles), with the clip and opacity depth at its start (`0` when the range can be a layer of its own). Items that change while the page only scrolls are what makes the compositor paint tiles again. |
| `LUMEN_KEEP_MEMORY_PAGES` | `cargo test -p lumen-cli --test memory_budget` | Keeps the generated pages of the memory budget test instead of deleting them, so they can be rendered by hand. |

## Finding slow scripts

Scripts have a step budget (`max_script_steps`) and, in the browsing profile, a time budget per
task (`max_script_task_ms`, error `SCRIPT_TIME`). When a page hits either, the warning names the
function that was running, for example *in the function whose body starts at byte 8867 of
external script #34*. To see where the steps go overall, profile the page:

```sh
LUMEN_JS_PROFILE=profile.txt LUMEN_DUMP_SCRIPTS=scripts cargo run --release -p lumen-cli -- render https://example.org/ out.png
```

Every thousandth step is charged to the function that is running and to its caller. The report
first ranks functions by their share of the samples, then ranks function and caller pairs.
Each function is written as `<number> <script name> @<byte offset>`. The number is the one in
the file name `LUMEN_DUMP_SCRIPTS` saved the script under (`0032` is `0032-...js`), and the
offset is where the function's body starts in that file.
