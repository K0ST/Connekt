import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  ARENA_COLORS,
  parsePeerAliasUpdate,
  platformIconHtml,
  renderIconText,
  renderScoreStrip,
  renderTopologySvg,
  resolvePeerDisplayName,
} from "../../../examples/web-demo/demo-renderers.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WEB_DEMO_DIR = path.resolve(__dirname, "../../../examples/web-demo");

interface MockNode {
  kind: "element" | "text";
  tag?: string;
  className: string;
  style: Record<string, string>;
  children: MockNode[];
  attrs: Record<string, string>;
  ownerDocument?: MockDocument;
  _text: string;
  _innerHTML: string;
  textContent: string;
  innerHTML: string;
  appendChild(node: MockNode): MockNode;
  setAttribute(name: string, value: string): void;
}

class MockElement implements MockNode {
  readonly kind = "element" as const;
  readonly tag: string;
  className = "";
  style: Record<string, string> = {};
  children: MockNode[] = [];
  attrs: Record<string, string> = {};
  ownerDocument: MockDocument;
  _text = "";
  _innerHTML = "";

  constructor(tag: string, ownerDocument: MockDocument) {
    this.tag = tag;
    this.ownerDocument = ownerDocument;
  }

  get textContent(): string {
    if (this.children.length > 0) {
      return this.children.map((c) => c.textContent).join("");
    }
    return this._text;
  }

  set textContent(val: string) {
    this.children = [];
    this._innerHTML = "";
    this._text = String(val);
  }

  get innerHTML(): string {
    return this._innerHTML;
  }

  set innerHTML(val: string) {
    this.children = [];
    this._text = "";
    this._innerHTML = String(val);
  }

  appendChild(node: MockNode): MockNode {
    this.children.push(node);
    return node;
  }

  setAttribute(name: string, value: string): void {
    this.attrs[name] = value;
  }
}

class MockTextNode implements MockNode {
  readonly kind = "text" as const;
  className = "";
  style: Record<string, string> = {};
  children: MockNode[] = [];
  attrs: Record<string, string> = {};
  _text: string;
  _innerHTML = "";

  constructor(text: string) {
    this._text = String(text);
  }

  get textContent(): string {
    return this._text;
  }

  set textContent(val: string) {
    this._text = String(val);
  }

  get innerHTML(): string {
    return "";
  }

  set innerHTML(_val: string) {}

  appendChild(node: MockNode): MockNode {
    return node;
  }

  setAttribute(): void {}
}

class MockDocument {
  createElement(tag: string): MockElement {
    return new MockElement(tag, this);
  }
  createTextNode(text: string): MockTextNode {
    return new MockTextNode(text);
  }
}

function collectInnerHtmlStrings(node: MockNode): string[] {
  const out: string[] = [];
  if (node.innerHTML) out.push(node.innerHTML);
  for (const c of node.children) {
    out.push(...collectInnerHtmlStrings(c));
  }
  return out;
}

test("S4: renderIconText and renderScoreStrip never inject untrusted peer names into HTML", () => {
  const doc = new MockDocument();
  const xssName = `<img src=x onerror=alert(1)><script>alert("xss")</script>`;

  // 1. Target label with platform icon + malicious peer name
  const targetLabel = doc.createElement("div");
  renderIconText(targetLabel, "android", 14, `Target: ${xssName}`);

  const htmlFragments = collectInnerHtmlStrings(targetLabel);
  assert.equal(htmlFragments.length, 1, "only static whitelisted icon SVG should use innerHTML");
  assert.ok(htmlFragments[0].startsWith("<svg "));
  assert.equal(htmlFragments[0].includes("onerror"), false);
  assert.equal(htmlFragments[0].includes("<img"), false);
  assert.equal(htmlFragments[0].includes("<script"), false);
  assert.ok(
    targetLabel.textContent.includes(xssName),
    "malicious label must be rendered verbatim as plain textContent",
  );

  // 2. Simulate plain JS passing a string in place of the numeric size.
  const evilIcon: unknown = Reflect.apply(platformIconHtml, undefined, [
    `" onload="alert(1)`, `" onclick="alert(1)`,
  ]);
  assert.ok(typeof evilIcon === "string");
  assert.equal(evilIcon.includes("onload"), false);
  assert.equal(evilIcon.includes("onclick"), false);
  assert.ok(evilIcon.includes(`width="13"`));

  // 3. Score strip renders malicious player names via text nodes only
  const strip = doc.createElement("div");
  renderScoreStrip(strip, [{ name: xssName, score: 9, colorIdx: 0 }], ARENA_COLORS);
  assert.deepEqual(collectInnerHtmlStrings(strip), [], "score strip must use zero innerHTML");
  assert.ok(strip.textContent.includes(xssName));

  // 4. Topology SVG escapes peer_id, label, model, and transport
  const svg = doc.createElement("svg");
  renderTopologySvg(svg, {
    peers: [
      {
        peer_id: `peer"><script>alert(1)</script>`,
        app_name: xssName,
        model: `<b>Evil</b>`,
        platform: "android",
        active_transport: `<svg>`,
      },
    ],
    myPeerId: "web:self",
    target: "pc",
    peerLabel: (p: { app_name: string }) => p.app_name,
    pulses: [],
    nowMs: 0,
  });
  assert.equal(svg.innerHTML.includes("<script>"), false);
  assert.equal(svg.innerHTML.includes("<img "), false);
  assert.equal(svg.innerHTML.includes("<b>Evil</b>"), false);
  assert.ok(svg.innerHTML.includes("&lt;img src=x onerror=alert(1)&gt;".slice(0, 14)));
});

