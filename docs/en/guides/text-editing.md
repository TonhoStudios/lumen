# Text editing

Open the local editor from the repository root.

```bash
cargo run -p lumen-cli -- open examples/editor/index.html
```

Press Tab, type **ação**, press Enter and type **café**. With the caret after the last character, press Ctrl + Shift + Left. The word **café** is highlighted. Type **chá**. The field should show **ação** on the first line and **chá** on the second.

Left and Right move by Unicode scalar value. Up and Down move between lines separated by Enter. Home and End move to the start and end of the line. Hold Shift to extend the selection. Backspace and Delete remove the selection or, when it is empty, the previous or next character. The text limit applies to the final size in UTF-8 bytes.
