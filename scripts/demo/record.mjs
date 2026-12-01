// Renders the README animation.
//
//   node scripts/demo/record.mjs
//
// It asks the real sidebar renderer for a scripted session (the `demo_frames`
// example), draws each frame as a terminal window in headless Chrome
// (render.html), and has ffmpeg assemble docs/assets/demo.gif.
// Needs Node 22 or newer, Google Chrome, ffmpeg and cargo. No packages.
// CHROME overrides the browser path. A frame number as the first argument
// writes that one frame as a PNG in the temporary directory instead, and
// `card` writes the social preview image, docs/assets/social.png.

import { execFileSync, spawn } from "node:child_process";
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../..");
const output = path.join(root, "docs/assets/demo.gif");
const chromePath = process.env.CHROME ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const wantsCard = process.argv[2] === "card";
const only = process.argv[2] === undefined || wantsCard ? null : Number(process.argv[2]);

const data = JSON.parse(execFileSync(
  "cargo", ["run", "--quiet", "--locked", "--example", "demo_frames"],
  { cwd: root, maxBuffer: 256 * 1024 * 1024 },
));

const work = await mkdtemp(path.join(tmpdir(), "graveyard-demo-"));
const chrome = spawn(chromePath, [
  "--headless=new", "--remote-debugging-port=0", `--user-data-dir=${path.join(work, "profile")}`,
  "--no-first-run", "--no-default-browser-check", "--hide-scrollbars", "--force-device-scale-factor=1",
  "about:blank",
], { stdio: ["ignore", "ignore", "pipe"] });

try {
  const endpoint = await new Promise((resolve, reject) => {
    let log = "";
    chrome.stderr.on("data", chunk => {
      log += chunk;
      const found = /DevTools listening on (ws:\/\/\S+)/.exec(log);
      if (found) resolve(found[1]);
    });
    chrome.on("exit", () => reject(new Error(`Chrome exited before it was ready:\n${log}`)));
  });
  const port = new URL(endpoint).port;
  const targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
  const socket = new WebSocket(targets.find(target => target.type === "page").webSocketDebuggerUrl);
  await new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = reject; });

  const waiting = new Map();
  let loaded;
  const pageLoaded = new Promise(resolve => { loaded = resolve; });
  socket.onmessage = event => {
    const message = JSON.parse(event.data);
    if (message.method === "Page.loadEventFired") loaded();
    const settle = waiting.get(message.id);
    if (!settle) return;
    waiting.delete(message.id);
    if (message.error) settle.reject(new Error(message.error.message));
    else settle.resolve(message.result);
  };
  let nextId = 0;
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    const id = ++nextId;
    waiting.set(id, { resolve, reject });
    socket.send(JSON.stringify({ id, method, params }));
  });
  const evaluate = async expression => {
    const { result, exceptionDetails } = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
    return result.value;
  };

  await send("Page.enable");
  await send("Page.navigate", { url: pathToFileURL(path.join(here, "render.html")).href });
  await pageLoaded;
  const ready = await evaluate(`setup(${JSON.stringify(data)})`);
  console.log(`${ready.frames} frames at ${data.fps} per second, drawn with ${ready.font}`);

  const png = async index => Buffer.from((await evaluate(`draw(${index})`)).split(",")[1], "base64");
  await mkdir(path.dirname(output), { recursive: true });
  if (wantsCard) {
    // The logo is drawn light on the card's dark background.
    const logo = (await readFile(path.join(root, "docs/assets/logo.svg"), "utf8")).replaceAll("#7d8590", "#e6edf3");
    const url = `data:image/svg+xml;base64,${Buffer.from(logo).toString("base64")}`;
    const social = path.join(root, "docs/assets/social.png");
    await writeFile(social, Buffer.from((await evaluate(`card(${JSON.stringify(url)})`)).split(",")[1], "base64"));
    console.log(social);
  } else if (only !== null) {
    const still = path.join(tmpdir(), `graveyard-demo-${only}.png`);
    await writeFile(still, await png(only));
    console.log(still);
  } else {
    const frames = path.join(work, "frames");
    await mkdir(frames);
    for (let index = 0; index < ready.frames; index += 1) {
      await writeFile(path.join(frames, `${String(index).padStart(4, "0")}.png`), await png(index));
    }
    // One palette for the whole clip and no dithering: flat colours stay flat,
    // and only the rectangle that changed is stored for each frame.
    execFileSync("ffmpeg", [
      "-v", "error", "-y", "-framerate", String(data.fps), "-i", path.join(frames, "%04d.png"),
      "-filter_complex",
      "[0:v]split[a][b];[a]palettegen=max_colors=256:stats_mode=full[p];[b][p]paletteuse=dither=none:diff_mode=rectangle",
      "-loop", "0", output,
    ], { stdio: "inherit" });
    console.log(output);
  }
  socket.close();
} finally {
  chrome.kill();
  await rm(work, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
