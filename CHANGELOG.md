# Changelog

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
