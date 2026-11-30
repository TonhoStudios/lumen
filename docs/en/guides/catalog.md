# Interactive catalog

From the repository root, serve the four field guides with Python 3. On Linux, use `python3` if needed.

```bash
python -m http.server 8000 --bind 127.0.0.1 --directory examples/catalog
```

In another terminal, open the catalog.

```bash
cargo run -p lumen-cli -- open http://127.0.0.1:8000/index.html
```

Use Tab to focus **Coast** and Enter or Space to filter. Press Tab and Enter to open **Tide pools**. Return with Alt + Left. The catalog restores the category, scroll position and focus on **Tide pools**. The next Tab selects **Dune grass**. If loading fails, activate the habitat button again.

## Regression test and performance baseline

```bash
cargo test -p lumen-engine --test catalog -- --nocapture
```

The test serves the same files over loopback HTTP on an ephemeral port. It holds the first response, injects an HTTP error and invalid JSON for the second habitat, then releases the old response after recovery. It checks the visible habitat and keyboard navigation through to the second guide.

The 0.13.0 Windows baseline uses the unoptimized test profile, a 360 × 140 headless window and the median of five consecutive runs. Initial load through reading the displayed habitat took **65.91 ms**. Keyboard filter activation through reading the updated habitat took **4.84 ms**. For the M20 comparison, repeat the command with the same profile, data and dimensions.
