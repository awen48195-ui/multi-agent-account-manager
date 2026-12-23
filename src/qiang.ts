import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

type QiangUser = { name: string; username: string; role: string };
type QiangLoginResult = { user: QiangUser };
type AssignedAccount = { id: string; name: string; email: string; label: string; uuid?: string };
type AssignedResult = { accounts: AssignedAccount[] };
type LocalAccount = {
  providerId: string; uuid: string; alias: string; proxyUrl: string | null; authState: string;
};
type ManagerState = { accounts: LocalAccount[]; notice?: string | null };
type Win = {
  id: string; name: string; label: string; running: boolean;
  quota: any; email: string; note: string; proxy: string; tz: string;
  // 从本地号包补全的展示字段
  alias?: string; ip?: string; quotaFull?: string;
  exitLine?: string; exitIp?: string; exitLabel?: string;
  authState?: string;
};

const app = document.querySelector<HTMLDivElement>("#app")!;
const toastEl = document.querySelector<HTMLDivElement>("#toast")!;

const state = {
  user: null as QiangUser | null,
  assigned: [] as AssignedAccount[],
  accounts: [] as LocalAccount[],
  windows: [] as Win[],
  connected: false,
  busy: false,
  error: "",
  tab: "pool" as "overview" | "pool" | "assign",
  cols: 1 as 1 | 2 | 4,
  tilePage: 0,
  switching: false,
  tiled: false,
  // 当前在右侧原生窗口里打开的号 id
  activeId: "" as string,
  images: {} as Record<string, string>,
  // JSON 版 bundle 的富信息（email/note/proxy/quota），按 profile id 索引
  bundleDetail: new Map<string, any>(),
  server: localStorage.getItem("qiang_server") || "https://awenai.cc",
  username: localStorage.getItem("qiang_username") || "",
  passphrase: localStorage.getItem("qiang_passphrase") || "Muse@2026Share",
  rememberPass: localStorage.getItem("qiang_remember_pass") !== "0",
  notes: JSON.parse(localStorage.getItem("qiang_notes") || "{}") as Record<string, string>,
  search: "",
  addOpen: false,
  addBusy: false,
  bundleOpen: false,
  bundleSelected: {} as Record<string, boolean>,
  maximizedId: "",
  focusId: "",
  noteEdit: null as null | { id: string; value: string },
  editAcc: null as null | { id: string; name: string; email: string; busy: boolean },
  updateCurrent: "",
  updateLatest: "",
  updateHas: false,
  updateBusy: false,
};

let workbenchKeydownHandler: ((ev: KeyboardEvent) => void) | null = null;
let nativeOpenSeq = 0;
let tileApplySeq = 0;

function esc(value: unknown): string {
  return String(value ?? "").replaceAll("&", "&amp;").replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;").replaceAll('"', "&quot;").replaceAll("'", "&#39;");
}
let toastTimer: number | undefined;
function toast(message: string): void {
  toastEl.textContent = message;
  toastEl.classList.add("show");
  window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => toastEl.classList.remove("show"), 2400);
}

function topbar(actions: string, controls: string): string {
  return `<div class="topbar">
    <div class="top-row">
      <div class="brand"><div class="logo">Q</div><div>
        <h1>QiangAI 原生号池</h1>
        <p>多屏工作室 · 账号池 · 一号一窗原生画质</p>
      </div></div>
      ${tabsHtml()}
      <div class="actions">${actions}</div>
    </div>
    <div class="ctrl-row">${controls}</div>
  </div>`;
}

/* 顶栏操作按钮：工作台状态下统一放这里 */
function topActions(): string {
  return `<button class="btn ghost" id="back-btn">← 返回账号池</button>
    <button class="btn ghost" id="refresh-btn">刷新</button>
    <button class="btn ghost" id="dl-bundle">下载原生号包</button>
    <button class="btn ghost" id="import-bundle" title="从 .maam 号包导入恢复登录态">导入原生号包</button>
    <button class="btn ${state.updateHas ? "purple" : "ghost"}" id="update-btn" ${state.updateBusy ? "disabled" : ""} title="检查并更新到最新版本">${state.updateBusy ? "更新中…" : (state.updateHas && state.updateLatest ? `更新到 v${esc(state.updateLatest)}` : "更新")}</button>
    <button class="btn ghost" id="logout-btn">退出</button>
    <button class="btn ghost" id="help-btn">使用说明</button>`;
}

function refreshUpdateBtn(): void {
  const btn = document.querySelector<HTMLButtonElement>("#update-btn");
  if (!btn) return;
  btn.disabled = state.updateBusy;
  btn.textContent = state.updateBusy ? "更新中…" : (state.updateHas && state.updateLatest ? `更新到 v${state.updateLatest}` : "更新");
  btn.classList.toggle("purple", state.updateHas && !state.updateBusy);
  btn.classList.toggle("ghost", !(state.updateHas && !state.updateBusy));
}

async function checkQiangUpdate(silent = true): Promise<any> {
  try {
    const res = await invoke<any>("qiang_check_update");
    state.updateCurrent = String(res?.currentVersion || "");
    state.updateLatest = String(res?.latestVersion || "");
    state.updateHas = Boolean(res?.hasUpdate);
    refreshUpdateBtn();
    return res;
  } catch (e) {
    if (!silent) toast(`检查更新失败：${String(e)}`);
    return null;
  }
}

async function installQiangUpdate(): Promise<void> {
  if (state.updateBusy) return;
  state.updateBusy = true;
  refreshUpdateBtn();
  toast("正在检查更新…");
  try {
    const res = await invoke<any>("qiang_check_update");
    state.updateCurrent = String(res?.currentVersion || "");
    state.updateLatest = String(res?.latestVersion || "");
    state.updateHas = Boolean(res?.hasUpdate);
    if (!res?.hasUpdate) {
      state.updateBusy = false;
      refreshUpdateBtn();
      toast(`当前已是最新版本${state.updateCurrent ? " v" + state.updateCurrent : ""}`);
      return;
    }
    refreshUpdateBtn();
    toast(`发现新版本 v${state.updateLatest}，正在下载安装包…`);
    const out = await invoke<any>("qiang_install_update");
    toast(`正在安装 v${out?.version || state.updateLatest}，完成后会自动重启…`);
  } catch (e) {
    state.updateBusy = false;
    refreshUpdateBtn();
    toast(`更新失败：${String(e)}`);
  }
}

/* 顶栏第二行：tab + 分屏/智能切号。原生窗口从顶栏下方铺，这里永远可点 */
function topControls(): string {
  const isOverview = state.tab === "overview";
  const split = isOverview ? `<div class="seg">
    ${[1, 2, 4].map(n => `<button data-cols="${n}" class="${state.cols === n ? "active" : ""}">${n}分屏</button>`).join("")}
  </div>` : "";
  const pager = isOverview ? `<div class="seg">
    <button id="prev-page" class="btn ghost" style="border:0;border-radius:0">‹ 上一组</button>
    <span class="page-label">${state.tilePage + 1}/${tilePageCount()}</span>
    <button id="next-page" class="btn ghost" style="border:0;border-radius:0">下一组 ›</button>
  </div>` : "";
  const search = `<div class="ctrl-search">
      <div class="side-search"><span>⌕</span><input id="account-search" type="search" placeholder="搜索账号、邮箱、备注…" value="${esc(state.search)}" /></div>
      ${state.user?.role === "admin" ? `<button type="button" id="add-account-btn" title="添加新账号">+</button>` : ""}
    </div>`;
  return `${search}
    <div class="tool-right">
      ${pager}
      ${split}
      <button class="btn ghost" id="dl-dir-btn" title="设置视频/图片保存位置">保存位置</button>
      <button class="btn ghost" id="open-dir-btn" title="打开视频/图片保存目录">打开目录</button>
      <button class="btn purple" id="smart-btn">⚡ 智能切号（额度最高）</button>
    </div>`;
}

function tilePageCount(): number {
  if (!state.windows.length) return 1;
  return Math.max(1, Math.ceil(state.windows.length / state.cols));
}
function clampTilePage(): void {
  const max = tilePageCount() - 1;
  state.tilePage = Math.max(0, Math.min(max, state.tilePage));
}

/* 登录页只更新按钮/错误文字，不重建表单，避免输入中被清空 */
function setLoginBusy(busy: boolean, label?: string): void {
  state.busy = busy;
  const btn = document.querySelector<HTMLButtonElement>("#login-submit");
  if (btn) {
    btn.disabled = busy;
    btn.textContent = label ?? (busy ? "同步中…" : "连接并同步");
  }
}

function showLoginError(message: string): void {
  const el = document.querySelector<HTMLDivElement>("#login-error");
  if (!el) return;
  el.textContent = message;
  el.style.display = message ? "block" : "none";
}

