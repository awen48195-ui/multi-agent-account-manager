#[cfg(desktop)]
mod browser_bridge;
mod desktop_tools;
mod doc_extract;
mod extensions;
mod group_orchestrator;
mod group_transport;
#[cfg(desktop)]
mod im_channel;
#[cfg(desktop)]
mod mcp_bridge;
mod note_agent;
mod observability;
mod platform;
mod protocol_client;
mod protocol_cue;
mod protocol_dot;
mod protocol_gemini;
mod protocol_hark;
mod protocol_muse;
mod protocol_xiaodou;
mod providers;
mod proxy_bridge;
mod self_hosted_sync;
mod session_manager;
mod singbox_sidecar;
mod site_adapters;
mod storage;
mod sync_bundle;
mod updater;

use platform::ProxyTestResult;
use session_manager::{
  CachedMediaPayload, ImportSyncBundleResponse, ManagerSnapshot, ScanQrResult, SessionManager,
  APP_TITLE,
};
use site_adapters::SiteAdaptersSnapshot;
use storage::{
  AccountKey, BrowserBridgeStatus, ComputerUseSettings, ExternalAgentKind,
  GroupMemberRole, GroupSharedSkill, GroupWorkflowMode, ImChannelConfig, ImChannelRuntimeStatus,
  ImWechatQrPollResult, ImWechatQrStartResult, LocalMcpStatus, McpServerConfig, McpToolTestResult,
  SubscriptionNode,
};
use sync_bundle::{
  CloudSyncConfigQrResult, CloudSyncPushResult, CloudSyncRequestConfig, CloudSyncTestResult,
  ExportSyncBundleResponse, LanSyncShareInfo, WebDavPushResult, WebDavTestResult,
};
#[cfg(desktop)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, State};
use updater::{InstallUpdateOutcome, InstallUpdateRequest, UpdateCheckResult};

#[cfg(desktop)]
static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);

#[cfg(desktop)]
static MANAGER_UI_MOUNTED: AtomicBool = AtomicBool::new(false);

/// 关闭时若优雅退出被卡住（如 WebView2 异常），兜底强制结束进程，保证窗口一定能关。
#[cfg(desktop)]
fn force_exit_fallback(delay_ms: u64) {
  std::thread::spawn(move || {
    std::thread::sleep(std::time::Duration::from_millis(delay_ms));
    std::process::exit(0);
  });
}

#[cfg(all(desktop, windows))]
fn qiang_running_lock_path(app: &tauri::AppHandle) -> Option<std::path::PathBuf> {
  app
    .path()
    .app_local_data_dir()
    .or_else(|_| app.path().app_data_dir())
    .ok()
    .map(|d| d.join("nativepool.running"))
}

#[cfg(all(desktop, windows))]
fn clear_qiang_running_lock(app: &tauri::AppHandle) {
  if let Some(p) = qiang_running_lock_path(app) {
    let mine = std::process::id().to_string();
    if let Ok(text) = std::fs::read_to_string(&p) {
      if text.trim() == mine {
        let _ = std::fs::remove_file(p);
      }
    }
  }
}

#[cfg(all(desktop, windows))]
fn windows_pid_alive(pid: u32) -> bool {
  if pid == 0 {
    return false;
  }
  #[link(name = "kernel32")]
  extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut std::ffi::c_void;
    fn GetExitCodeProcess(process: *mut std::ffi::c_void, code: *mut u32) -> i32;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
  }
  const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
  const STILL_ACTIVE: u32 = 259;
  unsafe {
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if h.is_null() {
      return false;
    }
    let mut code: u32 = 0;
    let ok = GetExitCodeProcess(h, &mut code);
    CloseHandle(h);
    ok != 0 && code == STILL_ACTIVE
  }
}

#[derive(Default)]
struct QiangSessionState {
  base_url: Mutex<Option<String>>,
  cookie: Mutex<Option<String>>,
  client: Mutex<Option<reqwest::Client>>,
}

// 复用同一个 HTTP 客户端与连接池（之前每次调用都新建客户端 → 每次重新 TLS 握手，弱网下单次请求多 1 秒左右）
fn qiang_http_client(state: &Arc<QiangSessionState>) -> Result<reqwest::Client, String> {
  let mut guard = state.client.lock().unwrap();
  if let Some(client) = guard.as_ref() {
    return Ok(client.clone());
  }
  let client = platform::new_reqwest_client_builder()
    .build()
    .map_err(|e| e.to_string())?;
  *guard = Some(client.clone());
  Ok(client)
}

fn qiang_http_error(status: reqwest::StatusCode, body: &str) -> String {
  let detail = serde_json::from_str::<serde_json::Value>(body)
    .ok()
    .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
    .unwrap_or_else(|| body.trim().chars().take(240).collect());
  if detail.is_empty() {
    format!("QiangAI 返回 {status}")
  } else {
    detail
  }
}

#[tauri::command]
async fn qiang_login(
  state: State<'_, Arc<QiangSessionState>>,
  server_url: String,
  username: String,
  password: String,
) -> Result<serde_json::Value, String> {
  let base = server_url.trim().trim_end_matches('/').to_string();
  if !base.starts_with("http://") && !base.starts_with("https://") {
    return Err("QiangAI 地址必须以 http:// 或 https:// 开头".to_string());
  }
  let client = qiang_http_client(state.inner())?;
  let response = client
    .post(format!("{base}/api/login"))
    .json(&serde_json::json!({ "username": username, "password": password }))
    .send()
    .await
    .map_err(|e| format!("连接 QiangAI 失败：{e}"))?;
  let status = response.status();
  let session_cookie = response
    .headers()
    .get_all(reqwest::header::SET_COOKIE)
    .iter()
    .filter_map(|v| v.to_str().ok())
    .filter_map(|raw| {
      let first = raw.split(';').next().unwrap_or("").trim();
      first.strip_prefix("viora_session=").map(|token| format!("viora_session={token}"))
    })
    .next();
  let body = response.text().await.map_err(|e| e.to_string())?;
  if !status.is_success() {
    return Err(qiang_http_error(status, &body));
  }
  let session_cookie = session_cookie.ok_or_else(|| "QiangAI 登录未返回会话 Cookie".to_string())?;
  let value: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
  let user = value.get("user").cloned().unwrap_or(serde_json::Value::Null);
  *state.base_url.lock().unwrap() = Some(base);
  *state.cookie.lock().unwrap() = Some(session_cookie);
  Ok(serde_json::json!({ "user": user }))
}

#[tauri::command]
async fn qiang_fetch_accounts(
  state: State<'_, Arc<QiangSessionState>>,
) -> Result<serde_json::Value, String> {
  let base = state.base_url.lock().unwrap().clone().ok_or_else(|| "请先连接 QiangAI".to_string())?;
  let cookie = state.cookie.lock().unwrap().clone().ok_or_else(|| "会话已失效，请重新登录".to_string())?;
  let client = qiang_http_client(state.inner())?;
  let response = client
    .get(format!("{base}/api/muse/desktop-client-accounts"))
    .header(reqwest::header::COOKIE, cookie)
    .send()
    .await
    .map_err(|e| format!("读取分配失败：{e}"))?;
  let status = response.status();
  let body = response.text().await.map_err(|e| e.to_string())?;
  if !status.is_success() {
    return Err(qiang_http_error(status, &body));
  }
  serde_json::from_str(&body).map_err(|e| e.to_string())
}

#[tauri::command]
async fn qiang_fetch_bundle(state: State<'_, Arc<QiangSessionState>>) -> Result<String, String> {
  let base = state.base_url.lock().unwrap().clone().ok_or_else(|| "请先连接 QiangAI".to_string())?;
  let cookie = state.cookie.lock().unwrap().clone().ok_or_else(|| "会话已失效，请重新登录".to_string())?;
  let client = qiang_http_client(state.inner())?;
  let response = client
    .get(format!("{base}/api/muse/desktop-bundle.maam"))
    .header(reqwest::header::COOKIE, cookie)
    .send()
    .await
    .map_err(|e| format!("下载原生号包失败：{e}"))?;
  let status = response.status();
  let body = response.text().await.map_err(|e| e.to_string())?;
  if !status.is_success() {
    return Err(qiang_http_error(status, &body));
  }
  Ok(body)
}

/// 只下载用户勾选的号：POST /api/muse/desktop-bundle.maam {ids}
#[tauri::command]
async fn qiang_fetch_bundle_selected(
  state: State<'_, Arc<QiangSessionState>>,
  ids: Vec<String>,
) -> Result<String, String> {
  let base = state.base_url.lock().unwrap().clone().ok_or_else(|| "请先连接 QiangAI".to_string())?;
  let cookie = state.cookie.lock().unwrap().clone().ok_or_else(|| "会话已失效，请重新登录".to_string())?;
  let client = qiang_http_client(state.inner())?;
  let response = client
    .post(format!("{base}/api/muse/desktop-bundle.maam"))
    .header(reqwest::header::COOKIE, cookie)
    .json(&serde_json::json!({ "ids": ids }))
    .send()
    .await
    .map_err(|e| format!("下载所选号包失败：{e}"))?;
  let status = response.status();
  let body = response.text().await.map_err(|e| e.to_string())?;
  if !status.is_success() {
    return Err(qiang_http_error(status, &body));
  }
  Ok(body)
}

/// 账号池登录探测：读取该号 WebView2 Cookie，返回是否已登录、邮箱、额度、Cookie 列表。
#[cfg(windows)]
#[tauri::command]
async fn qiang_probe_account(
  app: tauri::AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  uuid: String,
) -> Result<serde_json::Value, String> {
  mgr.qiang_probe_login(&app, &uuid).await
}

/// 成品库：在该号原生 WebView2 页面里执行 JS 并返回字符串（自动保存/抓成品用）。
#[cfg(windows)]
#[tauri::command]
async fn qiang_chat_eval(
  app: tauri::AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  uuid: String,
  js: String,
) -> Result<String, String> {
  mgr.qiang_eval_in_account(&app, &uuid, &js).await
}

/// 账号池会员端一键更新：查询线上最新安装包版本。
#[cfg(windows)]
fn qiang_version_parts(raw: &str) -> Vec<u64> {
  raw
    .trim()
    .trim_start_matches(['v', 'V'])
    .split('.')
    .map(|seg| {
      seg.trim()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse::<u64>()
        .unwrap_or(0)
    })
    .collect()
}

#[cfg(windows)]
fn qiang_is_newer_version(latest: &str, current: &str) -> bool {
  let l = qiang_version_parts(latest);
  let c = qiang_version_parts(current);
  let max_len = l.len().max(c.len());
  for i in 0..max_len {
    let lv = *l.get(i).unwrap_or(&0);
    let cv = *c.get(i).unwrap_or(&0);
    if lv != cv {
      return lv > cv;
    }
  }
  false
}

#[cfg(windows)]
async fn qiang_latest_installer_info(base: &str) -> Result<(String, u64), String> {
  let client = platform::new_reqwest_client_builder()
    .build()
    .map_err(|e| e.to_string())?;
  let response = client
    .get(format!("{base}/api/qiang/native-installer-info"))
    .send()
    .await
    .map_err(|e| format!("检查更新失败：{e}"))?;
  let status = response.status();
  let body = response.text().await.map_err(|e| e.to_string())?;
  if !status.is_success() {
    return Err(qiang_http_error(status, &body));
  }
  let value: serde_json::Value =
    serde_json::from_str(&body).map_err(|e| format!("解析更新信息失败：{e}"))?;
  let version = value
    .get("version")
    .and_then(|v| v.as_str())
    .unwrap_or("")
    .trim()
    .trim_start_matches(['v', 'V'])
    .to_string();
  if version.is_empty() {
    return Err("服务器没有返回最新版本号".to_string());
  }
  let size = value.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
  Ok((version, size))
}

#[cfg(windows)]
#[tauri::command]
async fn qiang_check_update(
  state: State<'_, Arc<QiangSessionState>>,
) -> Result<serde_json::Value, String> {
  let base = state
    .base_url
    .lock()
    .unwrap()
    .clone()
    .ok_or_else(|| "请先连接 QiangAI".to_string())?;
  let (latest, size) = qiang_latest_installer_info(&base).await?;
  let current = env!("CARGO_PKG_VERSION").to_string();
  Ok(serde_json::json!({
    "currentVersion": current,
    "latestVersion": latest,
    "hasUpdate": qiang_is_newer_version(&latest, &current),
    "size": size,
  }))
}

/// 下载线上最新安装包并静默覆盖安装，安装器完成后自动重启客户端。
#[cfg(windows)]
#[tauri::command]
async fn qiang_install_update(
  app: tauri::AppHandle,
  state: State<'_, Arc<QiangSessionState>>,
) -> Result<serde_json::Value, String> {
  let base = state
    .base_url
    .lock()
    .unwrap()
    .clone()
    .ok_or_else(|| "请先连接 QiangAI".to_string())?;
  let (latest, _size) = qiang_latest_installer_info(&base).await?;
  let current = env!("CARGO_PKG_VERSION").to_string();
  if !qiang_is_newer_version(&latest, &current) {
    return Err(format!("当前已是最新版本 v{current}"));
  }
  let client = platform::new_reqwest_client_builder()
    .build()
    .map_err(|e| e.to_string())?;
  let response = client
    .get(format!("{base}/api/qiang/native-installer"))
    .send()
    .await
    .map_err(|e| format!("下载更新包失败：{e}"))?;
  let status = response.status();
  if !status.is_success() {
    let body = response.text().await.unwrap_or_default();
    return Err(qiang_http_error(status, &body));
  }
  let bytes = response
    .bytes()
    .await
    .map_err(|e| format!("下载更新包中断：{e}"))?;
  if bytes.len() < 1024 || &bytes[..2] != b"MZ" {
    return Err("更新包下载不完整，请重试".to_string());
  }
  let dir = std::env::temp_dir().join("qiang-native-update");
  std::fs::create_dir_all(&dir).map_err(|e| format!("创建更新目录失败：{e}"))?;
  let setup = dir.join(format!("QiangAI-Native-Pool-Setup-{latest}.exe"));
  std::fs::write(&setup, &bytes).map_err(|e| format!("保存更新包失败：{e}"))?;
  #[cfg(windows)]
  {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x00000008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
    std::process::Command::new(&setup)
      .args(["/S", "/UPDATE", "/R"])
      .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
      .spawn()
      .map_err(|e| format!("启动安装程序失败：{e}"))?;
  }
  let app_handle = app.clone();
  tauri::async_runtime::spawn(async move {
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    app_handle.exit(0);
  });
  Ok(serde_json::json!({
    "ok": true,
    "version": latest,
    "status": "restarting",
  }))
}

#[tauri::command]
async fn qiang_logout(state: State<'_, Arc<QiangSessionState>>) -> Result<(), String> {
  *state.base_url.lock().unwrap() = None;
  *state.cookie.lock().unwrap() = None;
  Ok(())
}

/// 通用 qiang-ai API 转发（带已登录会话 Cookie）。用于多屏工作台的窗口列表、
/// 上号、分配、画面操作等；method=GET 或 POST，body 为 JSON 字符串。
#[tauri::command]
async fn qiang_api(
  state: State<'_, Arc<QiangSessionState>>,
  path: String,
  method: String,
  body: Option<String>,
) -> Result<serde_json::Value, String> {
  let base = state.base_url.lock().unwrap().clone().ok_or_else(|| "请先连接 QiangAI".to_string())?;
  let cookie = state.cookie.lock().unwrap().clone().ok_or_else(|| "会话已失效，请重新登录".to_string())?;
  if !path.starts_with("/api/") {
    return Err("非法接口路径".to_string());
  }
  let client = qiang_http_client(state.inner())?;
  let url = format!("{base}{path}");
  let mut req = match method.to_uppercase().as_str() {
    "POST" => {
      let mut r = client.post(url);
      if let Some(b) = body.as_ref() { r = r.body(b.clone()).header(reqwest::header::CONTENT_TYPE, "application/json"); }
      r
    }
    "PATCH" => {
      let mut r = client.patch(url);
      if let Some(b) = body.as_ref() { r = r.body(b.clone()).header(reqwest::header::CONTENT_TYPE, "application/json"); }
      r
    }
    "DELETE" => {
      let mut r = client.delete(url);
      if let Some(b) = body.as_ref() { r = r.body(b.clone()).header(reqwest::header::CONTENT_TYPE, "application/json"); }
      r
    }
    _ => client.get(url),
  };
  req = req.header(reqwest::header::COOKIE, cookie);
  let response = req.send().await.map_err(|e| format!("请求失败：{e}"))?;
  let status = response.status();
  let text = response.text().await.map_err(|e| e.to_string())?;
  if !status.is_success() {
    return Err(qiang_http_error(status, &text));
  }
  if text.trim().is_empty() {
    return Ok(serde_json::Value::Null);
  }
  serde_json::from_str(&text).map_err(|e| format!("解析响应失败：{e}"))
}