test("S4: parsePeerAliasUpdate enforces sender-only updates and blocks cross-peer spoofing", () => {
  // Valid self-update with matching peer_id
  assert.deepEqual(
    parsePeerAliasUpdate("peer-a", JSON.stringify({ peer_id: "peer-a", name: "  Alice  " })),
    { peerId: "peer-a", name: "Alice" },
  );

  // Valid self-update with omitted peer_id (uses msg.src)
  assert.deepEqual(parsePeerAliasUpdate("peer-a", JSON.stringify({ name: "Alice" })), {
    peerId: "peer-a",
    name: "Alice",
  });

  // Spoofed attempt by peer-b trying to overwrite peer-a's alias MUST be rejected!
  assert.equal(
    parsePeerAliasUpdate("peer-b", JSON.stringify({ peer_id: "peer-a", name: "Pwned" })),
    null,
  );

  // Missing sender, pc sender, empty name, non-string name, malformed JSON MUST be rejected
  assert.equal(parsePeerAliasUpdate("", JSON.stringify({ peer_id: "peer-a", name: "X" })), null);
  assert.equal(parsePeerAliasUpdate("pc", JSON.stringify({ peer_id: "peer-a", name: "X" })), null);
  assert.equal(parsePeerAliasUpdate("peer-a", JSON.stringify({ peer_id: "peer-a", name: "   " })), null);
  assert.equal(parsePeerAliasUpdate("peer-a", JSON.stringify({ peer_id: "peer-a", name: 123 })), null);
  assert.equal(parsePeerAliasUpdate("peer-a", "{bad-json"), null);
});

