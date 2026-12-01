const notes = document.getElementById("notes");
let nextId = 1;

function addNote(text) {
    const id = nextId++;
    const row = document.createElement("li");
    row.id = "note-" + id;
    const editor = document.createElement("textarea");
    editor.id = "editor-" + id;
    editor.value = text;
    const label = document.createElement("label");
    label.setAttribute("for", editor.id);
    label.textContent = "Note " + id;
    const count = document.createElement("p");
    count.id = "count-" + id;
    count.textContent = "Characters: " + text.length;
    editor.setAttribute("aria-describedby", count.id);
    const remove = document.createElement("button");
    remove.id = "remove-" + id;
    remove.setAttribute("aria-label", "Remove note " + id);
    const caption = document.createElement("span");
    caption.textContent = "Remove";
    remove.appendChild(caption);
    row.appendChild(label);
    row.appendChild(editor);
    row.appendChild(count);
    row.appendChild(remove);
    notes.appendChild(row);
}

function cancelCount(row) {
    const timer = row.getAttribute("data-timer");
    if (timer !== null) {
        clearTimeout(Number(timer));
        row.removeAttribute("data-timer");
    }
}

notes.addEventListener("input", (event) => {
    const editor = event.target;
    if (editor.tagName !== "TEXTAREA") { return; }
    const row = editor.parentElement;
    const count = document.getElementById(editor.getAttribute("aria-describedby"));
    cancelCount(row);
    const timer = setTimeout(() => {
        if (notes.contains(row)) {
            count.textContent = "Characters: " + editor.value.length;
            row.removeAttribute("data-timer");
        }
    }, 600);
    row.setAttribute("data-timer", String(timer));
});

notes.addEventListener("click", (event) => {
    let button = event.target;
    while (button && button !== event.currentTarget && button.tagName !== "BUTTON") {
        button = button.parentElement;
    }
    if (button && button.tagName === "BUTTON") {
        const row = button.parentElement;
        cancelCount(row);
        row.remove();
    }
});

document.getElementById("add").addEventListener("click", () => { addNote(""); });
addNote("Fern");
addNote("Coast");