/// 拉取分配号画面单帧，返回 data:image/jpeg;base64,... 供前端 <img> 显示。
/// 图片接口需要会话 Cookie，浏览器 <img> 无法带，故由 Rust 侧代理。
#[tauri::command]
async fn qiang_wall_jpg(
  state: State<'_, Arc<QiangSessionState>>,
  profile_id: String,
) -> Result<String, String> {
  use base64::Engine;
  let base = state.base_url.lock().unwrap().clone().ok_or_else(|| "请先连接 QiangAI".to_string())?;
  let cookie = state.cookie.lock().unwrap().clone().ok_or_else(|| "会话已失效，请重新登录".to_string())?;
  let client = qiang_http_client(state.inner())?;
  let enc = url::form_urlencoded::Serializer::new(String::new())
    .append_pair("profileId", &profile_id).finish();
  let url = format!("{base}/api/muse/desktop-wall.jpg?{enc}");
  let response = client.get(url).header(reqwest::header::COOKIE, cookie)
    .send().await.map_err(|e| format!("拉取画面失败：{e}"))?;
  let status = response.status();
  if !status.is_success() {
    let text = response.text().await.unwrap_or_default();
    return Err(qiang_http_error(status, &text));
  }
  let bytes = response.bytes().await.map_err(|e| e.to_string())?;
  let b64 = base64::engine::general_purpose::STANDARD.encode(bytes.as_ref());
  Ok(format!("data:image/jpeg;base64,{b64}"))
}

/// 成品库：带登录 Cookie 拉取资产数据，返回 data URL 供预览/缩略图显示。
#[tauri::command]
async fn qiang_asset_data(
  state: State<'_, Arc<QiangSessionState>>,
  asset_id: String,
  width: Option<u32>,
) -> Result<String, String> {
  use base64::Engine;
  if !asset_id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
    return Err("素材标识无效".to_string());
  }
  let base = state.base_url.lock().unwrap().clone().ok_or_else(|| "请先连接 QiangAI".to_string())?;
  let cookie = state.cookie.lock().unwrap().clone().ok_or_else(|| "会话已失效，请重新登录".to_string())?;
  let client = qiang_http_client(state.inner())?;
  let mut url = format!("{base}/api/assets/{asset_id}/media");
  if let Some(w) = width { url.push_str(&format!("?w={w}")); }
  let response = client.get(url).header(reqwest::header::COOKIE, cookie)
    .send().await.map_err(|e| format!("读取成品失败：{e}"))?;
  let status = response.status();
  if !status.is_success() {
    let text = response.text().await.unwrap_or_default();
    return Err(qiang_http_error(status, &text));
  }
  let ct = response.headers().get(reqwest::header::CONTENT_TYPE)
    .and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream")
    .split(';').next().unwrap_or("application/octet-stream").trim().to_string();
  let bytes = response.bytes().await.map_err(|e| e.to_string())?;
  if bytes.len() > 48 * 1024 * 1024 {
    return Err("文件较大，请直接点「下载到电脑」".to_string());
  }
  let b64 = base64::engine::general_purpose::STANDARD.encode(bytes.as_ref());
  Ok(format!("data:{ct};base64,{b64}"))
}

/// 成品库：把资产下载到用户选择的电脑目录（原片不裁剪）。
#[tauri::command]
async fn qiang_asset_download(
  state: State<'_, Arc<QiangSessionState>>,
  asset_id: String,
  directory: String,
  file_name: Option<String>,
) -> Result<String, String> {
  if !asset_id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
    return Err("素材标识无效".to_string());
  }
  let base = state.base_url.lock().unwrap().clone().ok_or_else(|| "请先连接 QiangAI".to_string())?;
  let cookie = state.cookie.lock().unwrap().clone().ok_or_else(|| "会话已失效，请重新登录".to_string())?;
  let dir = std::path::PathBuf::from(directory.trim());
  if !dir.is_absolute() {
    return Err("保存目录无效".to_string());
  }
  std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败：{e}"))?;
  let client = qiang_http_client(state.inner())?;
  let url = format!("{base}/api/assets/{asset_id}/media?download=1&trim=0");
  let response = client.get(url).header(reqwest::header::COOKIE, cookie)
    .send().await.map_err(|e| format!("下载失败：{e}"))?;
  let status = response.status();
  if !status.is_success() {
    let text = response.text().await.unwrap_or_default();
    return Err(qiang_http_error(status, &text));
  }
  let bytes = response.bytes().await.map_err(|e| format!("读取文件失败：{e}"))?;
  let raw_name = file_name.unwrap_or_default();
  let cleaned: String = raw_name.chars().map(|c| {
    if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\n' | '\r' | '\t') { '_' } else { c }
  }).collect();
  let cleaned = cleaned.trim().trim_matches('.').to_string();
  let fallback = format!("asset-{}.mp4", &asset_id[..asset_id.len().min(8)]);
  let base_name = if cleaned.is_empty() { fallback } else { cleaned };
  let p = std::path::Path::new(&base_name);
  let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("asset").to_string();
  let ext = p.extension().and_then(|s| s.to_str()).map(|s| format!(".{s}")).unwrap_or_default();
  let mut target = dir.join(&base_name);
  let mut n = 1;
  while target.exists() && n < 500 {
    target = dir.join(format!("{stem} ({n}){ext}"));
    n += 1;
  }
  std::fs::write(&target, &bytes).map_err(|e| format!("写入文件失败：{e}"))?;
  Ok(target.to_string_lossy().to_string())
}

/// 把 N 个号以原生 WebView2 平铺到主窗口（1/2/4 分屏）。
/// uuids: 号 UUID 列表；cols: 每行几列。坐标按主窗口实际尺寸自动计算。
#[tauri::command]
#[cfg(desktop)]
async fn qiang_tile(
  app: tauri::AppHandle,
  state: State<'_, Arc<QiangSessionState>>,
  uuids: Vec<String>,
  cols: usize,
  offset_x: Option<f64>,
) -> Result<usize, String> {
  use tauri::Manager;
  let _ = &state;
  let mgr = app.try_state::<Arc<SessionManager>>()
    .ok_or_else(|| "号池未就绪".to_string())?;
  let mgr = (*mgr).clone();
  let win = app.get_window("main").ok_or_else(|| "主窗口不存在".to_string())?;
  let phys = win.inner_size().map_err(|e| e.to_string())?;
  let scale = win.scale_factor().unwrap_or(1.0);
  if scale <= 0.0 { return Err("窗口缩放异常".to_string()); }
  let (ww, wh) = (phys.width as f64 / scale, phys.height as f64 / scale);
  // 左侧偏移：多屏工作室（总览）传 0 铺满；其它视图保留侧栏宽度。
  // 顶部留出系统标题栏 + 两行顶栏（96px）+ 余量，确保原生窗口盖不住 tab/分屏控件。
  let ox = offset_x.unwrap_or(356.0_f64);
  let oy = 104.0_f64;
  let gap = 10.0_f64;
  let label_h = 36.0_f64;
  let (aw, ah) = ((ww - ox - 24.0).max(320.0), (wh - oy - 24.0).max(240.0));
  let cols = cols.clamp(1, 2);
  let rows = ((uuids.len() + cols - 1) / cols).max(1);
  let (cw, ch) = (aw / cols as f64, ah / rows as f64);
  let specs: Vec<session_manager::DesktopWebviewRectSpec> = uuids.into_iter().enumerate()
    .map(|(i, uuid)| session_manager::DesktopWebviewRectSpec {
      provider_id: "muse".to_string(), uuid,
      x: ox + (i % cols) as f64 * cw + gap / 2.0,
      y: oy + (i / cols) as f64 * ch + label_h,
      width: cw - gap, height: ch - label_h - gap,
      zoom_percent: None,
    }).collect();
  let n = specs.len();
  // 先收起之前单号视图，否则上次点击的号原生画面会残留在平铺格子后面。
  mgr.clear_active_slot_for_tile(&app).await;
  mgr.set_extra_desktop_webviews(&app, specs, false).await?;
  Ok(n)
}

/// 取消原生 WebView 平铺，回到图片预览模式。
#[tauri::command]
#[cfg(desktop)]
async fn qiang_untile(app: tauri::AppHandle) -> Result<(), String> {
  let mgr = app.try_state::<Arc<SessionManager>>()
    .ok_or_else(|| "号池未就绪".to_string())?;
  let mgr = (*mgr).clone();
  mgr.set_extra_desktop_webviews(&app, Vec::new(), true).await
}

/// 收起所有原生 Muse 窗口（前台号 + 平铺号），回到 QiangAI 工作台。
/// 点左侧号切窗口前会先调用它清掉旧窗口；「返回工作台」按钮与快捷键也走这里。
#[tauri::command]
#[cfg(desktop)]
async fn qiang_back(app: tauri::AppHandle) -> Result<(), String> {
  let mgr = app.try_state::<Arc<SessionManager>>()
    .ok_or_else(|| "号池未就绪".to_string())?;
  let mgr = (*mgr).clone();
  mgr.back_to_workbench(&app).await
}

/// 设置常驻白名单：白名单内（绑定给自己的）号保持常驻；其它号只在打开时临时创建。
#[tauri::command]
#[cfg(desktop)]
async fn qiang_set_warm_keep(app: tauri::AppHandle, uuids: Vec<String>) -> Result<usize, String> {
  let mgr = app.try_state::<Arc<SessionManager>>()
    .ok_or_else(|| "号池未就绪".to_string())?;
  let mgr = (*mgr).clone();
  Ok(mgr.set_warm_keep_uuids(&app, uuids).await)
}

#[tauri::command]
#[cfg(not(desktop))]
async fn qiang_set_warm_keep(_uuids: Vec<String>) -> Result<usize, String> {
  Ok(0)
}

/// 平铺窗口卡住时重载单个号的原生画面。
#[tauri::command]
#[cfg(desktop)]
async fn qiang_reload_tile(
  app: tauri::AppHandle,
  provider_id: String,
  uuid: String,
) -> Result<(), String> {
  let mgr = app.try_state::<Arc<SessionManager>>()
    .ok_or_else(|| "号池未就绪".to_string())?;
  let mgr = (*mgr).clone();
  mgr.reload_desktop_webview(&app, &provider_id, &uuid).await
}

/// 设置视频/图片保存目录（只改目录，不影响其它设置）。
#[tauri::command]
#[cfg(desktop)]
async fn qiang_set_download_dir(
  mgr: State<'_, Arc<SessionManager>>,
  directory: Option<String>,
) -> Result<Option<String>, String> {
  mgr.set_download_directory(directory).await
}

/// 打开用户选择的保存目录。
#[tauri::command]
#[cfg(desktop)]
async fn qiang_open_download_dir(directory: Option<String>) -> Result<(), String> {
  use std::path::PathBuf;
  let path = directory
    .map(PathBuf::from)
    .filter(|path| path.is_absolute() && path.is_dir())
    .ok_or_else(|| "请先点「保存位置」选择目录".to_string())?;
  #[cfg(windows)]
  {
    std::process::Command::new("explorer")
      .arg(&path)
      .spawn()
      .map_err(|e| format!("打开目录失败：{e}"))?;
  }
  #[cfg(target_os = "macos")]
  {
    std::process::Command::new("open")
      .arg(&path)
      .spawn()
      .map_err(|e| format!("打开目录失败：{e}"))?;
  }
  #[cfg(not(any(windows, target_os = "macos")))]
  {
    std::process::Command::new("xdg-open")
      .arg(&path)
      .spawn()
      .map_err(|e| format!("打开目录失败：{e}"))?;
  }
  Ok(())
}

/// 下载原生号包：弹出保存框并把加密包写到用户选的路径。
#[tauri::command]
#[cfg(desktop)]
async fn qiang_save_bundle(
  app: tauri::AppHandle,
  state: State<'_, Arc<QiangSessionState>>,
  ids: Option<Vec<String>>,
) -> Result<bool, String> {
  use tauri_plugin_dialog::DialogExt;
  let text = match ids {
    Some(ids) if !ids.is_empty() => qiang_fetch_bundle_selected(state, ids).await?,
    _ => qiang_fetch_bundle(state).await?,
  };
  let (sender, receiver) = tokio::sync::oneshot::channel();
  app.dialog().file().save_file(move |path| { let _ = sender.send(path); });
  let picked = receiver.await.map_err(|_| "无法打开保存框".to_string())?;
  let Some(fp) = picked else { return Ok(false); };
  let path = fp.into_path().map_err(|e| format!("路径无效：{e}"))?;
  std::fs::write(&path, text.as_bytes()).map_err(|e| format!("保存失败：{e}"))?;
  Ok(true)
}

/// 导入原生号包：弹窗选择 .maam / .json 号包文件，读入文本后走号包导入恢复登录态。
#[tauri::command]
#[cfg(desktop)]
async fn qiang_import_bundle(
  app: tauri::AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  passphrase: String,
) -> Result<serde_json::Value, String> {
  use tauri_plugin_dialog::DialogExt;
  let (sender, receiver) = tokio::sync::oneshot::channel();
  app.dialog().file().pick_file(move |path| { let _ = sender.send(path); });
  let picked = receiver.await.map_err(|_| "无法打开文件选择框".to_string())?;
  let Some(fp) = picked else {
    return Ok(serde_json::json!({ "imported": 0 }));
  };
  let path = fp.into_path().map_err(|e| format!("路径无效：{e}"))?;
  let text = std::fs::read_to_string(&path)
    .map_err(|e| format!("读取号包失败：{e}"))?;
  let res = mgr
    .import_sync_bundle(&app, text, passphrase, true, false)
    .await
    .map_err(|e| format!("导入号包失败：{e}"))?;
  let imported = res.summary.added_accounts
    + res.summary.updated_accounts
    + res.summary.imported_cookie_accounts;
  Ok(serde_json::json!({ "imported": imported }))
}

/// 直接导入服务端下发的号包文本（不弹文件框）：新建号后只导入这一个新号，
/// 避免整包重导把所有号都排队预热一遍，点击后立刻能看到原生登录页。
#[tauri::command]
#[cfg(desktop)]
async fn qiang_import_bundle_text(
  app: tauri::AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  bundle_text: String,
  passphrase: String,
) -> Result<serde_json::Value, String> {
  let res = mgr
    .import_sync_bundle(&app, bundle_text, passphrase, true, false)
    .await
    .map_err(|e| format!("导入号包失败：{e}"))?;
  let imported = res.summary.added_accounts
    + res.summary.updated_accounts
    + res.summary.imported_cookie_accounts;
  Ok(serde_json::json!({ "imported": imported }))
}

