// 前后端共享类型契约 —— 与 Rust 侧 serde 输出（snake_case）一一对应。
// 架构方钉死，前端/后端代理均不得修改字段名；如需扩展需双方同步。

/** 单个时间窗口（7 天 / 5 小时）用量，百分比为"剩余"语义 */
export interface QuotaDetail {
  /** Normalized ratio, no absolute counts from the provider. */
  ratio_only?: boolean;
  conflicting?: boolean;
  used: number;
  limit: number;
  remaining: number;
  /** RFC3339，如 2026-07-27T04:56:27.987852Z；可能缺失 */
  reset_time?: string;
  /** 剩余百分比 0-100 */
  percent_remaining: number;
}

export interface TotalQuotaInfo {
  limit: number;
  remaining: number;
  percent_remaining: number;
}

export interface BoosterInfo {
  enabled: boolean;
  balance_yuan: number;
  monthly_charge_limit_enabled: boolean;
  monthly_charge_limit_yuan?: number;
  monthly_used_yuan?: number;
  topup_limit_yuan?: number;
}

export interface KimiQuota {
  business?: boolean;
  weekly?: QuotaDetail;
  five_hour?: QuotaDetail;
  total?: TotalQuotaInfo;
  /** LEVEL_FREE / LEVEL_BASIC / LEVEL_INTERMEDIATE / LEVEL_ADVANCED；
   *  2026-09 起 usages 接口不再下发，Kimi 账号由网页端 GetSubscription 补 */
  membership_level?: string;
  booster?: BoosterInfo;
}

/** 提供商：Kimi（用量监控）/ DeepSeek（开放平台余额）/ GLM Coding Plan（套餐额度） */
export type AccountProvider = "kimi" | "deepseek" | "glm";

/** 健康页里的提供商：比 AccountProvider 多一个 unknown——设置文件里未识别的值
 *  （额度照 Kimi 接口请求、不发网页端请求，与既有行为一致） */
export type HealthProvider = AccountProvider | "unknown";

/** 单个账号（settings.json 的 accounts 数组元素；凭证本体不落盘在这里） */
export interface Account {
  /** 稳定标识（uuid），keyring 槽位 / 文件名 / 命令参数都按它索引 */
  id: string;
  /** 展示名（面板页头、通知文案），默认「账号 N」 */
  name: string;
  /** 登录方式："api_key" / "oauth"；缺省表示未显式选择（优先 api_key，其次 oauth） */
  login_method?: LoginMethod | null;
  /** 提供商；旧版设置文件无此字段，后端按 "kimi" 读回 */
  provider: AccountProvider;
  /** GLM 团队套餐开关（仅 provider="glm" 有意义）：开时额度查询走 ?type=2 + 组织/项目头 */
  glm_team?: boolean;
  /** GLM 团队组织 ID（bigmodel-organization 头）；开关开时必填 */
  glm_org?: string | null;
  /** GLM 团队项目 ID（bigmodel-project 头）；开关开时必填 */
  glm_project?: string | null;
}

/** DeepSeek 余额（GET /user/balance；金额单位元） */
export interface DeepSeekBalance {
  /** 账户是否可用（false 面板显示不可用横幅并计为低额） */
  is_available: boolean;
  availability_reported?: boolean;
  /** 币种（如 "CNY" / "USD"） */
  currency: string;
  /** 总余额（元） */
  total_balance: number;
  total_balance_reported?: boolean;
  /** 其中赠金余额（元） */
  granted_balance: number;
  /** 其中充值余额（元） */
  topped_up_balance: number;
}

