# ProviderDock

**[简体中文](#简体中文) | [English](#english)**

统一管理多个 AI 编程 Agent 的模型来源：把 OpenCode、Claude Code、Claude Desktop、Codex、omp、Antigravity 等工具的模型请求，集中路由到你自己的模型订阅与 API Key 上。

ProviderDock 是原 Qt 版的 Tauri 重写版，数据目录保持一致（`~/.ai-sub-switch`），可直接沿用原有数据。

---

## 简体中文

### 界面预览

| Agent 配置中心 | 订阅池 |
| --- | --- |
| ![Agent 配置中心](docs/screenshots/agents.png) | ![订阅池](docs/screenshots/pool.png) |

| MCP 中心 | Skills 中心 |
| --- | --- |
| ![MCP 中心](docs/screenshots/mcp.png) | ![Skills 中心](docs/screenshots/skills.png) |

| 用量分析 |
| --- |
| ![用量分析](docs/screenshots/analytics.png) |

### 功能特性

- **Agent 配置中心** — 一键启用 / 停用各 Agent；把多个订阅账号的模型混合绑定到同一个 Agent，拖拽调整路由优先级；支持「本地路由」与「直写配置」两种接入方式；写入前自动备份原配置，配置内容可预览、可恢复。
- **订阅池** — 管理 OpenCode Zen、DeepSeek、阶跃星辰、Command Code、Grok (xAI)、智谱 GLM、MiniMax、小米 MiMo 以及任意自定义 Provider；API Key 本地加密存储；额度自动刷新（启动后立即刷新，之后每 5 分钟一次）；支持窗口额度与余额两种口径；从上游 `/models` 拉取模型列表，并用 models.dev 补全上下文长度、最大输出、模态与推理档位等参数。
- **本地路由网关** — 内置 HTTP 网关（默认 `127.0.0.1:18080`），按「Agent → 模型绑定顺序」把请求转发到对应订阅与上游；OpenAI Chat Completions / Responses 与 Anthropic Messages 协议自动互转；支持 SSE 流式转发；记录每次请求的 Tokens、成本、缓存命中、速度、首字延迟与错误状态。
- **MCP 中心** — 统一登记 MCP 服务器（本地命令或远程 URL），扫描各 Agent 已有配置，一键分发 / 同步到多个 Agent。
- **Skills 中心** — 维护中央 Skills 目录，支持从 skills.sh 搜索安装、检查 git 更新并升级，再把技能同步到各 Agent 的 skills 目录。
- **用量分析** — 总成本、请求数、真实消耗 Tokens、平均缓存命中率；按今日 / 7 天 / 30 天及 Agent 过滤；柱状图按天（今日按小时）展示，并附请求明细日志。
- **悬浮窗** — 置顶透明小窗，支持卡片与胶囊两种形态，15 秒自动刷新，macOS 下在所有桌面空间可见。
- **桌面体验** — 无边框自绘标题栏、macOS 红绿灯适配、`⌘,` 打开设置、明暗主题 / 对比度 / 强调色、开机自启。

### 支持的 Agent

| Agent | 默认配置文件 | Skills 目录 |
| --- | --- | --- |
| OpenCode | `~/.config/opencode/opencode.json` | `~/.config/opencode/skills` |
| Claude Code | `~/.claude/settings.json` | `~/.claude/skills` |
| Claude Desktop | 由应用托管 | — |
| Codex | `~/.codex/config.toml` | `~/.codex/skills` |
| omp | `~/.omp/agent/models.yml` | `~/.omp/agent/skills` |
| Antigravity | `~/.gemini/config/config.json` | `~/.gemini/config/skills` |

### 内置 Provider

OpenCode Zen、DeepSeek、阶跃星辰 StepFun、Command Code、Grok (xAI)、智谱 GLM、MiniMax、小米 MiMo、自定义 Provider。

还可以把 Provider 插件 JSON 放入 `~/.ai-sub-switch/plugins/providers/` 来扩展自定义服务商。

### 工作原理

```
   OpenCode / Claude Code / Codex / omp / ...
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

### 快速开始

前置要求：

- [Bun](https://bun.sh/)（推荐，项目配置默认使用 bun）或 Node.js 18+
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

所有数据都保存在本机 `~/.ai-sub-switch/` 目录（与原 Qt 版相同，可直接迁移）：

| 路径 | 说明 |
| --- | --- |
| `data.db` | SQLite 数据库：订阅、Agent 绑定、MCP、Skills、用量日志、设置 |
| `.master.key` | 本机生成的 32 字节主密钥 |
| `backups/` | 各 Agent 原配置备份 |
| `skills/` | 中央 Skills 目录 |
| `plugins/providers/` | 自定义 Provider 插件 |
| `logs/app.log` | 运行日志 |
| `models_dev_cache.json` | models.dev 模型参数缓存 |

- API Key 使用本机生成的主密钥加密后存入数据库，不会上传到任何服务器。
- 网关仅监听 `127.0.0.1`，不对外网开放。
- 同步配置前会先备份 Agent 原配置文件，之后可随时恢复。
- 应用本身不收集遥测数据；联网仅发生在拉取额度、模型目录、models.dev 参数或查询 skills.sh 时。

### 项目结构

```
src/                    React 前端
  pages/                Agent / 订阅池 / MCP / Skills / 用量 / 设置
  api.ts                Tauri 命令的 TypeScript 封装
  store.tsx             全局快照与状态
  theme.ts              主题与外观设置
  FloatingWidget.tsx    桌面悬浮窗
src-tauri/              Rust 后端
  src/lib.rs            Tauri 命令注册与应用启动
  src/gateway.rs        本地路由网关（SSE 代理）
  src/agents.rs         Agent 描述与配置文件读写 / 备份
  src/providers.rs      Provider 目录与额度查询
  src/quota.rs          各 Provider 额度接口实现
  src/modelsdev.rs      models.dev 模型参数同步
  src/skills.rs         Skills 扫描 / 安装 / 更新
  src/ops.rs            业务操作
  src/storage.rs        SQLite 存储
  src/crypto.rs         本地主密钥加密
  src/analytics.rs      用量统计
  src/paths.rs          数据目录
```

### 平台支持

- **macOS**：完整支持，使用原生 Overlay 标题栏与红绿灯位置。
- **Windows**：支持，使用自绘窗口按钮与标题栏。
- **Linux**：可构建运行，遵循 Tauri 的平台支持范围。

### 许可证

本项目暂未声明开源许可证。

---

## English

**[简体中文](#简体中文) | [English](#english)**

Manage model sources for all your AI coding agents in one place: route requests from OpenCode, Claude Code, Claude Desktop, Codex, omp, and Antigravity to your own model subscriptions and API keys.

ProviderDock is a Tauri rewrite of the original Qt app. It keeps the same data directory (`~/.ai-sub-switch`), so existing data carries over unchanged.

### Screenshots

| Agent Configuration | Subscription Pool |
| --- | --- |
| ![Agent Configuration](docs/screenshots/agents.png) | ![Subscription Pool](docs/screenshots/pool.png) |

| MCP Center | Skills Center |
| --- | --- |
| ![MCP Center](docs/screenshots/mcp.png) | ![Skills Center](docs/screenshots/skills.png) |

| Usage Analytics |
| --- |
| ![Usage Analytics](docs/screenshots/analytics.png) |

### Features

- **Agent configuration center** — Enable or disable each agent with one click; mix models from multiple subscription accounts within a single agent and drag to reorder routing priority; choose between **local routing** and **direct config** modes; original config files are backed up automatically before every write, and changes can be previewed and restored.
- **Subscription pool** — Manage OpenCode Zen, DeepSeek, StepFun, Command Code, Grok (xAI), Zhipu GLM, MiniMax, Xiaomi MiMo, and any custom provider; API keys are encrypted at rest; quotas refresh automatically (immediately after launch, then every 5 minutes); supports both window-based and balance-based quota modes; fetches the upstream model catalog from `/models` and enriches context limits, max output, modalities, and reasoning levels via models.dev.
- **Local routing gateway** — A built-in HTTP gateway (default `127.0.0.1:18080`) that forwards requests to the right subscription and upstream based on the agent's model binding order; translates between OpenAI Chat Completions / Responses and Anthropic Messages; supports SSE streaming; logs tokens, cost, cache hits, speed, time-to-first-token, and error status for every request.
- **MCP center** — Register MCP servers (local commands or remote URLs) in one place, scan existing agent configs, and distribute or sync them to multiple agents.
- **Skills center** — Maintain a central skills directory, search and install from skills.sh, check for git updates, and sync skills to each agent's skills directory.
- **Usage analytics** — Total cost, request count, real token consumption, and average cache hit rate; filter by today / 7 days / 30 days and by agent; daily bar charts (hourly for today) plus a detailed request log.
- **Floating widget** — An always-on-top translucent window in card or pill form, refreshed every 15 seconds, visible across all macOS Spaces.
- **Desktop experience** — Custom borderless title bar, macOS traffic-light layout, `⌘,` for settings, light/dark themes with contrast and accent color options, and launch at login.

### Supported agents

| Agent | Default config file | Skills directory |
| --- | --- | --- |
| OpenCode | `~/.config/opencode/opencode.json` | `~/.config/opencode/skills` |
| Claude Code | `~/.claude/settings.json` | `~/.claude/skills` |
| Claude Desktop | Managed by the app | — |
| Codex | `~/.codex/config.toml` | `~/.codex/skills` |
| omp | `~/.omp/agent/models.yml` | `~/.omp/agent/skills` |
| Antigravity | `~/.gemini/config/config.json` | `~/.gemini/config/skills` |

### Built-in providers

OpenCode Zen, DeepSeek, StepFun, Command Code, Grok (xAI), Zhipu GLM, MiniMax, Xiaomi MiMo, and Custom Provider.

You can also add your own providers by dropping provider plugin JSON files into `~/.ai-sub-switch/plugins/providers/`.

### How it works

```
   OpenCode / Claude Code / Codex / omp / ...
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

### Getting started

Prerequisites:

- [Bun](https://bun.sh/) (recommended; the project config uses bun) or Node.js 18+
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

Everything is stored locally under `~/.ai-sub-switch/` (the same directory as the original Qt app, so you can migrate seamlessly):

| Path | Description |
| --- | --- |
| `data.db` | SQLite database: subscriptions, agent bindings, MCP, skills, usage logs, settings |
| `.master.key` | A locally generated 32-byte master key |
| `backups/` | Backups of each agent's original config |
| `skills/` | Central skills directory |
| `plugins/providers/` | Custom provider plugins |
| `logs/app.log` | Application log |
| `models_dev_cache.json` | Cached model metadata from models.dev |

- API keys are encrypted with the locally generated master key before being stored in the database, and are never uploaded to any server.
- The gateway listens on `127.0.0.1` only and is not exposed to the network.
- Agent config files are backed up before every sync and can be restored at any time.
- The app itself collects no telemetry; network access happens only when refreshing quotas, model catalogs, models.dev metadata, or querying skills.sh.

### Project structure

```
src/                   React frontend
  pages/               Agent / Subscription pool / MCP / Skills / Usage / Settings
  api.ts               Typed wrappers around Tauri commands
  store.tsx            Global snapshot and state
  theme.ts             Theme and appearance settings
  FloatingWidget.tsx   Desktop floating widget
src-tauri/             Rust backend
  src/lib.rs           Tauri command registration and app setup
  src/gateway.rs       Local routing gateway (SSE proxy)
  src/agents.rs        Agent descriptors and config file read/write/backup
  src/providers.rs     Provider catalog and quota queries
  src/quota.rs         Per-provider quota API implementations
  src/modelsdev.rs     models.dev metadata sync
  src/skills.rs        Skills scan / install / update
  src/ops.rs           Business operations
  src/storage.rs       SQLite storage
  src/crypto.rs        Local master-key encryption
  src/analytics.rs     Usage analytics
  src/paths.rs         Data directories
```

### Platform support

- **macOS**: Fully supported, with the native overlay title bar and traffic-light position.
- **Windows**: Supported, with custom window buttons and title bar.
- **Linux**: Buildable and runnable, following Tauri's supported platforms.

### License

No open-source license has been declared for this project yet.