/// 打开 qiang-ai 管理后台窗口（上号/分配/账号池），复用已登录的会话 Cookie。
/// 仅管理员使用：成员端登录态本身无管理权限，接口会拒绝。
#[tauri::command]
#[cfg(desktop)]
async fn qiang_open_admin(
  app: tauri::AppHandle,
  state: State<'_, Arc<QiangSessionState>>,
) -> Result<(), String> {
  use tauri::Manager;
  let base = state.base_url.lock().unwrap().clone().ok_or_else(|| "请先连接 QiangAI".to_string())?;
  let cookie_raw = state.cookie.lock().unwrap().clone().ok_or_else(|| "会话已失效，请重新登录".to_string())?;

  if let Some(win) = app.get_webview_window("qiang_admin") {
    let _ = win.show();
    let _ = win.set_focus();
    return Ok(());
  }

  let url = base.clone();
  let host = url
    .trim_start_matches("https://")
    .trim_start_matches("http://")
    .split('/')
    .next()
    .unwrap_or("")
    .to_string();
  if host.is_empty() {
    return Err("QiangAI 地址无效".to_string());
  }

  let builder = tauri::WebviewWindowBuilder::new(
    &app,
    "qiang_admin",
    tauri::WebviewUrl::External(url.parse().map_err(|e| format!("地址无效：{e}"))?),
  )
  .title("QiangAI 管理后台")
  .inner_size(1320.0, 860.0)
  .min_inner_size(900.0, 600.0)
  .resizable(true)
  .center();

  #[cfg(windows)]
  let builder = builder.additional_browser_args(
    &platform::windows_manager_webview_args(false),
  );

  let win = builder.build().map_err(|e| format!("打开管理窗口失败：{e}"))?;

  // 注入会话 Cookie（HttpOnly;Secure;SameSite=Strict），使管理页免登录。
  let token = cookie_raw
    .split(';')
    .next()
    .unwrap_or("")
    .trim()
    .to_string();
  let cookie = tauri::webview::Cookie::parse(format!(
    "{token}; Domain={host}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=86400"
  ))
  .map_err(|_| "会话 Cookie 无效".to_string())?;
  if let Some(wv) = app.get_webview("qiang_admin") {
    wv.set_cookie(cookie).map_err(|e| format!("写入会话失败：{e}"))?;
  }

  // 页面加载后自动切到「叠号」视图（qiang-ai 前端不把 view 落到 URL）。
  let _ = win.eval(
    "const t=setInterval(()=>{const b=document.querySelector('[data-view=wall]');if(b){b.click();clearInterval(t);}},300);setTimeout(()=>clearInterval(t),15000);",
  );

  Ok(())
}

#[cfg(desktop)]
struct TrayItems {
  toggle: tauri::menu::MenuItem<tauri::Wry>,
  quit: tauri::menu::MenuItem<tauri::Wry>,
}

#[tauri::command]
async fn get_manager_state(mgr: State<'_, Arc<SessionManager>>) -> Result<ManagerSnapshot, String> {
  #[cfg(desktop)]
  MANAGER_UI_MOUNTED.store(true, Ordering::SeqCst);
  if let Some(error) = mgr.storage_error().await {
    return Err(error);
  }
  Ok(mgr.get_snapshot().await)
}

#[tauri::command]
async fn select_provider(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  provider_id: String,
) -> Result<ManagerSnapshot, String> {
  mgr.select_provider(&app, &provider_id).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn add_account(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  provider_id: String,
  alias: String,
  proxy_url: Option<String>,
  timezone: Option<String>,
  raw_cookies: Option<String>,
  proxy_pool_id: Option<String>,
  proxy_pool_node_id: Option<String>,
  proxy_via_relay: Option<bool>,
) -> Result<ManagerSnapshot, String> {
  mgr
    .add_account(
      &app,
      &provider_id,
      &alias,
      proxy_url.as_deref(),
      timezone.as_deref(),
      raw_cookies.as_deref(),
      proxy_pool_id.as_deref(),
      proxy_pool_node_id.as_deref(),
      proxy_via_relay,
    )
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn rename_account(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  provider_id: String,
  uuid: String,
  alias: String,
  proxy_url: Option<String>,
  timezone: Option<String>,
  proxy_pool_id: Option<String>,
  proxy_pool_node_id: Option<String>,
  proxy_via_relay: Option<bool>,
) -> Result<ManagerSnapshot, String> {
  mgr
    .update_account_settings(
      &app,
      &provider_id,
      &uuid,
      &alias,
      proxy_url.as_deref(),
      timezone.as_deref(),
      proxy_pool_id.as_deref(),
      proxy_pool_node_id.as_deref(),
      proxy_via_relay,
    )
    .await
}

#[tauri::command]
async fn copy_account_cookie(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  uuid: String,
) -> Result<(), String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以复制 Cookie".to_string());
  }
  mgr.copy_account_cookie(&app, &provider_id, &uuid).await
}

#[tauri::command]
async fn import_account_cookies(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  uuid: String,
  raw_cookies: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以导入 Cookie".to_string());
  }
  mgr
    .import_account_cookies(&app, &provider_id, &uuid, &raw_cookies)
    .await
}

#[tauri::command]
async fn start_cue_browser_login(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以发起 Cue 登录".to_string());
  }
  mgr.start_cue_browser_login(&app, &uuid).await
}

#[tauri::command]
async fn import_cue_token_or_cookies(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
  raw_input: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以导入 Cue 凭据".to_string());
  }
  mgr.import_cue_token_or_cookies(&app, &uuid, &raw_input).await
}

#[tauri::command]
async fn refresh_cue_account_status(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  mgr.refresh_cue_account_status(&app, &uuid).await
}

#[tauri::command]
async fn sync_cue_agents(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  mgr.sync_cue_agents(&app, &uuid).await
}

#[tauri::command]
async fn select_cue_agent(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  uuid: String,
  agent_uid: String,
) -> Result<ManagerSnapshot, String> {
  mgr.select_cue_agent(&app, &uuid, &agent_uid).await
}

#[tauri::command]
async fn save_cue_custom_role(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  uuid: String,
  role_id: Option<String>,
  name: String,
  session_uid: Option<String>,
  role_prompt: Option<String>,
) -> Result<ManagerSnapshot, String> {
  mgr
    .save_cue_custom_role(
      &app,
      &uuid,
      role_id.as_deref(),
      &name,
      session_uid.as_deref(),
      role_prompt.as_deref(),
    )
    .await
}

#[tauri::command]
async fn delete_cue_custom_role(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  uuid: String,
  role_id: String,
) -> Result<ManagerSnapshot, String> {
  mgr.delete_cue_custom_role(&app, &uuid, &role_id).await
}

#[tauri::command]
async fn logout_cue_account(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  mgr.logout_cue_account(&app, &uuid).await
}

#[tauri::command]
async fn start_xiaodou_qr_login(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
) -> Result<session_manager::XiaodouQrStartResult, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以发起小豆扫码登录".to_string());
  }
  mgr.start_xiaodou_qr_login(&uuid).await
}

#[tauri::command]
async fn poll_xiaodou_qr_login(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
  token: String,
) -> Result<session_manager::XiaodouQrPollResult, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以轮询小豆扫码状态".to_string());
  }
  mgr.poll_xiaodou_qr_login(&app, &uuid, &token).await
}

#[tauri::command]
async fn logout_xiaodou_account(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以退出小豆账号".to_string());
  }
  mgr.logout_xiaodou_account(&app, &uuid).await
}

#[tauri::command]
async fn start_dot_browser_login(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以发起 ChatGPT Dot 授权登录".to_string());
  }
  mgr.start_dot_browser_login(&app, &uuid).await
}

#[tauri::command]
async fn cancel_dot_browser_login(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以取消 ChatGPT Dot 登录等待".to_string());
  }
  mgr.cancel_dot_browser_login(&app, &uuid).await
}

#[tauri::command]
async fn complete_dot_oauth_callback(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
  input: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以导入 ChatGPT Dot 授权凭据".to_string());
  }
  mgr.complete_dot_oauth_callback(&app, &uuid, &input).await
}

#[tauri::command]
async fn logout_dot_account(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以退出 ChatGPT Dot 账号".to_string());
  }
  mgr.logout_dot_account(&app, &uuid).await
}

#[tauri::command]
async fn start_gemini_browser_login(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以发起 Gemini 外部浏览器登录".to_string());
  }
  mgr.start_gemini_browser_login(&app, &uuid).await
}

#[tauri::command]
async fn cancel_gemini_browser_login(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以取消 Gemini 登录等待".to_string());
  }
  mgr.cancel_gemini_browser_login(&app, &uuid).await
}

#[tauri::command]
async fn send_xiaodou_sms_code(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
  mobile: String,
) -> Result<session_manager::XiaodouSmsSendResponse, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以发送小豆短信验证码".to_string());
  }
  mgr.send_xiaodou_sms_code(&uuid, &mobile).await
}

#[tauri::command]
async fn login_xiaodou_sms_code(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
  mobile: String,
  code: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以登录小豆账号".to_string());
  }
  mgr.login_xiaodou_sms_code(&app, &uuid, &mobile, &code).await
}

#[tauri::command]
async fn open_xiaodou_sso_login(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以打开小豆认证窗口".to_string());
  }
  mgr.open_xiaodou_sso_login(&app, &uuid).await
}

#[tauri::command]
async fn check_xiaodou_login_status(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以同步小豆登录态".to_string());
  }
  mgr.check_xiaodou_login_status(&app, &uuid).await
}

#[tauri::command]
async fn cancel_cue_browser_waiting(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以取消浏览器等待".to_string());
  }
  mgr.cancel_cue_browser_waiting(&app, &uuid).await
}

#[tauri::command]
async fn reopen_hark_browser_login(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以拉起 Hark 登录".to_string());
  }
  mgr.reopen_hark_browser_login(&app, &uuid).await
}

#[tauri::command]
async fn cancel_hark_browser_waiting(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以取消浏览器等待".to_string());
  }
  mgr.cancel_hark_browser_waiting(&app, &uuid).await
}

#[tauri::command]
async fn send_cue_direct_message(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
  content: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以发送 Cue 单聊消息".to_string());
  }
  mgr.send_cue_direct_message(&app, &uuid, &content).await
}

#[tauri::command]
async fn clear_cue_direct_chat(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以开启 Cue 新对话".to_string());
  }
  mgr.clear_cue_direct_chat(&app, &uuid).await
}

#[tauri::command]
async fn set_account_lightweight_chat(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  uuid: String,
  enabled: bool,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以切换轻量单聊模式".to_string());
  }
  mgr
    .set_account_lightweight_chat(&app, &provider_id, &uuid, enabled)
    .await
}

#[tauri::command]
async fn prewarm_account(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  uuid: String,
) -> Result<(), String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以预热账号".to_string());
  }
  mgr.prewarm_account(&app, &provider_id, &uuid).await
}

#[tauri::command]
async fn batch_set_lightweight_chat(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  enabled: bool,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以批量切换轻量模式".to_string());
  }
  mgr.batch_set_lightweight_chat(&app, enabled).await
}

#[tauri::command]
async fn send_direct_message(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  uuid: String,
  content: String,
  attachments: Option<Vec<crate::protocol_client::DirectUploadAttachment>>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以发送单聊消息".to_string());
  }
  mgr
    .send_direct_message(&app, &provider_id, &uuid, &content, attachments)
    .await
}

#[tauri::command]
async fn resolve_direct_approval(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  uuid: String,
  msg_id: String,
  decision: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以处理单聊授权".to_string());
  }
  mgr
    .resolve_direct_approval(&app, &provider_id, &uuid, &msg_id, &decision)
    .await
}

#[tauri::command]
async fn clear_direct_chat(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以开启新对话".to_string());
  }
  mgr.clear_direct_chat(&app, &provider_id, &uuid).await
}

#[tauri::command]
async fn cancel_direct_message(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  uuid: String,
  msg_id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以停止单聊回复".to_string());
  }
  mgr
    .cancel_direct_message(&app, &provider_id, &uuid, &msg_id)
    .await
}

#[tauri::command]
async fn retry_direct_message(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  uuid: String,
  msg_id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以重试单聊回复".to_string());
  }
  mgr
    .retry_direct_message(&app, &provider_id, &uuid, &msg_id)
    .await
}

#[tauri::command]
async fn export_chat_markdown(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  filename: String,
  content: String,
) -> Result<session_manager::ExportChatMarkdownResponse, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以导出对话记录".to_string());
  }
  mgr.export_chat_markdown(&app, &filename, &content).await
}

#[tauri::command]
async fn set_protocol_capture_enabled(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  enabled: bool,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以切换协议抓包诊断".to_string());
  }
  mgr.set_protocol_capture_enabled(&app, enabled).await
}

#[tauri::command]
async fn export_protocol_capture(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<session_manager::ExportProtocolCaptureResponse, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以导出协议抓包日志".to_string());
  }
  mgr.export_protocol_capture(&app).await
}

#[tauri::command]
async fn remove_account(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  provider_id: String,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  mgr.remove_account(&app, &provider_id, &uuid).await
}

#[tauri::command]
async fn reorder_accounts(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  ordered_uuids: Vec<String>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以调整账号顺序".to_string());
  }
  mgr.reorder_accounts(&provider_id, ordered_uuids).await
}

#[tauri::command]
async fn reorder_providers(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  ordered_provider_ids: Vec<String>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以调整服务顺序".to_string());
  }
  mgr.reorder_providers(ordered_provider_ids).await
}

#[tauri::command]
async fn reorder_group_chats(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  ordered_group_ids: Vec<String>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以调整群聊顺序".to_string());
  }
  mgr.reorder_group_chats(ordered_group_ids).await
}

#[tauri::command]
async fn reveal_downloaded_file(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  download_id: u64,
) -> Result<(), String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以打开下载文件夹".to_string());
  }
  mgr.reveal_downloaded_file(download_id).await
}

#[tauri::command]
async fn pick_download_directory(
  app: AppHandle,
  webview: tauri::Webview,
  current_directory: Option<std::path::PathBuf>,
) -> Result<Option<String>, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以选择下载目录".to_string());
  }
  #[cfg(desktop)]
  {
    use tauri_plugin_dialog::DialogExt;

    let mut dialog = app.dialog().file().set_parent(&webview.window());
    if let Some(directory) = current_directory
      .filter(|path| path.is_absolute() && path.is_dir())
      .or_else(|| app.path().download_dir().ok())
    {
      dialog = dialog.set_directory(directory);
    }
    let (sender, receiver) = tokio::sync::oneshot::channel();
    dialog.pick_folder(move |path| {
      let _ = sender.send(path);
    });
    receiver
      .await
      .map_err(|_| "无法打开目录选择器".to_string())?
      .map(|path| {
        path.into_path()
          .map_err(|err| err.to_string())?
          .into_os_string()
          .into_string()
          .map_err(|_| "下载目录路径包含不支持的字符".to_string())
      })
      .transpose()
  }
  #[cfg(not(desktop))]
  {
    let _ = (app, current_directory);
    Err("当前平台不支持选择下载目录".to_string())
  }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct PickedLocalAttachment {
  name: String,
  mime_type: String,
  size: u64,
  is_binary: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  text_content: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  data_base64: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  preview_data_url: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  local_path: Option<String>,
}

#[cfg(desktop)]
fn infer_picked_mime(path: &std::path::Path) -> &'static str {
  let ext = path
    .extension()
    .and_then(|s| s.to_str())
    .map(|s| s.to_ascii_lowercase())
    .unwrap_or_default();
  match ext.as_str() {
    "png" => "image/png",
    "jpg" | "jpeg" => "image/jpeg",
    "webp" => "image/webp",
    "gif" => "image/gif",
    "bmp" => "image/bmp",
    "svg" => "image/svg+xml",
    "avif" => "image/avif",
    "heic" => "image/heic",
    "heif" => "image/heif",
    "ico" => "image/x-icon",
    "mp4" | "m4v" => "video/mp4",
    "webm" => "video/webm",
    "mov" => "video/quicktime",
    "mkv" => "video/x-matroska",
    "avi" => "video/x-msvideo",
    "mp3" => "audio/mpeg",
    "wav" => "audio/wav",
    "ogg" | "opus" => "audio/ogg",
    "m4a" => "audio/mp4",
    "flac" => "audio/flac",
    "aac" => "audio/aac",
    "pdf" => "application/pdf",
    "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "doc" => "application/msword",
    "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "xls" => "application/vnd.ms-excel",
    "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "ppt" => "application/vnd.ms-powerpoint",
    "zip" => "application/zip",
    "7z" => "application/x-7z-compressed",
    "tar" => "application/x-tar",
    "gz" | "tgz" => "application/gzip",
    "json" => "application/json",
    "md" | "markdown" => "text/markdown",
    "csv" => "text/csv",
    "xml" => "application/xml",
    "html" | "htm" => "text/html",
    "txt" | "log" | "py" | "rs" | "ts" | "tsx" | "js" | "jsx" | "css" | "sql" | "sh"
    | "yaml" | "yml" | "toml" | "ini" => "text/plain",
    _ => "application/octet-stream",
  }
}

#[cfg(desktop)]
fn is_heic_mime_or_name(mime: &str, name: &str) -> bool {
  let m = mime.trim().to_ascii_lowercase();
  if m == "image/heic" || m == "image/heif" || m == "image/heic-sequence" || m == "image/heif-sequence" {
    return true;
  }
  let lower = name.trim().to_ascii_lowercase();
  lower.ends_with(".heic") || lower.ends_with(".heif")
}