/** 单个账号的面板快照（PanelState.accounts 的元素） */
export interface AccountPanel {
  glm_window_trust?: [fiveHour: boolean, weekly: boolean];
  estimates?: QuotaEstimate[];
  recovered_at?: number;
  monthly_sampled_at?: number;
  monthly_live?: boolean;
  monthly_from_quota?: boolean;
  monthly_conflict?: boolean;
  /** 账号元数据（id / name / login_method） */
  account: Account;
  /** 该账号是否已配置任一凭证（API Key 或 OAuth） */
  credential: boolean;
  /** 最近一次成功的配额（可能来自缓存；断网时依然展示） */
  quota: KimiQuota | null;
  /** 上次成功刷新时间（epoch 秒） */
  fetched_at: number | null;
  /** 最近一次错误信息（与缓存并存，用于非阻断横幅） */
  error: string | null;
  /** 任一窗口剩余低于阈值（默认 20%），UI 标红；刷新失败的账号恒为 false */
  low_warning: boolean;
  /** 月度总量（已配置网页凭证且有数据时展示；可能为 null） */
  monthly?: MonthlyInfo | null;
  /** 月度数据获取失败原因（如网页登录态过期）；成功为 null */
  monthly_error?: string | null;
  /** DeepSeek 余额（仅 provider=deepseek 的账号有值；Kimi 账号为 null） */
  deepseek_balance?: DeepSeekBalance | null;
}

/** 面板状态：get_panel_state / refresh_now 的返回，quota-updated 事件的 payload */
export interface PanelState {
  /** Process-local publication order. Event and command return share a stamp. */
  revision?: number;
  /** Last settled refresh or account change. Presentation-only updates reuse it. */
  usage_revision?: number;
  /** First cache read reserved a reply before the initial poll started. */
  startup_pending?: boolean;
  /** 是否正在后台刷新（整轮全部账号，单航班） */
  loading: boolean;
  /** 各账号快照（顺序 = 账号列表顺序 = 面板页顺序） */
  accounts: AccountPanel[];
}

// ============ 第 5 步：设置与凭证契约 ============

/** 登录方式：A=手动 API Key，B=OAuth 设备码授权 */
export type LoginMethod = "api_key" | "oauth";

/** get_settings 的返回值（与 Rust AppSettings 一致）。
 *  注意：账号列表与登录方式不在此（属 Account / 账号命令管理） */
export interface AppSettings {
  quota_assistant?: QuotaPreferences;
  /** 自动刷新间隔（分钟，最小 1，默认 5） */
  refresh_interval_min: number;
  /** 刷新模式：true=自适应（近 10 分钟有消耗按 1 分钟轮询，静默按固定间隔），默认 true */
  adaptive_refresh: boolean;
  /** 低额度告警开关（默认 true） */
  low_warn_enabled: boolean;
  /** 告警阈值百分比（默认 20） */
  warn_threshold_pct: number;
  /** DeepSeek 低余额告警线（人民币元，默认 5） */
  deepseek_warn_threshold: number;
  /** 开机自启（默认 false，保存时同步注册表） */
  autostart: boolean;
  /** 极简模式（默认 false）：开后面板只显示 7 天 / 5 小时额度条，窗口压矮 */
  minimal_mode: boolean;
  /** 全局热键（如 "Ctrl+Shift+K"），null/空串 = 禁用；保存时后端重新注册 */
  hotkey?: string | null;
  /** 界面语言："system"（跟随系统）/ "zh" / "en"，默认 system */
  language?: string | null;
  /** 主题模式："system" / "dark" / "light"，默认 system */
  theme?: ThemeMode | null;
  /** 面板背景图片文件名（后端配置目录内），null = 无自定义背景 */
  background_image?: string | null;
  /** 预设背景 id（night / aurora / violet / ember），null = 未选；生效时优先于 background_image */
  background_preset?: string | null;
  /** 额外扫描目录（实验性，最多 10 条）：远程 Kimi Code home（盘符绝对路径或 \\ 开头的 UNC），
   *  本地消耗统计纳入扫描；保存时后端校验（相对路径拒绝、去重） */
  extra_scan_dirs: string[];
  /** 桌面悬浮球开关（issue #58，默认 false）：双环球常驻桌面，关即销毁窗口 */
  widget_enabled: boolean;
  widget_mode: "ball" | "bar";
  /** 贴边预览和自动收起，默认开启，与全屏自动隐藏独立。 */
  widget_auto_dock: boolean;
  widget_always_on_top: boolean;
  /** 悬浮球「全屏应用时自动隐藏」（默认 true）：判定为真全屏（几何铺满 ∪ QUNS 3/4，
   *  裸 QUNS=2 不算）时藏球、退出恢复；false = 球常驻不隐藏 */
  widget_auto_hide: boolean;
  /** 悬浮球整体不透明度 0.3–1.0（默认 1.0），后端保存/加载时钳制 */
  widget_opacity: number;
  /** 悬浮球自动显示剩余比例最低的窗口，也可指定 five_hour、weekly 或 monthly。 */
  widget_center_metric?: string | null;
  /** 悬浮球显示的账号 id；null = 自动选最紧张账号（有配额账号里 min(5h,7d) 剩余最低者） */
  widget_account_id?: string | null;
  /** 悬浮球窗口位置 x（逻辑像素）。后端专用字段：只由拖拽结束命令按真实窗口位置落盘，
   *  前端保存设置时不传（后端 merge 保留磁盘值，防伪造与旧值覆盖） */
  widget_x?: number | null;
  /** 悬浮球窗口位置 y（逻辑像素）。后端专用字段，落盘规则同 widget_x */
  widget_y?: number | null;
  /** 悬浮球贴边状态：null = 自由悬浮、"left"/"right"/"top" = 贴边细条。后端专用字段，同 widget_x */
  widget_dock_edge?: string | null;
}

