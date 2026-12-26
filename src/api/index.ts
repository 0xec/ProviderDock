import { invoke } from "@tauri-apps/api/core";

export type QuotaMetric = {
  label: string;
  value: string;
  kind: "text" | "percent" | string;
  remainingPercent: number;
};

export type QuotaWindow = {
  label: string;
  remainingPercent: number;
  resetText: string;
  period?: string;
  resetAtMs?: number;
};

export type ModelSpec = {
  id: string;
  /** 面向用户的显示名称，缺省时回退为模型 ID；仅用于展示。 */
  displayName: string;
  contextLimitK: number;
  maxOutputTokensK: number;
  inputModalities: string[];
  reasoningLevels: string[];
};

export type Subscription = {
  id: string;
  providerId: string;
  name: string;
  glyph: string;
  protocol: string;
  endpoint: string;
  quotaEndpoint: string;
  apiKey: string;
  hasApiKey?: boolean;
  apiKeyMask?: string;
  teamId: string;
  projectId: string;
  isWindowMode: boolean;
  isNoQuota: boolean;
  quotaMode: string;
  windows: QuotaWindow[];
  balanceText: string;
  statusMetrics: QuotaMetric[];
  cardMetrics: QuotaMetric[];
  lastQuotaRefreshText: string;
  refreshIntervalMinutes: number;
  refreshMinutes: number;
  refreshText: string;
  showInFloating: boolean;
  models: ModelSpec[];
  usedByAgents: { agentName: string; models: string }[];
};

export type Binding = {
  subId: string;
  subName: string;
  modelId: string;
  modelDisplayName: string;
  isDefault: boolean;
};

/** 模型原生思考档位的规范标识。 */
export type CanonicalReasoningLevel =
  | "none"
  | "minimal"
  | "low"
  | "medium"
  | "high"
  | "xhigh"
  | "max";

/** 思考强度的视觉语义色键。 */
export type SemanticTone = "off" | "low" | "medium" | "high" | "max";

/** 同一 Agent 下唯一确定一条绑定的复合键：订阅 ID + 模型 ID。 */
export type BindingKey = `${string}::${string}`;

export interface HarnessThinkingTier {
  id: string;
  label: string;
  desc: string;
  targetWeight: number;
  tone: SemanticTone;
}

export type ThinkingForwardMode =
  | "canonicalPassthrough"
  | "privateSchema"
  | "aliasInherited"
  | "passthroughIdentity";

/** 思考档位缺失时的自动映射方向：向高一档或向低一档。 */
export type ThinkingFallbackDirection = "up" | "down";

export type AgentInfo = {
  id: string;
  name: string;
  glyph: string;
  configPath: string;
  supportsMultiProvider: boolean;
  installed: boolean;
  enabled: boolean;
  routeMode: string;
  supportsAuxiliaryModelLock: boolean;
  lockAuxiliaryModel: boolean;
  thinkingTiers?: HarnessThinkingTier[];
  thinkingForwardMode?: ThinkingForwardMode;
  thinkingFallbackDirection?: ThinkingFallbackDirection;
  env: Record<string, string>;
  bindings: Binding[];
  bindingCount: number;
};

export type CurrentConfigView = {
  path: string;
  exists: boolean;
  content: string;
};

export type ProviderInfo = {
  id: string;
  name: string;
  endpoint: string;
  endpointsByMode?: {
    window: string;
    balance: string;
    none: string;
  };
  protocols: string;
  isWindowMode: boolean;
  defaultQuotaMode: string;
};

export type McpServer = {
  id: string;
  name: string;
  transport: string;
  desc: string;
  targets: Record<string, boolean>;
  /** 远程服务请求头（key → value），仅远程类型有效，调用远程 MCP 时附带 */
  headers?: Record<string, string>;
  /** 本地命令环境变量（key → value），仅本地类型有效 */
  env?: Record<string, string>;
};

export type Skill = {
  id: string;
  name: string;
  version?: string;
  source: string;
  desc: string;
  targets: Record<string, boolean>;
  hasGit?: boolean;
  updateAvailable?: boolean;
};

export type SkillAgent = { id: string; name: string; skillsDir: string };