#[cfg(desktop)]
fn run_cmd_with_timeout(cmd: &mut std::process::Command, timeout: std::time::Duration) -> bool {
  let Ok(mut child) = cmd
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .spawn()
  else {
    return false;
  };
  let deadline = std::time::Instant::now() + timeout;
  loop {
    match child.try_wait() {
      Ok(Some(status)) => return status.success(),
      Ok(None) => {
        if std::time::Instant::now() >= deadline {
          let _ = child.kill();
          let _ = child.wait();
          return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
      }
      Err(_) => {
        let _ = child.kill();
        let _ = child.wait();
        return false;
      }
    }
  }
}

#[cfg(desktop)]
fn convert_heic_bytes_to_jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
  let tmp_dir = std::env::temp_dir();
  let token = uuid::Uuid::new_v4().simple().to_string();
  let in_path = tmp_dir.join(format!("maam-heic-{token}.heic"));
  let out_path = tmp_dir.join(format!("maam-heic-{token}.jpg"));
  if std::fs::write(&in_path, bytes).is_err() {
    return None;
  }

  let cmd_timeout = std::time::Duration::from_secs(15);
  #[allow(unused_assignments)]
  let mut converted = false;
  #[cfg(target_os = "macos")]
  {
    let mut cmd = std::process::Command::new("/usr/bin/sips");
    cmd
      .args(["-s", "format", "jpeg", "-s", "formatOptions", "90"])
      .arg(&in_path)
      .arg("--out")
      .arg(&out_path);
    converted = run_cmd_with_timeout(&mut cmd, cmd_timeout);
  }
  #[cfg(windows)]
  {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new("ffmpeg");
    cmd
      .args(["-y", "-i"])
      .arg(&in_path)
      .args(["-frames:v", "1", "-q:v", "2"])
      .arg(&out_path)
      .creation_flags(CREATE_NO_WINDOW);
    converted = run_cmd_with_timeout(&mut cmd, cmd_timeout);
    if !converted {
      let ps = r#"
$ErrorActionPreference='Stop'
$src = $env:MAAM_HEIC_SRC
$dst = $env:MAAM_HEIC_DST
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
$asTaskAction = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncAction' })[0]
function Await($op,$t){ $m=$asTaskGeneric.MakeGenericMethod($t); $task=$m.Invoke($null,@($op)); $task.Wait(); $task.Result }
function AwaitAction($op){ $task=$asTaskAction.Invoke($null,@($op)); $task.Wait() }
[Windows.Storage.StorageFile,Windows.Storage,ContentType=WindowsRuntime] | Out-Null
[Windows.Graphics.Imaging.BitmapDecoder,Windows.Graphics.Imaging,ContentType=WindowsRuntime] | Out-Null
[Windows.Graphics.Imaging.BitmapEncoder,Windows.Graphics.Imaging,ContentType=WindowsRuntime] | Out-Null
$inFile = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($src)) ([Windows.Storage.StorageFile])
$inStream = Await ($inFile.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($inStream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bmp = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$outDir = Split-Path -Parent $dst
$outName = Split-Path -Leaf $dst
$folder = Await ([Windows.Storage.StorageFolder]::GetFolderFromPathAsync($outDir)) ([Windows.Storage.StorageFolder])
$outFile = Await ($folder.CreateFileAsync($outName, [Windows.Storage.CreationCollisionOption]::ReplaceExisting)) ([Windows.Storage.StorageFile])
$outStream = Await ($outFile.OpenAsync([Windows.Storage.FileAccessMode]::ReadWrite)) ([Windows.Storage.Streams.IRandomAccessStream])
$encoder = Await ([Windows.Graphics.Imaging.BitmapEncoder]::CreateAsync([Windows.Graphics.Imaging.BitmapEncoder]::JpegEncoderId, $outStream)) ([Windows.Graphics.Imaging.BitmapEncoder])
$encoder.SetSoftwareBitmap($bmp)
AwaitAction ($encoder.FlushAsync())
$inStream.Dispose(); $outStream.Dispose()
"#;
      let mut ps_cmd = std::process::Command::new("powershell");
      ps_cmd
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .env("MAAM_HEIC_SRC", &in_path)
        .env("MAAM_HEIC_DST", &out_path)
        .creation_flags(CREATE_NO_WINDOW);
      converted = run_cmd_with_timeout(&mut ps_cmd, cmd_timeout);
    }
  }
  #[cfg(all(not(target_os = "macos"), not(windows)))]
  {
    let mut cmd = std::process::Command::new("heif-convert");
    cmd.arg(&in_path).arg(&out_path);
    converted = run_cmd_with_timeout(&mut cmd, cmd_timeout);
    if !converted {
      let mut ff_cmd = std::process::Command::new("ffmpeg");
      ff_cmd
        .args(["-y", "-i"])
        .arg(&in_path)
        .args(["-frames:v", "1", "-q:v", "2"])
        .arg(&out_path);
      converted = run_cmd_with_timeout(&mut ff_cmd, cmd_timeout);
    }
  }

  let out_bytes = if converted {
    std::fs::read(&out_path).ok().filter(|b| !b.is_empty())
  } else {
    None
  };
  let _ = std::fs::remove_file(&in_path);
  let _ = std::fs::remove_file(&out_path);
  out_bytes
}

#[cfg(desktop)]
fn replace_ext_with_jpg(name: &str) -> String {
  match name.rfind('.') {
    Some(idx) if idx > 0 => format!("{}.jpg", &name[..idx]),
    _ => format!("{name}.jpg"),
  }
}

#[cfg(desktop)]
fn can_preview_image_mime(mime: &str) -> bool {
  let m = mime.to_ascii_lowercase();
  if m == "image/heic"
    || m == "image/heif"
    || m == "image/heic-sequence"
    || m == "image/heif-sequence"
  {
    return cfg!(target_os = "macos");
  }
  m.starts_with("image/")
}

#[tauri::command]
async fn read_clipboard_image(
  webview: tauri::Webview,
) -> Result<Option<PickedLocalAttachment>, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以读取剪贴板图片".to_string());
  }
  #[cfg(desktop)]
  {
    use base64::Engine as _;
    let res = tokio::task::spawn_blocking(|| -> Result<Option<PickedLocalAttachment>, String> {
      let mut cb = match arboard::Clipboard::new() {
        Ok(c) => c,
        Err(_) => return Ok(None),
      };
      let img = match cb.get_image() {
        Ok(i) => i,
        Err(_) => return Ok(None),
      };
      if img.width == 0 || img.height == 0 || img.bytes.is_empty() {
        return Ok(None);
      }
      let rgba = image::RgbaImage::from_raw(
        img.width as u32,
        img.height as u32,
        img.bytes.into_owned(),
      )
      .ok_or_else(|| "剪贴板图片像素数据无效".to_string())?;
      let mut png_bytes = Vec::new();
      let mut cursor = std::io::Cursor::new(&mut png_bytes);
      image::DynamicImage::ImageRgba8(rgba)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|e| format!("编码剪贴板图片失败: {e}"))?;
      if png_bytes.is_empty() || png_bytes.len() > 50 * 1024 * 1024 {
        return Ok(None);
      }
      let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
      let name = format!("screenshot-{ts}.png");
      let size = png_bytes.len() as u64;
      let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
      let preview_data_url = if png_bytes.len() <= 12 * 1024 * 1024 {
        Some(format!("data:image/png;base64,{b64}"))
      } else {
        None
      };
      Ok(Some(PickedLocalAttachment {
        name,
        mime_type: "image/png".to_string(),
        size,
        is_binary: true,
        text_content: None,
        data_base64: Some(b64),
        preview_data_url,
        local_path: None,
      }))
    })
    .await
    .map_err(|e| format!("读取剪贴板图片失败: {e}"))??;
    Ok(res)
  }
  #[cfg(not(desktop))]
  {
    Ok(None)
  }
}

#[tauri::command]
async fn convert_heic_to_jpeg(
  webview: tauri::Webview,
  name: String,
  data_base64: String,
) -> Result<Option<PickedLocalAttachment>, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以转换图片".to_string());
  }
  #[cfg(desktop)]
  {
    use base64::Engine as _;
    let raw = base64::engine::general_purpose::STANDARD
      .decode(data_base64.trim())
      .map_err(|e| format!("解码 HEIC 数据失败: {e}"))?;
    if raw.is_empty() || raw.len() > 50 * 1024 * 1024 {
      return Ok(None);
    }
    let converted = tokio::task::spawn_blocking(move || convert_heic_bytes_to_jpeg(&raw))
      .await
      .map_err(|e| format!("转换 HEIC 失败: {e}"))?;
    let Some(jpg_bytes) = converted else {
      return Ok(None);
    };
    let size = jpg_bytes.len() as u64;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpg_bytes);
    let preview_data_url = if jpg_bytes.len() <= 12 * 1024 * 1024 {
      Some(format!("data:image/jpeg;base64,{b64}"))
    } else {
      None
    };
    Ok(Some(PickedLocalAttachment {
      name: replace_ext_with_jpg(&name),
      mime_type: "image/jpeg".to_string(),
      size,
      is_binary: true,
      text_content: None,
      data_base64: Some(b64),
      preview_data_url,
      local_path: None,
    }))
  }
  #[cfg(not(desktop))]
  {
    let _ = (name, data_base64);
    Ok(None)
  }
}

#[tauri::command]
async fn pick_local_attachment_files(
  app: AppHandle,
  webview: tauri::Webview,
  max_count: Option<usize>,
) -> Result<Vec<PickedLocalAttachment>, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以选择附件".to_string());
  }
  #[cfg(desktop)]
  {
    use base64::Engine as _;
    use tauri_plugin_dialog::DialogExt;

    let cap = max_count.unwrap_or(6).clamp(1, 6);
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app
      .dialog()
      .file()
      .set_parent(&webview.window())
      .pick_files(move |paths| {
        let _ = sender.send(paths);
      });
    let picked = receiver
      .await
      .map_err(|_| "无法打开文件选择器".to_string())?;
    let Some(file_paths) = picked else {
      return Ok(Vec::new());
    };
    const INLINE_UPLOAD_LIMIT: u64 = 50 * 1024 * 1024;
    let paths: Vec<std::path::PathBuf> = file_paths
      .into_iter()
      .take(cap)
      .filter_map(|fp| fp.into_path().ok())
      .collect();
    let out = tokio::task::spawn_blocking(move || {
      let mut out = Vec::new();
      for path in paths {
        let Ok(meta) = std::fs::metadata(&path) else {
          continue;
        };
        if !meta.is_file() {
          continue;
        }
        let size = meta.len();
        let name = path
          .file_name()
          .map(|s| s.to_string_lossy().to_string())
          .filter(|s| !s.is_empty())
          .unwrap_or_else(|| "file.bin".to_string());
        let abs_str = path.to_string_lossy().to_string();
        let mime = infer_picked_mime(&path).to_string();
        let is_img = mime.starts_with("image/");
        let is_media = is_img || mime.starts_with("video/") || mime.starts_with("audio/");

        if size > INLINE_UPLOAD_LIMIT {
          out.push(PickedLocalAttachment {
            name,
            mime_type: mime,
            size,
            is_binary: true,
            text_content: None,
            data_base64: None,
            preview_data_url: None,
            local_path: Some(abs_str),
          });
          continue;
        }

        let Ok(mut bytes) = std::fs::read(&path) else {
          continue;
        };
        let mut name = name;
        let mut mime = mime;
        let mut size = size;
        let mut local_path = Some(abs_str);
        if is_heic_mime_or_name(&mime, &name) {
          if let Some(jpg) = convert_heic_bytes_to_jpeg(&bytes) {
            name = replace_ext_with_jpg(&name);
            mime = "image/jpeg".to_string();
            size = jpg.len() as u64;
            bytes = jpg;
            local_path = None;
          }
        }
        if !is_media && bytes.len() <= 60 * 1024 && !bytes.contains(&0) {
          if let Ok(text) = std::str::from_utf8(&bytes) {
            out.push(PickedLocalAttachment {
              name,
              mime_type: mime,
              size,
              is_binary: false,
              text_content: Some(text.to_string()),
              data_base64: None,
              preview_data_url: None,
              local_path,
            });
            continue;
          }
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let preview_data_url = if can_preview_image_mime(&mime) && bytes.len() <= 12 * 1024 * 1024 {
          Some(format!("data:{mime};base64,{b64}"))
        } else {
          None
        };
        out.push(PickedLocalAttachment {
          name,
          mime_type: mime,
          size,
          is_binary: true,
          text_content: None,
          data_base64: Some(b64),
          preview_data_url,
          local_path,
        });
      }
      out
    })
    .await
    .map_err(|e| format!("读取附件失败: {e}"))?;
    Ok(out)
  }
  #[cfg(not(desktop))]
  {
    let _ = (app, max_count);
    Err("移动端请使用系统文件选择器".to_string())
  }
}

#[tauri::command]
async fn switch_account(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  provider_id: String,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  mgr.switch_account(&app, &provider_id, &uuid).await
}

#[tauri::command]
async fn set_modal_active(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  active: bool,
) -> Result<ManagerSnapshot, String> {
  mgr.set_modal_active(&app, active).await
}

#[tauri::command]
async fn set_ui_zoom(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  zoom_percent: u16,
  persist: Option<bool>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以修改缩放比例".to_string());
  }
  mgr
    .set_ui_zoom(&app, zoom_percent, persist.unwrap_or(true))
    .await
}

#[tauri::command]
async fn set_desktop_drawer_open(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  open: bool,
) -> Result<(), String> {
  mgr.set_desktop_drawer_open(&app, open).await
}

#[tauri::command]
async fn set_desktop_left_pane_width(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  width: f64,
  top_offset: Option<f64>,
  right_inset: Option<f64>,
  bottom_inset: Option<f64>,
  viewport_width: Option<f64>,
  viewport_height: Option<f64>,
) -> Result<(), String> {
  mgr
    .set_desktop_left_pane_width(
      &app,
      width,
      top_offset,
      right_inset,
      bottom_inset,
      viewport_width,
      viewport_height,
    )
    .await
}

#[tauri::command]
async fn set_app_theme(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  mode: String,
  effective_dark: bool,
) -> Result<(), String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以切换应用主题".to_string());
  }
  mgr.set_app_theme(&app, &mode, effective_dark).await
}

#[tauri::command]
async fn set_app_language(
  app: AppHandle,
  webview: tauri::Webview,
  language: String,
) -> Result<(), String> {
  if webview.label() != "manager" {
    return Err("Only the account manager can change the app language".to_string());
  }
  let english = match language.as_str() {
    "en" => true,
    "zh-CN" => false,
    _ => return Err("Unsupported app language".to_string()),
  };
  app.state::<Arc<SessionManager>>().set_ui_language(english);

  #[cfg(desktop)]
  {
    let (toggle, quit, tooltip) = if english {
      ("Show / Hide Window", "Quit 叠号", "叠号 · AI Account Manager")
    } else {
      ("显示 / 隐藏窗口", "退出叠号", "叠号 · AI 助手账号切换器")
    };
    let items = app.state::<TrayItems>();
    items.toggle.set_text(toggle).map_err(|err| err.to_string())?;
    items.quit.set_text(quit).map_err(|err| err.to_string())?;
    if let Some(tray) = app.tray_by_id("main-tray") {
      tray.set_tooltip(Some(tooltip)).map_err(|err| err.to_string())?;
    }
  }

  #[cfg(mobile)]
  platform::mobile::set_ui_language(&app, english).await?;

  Ok(())
}

#[tauri::command]
async fn open_official_site(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  provider_id: String,
) -> Result<ManagerSnapshot, String> {
  mgr.open_official_site(&app, &provider_id).await
}

#[tauri::command]
async fn resolve_uuid_conflict(
  mgr: State<'_, Arc<SessionManager>>,
  keep_provider_id: String,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  mgr.resolve_uuid_conflict(&keep_provider_id, &uuid).await
}

#[tauri::command]
async fn dismiss_notice(mgr: State<'_, Arc<SessionManager>>) -> Result<ManagerSnapshot, String> {
  Ok(mgr.dismiss_notice().await)
}

