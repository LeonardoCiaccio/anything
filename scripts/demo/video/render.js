#!/usr/bin/env node
// Makes the demo video from video.html and the pictures of the program.
//
//   node render.js --linux <pictures> --mac <pictures> --out <folder>
//
// <pictures> are the folders that scripts/demo/linux-shots.sh and
// scripts/demo/mac-shots.sh filled. Writes into <folder>
//   demo.mp4    the video, 1920 x 1080
//   demo.webp   the same as a moving picture, smaller, which is what a
//               README on GitHub can show
//
// To look at single moments instead:
//   node render.js … --at 12.5,30 --out <folder>     pictures of these seconds
//
// Needs Playwright with its Chromium, and ffmpeg with libx264 and libwebp.
"use strict";
const { chromium } = require("playwright");
const { spawn, spawnSync } = require("child_process");
const fs = require("fs");
const path = require("path");
const { pathToFileURL } = require("url");

const options = {};
for (let i = 2; i < process.argv.length; i += 2) options[process.argv[i].replace(/^--/, "")] = process.argv[i + 1];
const out = path.resolve(options.out || "demo");
const fps = Number(options.fps || 30);
const root = path.resolve(__dirname, "../../..");

// The pictures of a folder by their names: "07-budget-6.png" is "budget-6".
function pictures(folder) {
  const found = {};
  if (!folder || !fs.existsSync(folder)) return found;
  for (const file of fs.readdirSync(folder)) {
    const name = /^\d+-(.+)\.png$/.exec(file);
    if (name) found[name[1]] = pathToFileURL(path.resolve(folder, file)).href;
  }
  return found;
}
// Where something is on the Mac's screen, as the Mac said it:
// "110, 44, 1700, 930" in window.txt for the window, and the same in
// dock.txt for the icon in the Dock.
function place(folder, name) {
  const file = folder && path.join(folder, name);
  if (!file || !fs.existsSync(file)) return null;
  const [x, y, w, h] = fs.readFileSync(file, "utf8").split(",").map(Number);
  return [x, y, w, h].every(Number.isFinite) ? { x, y, w, h } : null;
}

// How large the pictures of a folder are (the first one says).
function size(folder) {
  const file = folder && fs.existsSync(folder) && fs.readdirSync(folder).find((name) => name.endsWith(".png"));
  if (!file) return null;
  const start = fs.readFileSync(path.join(folder, file)).subarray(16, 24);
  return { w: start.readUInt32BE(0), h: start.readUInt32BE(4) };
}

(async () => {
  fs.mkdirSync(out, { recursive: true });
  const film = {
    logo: fs.readFileSync(path.join(root, "assets/logo.svg"), "utf8"),
    small: fs.readFileSync(path.join(root, "assets/logo-small.svg"), "utf8"),
    linux: pictures(options.linux),
    mac: pictures(options.mac),
    macWindow: place(options.mac, "window.txt"),
    macDock: place(options.mac, "dock.txt"),
    macScreen: size(options.mac),
  };
  console.log(`${Object.keys(film.linux).length} pictures from Linux, ${Object.keys(film.mac).length} from a Mac`);
  const browser = await chromium.launch();
  const page = await browser.newPage({
    viewport: { width: 1280, height: 720 },
    deviceScaleFactor: Number(options.scale || 1.5),
  });
  page.on("pageerror", (error) => { console.error(String(error)); process.exitCode = 1; });
  await page.addInitScript((given) => { window.film = given; }, film);
  await page.goto(pathToFileURL(path.join(__dirname, "video.html")).href);
  await page.evaluate(() => document.fonts.ready);
  const length = await page.evaluate(() => window.filmLength);
  const frame = async (seconds) => {
    await page.evaluate((t) => window.seek(t), seconds);
    return page.screenshot({ type: "png", clip: { x: 0, y: 0, width: 1280, height: 720 } });
  };

  if (options.at) {
    for (const seconds of options.at.split(",").map(Number)) {
      const file = path.join(out, `at-${seconds.toFixed(2).padStart(5, "0")}.png`);
      fs.writeFileSync(file, await frame(seconds));
      console.log(file);
    }
    await browser.close();
    return;
  }

  const video = path.join(out, "demo.mp4");
  const ffmpeg = spawn("ffmpeg", [
    "-y", "-loglevel", "error", "-f", "image2pipe", "-framerate", String(fps), "-c:v", "png", "-i", "-",
    "-c:v", "libx264", "-preset", "slow", "-crf", String(options.crf || 24), "-pix_fmt", "yuv420p", "-movflags", "+faststart", video,
  ], { stdio: ["pipe", "inherit", "inherit"] });
  const total = Math.round(length * fps);
  for (let i = 0; i < total; i++) {
    const picture = await frame(i / fps);
    if (!ffmpeg.stdin.write(picture)) await new Promise((drained) => ffmpeg.stdin.once("drain", drained));
    if (i % 150 === 0) console.log(`${i} of ${total}`);
  }
  ffmpeg.stdin.end();
  await new Promise((closed) => ffmpeg.on("close", closed));
  await browser.close();
  console.log(video);

  const moving = path.join(out, "demo.webp");
  const made = spawnSync("ffmpeg", [
    "-y", "-loglevel", "error", "-i", video,
    "-vf", `fps=${options.webpfps || 15},scale=${options.webpwidth || 880}:-2:flags=lanczos`,
    "-c:v", "libwebp_anim", "-lossless", "0", "-q:v", String(options.webpquality || 55),
    "-compression_level", "6", "-loop", "0", "-an", moving,
  ], { stdio: "inherit" });
  if (made.status !== 0) process.exit(1);
  console.log(moving);
})();