type ManagedSetting = "background_image" | "background_preset"
  | "widget_x" | "widget_y" | "widget_monitor" | "widget_dock_edge";
export type GeneralSettings = Omit<AppSettings, ManagedSetting> & {
  [K in ManagedSetting]?: never;
};

export type WidgetMetric = "five_hour" | "weekly" | "monthly";
export type WidgetEdge = "left" | "right" | "top";
/** Native geometry and interaction state, in window-local logical pixels. */
export interface WidgetLayout {
  revision: number;
  mode: AppSettings["widget_mode"];
  phase: "compact" | "details" | "strip" | "revealing" | "docking" | "dragging";
  edge: WidgetEdge | null;
  strip: [number, number] | null;
  /** Start of the outgoing animation relative to the centered widget. */
  offset?: [number, number];
  from_details?: boolean;
}
export type WidgetFreshness = "live" | "loading" | "empty" | "cached" | "offline";
export type WidgetBalanceStatus = "normal" | "warning" | "critical" | "unavailable";

/** Atomic widget snapshot. Percentages are remaining, timestamps are Unix seconds. */
export interface WidgetState {
  has_data: boolean;
  account_name: string;
  account_kind: "quota" | "balance";
  multiple_accounts: boolean;
  freshness: WidgetFreshness;
  updated_at: number | null;
  five_hour_pct: number | null;
  five_hour_reset_at: number | null;
  weekly_pct: number | null;
  weekly_reset_at: number | null;
  monthly_pct?: number | null;
  monthly_reset_at?: number | null;
  center_metric: WidgetMetric | null;
  center_pct: number | null;
  warn_threshold_pct: number;
  balance: number | null;
  balance_currency: string | null;
  balance_status: WidgetBalanceStatus | null;
}

/** 凭证配置状态：get_credential_status(account_id) 的返回 */
export interface CredentialStatus {
  /** 该账号当前生效的登录方式（account.login_method） */
  login_method: LoginMethod | null;
  api_key_configured: boolean;
  /** 脱敏展示，如 sk-kimi-****…a4nr；未配置为 null */
  api_key_masked: string | null;
  /** 额外 API Key（本地消耗归属用）的脱敏列表，按登记顺序；未登记为空数组 */
  api_key_extra_masked: string[];
  oauth_configured: boolean;
  /** 网页凭证（refresh_token 或旧 kimi-auth，月度总量用）是否已配置 */
  web_token_configured: boolean;
}

// ============ 用量趋势（本地历史，纯事实不预测）============

/** 历史采样点：每次成功刷新记录一条，百分比为"已用"语义 */
export interface HistoryPoint {
  /** epoch 秒 */
  t: number;
  /** 7 天窗口已用百分比（缺失为 null） */
  weekly?: number | null;
  /** 5 小时窗口已用百分比（缺失为 null） */
  five_hour?: number | null;
  /** 月度总量已用百分比（缺失为 null） */
  monthly?: number | null;
}

// ============ 本地 Token 消耗统计（扫描 wire.jsonl，不依赖 API）============

/** 某一天的消耗 */
export interface DailyUsage {
  /** 本地日期 YYYY-MM-DD */
  date: string;
  tokens: number;
  /** 当日缓存命中率 0-1（缓存读 / 输入总量，Kimi wire 与 ZCode 通道参与）；
   *  当日输入总量为 0（无事件 / 纯 output / 其余 harness 事件）为 null */
  cache_hit_rate?: number | null;
}