#[tauri::command]
async fn trigger_quota_sync(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
) -> Result<ManagerSnapshot, String> {
  mgr.trigger_silent_sync(&app, true).await;
  Ok(mgr.get_snapshot().await)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn test_account_proxy(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  proxy_url: String,
  account_uuid: Option<String>,
  proxy_pool_id: Option<String>,
  proxy_pool_node_id: Option<String>,
  proxy_via_relay: Option<bool>,
) -> Result<ProxyTestResult, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以测试代理连接".to_string());
  }
  mgr
    .test_account_proxy(
      &app,
      &provider_id,
      &proxy_url,
      account_uuid.as_deref(),
      proxy_pool_id.as_deref(),
      proxy_pool_node_id.as_deref(),
      proxy_via_relay,
    )
    .await
}

#[tauri::command]
async fn update_relay_proxy_settings(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  enabled: bool,
  pool_id: Option<String>,
  node_id: Option<String>,
  manual_url: Option<String>,
  bypass_tun: Option<bool>,
  enable_ipv6: Option<bool>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以配置全局前置线路代理".to_string());
  }
  mgr
    .update_relay_proxy_settings(
      &app,
      enabled,
      pool_id.as_deref(),
      node_id.as_deref(),
      manual_url.as_deref(),
      bypass_tun,
      enable_ipv6,
    )
    .await
}

#[tauri::command]
async fn fetch_subscription_nodes(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  source: String,
) -> Result<Vec<SubscriptionNode>, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以拉取订阅节点".to_string());
  }
  mgr.fetch_subscription_nodes(&source).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn save_proxy_pool(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  id: Option<String>,
  name: String,
  raw_proxies: Vec<String>,
  timezone: Option<String>,
  account_keys: Vec<AccountKey>,
  subscription_url: Option<String>,
  node_filter: Option<String>,
  subscription_nodes: Option<Vec<SubscriptionNode>>,
  bypass_tun: Option<bool>,
  dynamic_rotating: Option<bool>,
  enable_ipv6: Option<bool>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以配置代理池".to_string());
  }
  mgr
    .save_proxy_pool(
      &app,
      id.as_deref(),
      &name,
      &raw_proxies,
      timezone.as_deref(),
      &account_keys,
      subscription_url.as_deref(),
      node_filter.as_deref(),
      subscription_nodes,
      bypass_tun.unwrap_or(true),
      dynamic_rotating.unwrap_or(false),
      enable_ipv6,
    )
    .await
}

#[tauri::command]
async fn rotate_account_proxy_session(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以刷新代理会话".to_string());
  }
  mgr
    .rotate_account_proxy_session(&app, &provider_id, &uuid)
    .await
}

#[tauri::command]
async fn delete_proxy_pool(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  pool_id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以删除代理池".to_string());
  }
  mgr.delete_proxy_pool(&app, &pool_id).await
}

#[tauri::command]
async fn test_proxy_pool(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  raw_proxies: Vec<String>,
  subscription_nodes: Option<Vec<SubscriptionNode>>,
  bypass_tun: Option<bool>,
  enable_ipv6: Option<bool>,
) -> Result<Vec<session_manager::ProxyPoolNodeTestResult>, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以测速代理池".to_string());
  }
  mgr
    .test_proxy_pool(
      &app,
      &provider_id,
      &raw_proxies,
      subscription_nodes,
      bypass_tun.unwrap_or(true),
      enable_ipv6,
    )
    .await
}

#[tauri::command]
async fn check_accounts_proxy_health(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
) -> Result<Vec<session_manager::AccountProxyHealthResult>, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以检测代理延迟".to_string());
  }
  mgr.check_accounts_proxy_health(&provider_id).await
}

#[tauri::command]
async fn reload_account(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以刷新账号".to_string());
  }
  mgr.reload_account(&app, &provider_id, &uuid).await
}

#[tauri::command]
async fn clear_account_data(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  uuid: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以清理账号缓存".to_string());
  }
  mgr.clear_account_data(&app, &provider_id, &uuid).await
}

#[tauri::command]
fn record_telemetry_feature(feature: String) {
  observability::record_feature(&feature);
}

#[tauri::command]
fn record_client_diagnostic_log(level: String, category: String, message: String) {
  observability::log_event(&level, &category, &message);
}

#[tauri::command]
async fn build_diagnostic_preview(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<observability::DiagnosticPreview, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可预览诊断日志".to_string());
  }
  Ok(mgr.build_diagnostic_preview().await)
}

#[tauri::command]
async fn export_diagnostic_bundle(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  summary: Option<String>,
) -> Result<observability::DiagnosticSubmitResult, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可导出诊断日志".to_string());
  }
  mgr.export_diagnostic_bundle(&app, summary).await
}

#[tauri::command]
async fn submit_diagnostic_report(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  summary: Option<String>,
) -> Result<observability::DiagnosticSubmitResult, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可上报诊断日志".to_string());
  }
  mgr.submit_diagnostic_report(&app, summary).await
}

#[tauri::command]
async fn update_app_settings(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  minimize_to_tray: bool,
  prevent_sleep: Option<bool>,
  telemetry_enabled: Option<bool>,
  global_shortcut: String,
  auto_approve: Option<bool>,
  isolate_same_proxy_keep_alive: Option<bool>,
  max_warm_desktop_views: Option<u8>,
  idle_reclaim_mins: Option<u16>,
  silent_sync_interval_mins: Option<u16>,
  enable_protocol_transport: Option<bool>,
  ui_zoom_percent: Option<u16>,
  reply_notification_enabled: Option<bool>,
  reply_sound_enabled: Option<bool>,
  reply_sound_preset: Option<String>,
  reply_sound_volume: Option<u8>,
  reply_sound_custom_name: Option<String>,
  reply_sound_custom_data_url: Option<String>,
  clear_reply_sound_custom: Option<bool>,
  notify_only_when_background: Option<bool>,
  download_directory: Option<String>,
  translation_engine: Option<String>,
  translation_target_lang: Option<String>,
  translation_secondary_lang: Option<String>,
  translation_muse_uuids: Option<Vec<String>>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以修改应用设置".to_string());
  }
  mgr
    .update_app_settings(
      &app,
      minimize_to_tray,
      prevent_sleep,
      telemetry_enabled,
      &global_shortcut,
      auto_approve,
      isolate_same_proxy_keep_alive,
      max_warm_desktop_views,
      idle_reclaim_mins,
      silent_sync_interval_mins,
      enable_protocol_transport,
      ui_zoom_percent,
      reply_notification_enabled,
      reply_sound_enabled,
      reply_sound_preset,
      reply_sound_volume,
      reply_sound_custom_name,
      reply_sound_custom_data_url,
      clear_reply_sound_custom,
      notify_only_when_background,
      download_directory,
      translation_engine,
      translation_target_lang,
      translation_secondary_lang,
      translation_muse_uuids,
    )
    .await
}

#[tauri::command]
async fn translate_text(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  text: String,
  target_lang_override: Option<String>,
) -> Result<storage::TranslateTextResult, String> {
  if webview.label() != "manager" {
    return Err("仅主管理页可调用翻译".to_string());
  }
  mgr
    .translate_text(&app, &text, target_lang_override.as_deref())
    .await
}

#[tauri::command]
async fn test_reply_notification(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  enable_popup: bool,
  enable_sound: bool,
) -> Result<(), String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以测试通知".to_string());
  }
  mgr.test_reply_notification(&app, enable_popup, enable_sound).await
}

#[tauri::command]
async fn switch_direct_chat_topic(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  uuid: String,
  topic_id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以切换对话话题".to_string());
  }
  mgr
    .switch_direct_chat_topic(&app, &provider_id, &uuid, &topic_id)
    .await
}

#[tauri::command]
async fn delete_direct_chat_topic(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
  uuid: String,
  topic_id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以删除历史话题".to_string());
  }
  mgr
    .delete_direct_chat_topic(&app, &provider_id, &uuid, &topic_id)
    .await
}

#[tauri::command]
async fn save_prompt_template(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  id: Option<String>,
  shortcut: String,
  title: String,
  content: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以保存提示词模板".to_string());
  }
  mgr
    .save_prompt_template(&app, id.as_deref(), &shortcut, &title, &content)
    .await
}

#[tauri::command]
async fn delete_prompt_template(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以删除提示词模板".to_string());
  }
  mgr.delete_prompt_template(&app, &id).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn upsert_note(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  id: Option<String>,
  title: String,
  content: String,
  tags: Vec<String>,
  pinned: bool,
  source_label: Option<String>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以保存笔记".to_string());
  }
  mgr
    .upsert_note(
      &app,
      id.as_deref(),
      &title,
      &content,
      tags,
      pinned,
      source_label.as_deref(),
    )
    .await
}

#[tauri::command]
async fn delete_note(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  note_id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以删除笔记".to_string());
  }
  mgr.delete_note(&app, &note_id).await
}

#[tauri::command]
async fn set_ai_note_access(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  enabled: bool,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以切换 AI 笔记本权限".to_string());
  }
  mgr.set_ai_note_access(&app, enabled).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn resolve_ai_note_action(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  scope: String,
  target_id: String,
  msg_id: String,
  action_id: String,
  approve: bool,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以处理 AI 笔记请求".to_string());
  }
  mgr
    .resolve_ai_note_action(&app, &scope, &target_id, &msg_id, &action_id, approve)
    .await
}

#[tauri::command]
async fn undo_ai_note_action(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  scope: String,
  target_id: String,
  msg_id: String,
  action_id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以撤销 AI 笔记操作".to_string());
  }
  mgr
    .undo_ai_note_action(&app, &scope, &target_id, &msg_id, &action_id)
    .await
}

#[tauri::command]
async fn export_note_markdown(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  note_id: String,
) -> Result<session_manager::ExportChatMarkdownResponse, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以导出笔记".to_string());
  }
  mgr.export_note_markdown(&app, &note_id).await
}

#[tauri::command]
async fn add_custom_provider(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  name: String,
  short_name: Option<String>,
  entry_url: String,
  allowed_hosts: Option<Vec<String>>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以添加自定义站点".to_string());
  }
  mgr
    .add_custom_provider(
      &app,
      &name,
      short_name.as_deref(),
      &entry_url,
      allowed_hosts.unwrap_or_default(),
    )
    .await
}

#[tauri::command]
async fn delete_custom_provider(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  provider_id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以删除自定义站点".to_string());
  }
  mgr.delete_custom_provider(&app, &provider_id).await
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct BrowserBridgeUpdateResponse {
  snapshot: ManagerSnapshot,
  status: BrowserBridgeStatus,
}

#[tauri::command]
async fn get_browser_bridge_status(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<BrowserBridgeStatus, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以查看浏览器伴侣状态".to_string());
  }
  #[cfg(desktop)]
  {
    Ok(mgr.get_browser_bridge_status().await)
  }
  #[cfg(not(desktop))]
  {
    let _ = mgr;
    Ok(BrowserBridgeStatus {
      supported: false,
      enabled: false,
      running: false,
      port: storage::DEFAULT_BROWSER_BRIDGE_PORT,
      connected_clients: 0,
      last_error: None,
      extension_dir: None,
    })
  }
}

#[tauri::command]
async fn get_local_mcp_status(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<LocalMcpStatus, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以查看本地 MCP 状态".to_string());
  }
  #[cfg(desktop)]
  {
    Ok(mgr.get_local_mcp_status())
  }
  #[cfg(not(desktop))]
  {
    let _ = mgr;
    Ok(LocalMcpStatus {
      supported: false,
      enabled: false,
      running: false,
      port: storage::default_local_mcp_port(),
      token: String::new(),
      endpoint: String::new(),
      last_error: None,
    })
  }
}

#[tauri::command]
async fn update_local_mcp_server(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  enabled: bool,
  port: u16,
  regenerate_token: Option<bool>,
) -> Result<LocalMcpStatus, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以配置本地 MCP Server".to_string());
  }
  #[cfg(desktop)]
  {
    let (_snap, status) = mgr
      .update_local_mcp_server(&app, enabled, port, regenerate_token.unwrap_or(false))
      .await?;
    Ok(status)
  }
  #[cfg(not(desktop))]
  {
    let _ = (app, mgr, enabled, port, regenerate_token);
    Err("本地 MCP Server 仅支持桌面端".to_string())
  }
}

#[tauri::command]
async fn upsert_mcp_server(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  config: McpServerConfig,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以管理 MCP 扩展".to_string());
  }
  #[cfg(desktop)]
  {
    mgr.upsert_mcp_server(&app, config).await
  }
  #[cfg(not(desktop))]
  {
    let _ = (app, mgr, config);
    Err("MCP 扩展仅支持桌面端".to_string())
  }
}

#[tauri::command]
async fn delete_mcp_server(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以管理 MCP 扩展".to_string());
  }
  #[cfg(desktop)]
  {
    mgr.delete_mcp_server(&app, &id).await
  }
  #[cfg(not(desktop))]
  {
    let _ = (app, mgr, id);
    Err("MCP 扩展仅支持桌面端".to_string())
  }
}

#[tauri::command]
async fn test_mcp_server(
  webview: tauri::Webview,
  config: McpServerConfig,
) -> Result<McpToolTestResult, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以测试 MCP 扩展".to_string());
  }
  #[cfg(desktop)]
  {
    match mcp_bridge::list_server_tools(&config).await {
      Ok(tools) => Ok(McpToolTestResult {
        ok: true,
        tools,
        error: None,
      }),
      Err(err) => Ok(McpToolTestResult {
        ok: false,
        tools: Vec::new(),
        error: Some(err),
      }),
    }
  }
  #[cfg(not(desktop))]
  {
    let _ = config;
    Err("MCP 扩展仅支持桌面端".to_string())
  }
}

#[tauri::command]
async fn update_browser_bridge_config(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  enabled: bool,
  port: u16,
  max_agent_steps: u8,
  require_approval_for_sensitive: bool,
  regenerate_token: Option<bool>,
) -> Result<BrowserBridgeUpdateResponse, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以配置浏览器伴侣".to_string());
  }
  #[cfg(desktop)]
  {
    let (snapshot, status) = mgr
      .update_browser_bridge_config(
        &app,
        enabled,
        port,
        max_agent_steps,
        require_approval_for_sensitive,
        regenerate_token.unwrap_or(false),
      )
      .await?;
    Ok(BrowserBridgeUpdateResponse { snapshot, status })
  }
  #[cfg(not(desktop))]
  {
    let _ = (app, mgr, enabled, port, max_agent_steps, require_approval_for_sensitive, regenerate_token);
    Err("浏览器伴侣仅支持桌面端".to_string())
  }
}

#[tauri::command]
async fn open_browser_extension_dir(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<String, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以打开浏览器扩展目录".to_string());
  }
  #[cfg(desktop)]
  {
    mgr.open_browser_extension_dir().await
  }
  #[cfg(not(desktop))]
  {
    let _ = mgr;
    Err("浏览器伴侣仅支持桌面端".to_string())
  }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ImChannelSaveResponse {
  snapshot: ManagerSnapshot,
  statuses: Vec<ImChannelRuntimeStatus>,
}

#[tauri::command]
async fn get_im_channel_statuses(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<Vec<ImChannelRuntimeStatus>, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以查看消息通道状态".to_string());
  }
  #[cfg(desktop)]
  {
    Ok(mgr.get_im_channel_statuses().await)
  }
  #[cfg(not(desktop))]
  {
    let _ = mgr;
    Ok(Vec::new())
  }
}

#[tauri::command]
async fn save_im_channel(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  channel: ImChannelConfig,
) -> Result<ImChannelSaveResponse, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以保存消息通道配置".to_string());
  }
  #[cfg(desktop)]
  {
    let (snapshot, statuses) = mgr.save_im_channel(&app, channel).await?;
    Ok(ImChannelSaveResponse { snapshot, statuses })
  }
  #[cfg(not(desktop))]
  {
    let _ = (app, mgr, channel);
    Err("外部消息通道仅支持桌面端".to_string())
  }
}

#[tauri::command]
async fn delete_im_channel(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  channel_id: String,
) -> Result<ImChannelSaveResponse, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以删除消息通道".to_string());
  }
  #[cfg(desktop)]
  {
    let (snapshot, statuses) = mgr.delete_im_channel(&app, channel_id).await?;
    Ok(ImChannelSaveResponse { snapshot, statuses })
  }
  #[cfg(not(desktop))]
  {
    let _ = (app, mgr, channel_id);
    Err("外部消息通道仅支持桌面端".to_string())
  }
}

