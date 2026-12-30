//! Tauri 命令层（bin 侧）：面板状态组装、账号与设置命令、托盘/事件联动。
//!
//! 多账号：一轮 `do_refresh`（编排与分派见 `refresh.rs`）刷新全部账号（单航班锁保护
//! 整轮），各账号独立存配额/月度/错误快照；`quota-updated` 事件 payload 为含
//! accounts 数组的 PanelState。
//!
//! 前端契约（`src/types.ts`）：`get_panel_state()` / `refresh_now()` → PanelState；
//! `get_data_health()` → DataHealth（数据来源与健康状态）。

#[cfg(test)]
mod contract_fixtures;
#[cfg(test)]
mod history_buffer_tests;
#[cfg(all(test, feature = "native-probe"))]
mod native_probe_tests;
mod packed_rows;
#[cfg(test)]
mod panel_update_tests;
pub(crate) mod quota_view;
pub(crate) mod refresh;
#[cfg(test)]
mod startup_tests;
pub(crate) mod statistics;
pub(crate) mod zcode;

use std::collections::HashMap;
use std::sync::Mutex;

use kimicodebar::creds;
use kimicodebar::deepseek::models::DeepSeekBalance;
use kimicodebar::health::{build_health, AccountInput, DataHealth, SourceInput};
use kimicodebar::history;
use kimicodebar::kimi::oauth;
use kimicodebar::kimi::web::{self, MonthlyInfo, WebError};
use kimicodebar::provider::{ErrorCategory, Provider};
use kimicodebar::quota::{
    deepseek_needs_low_warning, monthly_needs_low_warning, needs_low_warning, KimiQuota,
};
use kimicodebar::storage::{self, Account};
use kimicodebar::update;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, State, WebviewWindow};
use tauri_plugin_autostart::ManagerExt;
use tokio::sync::watch;

use kimicodebar::i18n;
pub(crate) use refresh::do_refresh;
use refresh::{MonthlyOutcome, WEB_ACCESS_CACHE, WEB_ACCESS_TOKEN_TTL_SECS};

/// 面板距上次成功刷新超过该秒数，再次显示时触发后台刷新
const STALE_SECS: i64 = 60;

/// 额外扫描目录条数上限（issue #57 上半；远程 UNC 扫描是阻塞 IO，防填一堆拖慢每轮扫描）
pub const MAX_EXTRA_SCAN_DIRS: usize = 10;

/// 全静默取证开关（KCB_TOTAL_SILENCE=1，A/B 实验用，不设设置项不入 README）：
/// 轮询只做网络+落盘，跳过 tray 更新 / 系统通知 / quota-updated emit。
/// 若此开关开着游戏仍被踢，即证明轮询链路零系统调用、真凶另有其人。
pub fn total_silence() -> bool {
    std::env::var("KCB_TOTAL_SILENCE").is_ok_and(|v| v == "1")
}

/// 应用设置（与 src/types.ts 的 AppSettings 一一对应，snake_case；Deserialize 用于收参）。
/// 注意：账号列表与登录方式不在此（属 Account / settings.json 的 accounts 数组，
/// 由 list_accounts / add_account 等账号命令管理）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub quota_assistant: kimicodebar::quota_assistant::notifications::Preferences,
    /// 自动刷新间隔（分钟，1–60，默认 5）
    pub refresh_interval_min: u32,
    /// 刷新模式：true=自适应（活跃时 1 分钟，静默按固定间隔），默认 true
    pub adaptive_refresh: bool,
    /// 低额度告警开关
    pub low_warn_enabled: bool,
    /// 告警阈值（剩余百分比，1–99）
    pub warn_threshold_pct: f64,
    /// DeepSeek 低余额告警线（人民币元，0–100000，默认 5）
    pub deepseek_warn_threshold: f64,
    /// 开机自启（保存时同步注册表）
    pub autostart: bool,
    /// 极简模式只保留适用的套餐窗口或账号余额，默认关。
    pub minimal_mode: bool,
    /// 全局热键（如 "Ctrl+Shift+K"），None/空串表示禁用；保存时重新注册
    pub hotkey: Option<String>,
    /// 界面语言："system" / "zh" / "en"；None 等同 "system"（跟随系统区域）
    pub language: Option<String>,
    /// 主题模式："system" / "dark" / "light"；None 等同 "system"（跟随系统明暗）
    /// （types.ts 标为可选，反序列化容忍缺省）
    #[serde(default)]
    pub theme: Option<String>,
    /// 面板背景图片文件名（存于配置目录），None 表示无自定义背景
    #[serde(skip_deserializing)]
    pub background_image: Option<String>,
    /// 预设背景 id（night / aurora / violet / ember），None 表示未选；生效时优先于 image
    #[serde(skip_deserializing)]
    pub background_preset: Option<String>,
    /// 额外扫描目录（实验性，issue #57 上半）：远程 Kimi Code home 列表
    /// （绝对路径或 \\ 开头的 UNC），本地消耗统计纳入扫描；
    /// 保存时逐条校验/归一（见 sanitize_extra_scan_dirs）
    #[serde(default)]
    pub extra_scan_dirs: Vec<String>,
    /// 桌面悬浮球开关（issue #58），默认关
    #[serde(default)]
    pub widget_enabled: bool,
    #[serde(default)]
    pub widget_mode: storage::WidgetMode,
    #[serde(default = "storage::default_widget_on")]
    pub widget_auto_dock: bool,
    #[serde(default = "storage::default_widget_on")]
    pub widget_always_on_top: bool,
    /// 悬浮球「全屏应用时自动隐藏」，默认开；判定口径见 fullscreen::widget_hide_decision
    /// （裸 QUNS=2 不藏）。关时球常驻，被守卫藏着的球在下一周期恢复
    #[serde(default = "storage::default_widget_on")]
    pub widget_auto_hide: bool,
    /// 悬浮球整体不透明度（0.3–1.0，保存时钳制；默认 1.0）
    #[serde(default = "default_widget_opacity")]
    pub widget_opacity: f64,
    /// 悬浮球中心数字可自动选择，也可指定 "five_hour"、"weekly" 或 "monthly"。
    #[serde(default)]
    pub widget_center_metric: Option<String>,
    /// 悬浮球显示的账号 id；None = 自动选最紧张账号
    #[serde(default)]
    pub widget_account_id: Option<String>,
    /// 悬浮球窗口位置 x（逻辑像素）。仅后端拖拽命令落盘：save_settings 不透传
    /// （merge_settings_with_disk 保留磁盘值，防伪造与旧值覆盖）；前端保存时不传
    #[serde(skip_deserializing)]
    pub widget_x: Option<f64>,
    /// 悬浮球窗口位置 y（逻辑像素）。落盘规则同 widget_x
    #[serde(skip_deserializing)]
    pub widget_y: Option<f64>,
    /// 悬浮球贴边状态：None = 自由悬浮、"left"/"right"/"top" = 贴边细条。落盘规则同 widget_x
    #[serde(skip_deserializing)]
    pub widget_dock_edge: Option<String>,
}

/// widget_opacity 收参缺省值：完全不透明（与 storage 侧 default 一致）
fn default_widget_opacity() -> f64 {
    1.0
}

impl From<storage::Settings> for AppSettings {
    fn from(s: storage::Settings) -> Self {
        Self {
            refresh_interval_min: s.refresh_interval_min,
            adaptive_refresh: s.adaptive_refresh,
            low_warn_enabled: s.low_warn_enabled,
            quota_assistant: s.quota_assistant,
            warn_threshold_pct: s.warn_threshold_pct,
            deepseek_warn_threshold: s.deepseek_warn_threshold,
            autostart: s.autostart,
            minimal_mode: s.minimal_mode,
            hotkey: s.hotkey,
            language: s.language,
            theme: s.theme,
            background_image: s.background_image,
            background_preset: s.background_preset,
            extra_scan_dirs: s.extra_scan_dirs,
            widget_enabled: s.widget_enabled,
            widget_mode: s.widget_mode,
            widget_auto_dock: s.widget_auto_dock,
            widget_always_on_top: s.widget_always_on_top,
            widget_auto_hide: s.widget_auto_hide,
            widget_opacity: s.widget_opacity,
            widget_center_metric: s.widget_center_metric,
            widget_account_id: s.widget_account_id,
            widget_x: s.widget_x,
            widget_y: s.widget_y,
            widget_dock_edge: s.widget_dock_edge,
        }
    }
}

impl From<AppSettings> for storage::Settings {
    fn from(s: AppSettings) -> Self {
        Self {
            // 账号列表与废弃的全局 login_method 由调用方补（save_settings 先读后写）
            accounts: Vec::new(),
            login_method: None,
            refresh_interval_min: s.refresh_interval_min,
            adaptive_refresh: s.adaptive_refresh,
            low_warn_enabled: s.low_warn_enabled,
            quota_assistant: s.quota_assistant,
            warn_threshold_pct: s.warn_threshold_pct,
            deepseek_warn_threshold: s.deepseek_warn_threshold,
            autostart: s.autostart,
            minimal_mode: s.minimal_mode,
            hotkey: s.hotkey,
            language: s.language,
            theme: s.theme,
            background_image: s.background_image,
            background_preset: s.background_preset,
            extra_scan_dirs: s.extra_scan_dirs,
            widget_enabled: s.widget_enabled,
            widget_mode: s.widget_mode,
            widget_monitor: None,
            widget_auto_dock: s.widget_auto_dock,
            widget_always_on_top: s.widget_always_on_top,
            widget_auto_hide: s.widget_auto_hide,
            widget_opacity: s.widget_opacity,
            widget_center_metric: s.widget_center_metric,
            widget_account_id: s.widget_account_id,
            widget_x: s.widget_x,
            widget_y: s.widget_y,
            widget_dock_edge: s.widget_dock_edge,
        }
    }
}

/// 凭证配置状态（与 src/types.ts 的 CredentialStatus 一一对应；按账号查询）
#[derive(Debug, Clone, Serialize)]
pub struct CredentialStatus {
    /// 该账号当前生效的登录方式（account.login_method）
    pub login_method: Option<String>,
    pub api_key_configured: bool,
    /// 脱敏展示，如 sk-kimi-****…a4nr；未配置为 None
    pub api_key_masked: Option<String>,
    /// 额外 API Key（本地消耗归属用）的脱敏列表，按登记顺序；未登记为空数组
    pub api_key_extra_masked: Vec<String>,
    pub oauth_configured: bool,
    /// 网页 token（月度总量用）是否已配置
    pub web_token_configured: bool,
}

/// 设备码登录流程状态（与 src/types.ts 的 DeviceLoginState 一一对应，
/// 既是 start_device_login 的返回值，也是 device-login-updated 事件的 payload）
#[derive(Debug, Clone, Serialize)]
pub struct DeviceLoginState {
    /// idle=未开始/已取消，waiting=等待用户授权，success=已拿到 token，error=失败
    pub status: String,
    /// 展示给用户的授权码（waiting 时有值）
    pub user_code: Option<String>,
    pub verification_uri: Option<String>,
    /// 含码直达链接，前端"打开浏览器"用
    pub verification_uri_complete: Option<String>,
    /// 设备码有效期（秒）
    pub expires_in: Option<u64>,
    /// status=error 时的错误信息
    pub error: Option<String>,
}

impl Default for DeviceLoginState {
    fn default() -> Self {
        Self::idle()
    }
}

impl DeviceLoginState {
    fn idle() -> Self {
        Self {
            status: "idle".to_string(),
            user_code: None,
            verification_uri: None,
            verification_uri_complete: None,
            expires_in: None,
            error: None,
        }
    }

    fn waiting(info: &oauth::DeviceAuthInfo) -> Self {
        Self {
            status: "waiting".to_string(),
            user_code: Some(info.user_code.clone()),
            verification_uri: Some(info.verification_uri.clone()),
            verification_uri_complete: info.verification_uri_complete.clone(),
            expires_in: Some(info.expires_in),
            error: None,
        }
    }

    fn success() -> Self {
        Self {
            status: "success".to_string(),
            ..Self::idle()
        }
    }

    fn error(message: String) -> Self {
        Self {
            status: "error".to_string(),
            error: Some(message),
            ..Self::idle()
        }
    }
}

/// 更新检查结果（与 src/types.ts 的 UpdateInfo 一一对应，snake_case 序列化）。
/// 进程级时间缓存：上次成功 6 小时 / 上次错误 10 分钟内复用旧结果，
/// force 参数可强制走网络（见 check_update）
#[derive(Debug, Clone, Serialize)]
pub struct UpdateInfo {
    /// 当前版本，如 0.1.0
    pub current: String,
    /// 远端最新版本（检查失败为 None）
    pub latest: Option<String>,
    /// 是否有新版本
    pub has_update: bool,
    /// 有新版本时的 Release 页面地址（点击去下载）
    pub release_url: Option<String>,
    /// 检查失败原因（网络等）；成功为 None
    pub error: Option<String>,
}

/// 单个账号的面板快照（PanelState.accounts 的元素，与 src/types.ts 的 AccountPanel 对应）
/// （Default 供 widget.rs 单测构造占位快照）
#[derive(Debug, Clone, Default, Serialize)]
pub struct AccountPanel {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) glm_window_trust: Option<(bool, bool)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub estimates: Vec<kimicodebar::quota_assistant::Estimate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovered_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) monthly_sampled_at: Option<i64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) monthly_live: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) monthly_from_quota: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) monthly_conflict: bool,
    /// 账号元数据（id / name / login_method）
    pub account: Account,
    /// 该账号是否已配置任一凭证（API Key 或 OAuth）
    pub credential: bool,
    /// 最近一次成功的配额（可能来自缓存；断网时依然展示）
    pub quota: Option<KimiQuota>,
    /// 上次成功刷新时间（epoch 秒）
    pub fetched_at: Option<i64>,
    /// 最近一次错误信息（与缓存并存，用于非阻断横幅）
    pub error: Option<String>,
    /// In-process provenance for the widget. The panel's IPC shape stays the same.
    #[serde(skip)]
    pub(crate) quota_fetch: QuotaFetchStatus,
    /// 任一窗口剩余低于阈值，UI 标红（最近刷新失败/凭证无效时恒为 false，GOAL 拍板）
    pub low_warning: bool,
    /// 月度总量（已配置网页 token 且有数据时展示；可能为 None）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monthly: Option<MonthlyInfo>,
    /// 月度数据获取失败原因（如网页登录态过期）；成功为 None
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monthly_error: Option<String>,
    /// DeepSeek 余额（仅 provider=deepseek 的账号有值；Kimi 账号恒为 None）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deepseek_balance: Option<DeepSeekBalance>,
}

/// 面板状态（与 src/types.ts 的 PanelState 一一对应，snake_case 序列化）
#[derive(Debug, Clone, Default, Serialize)]
pub struct PanelState {
    /// 是否正在后台刷新（整轮全部账号，单航班）
    pub loading: bool,
    /// 各账号快照（顺序 = settings.accounts 顺序 = 面板页顺序）
    pub accounts: Vec<AccountPanel>,
}

/// A refresh has two delivery paths (event and command return). Stamp the
/// snapshot once under the state lock so a delayed path cannot win a race.
/// A recovery-only notice changes the display but not the usage data.
#[derive(Clone, Serialize)]
pub struct PanelUpdate {
    revision: u64,
    usage_revision: u64,
    #[serde(flatten)]
    panel: PanelState,
}

#[derive(Default)]
struct PanelSequence {
    revision: u64,
    usage_revision: u64,
}

impl PanelSequence {
    fn next(&mut self, panel: PanelState, refresh_usage: bool) -> PanelUpdate {
        self.revision += 1;
        if refresh_usage && !panel.loading {
            self.usage_revision = self.revision;
        }
        PanelUpdate {
            revision: self.revision,
            usage_revision: self.usage_revision,
            panel,
        }
    }
}

impl PanelUpdate {
    fn capture(inner: &mut Inner, refresh_usage: bool) -> Self {
        let panel = assemble_panel_state(inner);
        inner.sequence.next(panel, refresh_usage)
    }
}

impl std::ops::Deref for PanelUpdate {
    type Target = PanelState;
    fn deref(&self) -> &PanelState {
        &self.panel
    }
}

/// 进程内共享状态（`.manage(AppState::new())`，启动时从各账号 cache-<id>.json 预热）
pub struct AppState {
    inner: Mutex<Inner>,
    /// 设备码登录流程状态与取消通道（锁内不做任何 await）
    device_login: Mutex<DeviceLoginInner>,
    /// 刷新单航班锁：并发 do_refresh 排队执行，杜绝 loading 快照泄漏卡死
    refresh_lock: tokio::sync::Mutex<()>,
    /// 前端实测的面板内容高度（逻辑像素；None = 尚未测量，fit 回退配置高/紧凑高）
    panel_content_height: Mutex<Option<f64>>,
}

#[derive(Default)]
struct Inner {
    loading: bool,
    sequence: PanelSequence,
    // A cache read and the first tick can reach the refresh lock in
    // either order. Retain only a one-shot revision, never credentials.
    startup_read: Option<u64>,
    // The refresh lock allows one round at a time. Remember only the
    // identities invalidated during that round, never credential material.
    invalidated: Vec<String>,
    /// 每账号运行时快照（按账号 id 索引；顺序无关，展示顺序由 settings.accounts 决定）
    accounts: HashMap<String, AccountRuntime>,
}

impl Inner {
    fn invalidate_refresh(&mut self, id: &str) {
        self.startup_read = None;
        if self.loading && !self.invalidated.iter().any(|changed| changed == id) {
            self.invalidated.push(id.to_owned());
        }
    }

    fn read_panel(&mut self, panel: PanelState) -> PanelUpdate {
        let initial = self.sequence.usage_revision == 0
            && self.invalidated.is_empty()
            && panel.accounts.iter().any(|account| account.credential);
        let reply = self.sequence.next(panel, false);
        self.startup_read = initial.then_some(reply.revision);
        reply
    }

    fn joined_startup(
        &mut self,
        revision: u64,
        assemble: impl FnOnce(&Self) -> PanelState,
    ) -> Option<PanelUpdate> {
        if self.startup_read != Some(revision) || self.loading {
            return None;
        }
        // If the panel wins the lock, its own round will start next. The
        // first timer tick can then join it without stealing a reply.
        self.startup_read = None;
        if self.sequence.usage_revision <= revision {
            return None;
        }
        let panel = assemble(self);
        if panel.accounts.is_empty()
            || panel.accounts.iter().any(|a| {
                !a.credential
                    || a.quota_fetch != QuotaFetchStatus::Live
                    || a.error.is_some()
                    || a.monthly_error.is_some()
            })
        {
            return None;
        }
        Some(self.sequence.next(panel, false))
    }
}

/// 单账号的运行时快照（启动时由 cache-<id>.json 预热）
#[derive(Default, Clone)]
struct AccountRuntime {
    glm_window_trust: (bool, bool),
    quota_windows: kimicodebar::quota_assistant::Ledger,
    recovered_at: Option<i64>,
    /// 最近一次错误信息（配额刷新失败；成功为 None）
    error: Option<String>,
    quota_fetch: QuotaFetchStatus,
    /// 配额 / 余额失败的类别（健康页展示用；与 error 同时迁移，成功为 None）
    error_category: Option<ErrorCategory>,
    /// 最近一次成功刷新（配额, epoch 秒）
    last_quota: Option<(KimiQuota, i64)>,
    /// 最近一次成功的 usages 原始响应（超 20KB 截断）与时间戳；诊断导出用
    last_raw_response: Option<(String, i64)>,
    /// 最近一次成功的月度总量
    monthly: Option<MonthlyInfo>,
    /// 月度上次成功时间（epoch 秒）；随缓存落盘、启动预热恢复。健康页据此判断
    /// 月度数据的新鲜 / 陈旧（v1.12.0 的缓存顶层 fetched_at 是配额的时间，不能代用）
    monthly_fetched_at: Option<i64>,
    monthly_live: bool,
    /// 月度数据获取失败原因（如网页登录态过期）；成功为 None
    monthly_error: Option<String>,
    /// 月度失败的类别（健康页展示用；与 monthly_error 同时迁移，成功 / 主动清除为 None）
    monthly_error_category: Option<ErrorCategory>,
    /// 月度过期标记：网页登录态失效（401）后置位，重新授权成功才清除；
    /// 随缓存落盘、启动预热恢复（文案由标记派生，见 MONTHLY_EXPIRED_MESSAGE）
    monthly_expired: bool,
    /// 月度代次（进程内竞态防线，不持久化）：clear_monthly_state 递增；
    /// do_refresh 发起月度请求前记录，应用结果前比较——不一致 = 期间发生过
    /// 主动清除，在途旧结果整单丢弃（防清除后被复活，2026-11-23 竞态修复）
    monthly_epoch: u64,
    /// 最近一次成功的 DeepSeek 余额（仅 provider=deepseek 的账号）
    last_balance: Option<(DeepSeekBalance, i64)>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum QuotaFetchStatus {
    #[default]
    Unfetched,
    Live,
    Failed,
    Unreachable,
}

#[derive(Default)]
struct DeviceLoginInner {
    /// 当前登录流程状态（默认 idle）
    state: DeviceLoginState,
    /// 取消通道发送端（后台轮询任务持 receiver）；无进行中任务时为 None
    cancel: Option<watch::Sender<bool>>,
    /// 本流程绑定的账号 id（成功时凭证写入该账号；同一时间只跑一个流程）
    account_id: Option<String>,
}

impl AppState {
    pub fn new() -> Self {
        // 启动预热：每个账号各自的 cache-<id>.json（断网/未刷新也能展示）
        let settings = storage::load_settings().unwrap_or_default();
        let mut accounts = HashMap::new();
        for account in &settings.accounts {
            // Retain historical timestamps for data health. Only applicable windows
            // reach the panel, including before the first refresh.
            let cache = storage::load_cache(&account.id);
            // 过期标记跨重启恢复：类别同样是「鉴权失效」
            let expired = cache.as_ref().is_some_and(|c| c.monthly_expired);
            let runtime = AccountRuntime {
                quota_windows: kimicodebar::quota_assistant::Ledger::load(&account.id),
                recovered_at: kimicodebar::quota_assistant::notifications::NoticeState::load(
                    &account.id,
                )
                .recovered_at,
                last_quota: cache.as_ref().map(|c| (c.quota.clone(), c.fetched_at)),
                // 月度数据随配额缓存一并预热；过期标记同步恢复并派生提示文案
                // （refresh_token 失效后旧数据 + "请到设置页更新"跨重启保留）
                monthly: cache.as_ref().and_then(|c| c.monthly.clone()),
                monthly_fetched_at: cache.as_ref().and_then(|c| c.monthly_fetched_at),
                monthly_error: expired.then(|| MONTHLY_EXPIRED_MESSAGE.to_string()),
                monthly_error_category: expired.then_some(ErrorCategory::Unauthorized),
                monthly_expired: expired,
                // DeepSeek 余额同缓存预热（断网/未刷新也能展示）
                last_balance: cache
                    .as_ref()
                    .and_then(|c| c.deepseek_balance.clone().map(|b| (b, c.fetched_at))),
                ..AccountRuntime::default()
            };
            accounts.insert(account.id.clone(), runtime);
        }
        Self {
            inner: Mutex::new(Inner {
                accounts,
                ..Default::default()
            }),
            device_login: Mutex::new(DeviceLoginInner::default()),
            refresh_lock: tokio::sync::Mutex::new(()),
            panel_content_height: Mutex::new(None),
        }
    }