/** 某模型的累计消耗 */
export interface ModelUsage {
  model: string;
  tokens: number;
}

/** get_local_usage 的返回：本地 token 消耗统计（按账号归属，仅该账号的消耗） */
export interface RecentUsageSnapshot {
  measured: boolean;
  rows: RecentUsageRow[];
}

export interface RecentUsageRow {
  source: string;
  account: string;
  model: string;
  today: number;
  yesterday: number;
  week: number;
}

export interface LocalUsageStats {
  /** 今日总消耗 */
  today_tokens: number;
  /** 昨日总消耗 */
  yesterday_tokens: number;
  /** 最近 7 天逐日消耗（升序） */
  daily: DailyUsage[];
  /** 按模型累计（今日，降序 top 5） */
  by_model: ModelUsage[];
  /** 上次扫描时间（epoch 秒），未扫过为 null */
  last_scan_at: number | null;
  /** 该账号最近一次 usage.record 事件时间（epoch 毫秒），从未扫到为 null */
  last_event_at: number | null;
  /** 近 10 分钟输出速率（tok/s，嵌套 step.end 聚合）；窗口内无有效采样为 null */
  recent_output_tok_per_sec?: number | null;
  /** 今日缓存命中率 0-1（即 daily 末位那天的 cache_hit_rate）；今日输入总量为 0 为 null */
  today_cache_hit_rate?: number | null;
  /** 这份统计的覆盖是否完整，决定 0 能不能当「实测零」显示：
   *  true = 全部本地来源都读到了，0 是实测值；false = 有来源不可达 / 超时 / 读失败，
   *  数字只算下界；null / 缺省 = 还没有完成过扫描（或后端是 v1.12.0 及更早） */
  measured?: boolean | null;
  ambiguous_pairing?: boolean;
}

export type ZcodeChannel = "account:bigmodel-individual-coding-plan" | "account:bigmodel-start-plan";

export interface ZcodeAttributionStatus {
  available: boolean;
  bindings: { channel: ZcodeChannel; account: string; since_ms: number; active: boolean }[];
  assigned_calls: number;
  assigned_tokens: number;
  unassigned_calls: number;
  unassigned_tokens: number;
  pending_channels?: ZcodeChannel[];
  selected_channel?: ZcodeChannel | null;
  undo: string | null;
}

export interface ZcodeBackfillScope {
  channel: ZcodeChannel;
  account: string;
  from_ms: number;
  through_ms: number;
  workflow: "all" | "workflow" | "ordinary";
}

export interface ZcodeBackfillPreview {
  token: string;
  calls: number;
  tokens: number;
  workflow_calls: number;
  unmatched_calls: number;
}

// ============ 主题 ============

/** 主题模式："system"（跟随系统）/ "dark" / "light"，默认 system */
export type ThemeMode = "system" | "dark" | "light";

// ============ 月度总量（网页凭证 refresh_token / 兼容旧 kimi-auth）============

/** 共享月度总量，来自主额度或网页端，百分比为已用语义。 */
export interface MonthlyInfo {
  breakdown_unavailable?: boolean;
  /** 月度总已用百分比（Kimi + Code 合计） */
  total_pct: number;
  /** 其中 Kimi 已用百分比（= total - code 防御计算） */
  kimi_pct: number;
  /** 其中 Code 已用百分比 */
  code_pct: number;
  /** 月度重置时间 RFC3339；可能缺失 */
  reset_time?: string;
}

/** 设备码登录流程状态：start_device_login 的返回 + device-login-updated 事件 payload */
export interface DeviceLoginState {
  /** idle=未开始/已取消，waiting=等待用户授权，success=已拿到 token，error=失败 */
  status: "idle" | "waiting" | "success" | "error";
  /** 展示给用户的授权码（waiting 时有值） */
  user_code: string | null;
  verification_uri: string | null;
  /** 含码直达链接，点"打开浏览器"用 */
  verification_uri_complete: string | null;
  /** 设备码有效期（秒） */
  expires_in: number | null;
  /** status=error 时的错误信息 */
  error: string | null;
}

