# Changelog

## [v0.8.0] - 2026-12-26

### 新增功能
- **macOS 菜单栏实时 Token 速度**:
  - 托盘图标右侧实时显示本地路由网关输出速度（`tok/s`），基于 2s 滑动窗口聚合多并发请求，支持跨协议流、透传流与非流式响应
  - 在「设置 → 常规 → 显示偏好」中新增开关（默认开启，可立即切换），并纳入云端同步与全部 10 国语言国际化
- **Windows 任务栏实时 Token 速度与开机自启优化**:
  - 在 Windows 任务栏系统托盘左侧实时显示 Token 生成速度（`tok/s`），自动避让其他任务栏工具，支持跟随强调色与设置页开关控制
  - 重构 Windows 开机自启实现
- **Skills 搜索体验优化**:
  - 在 `skills.sh` 搜索结果中，已安装的 Skill 名称旁直接显示「已安装」标签

### 问题修复
- 修复非 Windows 平台上 `taskbar_widget::start` 重导出产生的编译警告

## [v0.7.0] - 2026-12-22

### 新增功能
- **10 国语言国际化（i18n）**:
  - 完整支持简体中文、繁體中文、English、日本語、한국어、Français、Português (Brasil)、Español、Deutsch、Русский 以及「跟随系统」，覆盖前端界面、Rust 后端提示、桌面悬浮窗与 macOS WidgetKit 系统小组件
  - 设置页支持实时切换语言并持久化同步
- **卡片式多源云端同步重构**:
  - 「设置 → 安全与同步」改为卡片式布局：每个同步源（iCloud Drive / S3 兼容存储）独立一张卡片，直接展示启用开关、自动同步/已加密标签与最后同步时间
  - 点击卡片弹出详情配置弹窗，支持独立保存各同步源配置、加密口令与同步状态，提供 `Delete & Disable` 与 `Save & Close` 操作
  - 新增 `toggle_cloud_sync_provider` 命令，支持旧版配置与同步状态自动迁移，并支持按同步源单独清除配置
- **订阅池连通性测试与实时信号状态**:
  - 添加或编辑订阅前支持测试 Token 与 Base URL 连通性
  - 订阅卡片实时显示上游服务信号状态（延迟与可用性），并优化弹窗与 `models.dev` 选择器体验
- **网关 API Key 与局域网监听**:
  - 设置页新增本地路由网关 API Key 鉴权与局域网监听开关，并重新梳理设置页卡片布局

### 界面与体验优化
- **Agent 双栏工作区重构**:
  - 重构 `AgentsPage` 为双栏工作区，模型选择与调用顺序管理更加直观清晰；移除冗余的 Claude Code ENV 区域
- **MCP / Skills / 用量分析打磨**:
  - MCP 列表高亮命令/URL 输入并内联显示来源标签；Skills 来源标签移至标题行内联展示
  - 优化用量分析柱状图悬停高亮与 Tooltip；全应用显示路径时自动缩写用户主目录（`~`）
- **文档更新**:
  - 更新 `README.md`（中英文），补齐 14 款 Agent、多语言、卡片式云端同步、网关安全与最新项目结构

## [v0.6.0] - 2026-12-20

### 新增功能
- **思考档位映射与协议亲和**:
  - 新增可配置的思考档位映射（含桑基图编辑器、持久化与云同步），支持透传与跨协议路径下按映射改写思考档位，并简化回退逻辑与修复方言格式
  - 为 OpenAI 兼容上游自动派生 `prompt_cache_key` 缓存亲和键，提升多轮会话缓存命中率
  - 为 Command Code 上游发送 `CommandCode-Session-Id` 请求头
- **更新检测重构**:
  - 后端改用 GitHub Releases Atom 源替代 REST API 检测新版本，避免速率限制，支持每小时后台轮询与按版本去重通知
  - 标题栏新增“有新版本”提示徽标，设置页支持弹窗引导下载及浏览器打开失败时复制地址回退
