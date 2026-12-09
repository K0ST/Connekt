# Stream live video

Send a camera preview from a browser to a desktop player over a Connekt binary stream. The browser captures and encodes frames, Connekt carries the bytes in real time, and [ffplay](https://ffmpeg.org/ffplay.html) displays them as they arrive. This example has no audio and saves nothing to disk.

For a recording that must arrive intact with SHA-256 verification, multipath aggregation, and automatic resume, use [File Transfers](../file-transfer.md).

## Start the desktop player

Use one trusted Client on the same computer. Install `@connekt/hub` and check that `ffplay -version` works in the terminal. Save this as `preview.mjs` and run `node preview.mjs`. Keep the printed URL handy.

```js
import { ConnektHub } from "@connekt/hub";
import { spawn } from "node:child_process";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";

const hub = await ConnektHub.create({ transports: ["lan"] });
console.log(hub.url);
process.once("SIGINT", () => hub.close());

const camera = await hub.waitForClient({ packageName: "example.camera", timeoutMs: 120000 });
hub.channel("camera").onStream(async stream => {
  if (stream.src !== camera.id || stream.meta.format !== "mjpeg") {
    return stream.reject("Unexpected camera or format");
  }
  const player = spawn("ffplay", [
    "-autoexit", "-loglevel", "error", "-probesize", "32", "-f", "mjpeg", "-"
  ], { stdio: ["pipe", "ignore", "inherit"] });
  player.on("error", console.error);
  try {
    const video = Readable.from(stream).map(part => part.bytes);
    await pipeline(video, player.stdin);
  } catch (error) {
    stream.cancel("Preview stopped");
    console.error(error.message);
  }
});
console.log("Camera connected. Press Start in the page.");
```

The player opens when the first frames arrive. Client IDs and package names help route data. Only decode video from a source you trust.

## Send from a web page

Install `@connekt/client` in your web project. Serve the page on `localhost` and add these controls. Camera access needs [user permission and a secure page](https://developer.mozilla.org/en-US/docs/Web/API/MediaDevices/getUserMedia). No file picker or storage permission is involved.

```html
<video muted playsinline></video>
<button id="start" disabled>Start</button>
<button id="stop" disabled>Stop</button>
```

Add the following code in a module after the controls. Paste the Hub URL when prompted. Once the terminal says the camera is connected, press **Start** and allow camera access. Press **Stop** to release the camera and close the stream.

```js
import { ConnektClient } from "@connekt/client";

const client = await ConnektClient.connect({
  lan: { url: prompt("Paste the Hub URL") }, packageName: "example.camera"
});
const video = document.querySelector("video");
const start = document.querySelector("#start");
const stop = document.querySelector("#stop");

async function* captureFrames(video) {
  const canvas = document.createElement("canvas");
  canvas.width = Math.min(640, video.videoWidth);
  canvas.height = Math.round(canvas.width * video.videoHeight / video.videoWidth);
  const context = canvas.getContext("2d");
  while (!video.paused && !video.ended) {
    context.drawImage(video, 0, 0, canvas.width, canvas.height);
    const frame = await new Promise(resolve => canvas.toBlob(resolve, "image/jpeg", 0.75));
    if (frame?.type !== "image/jpeg") throw new Error("Cannot encode JPEG");
    yield new Uint8Array(await frame.arrayBuffer());
    await new Promise(resolve => setTimeout(resolve, 65));
  }
}

start.disabled = false;
stop.onclick = () => video.pause();
start.onclick = async () => {
  start.disabled = true;
  let out;
  try {
    video.srcObject = await navigator.mediaDevices.getUserMedia({ video: true });
    await video.play();
    stop.disabled = false;
    out = client.channel("camera").openStream(undefined, { format: "mjpeg" });
    const jpegFrames = captureFrames(video);
    for await (const frame of jpegFrames) await out.write(frame);
    out.close();
  } catch (error) {
    out?.abort("Preview failed");
    console.error(error.message);
  } finally {
    video.srcObject?.getTracks().forEach(track => track.stop());
    video.srcObject = null;
    stop.disabled = true;
    start.disabled = false;
  }
};
```

## How the frames travel

The page uses [canvas encoding](https://developer.mozilla.org/en-US/docs/Web/API/HTMLCanvasElement/toBlob) to produce one JPEG at a time. The page waits for each write before capturing another frame. This limits how many frames can accumulate on a slow link. One write can arrive in several chunks. Feed the player all the bytes in order. Decoding each chunk as an image will break larger frames.

The [homepage examples](https://connekt.mobra.dev/#examples) print the size of each incoming video chunk. Your app supplies `jpegFrames`. On the web, use the async sequence returned by `captureFrames(video)` above. On Android, use a `Flow<ByteArray>`. In Swift, use an async sequence of JPEG `Data` values. The full example adds a format tag, checks the source, and connects a player. Release the camera when streaming ends.

The [Video Stream demo](./demos.md) adds a header to each frame for its own receivers. Keep that format on both sides when working with the demo. The player above expects plain, consecutive JPEG images.