function renderLogin(): void {
  app.innerHTML = `<div class="shell">
    ${topbar("", "")}
    <div class="main">
      <div class="panel login-wrap">
        <h2>连接 QiangAI</h2>
        <p class="sub">使用 qiang-ai 账号登录。客户端只拉取管理员分配给你的 Muse 号；分配几个，这里就显示几个。</p>
        <form id="login-form" autocomplete="off">
          <div class="field"><label for="server">QiangAI 地址</label>
            <input id="server" name="server" autocomplete="off" spellcheck="false" data-lpignore="true" data-1p-ignore="true" value="${esc(state.server)}" required /></div>
          <div class="field"><label for="username">账号</label>
            <input id="username" name="username" autocomplete="off" spellcheck="false" data-lpignore="true" data-1p-ignore="true" value="${esc(state.username)}" required /></div>
          <div class="field"><label for="password">密码</label>
            <input id="password" name="password" type="password" autocomplete="off" data-lpignore="true" data-1p-ignore="true" value="${state.rememberPass ? esc(localStorage.getItem("qiang_password") || "") : ""}" required /></div>
          <label class="remember"><input id="remember-pass" type="checkbox" ${state.rememberPass ? "checked" : ""} /> 记住密码（下次直接点「连接并同步」）</label>
          <div class="field"><label for="passphrase">原生包口令</label>
            <input id="passphrase" name="passphrase" autocomplete="off" spellcheck="false" data-lpignore="true" data-1p-ignore="true" value="${esc(state.passphrase)}" required /></div>
          <button id="login-submit" class="btn" style="width:100%" type="submit" ${state.busy ? "disabled" : ""}>${state.busy ? "同步中…" : "连接并同步"}</button>
          <div id="login-error" class="error" style="display:${state.error ? "block" : "none"}">${esc(state.error)}</div>
        </form>
      </div>
    </div>
  </div>`;
  const form = document.querySelector<HTMLFormElement>("#login-form")!;
  // 输入框里按回车（尤其是中文输入法确认候选）不再误触发表单提交
  form.addEventListener("keydown", (event) => {
    if (event.key !== "Enter") return;
    const target = event.target as HTMLElement | null;
    if (target?.tagName === "INPUT") event.preventDefault();
  });
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (state.busy) return;
    const data = new FormData(form);
    state.server = String(data.get("server") || "").trim().replace(/\/+$/, "");
    state.username = String(data.get("username") || "").trim();
    state.passphrase = String(data.get("passphrase") || state.passphrase).trim();
    const password = String(data.get("password") || "");
    if (!password) {
      showLoginError("请输入 QiangAI 密码");
      return;
    }
    state.rememberPass = Boolean((document.querySelector<HTMLInputElement>("#remember-pass") || {}).checked);
    localStorage.setItem("qiang_server", state.server);
    localStorage.setItem("qiang_username", state.username);
    localStorage.setItem("qiang_passphrase", state.passphrase);
    localStorage.setItem("qiang_remember_pass", state.rememberPass ? "1" : "0");
    if (state.rememberPass) localStorage.setItem("qiang_password", password);
    else localStorage.removeItem("qiang_password");
    state.error = "";
    showLoginError("");
    setLoginBusy(true, "同步中…");
    try {
      const result = await invoke<QiangLoginResult>("qiang_login", {
        serverUrl: state.server, username: state.username, password,
      });
      state.user = result.user;
      await syncAccounts();
    } catch (error) {
      state.error = String(error);
      setLoginBusy(false);
      showLoginError(state.error);
    }
  });
}

function localUuidFor(winId: string): string {
  const meta = state.assigned.find((a) => a.id === winId);
  if (meta) {
    // 服务端返回了确定性 UUID 时精确匹配，避免同名号（重名/旧残留）映射到错的本地 profile。
    if (meta.uuid) {
      const exact = state.accounts.find((a) => a.providerId === "muse" && a.uuid === meta.uuid);
      if (exact) return exact.uuid;
    }
    const acc = state.accounts.find((a) => a.providerId === "muse" && a.alias === meta.name);
    if (acc) return acc.uuid;
  }
  const acc = state.accounts.find((a) => a.providerId === "muse" && a.alias === winId);
  return acc?.uuid || "";
}
function pct(value: unknown): number | null {
  const n = Number(value);
  return Number.isFinite(n) ? Math.max(0, Math.min(100, n)) : null;
}

/* 免费额度 / 额外额度分开显示，两条进度条放同一排 */
function quotaBarsHtml(q: any): string {
  if (!q) return `<div class="quota-bars"><span class="muted">额度 —</span></div>`;
  let raw = q;
  if (typeof raw === "string") raw = { quotaText: raw };
  const freeUsed = pct(raw.planUsedPercent ?? raw.usedPercent ??
    (raw.remainPercent !== undefined ? 100 - Number(raw.remainPercent) : null) ??
    (String(raw.quotaText || raw.text || "").match(/(\d+(?:\.\d+)?)\s*%/) || [])[1]);
  const extraUsed = pct(raw.extraUsedPercent ?? null);
  const freeLabel = String(raw.planLabel || "免费版").replace(/版$/, "");
  // "额外的使用额度" → "额外"（旧写法 replace 成 "额外" 会变成 "额外额外" 重复）
  const extraLabel = String(raw.extraLabel || "额外")
    .replace(/额外的?使用额度/g, "额外")
    .replace(/额外的?额度/g, "额外");
  const reset = String(raw.planSubtext || raw.resetText || "");
  const extra = String(raw.extraValue || raw.extraRemainText || raw.extraRemain || "");
  const cell = (label: string, used: number | null, extraClass: string) => `
    <div class="quota-cell">
      <span class="quota-label">${esc(label)}</span>
      <div class="quota-bar ${extraClass}"><i style="width:${used === null ? 0 : used}%"></i></div>
      <b>${used === null ? "—" : `${used}%`}</b>
    </div>`;
  return `<div class="quota-bars" ${reset || extra ? `title="${esc([reset, extra].filter(Boolean).join(" · "))}"` : ""}>${cell(freeLabel, freeUsed, "")}${cell(extraLabel, extraUsed, "extra")}</div>`;
}

/* 账号池按「号1、号2、号3…」自然数字顺序排列 */
function accountNo(w: Win): number {
  const s = String(w.alias || w.label || w.name || "");
  const m = s.match(/号(\d+)/);
  return m ? Number(m[1]) : Number.MAX_SAFE_INTEGER;
}
function accountBadge(w: Win): string {
  const s = String(w.alias || w.label || w.name || "").trim();
  return s.match(/号\d+/)?.[0] || s.slice(0, 4) || "号";
}
function accountName(w: Win): string {
  return String(w.alias || w.label || w.name || w.id || "");
}
/* 是否已登录：优先看服务端号包里的 Cookie 标记，其次看本机登录态/邮箱 */
function windowLoggedIn(w: Win, detail?: any): boolean {
  const d = detail || state.bundleDetail.get(String(w.id));
  if (d && typeof d.hasCookies === "boolean") return d.hasCookies || w.authState === "authenticated";
  return w.authState === "authenticated" || Boolean(w.email);
}
function sortByAccountNo(wins: Win[]): Win[] {
  return [...wins].sort((a, b) => accountNo(a) - accountNo(b) || accountName(a).localeCompare(accountName(b), "zh-CN"));
}
/* 重复号名按号池顺序顺延：号11 重复时第二个显示为 号12，不出现原始 ID */
function normalizeDisplayLabels(wins: Win[]): Win[] {
  const used = new Set<string>();
  return wins.map((w, i) => {
    const raw = String(w.alias || w.label || w.name || "").trim();
    let label = /^号\d+$/.test(raw) ? raw : (raw || `号${i + 1}`);
    if (used.has(label)) {
      let n = Number.isFinite(accountNo(w)) ? accountNo(w) : i + 1;
      do { n += 1; label = `号${n}`; } while (used.has(label));
    }
    used.add(label);
    return { ...w, alias: label, label, name: label };
  });
}

/* 从本地号包补全窗口信息：编号(alias)、出口IP、邮箱、额度。
   服务端 desktop-windows 只给 id/name/running/label，富信息在号包里。 */
function enrichWindow(w: Win): Win {
  const uuid = localUuidFor(w.id);
  const acc = state.accounts.find((a) => a.providerId === "muse" && a.uuid === uuid);
  const assigned = state.assigned.find((a) => a.id === w.id);
  const detail = state.bundleDetail.get(String(w.id)) || {};
  // 编号/名称：优先服务端名称（改名后所有端立即生效），没有再退回本机旧别名
  const alias = detail.name || (assigned as any)?.name || acc?.alias || w.name || w.id;
  // 出口：服务端已按上号时选的线路返回 exitIp/exitLabel，优先展示真实出口；
  // 老号包没有这些字段时，才退回解析代理地址（那是中继入口，不是真实出口）。
  const exitLine = String(detail.exitLine || w.exitLine || "");
  const exitIp = String(detail.exitIp || w.exitIp || "");
  const exitLabel = String(detail.exitLabel || w.exitLabel || "");
  let ip = exitIp;
  if (!ip) {
    const raw = w.proxy || detail.proxy || "";
    const proxyUrl = acc?.proxyUrl || raw;
    const m = proxyUrl.match(/@([^:/]+):(\d+)/) || proxyUrl.match(/:\/\/([^:/]+):(\d+)/);
    ip = m ? `${m[1]}:${m[2]}` : "";
  }
  // 邮箱：bundle 优先，其次窗口/分配
  const email = detail.email || w.email || assigned?.email || "";
  // 额度：bundle.quota 优先，其次窗口 quota，最后本地号包富信息（含免费/额外百分比）
  let quota = detail.quota ?? w.quota;
  if (!quota && acc) {
    const a = acc as any;
    quota = a.quotaDetail || a.quotaText || a.quotaPercent || null;
  }
  const note = String(detail.note || w.note || "");
  const authState = String((acc as any)?.authState || "");
  return { ...w, alias, ip, exitLine, exitIp, exitLabel, email, note, quota, authState, label: alias, name: alias };
}
function quotaUsedPercent(q: any): number {
  if (typeof q === "number") return Math.max(0, Math.min(100, q));
  if (!q || typeof q !== "object") return 0;
  const used = pct(q.planUsedPercent ?? q.usedPercent ??
    (q.remainPercent !== undefined ? 100 - Number(q.remainPercent) : null) ?? 0);
  return used ?? 0;
}
/* 智能切号：额度最高 = 免费额度已用百分比最低 */
function sortByQuota(wins: Win[]): Win[] {
  const score = (w: Win) => 100 - quotaUsedPercent(w.quota);
  return [...wins].sort((a, b) => score(b) - score(a) || accountNo(a) - accountNo(b));
}

