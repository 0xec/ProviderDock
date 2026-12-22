# ProviderDock

[![Release](https://img.shields.io/github/v/release/0xec/ProviderDock)](https://github.com/0xec/ProviderDock/releases)
[![License: GPLv3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)
[![Build](https://github.com/0xec/ProviderDock/actions/workflows/build.yml/badge.svg)](https://github.com/0xec/ProviderDock/actions/workflows/build.yml)

**[简体中文](#简体中文) | [English](#english)**

桌面应用的统一配置管理平台——一处管理 14 款 AI 编程 Agent 的模型来源、MCP 服务器、Skills，以及实时本地路由、配额监控、云端同步与多语言界面。无需各 Agent 应用单独配置，ProviderDock 集中管理订阅账号、MCP 工具、技能库与本地路由策略。

ProviderDock 基于 Tauri 2 构建，所有数据保存在本机 `~/.providerdock` 目录。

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

- **Agent 配置中心** — 双栏工作区布局，自动识别已安装的 14 款 Agent 并一键启用 / 停用；把多个订阅账号的模型混合绑定到同一个 Agent，拖拽调整路由优先级；支持可配置的思考档位映射（含缺失档位向上/向下回退方向）与辅助模型锁定；支持「本地路由」与「直写配置」两种接入方式；写入前自动备份原配置，支持实时预览与一键恢复。
- **订阅池** — 管理 OpenCode Zen、DeepSeek、阶跃星辰、Command Code、Grok (xAI)、智谱 GLM、MiniMax、小米 MiMo 以及任意自定义 Provider；支持添加/编辑前测试 Token 与 Base URL 连通性，并实时展示服务信号状态；API Key 使用 `enc:v2` 本地主密钥加密存储；额度在启动后自动刷新（之后约每 5 分钟）；支持窗口额度、余额与免查询三种口径；从上游 `/models` 拉取模型目录，并用 models.dev 交互式匹配补全上下文长度、最大输出、模态与推理档位等参数。
- **本地路由网关** — 内置 HTTP 网关（默认 `127.0.0.1:18080`），按「Agent → 模型绑定顺序」转发请求；OpenAI Chat Completions / Responses 与 Anthropic Messages 协议自动互转；支持可选网关 API Key 鉴权与局域网监听开关；支持 SSE 流式转发与会话亲和性（Session ID 追踪与 `prompt_cache_key` 派生）；记录每次请求的输入/输出 Tokens、思考档位、缓存命中、速度、首字延迟与异常详情。
- **MCP 中心** — 统一登记 MCP 服务器（本地命令或远程 URL），支持本地命令环境变量、远程请求头、连通性与工具列表探测；内置本地 stdio-to-HTTP MCP 桥接以适配不同 Agent；扫描各 Agent 已有配置并一键分发同步（独立于 Agent 代理开关）。
- **Skills 中心** — 维护中央 Skills 目录（`~/.providerdock/skills`），支持从 skills.sh 搜索安装、检查 Git 更新并升级，再同步到各 Agent 的 skills 目录（独立于 Agent 代理开关）。
- **用量分析** — 计量经过本地路由网关代理的请求；汇总真实消耗 Tokens、总请求数、平均缓存命中率与估算总成本；支持按今日 / 7 天 / 30 天及 Agent 过滤；柱状图支持按 Tokens / 请求数 / 成本切换展示（今日固定 24 小时桶、多日按天）；请求明细表支持点击复制会话 ID、查看思考档位转换，点击非 200 状态码标签可按需查看原始请求与响应。
- **云端同步** — 卡片式多源同步管理，支持 **iCloud Drive** 与 **S3 兼容存储**（AWS S3、腾讯云 COS、Cloudflare R2、MinIO 等）；各同步源独立保存配置、启用开关、加密口令与最后同步时间，点击卡片弹出详情配置窗口；支持端到端加密、定时自动拉取、配置变更自动上传，以及覆盖本地前自动保留最近一次回滚备份。
- **额度小组件** — 桌面悬浮窗支持卡片与胶囊两种形态，约每 15 秒刷新；macOS 14+ 另提供原生 WidgetKit 系统小组件（支持多语言）。
- **多语言与桌面体验** — 内置 10 种语言（简体中文、繁體中文、English、日本語、한국어、Français、Português (Brasil)、Español、Deutsch、Русский）并支持跟随系统（含 macOS WidgetKit）；无边框自绘标题栏、macOS 红绿灯适配、`⌘,` 打开设置、明暗主题 / 预设配色 / 高对比度 / 强调色 / 界面动效开关、开机自启与静默启动；内置基于 GitHub Releases Atom 源的自动更新检测。

### 支持的 Agent（14 款）

| Agent | 默认配置文件 | Skills 目录 |
| --- | --- | --- |
| OpenCode | `~/.config/opencode/opencode.json` | `~/.config/opencode/skills` |
| Claude Code | `~/.claude/settings.json` | `~/.claude/skills` |
| Claude Desktop | 由应用托管 | — |
| Codex | `~/.codex/config.toml` | `~/.codex/skills` |
| omp | `~/.omp/agent/models.yml` | `~/.omp/agent/skills` |
| Pi (Pi Desktop) | `~/.pi/agent/models.json` | `~/.pi/agent/skills` |
| Antigravity | `~/.gemini/config/config.json` | `~/.gemini/config/skills` |
| Grok Build | `~/.grok/config.toml` | — |
| DeepSeek Harness (dsh) | `~/.dsh/cordis.patch.yml` | `~/.dsh/skills` |
| Qwen Code | `~/.qwen/settings.json` | `~/.qwen/skills` |
| CodeBuddy | `~/.codebuddy/models.json` | `~/.codebuddy/skills` |
| Kimi Code | `~/.kimi-code/config.toml` | — |
| MiMo Code | `~/.config/mimocode/mimocode.jsonc` | — |
| ZCode | `~/.zcode/v2/provider_config.json` | `~/.zcode/skills` |

### 内置 Provider

OpenCode Zen、DeepSeek、阶跃星辰 StepFun、Command Code、Grok (xAI)、智谱 GLM、MiniMax、小米 MiMo、自定义 Provider。

### 工作原理

```
   OpenCode / Claude Code / Codex / omp / Pi / Qwen / Kimi / ...
                │  OpenAI 或 Anthropic 协议请求
                ▼
   ProviderDock 本地网关  127.0.0.1:18080（可选 API Key / 局域网监听）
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

- 前端：React 19 · TypeScript · Vite 8 · Ant Design 6 · @ant-design/charts · i18next / react-i18next · react-countup
- 后端：Rust · Tauri 2 · rusqlite (SQLite) · reqwest (rustls) · tokio · serde · aes-gcm / pbkdf2
- 桌面壳：Tauri 2（macOS / Windows / Linux）+ macOS WidgetKit 扩展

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

1. 打开「订阅池」，添加订阅账号或 API Key，可先测试连通性再保存，按需拉取模型目录。
2. 回到「Agent」，选择要接管的 Agent 并开启启用开关。
3. 绑定模型：在双栏工作区勾选来自不同订阅的模型，调整优先级并按需设置默认模型。
4. 选择接入方式（本地路由 / 直写配置），同步写入 Agent 配置文件。
5. 在标题栏开启「路由」，即可在「用量」页查看请求与成本统计；如需多设备同步，在「设置 → 安全与同步」配置 iCloud Drive 或 S3 同步卡片。

### 数据与隐私

应用数据均保存在本机 `~/.providerdock/` 目录：

| 路径 | 说明 |
| --- | --- |
| `data.db` | SQLite 数据库：订阅、Agent 绑定、MCP、Skills、用量日志、设置 |
| `.master.key` | 本机生成的 32 字节主密钥 |
| `backups/` | 各 Agent 原配置备份与云同步本地回滚快照 |
| `skills/` | 中央 Skills 目录 |
| `logs/app.log` | 运行日志（自动脱敏密钥） |
| `models_dev_cache.json` | models.dev 模型参数缓存 |

- API Key 在本地数据库中使用主密钥以 `enc:v2` 加密存储（兼容读取迁移 `enc:v1`）。发起推理或刷新额度时，密钥发送给该订阅配置的上游服务商；「直写配置」模式会把密钥写入对应 Agent 配置文件。
- 网关默认仅监听 `127.0.0.1`，可选开启网关 API Key 鉴权与局域网监听。
- 同步配置前自动备份 Agent 原配置文件，应用云端快照前自动保存最近一次本地回滚备份；文件写入采用原子替换并保留安全权限（新文件默认 `0600`）。
- 应用本身不收集遥测数据。联网请求仅用于模型推理转发、额度查询、模型目录与 models.dev 元数据同步、skills.sh 搜索安装、GitHub Releases 更新检测，以及用户主动启用的云端同步。

### 项目结构

```
src/                        React 前端
  pages/                    Agents / Pool / MCP / Skills / Analytics / Settings
  components/               公共组件与子模块（agents / pool / cloud-sync）
  api/                      Tauri 命令的 TypeScript 封装
  hooks/                    快照、信号探测、MCP 测试与 Toast 等 Hooks
  i18n/                     10 国语言包（locales/）与语言切换逻辑
  store.tsx                 全局快照与状态
  theme.ts                  主题、配色预设与外观设置
  FloatingWidget.tsx        桌面悬浮窗
src-tauri/                  Rust 后端
  src/lib.rs                Tauri 命令注册与应用启动
  src/agents/               14 款 Agent 适配器、配置读写、探测与备份
  src/providers/            9 类 Provider 适配器、上游请求与额度查询
  src/gateway/              本地 HTTP 路由、鉴权、SSRF 防护与请求管道
  src/protocol/             OpenAI / Anthropic 协议转换与流式解析
  src/ops/                  业务操作层（Agent / 订阅 / MCP / Skills / 云同步）
  src/commands/             Tauri IPC 命令入口
  src/storage/              SQLite 存储层（分表模块）
  src/cloud_sync/           S3 与 iCloud 多源同步、端到端加密与回滚
  src/skills/               Skills 扫描 / 安装 / 归档 / Git 更新
  src/i18n.rs               后端多语言加载（locales/）
  src/gateway_auth.rs       本地网关鉴权令牌管理
  src/crypto.rs             本地主密钥加密（enc:v2）
  src/updater.rs            GitHub Releases Atom 更新检测
  src/widget_sync.rs        macOS WidgetKit 数据同步
  macos-widget/             WidgetKit 扩展与多语言资源
```

### 平台支持

- **macOS**：支持原生 Overlay 标题栏与 WidgetKit 系统小组件（小组件要求 macOS 14+）；当前 CI 发布 Apple Silicon 版本。
- **Windows**：支持 x64 与 ARM64；CI 提供 x64 MSI / portable 包及 ARM64 portable 包。
- **Linux**：可按 Tauri 平台依赖自行构建运行；当前 CI 暂未提供 Linux 发布包。

### 许可证

本项目基于 [GNU General Public License v3.0](LICENSE) 开源。

---

## English

**[简体中文](#简体中文) | [English](#english)**

Desktop application for unified configuration—manage model sources, MCP servers, and skills for 14 AI coding agents in one place, with real-time local routing, quota monitoring, multi-source cloud sync, and 10-language localization. Instead of configuring each agent individually, ProviderDock centralizes subscriptions, MCP tools, skill libraries, and routing policies.

ProviderDock is built with Tauri 2. All data is stored locally in `~/.providerdock`.

### Features

- **Agent configuration center** — Dual-column workspace that detects 14 installed agents with one-click enable/disable; mix models from multiple subscriptions within a single agent and drag to reorder routing priority; configurable thinking-level mapping (with up/down fallback direction) and auxiliary model lock; choose between **local routing** and **direct config** modes; automatic backups before every write, with live preview and restore.
- **Subscription pool** — Manage OpenCode Zen, DeepSeek, StepFun, Command Code, Grok (xAI), Zhipu GLM, MiniMax, Xiaomi MiMo, and custom providers; test Token and Base URL connectivity before saving and view live server signal status; API keys are encrypted locally with `enc:v2`; quotas auto-refresh on launch and every ~5 minutes; supports window, balance, and no-quota modes; fetches `/models` catalogs and enriches context limits, max output, modalities, and reasoning levels via models.dev.
- **Local routing gateway** — Built-in HTTP gateway (default `127.0.0.1:18080`) routing by agent model binding order; automatic translation between OpenAI Chat Completions / Responses and Anthropic Messages; optional gateway API Key authentication and LAN listening toggle; SSE streaming with session ID tracking and `prompt_cache_key` affinity; logs tokens, thinking effort, cache hits, speed, TTFT, and error details.
- **MCP center** — Register local-command or remote-URL MCP servers with env vars, custom headers, and connectivity/tool probing; built-in local stdio-to-HTTP MCP bridge for agent compatibility; scan existing agent configs and sync across agents independently of agent routing switches.
- **Skills center** — Maintain a central skills directory (`~/.providerdock/skills`), search and install from skills.sh, check for Git updates, and sync skills to each agent's skills directory.
- **Usage analytics** — Meters requests proxied through the local gateway; tracks token consumption, request count, average cache hit rate, and estimated cost; filter by today / 7 days / 30 days and agent; switchable bar charts for Tokens / Requests / Cost (24-hour buckets for today, daily for multi-day); detailed logs include clickable session IDs, thinking effort changes, and on-demand raw request/response inspection for non-200 responses.
- **Cloud sync** — Card-based multi-source sync supporting **iCloud Drive** and **S3-compatible storage** (AWS S3, Tencent COS, Cloudflare R2, MinIO, etc.); independent settings, enable switch, encryption passphrase, and last sync time per source; click any card to open the detail configuration modal; supports end-to-end encryption, scheduled pulls, auto-upload on changes, and automatic local rollback snapshots.
- **Quota widgets** — Floating desktop widget in card or pill form (~15s refresh), plus a native localized macOS 14+ WidgetKit widget.
- **Localization & desktop experience** — 10 built-in languages (zh-CN, zh-TW, en-US, ja-JP, ko-KR, fr-FR, pt-BR, es-ES, de-DE, ru-RU) plus Follow System (including macOS WidgetKit); custom borderless title bar, macOS traffic-light layout, `⌘,` for settings, light/dark presets, high contrast, accent colors, UI motion toggle, launch at login, silent start, and GitHub Releases Atom-based update checks.

### Supported agents (14)

| Agent | Default config file | Skills directory |
| --- | --- | --- |
| OpenCode | `~/.config/opencode/opencode.json` | `~/.config/opencode/skills` |
| Claude Code | `~/.claude/settings.json` | `~/.claude/skills` |
| Claude Desktop | Managed by the app | — |
| Codex | `~/.codex/config.toml` | `~/.codex/skills` |
| omp | `~/.omp/agent/models.yml` | `~/.omp/agent/skills` |
| Pi (Pi Desktop) | `~/.pi/agent/models.json` | `~/.pi/agent/skills` |
| Antigravity | `~/.gemini/config/config.json` | `~/.gemini/config/skills` |
| Grok Build | `~/.grok/config.toml` | — |
| DeepSeek Harness (dsh) | `~/.dsh/cordis.patch.yml` | `~/.dsh/skills` |
| Qwen Code | `~/.qwen/settings.json` | `~/.qwen/skills` |
| CodeBuddy | `~/.codebuddy/models.json` | `~/.codebuddy/skills` |
| Kimi Code | `~/.kimi-code/config.toml` | — |
| MiMo Code | `~/.config/mimocode/mimocode.jsonc` | — |
| ZCode | `~/.zcode/v2/provider_config.json` | `~/.zcode/skills` |

### Built-in providers

OpenCode Zen, DeepSeek, StepFun, Command Code, Grok (xAI), Zhipu GLM, MiniMax, Xiaomi MiMo, and Custom Provider.

### How it works

```
   OpenCode / Claude Code / Codex / omp / Pi / Qwen / Kimi / ...
                │  OpenAI or Anthropic protocol requests
                ▼
   ProviderDock local gateway  127.0.0.1:18080 (optional API key / LAN toggle)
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

- Frontend: React 19 · TypeScript · Vite 8 · Ant Design 6 · @ant-design/charts · i18next / react-i18next · react-countup
- Backend: Rust · Tauri 2 · rusqlite (SQLite) · reqwest (rustls) · tokio · serde · aes-gcm / pbkdf2
- Desktop shell: Tauri 2 (macOS / Windows / Linux) + macOS WidgetKit extension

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

1. Open **Subscription pool**, add your subscription accounts or API keys (test connectivity first if desired), and fetch their model catalogs.
2. Open **Agents**, pick the agent you want to manage, and toggle it on.
3. Bind models in the dual-column workspace from different subscriptions, adjust priority, and optionally set a default model.
4. Choose a connection mode (local routing / direct config) and sync the agent's config file.
5. Turn on **Gateway** in the title bar to monitor requests and costs in **Usage**; configure iCloud Drive or S3 cards under **Settings → Security & Sync** for cross-device sync.

### Data and privacy

Application data is stored locally under `~/.providerdock/`:

| Path | Description |
| --- | --- |
| `data.db` | SQLite database: subscriptions, agent bindings, MCP, skills, usage logs, settings |
| `.master.key` | A locally generated 32-byte master key |
| `backups/` | Agent config backups and cloud sync rollback snapshots |
| `skills/` | Central skills directory |
| `logs/app.log` | Application log (secrets automatically redacted) |
| `models_dev_cache.json` | Cached model metadata from models.dev |

- API keys are encrypted locally using the master key with `enc:v2` (backward-compatible migration from `enc:v1`). Inference and quota requests send keys to the configured upstream provider; **Direct config** mode also writes them into the corresponding agent's config file.
- The gateway defaults to `127.0.0.1` only, with optional gateway API key authentication and LAN listening toggle.
- Agent config files are backed up before every sync, and a local rollback snapshot is saved before applying cloud sync backups. Writes are atomic with restrictive permissions (`0600` for new files).
- No telemetry is collected. Network requests are used only for inference forwarding, quota checks, model catalogs and models.dev metadata, skills.sh search/install, GitHub Releases update checks, and user-enabled cloud sync.

### Project structure

```
src/                        React frontend
  pages/                    Agents / Pool / MCP / Skills / Analytics / Settings
  components/               Shared UI and submodules (agents / pool / cloud-sync)
  api/                      Typed wrappers around Tauri commands
  hooks/                    Snapshot, signal probing, MCP tests, and toast hooks
  i18n/                     10-language locale bundles (locales/) and switcher
  store.tsx                 Global snapshot and state
  theme.ts                  Themes, presets, and appearance settings
  FloatingWidget.tsx        Desktop floating widget
src-tauri/                  Rust backend
  src/lib.rs                Tauri command registration and app setup
  src/agents/               14 agent adapters, config IO, detection, and backups
  src/providers/            9 provider adapters, upstream requests, and quotas
  src/gateway/              Local HTTP gateway, auth, SSRF guard, and pipeline
  src/protocol/             OpenAI / Anthropic translation and SSE parsing
  src/ops/                  Business operations (agents / subs / MCP / skills / sync)
  src/commands/             Tauri IPC command handlers
  src/storage/              SQLite storage layer
  src/cloud_sync/           S3 & iCloud multi-source sync, crypto, and rollback
  src/skills/               Skills scan / install / archive / Git updates
  src/i18n.rs               Backend localization loader (locales/)
  src/gateway_auth.rs       Local gateway authentication token management
  src/crypto.rs             Local master-key encryption (enc:v2)
  src/updater.rs            GitHub Releases Atom update checker
  src/widget_sync.rs        macOS WidgetKit data sync
  macos-widget/             WidgetKit extension and localized resources
```

### Platform support

- **macOS**: Native overlay title bar and localized WidgetKit widget support (macOS 14+ required for widget); CI currently publishes Apple Silicon builds.
- **Windows**: x64 and ARM64 are supported; CI publishes an x64 MSI / portable package and an ARM64 portable package.
- **Linux**: Buildable with the platform dependencies required by Tauri; CI does not currently publish Linux packages.

### License

This project is licensed under the [GNU General Public License v3.0](LICENSE).