    /// 记录前端实测的面板内容高度（逻辑像素）；返回是否有 ≥0.5px 的有效变化（供调用方决定是否重排窗口）。
    /// 阈值只挡浮点噪声：前端已按「与 window.innerHeight 实测差」决定是否发送，1px 级增长必须透传（防亚像素溢出滚动条）
    pub fn set_panel_content_height(&self, height: f64) -> bool {
        if !height.is_finite() || height <= 0.0 {
            return false;
        }
        let mut h = self.panel_content_height.lock().unwrap();
        if h.is_some_and(|old| (old - height).abs() < 0.5) {
            return false;
        }
        *h = Some(height);
        true
    }

    /// 前端实测的面板内容高度（未测量过为 None）
    pub fn panel_content_height(&self) -> Option<f64> {
        *self.panel_content_height.lock().unwrap()
    }

    /// 当前内存态组装为 PanelState（settings 每次现读，设置页改阈值即刻生效）
    pub fn snapshot(&self) -> PanelState {
        let inner = self.inner.lock().unwrap();
        assemble_panel_state(&inner)
    }

    pub(crate) fn panel_update(&self, refresh_usage: bool) -> PanelUpdate {
        let mut inner = self.inner.lock().unwrap();
        if refresh_usage {
            // An account or credential edit supersedes the boot snapshot.
            inner.startup_read = None;
        }
        PanelUpdate::capture(&mut inner, refresh_usage)
    }

    // With a warm WebView the panel can begin an automatic refresh
    // before setup starts the first timer tick. It still has to obtain a
    // fresh result for every account that the timer would have checked.
    pub(crate) async fn first_tick(&self, started_at: i64) -> Option<PanelUpdate> {
        self.first_tick_with(started_at, assemble_panel_state).await
    }

    async fn first_tick_with(
        &self,
        started_at: i64,
        assemble: impl FnOnce(&Inner) -> PanelState,
    ) -> Option<PanelUpdate> {
        let revision = {
            let mut inner = self.inner.lock().unwrap();
            if !inner.loading
                || inner.sequence.usage_revision != 0
                || inner.startup_read.is_some()
                || !inner.invalidated.is_empty()
            {
                return None;
            }
            let revision = inner.sequence.revision;
            inner.startup_read = Some(revision);
            revision
        };
        self.wait_for_startup(revision, assemble)
            .await
            .filter(|panel| {
                panel
                    .accounts
                    .iter()
                    .all(|a| a.fetched_at.is_some_and(|at| at >= started_at))
            })
    }

    async fn wait_for_startup(
        &self,
        revision: u64,
        assemble: impl FnOnce(&Inner) -> PanelState,
    ) -> Option<PanelUpdate> {
        let _permit = self.refresh_lock.lock().await;
        self.inner
            .lock()
            .unwrap()
            .joined_startup(revision, assemble)
    }

    fn invalidate_refresh(&self, id: &str) {
        self.inner.lock().unwrap().invalidate_refresh(id);
    }

    /// 删除账号后收敛内存态：移除该账号的运行时快照（无残留）
    pub(crate) fn update_recovery<T>(
        &self,
        id: &str,
        action: impl FnOnce() -> (T, Option<i64>),
    ) -> Option<(T, bool)> {
        let mut inner = self.inner.lock().unwrap();
        let runtime = inner.accounts.get_mut(id)?;
        if !storage::load_settings()
            .ok()?
            .accounts
            .iter()
            .any(|account| account.id == id)
        {
            return None;
        }
        let (result, at) = action();
        let changed = runtime.recovered_at != at;
        runtime.recovered_at = at;
        Some((result, changed))
    }

    pub fn remove_account_runtime(&self, account_id: &str) {
        let mut inner = self.inner.lock().unwrap();
        inner.invalidate_refresh(account_id);
        inner.accounts.remove(account_id);
    }

    /// 主动清除该账号的月度展示（clear_web_token 专用）：内存数据、过期提示与
    /// cache-<id>.json 里的月度字段一并清掉，并递增月度代次。刷新路径的 NoToken
    /// 结局已不再代劳（过期保留语义，2026-11-23）；同一锁内递增代次 + 清空三态，
    /// 在途刷新记录的是旧代次，落地时对不上即整单丢弃——清除后才不会被旧结果复活
    pub fn clear_monthly_state(&self, account_id: &str) {
        {
            let mut inner = self.inner.lock().unwrap();
            // 条目不存在也要创建并递增：代次挂在运行时条目上，先落地新代次
            let runtime = inner.accounts.entry(account_id.to_string()).or_default();
            runtime.monthly = None;
            runtime.monthly_fetched_at = None;
            runtime.monthly_live = false;
            runtime.monthly_error = None;
            runtime.monthly_error_category = None;
            runtime.monthly_expired = false;
            runtime.monthly_epoch += 1;
        }
        // 缓存里有月度字段才重写（quota / deepseek_balance 等其余字段原样保留）
        if let Some(mut cache) = storage::load_cache(account_id) {
            cache.monthly = None;
            cache.monthly_fetched_at = None;
            cache.monthly_expired = false;
            if let Err(e) = storage::save_cache(account_id, &cache) {
                tracing::warn!("清除月度缓存失败（账号 {account_id}）: {e}");
            }
        }
    }

    /// 各账号最近一次成功的 usages 原始响应（已截断）：(账号名, 响应, epoch 秒)，诊断导出用
    pub fn raw_responses(&self) -> Vec<(String, String, i64)> {
        let inner = self.inner.lock().unwrap();
        let settings = storage::load_settings().unwrap_or_default();
        inner
            .accounts
            .iter()
            .filter_map(|(id, rt)| {
                rt.last_raw_response.clone().map(|(raw, ts)| {
                    let name = settings
                        .account(id)
                        .map(|a| a.name.clone())
                        .unwrap_or_else(|| id.clone());
                    (name, raw, ts)
                })
            })
            .collect()
    }

    /// 「数据来源与健康状态」快照（设置页用）：每个账号适用哪些来源、各自上次成功
    /// 时间与失败类别，加上本地扫描的健康汇总。只读内存快照与「凭证是否已配置」，
    /// 不发网络请求、不触发扫描
    pub fn data_health(&self) -> DataHealth {
        let settings = storage::load_settings().unwrap_or_default();
        let local = kimicodebar::local_usage::health();
        let snapshot = health_inputs(&self.inner.lock().unwrap(), &settings);
        finish_health(
            snapshot,
            &settings,
            local,
            now_unix(),
            &credential_configured,
        )
    }
}

/// 健康页要问的两种凭证
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CredentialKind {
    /// 配额 / 余额用的凭证（按当前登录方式）
    Quota,
    /// 月度总量用的网页凭证
    Web,
}

/// 该账号当前登录方式下凭证是否可用（健康页「未配置」判定，不发请求）：
/// 显式选了方式就只看那一种；没选（或值不认识）时任一方式有凭证即可——
/// 与 `creds::get_active_token` 挑凭证的规则逐条一致
fn active_login_configured(account: &Account) -> bool {
    match account.login_method.as_deref() {
        Some("api_key") => matches!(creds::load_api_key(&account.id), Ok(Some(_))),
        Some("oauth") => matches!(oauth::load_credentials(&account.id), Ok(Some(_))),
        _ => has_any_credential(&account.id),
    }
}

/// 网页凭证（refresh_token 或旧 kimi-auth，月度总量用）是否已配置
fn web_token_configured(account_id: &str) -> bool {
    // 新旧体系任一配置都算"已配置"
    matches!(creds::load_web_token(account_id), Ok(Some(_)))
        || matches!(creds::load_web_refresh_token(account_id), Ok(Some(_)))
}

fn credential_configured(account: &Account, kind: CredentialKind) -> bool {
    match kind {
        CredentialKind::Quota => active_login_configured(account),
        CredentialKind::Web => web_token_configured(&account.id),
    }
}

/// 健康快照组装实现（凭证是否已配置入参化，纯函数便于单测）：
/// 每个账号按能力表列出适用来源；逐来源给出上次成功时间 / 失败类别 / 鉴权是否过期。
/// 「上次成功」只认真正的数据：DeepSeek 账号的空配额占位不算，改看余额时间
fn health_inputs(inner: &Inner, settings: &storage::Settings) -> (bool, Vec<AccountInput>) {
    let accounts = settings
        .accounts
        .iter()
        .map(|account| {
            let runtime = inner.accounts.get(&account.id);
            let provider = Provider::of(account);
            let quota = runtime.and_then(|rt| rt.last_quota.as_ref());
            let balance = runtime.and_then(|rt| rt.last_balance.as_ref());
            let monthly = runtime.and_then(|rt| rt.monthly.as_ref());
            AccountInput {
                account_id: account.id.clone(),
                account_name: account.name.clone(),
                provider,
                quota: SourceInput {
                    configured: false,
                    has_data: quota.is_some() || balance.is_some(),
                    last_success_at: quota
                        .filter(|(q, _)| !quota_is_placeholder(q))
                        .map(|(_, at)| *at)
                        .or_else(|| balance.map(|(_, at)| *at)),
                    error: runtime.and_then(|rt| rt.error_category),
                    auth_expired: false,
                },
                // 没有月度来源的提供商不列这一项
                monthly: provider.caps().monthly.then(|| SourceInput {
                    configured: false,
                    has_data: monthly.is_some(),
                    last_success_at: runtime.and_then(|rt| rt.monthly_fetched_at),
                    error: runtime.and_then(|rt| rt.monthly_error_category),
                    auth_expired: runtime.is_some_and(|rt| rt.monthly_expired),
                }),
            }
        })
        .collect();
    (inner.loading, accounts)
}

// Only the small health projection crosses the lock boundary. Credential
// storage and the cold scan-state read may block independently of refresh.
fn finish_health(
    (loading, mut accounts): (bool, Vec<AccountInput>),
    settings: &storage::Settings,
    local: kimicodebar::local_usage::ScanHealth,
    now: i64,
    credential: &dyn Fn(&Account, CredentialKind) -> bool,
) -> DataHealth {
    for (input, account) in accounts.iter_mut().zip(&settings.accounts) {
        input.quota.configured = credential(account, CredentialKind::Quota);
        if let Some(monthly) = &mut input.monthly {
            monthly.configured = credential(account, CredentialKind::Web);
        }
    }
    let remote_fresh_secs = i64::try_from(settings.refresh_interval_secs()).unwrap_or(i64::MAX);
    // 本地来源的周期：扫描由每次刷新顺带触发，且不快于 180 秒节流
    let local_fresh_secs = kimicodebar::local_usage::SCAN_THROTTLE_SECS.max(remote_fresh_secs);
    build_health(
        accounts,
        local,
        now,
        remote_fresh_secs,
        local_fresh_secs,
        loading,
    )
}

#[cfg(test)]
fn data_health_with(
    inner: &Inner,
    settings: &storage::Settings,
    local: kimicodebar::local_usage::ScanHealth,
    now: i64,
    credential: &dyn Fn(&Account, CredentialKind) -> bool,
) -> DataHealth {
    finish_health(
        health_inputs(inner, settings),
        settings,
        local,
        now,
        credential,
    )
}

/// 面板即将由隐藏变显示时调用：任一账号无缓存或数据陈旧（>60s）则后台刷新；
/// 距上次成功更新检查 ≥6 小时时顺带后台查一次更新
pub fn refresh_if_stale(app: &AppHandle) {
    let stale = {
        let state = app.state::<AppState>();
        let settings = storage::load_settings().unwrap_or_default();
        let inner = state.inner.lock().unwrap();
        !settings.accounts.is_empty()
            && settings.accounts.iter().any(|account| {
                // Kimi 看配额时间，DeepSeek 看余额时间；两者皆无视为无缓存
                let fetched_at = inner.accounts.get(&account.id).and_then(|rt| {
                    rt.last_quota
                        .as_ref()
                        .map(|(_, t)| *t)
                        .or_else(|| rt.last_balance.as_ref().map(|(_, t)| *t))
                });
                match fetched_at {
                    Some(fetched_at) => now_unix() - fetched_at > STALE_SECS,
                    None => true,
                }
            })
    };
    if stale {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            do_refresh(&app).await;
        });
    }
    check_update_if_stale(app);
}

/// 距上次成功更新检查 ≥6 小时则后台查一次，完成后广播 update-info 事件。
/// 上次是错误结果也视为到期（其 10 分钟防刷窗口由 check_update 自身缓存兜底）。
fn check_update_if_stale(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // 持锁期间不 await：只读缓存判断是否到期，网络检查在放锁后进行
        let due = {
            let cache = UPDATE_CACHE.lock().await;
            match &*cache {
                // 上次成功且未满 6 小时：不必查
                Some((info, at)) if info.error.is_none() => {
                    at.elapsed().as_secs() >= UPDATE_CACHE_OK_SECS
                }
                // 从未查过或上次是错误：到期
                _ => true,
            }
        };
        if !due {
            return;
        }
        let info = check_update(app.clone(), Some(false)).await;
        let _ = app.emit("update-info", &info);
    });
}

// Only the initial cache reply can carry a pending reservation. Keep
// the hot event payload unchanged and report the true loading flag.
#[derive(Serialize)]
pub struct CacheReply {
    #[serde(flatten)]
    update: PanelUpdate,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    startup_pending: bool,
}

impl CacheReply {
    fn read(inner: &mut Inner, panel: PanelState) -> Self {
        let update = inner.read_panel(panel);
        Self {
            startup_pending: !update.loading && inner.startup_read.is_some(),
            update,
        }
    }
}

#[tauri::command]
pub fn get_panel_state(state: State<'_, AppState>) -> CacheReply {
    let mut inner = state.inner.lock().unwrap();
    let panel = assemble_panel_state(&inner);
    CacheReply::read(&mut inner, panel)
}

/// 「数据来源与健康状态」快照（设置页用；契约见 src/types.ts 的 DataHealth）。
/// 异步命令：读凭证管理器与落盘状态不占主线程
#[tauri::command]
pub async fn get_data_health(app: AppHandle) -> DataHealth {
    let mut health = app.state::<AppState>().data_health();
    health.history_bytes = kimicodebar::local_usage::history::size();
    health.zcode = tokio::task::spawn_blocking(kimicodebar::local_usage::zcode_attribution::status)
        .await
        .ok()
        .and_then(Result::ok);
    health
}

#[tauri::command]
pub async fn query_local_token_history(
    filter: kimicodebar::local_usage::history::HistoryFilter,
) -> Result<kimicodebar::local_usage::history::HistoryPage, String> {
    kimicodebar::local_usage::history::query(filter)
}

/// 前端实测的面板内容高度（逻辑像素）：记忆到 AppState（show 时 fit 用它做基准），
/// 面板开着时立即重排。高度变化 <0.5px 时跳过防抖。
/// animate=false（减少动态模式）瞬时到位；true 走 250ms 缓动动画。
#[tauri::command]
pub fn set_panel_content_height(app: AppHandle, height: f64, animate: bool) {
    if app.state::<AppState>().set_panel_content_height(height) {
        crate::panel::refit_open_panel(&app, animate);
    }
}

/// 用量趋势历史（按账号；本地累积的成功刷新采样，纯事实不预测）：
/// load 后按 t 升序返回；无历史或文件损坏为空数组
#[tauri::command]
pub fn get_usage_history(
    account_id: String,
    format: Option<String>,
) -> Result<tauri::ipc::Response, String> {
    packed_rows::load(&account_id, format.as_deref())
        .map(tauri::ipc::Response::new)
        .map_err(|e| e.to_string())
}

/// 首次扫描期间只读已提交的账本，不排队等待扫描锁。
#[tauri::command]
pub async fn get_local_usage_preview(
    account_ids: Vec<String>,
) -> HashMap<String, kimicodebar::local_usage::LocalUsageStats> {
    tokio::task::spawn_blocking(move || kimicodebar::local_usage::history::preview(account_ids))
        .await
        .unwrap_or_default()
}

/// 本地 token 消耗统计（按账号归属：扫描 wire.jsonl 按 CLI 凭证快照归到各账号，不依赖 API）：
/// 取该账号的桶；无桶（从未归属到消耗）给默认空统计，last_scan_at 照填。
/// 增量扫描 + 180s 节流在 local_usage::scan 内部生效
#[tauri::command]
pub async fn get_local_usage(
    app: AppHandle,
    account_id: String,
) -> kimicodebar::local_usage::LocalUsageStats {
    // 首次全扫可能读几十 MB jsonl，放阻塞线程池，不占 async runtime worker
    let stats = tokio::task::spawn_blocking(move || {
        kimicodebar::local_usage::scan_for_account(&account_id)
    })
    .await
    .unwrap_or_default();
    if !total_silence() {
        refresh::publish_automatic_cleanup(&app);
    }
    stats
}

#[tauri::command]
pub async fn get_recent_usage(
) -> Result<kimicodebar::local_usage::history::RecentUsageSnapshot, String> {
    tokio::task::spawn_blocking(kimicodebar::local_usage::history::recent)
        .await
        .map_err(|_| "local_history_unavailable".to_owned())?
}

#[tauri::command]
pub async fn refresh_now(app: AppHandle, startup_revision: Option<u64>) -> PanelUpdate {
    if let Some(revision) = startup_revision {
        let state = app.state::<AppState>();
        if let Some(update) = state.wait_for_startup(revision, assemble_panel_state).await {
            return update;
        }
    }
    do_refresh(&app).await
}

/// 检查应用更新。时间缓存策略（进程级静态缓存，见 UPDATE_CACHE）：
/// 上次成功 6 小时内、上次错误 10 分钟内（防刷）直接返回缓存；
/// force == Some(true)（设置页"检查更新"按钮）无条件走网络。
/// 新鲜结果会广播 update-info 事件，面板据此更新版本徽标。
#[tauri::command]
pub async fn check_update(app: AppHandle, force: Option<bool>) -> UpdateInfo {
    if force != Some(true) {
        // 持锁期间不 await：命中 TTL 即返回，未命中先放锁再走网络
        let cache = UPDATE_CACHE.lock().await;
        if let Some((info, at)) = &*cache {
            let ttl_secs = if info.error.is_none() {
                UPDATE_CACHE_OK_SECS
            } else {
                UPDATE_CACHE_ERR_SECS
            };
            if at.elapsed().as_secs() < ttl_secs {
                return info.clone();
            }
        }
    }
    // 并发未命中时各自打一次网络（旧 OnceCell 是单航班）：压力可忽略，
    // 成功 6h / 错误 10min 的缓存窗口已限频
    let info = fetch_update_info().await;
    *UPDATE_CACHE.lock().await = Some((info.clone(), std::time::Instant::now()));
    // 只广播新鲜结果：缓存命中不重复广播（面板挂载时本就会主动查一次）
    let _ = app.emit("update-info", &info);
    info
}

/// 进程级更新检查缓存：上次结果 + 完成时刻
static UPDATE_CACHE: tokio::sync::Mutex<Option<(UpdateInfo, std::time::Instant)>> =
    tokio::sync::Mutex::const_new(None);

/// 成功结果缓存时长（秒）：6 小时
const UPDATE_CACHE_OK_SECS: u64 = 6 * 3600;
/// 错误结果缓存时长（秒）：10 分钟，限流期防刷
const UPDATE_CACHE_ERR_SECS: u64 = 10 * 60;

/// 真正走网络的更新检查：拉取最新 Release（重定向路径优先，API 兜底），与内置版本号比较
async fn fetch_update_info() -> UpdateInfo {
    let current = env!("CARGO_PKG_VERSION").to_string();
    // UA / 10s 超时 / 不跟随重定向由 update::fetch_latest 统一配置
    match update::fetch_latest().await {
        Ok(release) => {
            // 剥掉 tag 的 v/V 前缀：前端展示统一为 "v{latest}"，避免 "vv0.1.2" 双前缀
            let latest = release.tag.trim_start_matches(['v', 'V']).to_string();
            let has_update = update::is_newer(&latest, &current);
            tracing::info!(
                "更新检查完成: current={current}, latest={latest}, has_update={has_update}"
            );
            UpdateInfo {
                has_update,
                latest: Some(latest),
                release_url: Some(release.url),
                current,
                error: None,
            }
        }
        // 错误结果同样进缓存（10 分钟 TTL），避免限流期反复打 GitHub
        Err(message) => {
            tracing::warn!("更新检查失败: {message}");
            UpdateInfo {
                current,
                latest: None,
                has_update: false,
                release_url: None,
                error: Some(message),
            }
        }
    }
}

/// 物理像素矩形（x, y, w, h）：窗口 outer_position/outer_size 与显示器 work_area
/// 的统一表示（同一坐标单位比较，坑 57 配套）
pub(crate) type PhysRect = (i32, i32, i32, i32);

/// 窗口矩形是否完整落在工作区矩形内（物理像素；含左上角、含右下角内边界）
fn rect_fully_inside(win: PhysRect, area: PhysRect) -> bool {
    win.0 >= area.0
        && win.1 >= area.1
        && win.0 + win.2 <= area.0 + area.2
        && win.1 + win.3 <= area.1 + area.3
}

