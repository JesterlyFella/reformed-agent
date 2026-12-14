#!/usr/bin/env node
// Runs the extract-skills subcommand of the
// workspace's hermes-parity-tools crate before docusaurus build/start so that:
//   - website/src/data/skills.json (imported by src/pages/skills/index.tsx)
// all exist without contributors remembering to run the generators manually.
//
// If cargo isn't available on the local machine, we fall back to writing an
// empty skills.json so `npm run build` still succeeds — the Skills Hub page
// just shows an empty state.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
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

// 2) llms.txt and llms-full.txt are not generated: generate-llms-txt includes
//    the pages excluded from the build (see excludedDocs.ts).

// 3) The installers at the checked-out commit, each with a SHA-256 file, served
//    under /install/ (see docs/getting-started/install-scripts.mdx).
const installDir = join(websiteDir, "static", "install");
mkdirSync(installDir, { recursive: true });
for (const name of ["install.sh", "install.ps1"]) {
  const body = readFileSync(join(repoRoot, "scripts", name));
  writeFileSync(join(installDir, name), body);
  const digest = createHash("sha256").update(body).digest("hex");
  writeFileSync(join(installDir, `${name}.sha256`), `${digest}  ${name}\n`);
}