- **用量分析与日志增强**:
  - 网关入口按优先级提取请求 `session_id` 并入库，用量页请求日志新增可点击复制的「会话」列
  - 用量日志展示思考档位转换，精简表格与指标顺序，点击错误标签可查看原始请求/响应（按需加载）
  - 今日按小时费用柱状图固定渲染 00:00–23:00 共 24 个桶
- **界面与图标改进**:
  - 全页面滚动条改为固定 6px 宽度，按元素自动显隐并在空闲 800ms 后淡出
  - Agent 模型显示名称括号内补充供应商名称
  - 将 CodeBuddy、Qwen 与 ZCode 的占位图标替换为官方品牌标志，并优化暗色模式下 ZCode 对比度

### 安全加固
- **网关与协议安全**:
  - 拆分请求头与请求体读取，在缓冲请求体前完成鉴权与 Host/Origin 校验；修复鉴权绕过、UTF-8 panic 与 SSRF 风险
  - 统一共享 URL 安全策略：公开端点强制 HTTPS，允许本地与局域网 HTTP 端点，拒绝内嵌凭据；网关图片抓取保留完整 SSRF 与重定向解析锁定防护
  - 收紧 SSE 解析器边界、修复流式错误与工具块处理、跨协议错误重编码及流式用量累计
- **加密、云同步与凭据保护**:
  - 升级密钥加密至 `enc:v2`（兼容迁移 `enc:v1`），保留不可解密密文并拒绝未知方案与导出不可用密钥
  - 强化端到端加密校验、回滚安全与备份完整性（限制 PBKDF2 盐值与信封大小、拒绝缺失 `meta.json` 的备份、失败时回滚 meta 上传）
  - 拦截云同步负载中 ENV/MCP 对受管端点与密钥的覆盖，统一 Claude Code 与 Qwen 渲染器环境变量黑名单
  - API 响应中对 MCP Headers/Env 与 Agent ENV 脱敏，日志中自动脱敏密钥
- **存储、配置与原子写入**:
  - 引入 `edit_and_save_plan` 原子变更入口，避免并发 UI 命令与云同步相互覆盖
  - `write_atomic` 保留已有文件权限（新文件默认 `0600`），写入失败时回滚内存状态并向上传播错误
  - Skills 仓库遍历限制 32 层深度防止栈溢出，强化归档路径/ID 校验与 git 子进程安全参数
  - 内置配额接口限制为官方主机（除非显式配置 `quota_endpoint`），切换供应商时清理过期状态

### 问题修复
- **Agent 与 MCP**:
  - 清理 Agent 配置中的过期受管供应商，修复 TOML MCP 指纹、内联表与原子写入符号链接处理
  - 修复 `omp` 空 mapping 的 `providers` 重建问题，并停止修改 `config.yml`
  - Agent 页面 ENV 自动保存改为跳过无效行并给出带行号的提示
  - 强化 MCP 桥接的 JSON-RPC ID 校验、响应认领与远程模型拉取错误处理
- **macOS 与 UI**:
  - 修复观察者 UAF、开机自启、背景层遍历、几何边界保护及 Widget 构建与存储问题
  - 修复 SkillsPage 崩溃、CloudSync 脏状态、事件监听泄漏、竞态条件及表单校验问题

### 重构与工程化
- **模块解耦**:
  - 解除后端模块循环依赖：提取 `gateway_auth`、`ops::mcp_transport`、底层配置/日志工具与 `GatewayHost` 钩子，解耦 `cloud_sync::apply` 与 `ops`
  - 拆分 `agents/{detect,thinking}`、`agents/pi`、`ops/mcp_bridge`、`components/agents/*` 与 `components/pool/*` 等大型模块
- **开源许可与社区文件**:
  - 正式切换开源许可证为 GPL-3.0，补充作者信息、`CONTRIBUTING.md`、`SECURITY.md`、GitHub Issue/PR 模板与 README 文档，统一使用 `bun.lock`
  - 精简 macOS Widget 构建输出并调整签名与调试信息配置