#[tauri::command]
async fn start_wechat_ilink_qr_login(
  webview: tauri::Webview,
  base_url: Option<String>,
) -> Result<ImWechatQrStartResult, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以发起微信扫码绑定".to_string());
  }
  #[cfg(desktop)]
  {
    crate::im_channel::start_wechat_qr_login(
      base_url
        .as_deref()
        .unwrap_or(storage::DEFAULT_WECHAT_ILINK_BASE_URL),
    )
    .await
  }
  #[cfg(not(desktop))]
  {
    let _ = base_url;
    Err("微信 iLink 通道仅支持桌面端".to_string())
  }
}

#[tauri::command]
async fn poll_wechat_ilink_qr_login(
  webview: tauri::Webview,
  base_url: Option<String>,
  qrcode: String,
) -> Result<ImWechatQrPollResult, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以轮询微信扫码状态".to_string());
  }
  #[cfg(desktop)]
  {
    crate::im_channel::poll_wechat_qr_login(
      base_url
        .as_deref()
        .unwrap_or(storage::DEFAULT_WECHAT_ILINK_BASE_URL),
      &qrcode,
    )
    .await
  }
  #[cfg(not(desktop))]
  {
    let _ = (base_url, qrcode);
    Err("微信 iLink 通道仅支持桌面端".to_string())
  }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn update_cloud_sync_config(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  config: CloudSyncRequestConfig,
  sync_passphrase: String,
  auto_sync_enabled: bool,
  auto_pull_on_startup: bool,
  auto_push_on_auth: bool,
  auto_pull_on_resume: bool,
  auto_push_interval_mins: u16,
  auto_include_proxy: bool,
  auto_include_full_config: Option<bool>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以配置云端自动同步".to_string());
  }
  mgr
    .update_cloud_sync_config(
      &app,
      config,
      &sync_passphrase,
      auto_sync_enabled,
      auto_pull_on_startup,
      auto_push_on_auth,
      auto_pull_on_resume,
      auto_push_interval_mins,
      auto_include_proxy,
      auto_include_full_config,
    )
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn export_cloud_sync_config_qr(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  config: CloudSyncRequestConfig,
  sync_passphrase: String,
  auto_sync_enabled: bool,
  auto_pull_on_startup: bool,
  auto_push_on_auth: bool,
  auto_pull_on_resume: bool,
  auto_push_interval_mins: u16,
  auto_include_proxy: bool,
) -> Result<CloudSyncConfigQrResult, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以生成云同步配置码".to_string());
  }
  mgr
    .export_cloud_sync_config_qr(
      config,
      sync_passphrase,
      auto_sync_enabled,
      auto_pull_on_startup,
      auto_push_on_auth,
      auto_pull_on_resume,
      auto_push_interval_mins,
      auto_include_proxy,
    )
    .await
}

#[tauri::command]
async fn import_cloud_sync_config_uri(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  config_uri: String,
  pull_now: Option<bool>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以导入云同步配置码".to_string());
  }
  mgr
    .import_cloud_sync_config_uri(&app, config_uri, pull_now.unwrap_or(true))
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn update_webdav_auto_sync(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  url: String,
  username: String,
  password: String,
  filename: Option<String>,
  sync_passphrase: String,
  auto_sync_enabled: bool,
  auto_pull_on_startup: bool,
  auto_push_interval_mins: u16,
  auto_include_proxy: bool,
  auto_include_full_config: Option<bool>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以配置 WebDAV 自动同步".to_string());
  }
  mgr
    .update_webdav_auto_sync(
      &app,
      &url,
      &username,
      &password,
      filename.as_deref(),
      &sync_passphrase,
      auto_sync_enabled,
      auto_pull_on_startup,
      auto_push_interval_mins,
      auto_include_proxy,
      auto_include_full_config,
    )
    .await
}

#[tauri::command]
async fn export_sync_bundle(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  passphrase: String,
  include_proxy: Option<bool>,
  account_keys: Option<Vec<String>>,
  include_full_config: Option<bool>,
) -> Result<ExportSyncBundleResponse, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以导出同步备份".to_string());
  }
  mgr
    .export_sync_bundle(
      &app,
      passphrase,
      include_proxy.unwrap_or(false),
      account_keys,
      include_full_config.unwrap_or(false),
    )
    .await
}

#[tauri::command]
async fn import_sync_bundle(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  bundle_json: String,
  passphrase: String,
  include_proxy: Option<bool>,
  include_full_config: Option<bool>,
) -> Result<ImportSyncBundleResponse, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以导入同步备份".to_string());
  }
  mgr
    .import_sync_bundle(
      &app,
      bundle_json,
      passphrase,
      include_proxy.unwrap_or(false),
      include_full_config.unwrap_or(false),
    )
    .await
}

#[tauri::command]
async fn start_lan_sync_share(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  passphrase: Option<String>,
  include_proxy: Option<bool>,
  account_keys: Option<Vec<String>>,
  include_full_config: Option<bool>,
) -> Result<LanSyncShareInfo, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以开启局域网同步".to_string());
  }
  mgr
    .start_lan_sync_share(
      &app,
      passphrase,
      include_proxy.unwrap_or(false),
      account_keys,
      include_full_config.unwrap_or(false),
    )
    .await
}

#[tauri::command]
async fn start_relay_sync_share(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  relay_url: Option<String>,
  include_proxy: Option<bool>,
  account_keys: Option<Vec<String>>,
  include_full_config: Option<bool>,
) -> Result<LanSyncShareInfo, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以开启加密中转同步".to_string());
  }
  mgr
    .start_relay_sync_share(
      &app,
      relay_url,
      include_proxy.unwrap_or(false),
      account_keys,
      include_full_config.unwrap_or(false),
    )
    .await
}

#[tauri::command]
async fn stop_lan_sync_share(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<(), String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以停止同步共享".to_string());
  }
  mgr.stop_lan_sync_share(&app).await
}

#[tauri::command]
async fn pull_lan_sync_share(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  address: String,
  passphrase: String,
  include_proxy: Option<bool>,
  include_full_config: Option<bool>,
) -> Result<ImportSyncBundleResponse, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以拉取局域网同步".to_string());
  }
  mgr
    .pull_lan_sync_share(
      &app,
      address,
      passphrase,
      include_proxy.unwrap_or(false),
      include_full_config.unwrap_or(false),
    )
    .await
}

#[tauri::command]
async fn scan_sync_qr_code(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<ScanQrResult, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以调用扫码同步".to_string());
  }
  mgr.scan_sync_qr_code(&app).await
}

#[tauri::command]
async fn test_cloud_sync(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  config: CloudSyncRequestConfig,
) -> Result<CloudSyncTestResult, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以测试云端同步".to_string());
  }
  mgr.test_cloud_sync(&app, config).await
}

#[tauri::command]
async fn push_cloud_sync(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  config: CloudSyncRequestConfig,
  passphrase: String,
  include_proxy: Option<bool>,
  account_keys: Option<Vec<String>>,
  include_full_config: Option<bool>,
) -> Result<CloudSyncPushResult, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以上传云端同步".to_string());
  }
  mgr
    .push_cloud_sync(
      &app,
      config,
      passphrase,
      include_proxy.unwrap_or(false),
      account_keys,
      include_full_config.unwrap_or(false),
    )
    .await
}

#[tauri::command]
async fn pull_cloud_sync(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  config: CloudSyncRequestConfig,
  passphrase: String,
  include_proxy: Option<bool>,
  include_full_config: Option<bool>,
) -> Result<ImportSyncBundleResponse, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以拉取云端同步".to_string());
  }
  mgr
    .pull_cloud_sync(
      &app,
      config,
      passphrase,
      include_proxy.unwrap_or(false),
      include_full_config.unwrap_or(false),
    )
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn self_hosted_sync_auth(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  url: String,
  username: String,
  password: String,
  invite_code: Option<String>,
  sync_passphrase: String,
  is_register: bool,
  sync_realtime_enabled: Option<bool>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以登录自建同步服务".to_string());
  }
  mgr
    .self_hosted_sync_auth(
      &app,
      url,
      username,
      password,
      invite_code,
      sync_passphrase,
      is_register,
      sync_realtime_enabled.unwrap_or(true),
    )
    .await
}

#[tauri::command]
async fn self_hosted_sync_list_devices(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<Vec<self_hosted_sync::SelfHostedDeviceInfo>, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以查看已登录设备".to_string());
  }
  mgr.self_hosted_sync_list_devices(&app).await
}

#[tauri::command]
async fn self_hosted_sync_revoke_device(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  device_id: String,
) -> Result<Vec<self_hosted_sync::SelfHostedDeviceInfo>, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以踢出同步设备".to_string());
  }
  mgr.self_hosted_sync_revoke_device(&app, &device_id).await
}

#[tauri::command]
async fn self_hosted_sync_logout(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以退出自建同步登录".to_string());
  }
  mgr.self_hosted_sync_logout(&app).await
}

#[tauri::command]
async fn account_auth(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  server_url: Option<String>,
  username: String,
  password: String,
  invite_code: Option<String>,
  is_register: bool,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以登录叠号账号".to_string());
  }
  mgr
    .account_auth(&app, server_url, username, password, invite_code, is_register)
    .await
}

#[tauri::command]
async fn account_refresh_profile(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以刷新账号状态".to_string());
  }
  mgr.account_refresh_profile(&app).await
}

#[tauri::command]
async fn account_list_devices(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<self_hosted_sync::SelfHostedDevicesResponse, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以查看已登录设备".to_string());
  }
  mgr.account_list_devices(&app).await
}

#[tauri::command]
async fn account_revoke_device(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  device_id: String,
) -> Result<Vec<self_hosted_sync::SelfHostedDeviceInfo>, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以踢出登录设备".to_string());
  }
  mgr.account_revoke_device(&app, &device_id).await
}

#[tauri::command]
async fn account_logout(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以退出叠号账号".to_string());
  }
  mgr.account_logout(&app).await
}

#[tauri::command]
async fn self_hosted_sync_pull_events_now(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以拉取实时消息".to_string());
  }
  mgr.self_hosted_sync_pull_events_now(&app).await
}

#[tauri::command]
async fn test_webdav_sync(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  url: String,
  username: String,
  password: String,
  filename: Option<String>,
) -> Result<WebDavTestResult, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以测试 WebDAV 同步".to_string());
  }
  mgr
    .test_webdav_sync(&app, url, username, password, filename)
    .await
}

#[tauri::command]
async fn push_webdav_sync(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  url: String,
  username: String,
  password: String,
  filename: Option<String>,
  passphrase: String,
  include_proxy: Option<bool>,
  account_keys: Option<Vec<String>>,
  include_full_config: Option<bool>,
) -> Result<WebDavPushResult, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以上传 WebDAV 同步".to_string());
  }
  mgr
    .push_webdav_sync(
      &app,
      url,
      username,
      password,
      filename,
      passphrase,
      include_proxy.unwrap_or(false),
      account_keys,
      include_full_config.unwrap_or(false),
    )
    .await
}

#[tauri::command]
async fn pull_webdav_sync(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  url: String,
  username: String,
  password: String,
  filename: Option<String>,
  passphrase: String,
  include_proxy: Option<bool>,
  include_full_config: Option<bool>,
) -> Result<ImportSyncBundleResponse, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以拉取 WebDAV 同步".to_string());
  }
  mgr
    .pull_webdav_sync(
      &app,
      url,
      username,
      password,
      filename,
      passphrase,
      include_proxy.unwrap_or(false),
      include_full_config.unwrap_or(false),
    )
    .await
}

#[tauri::command]
async fn select_group_chat(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  group_id: Option<String>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以切换群聊".to_string());
  }
  mgr.select_group_chat(&app, group_id).await
}

#[tauri::command]
async fn create_group_chat(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  name: String,
  members: Vec<AccountKey>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以创建群聊".to_string());
  }
  mgr.create_group_chat(&app, name, members).await
}

#[tauri::command]
async fn update_group_chat(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  group_id: String,
  name: String,
  members: Vec<AccountKey>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以编辑群聊".to_string());
  }
  mgr.update_group_chat(&app, group_id, name, members).await
}

#[tauri::command]
async fn delete_group_chat(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  group_id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以删除群聊".to_string());
  }
  mgr.delete_group_chat(&app, group_id).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn send_group_message(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  group_id: String,
  content: String,
  target_members: Option<Vec<AccountKey>>,
  auto_channels: Option<Vec<String>>,
  attachments: Option<Vec<crate::protocol_client::DirectUploadAttachment>>,
  reply_to_id: Option<String>,
  template_id: Option<String>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以发送群聊消息".to_string());
  }
  mgr
    .send_group_message(&app, group_id, content, target_members, auto_channels, attachments, reply_to_id, template_id)
    .await
}

#[tauri::command]
async fn retry_group_message(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  group_id: String,
  msg_id: String,
  resume_commander: Option<bool>,
  force_retry: Option<bool>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以重试群聊消息".to_string());
  }
  mgr
    .retry_group_message(
      &app,
      group_id,
      msg_id,
      resume_commander.unwrap_or(false),
      force_retry.unwrap_or(false),
    )
    .await
}

#[tauri::command]
async fn resolve_group_approval(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  group_id: String,
  msg_id: String,
  decision: String,
  input_text: Option<String>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以处理群聊授权".to_string());
  }
  mgr
    .resolve_group_approval(&app, group_id, msg_id, decision, input_text)
    .await
}

#[tauri::command]
async fn load_chat_history(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  owner: String,
  before: usize,
) -> Result<Vec<storage::GroupChatMessage>, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以读取历史消息".to_string());
  }
  mgr.load_chat_history(owner, before).await
}

#[tauri::command]
async fn load_cached_media(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  cache_file: String,
) -> Result<CachedMediaPayload, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以读取媒体缓存".to_string());
  }
  mgr.load_cached_media(&app, cache_file).await
}

#[tauri::command]
async fn save_cached_media_to_downloads(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  cache_file: String,
  suggested_name: Option<String>,
) -> Result<String, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以保存附件".to_string());
  }
  mgr
    .save_cached_media_to_downloads(&app, cache_file, suggested_name)
    .await
}

#[tauri::command]
async fn sync_group_message_reply(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  group_id: String,
  msg_id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以同步群聊回复".to_string());
  }
  mgr.sync_group_message_reply(&app, group_id, msg_id).await
}

#[tauri::command]
async fn clear_group_messages(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  group_id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以清空群聊记录".to_string());
  }
  mgr.clear_group_messages(group_id).await
}

#[tauri::command]
async fn start_group_new_topic(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  group_id: String,
  keep_shared_context: bool,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以开启新话题".to_string());
  }
  mgr.start_group_new_topic(group_id, keep_shared_context).await
}

#[tauri::command]
async fn update_group_knowledge(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  group_id: String,
  shared_context: String,
  shared_skills: Vec<GroupSharedSkill>,
  member_roles: Vec<GroupMemberRole>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以保存群聊知识配置".to_string());
  }
  let snap = mgr
    .update_group_knowledge(group_id.clone(), shared_context, shared_skills, member_roles)
    .await?;
  mgr.enqueue_group_upsert_by_id(&app, &group_id).await;
  Ok(snap)
}

#[tauri::command]
async fn append_group_shared_context(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  group_id: String,
  snippet: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以沉淀群聊上下文".to_string());
  }
  let snap = mgr
    .append_group_shared_context(group_id.clone(), snippet)
    .await?;
  mgr.enqueue_group_upsert_by_id(&app, &group_id).await;
  Ok(snap)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn upsert_external_agent(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  id: Option<String>,
  kind: ExternalAgentKind,
  name: String,
  base_url: String,
  api_key: String,
  model: String,
  command: String,
  args: Vec<String>,
  workdir: Option<String>,
  provider_preset: Option<String>,
  supports_vision: Option<bool>,
  enable_computer_use: Option<bool>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以管理 API / CLI 成员".to_string());
  }
  let res = mgr
    .upsert_external_agent(
      id,
      kind,
      name,
      base_url,
      api_key,
      model,
      command,
      args,
      workdir,
      provider_preset,
      supports_vision,
      enable_computer_use,
    )
    .await?;
  mgr.push_local_host_presence(&app).await;
  Ok(res)
}

#[tauri::command]
async fn fetch_openai_models(
  webview: tauri::Webview,
  base_url: String,
  api_key: String,
) -> Result<Vec<String>, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以拉取模型列表".to_string());
  }
  group_transport::fetch_openai_models(&base_url, &api_key).await
}