export type UsageLog = {
  id: number;
  time: string;
  agent: string;
  sub: string;
  model: string;
  cost: string;
  input: string;
  output: string;
  cache: string;
  cachePct: string;
  speed: string;
  ttft: string;
  date: string;
  status: number;
  errorBody: string;
  requestBody?: string;
  source?: "gateway" | "local" | string;
  tsMs?: number;
  /** 会话 ID：客户端显式提供或网关按请求体派生（`ses_` 前缀）。 */
  sessionId?: string;
  /** 实际发往上游的思考档位（如 `high`、`medium`、`high(16384tok)` 等）。 */
  effort?: string;
};

export const FLOAT_EFFECTS = {
  ACRYLIC: "acrylic",
  MICA: "mica",
  MICA_ALT: "micaAlt",
  NONE: "none"
} as const;

export type FloatEffect = (typeof FLOAT_EFFECTS)[keyof typeof FLOAT_EFFECTS];

export type Settings = {
  quotaDisplayMode: "used" | "remaining";
  trayShowTokenSpeed: boolean;
  widgetBarWidthStyle: "fullWidth" | "halfWidth";
  widgetSubOrder: string[];
  widgetSubSelected: string[];
  launchAtLogin: boolean;
  silentStart: boolean;
  gatewayAutoStart: boolean;
  gatewayAllowLan: boolean;
  gatewayPort: number;
  gatewayApiKey: string;
  settingsCategory: number;
  winWidgetMode: number;
  floatAlwaysOnTop?: string;
  floatOpacity: number;
  floatVisible: boolean;
  floatEffect: FloatEffect;
  taskbarSpeedVisible: boolean;
  themeMode: "system" | "light" | "dark";
  lightPreset: string;
  darkPreset: string;
  highContrast: boolean;
  uiAnimations: boolean;
  customAccent: string;
  language: string;
  logDir: string;
  logFile: string;
  backupDir: string;
  centralSkillsDir: string;
  gatewayRunning: boolean;
  gatewayActivePort: number;
};

export type Snapshot = {
  agents: AgentInfo[];
  subscriptions: Subscription[];
  providers: ProviderInfo[];
  mcpServers: McpServer[];
  skills: Skill[];
  skillAgents: SkillAgent[];
  usageLogs: UsageLog[];
  settings: Settings;
  centralSkillsDir: string;
};

export type SkillSearchResult = {
  id: string;
  source: string;
  skillId: string;
  name: string;
  installs: number;
  installed?: boolean;
};

export type UpdateInfo = {
  currentVersion: string;
  latestVersion: string;
  downloadUrl: string;
  hasUpdate: boolean;
};

export type McpTestResult = {
  ok: boolean;
  message: string;
  serverName?: string | null;
  serverVersion?: string | null;
  latencyMs: number;
};

export type ConnectionTestResult = {
  ok: boolean;
  message: string;
  latencyMs: number;
  httpStatus?: number | null;
};

export type SubscriptionSignal = {
  subId: string;
  ok: boolean;
  message: string;
  latencyMs: number;
  httpStatus?: number | null;
};

export type ModelsDevCandidate = {
  provider: string;
  modelId: string;
  contextLimitK: number;
  maxOutputTokensK: number;
  inputModalities: string[];
  reasoningLevels: string[];
};

export type CloudSyncProvider = "s3" | "icloud";

export type CloudSyncS3Input = {
  region: string;
  bucket: string;
  accessKeyId: string;
  secretAccessKey: string;
  endpoint: string;
  rootDir: string;
};

export type CloudSyncConfigInput = {
  provider: CloudSyncProvider;
  enabled: boolean;
  autoSync: boolean;
  syncIntervalSeconds: number;
  profile: string;
  encryptionKey: string;
  clearEncryptionKey: boolean;
  s3: CloudSyncS3Input;
};

export type CloudSyncProviderStatus = {
  lastSyncAt: string;
  lastCheckAt: string;
  lastDirection: string;
  lastError: string;
};

export type CloudSyncIcloudProviderState = {
  enabled: boolean;
  autoSync: boolean;
  syncIntervalSeconds: number;
  profile: string;
  hasEncryptionKey: boolean;
  configured: boolean;
  status: CloudSyncProviderStatus;
};

