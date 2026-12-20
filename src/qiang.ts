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
  images: {} as Record<string, string>,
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

function topbar(actions: string): string {
  return `<div class="topbar">
    <div class="brand"><div class="logo">Q</div><div>
      <h1>QiangAI 原生号池</h1>
      <p>原生 WebView2 · 按分配数量动态显示 · 多号同时操作</p>
    </div></div>
    <div class="actions">${actions}</div>
  </div>`;
}

function renderLogin(): void {
  app.innerHTML = `<div class="shell">
    ${topbar("")}
    <div class="panel login-wrap">
      <h2>连接 QiangAI</h2>
      <p class="sub">使用 qiang-ai 账号登录。客户端只拉取管理员分配给你的 Muse 号；分配几个，这里就显示几个。</p>
      <form id="login-form">
        <div class="field"><label for="server">QiangAI 地址</label>
          <input id="server" name="server" autocomplete="off" value="${esc(state.server)}" required /></div>
        <div class="field"><label for="username">账号</label>
          <input id="username" name="username" autocomplete="username" value="${esc(state.username)}" required /></div>
        <div class="field"><label for="password">密码</label>
          <input id="password" name="password" type="password" autocomplete="current-password" required /></div>
        <div class="field"><label for="passphrase">原生包口令</label>
          <input id="passphrase" name="passphrase" value="${esc(state.passphrase)}" required /></div>
        <button class="btn" style="width:100%" type="submit" ${state.busy ? "disabled" : ""}>${state.busy ? "同步中…" : "连接并同步"}</button>
        ${state.error ? `<div class="error">${esc(state.error)}</div>` : ""}
      </form>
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
  const used = q.used ?? q.remaining ?? q.left ?? null;
  return used !== null ? `额度 ${used}` : "额度 —";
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
  const tabs: [string, string][] = [
    ["overview", "多屏工作室（总览）"],
    ["pool", "账号池"],
    ["add", "添加新账号"],
    ["assign", "分配原生号"],
  ];
  return `<div class="tabs">${tabs.map(([k, label]) =>
    `<button class="tab ${state.tab === k ? "active" : ""}" data-tab="${k}" ${k === "assign" && state.user?.role !== "admin" ? 'style="display:none"' : ""}>${label}</button>`
  ).join("")}</div>`;
}

function renderWorkbench(): void {
  const wins = state.tab === "overview" ? sortByQuota(state.windows) : state.windows;
  const actions = `
    <button class="btn secondary" id="dl-bundle">下载原生号包</button>
    <button class="btn ghost" id="refresh-btn">刷新</button>
    <button class="btn ghost" id="logout-btn">退出</button>`;
  app.innerHTML = `<div class="shell">
    ${topbar(actions)}
    <div class="main">
      ${tabsHtml()}
      ${state.tab === "overview" ? renderOverview(wins) : ""}
      ${state.tab === "pool" ? renderPool() : ""}
      ${state.tab === "add" ? renderAdd() : ""}
      ${state.tab === "assign" ? renderAssign() : ""}
    </div>
  </div>`;
  bindWorkbench();
}

function renderOverview(wins: Win[]): string {
  const exit = `<div class="exit-status">出口：上号器${state.connected ? "已连接" : "未连接"} · <b>${wins.filter(w => w.running).length}</b> 个窗口在线</div>`;
  const seg = `<div class="seg">
    ${[1, 2, 4].map(n => `<button data-cols="${n}" class="${state.cols === n ? "active" : ""}">${n}分屏</button>`).join("")}
  </div>`;
  const toolbar = `<div class="toolbar">${exit}
    <div class="tool-right">${seg}
      <button class="btn purple" id="smart-btn">⚡ 智能切号（额度最高）</button>
      ${state.tiled ? `<button class="btn ghost" id="untile-btn">退出原生平铺</button>` : ""}
    </div></div>`;
  if (!wins.length) {
    return toolbar + `<div class="empty">当前没有分配给你的 Muse 号。让管理员在「分配原生号」里分配，或点上方「刷新」。</div>`;
  }
  const cells = wins.map((w) => {
    const img = state.images[w.id];
    const uuid = localUuidFor(w.id);
    const native = state.tiled && uuid;
    return `<div class="cell" data-id="${esc(w.id)}">
      <div class="cell-head">
        <div class="cell-name"><span class="dot ${w.running ? "" : "off"}"></span>${esc(w.label || w.name)}</div>
        <div class="quota">${quotaText(w.quota)}</div>
      </div>
      <div class="cell-stage" data-open="${esc(w.id)}">
        ${img ? `<img src="${img}" alt="实时画面">` : `<div class="placeholder">${native ? "原生窗口已平铺" : "点此加载实时画面"}</div>`}
        ${native ? `<span class="native-badge">原生可交互</span>` : ""}
      </div>
      <div class="cell-foot">
        <button class="btn secondary" data-native="${esc(w.id)}">${native ? "已原生" : "原生打开"}</button>
        <button class="btn ghost" data-copy="${esc(w.email)}">邮箱</button>
      </div>
    </div>`;
  }).join("");
  return toolbar + `<div class="wall cols-${state.cols}">${cells}</div>`;
}

function renderPool(): string {
  const wins = state.windows;
  if (!wins.length) return `<div class="panel"><h3>账号池</h3><div class="hint">暂无分配号。让管理员分配，或点「刷新」。</div></div>`;
  return `<div class="panel"><h3>账号池 · ${wins.length} 个号</h3>
    ${wins.map(w => `<div class="acct-row">
      <div class="avatar">${esc((w.label || w.name || "号").slice(0, 2))}</div>
      <div class="acct-main"><div class="acct-name">${esc(w.label || w.name)}</div>
        <div class="acct-meta">${esc(w.email || "无邮箱")} · ${quotaText(w.quota)} · ${w.running ? "在线" : "离线"}</div></div>
    </div>`).join("")}
  </div>`;
}

function renderAdd(): string {
  return `<div class="panel"><h3>添加新账号</h3>
    <p class="hint">在上号器里创建新窗口并打开 Muse 登录页。创建后在网页端「分配原生号」把它分配给你。</p>
    <form id="add-form">
      <div class="form-grid">
        <div class="field"><label>号名（备注）</label><input id="new-name" required placeholder="如 号11" /></div>
        <div class="field"><label>出口 IP / 代理</label><input id="new-ip" placeholder="留空用默认出口" /></div>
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
      state.tab = el.dataset.tab as any;
      renderWorkbench();
      if (state.tab === "assign") void loadAssign();
    });
  });
  document.querySelector("#dl-bundle")?.addEventListener("click", () => void downloadBundle());
  document.querySelector("#refresh-btn")?.addEventListener("click", () => void refreshWindows());
  document.querySelector("#logout-btn")?.addEventListener("click", () => {
    void invoke("qiang_logout").catch(() => undefined);
    state.user = null; state.assigned = []; state.accounts = []; state.windows = [];
    state.error = ""; renderLogin();
  });
  document.querySelectorAll<HTMLElement>("[data-cols]").forEach(el => {
    el.addEventListener("click", () => {
      state.cols = Number(el.dataset.cols) as 1 | 2 | 4;
      renderWorkbench();
      if (state.tiled) void applyTile();
    });
  });
  document.querySelector("#smart-btn")?.addEventListener("click", () => {
    const top = sortByQuota(state.windows)[0];
    if (!top) return toast("没有可用号");
    toast(`额度最高：${top.label || top.name}`);
    void openNative(top.id);
  });
  document.querySelector("#untile-btn")?.addEventListener("click", () => void untile());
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
    const ip = (document.querySelector<HTMLInputElement>("#new-ip")?.value || "").trim();
    if (!name) return;
    try {
      await api("/api/muse/accounts", "POST", { name, proxy: ip });
      toast("已创建，弹出登录页请在网页端查看");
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
    state.windows = data.windows || [];
    state.connected = Boolean(data.connected);
    renderWorkbench();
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

async function openNative(id: string): Promise<void> {
  const uuid = localUuidFor(id);
  if (!uuid) return toast("该号还未同步到本地，请先点「重新同步」");
  try {
    await invoke("switch_account", { providerId: "muse", uuid });
    toast("已打开原生 Muse 窗口");
  } catch (e) { toast(`打开失败：${String(e)}`); }
}

async function applyTile(): Promise<void> {
  const wins = sortByQuota(state.windows).slice(0, state.cols);
  const uuids = wins.map(w => localUuidFor(w.id)).filter(Boolean);
  if (!uuids.length) return toast("没有可平铺的号");
  const cols = state.cols === 1 ? 1 : 2;
  try {
    const n = await invoke<number>("qiang_tile", { uuids, cols });
    state.tiled = true;
    toast(`已平铺 ${n} 个原生窗口`);
    renderWorkbench();
  } catch (e) { toast(`平铺失败：${String(e)}`); }
}

async function untile(): Promise<void> {
  try {
    await invoke("qiang_untile");
    state.tiled = false;
    toast("已退出原生平铺");
    renderWorkbench();
  } catch (e) { toast(`退出失败：${String(e)}`); }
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
