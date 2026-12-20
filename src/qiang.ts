import { invoke } from "@tauri-apps/api/core";

type QiangUser = { name: string; username: string; role: string };
type QiangLoginResult = { user: QiangUser };
type AssignedAccount = { id: string; name: string; email: string; label: string };
type AssignedResult = { accounts: AssignedAccount[] };
type LocalAccount = {
  providerId: string;
  uuid: string;
  alias: string;
  proxyUrl: string | null;
  authState: string;
};
type ManagerState = { accounts: LocalAccount[] };

const app = document.querySelector<HTMLDivElement>("#app")!;
const toastEl = document.querySelector<HTMLDivElement>("#toast")!;

const state = {
  user: null as QiangUser | null,
  assigned: [] as AssignedAccount[],
  accounts: [] as LocalAccount[],
  busy: false,
  error: "",
  server: localStorage.getItem("qiang_server") || "https://pangz.eu.cc",
  username: localStorage.getItem("qiang_username") || "",
  passphrase: localStorage.getItem("qiang_passphrase") || "Muse@2026Share",
};

function esc(value: unknown): string {
  return String(value ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

let toastTimer: number | undefined;
function toast(message: string): void {
  toastEl.textContent = message;
  toastEl.classList.add("show");
  window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => toastEl.classList.remove("show"), 2200);
}

function topbar(actions: string): string {
  return `
    <div class="topbar">
      <div class="brand">
        <div class="logo">Q</div>
        <div>
          <h1>QiangAI 原生号池</h1>
          <p>原生 WebView2 · 按分配数量动态显示 · 多号同时操作</p>
        </div>
      </div>
      <div class="actions">${actions}</div>
    </div>`;
}

function renderLogin(): void {
  app.innerHTML = `
    <div class="shell">
      ${topbar("")}
      <div class="card login-wrap">
        <h2>连接 QiangAI</h2>
        <p class="sub">使用 qiang-ai 账号登录。客户端只拉取管理员分配给你的 Muse 号；分配几个，这里就显示几个。</p>
        <form id="login-form">
          <div class="field">
            <label for="server">QiangAI 地址</label>
            <input id="server" name="server" autocomplete="off" value="${esc(state.server)}" required />
          </div>
          <div class="field">
            <label for="username">账号</label>
            <input id="username" name="username" autocomplete="username" value="${esc(state.username)}" required />
          </div>
          <div class="field">
            <label for="password">密码</label>
            <input id="password" name="password" type="password" autocomplete="current-password" required />
          </div>
          <div class="field">
            <label for="passphrase">原生包口令</label>
            <input id="passphrase" name="passphrase" value="${esc(state.passphrase)}" required />
          </div>
          <div class="login-actions">
            <button class="btn" type="submit" ${state.busy ? "disabled" : ""}>${state.busy ? "同步中…" : "连接并同步"}</button>
          </div>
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
    state.busy = true;
    state.error = "";
    renderLogin();
    try {
      const result = await invoke<QiangLoginResult>("qiang_login", {
        serverUrl: state.server,
        username: state.username,
        password,
      });
      state.user = result.user;
      await syncAccounts();
    } catch (error) {
      state.error = String(error);
      state.busy = false;
      renderLogin();
    }
  });
}

function visibleAccounts(): LocalAccount[] {
  const names = new Set(state.assigned.map((a) => a.name));
  return state.accounts.filter((a) => a.providerId === "muse" && names.has(a.alias));
}

function renderPool(): void {
  const list = visibleAccounts();
  const actions = `
    <button class="btn secondary" id="sync-btn" ${state.busy ? "disabled" : ""}>${state.busy ? "同步中…" : "重新同步"}</button>
    <button class="btn ghost" id="logout-btn">退出</button>`;
  app.innerHTML = `
    <div class="shell">
      ${topbar(actions)}
      <div class="card summary">
        <div>
          <strong>${esc(state.user?.name || state.username)}</strong>
          <div class="meta">${esc(state.user?.username || "")} · ${state.user?.role === "admin" ? "管理员" : "成员"} · 动态分配，不限制数量</div>
        </div>
        <div class="meta">已分配 ${list.length} 个号</div>
      </div>
      ${state.error ? `<div class="card empty" style="color:var(--danger)">${esc(state.error)}</div>` : ""}
      ${list.length ? `
        <div class="grid">
          ${list.map((a) => `
            <div class="card account" data-uuid="${esc(a.uuid)}">
              <div class="head">
                <div class="name">${esc(a.alias)}</div>
                <span class="badge ${a.authState === "authenticated" ? "" : "off"}">${a.authState === "authenticated" ? "已登录" : "待登录"}</span>
              </div>
              <div class="line">UUID ${esc(a.uuid)}</div>
              <div class="line">代理 ${esc(a.proxyUrl || "直连")}</div>
              <div class="open">点击打开原生 Muse →</div>
            </div>`).join("")}
        </div>` : `<div class="card empty">当前没有分配给你的 Muse 号。让管理员在 qiang-ai「分配原生号」里分配。</div>`}
    </div>`;

  document.querySelector("#sync-btn")?.addEventListener("click", () => {
    void syncAccounts();
  });
  document.querySelector("#logout-btn")?.addEventListener("click", () => {
    void invoke("qiang_logout").catch(() => undefined);
    state.user = null;
    state.assigned = [];
    state.accounts = [];
    state.error = "";
    renderLogin();
  });
  document.querySelectorAll<HTMLElement>(".account").forEach((node) => {
    node.addEventListener("click", async () => {
      const uuid = node.dataset.uuid || "";
      node.style.pointerEvents = "none";
      try {
        await invoke("switch_account", { providerId: "muse", uuid });
        toast("已打开原生 Muse 窗口");
      } catch (error) {
        toast(`打开失败：${String(error)}`);
      } finally {
        node.style.pointerEvents = "auto";
      }
    });
  });
}

async function syncAccounts(): Promise<void> {
  state.busy = true;
  state.error = "";
  renderPool();
  try {
    const assigned = await invoke<AssignedResult>("qiang_fetch_accounts");
    state.assigned = assigned.accounts || [];
    if (state.assigned.length) {
      const bundle = await invoke<string>("qiang_fetch_bundle");
      await invoke("import_sync_bundle", {
        bundleJson: bundle,
        passphrase: state.passphrase,
        includeProxy: true,
        includeFullConfig: false,
      });
    }
    const snapshot = await invoke<ManagerState>("get_manager_state");
    state.accounts = snapshot.accounts || [];
    state.busy = false;
    renderPool();
    if (state.assigned.length) toast(`已同步 ${state.assigned.length} 个分配号`);
  } catch (error) {
    state.busy = false;
    state.error = String(error);
    renderPool();
  }
}

renderLogin();
