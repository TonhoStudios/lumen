# Editable list

Open the notebook from the repository root.

```bash
cargo run -p lumen-cli -- open examples/live-list/index.html
```

1. Choose **Add note** to insert a note and type in its field. Its character count updates after a pause in typing.
2. Edit one note and move to another before the count updates. Continue typing. The first count changes and the caret stays in the second note.
3. Choose **Remove** to delete a note. Other fields retain their contents. Notes last for the lifetime of the page.

The container handles bubbling `input` and `click` events from its items, including items added after the page opens. Each note has its own timer. Removing a note cancels its pending update.

The following test uses the virtual clock to update the first count while text is selected in another note. It checks the painted highlight and types a character to verify that it replaces the selection in the correct field.

```bash
cargo test -p lumen-engine --test live_list
```
