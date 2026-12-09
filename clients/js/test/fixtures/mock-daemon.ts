import { execFileSync } from "node:child_process";
import { rmSync, symlinkSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const runner = fileURLToPath(new URL("./mock-daemon.sh", import.meta.url));
const bodies = new Set<string>();
let checked = false;
process.once("exit", () => {
  for (const file of bodies) rmSync(file, { force: true });
});

// Share one executable across cases. Its side file supplies each simulated
// response, so macOS only checks one executable before the timed handshakes.
export function writeMockDaemon(path: string, body: string): void {
  if (process.platform === "darwin" && !checked) {
    execFileSync(runner, ["--probe"], { timeout: 180_000 });
    checked = true;
  }
  writeFileSync(path + ".body", body, { mode: 0o600, flag: "wx" });
  bodies.add(path + ".body");
  symlinkSync(runner, path);
}