test("S4: mobile.html and index.html scripts are valid JS and contain no unsafe alias or innerHTML patterns", () => {
  const mobileHtml = fs.readFileSync(path.join(WEB_DEMO_DIR, "mobile.html"), "utf8");
  const indexHtml = fs.readFileSync(path.join(WEB_DEMO_DIR, "index.html"), "utf8");

  const mobileScript = mobileHtml.match(/<script type="module">([\s\S]*?)<\/script>/)?.[1];
  const indexScript = indexHtml.match(/<script>([\s\S]*?)<\/script>/)?.[1];
  assert.ok(mobileScript, "mobile.html must contain module script");
  assert.ok(indexScript, "index.html must contain inline script");

  // Syntax-check both inline scripts with node --check
  const tmpMobile = path.join(os.tmpdir(), `connekt-mobile-check-${process.pid}.mjs`);
  const tmpIndex = path.join(os.tmpdir(), `connekt-index-check-${process.pid}.js`);
  try {
    fs.writeFileSync(tmpMobile, mobileScript, "utf8");
    fs.writeFileSync(tmpIndex, indexScript, "utf8");
    execFileSync(process.execPath, ["--check", tmpMobile], { stdio: "pipe" });
    execFileSync(process.execPath, ["--check", tmpIndex], { stdio: "pipe" });
  } finally {
    fs.rmSync(tmpMobile, { force: true });
    fs.rmSync(tmpIndex, { force: true });
  }

  // Static regression assertions: no innerHTML interpolation of untrusted peer labels/names
  assert.equal(
    /\$\(['"]hubTargetLabel['"]\)\.innerHTML/.test(mobileScript),
    false,
    "hubTargetLabel must not use innerHTML",
  );
  assert.equal(
    /\$\(['"]peerIdBadge['"]\)\.innerHTML/.test(mobileScript),
    false,
    "peerIdBadge must not use innerHTML",
  );
  assert.equal(
    /\.innerHTML\s*=[^\n]*(?:peerLabel|app\.myName|p\.name)/.test(mobileScript),
    false,
    "mobile.html must not interpolate peer labels or names into innerHTML",
  );

  // Neither mobile.html nor index.html may accept arbitrary o.peer_id over msg.src
  assert.equal(
    /o\.peer_id\s*\|\|\s*msg\.src/.test(mobileScript),
    false,
    "mobile.html must not allow peer_alias to target arbitrary o.peer_id",
  );
  assert.equal(
    /o\.peer_id\s*\|\|\s*msg\.src/.test(indexScript),
    false,
    "index.html must not allow peer_alias to target arbitrary o.peer_id",
  );
  assert.ok(
    mobileScript.includes("parsePeerAliasUpdate("),
    "mobile.html must route peer_alias updates through parsePeerAliasUpdate",
  );

  assert.ok(!indexScript.includes("role=debugger"), "Web Demo must use the ordinary control protocol");
  assert.ok(indexScript.includes("let demoReplies = false"), "Opening the page must not claim RPC channels");

  // Phase 2 (1A & 4A): index.html forwards optional ?token= to HTTP & WS Control API and uses odd stream IDs
  assert.ok(
    indexScript.includes("CONTROL_AUTH_TOKEN") &&
      indexScript.includes("controlFetch('/api/v1/health')") &&
      indexScript.includes("new WebSocket(controlWsUrl())") &&
      indexScript.includes("Bearer ${CONTROL_AUTH_TOKEN}") &&
      indexScript.includes("?token=${encodeURIComponent(CONTROL_AUTH_TOKEN)}"),
    "index.html must forward ?token= via Bearer header on REST and ?token= on Control WS",
  );
  assert.ok(
    indexScript.includes("function nextStreamId()") && !indexScript.includes("streamSeq++"),
    "index.html must allocate odd non-zero stream IDs via nextStreamId()",
  );

  // Round 3 (E3): Both index.html and mobile.html must store aliases in a Map (never plain {})
  assert.ok(
    indexScript.includes("aliases: new Map()") &&
      indexScript.includes("state.aliases.get(") &&
      indexScript.includes("state.aliases.set(") &&
      indexScript.includes("state.aliases.delete(") &&
      !indexScript.includes("aliases: {}") &&
      !indexScript.includes("state.aliases["),
    "index.html must use Map for state.aliases so Object.prototype keys never crash .trim()",
  );
  assert.ok(
    mobileScript.includes("aliases: new Map()") &&
      mobileScript.includes("app.aliases.get(") &&
      mobileScript.includes("app.aliases.set("),
    "mobile.html must use Map for app.aliases",
  );

  // Web Demo Audit (#69) regressions: file:// + 401/403 UX, API_DOCS sync, onProtocolError, usbmux->USB, guarded JSON.parse
  assert.ok(
    indexScript.includes("location.protocol === 'file:'") &&
      indexScript.includes("resp.status === 401") &&
      indexScript.includes("resp.status === 403"),
    "index.html must surface actionable guidance for file://, 401, and 403 instead of silent reconnect spin",
  );
  assert.ok(
    indexScript.includes("swift: 'Swift'") &&
      indexScript.includes("ConnektHub::create().await?") &&
      indexScript.includes("import dev.mobra.connekt.ConnektClient") &&
      indexScript.includes("ConnektClient.start()") &&
      !/\b(?:Web|H5) Peer\b/.test(indexScript) &&
      indexScript.includes("await ConnektHub.create()") &&
      indexScript.includes("with ConnektHub.create() as hub:") &&
      indexScript.includes("await ConnektClient.connect({ url })") &&
      mobileScript.includes("/sdk/connekt-client.js") &&
      !indexScript.includes("@connekt/client/sidecar") &&
      !indexScript.includes("connectSidecar(") &&
      !indexScript.includes("connect_sidecar(") &&
      !/\bHub::builder\(\)/.test(indexScript),
    "index.html API_DOCS must match actual SDK APIs and include Swift",
  );
  assert.ok(
    indexScript.includes("s === 'adb' || s === 'usbmux'") &&
      indexScript.includes("fdOutbound") &&
      indexScript.includes("Invalid control JSON"),
    "index.html must map usbmux->USB, track outbound File Drop cancellations, and guard JSON.parse",
  );
  assert.ok(
    mobileScript.includes("onProtocolError:") &&
      mobileScript.includes("toast(msg)"),
    "mobile.html must wire onProtocolError and toast File Drop receive errors",
  );
});

test("E3: Map-backed peer alias resolution handles Object.prototype keys safely without crashing .trim()", () => {
  const aliases = new Map<string, string>();
  for (const protoKey of ["toString", "constructor", "__proto__", "valueOf", "hasOwnProperty"]) {
    const resolved = resolvePeerDisplayName(aliases, {
      peer_id: protoKey,
      app_name: "DemoApp",
      model: "Pixel",
    });
    assert.equal(resolved, "DemoApp");

    const fallback = resolvePeerDisplayName(aliases, { peer_id: protoKey });
    assert.equal(fallback, protoKey);

    aliases.set(protoKey, `  Safe-${protoKey}  `);
    assert.equal(
      resolvePeerDisplayName(aliases, { peer_id: protoKey, app_name: "DemoApp" }),
      `Safe-${protoKey}`,
    );
    aliases.delete(protoKey);
    assert.equal(resolvePeerDisplayName(aliases, { peer_id: protoKey, app_name: "DemoApp" }), "DemoApp");
  }
});
