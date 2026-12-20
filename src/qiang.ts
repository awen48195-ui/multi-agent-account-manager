import { invoke } from "@tauri-apps/api/core";

type QiangUser = { name: string; username: string; role: string };
type QiangLoginResult = { user: QiangUser };
type AssignedAccount = { id: string; name: string; email: string; label: string };
type AssignedResult = { accounts: AssignedAccount[] };
type LocalAccount = {
  providerId: string; uuid: string; alias: string; proxyUrl: string | null; authState: string;
};
type ManagerState = { accounts: LocalAccount[] };
type Win = {
  id: string; name: string; label: string; running: boolean;
  quota: any; email: string; note: string; proxy: string; tz: string;
  // 从本地号包补全的展示字段
  alias?: string; ip?: string; quotaFull?: string;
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
  tab: "overview" as "overview" | "pool" | "add" | "assign",
  cols: 1 as 1 | 2 | 4,
  tiled: false,
  // 当前在右侧原生窗口里打开的号 id
  activeId: "" as string,
  images: {} as Record<string, string>,
  // JSON 版 bundle 的富信息（email/note/proxy/quota），按 profile id 索引
  bundleDetail: new Map<string, any>(),
  server: localStorage.getItem("qiang_server") || "https://awenai.cc",
  username: localStorage.getItem("qiang_username") || "",
  passphrase: localStorage.getItem("qiang_passphrase") || "Muse@2026Share",
};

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
      <div class="actions">${actions}</div>
    </div>
    <div class="ctrl-row">${controls}</div>
  </div>`;
}

/* 顶栏操作按钮：工作台状态下统一放这里 */
function topActions(): string {
  return `<button class="btn ghost" id="back-btn">← 返回工作台</button>
    <button class="btn ghost" id="refresh-btn">刷新</button>
    ${state.user?.role === "admin" ? `<button class="btn secondary" id="open-admin-btn">上号管理 ↗</button>` : ""}
    <button class="btn ghost" id="dl-bundle">下载原生号包</button>
    <button class="btn ghost" id="logout-btn">退出</button>
    <button class="btn ghost" id="help-btn">使用说明</button>`;
}

/* 顶栏第二行：tab + 分屏/智能切号。原生窗口从顶栏下方铺，这里永远可点 */
function topControls(): string {
  const seg = `<div class="seg">
    ${[1, 2, 4].map(n => `<button data-cols="${n}" class="${state.cols === n ? "active" : ""}">${n}分屏</button>`).join("")}
  </div>`;
  return `${tabsHtml()}
    <div class="tool-right">
      ${seg}
      <button class="btn purple" id="smart-btn">⚡ 智能切号（额度最高）</button>
    </div>`;
}

function renderLogin(): void {
  app.innerHTML = `<div class="shell">
    ${topbar("", "")}
    <div class="main">
      <div class="panel login-wrap">
        <h2>连接 QiangAI</h2>
        <p class="sub">使用 qiang-ai 账号登录。客户端只拉取管理员分配给你的 Muse 号；分配几个，这里就显示几个。</p>
        <form id="login-form">
          <div class="field"><label for="server">QiangAI 地址</label>
            <input id="server" name="server" autocomplete="off" value="${esc(state.server)}" required /></div>
          <div class="field"><label for="username">账号</label>
            <input id="username" name="username" autocomplete="username" value="${esc(state.username)}" required /></div>
          <div class="field"><label for="password">密码</label>
            <input id="password" name="password" type="password" autocomplete="new-password" required /></div>
          <div class="field"><label for="passphrase">原生包口令</label>
            <input id="passphrase" name="passphrase" value="${esc(state.passphrase)}" required /></div>
          <button class="btn" style="width:100%" type="submit" ${state.busy ? "disabled" : ""}>${state.busy ? "同步中…" : "连接并同步"}</button>
          ${state.error ? `<div class="error">${esc(state.error)}</div>` : ""}
        </form>
      </div>
    </div>
  </div>`;
  const form = document.querySelector<HTMLFormElement>("#login-form")!;
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const data = new FormData(form);
    state.server = String(data.get("server") || "").trim().replace(/\/+$/, "");
    state.username = String(data.get("username") || "").trim();
    state.passphrase = String(data.get("passphrase") || state.passphrase).trim();
    const password = String(data.get("password") || "");
    localStorage.setItem("qiang_server", state.server);
    localStorage.setItem("qiang_username", state.username);
    localStorage.setItem("qiang_passphrase", state.passphrase);
    state.busy = true; state.error = "";
    renderLogin();
    try {
      const result = await invoke<QiangLoginResult>("qiang_login", {
        serverUrl: state.server, username: state.username, password,
      });
      state.user = result.user;
      await syncAccounts();
    } catch (error) {
      state.error = String(error); state.busy = false; renderLogin();
    }
  });
}

function localUuidFor(winId: string): string {
  const meta = state.assigned.find((a) => a.id === winId);
  if (meta) {
    const acc = state.accounts.find((a) => a.providerId === "muse" && a.alias === meta.name);
    if (acc) return acc.uuid;
  }
  const acc = state.accounts.find((a) => a.providerId === "muse" && a.alias === winId);
  return acc?.uuid || "";
}
function quotaText(q: any): string {
  if (!q) return "额度 —";
  if (typeof q === "string") return `额度 ${q}`;
  // 兼容上号器/号包里各种额度字段：直接文本、剩余、已用、免费+额外
  const text = q.text ?? q.quotaText ?? q.label ?? null;
  if (text) return `额度 ${text}`;
  const free = q.free ?? q.freeQuota ?? q.daily ?? null;
  const bonus = q.bonus ?? q.bonusQuota ?? q.extra ?? null;
  if (free !== null || bonus !== null) {
    const parts: string[] = [];
    if (free !== null) parts.push(`免费 ${free}`);
    if (bonus !== null) parts.push(`额外 ${bonus}`);
    return `额度 ${parts.join(" + ")}`;
  }
  const used = q.remaining ?? q.left ?? q.used ?? q.remain ?? null;
  return used !== null ? `额度 ${used}` : "额度 —";
}

/* 从本地号包补全窗口信息：编号(alias)、出口IP、邮箱、额度。
   服务端 desktop-windows 只给 id/name/running/label，富信息在号包里。 */
function enrichWindow(w: Win): Win {
  const uuid = localUuidFor(w.id);
  const acc = state.accounts.find((a) => a.providerId === "muse" && a.uuid === uuid);
  const assigned = state.assigned.find((a) => a.id === w.id);
  const detail = state.bundleDetail.get(String(w.id)) || {};
  // 编号：优先号包 alias（号1/号2…），其次 bundle note/name，最后窗口名
  const alias = acc?.alias || detail.note || detail.name || (assigned as any)?.name || w.label || w.name || w.id;
  // 出口 IP：bundle.proxy 优先，其次号包 proxyUrl 解析，最后窗口 proxy
  let ip = w.proxy || detail.proxy || "";
  const proxyUrl = acc?.proxyUrl;
  if ((!ip || ip === "叠号原生号") && proxyUrl) {
    const m = proxyUrl.match(/@([^:/]+):(\d+)/) || proxyUrl.match(/:\/\/([^:/]+):(\d+)/);
    if (m) ip = `${m[1]}:${m[2]}`;
  }
  if (ip && ip.includes("://")) {
    const m = ip.match(/@([^:/]+):(\d+)/) || ip.match(/:\/\/([^:/]+):(\d+)/);
    if (m) ip = `${m[1]}:${m[2]}`;
  }
  // 邮箱：bundle 优先，其次窗口/分配
  const email = detail.email || w.email || assigned?.email || "";
  // 额度：bundle.quota 优先，其次窗口 quota，最后号包
  let quota = detail.quota ?? w.quota;
  if (!quota && acc) {
    const a = acc as any;
    quota = a.quotaText || a.quotaDetail || a.quotaPercent || null;
  }
  return { ...w, alias, ip, email, quota, label: alias, name: alias };
}
function sortByQuota(wins: Win[]): Win[] {
  const score = (w: Win) => {
    const q: any = w.quota;
    if (typeof q === "number") return q;
    if (q && typeof q === "object") return Number(q.remaining ?? q.left ?? q.used ?? 0);
    return 0;
  };
  return [...wins].sort((a, b) => score(b) - score(a));
}

function tabsHtml(): string {
  // 账号池已常驻左侧栏，不再单独做一个 tab（避免右侧重复面板）
  const tabs: [string, string][] = [
    ["overview", "多屏工作室"],
    ["add", "添加新账号"],
    ["assign", "分配原生号"],
  ];
  return `<div class="tabs">${tabs.map(([k, label]) =>
    `<button class="tab ${state.tab === k ? "active" : ""}" data-tab="${k}" ${k === "assign" && state.user?.role !== "admin" ? 'style="display:none"' : ""}>${label}</button>`
  ).join("")}</div>`;
}

/* 账号池板块：点任意号，右侧原生窗口切到该号 */
function sidebarHtml(): string {
  const items = state.windows.map((w) => `
    <div class="acct-item ${state.activeId === w.id ? "active" : ""}" data-native="${esc(w.id)}" data-side="1">
      <div class="avatar">${esc((w.alias || w.label || w.name || "号").slice(0, 2))}</div>
      <div class="acct-main">
        <div class="acct-name"><span class="dot" style="display:inline-block;width:7px;height:7px;border-radius:50%;background:${w.running ? "#16a34a" : "#b9c2d0"};margin-right:6px"></span>${esc(w.alias || w.label || w.name)}</div>
        <div class="acct-meta">${quotaText(w.quota)}<br>${esc(w.email || "无邮箱")}${w.ip ? `<br>出口 ${esc(w.ip)}` : ""}</div>
      </div>
    </div>`).join("");
  return `<aside class="sidebar">
    <div class="side-head">
      <div class="side-title"><b>账号池</b><span>${state.windows.length} 个号</span></div>
      <div class="hint" style="margin-top:6px">点号 → 右侧出该号原生窗口 · 快捷键 Ctrl+Shift+Q 返回工作台</div>
    </div>
    <div class="side-list">${items || `<div class="hint" style="padding:12px">暂无分配号，让管理员在 qiang-ai 网页端分配后点刷新。</div>`}</div>
  </aside>`;
}

function renderWorkbench(): void {
  const wins = state.tab === "overview" ? sortByQuota(state.windows) : state.windows;
  // 多屏工作室（总览）：隐藏左侧账号池，原生画面铺满整屏
  const isOverview = state.tab === "overview";
  app.innerHTML = `<div class="shell">
    ${topbar(topActions(), topControls())}
    <div class="body ${isOverview ? "no-sidebar" : ""}">
      ${isOverview ? "" : sidebarHtml()}
      <div class="main">
        ${state.tab === "overview" ? renderOverview(wins) : ""}
        ${state.tab === "pool" ? renderPool() : ""}
        ${state.tab === "add" ? renderAdd() : ""}
        ${state.tab === "assign" ? renderAssign() : ""}
      </div>
    </div>
  </div>`;
  bindWorkbench();
}

function renderOverview(wins: Win[]): string {
  const exit = `<div class="exit-status">出口：上号器${state.connected ? "已连接" : "未连接"} · <b>${wins.filter(w => w.running).length}</b> 个窗口在线 · ${state.tiled ? "原生画面已铺满（可直接在画面上操作）" : "正在载入原生画面…"}</div>`;
  if (!wins.length) {
    return `<div class="empty">当前没有分配给你的 Muse 号。让管理员在「分配原生号」里分配，或点「刷新」。</div>`;
  }
  // 原生 WebView 直接铺在顶栏下方，HTML 这里只留一条状态提示，不再画占位格子
  // （占位格子会被原生窗口盖住，且用户要的是"进入即原生"）
  return `<div class="toolbar">${exit}</div>`;
}

function renderPool(): string {
  const wins = state.windows;
  if (!wins.length) return `<div class="panel"><h3>账号池</h3><div class="hint">暂无分配号。让管理员分配，或点左侧「刷新」。</div></div>`;
  return `<div class="panel"><h3>账号池 · ${wins.length} 个号</h3>
    ${wins.map(w => `<div class="acct-row">
      <div class="avatar">${esc((w.alias || w.label || w.name || "号").slice(0, 2))}</div>
      <div class="acct-main"><div class="acct-name">${esc(w.alias || w.label || w.name)}</div>
        <div class="acct-meta">${esc(w.email || "无邮箱")} · ${quotaText(w.quota)}${w.ip ? ` · 出口 ${esc(w.ip)}` : ""} · ${w.running ? "在线" : "离线"}</div>
        <button class="btn secondary" style="margin-top:8px;padding:6px 10px;font-size:12px" data-native="${esc(w.id)}">原生打开</button>
      </div>
    </div>`).join("")}
  </div>`;
}

/* 已知出口（服务端无 proxy-options 接口时的兜底；与网页版一致） */
const DEFAULT_PROXY_OPTIONS = [
  { value: "64.83.11.178", label: "主IP（洛杉矶）· 64.83.11.178" },
  { value: "192.204.85.28:7085", label: "出口A（拉斯维加斯）· 192.204.85.28:7085" },
  { value: "64.32.186.25:7085", label: "出口B（洛杉矶）· 64.32.186.25:7085" },
];

function renderAdd(): string {
  return `<div class="panel"><h3>添加新账号</h3>
    <p class="hint">选好出口 IP，直接创建窗口并弹出 Muse 登录页；登录完成后回到「多屏工作室」刷新即可看到这个号。</p>
    <form id="add-form">
      <div class="form-grid">
        <div class="field"><label>备注 / 号名</label><input id="new-name" required placeholder="如 号11" /></div>
        <div class="field"><label>登录邮箱（可选）</label><input id="new-email" type="email" placeholder="name@example.com" /></div>
      </div>
      <div class="field"><label>出口 IP</label>
        <select id="new-ip">${DEFAULT_PROXY_OPTIONS.map((o, i) =>
          `<option value="${esc(o.value)}" ${i === 0 ? "selected" : ""}>${esc(o.label)}</option>`).join("")}</select>
      </div>
      <button class="btn" type="submit">创建并弹出登录</button>
    </form>
  </div>`;
}

function renderAssign(): string {
  return `<div class="panel"><h3>分配原生号</h3>
    <p class="hint">管理员专用：选成员 + 勾选要分配的号，保存后成员客户端刷新即可看到。一号一人，不重叠。</p>
    <div id="assign-area"><div class="hint">加载中…</div></div>
  </div>`;
}

async function bindWorkbench(): Promise<void> {
  document.querySelectorAll<HTMLElement>("[data-tab]").forEach(el => {
    el.addEventListener("click", () => {
      const prev = state.tab;
      state.tab = el.dataset.tab as any;
      // 离开总览先收起原生窗口，避免盖住其它 tab 的 HTML 内容
      if (prev === "overview" && state.tab !== "overview") void backToWorkbench();
      renderWorkbench();
      if (state.tab === "assign") void loadAssign();
      // 进入总览自动平铺原生画面（像叠号器一样，无需点卡片）
      if (state.tab === "overview") void ensureAutoTile();
    });
  });
  document.querySelector("#back-btn")?.addEventListener("click", () => void backToWorkbench());
  document.querySelector("#open-admin-btn")?.addEventListener("click", () => void openAdmin());
  document.querySelector("#refresh-btn")?.addEventListener("click", () => void refreshWindows());
  document.querySelector("#dl-bundle")?.addEventListener("click", () => void downloadBundle());
  document.querySelector("#help-btn")?.addEventListener("click", () => toast("多屏工作室点画面切原生号；Ctrl+Shift+Q 返回；上号/分配在 qiang-ai 网页端操作，点号会唤起本客户端"));
  document.querySelector("#logout-btn")?.addEventListener("click", () => {
    // 先同步清掉内存会话，避免异步 backToWorkbench 结束后又把工作台渲染回来。
    void invoke("qiang_logout").catch(() => undefined);
    void invoke("qiang_back").catch(() => undefined);
    state.user = null; state.assigned = []; state.accounts = []; state.windows = [];
    state.activeId = ""; state.tiled = false; state.error = ""; renderLogin();
  });
  document.querySelectorAll<HTMLElement>("[data-cols]").forEach(el => {
    el.addEventListener("click", () => {
      state.cols = Number(el.dataset.cols) as 1 | 2 | 4;
      renderWorkbench();
      // 切分屏立即重新平铺（总览下），2/4 分屏会铺不同数量的原生窗口
      if (state.tab === "overview") void applyTile();
    });
  });
  document.querySelector("#smart-btn")?.addEventListener("click", () => {
    const top = sortByQuota(state.windows)[0];
    if (!top) return toast("没有可用号");
    toast(`额度最高：${top.alias || top.label || top.name}`);
    // 智能切号 = 按额度排序后平铺前 N 个原生窗口
    if (state.tab !== "overview") state.tab = "overview";
    renderWorkbench();
    void applyTile();
  });
  document.querySelector("#untile-btn")?.addEventListener("click", () => void backToWorkbench());
  document.querySelectorAll<HTMLElement>("[data-open]").forEach(el => {
    el.addEventListener("click", () => void loadImage(el.dataset.open!));
  });
  document.querySelectorAll<HTMLElement>("[data-native]").forEach(el => {
    el.addEventListener("click", (ev) => { ev.stopPropagation(); void openNative(el.dataset.native!); });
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
    const name = (document.querySelector<HTMLInputElement>("#new-name")?.value || "").trim();
    const email = (document.querySelector<HTMLInputElement>("#new-email")?.value || "").trim();
    const ip = (document.querySelector<HTMLSelectElement>("#new-ip")?.value || "").trim();
    if (!name) return;
    try {
      await api("/api/muse/accounts", "POST", { name, email, proxy: ip });
      toast("已创建，登录页请在网页端上号管理里完成登录");
      addForm.reset();
      void refreshWindows();
    } catch (e) { toast(`创建失败：${String(e)}`); }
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

async function refreshWindows(): Promise<void> {
  try {
    const data = await api("/api/muse/desktop-windows");
    state.windows = (data.windows || []).map(enrichWindow);
    state.connected = Boolean(data.connected);
    // 刷新会重建原生窗口，先清掉平铺状态再重铺
    state.tiled = false; state.activeId = "";
    renderWorkbench();
    if (state.tab === "overview") void ensureAutoTile();
  } catch (e) { toast(`刷新失败：${String(e)}`); }
}

async function downloadBundle(): Promise<void> {
  try {
    const saved = await invoke<boolean>("qiang_save_bundle");
    if (saved) toast("原生号包已保存");
  } catch (e) {
    toast(`下载失败：${String(e)}`);
  }
}

/* 打开 qiang-ai 网页上号管理后台（复用登录会话），跳转去上号/分配 */
async function openAdmin(): Promise<void> {
  try { await invoke("qiang_open_admin"); }
  catch (e) { toast(`打开上号管理失败：${String(e)}`); }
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

/* 打开某号的原生窗口：清掉旧的平铺/前台状态，再把该号切到前台 */
async function openNative(id: string): Promise<void> {
  const uuid = localUuidFor(id);
  if (!uuid) return toast("该号还未同步到本地，请先点左侧「刷新」");
  try {
    await invoke("qiang_back");
    await invoke("switch_account", { providerId: "muse", uuid });
    state.activeId = id;
    state.tiled = false;
    renderWorkbench();
    toast("右侧已切到该号原生窗口；点左侧其他号可随时切换");
  } catch (e) { toast(`打开失败：${String(e)}`); }
}

/* 返回工作台：把原生窗口全部收起，回到图片总览 */
async function backToWorkbench(): Promise<void> {
  try {
    await invoke("qiang_back");
    state.activeId = "";
    state.tiled = false;
    renderWorkbench();
    toast("已返回工作台");
  } catch (e) { toast(`返回失败：${String(e)}`); }
}

async function applyTile(): Promise<void> {
  const wins = sortByQuota(state.windows).slice(0, state.cols);
  const uuids = wins.map(w => localUuidFor(w.id)).filter(Boolean);
  if (!uuids.length) return toast("没有可平铺的号");
  const cols = state.cols === 1 ? 1 : 2;
  try {
    await invoke("qiang_back");
    // 多屏工作室（总览）隐藏了左侧账号池，从 x=0 铺满整屏
    const offsetX = state.tab === "overview" ? 0 : 356;
    const n = await invoke<number>("qiang_tile", { uuids, cols, offsetX });
    state.tiled = true;
    state.activeId = "";
    toast(`已平铺 ${n} 个原生窗口`);
    renderWorkbench();
  } catch (e) { toast(`平铺失败：${String(e)}`); }
}

async function loadAssign(): Promise<void> {
  const area = document.querySelector<HTMLElement>("#assign-area");
  if (!area) return;
  try {
    const data = await api("/api/muse/desktop-assignments");
    const list = data.users || [];
    const allWins = data.pool || [];
    area.innerHTML = `
      <div class="field"><label>成员</label><select id="assign-user">
        ${list.map((u: any) => `<option value="${esc(u.id)}">${esc(u.name)} (${esc(u.username)})</option>`).join("")}
      </select></div>
      <div class="field"><label>分配号（勾选）</label>
        <div>${allWins.map((w: Win) => `<label style="display:block;padding:6px 0"><input type="checkbox" class="assign-win" value="${esc(w.id)}" /> ${esc(w.label || w.name)}</label>`).join("")}</div>
      </div>
      <button class="btn" id="assign-save">保存分配</button>`;
    document.querySelector("#assign-save")?.addEventListener("click", async () => {
      const userId = (document.querySelector<HTMLSelectElement>("#assign-user")?.value || "");
      const ids = [...document.querySelectorAll<HTMLInputElement>(".assign-win:checked")].map(el => el.value);
      if (!userId) return toast("请选择成员");
      try {
        await api("/api/muse/desktop-assignments", "POST", { userId, profileIds: ids });
        toast("已保存分配");
        void refreshWindows();
      } catch (e) { toast(`保存失败：${String(e)}`); }
    });
  } catch (e) { area.innerHTML = `<div class="error">加载失败：${esc(String(e))}</div>`; }
}

async function syncAccounts(): Promise<void> {
  state.busy = true; state.error = "";
  renderLogin();
  try {
    const assigned = await invoke<AssignedResult>("qiang_fetch_accounts");
    state.assigned = assigned.accounts || [];
    if (state.assigned.length) {
      const bundle = await invoke<string>("qiang_fetch_bundle");
      await invoke("import_sync_bundle", {
        bundleJson: bundle, passphrase: state.passphrase,
        includeProxy: true, includeFullConfig: false,
      });
    }
    // 兜底：拉 JSON 版 bundle，拿 email/note/proxy/quota 补全展示（desktop-windows 字段不全）
    try {
      const detail = await api("/api/muse/desktop-bundle");
      const list = detail.accounts || [];
      state.bundleDetail = new Map(list.map((a: any) => [String(a.id), a]));
    } catch { /* 接口不可用时忽略，不影响主流程 */ }
    const snapshot = await invoke<ManagerState>("get_manager_state");
    state.accounts = snapshot.accounts || [];
    state.busy = false;
    await refreshWindows();
    toast(`已同步 ${state.assigned.length} 个分配号`);
  } catch (e) {
    state.error = String(e); state.busy = false;
    renderLogin();
  }
}

// 启动
if (state.user) renderWorkbench(); else renderLogin();
