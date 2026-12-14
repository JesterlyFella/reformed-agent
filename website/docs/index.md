---
slug: /
sidebar_position: 0
title: "Reformed Agent Documentation"
description: "Reformed Agent is a Rust port of Hermes Agent. It installs as Rust binaries and needs no Python or Node.js runtime."
hide_table_of_contents: true
displayed_sidebar: docs
---

import Link from '@docusaurus/Link';

# Reformed Agent

Reformed Agent is an autonomous agent runtime, ported to Rust from [Hermes Agent](https://github.com/NousResearch/hermes-agent), that you run from the command line or through chat platforms. It installs as Rust binaries and needs no Python or Node.js runtime. Its command is `reformed`.

<div style={{display: 'flex', gap: '1rem', marginBottom: '2rem', flexWrap: 'wrap'}}>
  <Link to="/getting-started/installation" style={{display: 'inline-block', padding: '0.6rem 1.2rem', backgroundColor: '#FFD700', color: '#07070d', borderRadius: '8px', fontWeight: 600, textDecoration: 'none'}}>Get Started →</Link>
  <a href="https://github.com/yungSNAT/reformed-agent" style={{display: 'inline-block', padding: '0.6rem 1.2rem', border: '1px solid rgba(255,215,0,0.2)', borderRadius: '8px', textDecoration: 'none'}}>View on GitHub</a>
</div>

:::note
Much of this site was written for Hermes Agent and is still being revised for Reformed Agent. Where a page disagrees with the [README](https://github.com/yungSNAT/reformed-agent#readme), the README describes this port. Pages for upstream features the port lacks are left out.
:::

## Install

Linux and macOS (`x86_64`, `aarch64`):

```bash
curl -fsSL https://raw.githubusercontent.com/yungSNAT/reformed-agent/main/scripts/install.sh -o install.sh
bash install.sh
```

Windows (`x86_64`, PowerShell):

```powershell
irm https://raw.githubusercontent.com/yungSNAT/reformed-agent/main/scripts/install.ps1 -OutFile install.ps1
.\install.ps1
```

From source, with Git and a Rust toolchain:

```bash
cargo install --git https://github.com/yungSNAT/reformed-agent hermes-cli --locked --bin reformed
```

The [installation guide](/getting-started/installation) covers Homebrew, the `.deb` and `.rpm` packages, the container image, signature checks and Termux.

## What it does

- **One binary.** No Python or Node.js at run time. Tools that call another program, such as FFmpeg or `npx` for some MCP servers, still need that program.
- **Terminal and chat.** An interactive terminal UI, one-shot queries (`reformed -z "<prompt>"`) and a messaging gateway with 17 built-in platforms: BlueBubbles, DingTalk, Discord, Email, Feishu, Home Assistant, Matrix, Mattermost, ntfy, QQ Bot, Signal, Slack, SMS, Telegram, WeCom, Weixin and WhatsApp. An OpenAI-compatible API server and webhooks are also built in.
- **Terminal backends.** Local, Docker, SSH and Singularity. Modal and Daytona are left out of the build; configuring one stops commands with an error rather than running them locally.
- **Memory, skills and automation.** Persistent memory, skills, cron jobs, subagents, MCP and ACP.
- **Moving from Hermes Agent.** `reformed migrate` copies a Hermes home; it is a dry run unless you pass `--apply`.

## Quick links

| | |
|---|---|
| 🚀 **[Installation](/getting-started/installation)** | Installers, packages, source builds and signature checks |
| 📖 **[Quickstart](/getting-started/quickstart)** | Your first conversation and features to try |
| 🗺️ **[Learning Path](/getting-started/learning-path)** | Find the right pages for your experience level |
| ⚙️ **[Configuration](/user-guide/configuration)** | Config file, providers, models and options |
| 💬 **[Messaging Gateway](/user-guide/messaging)** | Telegram, Discord, Slack, WhatsApp and more |
| 🔧 **[Tools & Toolsets](/user-guide/features/tools)** | Built-in tools and how to configure them |
| 🧠 **[Memory](/user-guide/features/memory)** | Persistent memory across sessions |
| 📚 **[Skills](/user-guide/features/skills)** | Procedural memory the agent creates and reuses |
| 🔌 **[MCP Integration](/user-guide/features/mcp)** | Connect MCP servers and filter their tools |
| 🔒 **[Security](/user-guide/security)** | Command approval, authorisation and container isolation |
| 🏗️ **[Architecture](/developer-guide/architecture)** | How it works under the hood |
| ❓ **[FAQ & Troubleshooting](/reference/faq)** | Common questions and solutions |

## For LLMs and coding agents

Machine-readable entry points to this documentation:

- **[`llms.txt`](pathname:///llms.txt)**: an index of the doc pages with short descriptions.
- **[`llms-full.txt`](pathname:///llms-full.txt)**: every doc page in one Markdown file.

Both are generated on every build.