/// 窗口位置校正（纯函数，物理像素统一单位）：窗口矩形完整落在任一显示器工作区
/// 内 → None（保留原位，正常副屏位置不误伤）；否则（完全离屏 / 跨屏越界，常因
/// 换 Dock、拔显示器、被外部工具移动）→ Some(主屏工作区内居中且四边不出界的新
/// 位置；窗口比工作区大时贴左上）。work_areas 为空（显示器枚举失败）→ None 保留
/// 原位不动（宁可维持现状也不瞎挪）；主屏缺失回落列表首个工作区
pub(crate) fn corrected_window_position(
    win: PhysRect,
    work_areas: &[PhysRect],
    primary: Option<PhysRect>,
) -> Option<(i32, i32)> {
    if work_areas.is_empty() {
        return None;
    }
    if work_areas.iter().any(|&a| rect_fully_inside(win, a)) {
        return None;
    }
    let (ax, ay, aw, ah) = primary
        .or_else(|| work_areas.first().copied())
        .unwrap_or((0, 0, 800, 600));
    let x = if win.2 >= aw {
        ax
    } else {
        (ax + (aw - win.2) / 2).clamp(ax, ax + aw - win.2)
    };
    let y = if win.3 >= ah {
        ay
    } else {
        (ay + (ah - win.3) / 2).clamp(ay, ay + ah - win.3)
    };
    Some((x, y))
}

/// 打开/唤起设置窗口的唯一实现（面板按钮 open_settings 命令与托盘菜单共用）：
/// show+set_focus 前先校正位置——窗口完全在任一当前显示器工作区内（含正常副屏）
/// 就保留，否则移回主屏工作区居中（救回离屏窗口，2026-10-29）
pub fn show_settings_window(app: &AppHandle, caller: &str) {
    let Some(window) = app.get_webview_window("settings") else {
        return;
    };
    ensure_window_onscreen(app, &window);
    tracing::info!("window.show+set_focus 调用，caller={caller}");
    let _ = window.show();
    let _ = window.set_focus();
}

fn monitor_work_area(m: &tauri::Monitor) -> PhysRect {
    let wa = m.work_area();
    (
        wa.position.x,
        wa.position.y,
        wa.size.width as i32,
        wa.size.height as i32,
    )
}

/// 位置校正执行：读 outer_position/outer_size 与各显示器 work_area（同为物理像素），
/// 校正用 Position::Physical 直写（单位一致，不走逻辑换算）。读不到位置/尺寸时跳过
/// 校正只记 warn，不阻断 show
fn ensure_window_onscreen(app: &AppHandle, window: &WebviewWindow) {
    let (Ok(pos), Ok(size)) = (window.outer_position(), window.outer_size()) else {
        tracing::warn!("读取窗口位置/尺寸失败，跳过位置校正");
        return;
    };
    let work_areas: Vec<PhysRect> = app
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .map(monitor_work_area)
        .collect();
    let primary = app
        .primary_monitor()
        .ok()
        .flatten()
        .as_ref()
        .map(monitor_work_area);
    let win = (pos.x, pos.y, size.width as i32, size.height as i32);
    if let Some((x, y)) = corrected_window_position(win, &work_areas, primary) {
        let _ = window.set_position(tauri::Position::Physical(PhysicalPosition::new(x, y)));
        tracing::info!("窗口位置无效（离屏/越界，原 {win:?}），已移回主屏工作区 ({x},{y})");
    }
}

/// 打开设置窗口；section 指定定位分区（如 "account-add" 定位到账号添加表单），
/// 经 settings-navigate 事件通知设置页（设置窗自启动常驻，JS 监听始终在线）
#[tauri::command]
pub fn open_settings(app: AppHandle, section: Option<String>) {
    show_settings_window(&app, "commands::open_settings");
    if let Some(section) = section {
        let _ = app.emit("settings-navigate", section);
    }
}

#[tauri::command]
pub fn get_settings() -> AppSettings {
    storage::load_settings().unwrap_or_default().into()
}

/// save_settings 的「先读后写」合并：webview 传来的 AppSettings 不含账号列表，
/// 且 background_image/background_preset 不可信（任意路径可借 join 穿越删/读文件）——
/// accounts 与两个背景字段一律保留磁盘现值，背景今后只许专用命令
/// （set_background_image / clear_background_image / set_background_preset）改。
/// 悬浮球位置三字段（widget_x / widget_y / widget_dock_edge）同理保留磁盘现值：
/// 它们只由拖拽结束命令按真实窗口位置落盘，webview 传来的值一律不可信（防伪造与旧值覆盖）
fn merge_settings_with_disk(settings: AppSettings) -> storage::Settings {
    let current = storage::load_settings().unwrap_or_default();
    storage::Settings {
        accounts: current.accounts,
        background_image: current.background_image,
        background_preset: current.background_preset,
        widget_x: current.widget_x,
        widget_monitor: current.widget_monitor,
        widget_y: current.widget_y,
        widget_dock_edge: current.widget_dock_edge,
        ..settings.into()
    }
}

/// 额外扫描目录的校验/归一（纯函数便于单测）：trim 去空白、滤空行、逐条要求
/// 绝对路径（盘符如 C:\…）或 \\ 开头的 UNC 路径、去重（保序）、上限 MAX_EXTRA_SCAN_DIRS 条；
/// 相对路径返回中文错误（设置页原样展示）。只做字符串层校验，不探活——
/// 不可达目录由扫描侧每轮 std::fs::exists 跳过（见 local_usage::scan_fresh）
fn sanitize_extra_scan_dirs(dirs: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for dir in dirs {
        let dir = dir.trim();
        if dir.is_empty() {
            continue;
        }
        let is_unc = dir.starts_with(r"\\");
        if !is_unc && !std::path::Path::new(dir).is_absolute() {
            return Err(format!(
                "额外扫描目录「{dir}」不是合法路径：须为盘符绝对路径（如 C:\\Users\\me\\.kimi-code）或 \\\\ 开头的 UNC 路径"
            ));
        }
        if !out.iter().any(|d| d == dir) {
            out.push(dir.to_string());
        }
    }
    if out.len() > MAX_EXTRA_SCAN_DIRS {
        return Err(format!("额外扫描目录最多 {MAX_EXTRA_SCAN_DIRS} 条"));
    }
    Ok(out)
}

#[tauri::command]
pub fn save_settings(app: AppHandle, settings: AppSettings) -> Result<(), String> {
    let mut settings: storage::Settings = merge_settings_with_disk(settings);
    // 额外扫描目录校验/归一（相对路径拒绝、去重、上限）：失败中文错误直接抛给设置页
    settings.extra_scan_dirs = sanitize_extra_scan_dirs(&settings.extra_scan_dirs)?;
    let preferences = &mut settings.quota_assistant;
    preferences.accounts.retain(|id, policy| {
        settings.accounts.iter().any(|account| account.id == *id) && *policy != Default::default()
    });
    preferences.quiet = preferences.quiet.filter(|hours| hours.valid());
    // 钳制非法值（与 load_settings 的加载钳制语义一致）
    settings.refresh_interval_min = settings.refresh_interval_min.clamp(
        storage::MIN_REFRESH_INTERVAL_MIN,
        storage::MAX_REFRESH_INTERVAL_MIN,
    );
    settings.warn_threshold_pct = settings.warn_threshold_pct.clamp(1.0, 99.0);
    settings.widget_opacity = storage::clamp_widget_opacity(settings.widget_opacity);
    storage::save_settings(&settings)?;

    // 同步开机自启注册表；与系统状态已一致时不操作，失败只记日志不阻断保存
    let autostart = app.autolaunch();
    match autostart.is_enabled() {
        Ok(enabled) if enabled != settings.autostart => {
            let result = if settings.autostart {
                autostart.enable()
            } else {
                autostart.disable()
            };
            match result {
                Ok(()) => tracing::info!("开机自启已同步: {}", settings.autostart),
                Err(e) => tracing::warn!("同步开机自启失败: {e}"),
            }
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("读取开机自启状态失败: {e}"),
    }

    // 保存成功后重注册全局热键（先全量注销再按新值注册）；
    // 被占用时返回中文错误（此时设置已落盘，仅热键未生效）
    crate::hotkey::apply(&app, settings.hotkey.as_deref())?;

    // 悬浮球开关翻转时建/毁窗口（懒创建懒销毁）；透明度等展示属性由
    // settings-changed 广播给球前端即时应用，这里只管窗口存在性。
    // 必须转阻塞线程：Tauri 同步命令跑主线程，内联建窗会在 IPC 派发内嵌套死锁
    // （2026-10-29 实测 build 永不返回、保存也挂死）；建/销毁统一走该入口
    crate::widget::resume_after_settings(&app);
    // 悬浮球的展示账号/中心口径是后端算进 WidgetState 的（前端拿不到设置原值），
    // 保存后立刻补发一份——否则改了「显示账号/中心数字」要等下一次配额刷新才见效
    crate::widget::emit_widget_state(&app, &app.state::<AppState>().snapshot());

    // 全部生效后广播 settings-changed（payload 为钳制后的完整设置），
    // 前端两窗口监听后即时切换语言等；热键失败走 ? 提前返回，不会广播半成品
    let _ = app.emit("settings-changed", AppSettings::from(settings));
    // 面板正开着时即时重算尺寸并重定位（极简模式开关压矮/恢复窗口，走缓动动画）
    crate::panel::refit_open_panel(&app, true);
    Ok(())
}

/// 设置页录制热键前调用：临时注销所有全局热键，
/// 否则已注册的组合被系统全局拦截，录制输入框收不到按键
#[tauri::command]
pub fn pause_global_hotkey(app: AppHandle) {
    crate::hotkey::pause(&app);
}

/// 录制结束（成功/取消/失焦）调用：按已保存设置重新注册；
/// 恢复失败只记日志——下次保存设置时会再次尝试
#[tauri::command]
pub fn resume_global_hotkey(app: AppHandle) {
    if let Err(e) = crate::hotkey::resume(&app) {
        tracing::warn!("恢复全局热键失败: {e}");
    }
}

// The same file name can refer to new bytes. This pulse belongs only to
// the successful upload event, never to the settings file or later saves.
#[derive(Clone, Serialize)]
struct BackgroundUpload {
    #[serde(flatten)]
    settings: AppSettings,
    background_replaced: bool,
}

/// 保存面板背景图片（base64 静态图）：后端嗅探校验格式与大小后写入配置目录，
/// 成功后广播 settings-changed，面板即时换背景
#[tauri::command]
pub fn set_background_image(app: AppHandle, data_base64: String) -> Result<(), String> {
    kimicodebar::background::set_base64(&data_base64)?;
    let settings = storage::load_settings().unwrap_or_default();
    let _ = app.emit(
        "settings-changed",
        BackgroundUpload {
            settings: AppSettings::from(settings),
            background_replaced: true,
        },
    );
    Ok(())
}

/// 清除面板背景图片并广播 settings-changed（未设置过为空操作）
#[tauri::command]
pub fn clear_background_image(app: AppHandle) -> Result<(), String> {
    kimicodebar::background::clear()?;
    let settings = storage::load_settings().unwrap_or_default();
    let _ = app.emit("settings-changed", AppSettings::from(settings));
    Ok(())
}

/// 选择预设背景（preset 为 None 表示取消预设，切回自定义图/无背景），
/// 后端白名单校验后落盘并广播 settings-changed，面板即时换背景
#[tauri::command]
pub fn set_background_preset(app: AppHandle, preset: Option<String>) -> Result<(), String> {
    kimicodebar::background::set_preset(preset.as_deref())?;
    let settings = storage::load_settings().unwrap_or_default();
    let _ = app.emit("settings-changed", AppSettings::from(settings));
    Ok(())
}

// ---------------------------------------------------------------------------
// 账号管理命令
// ---------------------------------------------------------------------------

/// 账号列表（顺序 = 面板页顺序）
#[tauri::command]
pub fn list_accounts() -> Vec<Account> {
    storage::load_settings().unwrap_or_default().accounts
}

/// 新增账号（全部提供商合计超上限 10 个报错；名称为空默认「账号 N」），返回新建账号。
/// provider 仅识别 "deepseek" / "glm"，其余（含缺省）按 "kimi"
#[tauri::command]
pub fn add_account(
    app: AppHandle,
    name: Option<String>,
    provider: Option<String>,
) -> Result<Account, String> {
    let mut settings = storage::load_settings().unwrap_or_default();
    let account = settings.add_account(name.as_deref(), provider.as_deref().unwrap_or("kimi"))?;
    storage::save_settings(&settings)?;
    tracing::info!(
        "账号已添加: {}（{}，{}）",
        account.name,
        account.id,
        account.provider
    );
    emit_snapshot(&app);
    Ok(account)
}

/// 账号改名（空名 / 不存在报错）
#[tauri::command]
pub fn rename_account(app: AppHandle, account_id: String, name: String) -> Result<(), String> {
    let mut settings = storage::load_settings().unwrap_or_default();
    settings.rename_account(&account_id, &name)?;
    storage::save_settings(&settings)?;
    tracing::info!("账号已改名: {account_id}");
    emit_snapshot(&app);
    Ok(())
}

#[tauri::command]
pub fn reorder_accounts(
    app: AppHandle,
    original: Vec<String>,
    order: Vec<String>,
) -> Result<(), String> {
    let mut settings = storage::load_settings()?;
    if settings.reorder_accounts(&original, &order)? {
        storage::save_settings(&settings)?;
        emit_snapshot(&app);
        let _ = app.emit("settings-changed", AppSettings::from(settings));
    }
    Ok(())
}

/// 账号上移/下移（direction 取符号；越界为无操作）
#[tauri::command]
pub fn move_account(app: AppHandle, account_id: String, direction: i32) -> Result<(), String> {
    let mut settings = storage::load_settings().unwrap_or_default();
    if settings.move_account(&account_id, direction) {
        storage::save_settings(&settings)?;
        emit_snapshot(&app);
    }
    Ok(())
}

/// 删除账号：先改设置落盘，再清该账号全部本地数据（keyring 槽位 / OAuth 文件 /
/// cache / history），内存态同步收敛；最后广播最新面板状态
#[tauri::command]
pub fn delete_account(app: AppHandle, account_id: String) -> Result<(), String> {
    let mut settings = storage::load_settings().unwrap_or_default();
    settings.quota_assistant.accounts.remove(&account_id);
    let Some(removed) = settings.remove_account(&account_id) else {
        return Err("账号不存在".to_string());
    };
    storage::save_settings(&settings)?;
    tracing::info!("账号已删除: {}（{}）", removed.name, removed.id);

    // 该账号若有进行中的设备码登录流程，一并取消
    {
        let state = app.state::<AppState>();
        let mut dl = state.device_login.lock().unwrap();
        if dl.account_id.as_deref() == Some(account_id.as_str()) {
            if let Some(tx) = dl.cancel.take() {
                let _ = tx.send(true);
            }
            dl.state = DeviceLoginState::idle();
            dl.account_id = None;
        }
    }

    let history_result = kimicodebar::local_usage::erase_account_history(&account_id);
    app.state::<AppState>().remove_account_runtime(&account_id);
    kimicodebar::accounts::purge_account_data(&account_id);
    // 进程内的网页 access_token 缓存同样按账号收敛，不留残留
    WEB_ACCESS_CACHE.lock().unwrap().remove(&account_id);
    emit_snapshot(&app);
    history_result
}

/// 切换该账号的登录方式（"api_key" / "oauth"；其他值视为未显式选择）
#[tauri::command]
pub fn set_account_login_method(
    app: AppHandle,
    account_id: String,
    method: Option<String>,
) -> Result<(), String> {
    let method = match method.as_deref() {
        Some("api_key") => Some("api_key".to_string()),
        Some("oauth") => Some("oauth".to_string()),
        _ => None,
    };
    let mut settings = storage::load_settings().unwrap_or_default();
    let Some(account) = settings.accounts.iter_mut().find(|a| a.id == account_id) else {
        return Err("账号不存在".to_string());
    };
    let changed = account.login_method != method;
    account.login_method = method;
    storage::save_settings(&settings)?;
    if changed {
        app.state::<AppState>().invalidate_refresh(&account_id);
    }
    emit_snapshot(&app);
    Ok(())
}

/// GLM 团队套餐参数的归一化与校验（set_account_glm_team 的纯函数核）：
/// trim + 空串归 None；开关开时两 ID 必填；ID 只允许字母数字与 - _（拒绝空白/换行）
fn normalize_glm_team_params(
    team: bool,
    org: Option<String>,
    project: Option<String>,
) -> Result<(Option<String>, Option<String>), String> {
    fn valid_id(id: &str) -> bool {
        !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    }
    let org = org.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let project = project
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if team && (org.is_none() || project.is_none()) {
        return Err("开启团队套餐需同时填写组织 ID 与项目 ID".to_string());
    }
    for id in [&org, &project].into_iter().flatten() {
        if !valid_id(id) {
            return Err("组织/项目 ID 只允许字母、数字与 - _".to_string());
        }
    }
    Ok((org, project))
}

/// 设置 GLM 账号的团队套餐参数（issue #61）：开关 + 组织 ID + 项目 ID。
/// 仅 GLM 账号可调；开关关闭时保留已填 ID（再开不用重填）
#[tauri::command]
pub fn set_account_glm_team(
    app: AppHandle,
    account_id: String,
    team: bool,
    org: Option<String>,
    project: Option<String>,
) -> Result<(), String> {
    let (org, project) = normalize_glm_team_params(team, org, project)?;
    let mut settings = storage::load_settings().unwrap_or_default();
    let Some(account) = settings.accounts.iter_mut().find(|a| a.id == account_id) else {
        return Err("账号不存在".to_string());
    };
    if !account.is_glm() {
        return Err("团队套餐仅 GLM 账号支持".to_string());
    }
    let changed = account.glm_team != team
        || (team && (account.glm_org != org || account.glm_project != project));
    account.glm_team = team;
    account.glm_org = org;
    account.glm_project = project;
    storage::save_settings(&settings)?;
    if changed {
        app.state::<AppState>().invalidate_refresh(&account_id);
    }
    emit_snapshot(&app);
    Ok(())
}

// ---------------------------------------------------------------------------
// 凭证命令（全部按账号 id 定位槽位/文件）
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn set_api_key(app: AppHandle, account_id: String, key: String) -> Result<(), String> {
    let settings = storage::load_settings().unwrap_or_default();
    let Some(account) = settings.account(&account_id) else {
        return Err("账号不存在".to_string());
    };
    // 按提供商校验：DeepSeek 只查 sk- 前缀，GLM 无固定前缀只查非空，Kimi 保持 sk-kimi-（GOAL 拍板）
    let key = if account.is_deepseek() {
        validate_deepseek_api_key(&key)?
    } else if account.is_glm() {
        validate_glm_api_key(&key)?
    } else {
        validate_api_key(&key)?
    };
    creds::save_api_key(&account_id, key).map_err(|e| e.to_string())?;
    if account.login_method.as_deref() != Some("oauth") {
        app.state::<AppState>().invalidate_refresh(&account_id);
    }
    // 只记"已配置"，严禁记录 Key 本身
    tracing::info!("API Key 已配置（账号 {account_id}）");
    Ok(())
}

#[tauri::command]
pub fn clear_api_key(app: AppHandle, account_id: String) -> Result<(), String> {
    creds::clear_api_key(&account_id).map_err(|e| e.to_string())?;
    tracing::info!("API Key 已清除（账号 {account_id}）");
    let state = app.state::<AppState>();
    let panel = {
        let mut inner = state.inner.lock().unwrap();
        let panel = PanelUpdate::capture(&mut inner, true);
        // Clearing an unused key must not discard a live OAuth result.
        if panel.accounts.iter().any(|a| {
            a.account.id == account_id && a.account.login_method.as_deref() != Some("oauth")
        }) {
            inner.invalidate_refresh(&account_id);
        }
        panel
    };
    broadcast_snapshot(&app, &panel);
    Ok(())
}

/// 该账号的凭证配置状态（脱敏 Key + 各方式是否已配置）
#[tauri::command]
pub fn get_credential_status(account_id: String) -> CredentialStatus {
    let settings = storage::load_settings().unwrap_or_default();
    let api_key = creds::load_api_key(&account_id).ok().flatten();
    let extra_keys = creds::load_api_key_extra(&account_id).unwrap_or_default();
    CredentialStatus {
        login_method: settings
            .account(&account_id)
            .and_then(|a| a.login_method.clone()),
        api_key_configured: api_key.is_some(),
        api_key_masked: api_key.as_deref().map(mask_api_key),
        // 按登记顺序脱敏（额外 key 只参与本地消耗归属，绝不出网）
        api_key_extra_masked: extra_keys.iter().map(|k| mask_api_key(k)).collect(),
        oauth_configured: matches!(oauth::load_credentials(&account_id), Ok(Some(_))),
        web_token_configured: web_token_configured(&account_id),
    }
}

/// 每账号额外 API Key（本地消耗归属用）的登记上限
const MAX_EXTRA_API_KEYS: usize = 5;

/// 给该账号登记一把额外 API Key（同一账号在不同工具挂的多把 key 汇总归属到同一桶；
/// 额外 key 只参与本地消耗归属，不参与任何网络请求）。
/// 按该账号 provider 复用主 key 同款格式校验；拒绝与主 key / 已有额外 key 重复；
/// 超上限报错
#[tauri::command]
pub fn add_account_extra_key(account_id: String, key: String) -> Result<(), String> {
    let settings = storage::load_settings().unwrap_or_default();
    let Some(account) = settings.account(&account_id) else {
        return Err("账号不存在".to_string());
    };
    // 与 set_api_key 同一套按提供商校验
    let key = if account.is_deepseek() {
        validate_deepseek_api_key(&key)?
    } else if account.is_glm() {
        validate_glm_api_key(&key)?
    } else {
        validate_api_key(&key)?
    };
    if creds::load_api_key(&account_id)
        .map_err(|e| e.to_string())?
        .as_deref()
        == Some(key)
    {
        return Err("该 Key 已配置为主 API Key，无需重复登记".to_string());
    }
    let mut extras = creds::load_api_key_extra(&account_id).map_err(|e| e.to_string())?;
    if extras.iter().any(|k| k == key) {
        return Err("该 Key 已在额外 Key 列表中".to_string());
    }
    if extras.len() >= MAX_EXTRA_API_KEYS {
        return Err(format!("每个账号最多登记 {MAX_EXTRA_API_KEYS} 把额外 Key"));
    }
    extras.push(key.to_string());
    creds::save_api_key_extra(&account_id, &extras).map_err(|e| e.to_string())?;
    // 只记"已登记"，严禁记录 Key 本身
    tracing::info!(
        "额外 API Key 已登记（账号 {account_id}，共 {} 把）",
        extras.len()
    );
    Ok(())
}

/// 移除该账号的一把额外 API Key：参数为脱敏串（UI 只持有脱敏串），
/// 对每把额外 key 重算 mask 后移除第一个精确匹配；无匹配报错
#[tauri::command]
pub fn remove_account_extra_key(account_id: String, masked: String) -> Result<(), String> {
    let mut extras = creds::load_api_key_extra(&account_id).map_err(|e| e.to_string())?;
    let Some(idx) = extras.iter().position(|k| mask_api_key(k) == masked.trim()) else {
        return Err("未找到该额外 Key（可能已被移除）".to_string());
    };
    extras.remove(idx);
    creds::save_api_key_extra(&account_id, &extras).map_err(|e| e.to_string())?;
    // 只记剩余数量，严禁记录 Key 本身（脱敏串也不记）
    tracing::info!(
        "额外 API Key 已移除（账号 {account_id}，剩余 {} 把）",
        extras.len()
    );
    Ok(())
}

/// 保存该账号的网页 token（月度总量用）：接受新体系 refresh_token 或旧体系 kimi-auth。
/// 先规范化，再真实调接口校验；通过后存凭据管理器并触发一次刷新，让月度数据立刻上面板。
///
/// 校验策略（新旧兼容）：
/// - 输入形如 refresh_token → 先调 RefreshToken 续期（拿 access_token 验证有效性），
///   成功后落盘 refresh_token 并用 access_token 拉一次月度；
/// - 输入是旧体系 kimi-auth（JWT 未过期仍可作 Bearer 用）→ 直接调 GetSubscriptionStats 校验。
#[tauri::command]
pub async fn set_web_token(
    app: AppHandle,
    account_id: String,
    token: String,
) -> Result<MonthlyInfo, String> {
    let token = web::normalize_web_token(&token)?;

    // 优先按新体系处理：refresh_token 续期成功 → 存 refresh_token + 拉月度
    match web::refresh_access_token(&token).await {
        Ok(session) => {
            creds::save_web_refresh_token(&account_id, &session.refresh_token)
                .map_err(|e| e.to_string())?;
            // 预热该账号的 access_token 缓存，避免随后的 do_refresh 再续一次
            let exp = web::jwt_exp_secs(&session.access_token)
                .unwrap_or(now_unix() + WEB_ACCESS_TOKEN_TTL_SECS);
            WEB_ACCESS_CACHE
                .lock()
                .unwrap()
                .insert(account_id.clone(), (session.access_token.clone(), exp));
            // 只记"已配置"，严禁记录 token 本身
            tracing::info!("网页 refresh_token 已配置（账号 {account_id}）");
            let info = web::fetch_subscription_stats(&session.access_token)
                .await
                .map_err(|e| web_error_message(&e))?;
            do_refresh(&app).await;
            Ok(info)
        }
        // 续期 401/403：可能是旧体系 kimi-auth（JWT 未过期仍可作 Bearer 用），回退直接校验
        Err(WebError::Unauthorized) => match web::fetch_subscription_stats(&token).await {
            Ok(info) => {
                creds::save_web_token(&account_id, &token).map_err(|e| e.to_string())?;
                tracing::info!("网页 kimi-auth token 已配置（账号 {account_id}）");
                do_refresh(&app).await;
                Ok(info)
            }
            Err(WebError::Unauthorized) => {
                Err("网页登录态无效或已过期，请复制最新的 refresh_token 值".to_string())
            }
            Err(e) => Err(web_error_message(&e)),
        },
        // 续期网络/响应异常：此刻无法验证 token 有效性，直接报错（不回退误判 kimi-auth）
        Err(WebError::Http(_)) => Err("网络错误，校验失败".to_string()),
        Err(WebError::Refresh(msg)) => Err(format!("续期失败：{msg}")),
        // Parse 理论不可达（refresh_access_token 不返回 Parse），按续期失败文案兜底
        Err(WebError::Parse(_)) => Err("续期响应解析失败，请重新复制 refresh_token".to_string()),
    }
}

/// 清除网页凭证与月度展示的生产主体（clear_web_token 调用，测试直接驱动）：
/// 新旧网页令牌、进程内访问缓存、月度内存三态与缓存文件。
/// 执行前先取得 refresh_lock 与在途刷新串行——代次只挡旧月度结果回填，
/// 挡不住在途续期的凭证写回（save_web_refresh_token / WEB_ACCESS_CACHE），
/// 必须让清除排在整轮刷新（含续期落盘）之后（2026-11-23 竞态补修）。
/// 锁顺序 refresh_lock → inner，与 do_refresh 一致。
async fn clear_web_credentials_and_monthly(
    state: &AppState,
    account_id: &str,
) -> Result<(), String> {
    // 先取得 refresh_lock：在途刷新的续期、轮换落盘、访问缓存写入与旧结果应用
    // 全部完成后清除才执行，凭证不会被旧操作反向写回（锁内不再调 do_refresh）
    let _permit = state.refresh_lock.lock().await;
    creds::clear_web_token(account_id).map_err(|e| e.to_string())?;
    creds::clear_web_refresh_token(account_id).map_err(|e| e.to_string())?;
    WEB_ACCESS_CACHE.lock().unwrap().remove(account_id);
    // 月度数据/过期提示/缓存主动清除（刷新的 NoToken 结局已不再代劳）
    state.clear_monthly_state(account_id);
    tracing::info!("网页 token 已清除（账号 {account_id}）");
    Ok(())
}

/// 清除该账号的网页 token（新旧体系都清）、月度展示与缓存，并触发一次刷新
#[tauri::command]
pub async fn clear_web_token(app: AppHandle, account_id: String) -> Result<(), String> {
    // 生产方法内部取得并释放 refresh_lock 后才触发刷新（严禁持锁调 do_refresh：
    // 它会再次获取同一把锁自我死锁）
    clear_web_credentials_and_monthly(&app.state::<AppState>(), &account_id).await?;
    do_refresh(&app).await;
    Ok(())
}

/// 把 WebError 翻译为面向用户的中文文案（与 set_web_token 的返回语义一致）
fn web_error_message(e: &WebError) -> String {
    match e {
        WebError::Unauthorized => {
            "网页登录态无效或已过期，请重新复制 refresh_token 的值".to_string()
        }
        WebError::Http(_) => "网络错误，校验失败".to_string(),
        WebError::Parse(msg) | WebError::Refresh(msg) => msg.clone(),
    }
}

/// 发起设备码登录（绑定指定账号）：先取设备授权码，立即返回 waiting 状态；
/// 后台任务轮询 token，结果经 device-login-updated 事件推送。
/// 交互式弹窗流程，同一时间只跑一个（新发起的会顶替旧流程）
#[tauri::command]
pub async fn start_device_login(app: AppHandle, account_id: String) -> DeviceLoginState {
    if storage::load_settings()
        .unwrap_or_default()
        .account(&account_id)
        .is_none()
    {
        return DeviceLoginState::error("账号不存在".to_string());
    }
    let info = match oauth::start_device_auth().await {
        Ok(info) => info,
        Err(e) => {
            tracing::warn!("设备码登录发起失败: {e}");
            return DeviceLoginState::error(e.to_string());
        }
    };
    tracing::info!("设备码登录已发起（账号 {account_id}），等待用户授权");

    let waiting = DeviceLoginState::waiting(&info);
    let (tx, rx) = watch::channel(false);
    {
        let state = app.state::<AppState>();
        let mut dl = state.device_login.lock().unwrap();
        // 已有登录任务在跑：先发取消信号再顶替（旧任务收尾时发现 sender 已换，
        // 不会覆盖新状态，也不会多发事件）
        if let Some(old) = dl.cancel.take() {
            let _ = old.send(true);
        }
        dl.state = waiting.clone();
        dl.cancel = Some(tx.clone());
        dl.account_id = Some(account_id.clone());
    }

    let app_task = app.clone();
    tauri::async_runtime::spawn(async move {
        run_device_login(app_task, info, rx, tx).await;
    });

    waiting
}

#[tauri::command]
pub fn cancel_device_login(app: AppHandle) {
    {
        let state = app.state::<AppState>();
        let mut dl = state.device_login.lock().unwrap();
        if let Some(tx) = dl.cancel.take() {
            // 通知后台轮询任务退出；任务侧发现 sender 已被取走，不会再发事件
            let _ = tx.send(true);
        }
        dl.state = DeviceLoginState::idle();
        dl.account_id = None;
    }
    let _ = app.emit("device-login-updated", DeviceLoginState::idle());
}

#[tauri::command]
pub fn oauth_logout(app: AppHandle, account_id: String) {
    if let Err(e) = oauth::clear_credentials(&account_id) {
        tracing::warn!("清除 OAuth 凭证失败: {e}");
    } else {
        tracing::info!("OAuth 凭证已清除（账号 {account_id}）");
    }
    // 该账号以 oauth 登录：回退为未显式选择（自动优先 api_key）
    let mut settings = storage::load_settings().unwrap_or_default();
    if let Some(account) = settings.accounts.iter_mut().find(|a| a.id == account_id) {
        if account.login_method.as_deref() != Some("api_key") {
            app.state::<AppState>().invalidate_refresh(&account_id);
        }
        if account.login_method.as_deref() == Some("oauth") {
            account.login_method = None;
            if let Err(e) = storage::save_settings(&settings) {
                tracing::warn!("保存登录方式失败: {e}");
            }
        }
    }
    // 让该页回到无凭证态（手动组状态发事件）
    emit_snapshot(&app);
}

/// 打开日志目录（确保存在后用系统文件管理器定位）
#[tauri::command]
pub fn open_log_dir(app: AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let dir = crate::logging::log_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建日志目录失败: {e}"))?;
    app.opener()
        .reveal_item_in_dir(&dir)
        .map_err(|e| format!("打开日志目录失败: {e}"))?;
    tracing::info!("已打开日志目录");
    Ok(())
}

/// 导出诊断报告到配置目录并定位文件，返回诊断文件路径
#[tauri::command]
pub fn export_diagnostics(app: AppHandle) -> Result<String, String> {
    use tauri_plugin_opener::OpenerExt;
    let state = app.state::<AppState>();
    let path = crate::diagnostics::export(&state.snapshot(), state.raw_responses())?;
    // 文件已写好；定位失败只记日志，不影响返回路径
    if let Err(e) = app.opener().reveal_item_in_dir(&path) {
        tracing::warn!("定位诊断文件失败: {e}");
    }
    tracing::info!("诊断报告已导出: {}", path.display());
    Ok(path.to_string_lossy().to_string())
}

/// 导出用量报告：各账号 history-<id>.json 采样点写为 CSV（附原文）到
/// {config_dir}/exports/，用系统文件管理器定位目录，返回目录路径
#[tauri::command]
pub fn export_usage_report(app: AppHandle) -> Result<String, String> {
    use tauri_plugin_opener::OpenerExt;
    let dir = kimicodebar::local_usage::export_usage_report()?;
    // 目录已写好；定位失败只记日志，不影响返回路径
    if let Err(e) = app.opener().reveal_item_in_dir(&dir) {
        tracing::warn!("定位导出目录失败: {e}");
    }
    tracing::info!("用量报告已导出: {}", dir.display());
    Ok(dir.to_string_lossy().to_string())
}

// ---------------------------------------------------------------------------
// 以下为内部实现
// ---------------------------------------------------------------------------

/// 把当前内存态广播给前端（账号/凭证变更后调用，面板页即时收敛）
fn emit_snapshot(app: &AppHandle) {
    let panel = app.state::<AppState>().panel_update(true);
    broadcast_snapshot(app, &panel);
}

fn broadcast_snapshot(app: &AppHandle, panel: &PanelUpdate) {
    let _ = app.emit("quota-updated", panel);
    // 悬浮球展示数据同步（账号增删改名后球上的账号名/数据跟着收敛）
    crate::widget::emit_widget_state(app, panel);
}

/// Kimi Code API Key 前缀（与开放平台 sk- 不通用）
const API_KEY_PREFIX: &str = "sk-kimi-";
/// Key 校验失败时返回给前端的文案
const INVALID_API_KEY_MESSAGE: &str =
    "无效 Key：Kimi Code API Key 以 sk-kimi- 开头（与开放平台 sk- 不通用），请到 kimi.com/code/console 获取";
/// DeepSeek 开放平台 API Key 前缀
const DEEPSEEK_API_KEY_PREFIX: &str = "sk-";
/// DeepSeek Key 校验失败时返回给前端的文案
const INVALID_DEEPSEEK_API_KEY_MESSAGE: &str =
    "无效 Key：DeepSeek API Key 以 sk- 开头，请到 platform.deepseek.com/api_keys 获取";
/// GLM Key 校验失败时返回给前端的文案（GLM Key 无固定前缀，只拦空白输入）
const INVALID_GLM_API_KEY_MESSAGE: &str =
    "无效 Key：GLM API Key 不能为空，请到 bigmodel.cn 用户中心获取";

/// trim 后校验前缀，返回可用的 Key 切片
fn validate_api_key(key: &str) -> Result<&str, String> {
    let key = key.trim();
    if key.starts_with(API_KEY_PREFIX) {
        Ok(key)
    } else {
        Err(INVALID_API_KEY_MESSAGE.to_string())
    }
}

/// DeepSeek Key：trim 后只查 sk- 前缀（GOAL 拍板），返回可用的 Key 切片
fn validate_deepseek_api_key(key: &str) -> Result<&str, String> {
    let key = key.trim();
    if key.starts_with(DEEPSEEK_API_KEY_PREFIX) {
        Ok(key)
    } else {
        Err(INVALID_DEEPSEEK_API_KEY_MESSAGE.to_string())
    }
}

/// GLM Key：无固定前缀（线上为 id.secret 点分两段），trim 后非空即可（GOAL 拍板），
/// 返回可用的 Key 切片
fn validate_glm_api_key(key: &str) -> Result<&str, String> {
    let key = key.trim();
    if key.is_empty() {
        Err(INVALID_GLM_API_KEY_MESSAGE.to_string())
    } else {
        Ok(key)
    }
}

/// API Key 脱敏：长度 > 12 显示 前 8 字符 + "…" + 后 4 字符，否则全显
fn mask_api_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() > 12 {
        let prefix: String = chars[..8].iter().collect();
        let suffix: String = chars[chars.len() - 4..].iter().collect();
        format!("{prefix}…{suffix}")
    } else {
        key.to_string()
    }
}