// ============ 数据来源与健康状态（get_data_health 的返回）============
// 回答三个问题：数据从哪来、上次何时刷新成功、现在能不能信。
// 只含汇总数字、脱敏来源标签与错误类别——不含路径、密钥、错误原文。

/** 刷新失败的错误类别 */
export type ErrorCategory =
  /** 凭证无效 / 过期 / 被吊销，需要用户处理 */
  | "unauthorized"
  /** 超过时间预算 */
  | "timeout"
  /** 请求传输失败（断网 / 代理 / DNS） */
  | "network"
  /** 本地凭证读不到，或当前登录方式没有凭证 */
  | "credential"
  /** 服务端错误 / 响应无法解析 / 限流 */
  | "service";

/** 单个来源的可信状态。有过成功时旧值与成功时间永远保留、只按年龄分新鲜 / 陈旧，
 *  刷新失败只是额外带上 error；「恰好等于刷新周期」算陈旧 */
export type HealthState =
  /** 上次成功在刷新周期内 */
  | "fresh"
  /** 有数据，但上次成功已超出刷新周期（或成功时间未知） */
  | "stale"
  /** 该来源没有配置凭证，不会发起请求 */
  | "not_configured"
  /** 已配置但还没有任何结果（尚未刷新 / 首次刷新进行中）；本地扫描 = 未扫描 */
  | "never"
  /** 已配置，最近一次刷新失败，没有任何数据 */
  | "unavailable";

/** 一家提供商支持的来源项（决定健康页列哪些来源、刷新时发哪些请求） */
export interface ProviderCaps {
  /** 官方额度接口（Kimi usages / GLM Coding Plan） */
  quota: boolean;
  /** 网页端月度总量（仅 Kimi） */
  monthly: boolean;
  /** 网页端会员等级（仅 Kimi） */
  membership: boolean;
  /** 账户余额（仅 DeepSeek） */
  balance: boolean;
}

/** 单个来源的健康快照 */
export interface SourceHealth {
  state: HealthState;
  /** 上次成功时间（epoch 秒）；从未成功为 null */
  last_success_at: number | null;
  /** 距上次成功的秒数（0 = 刚刚成功）；从未成功为 null */
  age_secs: number | null;
  /** 最近一次刷新失败的类别；上次刷新成功为 null */
  error: ErrorCategory | null;
  /** 鉴权已过期（数据保留但不再更新，需重新授权） */
  auth_expired: boolean;
}

/** 单个账号的健康快照 */
export interface AccountHealth {
  account_id: string;
  account_name: string;
  provider: HealthProvider;
  caps: ProviderCaps;
  /** 官方额度（Kimi / GLM）或余额（DeepSeek） */
  quota: SourceHealth;
  /** 月度总量；该提供商没有这个来源时为 null */
  monthly: SourceHealth | null;
}

/** 本地日志来源种类 */
export type LocalSourceKind =
  | "kimi_cli"
  | "wsl"
  | "extra_dir"
  | "claude_code"
  | "codex"
  | "opencode"
  | "zcode";

/** 本地来源在一轮扫描里的状态 */
export type LocalSourceState =
  /** 已扫描、文件可读 */
  | "ok"
  /** 目录在但没有日志文件 */
  | "empty"
  /** 该工具未安装或未使用 */
  | "not_found"
  /** 未配置（额外目录为空） */
  | "not_configured"
  /** 探活失败（路径不存在 / 不可达） */
  | "unreachable"
  /** 隔离扫描超出时间预算，本轮无结果 */
  | "timeout"
  /** 读取失败（占用 / 权限 / 任务异常） */
  | "read_error"
  | "ambiguous_pairing"
  /** 已登记但本轮不扫描（WSL 发行版未运行） */
  | "idle";

/** 整轮扫描的状态 */
export type ScanStatus =
  /** 进程内尚无完成的扫描 */
  | "never"
  /** 全部来源照常扫描 */
  | "ok"
  /** 有来源不可达 / 超时 / 读失败：数字可能偏小 */
  | "partial"
  /** 没有任何来源有日志 */
  | "empty";

/** 行分类计数：用量事件 / 普通非用量事件 / 未识别日志 / 被事件身份去重挡掉的重复记录 */
export interface LineCounts {
  usage: number;
  non_usage: number;
  unrecognized: number;
  duplicates: number;
}