function tabsHtml(): string {
  // 保留「账号池」tab 与左侧常驻板块；右侧只留空，避免重复面板
  const tabs: [string, string][] = [
    ["pool", "账号池"],
    ["overview", "多屏工作室"],
    ["assign", "分配原生号"],
  ];
  return `<div class="tabs">${tabs.map(([k, label]) =>
    `<button class="tab ${state.tab === k ? "active" : ""}" data-tab="${k}" ${k === "assign" && state.user?.role !== "admin" ? 'style="display:none"' : ""}>${label}</button>`
  ).join("")}</div>`;
}

/* 账号池板块：点任意号，右侧原生窗口切到该号 */
function sideListHtml(): string {
  const q = state.search.trim().toLowerCase();
  const list = sortByAccountNo(state.windows).filter((w) => {
    if (!q) return true;
    return [w.alias, w.label, w.name, w.email, w.note, state.notes[w.id], w.ip, w.exitIp]
      .some((v) => String(v || "").toLowerCase().includes(q));
  });
  const items = list.map((w) => {
    const detail = state.bundleDetail.get(String(w.id));
    const loggedIn = windowLoggedIn(w, detail);
    const needRemote = state.user?.role === "admin" && !loggedIn;
    const statusTxt = w.email || (loggedIn ? "已登录" : "未登录 · 可远程登录");
    return `
    <div class="acct-item ${state.activeId === w.id ? "active" : ""}" data-native="${esc(w.id)}" data-side="1">
      <div class="avatar">${esc(accountBadge(w))}</div>
      <div class="acct-main">
        <div class="acct-name"><span class="dot" style="display:inline-block;width:7px;height:7px;border-radius:50%;background:${w.running ? "#16a34a" : "#b9c2d0"};margin-right:6px"></span>${esc(statusTxt)}</div>
        ${quotaBarsHtml(w.quota)}
        <div class="acct-meta"><span>${w.ip ? `出口 ${esc([w.exitLabel, w.ip].filter(Boolean).join(" · "))}` : "原生"}</span><button type="button" class="card-refresh" data-reload-tile="${esc(localUuidFor(w.id))}" title="重载此号原生画面">⟳ 刷新</button>${needRemote ? `<button type="button" class="card-refresh" data-remote-login="${esc(w.id)}" title="在浏览器打开服务器上的该号登录页（不占本机内存，登录后自动同步）">远程登录</button>` : ""}${state.user?.role === "admin" ? `<button type="button" class="card-refresh" data-rename="${esc(w.id)}" title="修改账号名称 / 邮箱（所有端同步）">改名</button>` : ""}${state.user?.role === "admin" ? `<button type="button" class="card-delete" data-delete="${esc(w.id)}" title="删除此号（同步删除上号器和本地环境）">删除</button>` : ""}</div>
        <div class="acct-note">备注：${esc(state.notes[w.id] || w.note || "无")} <button type="button" data-note="${esc(w.id)}">编辑</button></div>
      </div>
    </div>`;
  }).join("");
  return items || `<div class="hint" style="padding:12px">${q ? "没有匹配的号" : "暂无分配号，让管理员在 qiang-ai 网页端分配后点刷新。"}</div>`;
}

function sidebarHtml(): string {
  return `<aside class="sidebar">
    <div class="side-head">
      <div class="side-title"><b>账号池</b><span>${state.windows.length} 个号</span></div>
    </div>
    <div class="side-list">${sideListHtml()}</div>
  </aside>`;
}

/* 下载原生号包前先选号：明确列出要导出哪些号，避免「不知道下了哪些」 */
function bundlePickerHtml(): string {
  const wins = sortByAccountNo(state.windows);
  const selected = wins.filter(w => state.bundleSelected[w.id] !== false).length;
  const rows = wins.map(w => `<label class="bundle-row">
    <input type="checkbox" class="bundle-pick" value="${esc(w.id)}" ${state.bundleSelected[w.id] !== false ? "checked" : ""} />
    <b>${esc(w.alias || w.label || w.name)}</b>
    <span>${esc(w.email || "无邮箱")}</span>
    <em>${esc(w.exitIp || w.ip || "本地出口")}</em>
  </label>`).join("");
  return `<div class="modal-mask" id="bundle-mask">
    <div class="modal-box">
      <div class="modal-head"><b>选择要下载的原生号</b><button type="button" id="bundle-close">×</button></div>
      <div class="hint" style="background:#fff7ed;border:1px solid #fed7aa;color:#9a3412;padding:8px 10px;border-radius:8px;line-height:1.6">
        <b>原生号包用途：</b>把勾选号的登录态、代理、指纹环境导出成 .maam 文件，用于<b>换电脑或重装客户端时导入恢复</b>。
        <br>如果只是本机日常操作这些号，<b>不需要下载</b>，直接在账号池点号即可。
      </div>
      <div class="bundle-tools">
        <button type="button" class="btn ghost small" id="bundle-all">全选</button>
        <button type="button" class="btn ghost small" id="bundle-none">清空</button>
        <span class="muted">已选 ${selected}/${wins.length}</span>
      </div>
      <div class="bundle-list">${rows || `<div class="hint">没有可下载的号</div>`}</div>
      <div class="bundle-foot"><button type="button" class="btn" id="bundle-download" ${selected ? "" : "disabled"}>下载所选 ${selected} 个号</button></div>
    </div>
  </div>`;
}

function renderWorkbench(): void {
  const prevSideScroll = document.querySelector<HTMLElement>(".side-list")?.scrollTop ?? 0;
  clampTilePage();
  const wins = sortByAccountNo(state.windows);
  // 只有「账号池」tab 显示左侧账号池；多屏/添加/分配都铺满
  const showSidebar = state.tab === "pool";
  app.innerHTML = `<div class="shell">
    ${topbar(topActions(), topControls())}
    <div class="body ${showSidebar ? "" : "no-sidebar"}">
      ${showSidebar ? sidebarHtml() : ""}
      <div class="main ${state.tab === "overview" && state.tiled ? "tiled" : ""}">
        ${state.tab === "overview" ? renderOverview(wins) : ""}
        ${state.tab === "pool" ? renderPool(wins) : ""}
        ${state.tab === "assign" ? renderAssign() : ""}
      </div>
    </div>
    ${state.addOpen ? `<div class="modal-mask" id="add-mask">
      <div class="modal-box">
        <div class="modal-head"><b>添加新账号</b><button type="button" id="add-close">×</button></div>
        ${renderAdd()}
      </div>
    </div>` : ""}
    ${state.bundleOpen ? bundlePickerHtml() : ""}
    ${state.noteEdit ? `<div class="modal-mask" id="note-mask">
      <div class="modal-box" style="width:min(420px,92vw)">
        <div class="modal-head"><b>编辑备注</b><button type="button" id="note-cancel">×</button></div>
        <div class="field"><label>备注（只保存在本机）</label>
          <input id="note-input" maxlength="100" value="${esc(state.noteEdit.value)}" placeholder="给这个号写备注" />
        </div>
        <div class="bundle-foot"><button type="button" class="btn" id="note-save">保存备注</button></div>
      </div>
    </div>` : ""}
    ${state.editAcc ? `<div class="modal-mask" id="edit-mask">
      <div class="modal-box" style="width:min(460px,92vw)">
        <div class="modal-head"><b>编辑账号</b><button type="button" id="edit-cancel">×</button></div>
        <div class="field"><label>账号名称（可自由改名，保存后所有端同步）</label>
          <input id="edit-name" maxlength="24" value="${esc(state.editAcc.name)}" placeholder="如 美区号A" />
        </div>
        <div class="field"><label>登录邮箱（号池显示与成员同步用，可留空）</label>
          <input id="edit-email" maxlength="120" value="${esc(state.editAcc.email)}" placeholder="name@example.com" />
        </div>
        <div class="bundle-foot"><button type="button" class="btn" id="edit-save" ${state.editAcc.busy ? "disabled" : ""}>${state.editAcc.busy ? "保存中…" : "保存"}</button></div>
      </div>
    </div>` : ""}
  </div>`;
  bindWorkbench();
  const sideList = document.querySelector<HTMLElement>(".side-list");
  if (sideList) sideList.scrollTop = prevSideScroll;
}

/* 信息栏网格与 Rust qiang_tile 的比例保持一致：左右各留 5/19px、顶栏下 104px、底部 24px，列宽按 1/2 列平分 */

/* 统一信息栏（仿叠号器每格顶栏）：状态点 + 号名 + 邮箱 + 出口IP + 渠道 + 刷新/最大化。
   多屏用 CSS Grid 覆盖层（.tile-labels）按与 Rust 完全一致的列/行比例摆放，
   不依赖内联定位样式；单号视图用 .single-label 固定在右侧内容区上方 36px。 */