#[tauri::command]
async fn check_desktop_control_permissions(
  webview: tauri::Webview,
) -> Result<desktop_tools::DesktopPermissionStatus, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以检查桌面控制权限".to_string());
  }
  Ok(desktop_tools::check_permissions())
}

#[tauri::command]
async fn get_desktop_queue_status(
  webview: tauri::Webview,
) -> Result<desktop_tools::DesktopQueueStatus, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以查看控制队列状态".to_string());
  }
  Ok(desktop_tools::get_desktop_queue_status())
}

#[tauri::command]
async fn open_desktop_permission_settings(
  webview: tauri::Webview,
  kind: String,
) -> Result<(), String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以打开权限设置".to_string());
  }
  desktop_tools::open_permission_settings(&kind)
}

#[tauri::command]
async fn update_computer_use_settings(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  settings: ComputerUseSettings,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以修改桌面控制设置".to_string());
  }
  mgr.update_computer_use_settings(&app, settings).await
}

#[tauri::command]
async fn stop_desktop_control(
  app: AppHandle,
  webview: tauri::Webview,
) -> Result<(), String> {
  use tauri::Emitter;

  if webview.label() != "manager" {
    return Err("仅账号管理页可以停止桌面控制".to_string());
  }
  desktop_tools::trigger_emergency_stop();
  let _ = app.emit(
    "desktop-control-progress",
    desktop_tools::DesktopControlProgress {
      active: false,
      step: 0,
      max_steps: 0,
      action: "已手动停止".to_string(),
      target_name: String::new(),
    },
  );
  Ok(())
}

#[tauri::command]
async fn resolve_desktop_approval(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  approval_id: String,
  decision: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以处理桌面控制审批".to_string());
  }
  mgr
    .resolve_desktop_approval_by_id(&app, &approval_id, &decision)
    .await
}

#[tauri::command]
async fn delete_external_agent(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以删除 API / CLI 成员".to_string());
  }
  let res = mgr.delete_external_agent(id).await?;
  mgr.push_local_host_presence(&app).await;
  Ok(res)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn update_group_workflow(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  group_id: String,
  workflow_mode: GroupWorkflowMode,
  max_relay_hops: u8,
  commander: Option<AccountKey>,
  cross_member_context: Option<bool>,
  allow_relay_return: Option<bool>,
  max_revisits_per_member: Option<u8>,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以修改协作模式".to_string());
  }
  mgr
    .update_group_workflow(
      group_id,
      workflow_mode,
      max_relay_hops,
      commander,
      cross_member_context,
      allow_relay_return,
      max_revisits_per_member,
    )
    .await
}

#[tauri::command]
async fn stop_group_relay(
  app: AppHandle,
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  group_id: String,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以停止群聊接力".to_string());
  }
  mgr.stop_group_relay(&app, group_id).await
}

#[tauri::command]
async fn reset_group_thread_binding(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  group_id: String,
  member: AccountKey,
) -> Result<ManagerSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以重置成员绑定会话".to_string());
  }
  mgr.reset_group_thread_binding(group_id, member).await
}

#[tauri::command]
async fn get_site_adapters(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<SiteAdaptersSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以查看站点适配规则".to_string());
  }
  Ok(mgr.get_site_adapters().await)
}

#[tauri::command]
async fn save_site_adapter_overrides(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
  raw_json: String,
) -> Result<SiteAdaptersSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以保存站点适配规则".to_string());
  }
  mgr.save_site_adapter_overrides(raw_json).await
}

#[tauri::command]
async fn reset_site_adapter_overrides(
  mgr: State<'_, Arc<SessionManager>>,
  webview: tauri::Webview,
) -> Result<SiteAdaptersSnapshot, String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以重置站点适配规则".to_string());
  }
  mgr.reset_site_adapter_overrides().await
}

#[tauri::command]
async fn check_for_updates(app: AppHandle) -> Result<UpdateCheckResult, String> {
  updater::check_for_updates(&app).await
}

#[tauri::command]
async fn download_and_install_update(
  app: AppHandle,
  request: InstallUpdateRequest,
) -> Result<InstallUpdateOutcome, String> {
  updater::download_and_install_update(&app, request).await
}

#[tauri::command]
async fn open_external_url(app: AppHandle, url: String) -> Result<(), String> {
  updater::open_external_url(&app, &url).await
}

#[tauri::command]
async fn get_community_qr(force: Option<bool>) -> Result<updater::CommunityQrInfo, String> {
  updater::fetch_community_qr(force.unwrap_or(false)).await
}

#[tauri::command]
async fn get_special_thanks(force: Option<bool>) -> Result<updater::SpecialThanksInfo, String> {
  updater::fetch_special_thanks(force.unwrap_or(false)).await
}

#[tauri::command]
async fn window_control(
  app: AppHandle,
  webview: tauri::Webview,
  action: String,
) -> Result<(), String> {
  if webview.label() != "manager" {
    return Err("仅账号管理页可以控制主窗口".to_string());
  }
  #[cfg(desktop)]
  {
    let Some(win) = app.get_window("main") else {
      return Ok(());
    };
    match action.as_str() {
      "start_dragging" => {
        win.start_dragging().map_err(|e| format!("窗口拖拽失败: {e}"))?;
      }
      "minimize" => {
        win.minimize().map_err(|e| format!("最小化失败: {e}"))?;
      }
      "toggle_maximize" => {
        let max = win.is_maximized().unwrap_or(false);
        if max {
          win.unmaximize().map_err(|e| format!("还原窗口失败: {e}"))?;
        } else {
          win.maximize().map_err(|e| format!("最大化失败: {e}"))?;
        }
      }
      "close" => {
        win.close().map_err(|e| format!("关闭窗口失败: {e}"))?;
      }
      _ => {}
    }
  }
  #[cfg(not(desktop))]
  let _ = (app, action);
  Ok(())
}

#[cfg(desktop)]
fn resolve_default_app_data_dir() -> Option<std::path::PathBuf> {
  #[cfg(target_os = "macos")]
  {
    return std::env::var_os("HOME").map(|home| {
      std::path::PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join("com.ldjx.accountmanager")
    });
  }
  #[cfg(windows)]
  {
    return std::env::var_os("APPDATA")
      .map(|appdata| std::path::PathBuf::from(appdata).join("com.ldjx.accountmanager"));
  }
  #[cfg(all(not(target_os = "macos"), not(windows)))]
  {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
      return Some(std::path::PathBuf::from(xdg).join("com.ldjx.accountmanager"));
    }
    std::env::var_os("HOME").map(|home| {
      std::path::PathBuf::from(home)
        .join(".local")
        .join("share")
        .join("com.ldjx.accountmanager")
    })
  }
}

#[cfg(desktop)]
fn extract_cue_callback_arg<I, S>(args: I) -> Option<String>
where
  I: IntoIterator<Item = S>,
  S: AsRef<str>,
{
  let mut iter = args.into_iter();
  while let Some(arg) = iter.next() {
    let s = arg.as_ref().trim();
    if s == "--cue-callback" {
      if let Some(next) = iter.next() {
        let val = next.as_ref().trim();
        if !val.is_empty() {
          return Some(val.to_string());
        }
      }
    } else if s.starts_with("cuedev://") || s.starts_with("cue://") {
      return Some(s.to_string());
    }
  }
  None
}

/// 从 `qiangai://open/<短ID>` 提取号 ID（与服务端 accounts.json 的 id 一致）。
#[cfg(desktop)]
fn extract_qiang_open_arg<I, S>(args: I) -> Option<String>
where
  I: IntoIterator<Item = S>,
  S: AsRef<str>,
{
  for arg in args {
    let s = arg.as_ref().trim();
    if let Some(rest) = s.strip_prefix("qiangai://open/") {
      let id = rest
        .trim_end_matches('/')
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim();
      if !id.is_empty() {
        return Some(id.to_string());
      }
    }
  }
  None
}

/// QiangAI 网页「上号管理 → 原生池」唤起：`qiangai://pool`。
#[cfg(desktop)]
fn extract_qiang_pool_arg<I, S>(args: I) -> bool
where
  I: IntoIterator<Item = S>,
  S: AsRef<str>,
{
  for arg in args {
    let s = arg.as_ref().trim();
    if s == "qiangai://pool" || s.starts_with("qiangai://pool/") || s.starts_with("qiangai://pool?") {
      return true;
    }
  }
  false
}

/// 收到 pool 深链：收起原生窗口、回到多屏工作室，并通知前端自动平铺。
#[cfg(desktop)]
fn qiang_pool_from_deeplink(app: &tauri::AppHandle) {
  if let Some(mgr) = app.try_state::<Arc<SessionManager>>() {
    let mgr = (*mgr).clone();
    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
      let _ = mgr.back_to_workbench(&app_handle).await;
    });
  }
  use tauri::Emitter;
  let _ = app.emit_to("main", "qiang://pool", ());
}

/// 网页「原生」按钮唤起：短 ID 还原为导入时的 uuid5，然后切换并打开该号原生窗口。
#[cfg(desktop)]
fn qiang_open_from_deeplink(app: &tauri::AppHandle, short_id: &str) {
  let clean = short_id.trim().trim_end_matches('/');
  if clean.is_empty() {
    return;
  }
  let uuid = uuid::Uuid::new_v5(
    &uuid::Uuid::NAMESPACE_DNS,
    format!("muse:{clean}").as_bytes(),
  )
  .to_string();
  if let Some(mgr) = app.try_state::<Arc<SessionManager>>() {
    let mgr = (*mgr).clone();
    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
      let _ = mgr.switch_account(&app_handle, "muse", &uuid).await;
    });
  }
}