## [v0.5.0] - 2026-12-16

### 新增功能
- **新增多款 Agent 适配器**:
  - 新增 Pi Coding Agent 接入与本地用量导入
  - 新增 `dsh` 适配器，支持凭据、Profile、模型与 MCP 管理，并改用 CST 保留格式编辑配置
  - 新增国内 Harness 接入：Qwen、CodeBuddy、Kimi、MiMo Code 与 ZCode
- **MCP 桥接与连通性探测**:
  - 新增本地 stdio-to-HTTP MCP 桥接及多 Agent 托管同步（含 Antigravity 与 Claude Desktop 桥接命令配置）
  - 新增 MCP 服务器连通性与工具列表探测功能
- **Agent 与界面交互增强**:
  - 新增辅助模型锁定开关并纳入配置保存与云同步
  - Agent 已启用模型列表新增折叠开关与搜索高亮
  - 新增界面动效开关，并刷新各页面与悬浮窗样式
  - 完善各 Agent 配置生成与含 MCP 预览体验
  - 设置页支持连续点击版本号显示编译时间（10 秒后自动恢复版本号）

### 问题修复
- **网关与协议兼容**:
  - 本地直接响应 Claude Desktop 的 `/api/hello` 探针请求
  - 完善 OpenAI Responses 请求转换并补充协议测试
  - 修正流式生成速度估算，避免隐藏推理与缓冲突发导致偏快
  - 区分同名模型 ID 在不同订阅池之间的路由，并保持 `dsh` 补丁 YAML 合法
- **Agent、MCP 与云同步**:
  - 解耦 MCP 同步与 Agent 启用开关，修复已移除 MCP 服务器复活问题并跳过未安装 Agent
  - 修复 `omp` 模型与配置 YAML 写入（改用 YAML 库序列化）及输入模态过滤
  - 修复 Claude Code `modelPicker` 配置生成、Claude Desktop 模型别名兼容性及配置中的模型显示名称同步
  - 云端同步不再同步各 Agent 的本地启用开关状态，并精简 Endpoint 接入点说明
  - 强化 MCP SSE 探测缓冲上限与多行/BOM 解析
- **Windows 与桌面托盘**:
  - 修复 Windows 托盘左键打开主窗口、右键弹出菜单交互及 `cfg` 条件编译门控
  - 使用全出血应用图标作为 Windows 托盘图标
- **模型与用量**:
  - 规范化输入模态与推理等级，增强远端模型定价解析
  - 用量分析仅统计经由网关产生的有效用量，清理 macOS Widget 中未使用的变量

### 重构与优化
- **模块化架构重构**:
  - 将 `lib.rs`、`store.tsx`、`gateway`、`cloud_sync`、`skills`、`storage`、`usage_import`、`mcp_probe`、`config_io`、`protocol` 与 `window` 拆分为职责清晰的子模块，解除模型与配额循环依赖
  - 移除 Agent 页 MCP 管理入口，移除旧版 `ai-sub-switch` 兼容逻辑与 MCP 标记
  - 提取 Agent 探针模块，移除网关会话锁定并优化后台健康探测与路由回退
- **构建优化**:
  - Release 构建启用 Thin LTO 与 `rust-lld` 加速编译

## [v0.4.0] - 2026-12-13

### 新增功能
- **Windows 托盘双击**:
  - 双击系统托盘图标可打开主窗口（Windows 专属）
- **本地用量读取与融合分析**:
  - 新增本地用量导入框架、增量同步游标、JSONL 解析与计费规则支撑，可将非路由本地会话记录写入统一用量日志
  - 新增 OpenCode、Claude Code、Claude Desktop、Codex、omp、Antigravity、Grok Build 的本地用量读取入口，并在用量分析页支持按来源筛选、手动同步与重新扫描
  - Claude Desktop 本地读取仅覆盖 Cowork / Local Agent 会话；普通 Chat 对话仍需通过本地路由模式采集