function tileHeaderHtml(w: Win, opts: { single?: boolean; maxBtn?: string } = {}): string {
  const label = accountName(w) || "号";
  const email = w.email || "";
  const ip = w.ip || w.exitIp || "";
  const uuid = localUuidFor(w.id);
  const logged = windowLoggedIn(w);
  const mailTxt = email || (logged ? "已登录 · 未填邮箱" : (opts.single ? "未登录 · 点远程登录" : "未绑定邮箱"));
  return `<div class="tile-label ${opts.single ? "single-label" : ""} ${state.focusId === w.id ? "focused" : ""}">
    <span class="tile-dot ${w.running ? "" : "idle"}"></span>
    <b class="tile-no" title="${esc(label)}">${esc(label)}</b>
    <span class="tile-mail" title="${esc(email || mailTxt)}">${esc(mailTxt)}</span>
    <span class="tile-ip" title="出口 IP">${esc(ip || "本地出口")}</span>
    <span class="tile-tag">Muse</span>
    <button type="button" data-reload-tile="${esc(uuid)}" title="重载此号原生画面">⟳ 刷新</button>
    ${opts.maxBtn || ""}
  </div>`;
}

function renderOverview(wins: Win[]): string {
  const pageInfo = wins.length > state.cols
    ? ` · 第 ${state.tilePage + 1}/${tilePageCount()} 组（点顶部「下一组」或滚轮切换，可操作全部 ${wins.length} 个号）`
    : "";
  const exit = `<div class="exit-status">出口：上号器${state.connected ? "已连接" : "未连接"} · <b>${wins.filter(w => w.running).length}</b> 个窗口在线 · ${state.tiled ? "原生画面已铺满（可直接在画面上操作）" : "正在载入原生画面…"}${pageInfo}</div>`;
  if (!wins.length) {
    return `<div class="empty">当前没有分配给你的 Muse 号。让管理员在「分配原生号」里分配，或点「刷新」。</div>`;
  }
  const gridCols = state.maximizedId ? 1 : (state.cols === 1 ? 1 : 2);
  const visible = state.tiled
    ? (state.maximizedId
        ? wins.filter(w => localUuidFor(w.id) === state.maximizedId)
        : wins.slice(state.tilePage * state.cols, state.tilePage * state.cols + state.cols))
    : [];
  const gridRows = Math.max(1, Math.ceil(visible.length / gridCols));
  const labels = state.tiled
    ? `<div class="tile-labels cols-${gridCols} rows-${gridRows}">${visible.map(w => {
        const maxBtn = state.maximizedId
          ? `<button type="button" data-restore-tile title="还原多屏">⤡ 还原</button>`
          : `<button type="button" data-maximize-tile="${esc(localUuidFor(w.id))}" title="最大化此格">⛶ 最大化</button>`;
        return tileHeaderHtml(w, { maxBtn });
      }).join("")}</div>`
    : "";
  // 原生 WebView 直接铺在顶栏下方；每个窗口上方保留 36px 给信息栏，不会被盖住。
  return `<div class="toolbar">${exit}</div>${labels}`;
}

/* 账号池：右侧单号原生窗口上方也显示同款信息栏（左右栏、原生窗口位置与 Rust 布局一致）。 */
function renderPool(wins: Win[]): string {
  if (!state.activeId) return "";
  const w = wins.find(x => x.id === state.activeId);
  return w ? tileHeaderHtml(w, { single: true }) : "";
}

/* 出口线路 key 与生产 /api/muse/egress、/api/muse/hub-create 一致 */
const DEFAULT_PROXY_OPTIONS = [
  { value: "ip1", label: "主IP（洛杉矶）· 64.83.11.178" },
  { value: "ipa", label: "出口A（拉斯维加斯）· 192.204.85.28:7085" },
  { value: "ipb", label: "出口B（洛杉矶）· 64.32.186.25:7085" },
];

function renderAdd(): string {
  return `<div class="panel"><h3>添加新账号</h3>
    <p class="hint">选好出口 IP 后，登录与该号后续使用都走同一条线路。创建后会在<b>服务器</b>打开 Muse 登录页，并在浏览器新标签打开远程登录（不占本机内存）；登录成功后自动同步回号池，点该号即可原生使用。</p>
    <form id="add-form">
      <div class="form-grid">
        <div class="field"><label>备注 / 号名</label><input id="new-name" required placeholder="如 号12" /></div>
        <div class="field"><label>登录邮箱（建议填写，用于号池显示与找回）</label><input id="new-email" type="email" placeholder="name@example.com" /></div>
      </div>
      <div class="field"><label>出口 IP</label>
        <select id="new-ip">${DEFAULT_PROXY_OPTIONS.map((o, i) =>
          `<option value="${esc(o.value)}" ${i === 0 ? "selected" : ""}>${esc(o.label)}</option>`).join("")}</select>
      </div>
      <button class="btn" type="submit" ${state.addBusy ? "disabled" : ""}>${state.addBusy ? "创建中…" : "创建并打开远程登录"}</button>
    </form>
  </div>`;
}

function renderAssign(): string {
  return `<div class="panel"><h3>分配原生号</h3>
    <p class="hint">管理员专用：选成员 + 勾选要分配的号，保存后成员客户端刷新即可看到。一号一人，不重叠。</p>
    <div id="assign-area"><div class="hint">加载中…</div></div>
  </div>`;
}

function bindSidebarItems(): void {
  document.querySelectorAll<HTMLElement>("[data-remote-login]").forEach(el => {
    el.addEventListener("click", (ev) => {
      ev.stopPropagation();
      void openRemoteLogin(el.dataset.remoteLogin || "");
    });
  });
  document.querySelectorAll<HTMLElement>("[data-rename]").forEach(el => {
    el.addEventListener("click", (ev) => {
      ev.stopPropagation();
      const id = el.dataset.rename || "";
      const w = state.windows.find(x => x.id === id);
      // 原生窗口会盖住弹窗，先收起
      void invoke("qiang_back").catch(() => undefined);
      state.editAcc = { id, name: w?.alias || w?.name || "", email: w?.email || "", busy: false };
      renderWorkbench();
      document.querySelector<HTMLInputElement>("#edit-name")?.focus();
    });
  });
  document.querySelectorAll<HTMLElement>("[data-native]").forEach(el => {
    el.addEventListener("click", (ev) => { ev.stopPropagation(); void openNative(el.dataset.native!); });
  });
  document.querySelectorAll<HTMLElement>("[data-delete]").forEach(el => {
    el.addEventListener("click", (ev) => {
      ev.stopPropagation();
      void deleteAccount(el.dataset.delete || "");
    });
  });
  document.querySelectorAll<HTMLElement>("[data-note]").forEach(el => {
    el.addEventListener("click", (ev) => {
      ev.stopPropagation();
      const id = el.dataset.note || "";
      // 先收起原生画面，否则弹窗会被原生 WebView 盖住；用自定义弹窗避免 prompt 阻塞卡死
      void invoke("qiang_back").catch(() => undefined);
      const current = state.notes[id] || state.windows.find(w => w.id === id)?.note || "";
      state.noteEdit = { id, value: current };
      renderWorkbench();
      document.querySelector<HTMLInputElement>("#note-input")?.focus();
    });
  });
}

