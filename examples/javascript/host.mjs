import { WebView } from "../../sdk/javascript/index.js";
import assert from "node:assert/strict";
const view = new WebView();
try {
  await view.loadHTML("<title>Node</title>");
  assert.equal((await view.command("title")).toString(), "Node");
} finally {
  await view.close();
}
