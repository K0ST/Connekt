// Keep the API tables and examples in both native reference screens in sync with the Web Demo.
// After editing API_DOCS, run "node tools/check/sync-demo-api.mjs --write".
import fs from "node:fs";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const root = new URL("../../", import.meta.url);
const html = fs.readFileSync(new URL("examples/web-demo/index.html", root), "utf8");
const source = html.match(/const API_DOCS = (\[[\s\S]*?\n    \]);/)[1];
const sections = vm.runInNewContext(source);
const android = ["kotlin", "ts", "python", "rust"];
const ios = ["swift", ...android];
const labels = { swift: "Swift", kotlin: "Kotlin", ts: "TS", python: "Python", rust: "Rust" };

function sync(path, render) {
  const file = fileURLToPath(new URL(path, root));
  const text = fs.readFileSync(file, "utf8");
  let headings = 0, methods = 0, snippets = 0;
  const withHeadings = text.replace(/^        title( = |: )".*",\n        subtitle\1".*",\n(?=        entries)/gm, (_, separator) => {
    const section = sections[headings++];
    return `        title${separator}${quoted(section.title)},\n        subtitle${separator}${quoted(section.sub)},\n`;
  });
  const next = render(withHeadings, () => sections[methods++], () => sections[snippets++]);
  if (headings !== sections.length || methods !== sections.length || snippets !== sections.length) {
    throw new Error(`Cannot locate all API sections in ${path}`);
  }
  if (text === next) return;
  if (process.argv.includes("--write")) fs.writeFileSync(file, next);
  else {
    console.error(`Stale API examples in ${path}. Run node tools/check/sync-demo-api.mjs --write`);
    process.exitCode = 1;
  }
}

// Code samples are embedded in Kotlin raw strings and Swift multiline strings.
const kotlinCode = code => code.replaceAll("$", () => "${'$'}");
const swiftCode = code => code.replaceAll("\\", "\\\\");
const quoted = JSON.stringify;
sync("examples/android-demo/demo-app/src/main/java/dev/mobra/connekt/demo/ui/PlaygroundTab.kt", (text, methods, snippets) =>
  text.replace(/^            0 to listOf\([\s\S]*?(?=^        \),\n        snippets = mapOf)/gm, () => {
    const section = methods();
    return android.map((lang, i) =>
      `            ${i} to listOf(\n` +
      section.methods[lang].map(([name, note]) => `                ApiEntry(${quoted(name)}, ${quoted(note)}),\n`).join("") +
      "            ),\n"
    ).join("");
  }).replace(/^            0 to """[\s\S]*?^            3 to """[\s\S]*?""",/gm, () => {
    const section = snippets();
    return android.map((lang, i) => `            ${i} to """${kotlinCode(section.code[lang])}""",`).join("\n");
  })
);

sync("examples/ios-demo/ConnektDemo/Views/BenchApiLogsViews.swift", (text, methods, snippets) =>
  text.replace(/^            \/\/ Swift\n[\s\S]*?(?=^        \],\n        snippets:)/gm, () => {
    const section = methods();
    return ios.map(lang =>
      `            // ${labels[lang]}\n            [\n` +
      section.methods[lang].map(([name, note]) => `                ApiEntryItem(signature: ${quoted(name)}, summary: ${quoted(note)}),\n`).join("") +
      "            ],\n"
    ).join("");
  }).replace(/^        snippets: \[\n[\s\S]*?(?=^        \]\n)/gm, () => {
    const section = snippets();
    return "        snippets: [\n" + ios.map(lang =>
      '            """\n' + swiftCode(section.code[lang]).split("\n").map(line => line && "            " + line).join("\n") + '\n            """,\n'
    ).join("");
  })
);
