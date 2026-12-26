#!/usr/bin/env node
// Imports the guides of a Modern Web Guidance release into the `web-guidance`
// popular skill (spec 121 D9).
//
//   node scripts/import-web-guides.mjs <folder of an unpacked release>
//
// Upstream, the guides point to each other through `npx`. Damaian ships them as
// files, so every such reference becomes a path inside the package. The script
// reads the release and runs nothing from it. Anything it does not expect stops
// it before a file is written, because a reference nobody can follow would only
// show up when a model tries to.

import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const skill = join(root, "crates/workspace-engine/popular_skills/web-guidance");

// Experiments of one browser (spec 121 D8).
const LEFT_OUT = new Set(["built-in-ai", "webmcp"]);

// Text rewritten by a person: a sentence that points to guides that are left out,
// and made-up tokens that Damaian's secret filter would take for a real one.
const REWRITTEN = new Map([
  [
    "performance/custom-ml-model-inference",
    [
      [
        'For summarizing, translating, detecting languages, or general prompting, see `summarizer` (via `npx -y modern-web-guidance@latest retrieve "summarizer"`), `translator` (via `npx -y modern-web-guidance@latest retrieve "translator"`), `language-detection` (via `npx -y modern-web-guidance@latest retrieve "language-detection"`), and `language-model` (via `npx -y modern-web-guidance@latest retrieve "language-model"`).',
        "For summarizing, translating, detecting languages, or general prompting, Chrome has built-in APIs (`Summarizer`, `Translator`, `LanguageDetector` and `LanguageModel`). This skill has no guide for them.",
      ],
    ],
  ],
  [
    "js/js",
    [
      ["eyJhbGciOiJIUzI1NiJ9==", "example-token=="],
      ["?token=aGVsbG8=", "?data=aGVsbG8="],
    ],
  ],
]);

const CHANGED =
  "<!-- Changed by Damaian: references to other guides are files of this skill. See SOURCE.md. -->\n";
const REFERENCE =
  /`([a-z0-9-]+)` \(via `npx -y modern-web-guidance@latest retrieve "([a-z0-9-]+)"`\)/g;

const GUIDE_LICENSE = `The guides under guides/ are documentation of the Modern Web Guidance project
(https://github.com/GoogleChrome/modern-web-guidance), licensed under the
Creative Commons Attribution 4.0 International License (CC BY 4.0):
https://creativecommons.org/licenses/by/4.0/legalcode
Damaian changed some of them; SOURCE.md says how.

Portions of that documentation are derived from MDN Web Docs
(https://developer.mozilla.org/) by Mozilla Contributors and from W3C
(https://www.w3.org/), WHATWG (https://whatwg.org) and IETF
(https://www.ietf.org) specifications.

Software code of that project is licensed under the Apache License, Version 2.0,
which follows.

`;

function fail(message) {
  console.error(`import-web-guides: ${message}`);
  process.exit(1);
}

const release = process.argv[2];
if (!release) fail("name the folder of an unpacked release");
const source = join(resolve(release), "skills/modern-web-guidance/guides");
if (!existsSync(source)) fail(`no guides in ${source}`);

const topicOf = new Map();
const texts = new Map();
for (const topic of readdirSync(source, { withFileTypes: true })) {
  if (!topic.isDirectory()) fail(`unexpected entry ${topic.name}`);
  for (const file of readdirSync(join(source, topic.name), { withFileTypes: true })) {
    const match = file.isFile() && /^([a-z0-9-]+)\.md$/.exec(file.name);
    if (!match) fail(`unexpected entry ${topic.name}/${file.name}`);
    if (topicOf.has(match[1])) fail(`two guides are named ${match[1]}`);
    topicOf.set(match[1], topic.name);
    texts.set(match[1], readFileSync(join(source, topic.name, file.name), "utf8"));
  }
}

const problems = [];
const imported = new Map();
for (const [name, original] of texts) {
  const topic = topicOf.get(name);
  if (LEFT_OUT.has(topic)) continue;
  let text = original;
  for (const [from, to] of REWRITTEN.get(`${topic}/${name}`) ?? []) {
    if (!text.includes(from)) problems.push(`${topic}/${name}: the text to rewrite is gone`);
    text = text.replaceAll(from, () => to);
  }
  text = text.replace(REFERENCE, (whole, shown, target) => {
    const targetTopic = topicOf.get(target);
    if (shown !== target) problems.push(`${topic}/${name}: \`${shown}\` points to ${target}`);
    else if (!targetTopic) problems.push(`${topic}/${name}: no guide ${target}`);
    else if (LEFT_OUT.has(targetTopic))
      problems.push(`${topic}/${name}: ${target} is left out, rewrite the sentence`);
    else return `\`${target}\` (in \`guides/${targetTopic}/${target}.md\`)`;
    return whole;
  });
  if (text.includes("modern-web-guidance"))
    problems.push(`${topic}/${name}: a reference in a form this script does not know`);
  imported.set(`${topic}/${name}`, text === original ? text : CHANGED + text);
}
if (problems.length) fail(`nothing was written\n  ${problems.join("\n  ")}`);

const topics = new Map();
for (const key of [...imported.keys()].sort()) {
  const [topic, name] = key.split("/");
  topics.set(topic, [...(topics.get(topic) ?? []), name]);
}
// The guide a topic is named after covers it as a whole, so it comes first.
const list = [...topics]
  .map(([topic, names]) => {
    const ordered = names.includes(topic) ? [topic, ...names.filter((n) => n !== topic)] : names;
    return `- **${topic}**: ${ordered.join(", ")}`;
  })
  .join("\n");

const skillFile = join(skill, "SKILL.md");
const instructions = readFileSync(skillFile, "utf8");
const section = /(<!-- guide list -->\n)[\s\S]*?(<!-- end of guide list -->)/;
if (!section.test(instructions)) fail("SKILL.md has no guide list to update");

rmSync(join(skill, "guides"), { recursive: true, force: true });
for (const [key, text] of imported) {
  const target = join(skill, "guides", `${key}.md`);
  mkdirSync(dirname(target), { recursive: true });
  writeFileSync(target, text);
}
writeFileSync(
  skillFile,
  instructions.replace(section, (_, start, end) => `${start}${list}\n${end}`),
);
// The release's LICENSE covers its code only; its README puts the guides under
// CC BY 4.0. Both apply here, to the guides and to the code in them.
writeFileSync(
  join(skill, "LICENSE"),
  GUIDE_LICENSE + readFileSync(join(resolve(release), "LICENSE"), "utf8"),
);

const readme = readFileSync(join(resolve(release), "README.md"), "utf8");
if (
  !/guide content under `guides\/` are licensed under \[Creative Commons Attribution 4\.0/.test(
    readme,
  )
)
  console.warn("The README no longer states the licence of the guides this way. Read it.");
const { version } = JSON.parse(readFileSync(join(resolve(release), "package.json"), "utf8"));
const changed = [...imported.values()].filter((text) => text.startsWith(CHANGED)).length;
console.log(`Imported ${imported.size} guides of version ${version}, ${changed} of them changed.`);
console.log("Check that SOURCE.md names this version, and read what changed upstream.");