export type CloudSyncS3ProviderState = {
  enabled: boolean;
  autoSync: boolean;
  syncIntervalSeconds: number;
  profile: string;
  hasEncryptionKey: boolean;
  configured: boolean;
  s3: {
    region: string;
    bucket: string;
    accessKeyId: string;
    hasSecretAccessKey: boolean;
    endpoint: string;
    rootDir: string;
  };
  status: CloudSyncProviderStatus;
};

export type CloudSyncState = {
  activeProvider: CloudSyncProvider;
  enabled: boolean;
  config: {
    provider: CloudSyncProvider;
    enabled: boolean;
    autoSync: boolean;
    syncIntervalSeconds: number;
    profile: string;
    hasEncryptionKey: boolean;
    s3: {
      region: string;
      bucket: string;
      accessKeyId: string;
      hasSecretAccessKey: boolean;
      endpoint: string;
      rootDir: string;
    };
  };
  providers: {
    icloud: CloudSyncIcloudProviderState;
    s3: CloudSyncS3ProviderState;
  };
  status: CloudSyncProviderStatus;
  syncing: boolean;
  icloudAvailable: boolean;
  icloudServiceDir: string;
  icloudProfileDir: string;
  rollbackPath: string;
};

export type AnalyticsEntry = {
  name: string;
  requests: number;
  tokens: string;
  cachePct: string;
  cost: string;
};

export type Analytics = {
  totalCost: string;
  totalRequests: string;
  totalTokens: string;
  avgCachePct: string;
  bySub: AnalyticsEntry[];
  byModel: AnalyticsEntry[];
  bars: { label: string; ratio: number; value: string; hasData: boolean }[];
};