/// 设备码登录后台任务：轮询 token 与取消信号竞争，收尾经 device-login-updated 推送。
/// cancel_tx 用于判断自己是否仍是"当前"登录流程（被顶替/取消时不覆盖新状态）。
async fn run_device_login(
    app: AppHandle,
    info: oauth::DeviceAuthInfo,
    mut cancel_rx: watch::Receiver<bool>,
    cancel_tx: watch::Sender<bool>,
) {
    let outcome = tokio::select! {
        result = oauth::poll_device_token(&info) => match result {
            Ok(credentials) => {
                // 取本流程绑定的账号：丢失（被顶替）时不落盘
                let account_id = {
                    let state = app.state::<AppState>();
                    let dl = state.device_login.lock().unwrap();
                    dl.account_id.clone()
                };
                match account_id {
                    Some(account_id) => match oauth::save_credentials(&account_id, &credentials) {
                        Ok(()) => {
                            app.state::<AppState>().invalidate_refresh(&account_id);
                            // 该账号登录方式切到 oauth 并落盘，数据链路随即生效
                            let mut settings = storage::load_settings().unwrap_or_default();
                            if let Some(account) =
                                settings.accounts.iter_mut().find(|a| a.id == account_id)
                            {
                                account.login_method = Some("oauth".to_string());
                                if let Err(e) = storage::save_settings(&settings) {
                                    tracing::warn!("保存登录方式失败: {e}");
                                }
                            }
                            DeviceLoginState::success()
                        }
                        Err(e) => DeviceLoginState::error(format!("保存凭证失败: {e}")),
                    },
                    None => DeviceLoginState::idle(),
                }
            }
            // Expired / Denied / Api / Http：文案直接取自 OAuthError 的 Display
            Err(e) => DeviceLoginState::error(e.to_string()),
        },
        _ = cancel_rx.changed() => DeviceLoginState::idle(),
    };

    // 设备码登录结果（成功/失败/取消），不记任何 token
    match outcome.status.as_str() {
        "success" => tracing::info!("设备码登录成功"),
        "error" => tracing::warn!(
            "设备码登录失败: {}",
            outcome.error.as_deref().unwrap_or("未知错误")
        ),
        _ => tracing::info!("设备码登录已取消"),
    }

    // 只有仍是当前登录流程才更新状态并发事件：
    // 取消（sender 已取走）或被新流程顶替（sender 已换）时静默退出
    let is_current = {
        let state = app.state::<AppState>();
        let mut dl = state.device_login.lock().unwrap();
        if dl
            .cancel
            .as_ref()
            .is_some_and(|tx| cancel_tx.same_channel(tx))
        {
            dl.cancel = None;
            dl.state = outcome.clone();
            if outcome.status != "waiting" {
                dl.account_id = None;
            }
            true
        } else {
            false
        }
    };
    if !is_current {
        return;
    }
    let _ = app.emit("device-login-updated", &outcome);

    // 授权成功：后台刷一次面板，让配额立刻用新凭证展示
    if outcome.status == "success" {
        let app_refresh = app.clone();
        tauri::async_runtime::spawn(async move {
            do_refresh(&app_refresh).await;
        });
    }
}

/// 月度过期提示文案（刷新迁移与启动预热恢复共用同一来源）
const MONTHLY_EXPIRED_MESSAGE: &str = "网页登录态已过期，请到设置页更新";

/// 月度状态迁移（纯函数便于单测）：给定当前 (数据, 错误提示, 过期标记) 与本次刷新
/// 结局，返回迁移后的新三元组。
///
/// - Success：新数据替换旧数据，清错误与过期标记
/// - Unauthorized / Failed：保留旧数据，写对应错误；Unauthorized 额外置过期标记
///   （标记随缓存落盘、重启预热恢复，直到重新授权成功才清除）
/// - NoToken：见分支内注释
fn apply_monthly_outcome(
    monthly: Option<MonthlyInfo>,
    monthly_error: Option<String>,
    monthly_expired: bool,
    outcome: MonthlyOutcome,
) -> (Option<MonthlyInfo>, Option<String>, bool) {
    match outcome {
        // 无网页凭证不改变月度状态：从未配置的账号初始态本就为空；
        // refresh_token 失效被自动清除后的无凭证刷新必须保留旧数据与过期提示
        // （曾在此无条件清空，导致月度卡过期后静默消失，2026-11-23 修）。
        // 主动清除走 clear_web_token → AppState::clear_monthly_state，不经此路径
        MonthlyOutcome::NoToken => (monthly, monthly_error, monthly_expired),
        MonthlyOutcome::Success(info) => (Some(info), None, false),
        MonthlyOutcome::Unauthorized => (monthly, Some(MONTHLY_EXPIRED_MESSAGE.to_string()), true),
        MonthlyOutcome::Failed(_) => (
            monthly,
            Some("月度数据刷新失败".to_string()),
            monthly_expired,
        ),
    }
}

/// 应用月度结局到运行时快照（刷新的应用阶段调用），返回缓存落盘的触发
/// 标志 `(monthly_success, monthly_expired_entered)`——只有实际生效的结果才能
/// 作为落盘条件。`recorded_epoch` 是发起月度请求前记录的代次（见 refresh.rs）。
/// 成功时间与错误类别随三态一起迁移：过时的结果走不到这里，不得改写它们
fn apply_monthly_checked(
    runtime: &mut AccountRuntime,
    recorded_epoch: u64,
    outcome: MonthlyOutcome,
    now: i64,
) -> (bool, bool) {
    // 代次闸门：发起月度请求后发生过主动清除（clear_monthly_state 已递增代次
    // 并清空三态）→ 整单旧结果丢弃——不迁移状态、不产生任何落盘触发条件
    if runtime.monthly_epoch != recorded_epoch {
        return (false, false);
    }
    let success = matches!(outcome, MonthlyOutcome::Success(..));
    let expired_entered = matches!(outcome, MonthlyOutcome::Unauthorized);
    runtime.monthly_error_category = outcome.error_category();
    if success {
        runtime.monthly_fetched_at = Some(now);
    }
    let (monthly, monthly_error, monthly_expired) = apply_monthly_outcome(
        runtime.monthly.take(),
        runtime.monthly_error.take(),
        runtime.monthly_expired,
        outcome,
    );
    runtime.monthly = monthly;
    runtime.monthly_error = monthly_error;
    runtime.monthly_expired = monthly_expired;
    (success, expired_entered)
}

/// 由内存态 + 当前设置/凭证组装 PanelState
fn assemble_panel_state(inner: &Inner) -> PanelState {
    let settings = storage::load_settings().unwrap_or_default();
    assemble_panel_state_with(inner, &settings, &has_any_credential)
}

