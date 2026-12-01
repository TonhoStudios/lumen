# 0.14.0

## New features

- Keyboard editing in `<textarea>` with a visible caret, character and word selection, replacement, deletion and newline insertion.

## Improvements

- The Win32 backend decodes UTF-16 surrogate pairs. The X11 backend handles Portuguese dead keys and shifted symbols.

## Fixes

- Textarea painting and accessible values preserve repeated spaces, blank lines and line breaks.
