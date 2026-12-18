# ProviderDock

[![Release](https://img.shields.io/github/v/release/0xec/ProviderDock)](https://github.com/0xec/ProviderDock/releases)
[![License: GPLv3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)
[![Build](https://github.com/0xec/ProviderDock/actions/workflows/build.yml/badge.svg)](https://github.com/0xec/ProviderDock/actions/workflows/build.yml)

**[简体中文](#简体中文) | [English](#english)**

桌面应用的统一配置管理平台——一处管理多个 AI 编程 Agent 的模型来源、MCP 服务器、Skills，以及实时本地路由与配额监控。无需各 Agent 应用单独配置，ProviderDock 集中 OpenCode、Claude Code、Codex、omp、Pi (Pi Desktop)、Antigravity 的模型请求，统一管理订阅账号、MCP 工具和技能库。

ProviderDock 基于 Tauri 构建，所有数据保存在 `~/.providerdock` 目录。

## 界面预览 | Screenshots

| Agent 配置中心 / Agent Configuration | 订阅池 / Subscription Pool |
| --- | --- |
| ![Agent 配置中心](docs/screenshots/agents.png) | ![订阅池](docs/screenshots/pool.png) |

| MCP 中心 / MCP Center | Skills 中心 / Skills Center |
| --- | --- |
| ![MCP 中心](docs/screenshots/mcp.png) | ![Skills 中心](docs/screenshots/skills.png) |

| 用量分析 / Usage Analytics |
| --- |
| ![用量分析](docs/screenshots/analytics.png) |

---

## 简体中文

### 功能特性

- **Agent 配置中心** — 自动识别已安装的 Agent，并可一键启用 / 停用；把多个订阅账号的模型混合绑定到同一个 Agent，拖拽调整路由优先级；支持可配置的思考档位映射；支持「本地路由」与「直写配置」两种接入方式；写入前自动备份原配置，配置内容可预览、可恢复。
- **订阅池** — 管理 OpenCode Zen、DeepSeek、阶跃星辰、Command Code、Grok (xAI)、智谱 GLM、MiniMax、小米 MiMo 以及任意自定义 Provider；API Key 在本地数据库中加密存储；额度在应用启动后自动刷新，之后约每 5 分钟刷新；支持窗口额度与余额两种口径；从上游 `/models` 拉取模型列表，并用 models.dev 补全上下文长度、最大输出、模态与推理档位等参数。
- **本地路由网关** — 内置 HTTP 网关（默认 `127.0.0.1:18080`），按「Agent → 模型绑定顺序」把请求转发到对应订阅与上游；OpenAI Chat Completions / Responses 与 Anthropic Messages 协议自动互转；支持 SSE 流式转发与会话亲和性（Session ID 追踪与 `prompt_cache_key` 派生）；记录每次请求的输入/输出 Tokens、思考档位、缓存命中、速度、首字延迟与异常详情。
- **MCP 中心** — 统一登记 MCP 服务器（本地命令或远程 URL）；本地命令可配置环境变量，远程服务可配置请求头；扫描各 Agent 已有配置，一键分发 / 同步到多个 Agent（独立于 Agent 的代理开关）。
- **Skills 中心** — 维护中央 Skills 目录，支持从 skills.sh 搜索安装、检查 git 更新并升级，再把技能同步到各 Agent 的 skills 目录（独立于 Agent 的代理开关）。
- **用量分析** — 仅统计经过本地路由网关代理的请求（直连模式不计量）；汇总真实消耗 Tokens、总请求数、平均缓存命中率与估算总成本；支持按今日 / 7 天 / 30 天及 Agent 过滤；柱状图支持按 Tokens / 请求数 / 成本切换展示（今日按小时、多日按天）；请求明细表展示时间、Agent、订阅、模型、思考档位、输入/输出 Tokens、缓存命中、速度、首字延迟与会话 ID，非 200 请求会在订阅列显示状态码标签，点击即可查看原始请求与原始响应。
- **额度小组件** — 桌面悬浮窗支持卡片与胶囊两种形态，约每 15 秒刷新；macOS 14+ 另提供 WidgetKit 系统小组件，刷新时机由 macOS 调度。
- **桌面体验** — 无边框自绘标题栏、macOS 红绿灯适配、`⌘,` 打开设置、明暗主题 / 对比度 / 强调色、开机自启。

### 支持的 Agent

| Agent | 默认配置文件 | Skills 目录 |
| --- | --- | --- |
| OpenCode | `~/.config/opencode/opencode.json` | `~/.config/opencode/skills` |
| Claude Code | `~/.claude/settings.json` | `~/.claude/skills` |
| Claude Desktop | 由应用托管 | — |
| Codex | `~/.codex/config.toml` | `~/.codex/skills` |
| omp | `~/.omp/agent/models.yml` | `~/.omp/agent/skills` |
| Pi (Pi Desktop) | `~/.pi/agent/models.json` | `~/.pi/agent/skills` |
| Antigravity | `~/.gemini/config/config.json` | `~/.gemini/config/skills` |

### 内置 Provider

OpenCode Zen、DeepSeek、阶跃星辰 StepFun、Command Code、Grok (xAI)、智谱 GLM、MiniMax、小米 MiMo、自定义 Provider。

还可以把 Provider 插件 JSON 放入 `~/.providerdock/plugins/providers/` 来扩展自定义服务商。

### 工作原理

```
   OpenCode / Claude Code / Codex / omp / Pi / ...
                │  OpenAI 或 Anthropic 协议请求
                ▼
   ProviderDock 本地网关  127.0.0.1:18080
                │  按 Agent 的模型绑定顺序解析
                ▼
   订阅账号 A（OpenCode Zen） → 上游
   订阅账号 B（DeepSeek）     → 上游
   订阅账号 C（自定义）        → 上游
```

每个 Agent 有两种接入方式：

- **本地路由**：Agent 的 base URL 指向本机网关，由 ProviderDock 负责选择订阅、协议转换、计量与日志；调整模型绑定顺序后无需改动 Agent 配置。
- **直写配置**：把所选订阅的端点、密钥与模型直接写进 Agent 配置文件，不经过网关。

### 技术栈

- 前端：React 19 · TypeScript · Vite 8 · Ant Design 6 · @ant-design/charts · react-countup
- 后端：Rust · Tauri 2 · rusqlite (SQLite) · reqwest (rustls) · tokio · serde
- 桌面壳：Tauri 2（macOS / Windows / Linux）

### 下载预构建版本

从 [GitHub Releases](https://github.com/0xec/ProviderDock/releases) 下载：

- macOS Apple Silicon：`.dmg`
- Windows x64：`.msi` 安装包或 portable `.zip`
- Windows ARM64：portable `.zip`

Linux 当前可按下方步骤自行构建，CI 暂未发布 Linux 安装包。

### 快速开始

前置要求：

- [Bun](https://bun.sh/)（推荐，项目配置默认使用 bun）；使用 Node.js 时需 Node.js 20.19+ 或 22.12+
- Rust stable 工具链
- Tauri 2 对应平台依赖：macOS 需 Xcode Command Line Tools；Windows 需 WebView2 与 MSVC 构建工具；Linux 需 `webkit2gtk` 等，详见 [Tauri 官方文档](https://v2.tauri.app/start/prerequisites/)

安装依赖并启动开发模式：

```bash
bun install
bun run tauri dev
```

构建安装包：

```bash
bun run tauri build
```

仅启动前端（此时 Tauri API 不可用，只适合界面调试）：

```bash
bun run dev
```

使用 npm 亦可：`npm install`、`npm run tauri dev`、`npm run tauri build`。

### 使用流程

1. 打开「订阅池」，添加订阅账号或 API Key，按需拉取模型目录。
2. 回到「Agent」，选择要接管的 Agent 并开启启用开关。
3. 绑定模型：勾选来自不同订阅的模型，拖拽调整优先级，需要时设置默认模型。
4. 选择接入方式（本地路由 / 直写配置），点击「同步配置」写入 Agent 配置文件。
5. 在标题栏开启「路由」，即可在「用量」页查看请求与成本统计。

### 数据与隐私

应用数据都保存在本机 `~/.providerdock/` 目录：

| 路径 | 说明 |
| --- | --- |
| `data.db` | SQLite 数据库：订阅、Agent 绑定、MCP、Skills、用量日志、设置 |
| `.master.key` | 本机生成的 32 字节主密钥 |
| `backups/` | 各 Agent 原配置备份 |
| `skills/` | 中央 Skills 目录 |
| `plugins/providers/` | 自定义 Provider 插件 |
| `logs/app.log` | 运行日志 |
| `models_dev_cache.json` | models.dev 模型参数缓存 |

- API Key 在 ProviderDock 数据库中使用本机生成的主密钥加密。发起推理或刷新额度时，密钥会发送给该订阅配置的上游服务商；「直写配置」模式也会把密钥写入对应 Agent 的配置文件。
- 网关仅监听 `127.0.0.1`，不对外网开放。
- 同步配置前会先备份 Agent 原配置文件，之后可随时恢复。
- 应用本身不收集遥测数据。联网请求用于模型推理转发、额度查询、模型目录与 models.dev 元数据同步，以及搜索或安装 skills.sh 技能。

### 项目结构

```
src/                    React 前端
  pages/                Agent / 订阅池 / MCP / Skills / 用量 / 设置
  api/                  Tauri 命令的 TypeScript 封装
  store.tsx             全局快照与状态
  theme.ts              主题与外观设置
  FloatingWidget.tsx    桌面悬浮窗
src-tauri/              Rust 后端
  src/lib.rs            Tauri 命令注册与应用启动
  src/agents/           Agent 适配器与配置读写 / 备份
  src/providers/        Provider 适配器、上游请求与额度查询
  src/gateway/          本地 HTTP 路由与请求处理
  src/protocol/         OpenAI / Anthropic 协议转换
  src/model.rs          共享数据模型
  src/state.rs          应用状态与订阅数据
  src/ops.rs            业务操作
  src/storage.rs        SQLite 存储
  src/quota.rs          额度快照与展示数据
  src/analytics.rs      用量统计
  src/skills.rs         Skills 扫描 / 安装 / 更新
  src/modelsdev.rs      models.dev 模型参数同步
  src/crypto.rs         本地主密钥加密
  src/paths.rs          数据目录
  src/widget_sync.rs    macOS WidgetKit 数据同步
  macos-widget/         WidgetKit 扩展与共享代码
```

### 平台支持

- **macOS**：支持原生 Overlay 标题栏与 WidgetKit 小组件（小组件要求 macOS 14+）；当前 CI 发布 Apple Silicon 版本。
- **Windows**：支持 x64 与 ARM64；CI 提供 x64 MSI / portable 包及 ARM64 portable 包。
- **Linux**：可按 Tauri 平台依赖自行构建运行；当前 CI 暂未提供 Linux 发布包。

### 许可证

本项目基于 [GNU General Public License v3.0](LICENSE) 开源。

---

## English

**[简体中文](#简体中文) | [English](#english)**

Desktop application for unified configuration—manage model sources, MCP servers, and skills for multiple AI coding agents in one place, with real-time local routing and quota monitoring. Instead of configuring each agent individually, ProviderDock centralizes requests from OpenCode, Claude Code, Codex, omp, Pi (Pi Desktop), and Antigravity, while letting you manage subscriptions, MCP tools, and skill libraries together.

ProviderDock is built with Tauri. All data is stored locally in `~/.providerdock`.

### Features

- **Agent configuration center** — Detect installed agents and enable or disable them with one click; mix models from multiple subscription accounts within a single agent and drag to reorder routing priority; supports configurable thinking-level mapping; choose between **local routing** and **direct config** modes; original config files are backed up automatically before every write, and changes can be previewed and restored.
- **Subscription pool** — Manage OpenCode Zen, DeepSeek, StepFun, Command Code, Grok (xAI), Zhipu GLM, MiniMax, Xiaomi MiMo, and any custom provider; API keys are encrypted in the local database; quotas refresh automatically after launch and about every 5 minutes; supports both window-based and balance-based quota modes; fetches the upstream model catalog from `/models` and enriches context limits, max output, modalities, and reasoning levels via models.dev.
- **Local routing gateway** — A built-in HTTP gateway (default `127.0.0.1:18080`) that forwards requests to the right subscription and upstream based on the agent's model binding order; translates between OpenAI Chat Completions / Responses and Anthropic Messages; supports SSE streaming, session ID tracking, and `prompt_cache_key` affinity; logs input/output tokens, thinking effort, cache hits, speed, time-to-first-token, and error details for every request.
- **MCP center** — Register MCP servers (local commands or remote URLs) in one place; local commands can carry environment variables and remote servers custom headers; scan existing agent configs, and distribute or sync them to multiple agents.
- **Skills center** — Maintain a central skills directory, search and install from skills.sh, check for git updates, and sync skills to each agent's skills directory.
- **Usage analytics** — Meters only requests proxied through the local routing gateway (direct config mode is not metered); tracks real token consumption, total requests, average cache hit rate, and estimated total cost; filter by today / 7 days / 30 days and agent; switchable bar charts for Tokens / Requests / Cost (hourly for today, daily for multi-day ranges); detailed request logs show time, agent, subscription, model, thinking effort, input/output tokens, cache hits, speed, TTFT, and session ID, with clickable status-code tags on non-200 requests to inspect the raw request and response.
- **Quota widgets** — A floating desktop window in card or pill form, refreshed about every 15 seconds; macOS 14+ also includes a native WidgetKit widget whose refresh schedule is controlled by macOS.
- **Desktop experience** — Custom borderless title bar, macOS traffic-light layout, `⌘,` for settings, light/dark themes with contrast and accent color options, and launch at login.

### Supported agents

| Agent | Default config file | Skills directory |
| --- | --- | --- |
| OpenCode | `~/.config/opencode/opencode.json` | `~/.config/opencode/skills` |
| Claude Code | `~/.claude/settings.json` | `~/.claude/skills` |
| Claude Desktop | Managed by the app | — |
| Codex | `~/.codex/config.toml` | `~/.codex/skills` |
| omp | `~/.omp/agent/models.yml` | `~/.omp/agent/skills` |
| Pi (Pi Desktop) | `~/.pi/agent/models.json` | `~/.pi/agent/skills` |
| Antigravity | `~/.gemini/config/config.json` | `~/.gemini/config/skills` |

### Built-in providers

OpenCode Zen, DeepSeek, StepFun, Command Code, Grok (xAI), Zhipu GLM, MiniMax, Xiaomi MiMo, and Custom Provider.

You can also add your own providers by dropping provider plugin JSON files into `~/.providerdock/plugins/providers/`.

### How it works

```
   OpenCode / Claude Code / Codex / omp / Pi / ...
                │  OpenAI or Anthropic protocol requests
                ▼
   ProviderDock local gateway  127.0.0.1:18080
                │  resolved by the agent's model binding order
                ▼
   Subscription A (OpenCode Zen) → upstream
   Subscription B (DeepSeek)     → upstream
   Subscription C (Custom)       → upstream
```

Each agent supports two connection modes:

- **Local routing**: point the agent's base URL at the local gateway. ProviderDock handles subscription selection, protocol translation, metering, and logging; changing model binding order takes effect without touching the agent config.
- **Direct config**: write the selected subscription's endpoint, key, and models directly into the agent's config file, bypassing the gateway.

### Tech stack

- Frontend: React 19 · TypeScript · Vite 8 · Ant Design 6 · @ant-design/charts · react-countup
- Backend: Rust · Tauri 2 · rusqlite (SQLite) · reqwest (rustls) · tokio · serde
- Desktop shell: Tauri 2 (macOS / Windows / Linux)

### Prebuilt downloads

Download from [GitHub Releases](https://github.com/0xec/ProviderDock/releases):

- macOS Apple Silicon: `.dmg`
- Windows x64: `.msi` installer or portable `.zip`
- Windows ARM64: portable `.zip`

Linux can be built locally using the steps below; CI does not currently publish Linux packages.

### Getting started

Prerequisites:

- [Bun](https://bun.sh/) (recommended; the project config uses bun); if using Node.js, use Node.js 20.19+ or 22.12+
- A stable Rust toolchain
- Tauri 2 platform dependencies: Xcode Command Line Tools on macOS; WebView2 and MSVC build tools on Windows; `webkit2gtk` and friends on Linux — see the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)

Install dependencies and start in development mode:

```bash
bun install
bun run tauri dev
```

Build installers:

```bash
bun run tauri build
```

Start only the frontend (Tauri APIs are unavailable; useful for UI debugging):

```bash
bun run dev
```

npm works too: `npm install`, `npm run tauri dev`, `npm run tauri build`.

### Usage flow

1. Open **Subscription pool** and add your subscription accounts or API keys; fetch their model catalogs as needed.
2. Open **Agent**, pick the agent you want to manage, and toggle it on.
3. Bind models: select models from different subscriptions and drag to set routing priority; optionally set a default model.
4. Choose a connection mode (local routing / direct config) and click **Sync config** to write the agent's config file.
5. Turn on **Routing** in the title bar, then watch requests and costs on the **Usage** page.

### Data and privacy

Application data is stored locally under `~/.providerdock/`:

| Path | Description |
| --- | --- |
| `data.db` | SQLite database: subscriptions, agent bindings, MCP, skills, usage logs, settings |
| `.master.key` | A locally generated 32-byte master key |
| `backups/` | Backups of each agent's original config |
| `skills/` | Central skills directory |
| `plugins/providers/` | Custom provider plugins |
| `logs/app.log` | Application log |
| `models_dev_cache.json` | Cached model metadata from models.dev |

- API keys are encrypted with the locally generated master key in ProviderDock's database. Inference and quota requests send the key to the configured upstream provider; **Direct config** mode also writes it into the corresponding agent's config file.
- The gateway listens on `127.0.0.1` only and is not exposed to the network.
- Agent config files are backed up before every sync and can be restored at any time.
- The app collects no telemetry. Network requests are used for inference forwarding, quota checks, model catalogs and models.dev metadata, and searching or installing skills from skills.sh.

### Project structure

```
src/                   React frontend
  pages/               Agent / Subscription pool / MCP / Skills / Usage / Settings
  api/                 Typed wrappers around Tauri commands
  store.tsx            Global snapshot and state
  theme.ts             Theme and appearance settings
  FloatingWidget.tsx   Desktop floating widget
src-tauri/             Rust backend
  src/lib.rs           Tauri command registration and app setup
  src/agents/          Agent adapters and config read/write/backup
  src/providers/       Provider adapters, upstream requests, and quota queries
  src/gateway/         Local HTTP routing and request handling
  src/protocol/        OpenAI / Anthropic protocol conversion
  src/model.rs         Shared data models
  src/state.rs         Application state and subscription data
  src/ops.rs           Business operations
  src/storage.rs       SQLite storage
  src/quota.rs         Quota snapshots and display data
  src/analytics.rs     Usage analytics
  src/skills.rs        Skills scan / install / update
  src/modelsdev.rs     models.dev metadata sync
  src/crypto.rs        Local master-key encryption
  src/paths.rs         Data directories
  src/widget_sync.rs   macOS WidgetKit data sync
  macos-widget/        WidgetKit extension and shared code
```

### Platform support

- **macOS**: Native overlay title bar and WidgetKit widget support (the widget requires macOS 14+); CI currently publishes Apple Silicon builds.
- **Windows**: x64 and ARM64 are supported; CI publishes an x64 MSI / portable package and an ARM64 portable package.
- **Linux**: Buildable with the platform dependencies required by Tauri; CI does not currently publish Linux packages.

### License

This project is licensed under the [GNU General Public License v3.0](LICENSE).
