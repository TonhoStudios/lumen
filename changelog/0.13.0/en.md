# 0.13.0

## New features

- Added a four-guide catalog served over local HTTP with keyboard filtering, retry after failure and history navigation that restores the habitat, focus and scroll position.

## Improvements

- The window processes concurrent filters with `fetch().then(...)`. The catalog discards stale responses when the selected habitat changes.

## Fixes

- Enter and Space dispatch a `click` event on focused HTML buttons.
