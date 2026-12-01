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

The engine sends named successful controls in document order, including the activated submit button. It preserves repeated names and normalizes line breaks to CRLF in `application/x-www-form-urlencoded` data. A `submit` listener can cancel navigation with `preventDefault()`. The example uses local HTTP and runs offline.