/** 「未识别日志类别 → 条数」。类别：invalid_json（不是合法 JSON）/ missing_time（缺时间）/
 *  missing_identity（缺事件身份）/ malformed（字段损坏） */
export interface KindCount {
  kind: string;
  count: number;
}

/** 单个本地来源的健康快照（本轮） */
export interface LocalSourceHealth {
  kind: LocalSourceKind;
  /** 同类序号（1 起） */
  ordinal: number;
  /** 附加标签（仅 WSL 发行版名；其余 null） */
  label: string | null;
  state: LocalSourceState;
  /** 发现的文件数 */
  files: number;
  /** 打不开 / 读失败的文件数 */
  files_failed: number;
  /** 结尾有写入中残行的文件数 */
  partial_tails: number;
  /** 本轮读到的最近一条用量事件时间（epoch **毫秒**）；本轮无新事件为 null */
  last_event_at: number | null;
  /** 本轮行分类 */
  lines: LineCounts;
  /** 本轮未识别日志按类别 */
  unrecognized: KindCount[];
  /** 本轮解析成功但归属不到任何账号的用量事件条数 */
  unassigned_events: number;
}

/** 未归属 Token 汇总。measured=false 表示本轮有来源没读到：数字只是下界，
 *  0 不能当实测零显示 */
export interface UnassignedSummary {
  today_tokens: number;
  /** 最近 7 天（含今日） */
  week_tokens: number;
  /** 账本保留窗口（30 天）内合计 */
  retained_tokens: number;
  /** 账本建立以来解析成功但归属不到账号的用量事件累计条数 */
  events: number;
  /** 统计时段起点（最早一条未归属记录所在日期 YYYY-MM-DD）；从未有过为 null */
  period_start_date: string | null;
  /** 统计时段终点（本地今天） */
  period_end_date: string;
  /** 本轮扫描覆盖完整，以上数字（含 0）是实测值 */
  measured: boolean;
  ambiguous_pairing?: boolean;
}

/** 一轮扫描的健康快照 */
export interface ScanHealth {
  state: ScanStatus;
  /** 上次完成扫描时间（epoch 秒） */
  last_scan_at: number | null;
  /** 账本建立（上一次全量重扫）时间（epoch 秒） */
  first_scan_at: number | null;
  sources: LocalSourceHealth[];
  /** 本轮行分类 */
  lines: LineCounts;
  /** 账本建立以来行分类累计 */
  lines_total: LineCounts;
  /** 本轮未识别日志按类别 */
  unrecognized: KindCount[];
  /** 账本建立以来未识别日志按类别 */
  unrecognized_total: KindCount[];
  unassigned: UnassignedSummary;
  /** 账本跟踪的文件总数 */
  files_total: number;
}

/** get_data_health 的返回：远端来源逐账号 + 本地日志来源 */
export interface DataHealth {
  history_bytes?: number;
  zcode?: ZcodeAttributionStatus;
  /** 生成时刻（epoch 秒），前端换算「多久以前」的基准 */
  now: number;
  /** 是否有一轮刷新在进行中 */
  loading: boolean;
  /** 远端来源，顺序 = 账号列表顺序 */
  accounts: AccountHealth[];
  local: ScanHealth;
  /** 本地扫描整体新鲜度（never = 还没有完成过扫描） */
  local_state: HealthState;
  /** 远端来源的新鲜阈值（秒）= 自动刷新间隔 */
  remote_fresh_secs: number;
  /** 本地来源的新鲜阈值（秒）= 扫描周期 */
  local_fresh_secs: number;
}

// ============ 第 6 步：更新检查契约 ============

/** check_update 的返回。后端时间缓存：上次成功 6 小时 / 上次错误 10 分钟内复用旧结果，force 参数可强制走网络 */
export interface UpdateInfo {
  /** 当前版本，如 0.1.0 */
  current: string;
  /** 远端最新版本（检查失败为 null） */
  latest: string | null;
  /** 是否有新版本 */
  has_update: boolean;
  /** 有新版本时的 Release 页面地址（点击去下载） */
  release_url: string | null;
  /** 检查失败原因（网络等）；成功为 null */
  error: string | null;
}