async function bindWorkbench(): Promise<void> {
  document.querySelectorAll<HTMLElement>("[data-tab]").forEach(el => {
    el.addEventListener("click", async () => {
      if (state.switching) return;
      const next = el.dataset.tab as typeof state.tab;
      if (next === state.tab) return;
      state.switching = true;
      try {
        // 先渲染新板块，再后台收起原生窗口：避免等 WebView 关闭造成切板块卡顿
        state.tab = next;
        state.activeId = ""; state.focusId = ""; state.tiled = false; state.maximizedId = "";
        if (next === "overview") clampTilePage();
        renderWorkbench();
        if (next !== "overview") void invoke("qiang_back").catch(() => undefined);
        if (next === "assign") void loadAssign();
        if (next === "overview") void ensureAutoTile();
      } finally {
        state.switching = false;
      }
    });
  });
  document.querySelector("#back-btn")?.addEventListener("click", () => void backToPool());
  document.querySelector("#prev-page")?.addEventListener("click", () => void cycleTile(-1));
  document.querySelector("#next-page")?.addEventListener("click", () => void cycleTile(1));
  // 多屏工作室滚轮/左右键翻页，操作超过当前屏的号
  const mainEl = document.querySelector<HTMLElement>(".main");
  let wheelLock = 0;
  mainEl?.addEventListener("wheel", (ev) => {
    if (state.tab !== "overview" || tilePageCount() <= 1) return;
    ev.preventDefault();
    const now = Date.now();
    if (now - wheelLock < 500) return;
    wheelLock = now;
    void cycleTile(ev.deltaY > 0 ? 1 : -1);
  }, { passive: false });
  // 每次 render 都会调用 bindWorkbench，窗口级监听必须去重，否则越切越卡
  if (workbenchKeydownHandler) window.removeEventListener("keydown", workbenchKeydownHandler);
  workbenchKeydownHandler = (ev: KeyboardEvent) => {
    if (state.tab !== "overview" || tilePageCount() <= 1) return;
    if (ev.key === "ArrowRight") void cycleTile(1);
    else if (ev.key === "ArrowLeft") void cycleTile(-1);
  };
  window.addEventListener("keydown", workbenchKeydownHandler);
  document.querySelector("#refresh-btn")?.addEventListener("click", () => void syncAccounts());
  document.querySelector("#dl-bundle")?.addEventListener("click", () => {
    void (async () => {
      if (!state.windows.length) return toast("没有可下载的号");
      try { await invoke("qiang_back"); } catch { /* ignore */ }
      state.bundleSelected = Object.fromEntries(sortByAccountNo(state.windows).map(w => [w.id, true]));
      state.bundleOpen = true;
      renderWorkbench();
    })();
  });
  document.querySelector("#bundle-close")?.addEventListener("click", () => { state.bundleOpen = false; renderWorkbench(); });
  document.querySelector("#bundle-mask")?.addEventListener("click", (ev) => {
    if ((ev.target as HTMLElement | null)?.id === "bundle-mask") { state.bundleOpen = false; renderWorkbench(); }
  });
  document.querySelector("#bundle-all")?.addEventListener("click", () => {
    sortByAccountNo(state.windows).forEach(w => { state.bundleSelected[w.id] = true; });
    renderWorkbench();
  });
  document.querySelector("#bundle-none")?.addEventListener("click", () => {
    sortByAccountNo(state.windows).forEach(w => { state.bundleSelected[w.id] = false; });
    renderWorkbench();
  });
  document.querySelectorAll<HTMLInputElement>(".bundle-pick").forEach(el => {
    el.addEventListener("change", () => {
      state.bundleSelected[el.value] = el.checked;
      renderWorkbench();
    });
  });
  document.querySelector("#bundle-download")?.addEventListener("click", () => {
    const ids = sortByAccountNo(state.windows).filter(w => state.bundleSelected[w.id] !== false).map(w => w.id);
    if (!ids.length) return toast("请至少选择一个号");
    state.bundleOpen = false;
    renderWorkbench();
    void downloadBundle(ids);
  });
  document.querySelector("#import-bundle")?.addEventListener("click", () => void importBundle());
  document.querySelector("#update-btn")?.addEventListener("click", () => void installQiangUpdate());
  document.querySelector("#dl-dir-btn")?.addEventListener("click", () => void chooseDownloadDir());
  document.querySelector("#open-dir-btn")?.addEventListener("click", () => void openDownloadDir());
  document.querySelectorAll<HTMLElement>("[data-reload-tile]").forEach(el => {
    el.addEventListener("click", (ev) => {
      ev.stopPropagation();
      void reloadTile(el.dataset.reloadTile || "");
    });
  });
  document.querySelectorAll<HTMLElement>("[data-focus-tile]").forEach(el => {
    el.addEventListener("click", (ev) => {
      ev.stopPropagation();
      const id = el.dataset.focusTile || "";
      state.focusId = id;
      renderWorkbench();
      const w = state.windows.find(x => x.id === id);
      if (w) toast(`已聚焦：${w.alias || w.label || w.name}`);
    });
  });
  document.querySelectorAll<HTMLElement>("[data-maximize-tile]").forEach(el => {
    el.addEventListener("click", (ev) => {
      ev.stopPropagation();
      void maximizeTile(el.dataset.maximizeTile || "");
    });
  });
  document.querySelector("[data-restore-tile]")?.addEventListener("click", (ev) => {
    ev.stopPropagation();
    void restoreTile();
  });
  document.querySelector("#help-btn")?.addEventListener("click", () => toast("上号/分配在 QiangAI 网页端「叠号」里操作，点「上号管理 → 原生池」唤起本客户端；多屏工作室点画面切号，Ctrl+Shift+Q 返回"));
  document.querySelector("#logout-btn")?.addEventListener("click", () => {
    // 先同步清掉内存会话，避免异步 backToWorkbench 结束后又把工作台渲染回来。
    void invoke("qiang_logout").catch(() => undefined);
    void invoke("qiang_back").catch(() => undefined);
    state.user = null; state.assigned = []; state.accounts = []; state.windows = [];
    state.activeId = ""; state.tiled = false; state.tilePage = 0; state.tab = "pool";
    state.busy = false; state.error = ""; renderLogin();
  });
  document.querySelectorAll<HTMLElement>("[data-cols]").forEach(el => {
    el.addEventListener("click", () => {
      state.cols = Number(el.dataset.cols) as 1 | 2 | 4;
      state.tilePage = 0;
      state.maximizedId = "";
      renderWorkbench();
      // 切分屏立即重新平铺（总览下），2/4 分屏会铺不同数量的原生窗口
      if (state.tab === "overview") void applyTile();
    });
  });
  document.querySelector("#smart-btn")?.addEventListener("click", () => {
    const top = sortByQuota(state.windows)[0];
    if (!top) return toast("没有可用号");
    state.maximizedId = "";
    state.focusId = top.id;
    const label = top.alias || top.label || top.name;
    if (state.tab === "overview") {
      // 多屏工作室：定位到该号所在页、重铺并高亮该格
      const idx = sortByAccountNo(state.windows).findIndex(w => w.id === top.id);
      state.tilePage = Math.max(0, Math.floor(idx / state.cols));
      toast(`额度最高：${label}（已翻到该号并高亮）`);
      void applyTile();
    } else if (state.tab === "pool") {
      // 账号池：直接打开该号原生窗口（不跳板块）
      toast(`额度最高：${label}（正在打开）`);
      void openNative(top.id);
    } else {
      state.tab = "pool";
      renderWorkbench();
      toast(`额度最高：${label}（正在打开）`);
      void openNative(top.id);
    }
  });
  document.querySelector("#untile-btn")?.addEventListener("click", () => void backToWorkbench());
  document.querySelectorAll<HTMLElement>("[data-open]").forEach(el => {
    el.addEventListener("click", () => void loadImage(el.dataset.open!));
  });
  bindSidebarItems();
  document.querySelector<HTMLInputElement>("#account-search")?.addEventListener("input", (ev) => {
    state.search = (ev.target as HTMLInputElement).value;
    const list = document.querySelector<HTMLElement>(".side-list");
    if (list) list.innerHTML = sideListHtml();
    bindSidebarItems();
  });
  document.querySelector("#note-cancel")?.addEventListener("click", () => { state.noteEdit = null; renderWorkbench(); });
  document.querySelector("#note-mask")?.addEventListener("click", (ev) => {
    if ((ev.target as HTMLElement | null)?.id === "note-mask") { state.noteEdit = null; renderWorkbench(); }
  });
  document.querySelector("#note-save")?.addEventListener("click", () => {
    const ne = state.noteEdit;
    if (!ne) return;
    const value = (document.querySelector<HTMLInputElement>("#note-input")?.value || "").trim().slice(0, 100);
    if (value) state.notes[ne.id] = value; else delete state.notes[ne.id];
    localStorage.setItem("qiang_notes", JSON.stringify(state.notes));
    state.noteEdit = null;
    renderWorkbench();
    toast("备注已保存");
  });
  document.querySelector("#edit-cancel")?.addEventListener("click", () => { state.editAcc = null; renderWorkbench(); });
  document.querySelector("#edit-mask")?.addEventListener("click", (ev) => {
    if ((ev.target as HTMLElement | null)?.id === "edit-mask") { state.editAcc = null; renderWorkbench(); }
  });
  document.querySelector("#edit-save")?.addEventListener("click", () => { void saveAccountEdit(); });
  document.querySelector<HTMLInputElement>("#edit-name")?.addEventListener("keydown", (ev) => {
    if (ev.key === "Enter") { ev.preventDefault(); void saveAccountEdit(); }
  });
  document.querySelector("#add-account-btn")?.addEventListener("click", () => {
    // 学叠号器：先立刻渲染弹窗，原生画面收起放到后台，绝不阻塞点击
    state.activeId = "";
    state.tiled = false;
    state.maximizedId = "";
    state.addOpen = true;
    renderWorkbench();
    void invoke("qiang_back").catch(() => undefined);
  });
  document.querySelector("#add-close")?.addEventListener("click", () => {
    state.addOpen = false;
    renderWorkbench();
  });
  document.querySelector("#add-mask")?.addEventListener("click", (ev) => {
    const target = ev.target as HTMLElement | null;
    if (target?.id === "add-mask") { state.addOpen = false; renderWorkbench(); }
  });
  document.querySelectorAll<HTMLElement>("[data-copy]").forEach(el => {
    el.addEventListener("click", (ev) => {
      ev.stopPropagation();
      const v = el.dataset.copy || "";
      if (v) { void navigator.clipboard.writeText(v).then(() => toast("邮箱已复制")).catch(() => toast(v)); }
      else toast("无邮箱");
    });
  });
  const addForm = document.querySelector<HTMLFormElement>("#add-form");
  addForm?.addEventListener("submit", async (ev) => {
    ev.preventDefault();
    if (state.addBusy) return;
    const name = (document.querySelector<HTMLInputElement>("#new-name")?.value || "").trim();
    const email = (document.querySelector<HTMLInputElement>("#new-email")?.value || "").trim();
    const ip = (document.querySelector<HTMLSelectElement>("#new-ip")?.value || "ip1").trim();
    if (!name) { toast("请先填写号名（如 号12）"); return; }
    const submit = addForm.querySelector<HTMLButtonElement>("button[type=submit]");
    if (submit) { submit.disabled = true; submit.textContent = "创建中…"; }
    state.addBusy = true;
    try {
      const created = await api("/api/muse/hub-create", "POST", { name, email, ip });
      const newId = String(created.id || "");
      const actualName = String(created.name || name);
      state.addBusy = false;
      state.addOpen = false;
      renderWorkbench();
      toast(`已创建 ${actualName}：正在服务器打开登录页…`);
      await refreshPoolMeta();
      // 服务器上号：不弹本机原生窗口、不写本机 profile；直接打开远程登录页面（系统浏览器，不占本机内存）
      void openRemoteLogin(newId);
    } catch (e) {
      state.addBusy = false;
      if (submit) { submit.disabled = false; submit.textContent = "创建并弹出登录"; }
      toast(`创建失败：${String(e)}`);
    }
  });
}

async function api(path: string, method: "GET" | "POST" = "GET", body?: unknown): Promise<any> {
  return invoke("qiang_api", { path, method, body: body === undefined ? null : JSON.stringify(body) });
}