export const api = {
  snapshot: () => invoke<Snapshot>("get_snapshot"),
  floatingWidgetSnapshot: () =>
    invoke<{ subscriptions: Subscription[]; settings: Settings }>(
      "get_floating_widget_snapshot"
    ),
  settings: () => invoke<Settings>("get_settings"),
  checkForUpdates: () => invoke<UpdateInfo>("check_for_updates"),
  getAvailableUpdate: () => invoke<UpdateInfo | null>("get_available_update"),

  toggleAgentEnabled: (agentId: string) =>
    invoke<string>("toggle_agent_enabled", { agentId }),
  setAgentRouteMode: (agentId: string, mode: string) =>
    invoke<string>("set_agent_route_mode", { agentId, mode }),
  setLockAuxiliaryModel: (agentId: string, enabled: boolean) =>
    invoke<string>("set_lock_auxiliary_model", { agentId, enabled }),
  setThinkingFallbackDirection: (agentId: string, direction: ThinkingFallbackDirection) =>
    invoke<string>("set_thinking_fallback_direction", { agentId, direction }),
  toggleModelBinding: (agentId: string, subId: string, modelId: string) =>
    invoke<string>("toggle_model_binding", { agentId, subId, modelId }),
  toggleAllModelsForSub: (agentId: string, subId: string) =>
    invoke<string>("toggle_all_models_for_sub", { agentId, subId }),
  moveModelBinding: (agentId: string, fromIndex: number, toIndex: number) =>
    invoke<string>("move_model_binding", { agentId, fromIndex, toIndex }),
  setDefaultModel: (agentId: string, subId: string, modelId: string) =>
    invoke<string>("set_default_model", { agentId, subId, modelId }),
  previewAgentConfig: (agentId: string) =>
    invoke<string>("preview_agent_config", { agentId }),
  syncAgentConfig: (agentId: string) =>
    invoke<string>("sync_agent_config", { agentId }),
  readAgentConfigFile: (agentId: string) =>
    invoke<CurrentConfigView>("read_agent_config_file", { agentId }),
  resetAgentToDefault: (agentId: string) =>
    invoke<string>("reset_agent_to_default", { agentId }),
  saveAgentEnv: (agentId: string, env: Record<string, string>) =>
    invoke<string>("save_agent_env", { agentId, env }),

  saveSubscription: (p: {
    subId: string;
    providerId: string;
    name: string;
    endpoint: string;
    quotaEndpoint: string;
    apiKey: string;
    teamId: string;
    projectId: string;
    refreshMinutes: number;
    quotaMode: string;
    protocol: string;
    showInFloating?: boolean;
  }) =>
    invoke<{ id: string | null; toast: string }>("save_subscription_account", {
      subId: p.subId,
      providerId: p.providerId,
      name: p.name,
      endpoint: p.endpoint,
      quotaEndpoint: p.quotaEndpoint,
      apiKey: p.apiKey,
      teamId: p.teamId,
      projectId: p.projectId,
      refreshMinutes: p.refreshMinutes,
      quotaMode: p.quotaMode,
      protocol: p.protocol,
      showInFloating: p.showInFloating,
    }),
  deleteSubscription: (subId: string) =>
    invoke<string>("delete_subscription_account", { subId }),
  moveSubscription: (fromIndex: number, toIndex: number) =>
    invoke<string>("move_subscription", { fromIndex, toIndex }),
  toggleSubscriptionFloating: (subId: string) =>
    invoke<string>("toggle_subscription_floating", { subId }),

  updateModelLimits: (subId: string, modelId: string, ctxK: number, outK: number) =>
    invoke<string>("update_model_limits", { subId, modelId, ctxK, outK }),
  updateModelDisplayName: (subId: string, modelId: string, displayName: string) =>
    invoke<string>("update_model_display_name", { subId, modelId, displayName }),
  toggleModelModality: (subId: string, modelId: string, modality: string) =>
    invoke<string>("toggle_model_modality", { subId, modelId, modality }),
  toggleModelReasoning: (subId: string, modelId: string, level: string) =>
    invoke<string>("toggle_model_reasoning", { subId, modelId, level }),
  remoteCatalog: (subId: string) =>
    invoke<string[]>("remote_catalog_for_sub", { subId }),
  addModels: (subId: string, modelIds: string[]) =>
    invoke<string>("add_models_to_sub", { subId, modelIds }),
  removeModels: (subId: string, modelIds: string[]) =>
    invoke<string>("remove_models_from_sub", { subId, modelIds }),
  fetchRemoteModels: (subId: string) =>
    invoke<{ ok: boolean; toast: string; error?: string }>(
      "fetch_remote_models_for_sub",
      { subId }
    ),
  testSubscriptionConnection: (p: {
    subId: string;
    providerId: string;
    endpoint: string;
    apiKey: string;
    quotaMode: string;
    protocol: string;
  }) =>
    invoke<ConnectionTestResult>("test_subscription_connection", {
      subId: p.subId,
      providerId: p.providerId,
      endpoint: p.endpoint,
      apiKey: p.apiKey,
      quotaMode: p.quotaMode,
      protocol: p.protocol,
    }),
  getSubscriptionApiKey: (subId: string) =>
    invoke<string>("get_subscription_api_key", { subId }),
  probeSubscriptionSignals: () =>
    invoke<SubscriptionSignal[]>("probe_subscription_signals"),
  searchModelsDevCandidates: (subId: string, modelId: string) =>
    invoke<ModelsDevCandidate[]>("search_models_dev_candidates", { subId, modelId }),
  applyModelsDevCandidate: (
    subId: string,
    modelId: string,
    matchedProvider: string,
    matchedModelId: string,
  ) =>
    invoke<string>("apply_models_dev_candidate", {
      subId,
      modelId,
      matchedProvider,
      matchedModelId,
    }),
  enrichModel: (subId: string, modelId: string) =>
    invoke<string>("enrich_model_from_models_dev", { subId, modelId }),
  refreshModelsDev: () => invoke<string>("refresh_models_dev_catalog"),

  saveMcp: (
    mcpId: string,
    name: string,
    transport: string,
    desc: string,
    headers?: Record<string, string>,
    env?: Record<string, string>,
  ) =>
    invoke<string>("save_mcp_server", { mcpId, name, transport, desc, headers, env }),
  deleteMcp: (mcpId: string) => invoke<string>("delete_mcp_server", { mcpId }),
  toggleMcpTarget: (mcpId: string, agentId: string) =>
    invoke<string>("toggle_mcp_target", { mcpId, agentId }),
  scanMcp: () => invoke<string>("scan_agent_mcp_servers"),
  syncAllMcp: () => invoke<string>("sync_all_mcp_servers"),
  testMcp: (mcpId: string) => invoke<McpTestResult>("test_mcp_server", { mcpId }),

  scanSkills: () => invoke<string>("scan_agent_skills"),
  toggleSkillTarget: (skillId: string, agentId: string) =>
    invoke<string>("toggle_skill_target", { skillId, agentId }),
  deleteSkill: (skillId: string) => invoke<string>("delete_skill", { skillId }),
  searchSkills: (query: string) =>
    invoke<{ ok: boolean; results: SkillSearchResult[]; error?: string }>(
      "search_skills_sh",
      { query }
    ),
  installSkills: (items: SkillSearchResult[]) =>
    invoke<string>("install_skills_from_sh", { items }),
  checkSkillUpdates: () => invoke<string>("check_skill_updates"),
  updateSkill: (skillId: string) => invoke<string>("update_skill", { skillId }),
  updateAllSkills: () => invoke<string>("update_all_skills"),

  analytics: (agentFilter: string, metricIdx: number, range = "30") =>
    invoke<Analytics>("compute_analytics", { agentFilter, metricIdx, range }),
  logsPage: (agentFilter: string, range: string, page: number, pageSize = 20) =>
    invoke<{ items: UsageLog[]; total: number }>("get_usage_logs_page", {
      agentFilter,
      range,
      page,
      pageSize,
    }),
  usageLogDetail: (id: number) =>
    invoke<{ requestBody: string; errorBody: string }>("get_usage_log_detail", { id }),
  clearLogs: () => invoke<string>("clear_usage_logs"),
  refreshAllQuotas: () => invoke<string>("refresh_all_quotas"),
  refreshQuota: (subId: string) =>
    invoke<{ ok: boolean; toast: string }>("refresh_quota_for_sub", { subId }),

  iconDataUri: (name: string, colorHex: string) =>
    invoke<string>("icon_data_uri", { name, colorHex }),
  setSetting: (key: string, value: string) =>
    invoke<string>("set_setting", { key, value }),
  setRuntimeLocale: (locale: string) =>
    invoke<void>("set_runtime_locale", { locale }),
  setGatewayPort: (port: number) =>
    invoke<string>("set_gateway_port", { port }),
  setGatewayApiKey: (apiKey: string) =>
    invoke<string>("set_gateway_api_key", { apiKey }),
  gatewayToggle: () => invoke<string>("gateway_toggle"),
  gatewayStart: () => invoke<string>("gateway_start"),
  gatewayStop: () => invoke<string>("gateway_stop"),
  gatewayRunning: () => invoke<boolean>("gateway_running"),
  toggleFloatingWidget: () => invoke<boolean>("toggle_floating_widget"),
  setFloatingAlwaysOnTop: (alwaysOnTop: boolean) =>
    invoke<boolean>("set_floating_always_on_top", { alwaysOnTop }),
  openLogDir: () => invoke<string>("open_log_directory"),
  setFloatingOpacity: (opacity: number) =>
    invoke<number>("set_floating_opacity", { opacity }),
  openBackupDir: () => invoke<string>("open_backup_directory"),
  openSkillsDir: () => invoke<string>("open_skills_directory"),

  getCloudSyncState: () => invoke<CloudSyncState>("get_cloud_sync_state"),
  saveCloudSyncConfig: (input: CloudSyncConfigInput) =>
    invoke<string>("save_cloud_sync_config", { input }),
  clearCloudSyncConfig: (provider?: CloudSyncProvider) =>
    invoke<string>("clear_cloud_sync_config", { provider: provider ?? null }),
  toggleCloudSyncProvider: (provider: CloudSyncProvider, enabled: boolean) =>
    invoke<string>("toggle_cloud_sync_provider", { provider, enabled }),
  testCloudSyncConnection: (input: CloudSyncConfigInput) =>
    invoke<string>("test_cloud_sync_connection", { input }),
  uploadCloudSync: () => invoke<string>("upload_cloud_sync"),
  downloadCloudSync: () => invoke<string>("download_cloud_sync"),
  openIcloudSyncDir: () => invoke<string>("open_icloud_sync_dir"),
};