export type UsageHistorySource = "kimi" | "claude" | "codex" | "opencode" | "zcode";

export interface UsageHistoryFilter {
  account?: string;
  source?: UsageHistorySource;
  from?: string;
  to?: string;
  session?: string;
  related_session?: string;
  workflow?: string;
  offset: number;
}

export interface UsageHistorySession {
  session: string | null;
  source: UsageHistorySource;
  account: string;
  parent: string | null;
  workflow: string | null;
  latest: number;
  tokens: number;
  calls: number;
}

export interface UsageHistoryCall {
  time: number;
  model: string;
  input: number | null;
  output: number | null;
  cache: number | null;
  tokens: number;
}

export interface UsageHistoryPage {
  sessions: UsageHistorySession[];
  calls: UsageHistoryCall[];
  more: boolean;
}

export type WindowKind = "five_hour" | "weekly" | "monthly";

export interface QuotaEstimate {
  kind: WindowKind;
  reset: number;
  sampled_at: number;
  remaining_pct: number;
  sample_count: number;
  span_seconds: number;
  rate_pph: number | null;
  daily_budget_pct?: number;
  stationary?: boolean;
  exhaust_at: number | null;
  before_reset: boolean;
}

export type QuotaEvent = "low" | "reset" | "recovered" | "risk";
export type QuotaNoticePolicy = Partial<Record<QuotaEvent, boolean | null>>;

export interface QuotaPreferences {
  analysis: boolean;
  defaults: QuotaNoticePolicy;
  quiet: { start: number; end: number } | null;
  accounts: Record<string, QuotaNoticePolicy>;
}

// Local statistics use nullable source counters. Aggregate totals come
// directly from booked calls, independently of the displayed breakdown.
export type StatisticsDays = 1 | 7 | 30 | 90;
export type StatisticsDimension = "project" | "agent" | "model" | "account" | "source";
export type StatisticsCoverage = "recorded" | "zero" | "partial" | "missing";
export type StatisticsFormat = "csv" | "json";
export type StatisticsCounter = "input" | "output" | "cache_read" | "cache_write" | "reasoning";
export type StatisticsSource = UsageHistorySource | "unknown";

export interface StatisticsFilter {
  days: StatisticsDays;
  day: string | null;
  project: string | null;
  agent: string | null;
  model: string | null;
  account: string | null;
  source: StatisticsSource | null;
}

export interface StatisticsSnapshot { at_ms: number; key: string }
export interface StatisticsPart { tokens: number | null; known: number }
export interface StatisticsPeriod {
  from: string;
  through: string;
  ongoing: boolean;
  calls: number;
  tokens: number | null;
  coverage: StatisticsCoverage;
  covered_days: number;
  parts: Record<StatisticsCounter, StatisticsPart>;
}
export interface StatisticsDay {
  day: string;
  calls: number;
  tokens: number | null;
  coverage: StatisticsCoverage;
  last_scan_ms: number | null;
}
export interface StatisticsEntry {
  value: string;
  name: string | null;
  tokens: number | null;
  calls: number;
}
export interface StatisticsChoices { entries: StatisticsEntry[]; more: boolean }
export interface StatisticsCall extends Record<StatisticsCounter, number | null> {
  time: number;
  project: string | null;
  project_name: string | null;
  agent: string | null;
  model: string;
  account: string;
  source: StatisticsSource;
  tokens: number | null;
  cache_in_input: boolean;
  complete: boolean;
}
export interface StatisticsPage { offset: number; calls: StatisticsCall[]; more: boolean }
export interface StatisticsOverview {
  snapshot: StatisticsSnapshot;
  current: StatisticsPeriod;
  previous: StatisticsPeriod;
  days: StatisticsDay[];
  facets: Record<StatisticsDimension, StatisticsChoices>;
  page: StatisticsPage;
}

export type RetentionDays = 30 | 90 | 180 | 365 | null;
export interface StatisticsPolicy { days: RetentionDays; today: string }
export interface StatisticsCleanupScope {
  from: string | null;
  through: string;
  account: string | null;
  all_accounts: boolean;
}
export interface StatisticsCleanupPreview {
  token: string;
  calls: number;
  tokens: number | null;
  accounts: number;
}
export interface StatisticsReceipt { file: string; calls: number }
