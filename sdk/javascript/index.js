import {spawn} from "node:child_process";
import {existsSync} from "node:fs";
import {dirname, join, resolve} from "node:path";

function discover() {
  const windows = process.platform === "win32";
  const exe = windows ? "LumenWebView.exe" : "lumen-webview";
  const portable = join(dirname(resolve(process.argv[1] ?? process.execPath)), "Lumen", exe);
  if (existsSync(portable)) return portable;
  return windows ? join(process.env.LOCALAPPDATA, "Lumen", "Runtime", exe) : "/opt/lumen/runtime/lumen-webview";
}

export class WebView {
  #process;
  #pending = [];
  #data = Buffer.alloc(0);
  #ready;
  #failure;

  constructor({runtime = process.env.LUMEN_RUNTIME, width = 800, height = 600} = {}) {
    const child = this.#process = spawn(resolve(runtime ?? discover()), ["--stdio"],
      {windowsHide:true, stdio:["pipe","pipe","inherit"]});
    const fail = error => {
      this.#failure = error;
      for (const request of this.#pending.splice(0)) request.reject(error);
    };
    child.on("error", fail);
    child.stdin.on("error", fail);
    child.on("close", () => fail(new Error("Lumen closed")));
    child.stdout.on("data", chunk => {
      this.#data = Buffer.concat([this.#data, chunk]);
      while (this.#data.length >= 4) {
        const size = this.#data.readUInt32LE();
        if (!size || size > 72*1024*1024 || !this.#pending.length) {
          fail(new Error("Invalid Lumen response"));
          child.kill();
          return;
        }
        if (this.#data.length < size+4) break;
        const request = this.#pending.shift();
        const value = this.#data.subarray(5,4+size);
        if (this.#data[4]) request.reject(new Error(value.toString()));
        else request.resolve(value);
        this.#data = this.#data.subarray(4+size);
      }
    });
    this.#ready = this.#write("version").then(v => {
      if (!v.toString().startsWith("1 ")) throw new Error("Lumen ABI mismatch");
      return this.#write('resize ' + width + ' ' + height);
    });
    this.#ready.catch(() => child.stdin.end());
  }

  #write(command) {
    if (this.#failure) return Promise.reject(this.#failure);
    const data = Buffer.from(command);
    if (!data.length || data.length > 4194336) return Promise.reject(new RangeError("Command size"));
    const header = Buffer.alloc(4);
    header.writeUInt32LE(data.length);
    return new Promise((resolve, reject) => {
      this.#pending.push({resolve,reject});
      this.#process.stdin.write(Buffer.concat([header,data]));
    });
  }
  async command(text) { await this.#ready; return this.#write(text); }
  loadHTML(text) { return this.command("html " + text); }
  loadURL(url) { return this.command("url " + url); }
  show() { return this.command("show"); }
  async close() {
    try { if (!this.#failure) await this.command("close"); }
    finally { this.#process.stdin.end(); }
  }
}