/// 组装实现（设置与凭证查询入参化，纯函数便于单测）：
/// 按 settings.accounts 顺序逐账号取运行时快照；低额判定要求该账号最近一次
/// 刷新成功（error 为空）——拉取失败/凭证无效的账号不算低额（GOAL 拍板）。
/// DeepSeek 账号改按明确不可用状态或有效人民币余额低于人民币告警线判定；GLM 账号走 Kimi 同款
/// 配额判定（映射后的 KimiQuota 剩余百分比 < warn_threshold_pct），Kimi 判定逻辑不变。
fn assemble_panel_state_with(
    inner: &Inner,
    settings: &storage::Settings,
    has_credential: &dyn Fn(&str) -> bool,
) -> PanelState {
    let now = now_unix();
    let freshness = i64::from(settings.refresh_interval_min) * 60 + 60;
    let threshold = settings.warn_threshold_pct;
    let deepseek_threshold = settings.deepseek_warn_threshold;
    let accounts = settings
        .accounts
        .iter()
        .map(|account| {
            let runtime = inner.accounts.get(&account.id);
            let (mut quota, fetched_at) = match runtime.and_then(|rt| rt.last_quota.as_ref()) {
                // 空占位不算配额（DeepSeek 账号缓存预热的产物），否则"更新时间"
                // 会锁死在预热值而不跟随余额刷新；占位组装后也不外露
                Some((quota, fetched_at)) if !quota_is_placeholder(quota) => {
                    (Some(quota.clone()), Some(*fetched_at))
                }
                // 无配额时取余额时间（DeepSeek 账号的"上次成功刷新"）
                _ => (
                    None,
                    runtime.and_then(|rt| rt.last_balance.as_ref().map(|(_, t)| *t)),
                ),
            };
            let error = runtime.and_then(|rt| rt.error.clone());
            // Error snapshots already pause assistant decisions and can keep the legacy IPC shape.
            let glm_window_trust = (account.is_glm() && error.is_none())
                .then(|| runtime.map(|rt| rt.glm_window_trust).unwrap_or_default());
            let kimi = !account.is_glm() && !account.is_deepseek();
            if let Some(q) = &mut quota {
                if kimi {
                    q.apply_kimi_plan();
                }
                // Expose exactly one monthly value at AccountPanel.monthly.
                q.usage_monthly = None;
            }
            quota = quota.filter(|q| {
                !quota_is_placeholder(q)
                    || q.business
                    || q.membership_level.is_some()
                    || q.booster.is_some()
            });
            let month = runtime
                .filter(|_| kimi)
                .map(|rt| quota_view::MonthlyView::select(rt, now, freshness))
                .unwrap_or_default();
            // A successful Code response can have no short window. Only its own
            // timestamp may satisfy the polling guard, never the separate web clock.
            let fetched_at = fetched_at.or_else(|| {
                runtime
                    .filter(|rt| month.live && rt.quota_fetch == QuotaFetchStatus::Live)
                    .and_then(|rt| rt.last_quota.as_ref().map(|(_, at)| *at))
            });
            let monthly_error = runtime
                .filter(|rt| kimi && !rt.last_quota.as_ref().is_some_and(|(q, _)| q.business))
                .and_then(|rt| rt.monthly_error.clone());
            let deepseek_balance = runtime
                .and_then(|rt| rt.last_balance.clone())
                .map(|(b, _)| b);
            let low_warning = if account.is_deepseek() {
                error.is_none()
                    && deepseek_balance
                        .as_ref()
                        .is_some_and(|b| deepseek_needs_low_warning(b, deepseek_threshold))
            } else {
                error.is_none()
                    && (quota.as_ref().is_some_and(|q| match glm_window_trust {
                        Some((five, week)) => {
                            (five
                                && q.five_hour
                                    .as_ref()
                                    .is_some_and(|d| d.percent_remaining < threshold))
                                || (week
                                    && q.weekly
                                        .as_ref()
                                        .is_some_and(|d| d.percent_remaining < threshold))
                        }
                        None => needs_low_warning(q, threshold),
                    }) || (month.live
                        && month
                            .info
                            .as_ref()
                            .is_some_and(|m| monthly_needs_low_warning(m.total_pct, threshold))))
            };
            let preferences = &settings.quota_assistant;
            let risk_enabled = preferences
                .accounts
                .get(&account.id)
                .copied()
                .unwrap_or_default()
                .allows(
                    preferences.defaults,
                    kimicodebar::quota_assistant::notifications::Event::Risk,
                    false,
                );
            let mut estimates = Vec::new();
            if error.is_none() && (preferences.analysis || risk_enabled) {
                if let (Some(rt), Some(q)) = (runtime, quota.as_ref()) {
                    estimates = quota_view::quota_estimates(
                        rt,
                        q,
                        glm_window_trust.unwrap_or((true, true)),
                        now,
                        freshness,
                    );
                }
                estimates.extend(month.budget(now, freshness));
            }
            AccountPanel {
                glm_window_trust,
                estimates,
                recovered_at: runtime.and_then(|rt| rt.recovered_at),
                monthly_sampled_at: month.sampled_at,
                monthly_live: month.live,
                monthly_from_quota: month.from_quota,
                monthly_conflict: month.conflict,
                account: account.clone(),
                credential: has_credential(&account.id),
                quota,
                fetched_at,
                error,
                quota_fetch: runtime.map(|rt| rt.quota_fetch).unwrap_or_default(),
                low_warning,
                monthly: month.info,
                monthly_error,
                deepseek_balance,
            }
        })
        .collect();
    PanelState {
        loading: inner.loading,
        accounts,
    }
}

/// 托盘变红判定：任一账号低额（低额本身已排除刷新失败的账号）
pub(crate) fn any_low_warning(panel: &PanelState) -> bool {
    panel.accounts.iter().any(|a| a.low_warning)
}

/// 空配额占位判定：weekly / five_hour / total 全 None 即占位。
/// `CachedQuota.quota` 非 Option，DeepSeek 账号无配额时以 `KimiQuota::default()`
/// 落盘占位，缓存预热后与真配额在类型上无法区分，取时间链路须显式跳过
fn quota_is_placeholder(quota: &KimiQuota) -> bool {
    quota.weekly.is_none()
        && quota.five_hour.is_none()
        && quota.total.is_none()
        && quota.usage_monthly.is_none()
}

/// 该账号配额中最差（最低）的剩余百分比：weekly / five_hour / total 三者最小
fn worst_window_pct(quota: &KimiQuota) -> Option<f64> {
    [
        quota.weekly.as_ref().map(|d| d.percent_remaining),
        quota.five_hour.as_ref().map(|d| d.percent_remaining),
        quota.total.as_ref().map(|t| t.percent_remaining),
    ]
    .into_iter()
    .flatten()
    .reduce(f64::min)
}

impl AccountPanel {
    pub(crate) fn quota_summary(&self, lang: i18n::Lang) -> String {
        let mut parts = Vec::new();
        if let Some(quota) = &self.quota {
            let base = i18n::quota_summary(lang, quota);
            if !base.is_empty() {
                parts.push(base);
            }
            if let Some(total) = &quota.total {
                let label = match lang {
                    i18n::Lang::Zh => "总额剩余",
                    i18n::Lang::En => "Total left",
                };
                parts.push(format!("{label} {:.0}%", total.percent_remaining));
            }
        }
        if let Some(monthly) = self.active_monthly() {
            let label = match lang {
                i18n::Lang::Zh => "月剩余",
                i18n::Lang::En => "Monthly left",
            };
            parts.push(format!("{label} {:.1}%", 100.0 - monthly.total_pct));
        }
        parts.join(" · ")
    }
}