- **Agent 预配置与状态展示**:
  - 支持在 Agent 未启用时预先配置 Agent 相关设置，并补齐对应操作入口与测试覆盖
  - 增强已安装 Agent 状态展示与配置识别，改善 Agent 页面的状态反馈
- **更新检查**:
  - 启动后自动检查 GitHub 新 Release
  - 更新信息字段序列化为 camelCase，保持前后端字段一致

### 问题修复
- **Windows 与路径检测**:
  - 修复 Windows 下 Agent 安装目录、Claude Desktop 3p 配置目录与 Claude-3p 路径识别
  - 优先使用 `USERPROFILE` 展开 Windows home 路径，并处理 Windows 配置路径中的反斜杠转义
- **本地用量统计**:
  - 本地来源记录在 HTTP 状态为 0 时不再被误算为错误请求
  - 完善本地用量导入、定价、游标同步、去重融合分析以及相关测试
- **网关与分析**:
  - 增强网关管线与后台探针处理，避免干扰真实会话统计
  - 统一用量分析中的来源字段与错误状态判断

### 文档与维护
- 更新 README 中 ProviderDock 数据目录、MCP 配置能力、用量分析来源说明与下载平台说明
- 同步 Cargo.lock 版本号至 0.4.0
- 清理 clippy、TypeScript 与构建警告，保持发布前无警告状态

## [v0.3.0] - 2026-12-11

### 新增功能 (Features)
- **Agent 与 MCP 扩展**:
  - 新增 `grok_build` Agent 适配器及相关测试
  - 远程 MCP 服务支持自定义请求头
  - Antigravity CLI 与桌面版统一共用 `~/.gemini` 配置
- **桌面伴侣（悬浮窗 & macOS 小组件）**:
  - 悬浮窗体验完善：支持透明毛玻璃（原生 `NSVisualEffectView`）、位置记忆、主题切换、托盘控制与显示开关
  - 悬浮窗与桌面小组件支持订阅勾选过滤、模型显示名称与可见性双向同步
- **界面与交互**:
  - Agent 与订阅池侧栏改为抽屉样式，统一选中项高亮，去掉分组卡片并改用带文字分割线
  - 订阅池左侧列表支持拖拽排序
  - 顶部栏网关指示器改为明确的状态胶囊，标题栏路由/悬浮窗按钮改为彩色图标与 tooltip
  - 设置页布局自适应窗口宽度，新增静默启动选项

### 问题修复 (Fixes)
- **桌面伴侣与设置**:
  - 修复桌面小组件跟随悬浮窗开关隐藏数据的问题
  - 修复悬浮窗透明度映射，优化透明度滑块反馈与提示文案
  - 设置保存后显示成功 toast，小组件进度条宽度切换提供明确反馈
  - 修复模型显示名称重启丢失问题，harness 配置展示统一使用显示名称
  - 改进 macOS WidgetKit 同步与配额客户端处理
- **Agent 与网关**:
  - 保留第三方 MCP 配置条目并支持写入 OpenCode V2 配置
  - 修复 Antigravity MCP 配置写入路径，使运行时正确读取
  - 加固配置 IO、Agent 同步、Skill 安装、状态/加密/操作核心逻辑与配额拉取
  - 处理网关流式断连并稳定 token 速率计算
  - 改进表单校验、错误反馈与状态处理

### 重构与优化 (Refactoring)
- **核心与网关**:
  - 拆分 `ops` 模块、提取窗口层并修复启动崩溃（`refactor(core)!`）
  - 移除 Gemini wire 协议并支持远程图片水合（`refactor(gateway)!`）
  - 本地路由网关默认关闭，简化网关页文案与状态展示
- **macOS 与配置**:
  - macOS 开机自启迁移至 `SMAppService` API
  - 悬浮窗透明度设置统一保留在桌面伴侣页，移除常规页重复项
  - 移除 `AGENTS.md` 中的编译安装与 WidgetKit 扩展构建限制