async function loadImage(id: string): Promise<void> {
  try {
    const data = await invoke<string>("qiang_wall_jpg", { profileId: id });
    state.images[id] = data;
    renderWorkbench();
  } catch (e) { toast(`画面加载失败：${String(e)}`); }
}

async function downloadBundle(ids: string[]): Promise<void> {
  try {
    const saved = await invoke<boolean>("qiang_save_bundle", { ids });
    if (saved) toast(`已保存 ${ids.length} 个号的原生号包`);
  } catch (e) {
    toast(`下载失败：${String(e)}`);
  }
}

/* 导入原生号包：从本地 .maam 文件恢复登录态/代理/指纹。
   先收起原生画面，避免文件选择框被盖住；导入成功后重新同步本地 profile。 */
async function importBundle(): Promise<void> {
  try { await invoke("qiang_back"); } catch { /* ignore */ }
  try {
    const result = await invoke<{ imported: number }>("qiang_import_bundle", { passphrase: state.passphrase });
    if (!result || !result.imported) return toast("已取消导入");
    toast(`已导入 ${result.imported} 个号，正在同步本地画面…`);
    await syncAccounts();
  } catch (e) {
    toast(`导入失败：${String(e)}`);
  }
}

/* 视频/图片保存位置：用户自选目录，之后生成的媒体都存这里 */
async function chooseDownloadDir(): Promise<void> {
  try {
    const current = localStorage.getItem("qiang_download_dir") || null;
    const picked = await invoke<string | null>("pick_download_directory", { currentDirectory: current });
    if (!picked) return;
    await invoke("qiang_set_download_dir", { directory: picked });
    localStorage.setItem("qiang_download_dir", picked);
    toast(`保存位置：${picked}`);
  } catch (e) { toast(`选择保存位置失败：${String(e)}`); }
}

async function openDownloadDir(): Promise<void> {
  try {
    await invoke("qiang_open_download_dir", { directory: localStorage.getItem("qiang_download_dir") || null });
  } catch (e) { toast(String(e)); }
}

async function reloadTile(uuid: string): Promise<void> {
  if (!uuid) return toast("该号尚未同步到本地");
  try {
    await invoke("qiang_reload_tile", { providerId: "muse", uuid });
    toast("已重新加载该号原生画面");
  } catch (e) { toast(`重载失败：${String(e)}`); }
}

/* 最大化某一格：只铺该号、占满整个工作区；再点标签栏「还原」回多屏 */
async function maximizeTile(uuid: string): Promise<void> {
  if (!uuid) return toast("该号尚未同步到本地");
  const seq = ++tileApplySeq;
  state.maximizedId = uuid;
  state.tiled = true;
  state.activeId = "";
  renderWorkbench();
  toast("正在放大此格…");
  void (async () => {
    try {
      // qiang_tile 自己会更新平铺布局并隐藏不在网格里的旧窗口，不必先 qiang_back
      await invoke("qiang_tile", { uuids: [uuid], cols: 1, offsetX: 0 });
      if (seq !== tileApplySeq) return;
      toast("已最大化此格；点标签栏「⤡ 还原」回到多屏");
    } catch (e) { if (seq === tileApplySeq) toast(`放大失败：${String(e)}`); }
  })();
}

async function restoreTile(): Promise<void> {
  state.maximizedId = "";
  if (state.tab === "overview") void applyTile();
  else { hideNativeViews(); renderWorkbench(); }
}

/* 进入总览时自动平铺：首次进入或刷新后，若尚未平铺则平铺原生画面 */
async function ensureAutoTile(): Promise<void> {
  if (state.tab !== "overview") return;
  if (state.tiled || state.activeId) return;
  if (!state.windows.length) return;
  // 等一帧让 renderWorkbench 的 DOM 落地，再铺原生窗口
  await new Promise<void>(r => setTimeout(r, 60));
  if (state.tab !== "overview" || state.tiled || state.activeId) return;
  await applyTile();
}

/* 打开某号的原生窗口：先立刻刷新界面，再后台切号。
   只有从多屏平铺切过来才需要 qiang_back 清掉平铺；从账号池单号切号时
   switch_account 自己会隐藏旧窗口，省掉一次往返，点哪个出哪个。 */
async function openNative(id: string, directUuid = ""): Promise<void> {
  let uuid = directUuid || localUuidFor(id);
  const nm = state.windows.find(w => w.id === id)?.alias || id;
  const localAcc0 = uuid ? state.accounts.find(a => a.uuid === uuid) : undefined;
  const detail0 = state.bundleDetail.get(String(id));
  const serverHasCookies = Boolean((detail0 as any)?.hasCookies);
  // 本机没有该号 → 首次按需载入；本机未登录但号池已有登录态（如远程登录过）→ 只重导这一个号
  if (!uuid || (localAcc0 && localAcc0.authState === "logged_out" && serverHasCookies)) {
    toast(uuid ? `正在导入 ${nm} 的最新登录态…` : `首次打开 ${nm}，正在载入到本机…`);
    try { uuid = await ensureLocalAccount(id, { force: Boolean(uuid) }); } catch (e) { toast(`载入失败：${String(e)}`); return; }
    if (!uuid) { toast("该号还没同步好，请稍后重试或点「刷新」"); return; }
  }
  const seq = ++nativeOpenSeq;
  const wasTiled = state.tiled;
  state.activeId = id;
  state.focusId = id;
  state.tiled = false;
  renderWorkbench();
  const acc = state.accounts.find(a => a.uuid === uuid);
  if (acc && acc.authState === "logged_out") toast("这是新号，请在原生画面手动输入邮箱密码登录");
  else toast("正在打开该号原生画面…");
  void (async () => {
    try {
      // 从多屏平铺切过来才需要 qiang_back 清掉平铺；从账号池单号切号时
      // switch_account 自己会隐藏旧窗口，省掉一次往返，点哪个出哪个。
      if (wasTiled) await invoke("qiang_back").catch(() => undefined);
      if (seq !== nativeOpenSeq) return;
      const snap = await invoke<ManagerState>("switch_account", { providerId: "muse", uuid });
      if (seq !== nativeOpenSeq) return;
      if (snap && (snap as any).notice) toast(String((snap as any).notice));
      else toast("已切到该号原生窗口；点左侧其他号可随时切换");
    } catch (e) { if (seq === nativeOpenSeq) toast(`打开失败：${String(e)}`); }
  })();
}

/* 只收起原生窗口，不渲染页面：状态立即清掉，后台执行收起，避免切 tab 卡顿 */
function hideNativeViews(): void {
  state.activeId = "";
  state.tiled = false;
  void invoke("qiang_back").catch(() => undefined);
}

/* 返回账号池（工作台）：明确回到账号池 tab，而不是停在添加/分配页 */
async function backToPool(): Promise<void> {
  hideNativeViews();
  state.tab = "pool";
  state.tilePage = 0;
  renderWorkbench();
  toast("已回到账号池");
}

/* 兼容旧调用：返回工作台 = 回到账号池 */
async function backToWorkbench(): Promise<void> {
  await backToPool();
}

async function cycleTile(delta: number): Promise<void> {
  if (state.tab !== "overview") return;
  clampTilePage();
  const max = tilePageCount() - 1;
  state.tilePage = (state.tilePage + delta + max + 1) % (max + 1);
  await applyTile();
}

async function applyTile(): Promise<void> {
  clampTilePage();
  state.maximizedId = "";
  const ordered = sortByAccountNo(state.windows);
  const start = state.tilePage * state.cols;
  const wins = ordered.slice(start, start + state.cols);
  const missing = wins.filter(w => !localUuidFor(w.id));
  if (missing.length) {
    toast(`正在载入 ${missing.length} 个号的本机环境…`);
    for (const w of missing) {
      try { await ensureLocalAccount(w.id); } catch { /* 单个失败不影响其余平铺 */ }
    }
  }
  const uuids = wins.map(w => localUuidFor(w.id)).filter(Boolean);
  if (!uuids.length) return toast("没有可平铺的号");
  const cols = state.cols === 1 ? 1 : 2;
  const seq = ++tileApplySeq;
  // 先立即渲染标签/状态，再后台铺原生窗口：翻页和切分屏不再等待 WebView
  state.tiled = true;
  state.activeId = "";
  renderWorkbench();
  toast("正在铺开原生画面…");
  void (async () => {
    try {
      // 直接重设平铺：qiang_tile 内部会重新布局并隐藏旧格子，省掉一次 qiang_back 往返
      const offsetX = state.tab === "overview" ? 0 : 356;
      const n = await invoke<number>("qiang_tile", { uuids, cols, offsetX });
      if (seq !== tileApplySeq) return;
      toast(`已平铺 ${n} 个原生窗口（第 ${state.tilePage + 1}/${tilePageCount()} 组）`);
    } catch (e) { if (seq === tileApplySeq) toast(`平铺失败：${String(e)}`); }
  })();
}

