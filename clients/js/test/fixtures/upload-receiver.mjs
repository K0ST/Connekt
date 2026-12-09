// Separate desktop app process used to check that completed ranges survive its exit.
import { spawnDaemon } from "../../src/sidecar.ts";

const [binaryPath, directory] = process.argv.slice(2);
const hub = await spawnDaemon({ binaryPath, transports: ["lan"], enableBonjour: false, enableUdpDiscovery: false });
const channel = hub.client.channel("resume-upload");
channel.onFile(async file => {
  let resumed = 0, lan = 0, finalStage, covered = 0;
  try {
    const receipt = await file.saveTo(directory, { onProgress(p) {
      resumed = Math.max(resumed, p.resumedBytes);
      lan = Math.max(lan, p.byPath.lan?.bytes ?? 0);
      finalStage = p.stage;
      if (p.stage === "saved") covered = p.segments.reduce((n, s) => n + s.end - s.start, 0);
    } });
    process.send({ event: "saved", receipt, resumed, lan, finalStage, covered });
  } catch (err) {
    if (process.connected && err.code !== "CANCELLED") process.send({ event: "failed", reason: err.message });
  }
});
await channel.waitForRegistration("file");
process.send({ event: "ready", url: hub.ready.device_ws_url, hubPid: hub.child.pid });
process.once("disconnect", async () => { await hub.stop(); });
