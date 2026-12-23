# Form submission

From the repository root, start the example server with Python 3. Use `python3` on Linux if needed.

```bash
python examples/forms/server.py
```

In another terminal, open the form.

```bash
cargo run -p lumen-cli -- open http://127.0.0.1:8000/
```

1. Click **Search guides** with both fields empty. Focus moves to **Topic**. Type “ação” and press Enter. Focus moves to **Region**.
2. Type “sul” and press Enter. The server displays the fields it received via GET.
3. Return with Alt + Left, enter two lines in **Notes** and click **Send request**. The server displays the fields it received in the POST body.

The engine sends named successful controls in document order, including the activated submit button. It preserves repeated names and normalizes line breaks to CRLF. A `submit` listener can cancel navigation with `preventDefault()`, and a `formdata` listener can change what is sent. The example uses local HTTP and runs offline.

## Encodings

`enctype` (or `formenctype` on the button) chooses how a POST form is sent: `application/x-www-form-urlencoded` (the default), `multipart/form-data` or `text/plain`. A GET form puts its fields in the query of the address. `method="dialog"` closes the `<dialog>` around the form. Bodies are bounded by `max_http_body_bytes` and addresses by `max_url_bytes`.

## Clicks and submissions of scripts

A click of the user, `element.click()` and `dispatchEvent(new MouseEvent("click"))` run the same steps (`ScriptContext::click` and `vm/activation.rs`, with the document rules in `lumen_script::forms`). A checkbox or radio button changes before the listeners run and changes back when one of them cancels the event; links, submit and reset buttons, labels and `<summary>` act after the listeners. An `Event` that is not a `MouseEvent` activates nothing.

| Call | Validation | `submit` event | Submitter |
|------|------------|----------------|-----------|
| `form.submit()` | No | No | None |
| `form.requestSubmit(button)` | Yes | Yes | `button`, if given |
| Click on a submit button, by the user or a script | Yes | Yes | The button |

The page asks for the navigation and the session follows it when the task ends (`session/activation.rs`); the last request wins. Two rules bound pages that act on their own:

- Without a click or key of the user, scripts load at most 20 pages in a row (`SCRIPT_NAVIGATION_LIMIT`).
- A link or form with `target="_blank"` or another window name works only within 5 seconds of a click or key of the user (`POPUP_BLOCKED`), and its page replaces the current one.

## Current limits

- `location.href = "..."`, `location.assign()` and `location.replace()` do not load a page.
- File inputs send an empty file, because there is no file picker.
- A view embedded in another program follows links and GET forms through its host; its POST forms are refused (`WEBVIEW_NAVIGATION_BLOCKED`).
- A link or form aimed at a frame is ignored (`FRAME_NAVIGATION_UNSUPPORTED`), and so is a link with `download` (`DOWNLOAD_UNSUPPORTED`).