async function loadAssign(): Promise<void> {
  const area = document.querySelector<HTMLElement>("#assign-area");
  if (!area) return;
  try {
    const data = await api("/api/muse/desktop-assignments");
    const list: any[] = data.users || [];
    const pool: any[] = data.pool || [];
    const rows: any[] = data.assignments || [];
    const ownerOf = new Map<string, string>(rows.map(r => [String(r.profile_id), String(r.user_id)]));
    const nameOf = (uid: string) => {
      const u = list.find(x => String(x.id) === uid);
      return u ? `${u.name} (${u.username})` : uid;
    };
    const winName = (pid: string) => {
      const w = pool.find(x => String(x.id) === pid);
      return w ? (w.name || w.id) : pid;
    };
    const overview = list.map((u: any) => {
      const uid = String(u.id);
      const mine = rows.filter(r => String(r.user_id) === uid);
      const badges = mine.length
        ? mine.map(r => `<span class="tag">${esc(winName(String(r.profile_id)))} <b data-unassign="${esc(uid)}|${esc(r.profile_id)}" title="取消该号" style="cursor:pointer;color:#dc2626">×</b></span>`).join("")
        : `<span class="tag warn">未配号</span>`;
      return `<div class="assign-row">
        <div class="assign-who"><b>${esc(u.name)}</b> <span class="muted">(${esc(u.username)})</span> · ${mine.length} 个号</div>
        <div class="assign-badges">${badges}</div>
        ${mine.length ? `<button class="btn ghost small" data-clear="${esc(uid)}">清空该成员分配</button>` : ""}
      </div>`;
    }).join("");
    const freeWins = pool.filter(w => !ownerOf.has(String(w.id)));
    const freeHtml = freeWins.length
      ? freeWins.map(w => `<span class="tag">${esc(w.name || w.id)}</span>`).join("")
      : `<span class="muted">全部号都已分配</span>`;
    area.innerHTML = `
      <div class="panel"><h4>分配概览</h4>
        <div class="hint">号池共 ${pool.length} 个号，只显示序列号。点号后的 × 取消分配 · 点「清空」取消该成员全部分配 · 一号一人不重叠</div>
        ${overview || `<div class="hint">暂无成员</div>`}
      </div>
      <div class="panel" style="margin-top:12px"><h4>未分配的号（${freeWins.length}）</h4>
        <div class="assign-badges">${freeHtml}</div>
      </div>
      <div class="panel" style="margin-top:12px"><h4>更改 / 新增分配</h4>
        <div class="field"><label>成员</label><select id="assign-user">
          ${list.map((u: any) => `<option value="${esc(u.id)}">${esc(u.name)} (${esc(u.username)})</option>`).join("")}
        </select></div>
        <div class="field"><label>分配号（勾选，保存会覆盖该成员原有分配）</label>
          <div>${pool.map((w: any) => {
            const owner = ownerOf.get(String(w.id));
            const ownerTxt = owner ? ` · 当前: ${esc(nameOf(owner))}` : "";
            return `<label style="display:block;padding:6px 0"><input type="checkbox" class="assign-win" value="${esc(w.id)}" /> ${esc(w.name || w.id)}${ownerTxt}</label>`;
          }).join("")}</div>
        </div>
        <button class="btn" id="assign-save">保存分配</button>
      </div>`;
    document.querySelector("#assign-save")?.addEventListener("click", async () => {
      const userId = (document.querySelector<HTMLSelectElement>("#assign-user")?.value || "");
      const ids = [...document.querySelectorAll<HTMLInputElement>(".assign-win:checked")].map(el => el.value);
      if (!userId) return toast("请选择成员");
      try {
        await api("/api/muse/desktop-assignments", "POST", { userId, profileIds: ids });
        toast("已保存分配");
        void loadAssign();
      } catch (e) { toast(`保存失败：${String(e)}`); }
    });
    area.querySelectorAll<HTMLElement>("[data-unassign]").forEach(el => {
      el.addEventListener("click", async () => {
        const [uid, pid] = (el.dataset.unassign || "").split("|");
        const remain = rows.filter(r => String(r.user_id) === uid && String(r.profile_id) !== pid).map(r => String(r.profile_id));
        try {
          await api("/api/muse/desktop-assignments", "POST", { userId: uid, profileIds: remain });
          toast("已取消该号分配");
          void loadAssign();
        } catch (e) { toast(`取消失败：${String(e)}`); }
      });
    });
    area.querySelectorAll<HTMLElement>("[data-clear]").forEach(el => {
      el.addEventListener("click", async () => {
        const uid = el.dataset.clear || "";
        if (!confirm(`确认清空 ${nameOf(uid)} 的全部分配？`)) return;
        try {
          await api("/api/muse/desktop-assignments", "POST", { userId: uid, profileIds: [] });
          toast("已清空分配");
          void loadAssign();
        } catch (e) { toast(`清空失败：${String(e)}`); }
      });
    });
  } catch (e) { area.innerHTML = `<div class="error">加载失败：${esc(String(e))}</div>`; }
}

/* 编辑账号名称 / 登录邮箱：写回服务器账号池（所有端同步），改名同时迁移服务器号包文件 */
async function saveAccountEdit(): Promise<void> {
  const edit = state.editAcc;
  if (!edit || edit.busy) return;
  const name = (document.querySelector<HTMLInputElement>("#edit-name")?.value || "").trim();
  const email = (document.querySelector<HTMLInputElement>("#edit-email")?.value || "").trim();
  if (!name) { toast("账号名称不能为空"); return; }
  edit.busy = true;
  const btn = document.querySelector<HTMLButtonElement>("#edit-save");
  if (btn) { btn.disabled = true; btn.textContent = "保存中…"; }
  try {
    await api("/api/muse/account-update", "POST", { id: edit.id, name, email });
    state.editAcc = null;
    toast("已保存账号信息");
    await refreshPoolMeta();
  } catch (e) {
    edit.busy = false;
    if (btn) { btn.disabled = false; btn.textContent = "保存"; }
    toast(`保存失败：${String(e)}`);
  }
}

/* 删除号：同步删除上号器 profile、QiangAI 分配/绑定、本地登录环境 */
async function deleteAccount(id: string): Promise<void> {
  if (state.user?.role !== "admin") return toast("只有管理员可以删除账号");
  const w = state.windows.find(x => x.id === id);
  const label = w?.alias || w?.email || id;
  if (!confirm(`确认删除 ${label}？将同步删除上号器里的号、浏览器环境和本地登录数据，不可恢复。`)) return;
  const uuid = localUuidFor(id);
  hideNativeViews();
  try {
    await api("/api/muse/hub-delete", "POST", { id });
    if (uuid) {
      try { await invoke("remove_account", { providerId: "muse", uuid }); } catch { /* 本地没有就算了 */ }
    }
    delete state.notes[id];
    localStorage.setItem("qiang_notes", JSON.stringify(state.notes));
    toast(`已删除 ${label}`);
    await syncAccounts();
  } catch (e) { toast(`删除失败：${String(e)}`); }
}

/* 本地按需载入单个号：只有真正要打开该号原生窗口时才拉号包、建本地环境，
   平时在原生池里上号/看号不碰本机内存。
   已有本地有效登录态的号不再重导，避免服务器旧号包快照覆盖本机最新 Cookie。 */
async function ensureLocalAccount(id: string, opts: { force?: boolean } = {}): Promise<string> {
  if (!opts.force) {
    const have = localUuidFor(id);
    if (have) {
      const localAcc = state.accounts.find(a => a.providerId === "muse" && a.uuid === have);
      if (localAcc && localAcc.authState !== "logged_out") return have;
    }
  }
  const bundleText = await invoke<string>("qiang_fetch_bundle_selected", { ids: [id] });
  await invoke("qiang_import_bundle_text", { bundleText, passphrase: state.passphrase });
  const [snap, assigned] = await Promise.all([
    invoke<ManagerState>("get_manager_state"),
    invoke<AssignedResult>("qiang_fetch_accounts"),
  ]);
  state.accounts = snap.accounts || [];
  state.assigned = assigned.accounts || [];
  await refreshPoolMeta();
  return localUuidFor(id);
}

/* 只刷新号池/窗口/号包元数据，不导入本机 profile、不开本机 WebView2 */
async function refreshPoolMeta(): Promise<void> {
  try {
    const [assigned, detail, windows] = await Promise.all([
      invoke<AssignedResult>("qiang_fetch_accounts"),
      api("/api/muse/desktop-bundle"),
      api("/api/muse/desktop-windows"),
    ]);
    state.assigned = assigned.accounts || [];
    state.bundleDetail = new Map((detail.accounts || []).map((a: any) => [String(a.id), a]));
    state.connected = Boolean(windows.connected);
    // 服务器改了出口线路（如改走出口A）时，同步更新本机账号记录的代理（不重导 Cookie、不重新登录）
    for (const [id, d] of state.bundleDetail.entries()) {
      const want = String((d as any)?.proxy || "");
      if (!want) continue;
      const uuid = localUuidFor(id);
      if (!uuid) continue;
      const acc = state.accounts.find(a => a.providerId === "muse" && a.uuid === uuid);
      if (!acc || acc.proxyUrl === want) continue;
      try {
        const snap = await invoke<ManagerState>("rename_account", {
          providerId: "muse", uuid, alias: "", proxyUrl: want,
          timezone: null, proxyPoolId: null, proxyPoolNodeId: null, proxyViaRelay: null,
        });
        if (snap && Array.isArray(snap.accounts)) state.accounts = snap.accounts;
      } catch { /* 单个失败下次刷新再试 */ }
    }
    state.windows = normalizeDisplayLabels((windows.windows || []).map(enrichWindow));
    renderWorkbench();
  } catch { /* 下次刷新再补 */ }
}

/* 远程登录：在系统浏览器打开服务器上该号窗口的远程画面（不占本机客户端内存） */
async function openRemoteLogin(id: string): Promise<void> {
  if (!id) return;
  startRemoteWatch(id);
  let url = "";
  let lastErr = "";
  for (let i = 0; i < 15 && !url; i++) {
    try {
      const res = await api(`/api/muse/remote-view?id=${encodeURIComponent(id)}`, "GET");
      url = String(res?.url || "");
    } catch (e) { lastErr = String(e); }
    // 新号刚创建时服务器还在分配屏幕/启动 Chrome，稍等重试
    if (!url) await new Promise<void>(r => setTimeout(r, 1000));
  }
  if (!url) { toast(`打开远程登录失败：${lastErr || "服务器还没准备好远程窗口"}`); return; }
  try {
    await invoke("open_external_url", { url });
    toast("已打开远程登录页：登录成功后自动同步到号池");
  } catch (e) {
    toast(`打开远程登录失败：${String(e)}`);
  }
}

