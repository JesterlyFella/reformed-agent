#!/usr/bin/env node
// Runs the extract-skills and generate-llms-txt subcommands of the
// workspace's hermes-parity-tools crate before docusaurus build/start so that:
//   - website/src/data/skills.json (imported by src/pages/skills/index.tsx)
//   - website/static/llms.txt (agent-friendly short docs index)
//   - website/static/llms-full.txt (full docs concat for LLM context)
// all exist without contributors remembering to run the generators manually.
//
// If cargo isn't available on the local machine, we fall back to writing an
// empty skills.json so `npm run build` still succeeds — the Skills Hub page
// just shows an empty state, and llms.txt generation is skipped.

import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const websiteDir = resolve(scriptDir, "..");
const repoRoot = resolve(websiteDir, "..");
const outputFile = join(websiteDir, "src", "data", "skills.json");
const metaFile = join(websiteDir, "src", "data", "skills-meta.json");

function writeEmptyFallback(reason) {
  mkdirSync(dirname(outputFile), { recursive: true });
  writeFileSync(outputFile, "[]\n");
  writeFileSync(
    metaFile,
    JSON.stringify(
      {
        extractedAt: new Date().toISOString(),
        indexGeneratedAt: "",
        totalSkills: 0,
        externalSource: "fallback-empty",
        indexHealth: { status: "degraded", detail: reason },
        bySource: {},
      },
      null,
      2,
    ) + "\n",
  );
  console.warn(
    `[prebuild] extract-skills skipped (${reason}); wrote empty skills.json and skills-meta.json. ` +
      `Install a Rust toolchain (cargo) locally for a populated Skills Hub page.`,
  );
}

// Runs one hermes-parity-tools subcommand against the repository root.
// Returns "ok", "missing" (cargo not found) or the failure status.
function runTool(command) {
  const r = spawnSync(
    "cargo",
    ["run", "--locked", "-q", "-p", "hermes-parity-tools", "--", command, "--repo-root", repoRoot],
    { stdio: "inherit", cwd: repoRoot },
  );
  if (r.error && r.error.code === "ENOENT") return "missing";
  if (r.status !== 0) return `exited with status ${r.status}`;
  return "ok";
}

// 1) skills.json — required for the Skills Hub page.
const extract = runTool("extract-skills");
if (extract === "missing") {
  writeEmptyFallback("cargo not found");
} else if (extract !== "ok") {
  writeEmptyFallback(`extract-skills ${extract}`);
}

// 2) llms.txt + llms-full.txt — agent-friendly docs entrypoints. Non-fatal.
const llms = extract === "missing" ? "missing" : runTool("generate-llms-txt");
if (llms !== "ok") {
  console.warn(`[prebuild] generate-llms-txt skipped (${llms === "missing" ? "cargo not found" : llms})`);
}
