# 0.15.0

## New features

- HTML forms submit fields via GET and POST with `action`, `method` and submit-button overrides. The response opens in the same window.
- Submitting an incomplete form focuses the first invalid required control. Clicking an associated label activates its control.

## Fixes

- Radio groups with the same name in different forms keep independent selections.
- Cross-origin HTTP redirects drop cookie and authorization headers from the previous request.