#[cfg(desktop)]
fn try_forward_cue_callback_from_cli() -> bool {
  use std::io::{Read, Write};

  let Some(raw_url) = extract_cue_callback_arg(std::env::args().skip(1)) else {
    return false;
  };
  let Some(app_data_dir) = resolve_default_app_data_dir() else {
    return true;
  };
  let Ok(port_raw) = std::fs::read_to_string(app_data_dir.join("cue-callback-port")) else {
    return true;
  };
  let Ok(port) = port_raw.trim().parse::<u16>() else {
    return true;
  };
  let query = url::form_urlencoded::Serializer::new(String::new())
    .append_pair("url", &raw_url)
    .finish();
  let mut stream_opt = std::net::TcpStream::connect(("127.0.0.1", port)).ok();
  if stream_opt.is_none() {
    std::thread::sleep(std::time::Duration::from_millis(150));
    stream_opt = std::net::TcpStream::connect(("127.0.0.1", port)).ok();
  }
  if let Some(mut stream) = stream_opt {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(3)));
    let req = format!(
      "GET /cue-callback?{query} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    );
    let _ = stream.write_all(req.as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let mut resp = [0u8; 256];
    let _ = stream.read(&mut resp);
  }
  true
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
  let _ = rustls::crypto::ring::default_provider().install_default();
  #[cfg(desktop)]
  if try_forward_cue_callback_from_cli() {
    return;
  }

  let _tokio_runtime = tokio::runtime::Builder::new_multi_thread()
    .enable_all()
    .thread_stack_size(8 * 1024 * 1024)
    .build()
    .ok()
    .inspect(|rt| {
      tauri::async_runtime::set(rt.handle().clone());
    });

  let builder = tauri::Builder::default();

  #[cfg(desktop)]
  let builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
    // QiangAI 网页「上号管理 → 原生池」：qiangai://pool（应用已运行时走这里）。
    if extract_qiang_pool_arg(args.iter().map(|s| s.as_str())) {
      qiang_pool_from_deeplink(app);
    }
    // 网页「原生」按钮唤起：qiangai://open/<短ID>（应用已运行时走这里）。
    if let Some(open_id) = extract_qiang_open_arg(args.iter().map(|s| s.as_str())) {
      qiang_open_from_deeplink(app, &open_id);
    }
    if let Some(cb_url) = extract_cue_callback_arg(args.iter().map(|s| s.as_str())) {
      if let Some(mgr) = app.try_state::<Arc<SessionManager>>() {
        let mgr_cb = Arc::clone(&mgr);
        let app_cb = app.clone();
        tauri::async_runtime::spawn(async move {
          mgr_cb.handle_cue_desktop_callback(&app_cb, &cb_url).await;
        });
      }
    }
    if let Some(win) = app.get_window("main") {
      let _ = win.unminimize();
      let _ = win.show();
      let _ = win.set_focus();
    }
  }));

  let builder = builder.plugin(tauri_plugin_notification::init());

  #[cfg(desktop)]
  let builder = builder
    .plugin(tauri_plugin_global_shortcut::Builder::new().build())
    .plugin(tauri_plugin_dialog::init());

  #[cfg(mobile)]
  let builder = builder.plugin(platform::mobile::init());

  let builder = extensions::register_plugins(builder);

  builder
    .setup(|app| {
      let app_data_dir = app.path().app_data_dir()?;
      let session_mgr = Arc::new(SessionManager::new(app_data_dir));
      app.manage(Arc::clone(&session_mgr));
      app.manage(Arc::new(QiangSessionState::default()));

      #[cfg(desktop)]
      {
        #[cfg(windows)]
        let qiang_local_dir = app
          .path()
          .app_local_data_dir()
          .or_else(|_| app.path().app_data_dir())?;
        // 上次异常退出（崩溃 / 被强杀）会留下占着数据目录的 msedgewebview2，
        // 新实例直接创建 WebView 会卡死成白屏且关不掉。检测到遗留锁且属主进程已不在时先清理。
        #[cfg(windows)]
        if let Some(lock) = qiang_running_lock_path(app.handle()) {
          let mut owns_lock = true;
          if let Ok(text) = std::fs::read_to_string(&lock) {
            if let Ok(pid) = text.trim().parse::<u32>() {
              if pid != std::process::id() && windows_pid_alive(pid) {
                owns_lock = false;
              }
            }
          }
          if owns_lock {
            if lock.exists() {
              platform::cleanup_stale_webview2_for_app();
            }
            let _ = std::fs::write(&lock, std::process::id().to_string());
          }
        }
        use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
        use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

        let toggle_item = MenuItem::with_id(app, "tray_toggle", "显示 / 隐藏窗口", true, None::<&str>)?;
        let sep_item = PredefinedMenuItem::separator(app)?;
        let quit_item = MenuItem::with_id(app, "tray_quit", "退出叠号", true, None::<&str>)?;
        let tray_menu = Menu::with_items(app, &[&toggle_item, &sep_item, &quit_item])?;
        let tray_icon = match app.default_window_icon().cloned() {
          Some(icon) => icon,
          None => tauri::image::Image::from_bytes(include_bytes!("../icons/32x32.png"))?,
        };
        let _tray = TrayIconBuilder::with_id("main-tray")
          .icon(tray_icon)
          .menu(&tray_menu)
          .tooltip("叠号 · AI 助手账号切换器")
          .show_menu_on_left_click(false)
          .on_menu_event(|app_handle, event| match event.id().as_ref() {
            "tray_toggle" => SessionManager::toggle_main_window(app_handle),
            "tray_quit" => {
              QUIT_REQUESTED.store(true, Ordering::SeqCst);
              #[cfg(windows)]
              clear_qiang_running_lock(app_handle);
              force_exit_fallback(1500);
              app_handle.exit(0);
            }
            _ => {}
          })
          .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
              button: MouseButton::Left,
              button_state: MouseButtonState::Up,
              ..
            } = event
            {
              SessionManager::toggle_main_window(tray.app_handle());
            }
          })
          .build(app)?;
        app.manage(TrayItems {
          toggle: toggle_item,
          quit: quit_item,
        });
        SessionManager::register_desktop_stop_shortcut(app.handle());

        // 标题栏直接带版本号，一眼分辨新旧版本（避免误开旧程序）
        let main_window_title = format!("{} v{}", APP_TITLE, env!("CARGO_PKG_VERSION"));
        let main_window_builder = tauri::window::WindowBuilder::new(app, "main")
          .title(main_window_title)
          .inner_size(1240.0, 800.0)
          .min_inner_size(760.0, 520.0);
        #[cfg(target_os = "macos")]
        let main_window_builder = main_window_builder
          .title_bar_style(tauri::TitleBarStyle::Overlay)
          .hidden_title(true);
        // QiangAI 原生号池使用系统原生标题栏：可拖动、可缩放、有关闭键。
        // 原叠号器自绘标题栏，qiang.html 没有自绘，因此必须保留系统装饰。
        #[cfg(windows)]
        let main_window_builder = main_window_builder.decorations(true);
        let main_window = main_window_builder.build()?;
        let initial_zoom = session_mgr.ui_zoom_factor();
        #[cfg(target_os = "macos")]
        platform::position_macos_traffic_lights(
          &main_window,
          28.0 * initial_zoom,
          39.0 * initial_zoom,
        );

        #[cfg(windows)]
        let win_wv_base_dir = qiang_local_dir.clone();
        #[cfg(windows)]
        let win_use_sw = platform::windows_manager_should_use_sw_render(&win_wv_base_dir);

        let build_manager_wv = |#[allow(unused_variables)] sw_mode: bool| {
          let builder =
            tauri::webview::WebviewBuilder::new("manager", tauri::WebviewUrl::App("qiang.html".into()))
              .disable_drag_drop_handler()
              .on_navigation(|url| {
                url.as_str() == "about:blank"
                  || url.scheme() == "tauri"
                  || url.domain() == Some("tauri.localhost")
                  || (cfg!(dev) && url.host_str() == Some("localhost"))
              });
          #[cfg(windows)]
          let builder = {
            let args = platform::windows_manager_webview_args(sw_mode);
            if sw_mode {
              let wv_dir = win_wv_base_dir.join("manager-webview2-safe");
              let _ = std::fs::create_dir_all(&wv_dir);
              builder.data_directory(wv_dir).additional_browser_args(&args)
            } else {
              builder.additional_browser_args(&args)
            }
          };
          builder
        };

        #[cfg(windows)]
        let init_child_size: tauri::Size = main_window
          .inner_size()
          .ok()
          .filter(|s| s.width > 0 && s.height > 0)
          .map(Into::into)
          .unwrap_or_else(|| tauri::LogicalSize::new(1240.0, 800.0).into());

        #[cfg(windows)]
        let _manager_wv = main_window.add_child(
          build_manager_wv(win_use_sw),
          tauri::PhysicalPosition::new(0, 0),
          init_child_size,
        )?;
        #[cfg(not(windows))]
        let _manager_wv = main_window.add_child(
          build_manager_wv(false),
          tauri::LogicalPosition::new(0.0, 0.0),
          tauri::LogicalSize::new(1240.0, 800.0),
        )?;
        #[cfg(windows)]
        {
          platform::lock_windows_manager_webview_zoom(&_manager_wv, initial_zoom);
          platform::attach_windows_manager_recovery(&_manager_wv);
          let app_wd = app.handle().clone();
          let mgr_wd = Arc::clone(&session_mgr);
          tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            if MANAGER_UI_MOUNTED.load(Ordering::SeqCst) {
              return;
            }
            mgr_wd.recompute_desktop_bounds(&app_wd).await;
            if let Some(wv) = app_wd.get_webview("manager") {
              platform::force_show_and_reload_windows_webview(&wv);
            }
          });
        }
        #[cfg(not(windows))]
        let _ = _manager_wv.set_zoom(initial_zoom);

        let app_for_resize = app.handle().clone();
        let mgr_for_resize = Arc::clone(&session_mgr);
        let resize_seq = Arc::new(std::sync::atomic::AtomicU64::new(0));
        main_window.on_window_event(move |event| match event {
          tauri::WindowEvent::Resized(_)
          | tauri::WindowEvent::ScaleFactorChanged { .. } => {
            #[cfg(target_os = "macos")]
            if let Some(win) = app_for_resize.get_window("main") {
              let z = mgr_for_resize.ui_zoom_factor();
              platform::position_macos_traffic_lights(&win, 28.0 * z, 39.0 * z);
            }
            let seq = resize_seq.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
            let seq_ref = Arc::clone(&resize_seq);
            let app_inner = app_for_resize.clone();
            let mgr_inner = Arc::clone(&mgr_for_resize);
            tauri::async_runtime::spawn(async move {
              tokio::time::sleep(std::time::Duration::from_millis(16)).await;
              if seq_ref.load(Ordering::SeqCst) == seq {
                mgr_inner.recompute_desktop_bounds(&app_inner).await;
              }
            });
          }
          tauri::WindowEvent::Focused(focused) => {
            mgr_for_resize.set_main_window_focused(*focused);
            #[cfg(target_os = "macos")]
            if let Some(win) = app_for_resize.get_window("main") {
              let z = mgr_for_resize.ui_zoom_factor();
              platform::position_macos_traffic_lights(&win, 28.0 * z, 39.0 * z);
            }
            if *focused {
              let app_inner = app_for_resize.clone();
              let mgr_inner = Arc::clone(&mgr_for_resize);
              tauri::async_runtime::spawn(async move {
                mgr_inner.trigger_silent_sync(&app_inner, false).await;
                mgr_inner.trigger_cloud_pull_on_resume(&app_inner, 60_000);
              });
            }
          }
          tauri::WindowEvent::CloseRequested { api, .. } => {
            mgr_for_resize.trigger_telemetry_flush();
            // QiangAI 原生号池：点系统关闭键 = 真正退出进程并清掉会话，
            // 保证下次打开必须重新输入密码登录，不会留在托盘内存态里"自动登录"。
            let is_qiang = app_for_resize.config().identifier == "com.qiangai.nativepool";
            if is_qiang {
              if let Some(qs) = app_for_resize.try_state::<Arc<QiangSessionState>>() {
                *qs.base_url.lock().unwrap() = None;
                *qs.cookie.lock().unwrap() = None;
              }
              #[cfg(windows)]
              clear_qiang_running_lock(&app_for_resize);
              QUIT_REQUESTED.store(true, Ordering::SeqCst);
              // 即使 WebView2 销毁卡住，也保证 1.5 秒内真正退出进程，不会再出现"关不掉"。
              force_exit_fallback(1500);
              app_for_resize.exit(0);
              return;
            }
            if !QUIT_REQUESTED.load(Ordering::SeqCst)
              && mgr_for_resize.minimize_to_tray_enabled()
            {
              api.prevent_close();
              mgr_for_resize.set_main_window_focused(false);
              if let Some(win) = app_for_resize.get_window("main") {
                let _ = win.hide();
              }
            }
          }
          _ => {}
        });
      }

      #[cfg(mobile)]
      {
        let _ = APP_TITLE;
        let mobile_wv = tauri::WebviewWindowBuilder::new(
          app,
          "manager",
          tauri::WebviewUrl::App("qiang.html".into()),
        )
        .build()?;
        #[cfg(target_os = "ios")]
        let _ = mobile_wv.set_zoom(session_mgr.ui_zoom_factor());
        let app_for_mobile = app.handle().clone();
        let mgr_for_mobile = Arc::clone(&session_mgr);
        mobile_wv.on_window_event(move |event| {
          if let tauri::WindowEvent::Focused(true) = event {
            mgr_for_mobile.trigger_cloud_pull_on_resume(&app_for_mobile, 60_000);
          }
        });
      }

      {
        use tauri::Emitter;
        use tauri_plugin_notification::NotificationExt;
        let app_notif = app.handle().clone();
        let mgr_notif = Arc::clone(&session_mgr);
        let _ = app.notification().on_action(move |performed| {
          if performed.action_id() == "dismiss" {
            return;
          }
          #[cfg(desktop)]
          if let Some(win) = app_notif.get_window("main") {
            let _ = win.unminimize();
            let _ = win.show();
            let _ = win.set_focus();
          }
          if let Some(notif_id) = performed.notification().map(|n| n.id()) {
            if let Some(target) = mgr_notif.take_notification_target(notif_id) {
              let _ = app_notif.emit("notification-open-target", &target);
            }
          }
        });
      }

      let app_for_boot = app.handle().clone();
      let mgr_for_boot = Arc::clone(&session_mgr);
      #[cfg(desktop)]
      if matches!(
        std::env::var("MAAM_PROTOCOL_SMOKE_TEST").as_deref(),
        Ok("1") | Ok("cue")
      ) {
        let app_smoke = app.handle().clone();
        let mgr_smoke = Arc::clone(&session_mgr);
        tauri::async_runtime::spawn(async move {
          mgr_smoke.run_protocol_smoke_test(&app_smoke).await;
        });
      }
      if site_adapters::has_server_configured() {
        let adapters_dir = app.path().app_data_dir()?;
        tauri::async_runtime::spawn(async move {
          site_adapters::sync_remote_adapters(adapters_dir).await;
        });
      }
      session_mgr.start_observability_loop();
      tauri::async_runtime::spawn(async move {
        mgr_for_boot.run_startup_tasks(&app_for_boot).await;
      });

      // 深链冷启动：应用未运行时点「上号管理 → 原生池」或网页「原生」按钮，argv 里带 qiangai://pool 或 qiangai://open/<短ID>。
      // 延迟到启动任务完成后再处理，确保号已加载。
      #[cfg(desktop)]
      {
        if extract_qiang_pool_arg(std::env::args().skip(1)) {
          let app_handle = app.handle().clone();
          tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
            qiang_pool_from_deeplink(&app_handle);
          });
        }
        if let Some(open_id) = extract_qiang_open_arg(std::env::args().skip(1)) {
          let app_handle = app.handle().clone();
          tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
            qiang_open_from_deeplink(&app_handle, &open_id);
          });
        }
      }

      Ok(())
    })
    .invoke_handler(tauri::generate_handler![
      qiang_login,
      qiang_fetch_accounts,
      qiang_fetch_bundle,
      qiang_logout,
      qiang_api,
      qiang_wall_jpg,
      qiang_asset_data,
      qiang_asset_download,
      #[cfg(desktop)]
      qiang_save_bundle,
      #[cfg(desktop)]
      qiang_import_bundle,
      #[cfg(desktop)]
      qiang_import_bundle_text,
      #[cfg(desktop)]
      qiang_fetch_bundle_selected,
      #[cfg(windows)]
      qiang_probe_account,
      #[cfg(windows)]
      qiang_chat_eval,
      #[cfg(windows)]
      qiang_check_update,
      #[cfg(windows)]
      qiang_install_update,
      #[cfg(desktop)]
      qiang_tile,
      #[cfg(desktop)]
      qiang_untile,
      #[cfg(desktop)]
      qiang_back,
      #[cfg(desktop)]
      qiang_reload_tile,
      qiang_set_warm_keep,
      #[cfg(desktop)]
      qiang_set_download_dir,
      #[cfg(desktop)]
      qiang_open_download_dir,
      #[cfg(desktop)]
      qiang_open_admin,
      get_manager_state,
      select_provider,
      add_account,
      rename_account,
      test_account_proxy,
      update_relay_proxy_settings,
      fetch_subscription_nodes,
      save_proxy_pool,
      rotate_account_proxy_session,
      delete_proxy_pool,
      test_proxy_pool,
      check_accounts_proxy_health,
      copy_account_cookie,
      import_account_cookies,
      start_cue_browser_login,
      import_cue_token_or_cookies,
      refresh_cue_account_status,
      sync_cue_agents,
      select_cue_agent,
      save_cue_custom_role,
      delete_cue_custom_role,
      logout_cue_account,
      start_xiaodou_qr_login,
      poll_xiaodou_qr_login,
      logout_xiaodou_account,
      start_dot_browser_login,
      cancel_dot_browser_login,
      complete_dot_oauth_callback,
      logout_dot_account,
      start_gemini_browser_login,
      cancel_gemini_browser_login,
      send_xiaodou_sms_code,
      login_xiaodou_sms_code,
      open_xiaodou_sso_login,
      check_xiaodou_login_status,
      cancel_cue_browser_waiting,
      reopen_hark_browser_login,
      cancel_hark_browser_waiting,
      send_cue_direct_message,
      clear_cue_direct_chat,
      set_account_lightweight_chat,
      prewarm_account,
      batch_set_lightweight_chat,
      send_direct_message,
      resolve_direct_approval,
      clear_direct_chat,
      cancel_direct_message,
      retry_direct_message,
      export_chat_markdown,
      set_protocol_capture_enabled,
      export_protocol_capture,
      remove_account,
      reorder_accounts,
      reorder_providers,
      reorder_group_chats,
      reload_account,
      clear_account_data,
      reveal_downloaded_file,
      pick_download_directory,
      switch_account,
      set_modal_active,
      set_ui_zoom,
      set_desktop_drawer_open,
      set_desktop_left_pane_width,
      set_app_theme,
      set_app_language,
      open_official_site,
      resolve_uuid_conflict,
      dismiss_notice,
      trigger_quota_sync,
      update_app_settings,
      translate_text,
      test_reply_notification,
      switch_direct_chat_topic,
      delete_direct_chat_topic,
      save_prompt_template,
      delete_prompt_template,
      upsert_note,
      delete_note,
      export_note_markdown,
      set_ai_note_access,
      resolve_ai_note_action,
      undo_ai_note_action,
      add_custom_provider,
      delete_custom_provider,
      update_webdav_auto_sync,
      update_cloud_sync_config,
      export_cloud_sync_config_qr,
      import_cloud_sync_config_uri,
      select_group_chat,
      create_group_chat,
      update_group_chat,
      delete_group_chat,
      send_group_message,
      retry_group_message,
      resolve_group_approval,
      load_cached_media,
      load_chat_history,
      save_cached_media_to_downloads,
      sync_group_message_reply,
      clear_group_messages,
      start_group_new_topic,
      update_group_knowledge,
      append_group_shared_context,
      upsert_external_agent,
      delete_external_agent,
      fetch_openai_models,
      check_desktop_control_permissions,
      get_desktop_queue_status,
      open_desktop_permission_settings,
      update_computer_use_settings,
      stop_desktop_control,
      resolve_desktop_approval,
      get_local_mcp_status,
      update_local_mcp_server,
      upsert_mcp_server,
      delete_mcp_server,
      test_mcp_server,
      pick_local_attachment_files,
      read_clipboard_image,
      convert_heic_to_jpeg,
      update_group_workflow,
      stop_group_relay,
      reset_group_thread_binding,
      get_site_adapters,
      save_site_adapter_overrides,
      reset_site_adapter_overrides,
      check_for_updates,
      download_and_install_update,
      get_community_qr,
      get_special_thanks,
      window_control,
      open_external_url,
      export_sync_bundle,
      import_sync_bundle,
      start_lan_sync_share,
      start_relay_sync_share,
      stop_lan_sync_share,
      pull_lan_sync_share,
      scan_sync_qr_code,
      test_webdav_sync,
      push_webdav_sync,
      pull_webdav_sync,
      test_cloud_sync,
      push_cloud_sync,
      pull_cloud_sync,
      self_hosted_sync_auth,
      self_hosted_sync_list_devices,
      self_hosted_sync_revoke_device,
      self_hosted_sync_logout,
      self_hosted_sync_pull_events_now,
      account_auth,
      account_refresh_profile,
      account_list_devices,
      account_revoke_device,
      account_logout,
      get_browser_bridge_status,
      update_browser_bridge_config,
      open_browser_extension_dir,
      get_im_channel_statuses,
      save_im_channel,
      delete_im_channel,
      start_wechat_ilink_qr_login,
      poll_wechat_ilink_qr_login,
      record_telemetry_feature,
      record_client_diagnostic_log,
      build_diagnostic_preview,
      export_diagnostic_bundle,
      submit_diagnostic_report,
    ])
    .build(tauri::generate_context!())
    .expect("error while building tauri application")
    .run(|app_handle, event| {
      if matches!(event, tauri::RunEvent::Exit) {
        #[cfg(desktop)]
        if let Some(mgr) = app_handle.try_state::<Arc<SessionManager>>() {
          mgr.shutdown_local_services();
        }
        extensions::on_app_exit();
        singbox_sidecar::shutdown_all();
      }
      #[cfg(target_os = "macos")]
      if let tauri::RunEvent::Reopen {
        has_visible_windows: false,
        ..
      } = event
      {
        if let Some(win) = app_handle.get_window("main") {
          let _ = win.unminimize();
          let _ = win.show();
          let _ = win.set_focus();
        }
      }
      #[cfg(mobile)]
      if let tauri::RunEvent::Resumed = event {
        if let Some(mgr) = app_handle.try_state::<Arc<SessionManager>>() {
          mgr.trigger_cloud_pull_on_resume(app_handle, 60_000);
        }
      }
      #[cfg(all(not(target_os = "macos"), not(mobile)))]
      let _ = app_handle;
    });
}