/// 托盘 tooltip 的附加行：最差账号（剩余百分比最低、且最近刷新成功）的摘要，
/// 如 "\n7天剩余 87% · 5h剩余 36%"；多账号时前缀账号名（"\n账号 1 · 7天剩余 8%"）。
/// DeepSeek 账号以总余额参与"最差"比较（余额不可用记 0，与百分比同向即越小越差，
/// 仅是挑展示对象的启发式），摘要如 "\nDeepSeek 人民币余额 ¥3.20"。
/// 全部账号无可用数据时为 None
pub(crate) fn worst_account_tooltip(panel: &PanelState, lang: i18n::Lang) -> Option<String> {
    let (account, summary) = panel
        .accounts
        .iter()
        .filter(|a| a.error.is_none())
        .filter_map(|a| {
            if a.account.is_deepseek() {
                let balance = a.deepseek_balance.as_ref()?;
                let severity =
                    if balance.availability_reported == Some(true) && !balance.is_available {
                        0.0
                    } else {
                        kimicodebar::deepseek::models::valid_cny_amount(balance).unwrap_or(f64::MAX)
                    };
                Some((a, severity, i18n::deepseek_summary(lang, balance)))
            } else {
                let pct = a
                    .quota
                    .as_ref()
                    .and_then(worst_window_pct)
                    .into_iter()
                    .chain(a.active_monthly().map(|m| 100.0 - m.total_pct))
                    .reduce(f64::min)?;
                Some((a, pct, a.quota_summary(lang)))
            }
        })
        .min_by(|x, y| x.1.partial_cmp(&y.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(a, _, summary)| (a, summary))?;
    if summary.is_empty() {
        return None;
    }
    if panel.accounts.len() > 1 {
        Some(format!("\n{} · {}", account.account.name, summary))
    } else {
        Some(format!("\n{summary}"))
    }
}

/// 该账号是否已配置任一凭证（API Key 或 OAuth 本地凭证）
fn has_any_credential(account_id: &str) -> bool {
    if matches!(creds::load_api_key(account_id), Ok(Some(_))) {
        return true;
    }
    matches!(oauth::load_credentials(account_id), Ok(Some(_)))
}

fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use kimicodebar::quota::{QuotaDetail, TotalQuotaInfo};
    use kimicodebar::storage::CachedQuota;

    use super::refresh::{web_cache_fresh, web_cache_stale};
    use super::*;

    // ---- API Key 校验 ----

    #[test]
    fn validate_api_key_accepts_kimi_prefix() {
        assert_eq!(
            validate_api_key("sk-kimi-abc123").unwrap(),
            "sk-kimi-abc123"
        );
    }

    #[test]
    fn validate_api_key_trims_surrounding_whitespace() {
        assert_eq!(
            validate_api_key("  sk-kimi-abc123 \n").unwrap(),
            "sk-kimi-abc123"
        );
    }

    #[test]
    fn validate_api_key_rejects_open_platform_key() {
        // 开放平台 sk- 开头的 Key 与 Kimi Code 不通用
        let err = validate_api_key("sk-abcdef123456").unwrap_err();
        assert_eq!(err, INVALID_API_KEY_MESSAGE);
    }

    #[test]
    fn validate_api_key_rejects_empty_or_blank() {
        assert!(validate_api_key("").is_err());
        assert!(validate_api_key("   ").is_err());
    }

    // ---- API Key 脱敏 ----

    #[test]
    fn mask_api_key_long_key_shows_head_and_tail() {
        // 长度 > 12：前 8 + "…" + 后 4
        assert_eq!(mask_api_key("sk-kimi-abcdefgh1234"), "sk-kimi-…1234");
    }

    #[test]
    fn mask_api_key_exactly_12_chars_fully_shown() {
        assert_eq!(mask_api_key("sk-kimi-ab12"), "sk-kimi-ab12");
    }

    #[test]
    fn mask_api_key_13_chars_masks() {
        assert_eq!(mask_api_key("sk-kimi-abcde"), "sk-kimi-…bcde");
    }

    #[test]
    fn mask_api_key_empty() {
        assert_eq!(mask_api_key(""), "");
    }

    // ---- AppSettings DTO 双向转换 ----

    #[test]
    fn app_settings_dto_roundtrip_covers_minimal_mode() {
        // storage → DTO：极简模式字段透出
        let stored = storage::Settings {
            minimal_mode: true,
            ..Default::default()
        };
        let dto = AppSettings::from(stored);
        assert!(dto.minimal_mode);

        // DTO → storage：字段带回（账号列表按约定由调用方补，不在此断言）
        let back = storage::Settings::from(dto);
        assert!(back.minimal_mode);

        // 默认（关）双向一致
        let dto = AppSettings::from(storage::Settings::default());
        assert!(!dto.minimal_mode);
        assert!(!storage::Settings::from(dto).minimal_mode);
    }

    #[test]
    fn app_settings_dto_roundtrip_covers_widget_auto_hide() {
        // storage → DTO：非默认值（false）透出
        let stored = storage::Settings {
            widget_auto_dock: false,
            widget_always_on_top: false,
            widget_auto_hide: false,
            ..Default::default()
        };
        let dto = AppSettings::from(stored);
        assert!(!dto.widget_auto_hide);
        assert!(!dto.widget_auto_dock);
        assert!(!dto.widget_always_on_top);
        assert!(!storage::Settings::from(dto.clone()).widget_auto_dock);

        // DTO → storage：字段带回
        assert!(!storage::Settings::from(dto).widget_auto_hide);

        // 默认（开）双向一致
        let dto = AppSettings::from(storage::Settings::default());
        assert!(dto.widget_auto_hide);
        assert!(storage::Settings::from(dto).widget_auto_hide);

        // 反序列化缺字段（旧前端 payload 不带该键）按默认 true 收参
        // （AppSettings 仅 widget/theme/背景类字段有 serde default，必填字段带齐）
        let dto: AppSettings = serde_json::from_str(
            r#"{"refresh_interval_min":5,"adaptive_refresh":true,"low_warn_enabled":true,
                "warn_threshold_pct":20,"deepseek_warn_threshold":5,"autostart":false,
                "minimal_mode":false}"#,
        )
        .unwrap();
        assert!(dto.widget_auto_hide);
        assert!(dto.widget_auto_dock);
        assert!(dto.widget_always_on_top);
    }

    // ---- 多账号状态组装 ----

    fn account(id: &str, name: &str) -> Account {
        Account {
            id: id.to_string(),
            name: name.to_string(),
            login_method: None,
            provider: "kimi".to_string(),
            ..Default::default()
        }
    }

    fn deepseek_account(id: &str, name: &str) -> Account {
        Account {
            provider: "deepseek".to_string(),
            ..account(id, name)
        }
    }

    fn deepseek_balance(is_available: bool, total: f64) -> DeepSeekBalance {
        DeepSeekBalance {
            is_available,
            availability_reported: Some(true),
            currency: "CNY".to_string(),
            total_balance: total,
            total_balance_reported: Some(true),
            granted_balance: 0.0,
            topped_up_balance: total,
        }
    }

    fn quota_with_five_hour(percent_remaining: f64) -> KimiQuota {
        KimiQuota {
            five_hour: Some(QuotaDetail {
                used: 100.0 - percent_remaining,
                limit: 100.0,
                remaining: percent_remaining,
                reset_time: None,
                percent_remaining,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn settings_with_accounts(accounts: Vec<Account>, threshold: f64) -> storage::Settings {
        storage::Settings {
            accounts,
            warn_threshold_pct: threshold,
            ..Default::default()
        }
    }

    #[test]
    fn assemble_multi_account_panel_state() {
        let a1 = account("id-1", "账号 1");
        let a2 = account("id-2", "工作号");
        let settings = settings_with_accounts(vec![a1.clone(), a2.clone()], 20.0);

        let mut inner = Inner {
            loading: true,
            ..Inner::default()
        };
        // 账号 1：健康数据（剩余 87%），月度有值
        inner.accounts.insert(
            "id-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: None,
                error_category: None,
                quota_fetch: QuotaFetchStatus::Live,
                last_quota: Some((quota_with_five_hour(87.0), 1_900_000_000)),
                last_raw_response: Some(("raw".to_string(), 1_900_000_000)),
                monthly: Some(MonthlyInfo {
                    total_pct: 16.12,
                    kimi_pct: 11.12,
                    code_pct: 5.0,
                    breakdown_unavailable: false,
                    reset_time: None,
                }),
                monthly_error: None,
                monthly_fetched_at: None,
                monthly_error_category: None,
                monthly_expired: false,
                monthly_epoch: 0,
                last_balance: None,
            },
        );
        // 账号 2：拉取失败（无效 token），残留旧缓存数据
        inner.accounts.insert(
            "id-2".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: Some("凭证无效或已过期，请在设置中重新配置".to_string()),
                error_category: Some(ErrorCategory::Unauthorized),
                quota_fetch: QuotaFetchStatus::Failed,
                last_quota: Some((quota_with_five_hour(5.0), 1_899_000_000)),
                last_raw_response: None,
                monthly: None,
                monthly_error: Some("月度数据刷新失败".to_string()),
                monthly_fetched_at: None,
                monthly_error_category: None,
                monthly_expired: false,
                monthly_epoch: 0,
                last_balance: None,
            },
        );

        let panel = assemble_panel_state_with(&inner, &settings, &|id| id == "id-1");

        assert!(panel.loading);
        assert_eq!(panel.accounts.len(), 2);

        let p1 = &panel.accounts[0];
        assert_eq!(p1.account.id, "id-1");
        assert_eq!(p1.account.name, "账号 1");
        assert!(p1.credential);
        assert!(p1.error.is_none());
        assert_eq!(p1.quota_fetch, QuotaFetchStatus::Live);
        assert_eq!(p1.fetched_at, Some(1_900_000_000));
        assert!(!p1.low_warning, "剩余 87% 不应低额");
        assert!((p1.monthly.as_ref().unwrap().total_pct - 16.12).abs() < 1e-9);
        assert!(p1.monthly_error.is_none());

        let p2 = &panel.accounts[1];
        assert_eq!(p2.account.id, "id-2");
        assert!(!p2.credential);
        assert_eq!(
            p2.error.as_deref(),
            Some("凭证无效或已过期，请在设置中重新配置")
        );
        // 缓存数据照常展示
        assert!(p2.quota.is_some());
        assert!(!p2.low_warning, "拉取失败的账号不算低额（GOAL 拍板）");
        assert_eq!(p2.monthly_error.as_deref(), Some("月度数据刷新失败"));
    }

    #[test]
    fn low_warning_any_account_triggers_alert_but_failed_account_never_low() {
        let a1 = account("id-1", "账号 1");
        let a2 = account("id-2", "账号 2");
        let settings = settings_with_accounts(vec![a1, a2], 20.0);

        let mut inner = Inner::default();
        // 账号 1：刷新成功但剩余 8%（低额）→ 该账号 low
        inner.accounts.insert(
            "id-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: None,
                last_quota: Some((quota_with_five_hour(8.0), 1_900_000_000)),
                ..AccountRuntime::default()
            },
        );
        // 账号 2：刷新失败 + 缓存剩余 3% → 不算低额
        inner.accounts.insert(
            "id-2".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: Some("网络错误，展示缓存数据".to_string()),
                last_quota: Some((quota_with_five_hour(3.0), 1_899_000_000)),
                ..AccountRuntime::default()
            },
        );

        let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
        assert!(panel.accounts[0].low_warning);
        assert!(!panel.accounts[1].low_warning);
        assert!(any_low_warning(&panel), "任一账号低额 → 托盘变红");

        // 反向验证场景：唯一"低额"的账号是拉取失败的账号 → 托盘不变红
        let settings2 = settings_with_accounts(vec![account("id-2", "账号 2")], 20.0);
        let panel2 = assemble_panel_state_with(&inner, &settings2, &|_| true);
        assert!(!panel2.accounts[0].low_warning);
        assert!(!any_low_warning(&panel2), "失败账号的低额不触发变红");
    }

    #[test]
    fn low_warning_monthly_counts_when_fresh() {
        let settings = settings_with_accounts(vec![account("id-1", "账号 1")], 20.0);
        let mut inner = Inner::default();
        inner.accounts.insert(
            "id-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: true,
                monthly_fetched_at: Some(now_unix()),
                error: None,
                monthly: Some(MonthlyInfo {
                    total_pct: 85.0, // 已用 85% ≥ 100-20 → 低额
                    kimi_pct: 80.0,
                    code_pct: 5.0,
                    breakdown_unavailable: false,
                    reset_time: None,
                }),
                ..AccountRuntime::default()
            },
        );
        let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
        assert!(panel.accounts[0].low_warning);
    }

    // ---- 月度状态迁移（apply_monthly_outcome）----

    fn monthly_info(total_pct: f64) -> MonthlyInfo {
        MonthlyInfo {
            total_pct,
            kimi_pct: total_pct,
            code_pct: 0.0,
            breakdown_unavailable: false,
            reset_time: None,
        }
    }

    #[test]
    fn monthly_low_threshold_controls_snapshot_and_tray() {
        const AT: i64 = 1_700_000_000;
        let mut settings = settings_with_accounts(vec![account("id-1", "Kimi")], 30.0);
        let mut inner = Inner::default();
        for (threshold, used, low) in [
            (30.0, 70.0, false),
            (30.0, 70.1, true),
            (30.0, 69.9, false),
            (20.0, 80.1, true),
            (20.0, 80.0, false),
            (20.0, 79.9, false),
            (1.0, 99.0, false),
            (1.0, 99.1, true),
            (1.0, 100.0, true),
            (99.0, 1.0, false),
            (99.0, 1.1, true),
        ] {
            settings.warn_threshold_pct = threshold;
            inner.accounts.insert(
                "id-1".to_owned(),
                AccountRuntime {
                    last_quota: Some((quota_with_five_hour(100.0), AT)),
                    monthly: Some(monthly_info(used)),
                    monthly_fetched_at: Some(now_unix()),
                    monthly_live: true,
                    quota_fetch: QuotaFetchStatus::Live,
                    ..Default::default()
                },
            );
            let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
            assert_eq!(
                panel.accounts[0].low_warning, low,
                "threshold {threshold}, used {used}"
            );
            assert_eq!(
                any_low_warning(&panel),
                low,
                "threshold {threshold}, used {used}"
            );
        }

        settings.warn_threshold_pct = 30.0;
        let runtime = inner.accounts.get_mut("id-1").unwrap();
        runtime.monthly = Some(monthly_info(70.0));
        runtime.last_quota = Some((quota_with_five_hour(0.0), AT));
        assert!(any_low_warning(&assemble_panel_state_with(
            &inner,
            &settings,
            &|_| true
        )));

        let runtime = inner.accounts.get_mut("id-1").unwrap();
        runtime.monthly = Some(monthly_info(100.0));
        runtime.error = Some("refresh failed".into());
        assert!(!any_low_warning(&assemble_panel_state_with(
            &inner,
            &settings,
            &|_| true
        )));
    }

    /// 事故回归（2026-11-19 实机）：refresh_token 401 触发自动清除凭证后，
    /// 下一轮刷新拿到 NoToken——旧实现把旧数据与过期提示一起清空，月度卡静默消失。
    /// 修复后 NoToken 不得抹掉任何月度状态。
    #[test]
    fn monthly_state_survives_unauthorized_then_no_token() {
        // 轮 N：401 过期——旧数据保留、过期提示与标记置位
        let (m, e, x) = apply_monthly_outcome(
            Some(monthly_info(74.21)),
            None,
            false,
            MonthlyOutcome::Unauthorized,
        );
        assert!(m.is_some(), "过期后旧数据必须保留");
        assert_eq!(e.as_deref(), Some("网页登录态已过期，请到设置页更新"));
        assert!(x, "过期标记必须置位");

        // 轮 N+1：凭证已被自动清除 → NoToken——数据与过期提示都必须还在
        let (m2, e2, x2) = apply_monthly_outcome(m, e, x, MonthlyOutcome::NoToken);
        assert!(m2.is_some(), "凭证被自动清除后的无凭证刷新不得抹掉旧数据");
        assert_eq!(
            e2.as_deref(),
            Some("网页登录态已过期，请到设置页更新"),
            "过期提示必须持续到重新授权"
        );
        assert!(x2, "过期标记必须跨刷新保留");
    }

    #[test]
    fn monthly_state_success_replaces_data_and_clears_error() {
        // 成功：新数据替换旧数据，错误与过期标记一并清除
        let (m, e, x) = apply_monthly_outcome(
            Some(monthly_info(74.21)),
            Some("网页登录态已过期，请到设置页更新".to_string()),
            true,
            MonthlyOutcome::Success(monthly_info(31.4)),
        );
        assert!((m.unwrap().total_pct - 31.4).abs() < 1e-9);
        assert!(e.is_none());
        assert!(!x);
    }

    #[test]
    fn monthly_state_unauthorized_keeps_data_and_marks_expired() {
        let (m, e, x) = apply_monthly_outcome(
            Some(monthly_info(74.21)),
            None,
            false,
            MonthlyOutcome::Unauthorized,
        );
        assert!((m.unwrap().total_pct - 74.21).abs() < 1e-9);
        assert_eq!(e.as_deref(), Some("网页登录态已过期，请到设置页更新"));
        assert!(x);
    }

    #[test]
    fn monthly_state_failure_keeps_data_and_expired_flag() {
        // 普通失败：保留旧数据、写失败文案；已置位的过期标记不受影响
        let (m, e, x) = apply_monthly_outcome(
            Some(monthly_info(74.21)),
            Some("网页登录态已过期，请到设置页更新".to_string()),
            true,
            MonthlyOutcome::Failed(ErrorCategory::Network),
        );
        assert!((m.unwrap().total_pct - 74.21).abs() < 1e-9);
        assert_eq!(e.as_deref(), Some("月度数据刷新失败"));
        assert!(x, "普通失败不得清除过期标记");

        // 未过期态下的普通失败：标记保持 false
        let (_, _, x2) = apply_monthly_outcome(
            None,
            None,
            false,
            MonthlyOutcome::Failed(ErrorCategory::Service),
        );
        assert!(!x2);
    }

    #[test]
    fn monthly_state_never_configured_stays_empty() {
        // 从未配置网页 token：初始空态经 NoToken 后仍为空（月度卡保持隐藏）
        let (m, e, x) = apply_monthly_outcome(None, None, false, MonthlyOutcome::NoToken);
        assert!(m.is_none());
        assert!(e.is_none());
        assert!(!x);
    }

    #[test]
    fn monthly_state_reauthorize_success_clears_expired() {
        // 完整链：过期 → NoToken（等待重新授权）→ 新凭证校验成功，过期提示消失
        let (m, e, x) = apply_monthly_outcome(
            Some(monthly_info(74.21)),
            None,
            false,
            MonthlyOutcome::Unauthorized,
        );
        let (m, e, x) = apply_monthly_outcome(m, e, x, MonthlyOutcome::NoToken);
        let (m, e, x) = apply_monthly_outcome(m, e, x, MonthlyOutcome::Success(monthly_info(80.0)));
        assert!(
            (m.unwrap().total_pct - 80.0).abs() < 1e-9,
            "新数据替换旧数据"
        );
        assert!(e.is_none(), "过期提示必须消失");
        assert!(!x);
    }

    #[test]
    fn tooltip_picks_worst_account_and_prefixes_name_only_when_multi() {
        let a1 = account("id-1", "账号 1");
        let a2 = account("id-2", "工作号");
        let settings = settings_with_accounts(vec![a1, a2], 20.0);

        let mut inner = Inner::default();
        inner.accounts.insert(
            "id-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: None,
                last_quota: Some((quota_with_five_hour(50.0), 1)),
                ..AccountRuntime::default()
            },
        );
        inner.accounts.insert(
            "id-2".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: None,
                last_quota: Some((quota_with_five_hour(9.0), 1)),
                ..AccountRuntime::default()
            },
        );

        let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
        let tip = worst_account_tooltip(&panel, i18n::Lang::Zh).unwrap();
        // 最差账号是"工作号"（9%），多账号时前缀账号名
        assert!(tip.starts_with("\n工作号 · "), "实际: {tip}");
        assert!(tip.contains("9%"), "实际: {tip}");

        // 单账号无前缀
        let settings1 = settings_with_accounts(vec![account("id-1", "账号 1")], 20.0);
        let panel1 = assemble_panel_state_with(&inner, &settings1, &|_| true);
        let tip1 = worst_account_tooltip(&panel1, i18n::Lang::Zh).unwrap();
        assert!(tip1.starts_with("\n5h剩余"), "实际: {tip1}");

        // 全部账号刷新失败：无 tooltip 摘要
        let mut inner_fail = Inner::default();
        inner_fail.accounts.insert(
            "id-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: Some("网络错误，展示缓存数据".to_string()),
                last_quota: Some((quota_with_five_hour(9.0), 1)),
                ..AccountRuntime::default()
            },
        );
        let panel_fail = assemble_panel_state_with(&inner_fail, &settings1, &|_| true);
        assert!(worst_account_tooltip(&panel_fail, i18n::Lang::Zh).is_none());
    }

    #[test]
    fn assemble_without_accounts_is_empty_page_list() {
        let inner = Inner::default();
        let settings = storage::Settings::default();
        let panel = assemble_panel_state_with(&inner, &settings, &|_| false);
        assert!(panel.accounts.is_empty());
        assert!(!panel.loading);
        assert!(!any_low_warning(&panel));
        assert!(worst_account_tooltip(&panel, i18n::Lang::En).is_none());
    }

    // ---- 月度 access_token 缓存按账号隔离 ----

    #[test]
    fn web_access_cache_isolated_per_account() {
        let mut cache: BTreeMap<String, (String, i64)> = BTreeMap::new();
        let now = 1_000_000;
        let valid_a = now + 3600;
        let soon_b = now + 100; // 余 100s < 300s 余量：fresh 不命中、stale 命中

        cache.insert("acc-a".to_string(), ("token-a".to_string(), valid_a));
        cache.insert("acc-b".to_string(), ("token-b".to_string(), soon_b));

        assert_eq!(web_cache_fresh(&cache, "acc-a", now), Some("token-a"));
        assert_eq!(web_cache_fresh(&cache, "acc-b", now), None, "临期不应命中");
        assert_eq!(web_cache_stale(&cache, "acc-b", now), Some("token-b"));
        assert_eq!(web_cache_fresh(&cache, "acc-c", now), None);

        // 清 acc-a 不影响 acc-b
        cache.remove("acc-a");
        assert_eq!(web_cache_fresh(&cache, "acc-a", now), None);
        assert_eq!(web_cache_stale(&cache, "acc-b", now), Some("token-b"));

        // 已过期（exp ≤ now）：stale 也不命中
        cache.insert("acc-d".to_string(), ("token-d".to_string(), now - 1));
        assert_eq!(web_cache_stale(&cache, "acc-d", now), None);
    }

    // ---- 删账号后内存态收敛 ----

    #[test]
    fn remove_account_runtime_leaves_no_residue() {
        let state = AppState {
            inner: Mutex::new(Inner::default()),
            device_login: Mutex::new(DeviceLoginInner::default()),
            refresh_lock: tokio::sync::Mutex::new(()),
            panel_content_height: Mutex::new(None),
        };
        {
            let mut inner = state.inner.lock().unwrap();
            inner
                .accounts
                .insert("id-1".to_string(), AccountRuntime::default());
            inner
                .accounts
                .insert("id-2".to_string(), AccountRuntime::default());
        }

        state.remove_account_runtime("id-1");
        let inner = state.inner.lock().unwrap();
        assert!(!inner.accounts.contains_key("id-1"));
        assert!(inner.accounts.contains_key("id-2"));
        // 幂等：再删一次不 panic
        drop(inner);
        state.remove_account_runtime("id-1");
    }

    // ---- total 窗口也参与最差百分比（worst_window_pct） ----

    #[test]
    fn worst_window_pct_covers_total() {
        let q = KimiQuota {
            weekly: Some(QuotaDetail {
                percent_remaining: 50.0,
                ..Default::default()
            }),
            total: Some(TotalQuotaInfo {
                limit: 500.0,
                remaining: 25.0,
                percent_remaining: 5.0,
            }),
            ..Default::default()
        };
        assert_eq!(worst_window_pct(&q), Some(5.0));
        assert_eq!(worst_window_pct(&KimiQuota::default()), None);
    }

    // ---- DeepSeek Key 校验 ----

    #[test]
    fn validate_deepseek_api_key_accepts_sk_prefix() {
        assert_eq!(validate_deepseek_api_key("sk-abc123").unwrap(), "sk-abc123");
        // trim 后校验
        assert_eq!(
            validate_deepseek_api_key("  sk-abc123 \n").unwrap(),
            "sk-abc123"
        );
    }

    #[test]
    fn validate_deepseek_api_key_rejects_non_sk() {
        let err = validate_deepseek_api_key("pk-abcdef").unwrap_err();
        assert_eq!(err, INVALID_DEEPSEEK_API_KEY_MESSAGE);
        assert!(validate_deepseek_api_key("").is_err());
        assert!(validate_deepseek_api_key("   ").is_err());
    }

    // ---- AppSettings DTO：DeepSeek 阈值双向转换 ----

    #[test]
    fn app_settings_dto_roundtrip_covers_deepseek_threshold() {
        let stored = storage::Settings {
            deepseek_warn_threshold: 12.5,
            ..Default::default()
        };
        let dto = AppSettings::from(stored);
        assert!((dto.deepseek_warn_threshold - 12.5).abs() < 1e-9);
        let back = storage::Settings::from(dto);
        assert!((back.deepseek_warn_threshold - 12.5).abs() < 1e-9);

        // 默认 5 元双向一致
        let dto = AppSettings::from(storage::Settings::default());
        assert!((dto.deepseek_warn_threshold - 5.0).abs() < 1e-9);
    }

    // ---- DeepSeek 账号的面板组装与低额判定 ----

    #[test]
    fn deepseek_panel_low_below_threshold_and_unavailable() {
        let acc = deepseek_account("ds-1", "DeepSeek 号");
        let mut settings = settings_with_accounts(vec![acc], 20.0);
        settings.deepseek_warn_threshold = 5.0;

        let mut inner = Inner::default();
        // 余额 ¥3.20 < 阈值 ¥5：低额，且余额透传到面板
        inner.accounts.insert(
            "ds-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: None,
                last_balance: Some((deepseek_balance(true, 3.20), 1_900_000_000)),
                ..AccountRuntime::default()
            },
        );
        let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
        let p = &panel.accounts[0];
        assert!(p.low_warning, "余额低于阈值应低额");
        assert_eq!(p.fetched_at, Some(1_900_000_000), "无配额时取余额时间");
        assert!(p.quota.is_none(), "DeepSeek 账号 Kimi 字段为空");
        let b = p.deepseek_balance.as_ref().expect("余额应透传");
        assert!((b.total_balance - 3.20).abs() < 1e-9);

        // 余额不可用：无论金额都低额
        inner.accounts.insert(
            "ds-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: None,
                last_balance: Some((deepseek_balance(false, 100.0), 1_900_000_000)),
                ..AccountRuntime::default()
            },
        );
        let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
        assert!(panel.accounts[0].low_warning, "余额不可用应低额");
    }

    #[test]
    fn deepseek_panel_not_low_above_threshold_or_on_error() {
        let acc = deepseek_account("ds-1", "DeepSeek 号");
        let mut settings = settings_with_accounts(vec![acc], 20.0);
        settings.deepseek_warn_threshold = 5.0;

        let mut inner = Inner::default();
        // 余额 ¥12.34 ≥ 阈值：不红
        inner.accounts.insert(
            "ds-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: None,
                last_balance: Some((deepseek_balance(true, 12.34), 1_900_000_000)),
                ..AccountRuntime::default()
            },
        );
        let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
        assert!(!panel.accounts[0].low_warning);
        assert!(!any_low_warning(&panel));

        // 拉取失败（凭证无效）+ 缓存余额 ¥0：失败账号永不低额（铁律）
        inner.accounts.insert(
            "ds-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: Some("凭证无效或已过期，请在设置中重新配置".to_string()),
                last_balance: Some((deepseek_balance(true, 0.0), 1_899_000_000)),
                ..AccountRuntime::default()
            },
        );
        let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
        assert!(!panel.accounts[0].low_warning, "失败账号不算低额");
        assert!(!any_low_warning(&panel), "托盘不应变红");
        // 缓存余额照常展示（错误横幅与数据并存）
        assert!(panel.accounts[0].deepseek_balance.is_some());
    }

    #[test]
    fn deepseek_placeholder_quota_warmup_takes_balance_time() {
        // 复现 v1.7.3 实机 bug：启动预热把缓存里的空配额占位装进 last_quota（Some 而非
        // None），组装若不跳过占位，"更新时间"会锁死在预热值而不跟随余额刷新
        let acc = deepseek_account("ds-1", "DeepSeek 号");
        let settings = settings_with_accounts(vec![acc], 20.0);
        let mut inner = Inner::default();
        inner.accounts.insert(
            "ds-1".to_string(),
            AccountRuntime {
                // 预热形态：quota = 空占位 + 缓存顶层旧时间；余额是刷新后的新时间
                last_quota: Some((KimiQuota::default(), 1_700_000_000)),
                last_balance: Some((deepseek_balance(true, 100.0), 1_900_000_000)),
                ..AccountRuntime::default()
            },
        );
        let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
        let p = &panel.accounts[0];
        assert_eq!(
            p.fetched_at,
            Some(1_900_000_000),
            "空占位不算配额，更新时间应取余额刷新时间"
        );
        assert!(p.quota.is_none(), "空占位组装后不应外露为 quota");
    }

    #[test]
    fn quota_is_placeholder_distinguishes_default_from_real() {
        assert!(quota_is_placeholder(&KimiQuota::default()));
        // 真 Kimi 配额至少有一个窗口
        assert!(!quota_is_placeholder(&quota_with_five_hour(87.0)));
        // 会员档位/Booster 不算窗口，仅有它们仍是占位
        let meta_only = KimiQuota {
            membership_level: Some("basic".to_string()),
            ..Default::default()
        };
        assert!(quota_is_placeholder(&meta_only));
    }

    #[test]
    fn kimi_account_has_no_deepseek_balance() {
        let settings = settings_with_accounts(vec![account("id-1", "账号 1")], 20.0);
        let mut inner = Inner::default();
        inner.accounts.insert(
            "id-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: None,
                last_quota: Some((quota_with_five_hour(87.0), 1_900_000_000)),
                ..AccountRuntime::default()
            },
        );
        let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
        assert!(panel.accounts[0].deepseek_balance.is_none());
    }

    #[test]
    fn tooltip_covers_deepseek_balance() {
        let kimi = account("id-1", "账号 1");
        let ds = deepseek_account("ds-1", "DS 号");
        let settings = settings_with_accounts(vec![kimi, ds], 20.0);

        let mut inner = Inner::default();
        inner.accounts.insert(
            "id-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: None,
                last_quota: Some((quota_with_five_hour(50.0), 1)),
                ..AccountRuntime::default()
            },
        );
        inner.accounts.insert(
            "ds-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: None,
                last_balance: Some((deepseek_balance(true, 3.20), 1)),
                ..AccountRuntime::default()
            },
        );

        // 余额 ¥3.20 比 7天剩余 50% 更"差"（启发式同向比较）：tooltip 取 DeepSeek 摘要
        let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
        let tip = worst_account_tooltip(&panel, i18n::Lang::Zh).unwrap();
        assert_eq!(tip, "\nDS 号 · DeepSeek 人民币余额 ¥3.20", "实际: {tip}");

        // 英文摘要
        let tip_en = worst_account_tooltip(&panel, i18n::Lang::En).unwrap();
        assert!(
            tip_en.contains("DeepSeek CNY balance ¥3.20"),
            "实际: {tip_en}"
        );

        // 单个 DeepSeek 账号：无账号名前缀
        let settings_ds = settings_with_accounts(vec![deepseek_account("ds-1", "DS 号")], 20.0);
        let panel_ds = assemble_panel_state_with(&inner, &settings_ds, &|_| true);
        let tip_ds = worst_account_tooltip(&panel_ds, i18n::Lang::Zh).unwrap();
        assert_eq!(tip_ds, "\nDeepSeek 人民币余额 ¥3.20", "实际: {tip_ds}");
    }

    // ---- GLM 账号：Key 校验 / 面板组装与低额判定 ----

    fn glm_account(id: &str, name: &str) -> Account {
        Account {
            provider: "glm".to_string(),
            ..account(id, name)
        }
    }

    /// GLM 映射后的配额形态：5 小时窗 + 周窗 + 档位（以 100 为总量合成的百分比口径）
    fn glm_quota(five_hour_remaining: f64, weekly_remaining: f64) -> KimiQuota {
        let detail = |percent_remaining: f64| QuotaDetail {
            used: 100.0 - percent_remaining,
            limit: 100.0,
            remaining: percent_remaining,
            reset_time: None,
            percent_remaining,
            ..Default::default()
        };
        KimiQuota {
            five_hour: Some(detail(five_hour_remaining)),
            weekly: Some(detail(weekly_remaining)),
            membership_level: Some("pro".to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn validate_glm_api_key_accepts_any_nonempty() {
        // GLM Key 无固定前缀（id.secret 点分两段）：任意非空白值都接受，不做 sk- 断言
        assert_eq!(
            validate_glm_api_key("abc123.def456").unwrap(),
            "abc123.def456"
        );
        assert_eq!(validate_glm_api_key("sk-whatever").unwrap(), "sk-whatever");
        // trim 后返回可用切片
        assert_eq!(validate_glm_api_key("  abc.def \n").unwrap(), "abc.def");
    }

    #[test]
    fn validate_glm_api_key_rejects_blank() {
        let err = validate_glm_api_key("").unwrap_err();
        assert_eq!(err, INVALID_GLM_API_KEY_MESSAGE);
        assert!(validate_glm_api_key("   \n ").is_err());
    }

    // ---- GLM 团队套餐参数校验（issue #61）----

    #[test]
    fn glm_team_params_ok_when_team_on_with_both_ids() {
        let (org, project) =
            normalize_glm_team_params(true, Some("org-1".into()), Some("proj_2".into())).unwrap();
        assert_eq!(org.as_deref(), Some("org-1"));
        assert_eq!(project.as_deref(), Some("proj_2"));
    }

    #[test]
    fn glm_team_params_team_on_requires_both_ids() {
        // 开但缺一 → 保存校验报错（空白 trim 后等同未填）
        assert!(normalize_glm_team_params(true, None, Some("p".into())).is_err());
        assert!(normalize_glm_team_params(true, Some("o".into()), None).is_err());
        assert!(normalize_glm_team_params(true, Some("  ".into()), Some("p".into())).is_err());
        assert!(normalize_glm_team_params(true, None, None).is_err());
    }

    #[test]
    fn glm_team_params_reject_bad_chars_whitespace_newline() {
        // 只允许字母数字与 - _：空格 / 换行 / 中文 / 点号一律拒
        for bad in ["org 1", "org\n1", "组织", "org.1", "org/1", "o\trg"] {
            assert!(
                normalize_glm_team_params(true, Some(bad.into()), Some("p".into())).is_err(),
                "应拒绝: {bad:?}"
            );
        }
        // 合法字符全集合
        assert!(normalize_glm_team_params(true, Some("aZ09-_".into()), Some("p".into())).is_ok());
    }

    #[test]
    fn glm_team_params_team_off_allows_empty_and_trims() {
        // 关 → 原个人路径：两 ID 可空（归一为 None），填了也校验格式并 trim 保留
        let (org, project) = normalize_glm_team_params(false, None, None).unwrap();
        assert!(org.is_none() && project.is_none());
        let (org, project) =
            normalize_glm_team_params(false, Some(" org-1 ".into()), Some("".into())).unwrap();
        assert_eq!(org.as_deref(), Some("org-1"));
        assert!(project.is_none());
        // 关时填了非法 ID 照样拒（格式校验与开关无关）
        assert!(normalize_glm_team_params(false, Some("org 1".into()), None).is_err());
    }

    #[test]
    fn account_glm_team_params_helper() {
        // Account::glm_team_params：开关开且两 ID 非空才返回 Some；trim 后为空等同未填
        let mut acc = glm_account("glm-1", "G");
        assert_eq!(acc.glm_team_params(), None, "默认关 → 个人路径");
        acc.glm_team = true;
        assert_eq!(acc.glm_team_params(), None, "开但未填 → 个人路径");
        acc.glm_org = Some(" org-1 ".to_string());
        acc.glm_project = Some("proj_2".to_string());
        assert_eq!(acc.glm_team_params(), Some(("org-1", "proj_2")));
        acc.glm_project = Some("   ".to_string());
        assert_eq!(acc.glm_team_params(), None, "project 全空白 → 个人路径");
    }

    #[test]
    fn glm_panel_low_when_below_threshold() {
        // GLM 走 Kimi 同款配额判定：任一窗口剩余 < warn_threshold_pct 即低额
        let acc = glm_account("glm-1", "GLM 号");
        let settings = settings_with_accounts(vec![acc], 20.0);

        let mut inner = Inner::default();
        inner.accounts.insert(
            "glm-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: (true, true),
                recovered_at: None,
                monthly_live: false,
                error: None,
                last_quota: Some((glm_quota(15.0, 60.0), 1_900_000_000)),
                ..AccountRuntime::default()
            },
        );
        let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
        let p = &panel.accounts[0];
        assert!(p.low_warning, "5h 剩余 15% < 阈值 20% 应低额");
        assert_eq!(p.account.provider, "glm");
        assert!(p.quota.is_some(), "GLM 配额映射进 KimiQuota 契约");
        assert!(p.deepseek_balance.is_none(), "GLM 账号无 DeepSeek 字段");
        assert_eq!(p.fetched_at, Some(1_900_000_000));
        assert!(any_low_warning(&panel), "托盘应变红");
    }

    #[test]
    fn glm_panel_not_low_when_healthy_or_on_error() {
        let acc = glm_account("glm-1", "GLM 号");
        let settings = settings_with_accounts(vec![acc], 20.0);

        let mut inner = Inner::default();
        // 双窗口剩余都高于阈值：不红
        inner.accounts.insert(
            "glm-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: None,
                last_quota: Some((glm_quota(57.5, 39.0), 1_900_000_000)),
                ..AccountRuntime::default()
            },
        );
        let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
        assert!(!panel.accounts[0].low_warning);

        // 拉取失败 + 缓存配额剩余 0：失败账号永不低额（拉取失败不红铁律）
        inner.accounts.insert(
            "glm-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: Some("网络错误，展示缓存数据".to_string()),
                last_quota: Some((glm_quota(0.0, 0.0), 1_899_000_000)),
                ..AccountRuntime::default()
            },
        );
        let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
        assert!(!panel.accounts[0].low_warning, "失败账号不算低额");
        assert!(!any_low_warning(&panel), "托盘不应变红");
        // 缓存配额照常展示（错误横幅与数据并存）
        assert!(panel.accounts[0].quota.is_some());
        assert_eq!(
            panel.accounts[0].error.as_deref(),
            Some("网络错误，展示缓存数据")
        );
    }

    #[test]
    fn tooltip_covers_glm_quota() {
        // GLM 账号走 Kimi 同款窗口摘要（7天/5h 剩余百分比）
        let glm = glm_account("glm-1", "GLM 号");
        let settings = settings_with_accounts(vec![glm], 20.0);
        let mut inner = Inner::default();
        inner.accounts.insert(
            "glm-1".to_string(),
            AccountRuntime {
                quota_windows: Default::default(),
                glm_window_trust: Default::default(),
                recovered_at: None,
                monthly_live: false,
                error: None,
                last_quota: Some((glm_quota(36.0, 87.0), 1)),
                ..AccountRuntime::default()
            },
        );
        let panel = assemble_panel_state_with(&inner, &settings, &|_| true);
        let tip = worst_account_tooltip(&panel, i18n::Lang::Zh).unwrap();
        assert_eq!(tip, "\n7天剩余 87% · 5h剩余 36%", "实际: {tip}");
    }

    // ---- 额外 API Key（本地消耗归属用）----
    //
    // 以下测试改动 KIMICODEBAR_CONFIG_DIR / KIMICODEBAR_KEYRING_SERVICE（进程级全局
    // 状态），须持锁串行。本锁为 bin 测试进程内私有：lib 测试在另一进程跑，互不相干；
    // bin 侧其余测试均不碰这两个环境变量。
    // 刷新编排的测试（refresh/tests.rs）复用同一把锁与同一套隔离环境
    pub(super) static EXTRA_KEY_ENV_LOCK: Mutex<()> = Mutex::new(());

    /// 独立临时配置目录（落地含给定账号的 settings.json）+ 独立 keyring service，
    /// 绝不碰真实 %APPDATA% 与生产凭据；返回 (配置目录, service 名)
    pub(super) fn setup_extra_key_env(accounts: Vec<Account>) -> (std::path::PathBuf, String) {
        let dir = std::env::temp_dir().join(format!(
            "kimicodebar-extra-key-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("KIMICODEBAR_CONFIG_DIR", &dir);
        let service = format!("KimiCodeBar-test-{}", uuid::Uuid::new_v4());
        std::env::set_var("KIMICODEBAR_KEYRING_SERVICE", &service);
        storage::save_settings(&storage::Settings {
            accounts,
            ..Default::default()
        })
        .unwrap();
        (dir, service)
    }

    #[allow(clippy::disallowed_methods)]
    pub(super) fn cleanup_extra_key_env(
        dir: &std::path::Path,
        service: &str,
        account_ids: &[&str],
    ) {
        // 先清 keyring 测试条目（趁 service 环境变量还在），再撤环境变量与临时目录
        for id in account_ids {
            for slot in ["api_key", "api_key_extra"] {
                let _ = keyring::Entry::new(service, &format!("{slot}/{id}"))
                    .map(|e| e.delete_credential());
            }
        }
        std::env::remove_var("KIMICODEBAR_CONFIG_DIR");
        std::env::remove_var("KIMICODEBAR_KEYRING_SERVICE");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 月度过期状态跨重启保留 + 主动清除不复活（复用 extra_key 的隔离环境，
    /// 本测试不碰 keyring，service 隔离只是该套环境的附带保险）
    #[test]
    fn monthly_expired_restored_on_warmup_and_cleared_by_hand() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let acc = account("acc-m", "月度号");
        let acc_id = acc.id.clone();
        let (dir, service) = setup_extra_key_env(vec![acc]);

        // 模拟"过期后落盘"的缓存：旧月度数据 + 过期标记（refresh_token 401 轮写入）
        storage::save_cache(
            &acc_id,
            &CachedQuota {
                quota: KimiQuota::default(),
                fetched_at: 1_900_000_000,
                monthly: Some(MonthlyInfo {
                    total_pct: 74.21,
                    kimi_pct: 70.0,
                    code_pct: 4.21,
                    breakdown_unavailable: false,
                    reset_time: None,
                }),
                monthly_expired: true,
                deepseek_balance: None,
                monthly_fetched_at: None,
            },
        )
        .unwrap();

        // 启动预热：旧数据、过期提示与标记都恢复（过期文案由标记派生）
        let state = AppState::new();
        {
            let inner = state.inner.lock().unwrap();
            let rt = inner.accounts.get(&acc_id).cloned().unwrap();
            assert!(
                (rt.monthly.as_ref().unwrap().total_pct - 74.21).abs() < 1e-9,
                "重启后旧月度数据必须恢复"
            );
            assert_eq!(
                rt.monthly_error.as_deref(),
                Some("网页登录态已过期，请到设置页更新")
            );
            assert!(rt.monthly_expired);
        }
        // 面板契约：月度卡与过期提示同时可见（goal 拍板的展示语义）
        let panel = state.snapshot();
        assert!((panel.accounts[0].monthly.as_ref().unwrap().total_pct - 74.21).abs() < 1e-9);
        assert_eq!(
            panel.accounts[0].monthly_error.as_deref(),
            Some("网页登录态已过期，请到设置页更新")
        );

        // 主动清除（clear_web_token 走 clear_monthly_state）：内存三元组清空
        state.clear_monthly_state(&acc_id);
        {
            let inner = state.inner.lock().unwrap();
            let rt = inner.accounts.get(&acc_id).cloned().unwrap();
            assert!(rt.monthly.is_none());
            assert!(rt.monthly_error.is_none());
            assert!(!rt.monthly_expired);
        }
        // 缓存同步清除，其余字段（fetched_at / quota）不被误伤
        let cache = storage::load_cache(&acc_id).unwrap();
        assert!(cache.monthly.is_none());
        assert!(!cache.monthly_expired);
        assert_eq!(cache.fetched_at, 1_900_000_000);

        // 再次"重启"（预热）：不复活
        let state2 = AppState::new();
        {
            let inner = state2.inner.lock().unwrap();
            let rt = inner.accounts.get(&acc_id).cloned().unwrap();
            assert!(rt.monthly.is_none(), "主动清除后重启不得复活月度数据");
            assert!(rt.monthly_error.is_none());
            assert!(!rt.monthly_expired);
        }

        cleanup_extra_key_env(&dir, &service, &[&acc_id]);
    }

    /// 竞态回归（2026-11-23 验收发现）：do_refresh 在途的旧月度 Success 在
    /// clear_web_token 之后落地，不得把已清除的数据写回（内存、缓存、重启预热）
    #[test]
    fn monthly_stale_success_after_clear_does_not_resurrect() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let acc = account("acc-race", "竞态号");
        let acc_id = acc.id.clone();
        let (dir, service) = setup_extra_key_env(vec![acc]);

        // 前置：曾成功过的月度数据（内存 + 缓存，模拟 74.21% 场景）
        let state = AppState::new();
        {
            let mut inner = state.inner.lock().unwrap();
            let rt = inner.accounts.get_mut(&acc_id).unwrap();
            rt.monthly = Some(monthly_info(74.21));
        }
        storage::save_cache(
            &acc_id,
            &CachedQuota {
                quota: KimiQuota::default(),
                fetched_at: 1_900_000_000,
                monthly: Some(monthly_info(74.21)),
                monthly_expired: false,
                deepseek_balance: None,
                monthly_fetched_at: None,
            },
        )
        .unwrap();

        // ① do_refresh 发起月度请求前记录代次（生产同款读法）
        let epoch = {
            let inner = state.inner.lock().unwrap();
            inner
                .accounts
                .get(&acc_id)
                .map(|rt| rt.monthly_epoch)
                .unwrap_or(0)
        };

        // ② 联网期间用户点击清除（clear_web_token 的内存 + 缓存侧）
        state.clear_monthly_state(&acc_id);

        // ③ 在途旧 Success 落地（do_refresh 应用阶段走的生产函数）
        let (monthly_success, monthly_expired_entered) = {
            let mut inner = state.inner.lock().unwrap();
            let rt = inner.accounts.get_mut(&acc_id).unwrap();
            apply_monthly_checked(
                rt,
                epoch,
                MonthlyOutcome::Success(monthly_info(74.21)),
                now_unix(),
            )
        };
        assert!(
            !monthly_success,
            "过时结果不得作为 monthly_success 触发落盘"
        );
        assert!(!monthly_expired_entered);

        // ④ 模拟 quota_success 触发的落盘（do_refresh 落盘分支取 runtime 当前值）
        {
            let inner = state.inner.lock().unwrap();
            let rt = inner.accounts.get(&acc_id).unwrap();
            let _ = storage::save_cache(
                &acc_id,
                &CachedQuota {
                    quota: KimiQuota::default(),
                    fetched_at: 1_900_000_100,
                    monthly: rt.monthly.clone(),
                    monthly_expired: rt.monthly_expired,
                    deepseek_balance: None,
                    monthly_fetched_at: None,
                },
            );
        }

        // ⑤ 下一轮 NoToken（清除后凭证已无，代次已新）：no-op，不得纠正出数据来
        {
            let mut inner = state.inner.lock().unwrap();
            let epoch_next = inner.accounts.get(&acc_id).unwrap().monthly_epoch;
            let rt = inner.accounts.get_mut(&acc_id).unwrap();
            apply_monthly_checked(rt, epoch_next, MonthlyOutcome::NoToken, now_unix());
        }

        // 最终：内存三空
        {
            let inner = state.inner.lock().unwrap();
            let rt = inner.accounts.get(&acc_id).cloned().unwrap();
            assert!(
                rt.monthly.is_none(),
                "清除后落地的旧 Success 不得复活内存数据"
            );
            assert!(rt.monthly_error.is_none());
            assert!(!rt.monthly_expired);
        }
        // 缓存也空；重启（再次预热）不复活
        let cache = storage::load_cache(&acc_id).unwrap();
        assert!(cache.monthly.is_none(), "旧 Success 不得写回缓存");
        assert!(!cache.monthly_expired);
        let state2 = AppState::new();
        {
            let inner = state2.inner.lock().unwrap();
            let rt = inner.accounts.get(&acc_id).cloned().unwrap();
            assert!(rt.monthly.is_none(), "重启预热不得复活");
            assert!(rt.monthly_error.is_none());
            assert!(!rt.monthly_expired);
        }

        cleanup_extra_key_env(&dir, &service, &[&acc_id]);
    }

    /// 竞态回归（姊妹案）：清除后在途的旧 Unauthorized 落地，
    /// 同样不得重新制造过期提示（数据与提示都保持清除后的空态）
    #[test]
    fn monthly_stale_unauthorized_after_clear_stays_silent() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let acc = account("acc-race2", "竞态二号");
        let acc_id = acc.id.clone();
        let (dir, service) = setup_extra_key_env(vec![acc]);

        let state = AppState::new();
        {
            let mut inner = state.inner.lock().unwrap();
            let rt = inner.accounts.get_mut(&acc_id).unwrap();
            rt.monthly = Some(monthly_info(74.21));
        }

        let epoch = {
            let inner = state.inner.lock().unwrap();
            inner.accounts.get(&acc_id).unwrap().monthly_epoch
        };
        state.clear_monthly_state(&acc_id);

        let (monthly_success, monthly_expired_entered) = {
            let mut inner = state.inner.lock().unwrap();
            let rt = inner.accounts.get_mut(&acc_id).unwrap();
            apply_monthly_checked(rt, epoch, MonthlyOutcome::Unauthorized, now_unix())
        };
        assert!(!monthly_success);
        assert!(
            !monthly_expired_entered,
            "过时 Unauthorized 不得作为过期落盘触发"
        );

        let inner = state.inner.lock().unwrap();
        let rt = inner.accounts.get(&acc_id).cloned().unwrap();
        assert!(rt.monthly.is_none(), "旧数据保持清除态");
        assert!(
            rt.monthly_error.is_none(),
            "清除后落地的旧 Unauthorized 不得重新制造过期提示"
        );
        assert!(!rt.monthly_expired);

        cleanup_extra_key_env(&dir, &service, &[&acc_id]);
    }

    /// 反向验证：没有发生清除时，正常 Success 必须照常生效（不能用"忽略全部
    /// 刷新结果"凑绿）——代次闸门只拦清除后过时的结果
    #[test]
    fn monthly_fresh_success_without_clear_still_applies() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let acc = account("acc-fresh", "新鲜号");
        let acc_id = acc.id.clone();
        let (dir, service) = setup_extra_key_env(vec![acc]);

        let state = AppState::new();
        // 正常成功：代次一致 → 生效
        let (success, expired_entered) = {
            let mut inner = state.inner.lock().unwrap();
            let epoch = inner.accounts.get(&acc_id).unwrap().monthly_epoch;
            let rt = inner.accounts.get_mut(&acc_id).unwrap();
            apply_monthly_checked(
                rt,
                epoch,
                MonthlyOutcome::Success(monthly_info(31.4)),
                now_unix(),
            )
        };
        assert!(success, "无清除时 Success 必须生效（落盘触发）");
        assert!(!expired_entered);
        {
            let inner = state.inner.lock().unwrap();
            let rt = inner.accounts.get(&acc_id).cloned().unwrap();
            assert!((rt.monthly.unwrap().total_pct - 31.4).abs() < 1e-9);
        }

        // 正常过期：同代次 Unauthorized 也要生效（上一轮六状态语义不倒退）
        let (success2, expired_entered2) = {
            let mut inner = state.inner.lock().unwrap();
            let epoch = inner.accounts.get(&acc_id).unwrap().monthly_epoch;
            let rt = inner.accounts.get_mut(&acc_id).unwrap();
            apply_monthly_checked(rt, epoch, MonthlyOutcome::Unauthorized, now_unix())
        };
        assert!(!success2);
        assert!(expired_entered2, "同代次 Unauthorized 必须生效");
        {
            let inner = state.inner.lock().unwrap();
            let rt = inner.accounts.get(&acc_id).cloned().unwrap();
            assert!(rt.monthly.is_some(), "过期保留旧数据");
            assert_eq!(
                rt.monthly_error.as_deref(),
                Some("网页登录态已过期，请到设置页更新")
            );
            assert!(rt.monthly_expired);
        }

        cleanup_extra_key_env(&dir, &service, &[&acc_id]);
    }

    /// 反向验证：清除账号 A 只作废 A 的在途结果，账号 B 的正常月度更新不受影响
    #[test]
    fn monthly_clear_one_account_does_not_drop_another() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let a = account("acc-a", "A 号");
        let b = account("acc-b", "B 号");
        let (dir, service) = setup_extra_key_env(vec![a, b]);

        let state = AppState::new();
        // A 记录代次 → 清除 A；B 记录代次（未被 A 的清除递增）
        let epoch_a = {
            let inner = state.inner.lock().unwrap();
            inner.accounts.get("acc-a").unwrap().monthly_epoch
        };
        state.clear_monthly_state("acc-a");
        let epoch_b = {
            let inner = state.inner.lock().unwrap();
            inner.accounts.get("acc-b").unwrap().monthly_epoch
        };

        // A 的在途 Success：丢弃
        let (success_a, _) = {
            let mut inner = state.inner.lock().unwrap();
            let rt = inner.accounts.get_mut("acc-a").unwrap();
            apply_monthly_checked(
                rt,
                epoch_a,
                MonthlyOutcome::Success(monthly_info(50.0)),
                now_unix(),
            )
        };
        assert!(!success_a, "A 的过时结果必须丢弃");
        // B 的正常 Success：生效
        let (success_b, _) = {
            let mut inner = state.inner.lock().unwrap();
            let rt = inner.accounts.get_mut("acc-b").unwrap();
            apply_monthly_checked(
                rt,
                epoch_b,
                MonthlyOutcome::Success(monthly_info(60.0)),
                now_unix(),
            )
        };
        assert!(success_b, "B 的正常结果不得因 A 的清除被丢弃");

        let inner = state.inner.lock().unwrap();
        assert!(inner.accounts.get("acc-a").unwrap().monthly.is_none());
        assert!(
            (inner
                .accounts
                .get("acc-b")
                .unwrap()
                .monthly
                .as_ref()
                .unwrap()
                .total_pct
                - 60.0)
                .abs()
                < 1e-9
        );

        cleanup_extra_key_env(&dir, &service, &["acc-a", "acc-b"]);
    }

    /// 凭证层竞态回归（2026-11-23 第三轮）：在途续期把 refresh_token / 访问缓存
    /// 写回——月度代次只挡旧月度结果，挡不住凭证写回；清除必须与整轮刷新
    /// （refresh_lock）串行，等在途续期全部落地后最后执行。
    /// 全同步测试体（手动 runtime），EXTRA_KEY_ENV_LOCK 全程持有。
    #[test]
    fn web_clear_serializes_with_inflight_token_writeback() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let a = account("acc-w", "凭证竞态号");
        let b = account("acc-b3", "邻号");
        let (dir, service) = setup_extra_key_env(vec![a, b]);

        // 清除前写入（旧续期的正常落盘）：新旧网页令牌 + 访问缓存 + 带月度的缓存
        creds::save_web_token("acc-w", "dummy-web-old").unwrap();
        creds::save_web_refresh_token("acc-w", "dummy-refresh-old").unwrap();
        creds::save_web_refresh_token("acc-b3", "dummy-refresh-b").unwrap();
        WEB_ACCESS_CACHE.lock().unwrap().insert(
            "acc-w".to_string(),
            ("dummy-access-old".to_string(), i64::MAX),
        );
        storage::save_cache(
            "acc-w",
            &CachedQuota {
                quota: KimiQuota::default(),
                fetched_at: 1_900_000_000,
                monthly: Some(monthly_info(74.21)),
                monthly_expired: false,
                deepseek_balance: None,
                monthly_fetched_at: None,
            },
        )
        .unwrap();

        let state = AppState::new();
        // tokio 上下文仅供 async 生产方法落地（清除内部无 timer / spawn 依赖）
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();

        // 模拟在途刷新持有 refresh_lock（do_refresh 的持锁姿势）
        let permit = rt.block_on(state.refresh_lock.lock());

        // 并发启动生产清除方法（started=已进入；done=已返回，携带结果）
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        std::thread::scope(|s| {
            let handle = rt.handle().clone();
            let st = &state;
            s.spawn(move || {
                started_tx.send(()).unwrap();
                let r = handle.block_on(clear_web_credentials_and_monthly(st, "acc-w"));
                let _ = done_tx.send(r);
            });
            started_rx.recv().unwrap();

            // 清除已启动：要么（旧行为）不等锁直接完成，要么（新行为）挂起等锁。
            // recv_timeout 是行为判别——完成与否由 done 信号直接证明，两分支都落断言
            let settled = done_rx.recv_timeout(std::time::Duration::from_millis(1000));

            // 模拟旧续期迟到写回（在途刷新语境内）：新 refresh_token + 访问缓存
            creds::save_web_refresh_token("acc-w", "dummy-refresh-late").unwrap();
            WEB_ACCESS_CACHE.lock().unwrap().insert(
                "acc-w".to_string(),
                ("dummy-access-late".to_string(), i64::MAX),
            );

            // 在途刷新结束（新行为下清除此刻拿锁执行，迟到写回随清除一并抹掉）
            drop(permit);

            let clear_result = match settled {
                Ok(r) => r,
                Err(_) => done_rx.recv().expect("放锁后清除应完成"),
            };
            clear_result.expect("清除方法本身应成功");

            // ① 迟到写回不得复活凭证
            assert!(
                creds::load_web_refresh_token("acc-w").unwrap().is_none(),
                "清除后迟到写回的 refresh_token 不得复活"
            );
            assert!(creds::load_web_token("acc-w").unwrap().is_none());
            // ② 访问缓存无该账号条目
            assert!(
                !WEB_ACCESS_CACHE.lock().unwrap().contains_key("acc-w"),
                "清除后访问缓存不得残留迟到条目"
            );
            // ③ 月度内存三空 + 缓存三空 + 重新预热不复活
            {
                let inner = state.inner.lock().unwrap();
                let snapshot = inner.accounts.get("acc-w").cloned().unwrap();
                assert!(snapshot.monthly.is_none());
                assert!(snapshot.monthly_error.is_none());
                assert!(!snapshot.monthly_expired);
            }
            let cache = storage::load_cache("acc-w").unwrap();
            assert!(cache.monthly.is_none());
            assert!(!cache.monthly_expired);
            let state2 = AppState::new();
            {
                let inner = state2.inner.lock().unwrap();
                let snapshot2 = inner.accounts.get("acc-w").cloned().unwrap();
                assert!(snapshot2.monthly.is_none(), "重新预热不得复活");
                assert!(snapshot2.monthly_error.is_none());
                assert!(!snapshot2.monthly_expired);
            }
            // ④ 跨账号隔离：B 号 dummy 凭证不受影响
            assert_eq!(
                creds::load_web_refresh_token("acc-b3").unwrap().as_deref(),
                Some("dummy-refresh-b")
            );
            // ⑤ 清除完整返回后写入的合法新授权必须保留（防误删后续授权）
            creds::save_web_refresh_token("acc-w", "dummy-refresh-post").unwrap();
            assert_eq!(
                creds::load_web_refresh_token("acc-w").unwrap().as_deref(),
                Some("dummy-refresh-post")
            );

            // 清理 dummy 凭证与缓存条目（隔离 service 内，用完即删）
            for id in ["acc-w", "acc-b3"] {
                let _ = creds::clear_web_token(id);
                let _ = creds::clear_web_refresh_token(id);
            }
            WEB_ACCESS_CACHE.lock().unwrap().remove("acc-w");
        });

        cleanup_extra_key_env(&dir, &service, &["acc-w", "acc-b3"]);
    }

    #[test]
    fn extra_key_add_and_status_lists_masked_in_order() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let (dir, service) = setup_extra_key_env(vec![account("acc-x", "X")]);
        creds::save_api_key("acc-x", "sk-kimi-main-key-0001").unwrap();

        add_account_extra_key(
            "acc-x".to_string(),
            " sk-kimi-extra-key-0002 \n".to_string(),
        )
        .unwrap();
        add_account_extra_key("acc-x".to_string(), "sk-kimi-extra-key-0003".to_string()).unwrap();

        // 空白 trim 后按登记顺序落盘（与主 key 同一套校验语义）
        let stored = creds::load_api_key_extra("acc-x").unwrap();
        assert_eq!(
            stored,
            vec![
                "sk-kimi-extra-key-0002".to_string(),
                "sk-kimi-extra-key-0003".to_string()
            ]
        );
        // CredentialStatus 按登记顺序给出脱敏串
        let status = get_credential_status("acc-x".to_string());
        assert_eq!(
            status.api_key_extra_masked,
            vec!["sk-kimi-…0002".to_string(), "sk-kimi-…0003".to_string()]
        );

        cleanup_extra_key_env(&dir, &service, &["acc-x"]);
    }

    #[test]
    fn extra_key_add_rejects_duplicate_of_main() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let (dir, service) = setup_extra_key_env(vec![account("acc-x", "X")]);
        creds::save_api_key("acc-x", "sk-kimi-main-key-0001").unwrap();

        let err = add_account_extra_key("acc-x".to_string(), "sk-kimi-main-key-0001".to_string())
            .unwrap_err();
        assert_eq!(err, "该 Key 已配置为主 API Key，无需重复登记");
        // 拒绝不产生任何写入
        assert!(creds::load_api_key_extra("acc-x").unwrap().is_empty());

        cleanup_extra_key_env(&dir, &service, &["acc-x"]);
    }

    #[test]
    fn extra_key_add_rejects_duplicate_extra() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let (dir, service) = setup_extra_key_env(vec![account("acc-x", "X")]);

        add_account_extra_key("acc-x".to_string(), "sk-kimi-extra-key-0002".to_string()).unwrap();
        let err = add_account_extra_key("acc-x".to_string(), "sk-kimi-extra-key-0002".to_string())
            .unwrap_err();
        assert_eq!(err, "该 Key 已在额外 Key 列表中");
        assert_eq!(creds::load_api_key_extra("acc-x").unwrap().len(), 1);

        cleanup_extra_key_env(&dir, &service, &["acc-x"]);
    }

    #[test]
    fn extra_key_add_enforces_limit_five() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let (dir, service) = setup_extra_key_env(vec![account("acc-x", "X")]);

        for i in 1..=MAX_EXTRA_API_KEYS {
            add_account_extra_key("acc-x".to_string(), format!("sk-kimi-extra-key-{i:04}"))
                .unwrap();
        }
        let err = add_account_extra_key("acc-x".to_string(), "sk-kimi-extra-key-0006".to_string())
            .unwrap_err();
        assert_eq!(
            err,
            format!("每个账号最多登记 {MAX_EXTRA_API_KEYS} 把额外 Key")
        );
        assert_eq!(
            creds::load_api_key_extra("acc-x").unwrap().len(),
            MAX_EXTRA_API_KEYS
        );

        cleanup_extra_key_env(&dir, &service, &["acc-x"]);
    }

    #[test]
    fn extra_key_add_validates_by_provider() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let (dir, service) = setup_extra_key_env(vec![
            account("acc-k", "K"),
            deepseek_account("acc-d", "D"),
            glm_account("acc-g", "G"),
        ]);

        // Kimi：必须 sk-kimi- 前缀（复用主 key 同款校验）
        assert_eq!(
            add_account_extra_key("acc-k".to_string(), "sk-other".to_string()).unwrap_err(),
            INVALID_API_KEY_MESSAGE
        );
        add_account_extra_key("acc-k".to_string(), "sk-kimi-extra-key-0001".to_string()).unwrap();
        // DeepSeek：sk- 前缀即可（sk-kimi- 开头也含 sk-，与 set_api_key 语义一致）
        add_account_extra_key("acc-d".to_string(), "sk-kimi-extra-key-0001".to_string()).unwrap();
        assert_eq!(
            add_account_extra_key("acc-d".to_string(), "nope".to_string()).unwrap_err(),
            INVALID_DEEPSEEK_API_KEY_MESSAGE
        );
        // GLM：非空即可；空白拒绝
        add_account_extra_key("acc-g".to_string(), "abc.def".to_string()).unwrap();
        assert_eq!(
            add_account_extra_key("acc-g".to_string(), "   ".to_string()).unwrap_err(),
            INVALID_GLM_API_KEY_MESSAGE
        );

        cleanup_extra_key_env(&dir, &service, &["acc-k", "acc-d", "acc-g"]);
    }

    #[test]
    fn extra_key_add_unknown_account_errors() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let (dir, service) = setup_extra_key_env(vec![account("acc-x", "X")]);

        assert_eq!(
            add_account_extra_key("nope".to_string(), "sk-kimi-extra-key-0001".to_string())
                .unwrap_err(),
            "账号不存在"
        );

        cleanup_extra_key_env(&dir, &service, &["acc-x"]);
    }

    #[test]
    fn extra_key_remove_by_masked_roundtrip() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let (dir, service) = setup_extra_key_env(vec![account("acc-x", "X")]);
        creds::save_api_key("acc-x", "sk-kimi-main-key-0001").unwrap();
        add_account_extra_key("acc-x".to_string(), "sk-kimi-extra-key-0002".to_string()).unwrap();
        add_account_extra_key("acc-x".to_string(), "sk-kimi-extra-key-0003".to_string()).unwrap();

        // 按脱敏串移除（UI 只持有脱敏串）：移除第一个精确匹配，顺序保持
        remove_account_extra_key("acc-x".to_string(), "sk-kimi-…0002".to_string()).unwrap();
        assert_eq!(
            creds::load_api_key_extra("acc-x").unwrap(),
            vec!["sk-kimi-extra-key-0003".to_string()]
        );
        let status = get_credential_status("acc-x".to_string());
        assert_eq!(
            status.api_key_extra_masked,
            vec!["sk-kimi-…0003".to_string()]
        );
        // 再删同一脱敏串：已无匹配 → 报错
        assert!(
            remove_account_extra_key("acc-x".to_string(), "sk-kimi-…0002".to_string()).is_err()
        );

        cleanup_extra_key_env(&dir, &service, &["acc-x"]);
    }

    #[test]
    fn extra_key_remove_no_match_errors() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let (dir, service) = setup_extra_key_env(vec![account("acc-x", "X")]);

        // 空列表：报错
        let err =
            remove_account_extra_key("acc-x".to_string(), "sk-kimi-…zzzz".to_string()).unwrap_err();
        assert_eq!(err, "未找到该额外 Key（可能已被移除）");
        // 有列表但不匹配：报错且不产生任何写入
        add_account_extra_key("acc-x".to_string(), "sk-kimi-extra-key-0002".to_string()).unwrap();
        assert!(
            remove_account_extra_key("acc-x".to_string(), "sk-kimi-…9999".to_string()).is_err()
        );
        assert_eq!(creds::load_api_key_extra("acc-x").unwrap().len(), 1);

        cleanup_extra_key_env(&dir, &service, &["acc-x"]);
    }

    #[test]
    fn extra_key_remove_matches_short_key_fully_shown_mask() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        // 短 key（≤12 字符）脱敏 = 全显：按"脱敏串"移除必须精确相等，前缀不算命中
        let (dir, service) = setup_extra_key_env(vec![glm_account("acc-g", "G")]);
        add_account_extra_key("acc-g".to_string(), "abc".to_string()).unwrap();
        add_account_extra_key("acc-g".to_string(), "abc2".to_string()).unwrap();

        remove_account_extra_key("acc-g".to_string(), "abc".to_string()).unwrap();
        assert_eq!(
            creds::load_api_key_extra("acc-g").unwrap(),
            vec!["abc2".to_string()]
        );

        cleanup_extra_key_env(&dir, &service, &["acc-g"]);
    }

    // ---- save_settings 后端专属字段防篡改（背景 / 悬浮球位置）----

    #[test]
    fn managed_settings_are_output_only_at_the_ipc_boundary() {
        let dto = AppSettings::from(storage::Settings {
            background_image: Some("background.png".into()),
            background_preset: Some("night".into()),
            widget_x: Some(12.0),
            widget_y: Some(34.0),
            widget_dock_edge: Some("top".into()),
            ..Default::default()
        });
        let response = serde_json::to_value(dto).unwrap();
        let request = serde_json::from_value::<AppSettings>(response.clone()).unwrap();
        let received = serde_json::to_value(request).unwrap();
        for key in [
            "background_image",
            "background_preset",
            "widget_x",
            "widget_y",
            "widget_dock_edge",
        ] {
            assert!(!response[key].is_null(), "{key}");
            assert!(received[key].is_null(), "{key}");
        }
    }

    #[test]
    fn save_settings_merge_keeps_backend_only_fields_off_disk() {
        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let (dir, service) = setup_extra_key_env(vec![]);

        // 磁盘现状：合法背景图 + 预设 + 悬浮球拖拽落盘的位置三字段
        storage::save_settings(&storage::Settings {
            background_image: Some("background.png".to_string()),
            background_preset: Some("night".to_string()),
            widget_x: Some(120.5),
            widget_y: Some(88.0),
            widget_dock_edge: Some("left".to_string()),
            ..Default::default()
        })
        .unwrap();

        // webview 传来篡改值（背景绝对路径 / ../ 穿越、悬浮球位置伪造）：合并后磁盘现值原样保留
        let mut incoming = AppSettings::from(storage::Settings::default());
        incoming.background_image = Some("C:\\Windows\\System32\\drivers\\etc\\hosts".to_string());
        incoming.background_preset = Some("../evil".to_string());
        incoming.widget_x = Some(-9999.0);
        incoming.widget_y = Some(-9999.0);
        incoming.widget_dock_edge = Some("right".to_string());
        let merged = merge_settings_with_disk(incoming);
        assert_eq!(merged.background_image.as_deref(), Some("background.png"));
        assert_eq!(merged.background_preset.as_deref(), Some("night"));
        assert_eq!(merged.widget_x, Some(120.5));
        assert_eq!(merged.widget_y, Some(88.0));
        assert_eq!(merged.widget_dock_edge.as_deref(), Some("left"));

        cleanup_extra_key_env(&dir, &service, &[]);
    }

    // ---- save_settings 额外扫描目录校验（issue #57 上半）----

    #[test]
    fn sanitize_extra_scan_dirs_accepts_absolute_and_unc() {
        // 盘符绝对路径与 UNC 都合法；前后空白 trim 掉、纯空白行滤掉
        let dirs = vec![
            "  C:\\Users\\me\\.kimi-code  ".to_string(),
            "   ".to_string(),
            r"\\server\share\home\u\.kimi-code".to_string(),
        ];
        assert_eq!(
            sanitize_extra_scan_dirs(&dirs).unwrap(),
            vec![
                r"C:\Users\me\.kimi-code".to_string(),
                r"\\server\share\home\u\.kimi-code".to_string(),
            ]
        );
    }

    #[test]
    fn sanitize_extra_scan_dirs_rejects_relative_paths() {
        // 纯相对路径与 ..\ 穿越形态都拒绝
        assert!(sanitize_extra_scan_dirs(&["relative\\path".to_string()]).is_err());
        assert!(sanitize_extra_scan_dirs(&["..\\evil".to_string()]).is_err());
        // 失败不改输入的语义由调用方保证（save_settings 里 ? 提前返回，不落盘）
    }

    #[test]
    fn sanitize_extra_scan_dirs_dedupes_and_caps_at_ten() {
        // 空白行滤掉、重复条目保序去重
        let dirs = vec![
            "  ".to_string(),
            r"\\srv\a".to_string(),
            r"\\srv\a".to_string(),
            r"\\srv\b".to_string(),
        ];
        assert_eq!(
            sanitize_extra_scan_dirs(&dirs).unwrap(),
            vec![r"\\srv\a".to_string(), r"\\srv\b".to_string()]
        );

        // 上限：恰好 10 条通过，第 11 条拒绝
        let ten: Vec<String> = (0..MAX_EXTRA_SCAN_DIRS)
            .map(|i| format!(r"\\srv\share{i}"))
            .collect();
        assert_eq!(
            sanitize_extra_scan_dirs(&ten).unwrap().len(),
            MAX_EXTRA_SCAN_DIRS
        );
        let eleven: Vec<String> = (0..=MAX_EXTRA_SCAN_DIRS)
            .map(|i| format!(r"\\srv\share{i}"))
            .collect();
        assert!(sanitize_extra_scan_dirs(&eleven).is_err());
    }

    // ---- 设置窗口位置校正（离屏救回，2026-10-29）----

    /// 主屏 1920×1040 工作区 + 副屏在左（负坐标），窗口 650×700 物理像素
    fn demo_areas() -> (Vec<PhysRect>, PhysRect) {
        (
            vec![(0, 0, 1920, 1040), (-1920, 0, 1920, 1040)],
            (0, 0, 1920, 1040),
        )
    }

    #[test]
    fn position_fully_onscreen_primary_or_secondary_kept() {
        let (areas, primary) = demo_areas();
        // 完全在主屏 → 保留
        assert_eq!(
            corrected_window_position((100, 100, 650, 700), &areas, Some(primary)),
            None
        );
        // 完全在正常副屏（负坐标）→ 同样保留，不误伤多屏用户
        assert_eq!(
            corrected_window_position((-1800, 100, 650, 700), &areas, Some(primary)),
            None
        );
        // 恰好贴住工作区右下角（含端点）→ 完整在内，保留
        assert_eq!(
            corrected_window_position((1920 - 650, 1040 - 700, 650, 700), &areas, Some(primary)),
            None
        );
    }

    #[test]
    fn position_fully_offscreen_corrected_to_primary_center() {
        let (areas, primary) = demo_areas();
        // 完全离屏（远超任何显示器）→ 移到主屏工作区居中：(1920-650)/2=635,
        // (1040-700)/2=170
        assert_eq!(
            corrected_window_position((5000, 5000, 650, 700), &areas, Some(primary)),
            Some((635, 170))
        );
        // 负向离屏（副屏被拔掉后残留在原副屏位置）同样校正
        assert_eq!(
            corrected_window_position((-5000, -3000, 650, 700), &areas, Some(primary)),
            Some((635, 170))
        );
    }

    #[test]
    fn position_straddling_screen_edge_corrected() {
        let (areas, primary) = demo_areas();
        // 跨屏越界：起点在主屏但右缘出屏（100+650 > 1920? 用 1700 起点）
        // 1700+650=2350 > 1920 → 无效 → 校正
        assert_eq!(
            corrected_window_position((1700, 100, 650, 700), &areas, Some(primary)),
            Some((635, 170))
        );
        // 底部越界（任务栏区下方出界）：1000+700=1700 > 1040
        assert_eq!(
            corrected_window_position((100, 1000, 650, 700), &areas, Some(primary)),
            Some((635, 170))
        );
    }

    #[test]
    fn position_monitor_enumeration_failure_keeps_original() {
        // 显示器枚举失败（空工作区列表）→ 宁可不动也不瞎挪
        assert_eq!(
            corrected_window_position((5000, 5000, 650, 700), &[], None),
            None
        );
        assert_eq!(
            corrected_window_position((100, 100, 650, 700), &[], None),
            None
        );
    }

    #[test]
    fn position_correction_fallbacks_and_clamps() {
        let (areas, primary) = demo_areas();
        // 主屏信息缺失 → 回落列表首个工作区（此处同为主屏）
        assert_eq!(
            corrected_window_position((5000, 5000, 650, 700), &areas.clone(), None),
            Some((635, 170))
        );
        // 窗口比工作区大（不可能全进）→ 贴左上，不出负界
        let tiny = vec![(0, 0, 400, 300)];
        assert_eq!(
            corrected_window_position((5000, 5000, 650, 700), &tiny, Some((0, 0, 400, 300))),
            Some((0, 0))
        );
        // 奇数尺寸居中取整不越界：窗口 651 宽，(1920-651)/2=634（整数除法向下取整，
        // 634+651=1285 ≤ 1920；clamp 亦兜底）
        assert_eq!(
            corrected_window_position((9999, 9999, 651, 701), &areas, Some(primary)),
            Some(((1920 - 651) / 2, (1040 - 701) / 2))
        );
    }

    // ---- 数据来源与健康状态 ----

    /// 健康快照：能力表决定列哪些来源；每个来源按「上次成功时间 / 失败类别 / 凭证是否
    /// 已配置」给出状态。DeepSeek 的空配额占位不算数据，改看余额时间
    #[test]
    fn data_health_lists_sources_by_caps_with_state_and_age() {
        use kimicodebar::health::HealthState;
        use kimicodebar::local_usage::ScanHealth;

        let now = 1_800_000_000;
        let accounts = vec![
            account("k-1", "Kimi 号"),
            deepseek_account("d-1", "DS 号"),
            glm_account("g-1", "GLM 号"),
        ];
        let settings = settings_with_accounts(accounts, 20.0);
        let mut inner = Inner {
            loading: true,
            ..Inner::default()
        };
        // Kimi：配额 10 秒前成功；月度 1 小时前成功、登录态已过期
        inner.accounts.insert(
            "k-1".to_string(),
            AccountRuntime {
                last_quota: Some((quota_with_five_hour(87.0), now - 10)),
                monthly: Some(monthly_info(31.4)),
                monthly_fetched_at: Some(now - 3600),
                monthly_error_category: Some(ErrorCategory::Unauthorized),
                monthly_expired: true,
                ..Default::default()
            },
        );
        // DeepSeek：只有空配额占位（时间很旧）+ 余额 5 秒前成功
        inner.accounts.insert(
            "d-1".to_string(),
            AccountRuntime {
                last_quota: Some((KimiQuota::default(), now - 999_999)),
                last_balance: Some((deepseek_balance(true, 3.2), now - 5)),
                ..Default::default()
            },
        );
        // GLM：凭证被拒、从未成功
        inner.accounts.insert(
            "g-1".to_string(),
            AccountRuntime {
                error_category: Some(ErrorCategory::Unauthorized),
                quota_fetch: QuotaFetchStatus::Failed,
                ..Default::default()
            },
        );
        // Kimi 号与 GLM 号配了配额凭证、DeepSeek 号没有；没有任何账号配网页凭证
        let health = data_health_with(
            &inner,
            &settings,
            ScanHealth {
                last_scan_at: Some(now - 30),
                ..Default::default()
            },
            now,
            &|account, kind| {
                matches!(account.id.as_str(), "k-1" | "g-1") && kind == CredentialKind::Quota
            },
        );

        // 阈值复用既有周期：远端 = 自动刷新间隔（默认 5 分钟）；本地 = max(180 秒, 间隔)
        assert_eq!(health.now, now);
        assert!(health.loading);
        assert_eq!(health.remote_fresh_secs, 300);
        assert_eq!(health.local_fresh_secs, 300);
        assert_eq!(health.local_state, HealthState::Fresh);

        let kimi = &health.accounts[0];
        assert_eq!(kimi.account_name, "Kimi 号");
        assert_eq!(kimi.provider, Provider::Kimi);
        assert_eq!(kimi.quota.state, HealthState::Fresh);
        assert_eq!(kimi.quota.age_secs, Some(10));
        assert_eq!(kimi.quota.error, None);
        let monthly = kimi.monthly.as_ref().expect("Kimi 有月度来源");
        // 没配网页凭证但手上有旧数据：按年龄算陈旧，不说「未配置」
        assert_eq!(monthly.state, HealthState::Stale);
        assert_eq!(monthly.last_success_at, Some(now - 3600));
        assert_eq!(monthly.age_secs, Some(3600));
        assert_eq!(monthly.error, Some(ErrorCategory::Unauthorized));
        assert!(monthly.auth_expired);

        let deepseek = &health.accounts[1];
        assert_eq!(deepseek.provider, Provider::DeepSeek);
        assert!(deepseek.monthly.is_none(), "DeepSeek 没有月度来源，不列");
        assert_eq!(
            deepseek.quota.last_success_at,
            Some(now - 5),
            "空配额占位不算数据，看余额时间"
        );
        assert_eq!(deepseek.quota.state, HealthState::Fresh);

        let glm = &health.accounts[2];
        assert!(glm.monthly.is_none());
        assert_eq!(glm.quota.state, HealthState::Unavailable);
        assert_eq!(
            glm.quota.error,
            Some(ErrorCategory::Unauthorized),
            "失败类别透出，原始错误文案不出健康页"
        );
        assert_eq!(
            glm.quota.last_success_at, None,
            "从未成功的来源没有时间，也不得编一个"
        );

        // 序列化形态（契约见 types.ts）：类别与状态都是 snake_case，不含错误原文
        let json = serde_json::to_value(&health).unwrap();
        assert_eq!(json["accounts"][0]["provider"], "kimi");
        assert_eq!(json["accounts"][0]["monthly"]["state"], "stale");
        assert_eq!(json["accounts"][0]["monthly"]["auth_expired"], true);
        assert_eq!(json["accounts"][1]["quota"]["state"], "fresh");
        assert_eq!(json["accounts"][1]["monthly"], serde_json::Value::Null);
        assert_eq!(json["accounts"][2]["quota"]["state"], "unavailable");
        assert_eq!(
            json["accounts"][2]["quota"]["last_success_at"],
            serde_json::Value::Null
        );
        assert!(json.to_string().find("凭证无效或已过期").is_none());
    }

    /// 老用户升级：v1.12.0 的缓存没有月度成功时间。预热后健康页按「有数据、年龄未知」
    /// 报陈旧，不能说成从未成功；配额时间照常可用
    #[test]
    fn data_health_reads_v1120_cache_without_monthly_time() {
        use kimicodebar::health::HealthState;
        use kimicodebar::local_usage::ScanHealth;

        let _guard = EXTRA_KEY_ENV_LOCK.lock().unwrap();
        let acc = account("acc-legacy", "老账号");
        let acc_id = acc.id.clone();
        let (dir, service) = setup_extra_key_env(vec![acc]);
        // v1.12.0 的 cache-<id>.json 形状：没有 monthly_fetched_at 字段
        std::fs::write(
            dir.join(format!("cache-{acc_id}.json")),
            serde_json::json!({
                "quota": quota_with_five_hour(87.0),
                "fetched_at": 1_700_000_000,
                "monthly": { "total_pct": 31.4, "kimi_pct": 30.0, "code_pct": 1.4 },
                "monthly_expired": false
            })
            .to_string(),
        )
        .unwrap();

        let state = AppState::new();
        let health = {
            let settings = storage::load_settings().unwrap();
            let inner = state.inner.lock().unwrap();
            data_health_with(
                &inner,
                &settings,
                ScanHealth::default(),
                1_700_000_100,
                &|_, _| true,
            )
        };
        let legacy = &health.accounts[0];
        assert_eq!(legacy.quota.state, HealthState::Fresh);
        assert_eq!(legacy.quota.last_success_at, Some(1_700_000_000));
        let monthly = legacy.monthly.as_ref().unwrap();
        assert_eq!(monthly.state, HealthState::Stale, "有数据、年龄未知 → 陈旧");
        assert_eq!(monthly.last_success_at, None, "不得拿配额时间冒充月度时间");
        assert_eq!(monthly.age_secs, None);
        assert_eq!(health.local_state, HealthState::Never, "还没扫描过");

        cleanup_extra_key_env(&dir, &service, &[&acc_id]);
    }
}