/* 轮询服务器：远程窗口登录成功后自动把 Cookie 写回号池 */
const remoteWatch = new Map<string, number>();
let remoteWatchTimer: number | undefined;
let remoteWatchBusy = false;

function startRemoteWatch(id: string): void {
  if (!id) return;
  remoteWatch.set(id, Date.now() + 15 * 60 * 1000);
  if (remoteWatchTimer === undefined) {
    remoteWatchTimer = window.setInterval(() => { void pollRemoteWatchOnce(); }, 3000);
  }
  void pollRemoteWatchOnce();
}

async function pollRemoteWatchOnce(): Promise<void> {
  if (remoteWatchBusy || !remoteWatch.size || !state.user) return;
  remoteWatchBusy = true;
  try {
    for (const [id, until] of [...remoteWatch.entries()]) {
      if (Date.now() > until) { remoteWatch.delete(id); continue; }
      try {
        const res = await api("/api/muse/remote-login-sync", "POST", { id });
        if (res?.loggedIn) {
          remoteWatch.delete(id);
          const nm = state.windows.find(w => w.id === id)?.alias || String(res.name || id);
          toast(`${nm} 远程登录成功，已同步到号池`);
          await refreshPoolMeta();
          break;
        }
      } catch { /* 下一轮再试 */ }
    }
  } finally {
    remoteWatchBusy = false;
    if (!remoteWatch.size && remoteWatchTimer !== undefined) {
      window.clearInterval(remoteWatchTimer);
      remoteWatchTimer = undefined;
    }
  }
}

/* 原生登录成功后自动识别：轮询尚未登录/缺邮箱的 Muse 号，
   探测 WebView2 里的 hatch_sess Cookie → 取邮箱与额度 → 回传号池 → 原地刷新侧栏。 */
const loginDone = new Set<string>();
const loginInFlight = new Set<string>();
const loginTries = new Map<string, number>();
let loginWatchTimer: number | undefined;
let loginPollBusy = false;

async function refreshAccountInfoInPlace(): Promise<void> {
  try {
    const [detail, windows, snap] = await Promise.all([
      api("/api/muse/desktop-bundle"),
      api("/api/muse/desktop-windows"),
      invoke<ManagerState>("get_manager_state"),
    ]);
    state.bundleDetail = new Map((detail.accounts || []).map((a: any) => [String(a.id), a]));
    state.accounts = snap.accounts || [];
    state.windows = normalizeDisplayLabels((windows.windows || []).map(enrichWindow));
    state.connected = Boolean(windows.connected);
    renderWorkbench();
  } catch { /* 下次再刷新 */ }
}

async function pollMuseLoginOnce(): Promise<void> {
  if (!state.user || loginPollBusy) return;
  loginPollBusy = true;
  try {
    const candidates = state.accounts.filter((acc) => {
      if (acc.providerId !== "muse" || !acc.uuid) return false;
      if (loginDone.has(acc.uuid) || loginInFlight.has(acc.uuid)) return false;
      if ((loginTries.get(acc.uuid) || 0) >= 45) return false;
      const assigned = state.assigned.find((a) => a.uuid === acc.uuid);
      const detail = assigned ? state.bundleDetail.get(String(assigned.id)) : null;
      const missingServer = !detail || !detail.email;
      return acc.authState !== "authenticated" || missingServer;
    });
    for (const acc of candidates) {
      if (loginInFlight.has(acc.uuid)) continue;
      loginInFlight.add(acc.uuid);
      let synced = false;
      try {
        const probe = await invoke<any>("qiang_probe_account", { uuid: acc.uuid });
        if (probe && probe.authenticated) {
          const assigned = state.assigned.find((a) => a.uuid === acc.uuid);
          const id = assigned?.id || "";
          let syncOk = false;
          if (id) {
            try {
              const qd = probe.quotaDetail || null;
              let quota: any = null;
              if (qd && typeof qd === "object") {
                const usedRaw = qd.planUsedPercent ?? (probe.quotaPercent != null ? 100 - Number(probe.quotaPercent) : null);
                const used = usedRaw == null || !Number.isFinite(Number(usedRaw)) ? null : Math.max(0, Math.min(100, Number(usedRaw)));
                quota = {
                  ...qd,
                  planUsedPercent: used == null ? undefined : Math.round(used),
                  usedPercent: used,
                  remainPercent: used == null ? null : Math.round((100 - used) * 10) / 10,
                  resetText: qd.planSubtext || qd.resetText || "",
                };
              }
              const email = /^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(String(probe.email || "")) ? String(probe.email).trim().toLowerCase() : "";
              await api("/api/muse/desktop-login-sync", "POST", {
                id, email, quota, cookies: Array.isArray(probe.cookies) ? probe.cookies : [],
              });
              syncOk = true;
            } catch { /* 回传失败保留本地，下轮再试 */ }
          }
          const emailOk = /^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(String(probe.email || ""));
          if (syncOk) {
            synced = true;
            await refreshAccountInfoInPlace();
            if (emailOk) {
              loginDone.add(acc.uuid);
              toast(`已同步登录信息：${String(probe.email).trim().toLowerCase()}`);
            } else {
              const n = (loginTries.get(acc.uuid) || 0) + 1;
              loginTries.set(acc.uuid, n);
              if (n === 1) toast("已识别登录态，正在同步邮箱与额度…");
            }
          } else {
            loginTries.set(acc.uuid, (loginTries.get(acc.uuid) || 0) + 1);
          }
        } else {
          loginTries.set(acc.uuid, (loginTries.get(acc.uuid) || 0) + 1);
        }
      } catch {
        loginTries.set(acc.uuid, (loginTries.get(acc.uuid) || 0) + 1);
      } finally {
        loginInFlight.delete(acc.uuid);
      }
      if (synced) break; // 每次只刷一个，避免同时重绘侧栏
    }
  } finally {
    loginPollBusy = false;
  }
}

function ensureLoginWatcher(): void {
  if (loginWatchTimer !== undefined) return;
  loginWatchTimer = window.setInterval(() => { void pollMuseLoginOnce(); }, 2500);
  window.setTimeout(() => { void pollMuseLoginOnce(); }, 1200);
}

async function syncAccounts(openId = ""): Promise<void> {
  state.busy = true; state.error = "";
  setLoginBusy(true, "同步中…");
  showLoginError("");
  try {
    const assigned = await invoke<AssignedResult>("qiang_fetch_accounts");
    state.assigned = assigned.accounts || [];
    // 启动/刷新时不再整包重导本地号包：整包导入会用服务器号包快照覆盖本机正在使用、
    // 已由 Muse 轮换过的登录 Cookie，导致更新/重启后已登录的号被顶掉、要求重新登录。
    // 本地已有的号沿用本机登录态；本机没有的号在第一次点开时按需导入（ensureLocalAccount）。
    const localSnap = await invoke<ManagerState>("get_manager_state");
    state.accounts = localSnap.accounts || [];
    // 只清掉服务端已不存在的本地旧号（例如重名残留的旧"号11"），
    // 否则同名账号会映射到旧 profile，打不开或登录状态错乱。
    const validUuids = new Set(state.assigned.map(a => a.uuid).filter(Boolean) as string[]);
    if (validUuids.size) {
      let removed = 0;
      for (const acc of [...state.accounts]) {
        if (acc.providerId === "muse" && acc.uuid && !validUuids.has(acc.uuid)) {
          try {
            await invoke("remove_account", { providerId: "muse", uuid: acc.uuid });
            removed += 1;
          } catch { /* 清理失败不阻塞同步 */ }
        }
      }
      if (removed) {
        const snap = await invoke<ManagerState>("get_manager_state");
        state.accounts = snap.accounts || [];
      }
    }
    state.busy = false;
    setLoginBusy(false);
    state.tab = "pool";
    state.tilePage = 0;
    hideNativeViews();
    await refreshPoolMeta();
    ensureLoginWatcher();
    void pollMuseLoginOnce();
    toast(`已同步 ${state.assigned.length} 个号`);
    window.setTimeout(() => {
      void checkQiangUpdate(true).then((r) => {
        if (r?.hasUpdate) toast(`发现新版本 v${r.latestVersion}，点右上角「更新」即可升级`);
      });
    }, 1800);
    if (openId) {
      // 轻量等待本地 profile 就绪：只重取窗口列表，不再反复导入整个号包（避免卡死）
      let opened = false;
      for (let i = 0; i < 5; i++) {
        const win = state.windows.find(w => w.id === openId);
        if (win) {
          await openNative(win.id);
          opened = true;
          break;
        }
        await new Promise<void>(r => setTimeout(r, 600));
        await refreshPoolMeta();
      }
      if (!opened) toast("新号已创建，请在账号池点它打开原生登录页");
    }
  } catch (e) {
    state.error = String(e); state.busy = false;
    setLoginBusy(false);
    showLoginError(state.error);
  }
}

// QiangAI 网页「上号管理 → 原生池」深链唤起：回到账号池
void listen("qiang://pool", () => {
  if (!state.user) return;
  state.tab = "pool";
  state.tilePage = 0;
  state.activeId = "";
  state.tiled = false;
  renderWorkbench();
});

// 启动
if (state.user) renderWorkbench(); else renderLogin();
