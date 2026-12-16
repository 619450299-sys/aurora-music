/**
 * 自定义音源运行时（前端侧）：隐藏沙箱 iframe + 洛雪 `globalThis.lx` 兼容桥。
 *
 * ## 沙箱
 * iframe 用 `sandbox="allow-scripts"`（无 allow-same-origin）：
 * - 脚本看不到主窗口 DOM / localStorage / window 父对象；
 * - 只能通过 `postMessage` 跟父页面说话（事件名带随机前缀 token 防伪造）；
 * - `fetch` / `XHR` / `WebSocket` 对沙箱源是不可用的（opaque origin），
 *   脚本的网络只能走 `lx.request` → 父页面 → Rust `sources_http`
 *   （顺带解决跨域 + 统一 UA/Referer）。
 *
 * ## 与洛雪 preload.js 的对照
 * | 洛雪 | 这里 |
 * |---|---|
 * | contextBridge 注入 lx | iframe 里先用内联脚本定义 `lx` 桥，再执行用户脚本 |
 * | lx.request (needle) | 父页面调 `api.sourcesHttp`（Rust reqwest） |
 * | lx.utils.crypto/buffer/zlib | 父页面调 `api.sourcesCrypto`（Rust ring/aes/flate2） |
 * | inited / request / updateAlert | postMessage 同名事件（request 带 requestKey） |
 *
 * ## 生命周期
 * - `setActive(id)` 启动/切换（单实例：先销毁旧 iframe 再建新的）
 * - `sendRequest(req, timeoutMs)` 取链，走 `requestKey` 关联响应
 * - 宿主超时 20s（与洛雪一致）
 */
import { api } from "@/lib/api";

export interface ScriptRequest {
  source: string;
  action: "musicUrl" | "lyric" | "pic";
  info: { type?: string | null; musicInfo: Record<string, unknown> };
}

export interface ScriptResult {
  source: string;
  action: string;
  /** musicUrl/pic: URL 字符串；lyric: {lyric,tlyric,rlyric,lxlyric} */
  data: unknown;
}

export interface RuntimeStatus {
  state: "idle" | "loading" | "ready" | "error";
  name?: string;
  message?: string;
  sources?: Record<string, { name?: string; actions: string[]; qualitys: string[] }>;
}

type Handler = (ev: MessageEvent) => void;

let iframe: HTMLIFrameElement | null = null;
let currentId: string | null = null;
let scriptName = "";
let token = "";
const pendingByKey = new Map<string, { resolve: (v: unknown) => void; reject: (e: Error) => void; timer: number }>();
const statusListeners = new Set<(s: RuntimeStatus) => void>();
let status: RuntimeStatus = { state: "idle" };
let messageListener: ((ev: MessageEvent) => void) | null = null;
let readyResolvers: { resolve: (s: Record<string, unknown>) => void; reject: (e: Error) => void } | null = null;
let readyTimer = 0;

function setStatus(s: RuntimeStatus) {
  status = s;
  for (const fn of statusListeners) fn(s);
}

export function onStatus(fn: (s: RuntimeStatus) => void): () => void {
  statusListeners.add(fn);
  fn(status);
  return () => statusListeners.delete(fn);
}

export function currentStatus(): RuntimeStatus {
  return status;
}

function rand(): string {
  return Math.random().toString(36).slice(2) + Math.random().toString(36).slice(2);
}

/** 给脚本用的 lx 桥（在 iframe 内执行）。只用 ES5 级别的语法，避免沙箱内转译问题。 */
function buildBridge(token: string): string {
  return "(" + BRIDGE_FN + ")(" + JSON.stringify(token) + ");";
}

/** 沙箱内要执行的 lx 桥（纯字符串，避免 TS 下 toString 丢失类型注解导致 SyntaxError）。 */
const BRIDGE_FN = `function (tk) {

  // @ts-ignore 沙箱全局
  var g = globalThis;
  var send = function (type, payload) {
    // 沙箱（opaque origin）里 parent.postMessage 在个别 WebView2 版本可能拿不到
    // parent 引用；window.top / document.defaultView 作为兜底。
    var msg = { __lx: tk, type: type, payload: payload };
    // 与探针一致：直接 parent.postMessage（sandbox 里 window.parent 这个 getter 可能抛错，
    // 之前 catch 里退回 window → 消息发给了自己，父页面收不到 → pong=false）
    try { parent.postMessage(msg, "*"); return; } catch (e) {}
    try { window.top.postMessage(msg, "*"); return; } catch (e) {}
    try { window.postMessage(msg, "*"); } catch (e) {}
  };
  var EVENT_NAMES = { request: "request", inited: "inited", updateAlert: "updateAlert" };
  var handlers= {};
  var isInited = false;
  var isUpdateAlertShown = false;
  var callbacks= {};
  var cbSeq = 0;

  var lx= {
    version: "2.0.0",
    env: "desktop",
    EVENT_NAMES: EVENT_NAMES,
    on: function (name, handler) {
      if (name !== "request") return Promise.reject(new Error("The event is not supported: " + name));
      handlers.request = handler;
      return Promise.resolve();
    },
    send: function (name, data) {
      return new Promise(function (resolve, reject) {
        if (name === "inited") {
          if (isInited) return reject(new Error("Script is inited"));
          isInited = true;
          send("inited", data);
          return resolve();
        }
        if (name === "updateAlert") {
          if (isUpdateAlertShown) return reject(new Error("The update alert can only be called once."));
          isUpdateAlertShown = true;
          send("updateAlert", data);
          return resolve();
        }
        reject(new Error("The event is not supported: " + name));
      });
    },
    request: function (url, opts, cb) {
      var id = "http_" + cbSeq++;
      callbacks[id] = cb;
      send("http", { id: id, url: String(url), opts: opts || {} });
      return function () {
        delete callbacks[id];
      };
    },
    utils: {},
  };

  // 工具函数：异步请求父页面/Rust 实现
  function utilCall(op, args) {
    var id = "u_" + cbSeq++;
    return new Promise(function (resolve, reject) {
      callbacks[id] = { resolve: resolve, reject: reject };
      send("util", { id: id, op: op, args: args });
    });
  }
  var ret = function (v) {
    return Promise.resolve(v);
  };
  lx.utils.crypto = {
    md5: function (str) {
      return utilCall("md5", [String(str)]);
    },
    aesEncrypt: function (buf, mode, key, iv) {
      return utilCall("aesEncrypt", [toStr(buf), mode, toStr(key), toStr(iv)]);
    },
    rsaEncrypt: function (buf, key) {
      return utilCall("rsaEncrypt", [toStr(buf), toStr(key)]);
    },
    randomBytes: function (n) {
      return utilCall("randomBytes", [n]);
    },
  };
  lx.utils.buffer = {
    from: function (data, enc) {
      return { __buf: true, data: data, enc: enc };
    },
    bufToString: function (buf, enc) {
      return toStr(buf, enc);
    },
  };
  lx.utils.zlib = {
    inflate: function (buf) {
      return utilCall("inflate", [toStr(buf)]);
    },
    deflate: function (buf) {
      return utilCall("deflate", [toStr(buf)]);
    },
  };

  // Buffer 简版：把字符串/数组/base64 转成统一文本；Node Buffer 签名兼容
  // @ts-ignore
  function toStr(v, enc) {
    // bufToString(buf, 'hex'|'base64'|'utf-8'|...) 的编码转换：
    // 内部 Buffer 是 {__buf:true, data:<字符串|数组>}，这里按 enc 输出
    var d = v;
    if (v && typeof v === "object" && v.__buf) d = v.data;
    if (typeof d === "string") {
      if (enc === "hex") {
        var out = "";
        for (var i = 0; i < d.length; i++) out += d.charCodeAt(i).toString(16).padStart(2, "0");
        return out;
      }
      if (enc === "base64") {
        try { return btoa(unescape(encodeURIComponent(d))); } catch (e) { return d; }
      }
      return d;
    }
    if (Array.isArray(d) || (d && typeof d.length === "number" && typeof d !== "string")) {
      var arr = Array.prototype.slice.call(d);
      var str = "";
      for (var j = 0; j < arr.length; j++) str += String.fromCharCode(arr[j] & 255);
      if (enc === "hex") {
        var hx = "";
        for (var k = 0; k < arr.length; k++) hx += (arr[k] & 255).toString(16).padStart(2, "0");
        return hx;
      }
      if (enc === "base64") {
        try { return btoa(str); } catch (e) { return str; }
      }
      return str;
    }
    return String(v);
  }
  // @ts-ignore 暴露占位，避免脚本检测 Buffer 直接抛错
  if (!g.Buffer) {
    g.Buffer = {
      from: function (d, enc) {
        return { __buf: true, data: d, enc: enc };
      },
      alloc: function (n) {
        return { __buf: true, data: new Array(n).fill(0) };
      },
      concat: function (arr) {
        return { __buf: true, data: arr.map(function (x) { return x && x.data; }).join("") };
      },
    };
  }

  // 环境桩：很多脚本会检测 window / process
  if (!g.window) g.window = g;
  if (!g.process) {
    g.process = {
      exit: function () {},
      env: {},
      on: function () {},
      nextTick: function (fn) { setTimeout(fn, 0); },
    };
  }

  g.lx = lx;

  // 收到父页面消息
  window.addEventListener("message", function (ev) {
    // 只校验 token（ev.source 在 opaque origin 下不可靠）
    var msg = ev.data;
    if (!msg || msg.__lx !== tk) return;
    if (msg.type === "ping") {
      send("pong", {});
      return;
    }
    if (msg.type === "init") {
      g.__lx_currentScriptInfo = msg.payload;
      try {
        // 执行用户脚本
        // @ts-ignore Function 构造在沙箱允许
        var fn = new Function(msg.payload.rawScript);
        fn();
      } catch (e) {
        send("initError", String((e && e.message) || e));
      }
      return;
    }
    if (msg.type === "request") {
      var requestKey = msg.payload.requestKey;
      var data = msg.payload.data;
      if (!handlers.request) {
        send("response", { requestKey: requestKey, ok: false, message: "Request event is not defined" });
        return;
      }
      var p;
      try {
        p = handlers.request({ source: data.source, action: data.action, info: data.info });
      } catch (e) {
        send("response", { requestKey: requestKey, ok: false, message: String((e && e.message) || e) });
        return;
      }
      if (!p || typeof p.then !== "function") {
        send("response", { requestKey: requestKey, ok: false, message: "Request handler must return a Promise" });
        return;
      }
      p.then(function (resp) {
        send("response", { requestKey: requestKey, ok: true, result: resp });
      }).catch(function (e) {
        send("response", { requestKey: requestKey, ok: false, message: String((e && e.message) || e) });
      });
      return;
    }
    if (msg.type === "httpResult") {
      var cb = callbacks[msg.payload.id];
      if (!cb) return;
      delete callbacks[msg.payload.id];
      if (msg.payload.err) {
        cb(new Error(msg.payload.err), null, null);
      } else {
        // 洛雪 request 的回调签名：(err, resp{statusCode,statusMessage,headers,body}, body)
        // Rust sources_http 返回 {statusCode, headers, bytes, raw} → 这里补上 body/statusMessage
        var r = msg.payload.resp || {};
        var norm = {
          statusCode: r.statusCode,
          statusMessage: "",
          headers: r.headers || {},
          body: r.raw !== undefined ? r.raw : "",
        };
        cb(null, norm, norm.body);
      }
      return;
    }
    if (msg.type === "utilResult") {
      var ucb = callbacks[msg.payload.id];
      if (!ucb) return;
      delete callbacks[msg.payload.id];
      if (msg.payload.err) ucb.reject(new Error(msg.payload.err));
      else ucb.resolve(msg.payload.value);
    }
  });

  // 初始化前任何未捕获错误 → initError（与洛雪一致）
  g.addEventListener("error", function (e) {
    if (isInited) return;
    send("initError", String((e && e.message) || "脚本执行错误"));
  });
  g.addEventListener("unhandledrejection", function (e) {
    if (isInited) return;
    var r = e && e.reason;
    send("initError", String((r && r.message) || r || "脚本 Promise 未捕获"));
  });

  // 脚本里如果访问 window.lx（桌面版旧写法），等价于 globalThis.lx
  g.window = g;
}`;

/**
 * 启动/切换自定义音源（单实例）。返回 inited 声明的 sources（与白名单求交后的）。
 */
export async function start(id: string): Promise<RuntimeStatus> {
  stop();
  setStatus({ state: "loading" });
  currentId = id;
  token = rand();

  let script: { name?: string; description?: string; version?: string; author?: string; homepage?: string; script?: string } | null = null;
  try {
    script = await api.sourcesScript(id);
  } catch (e) {
    setStatus({ state: "error", message: "读取音源脚本失败：" + String((e as Error).message || e) });
    return status;
  }
  if (!script || !script.script) {
    setStatus({ state: "error", message: "音源不存在" });
    return status;
  }
  scriptName = script.name || "";

  const iframeEl = document.createElement("iframe");
  iframeEl.setAttribute("sandbox", "allow-scripts");
  iframeEl.setAttribute("aria-hidden", "true");
  // 🔴 不用 display:none：部分引擎对 display:none 的 iframe 不执行脚本/不触发 load
  iframeEl.style.cssText = "position:fixed;left:-9999px;top:0;width:1px;height:1px;border:0;opacity:0;pointer-events:none";
  iframeEl.title = "aurora-source-sandbox";
  // 🔴 顺序很重要：sandbox="allow-scripts"（无 allow-same-origin）新建时是 opaque origin，
  //    此时读 `contentDocument` 可能为 null（原实现因此误报「沙箱初始化失败」）。
  //    srcdoc 必须在 append 之前设好；不读 contentDocument，只靠 postMessage 通信。
  // 桥脚本里含 </script> 或 </ 序列会提前闭合标签 —— 这里没有，但加一层保险：
  const bridgeCode = buildBridge(token);
  (window as any).__srcSrcdocLen = bridgeCode.length;
  // 探针：先回一条 raw，区分「脚本全被拦」vs「桥内部异常」
  const probe = '<scr' + 'ipt>try{parent.postMessage({__lx:' + JSON.stringify(token) + ',type:"raw"},"*")}catch(e){parent.postMessage({__lx:' + JSON.stringify(token) + ',type:"rawerr",payload:String(e)},"*")}</scr' + 'ipt>';
  // 🔴 用 data: URL 的独立 html 文档（内联脚本，Chromium 实测可执行）。
  //    srcdoc / blob: URL 在部分 WebView2 + sandbox 下脚本不执行（pong=false）。
  const html = '<!doctype html><html><head><meta charset="utf-8"></head><body>' + probe + '<scr' + 'ipt>' + bridgeCode + '</scr' + 'ipt></body></html>';
  try {
    iframeEl.src = "data:text/html;charset=utf-8," + encodeURIComponent(html);
  } catch (e) {
    iframeEl.srcdoc = html;
  }
  document.body.appendChild(iframeEl);
  iframe = iframeEl;

  const ready = new Promise<Record<string, unknown>>((resolve, reject) => {
    readyResolvers = { resolve, reject };
  });
  let iframeLoaded = false;
  let postedInit = false;
  readyTimer = window.setTimeout(() => {
    if (readyResolvers) {
      const diag = `loaded=${iframeLoaded} postedInit=${postedInit} pong=${(window as any).__srcPong === true} srcdocLen=${(window as any).__srcSrcdocLen ?? 0} raw=${(window as any).__srcRaw === true} rawErr=${(window as any).__srcRawErr || ''} err=${(window as any).__srcInitErr || ''} dev=${(import.meta as any).env?.DEV === true}`;
      readyResolvers.reject(new Error(`音源初始化超时（15s）[${diag}]`));
      readyResolvers = null;
    }
  }, 15000);

  messageListener = (ev: MessageEvent) => {
    const msg = ev.data;
    if (!msg || msg.__lx !== token || !iframe) return;
    if (msg.type === "raw") {
      (window as any).__srcRaw = true;
      return;
    }
    if (msg.type === "rawerr") {
      (window as any).__srcRawErr = String(msg.payload || "");
      return;
    }
    if (msg.type === "pong") {
      (window as any).__srcPong = true;
      return;
    }
    if (msg.type === "inited") {
      window.clearTimeout(readyTimer);
      const p = msg.payload || {};
      const sources = (p && p.sources) || {};
      setStatus({ state: "ready", sources });
      void api.sourcesSetDeclared(sources).catch((e) => console.warn("[sources] 回传声明失败", e));
      readyResolvers?.resolve(sources);
      readyResolvers = null;
      return;
    }
    if (msg.type === "initError") {
      (window as any).__srcInitErr = String(msg.payload || "").slice(0, 120);
      window.clearTimeout(readyTimer);
      setStatus({ state: "error", message: String(msg.payload) });
      readyResolvers?.reject(new Error(String(msg.payload)));
      readyResolvers = null;
      return;
    }
    if (msg.type === "updateAlert") {
      const log = String(msg.payload?.log || "");
      const updateUrl = msg.payload?.updateUrl ? String(msg.payload.updateUrl) : null;
      setStatus({ ...status, message: log.slice(0, 200) });
      // 推给后端：按当前音源的 allowShowUpdateAlert 决定是否收下，前端轮询取走弹窗
      void api.sourcesAlertPush(scriptName || "", log, updateUrl).catch((e) => console.warn("[sources] alert push 失败", e));
      return;
    }
    if (msg.type === "http") {
      const { id: hid, url, opts } = msg.payload || {};
      void api
        .sourcesHttp(url, opts || {})
        .then((resp) => {
          postToIframe({ __lx: token, type: "httpResult", payload: { id: hid, resp } });
        })
        .catch((e) => {
          postToIframe({ __lx: token, type: "httpResult", payload: { id: hid, err: String(e) } });
        });
      return;
    }
    if (msg.type === "util") {
      const { id: uid, op, args } = msg.payload || {};
      void api
        .sourcesCrypto(op, args || [])
        .then((value) => postToIframe({ __lx: token, type: "utilResult", payload: { id: uid, value } }))
        .catch((e) => postToIframe({ __lx: token, type: "utilResult", payload: { id: uid, err: String(e) } }));
      return;
    }
    if (msg.type === "response") {
      const { requestKey, ok, result, message } = msg.payload || {};
      const pending = pendingByKey.get(requestKey);
      if (!pending) return;
      pendingByKey.delete(requestKey);
      window.clearTimeout(pending.timer);
      if (ok) pending.resolve(result);
      else pending.reject(new Error(message || "脚本取链失败"));
    }
  };
  window.addEventListener("message", messageListener);

  // 等 iframe 载入 srcdoc 后发 init（带原始脚本）
  await new Promise<void>((resolve) => {
    iframeEl.addEventListener("load", () => {
      iframeLoaded = true;
      resolve();
    }, { once: true });
  });
  // 初始化前的未捕获错误 → 判初始化失败（与洛雪一致）。
  // 沙箱 iframe 的 error 事件跨源拿不到，改在 bridge 里挂 window.onerror 发 initError。

  // 初始化前错误：iframe 内的 window.onerror 通过 message 捕获（见 bridge 外）
  postedInit = true;
  // 先 ping：iframe 内的桥收到后回 pong（诊断用，无副作用）
  postToIframe({ __lx: token, type: "ping" });
  // 1.5s 后再 ping 一次（桥若加载慢，第二次能回）
  window.setTimeout(() => {
    if (status.state === "loading") postToIframe({ __lx: token, type: "ping" });
  }, 1500);
  postToIframe({
    __lx: token,
    type: "init",
    payload: {
      name: script.name,
      description: script.description,
      version: script.version,
      author: script.author,
      homepage: script.homepage,
      rawScript: script.script,
    },
  });

  try {
    await ready;
  } catch (e) {
    setStatus({ state: "error", message: String((e as Error).message || e) });
  }
  return status;
}

function postToIframe(msg: unknown) {
  iframe?.contentWindow?.postMessage(msg, "*");
}

/** 停用/销毁当前音源（单实例） */
export function stop() {
  if (messageListener) {
    window.removeEventListener("message", messageListener);
    messageListener = null;
  }
  window.clearTimeout(readyTimer);
  for (const [, p] of pendingByKey) {
    window.clearTimeout(p.timer);
    p.reject(new Error("Cancel request"));
  }
  pendingByKey.clear();
  iframe?.remove();
  iframe = null;
  currentId = null;
  scriptName = "";
  token = "";
  setStatus({ state: "idle" });
}

export function activeRuntimeId(): string | null {
  return currentId;
}

/** 当前启用的音源是否已就绪，以及它声明的音源/音质 */
export function declaredSources(): RuntimeStatus["sources"] {
  return status.state === "ready" ? status.sources ?? {} : {};
}

/**
 * 向脚本发一次取链请求。超时 = min(timeoutMs, 20000)（与洛雪一致）。
 * 未就绪直接 reject。
 */
export function sendRequest(req: ScriptRequest, timeoutMs = 20000): Promise<ScriptResult> {
  if (!iframe || status.state !== "ready") {
    return Promise.reject(new Error("自定义音源未就绪"));
  }
  const requestKey = `request__${rand()}`;
  const timeout = Math.min(timeoutMs || 20000, 20000);
  return new Promise<ScriptResult>((resolve, reject) => {
    const timer = window.setTimeout(() => {
      pendingByKey.delete(requestKey);
      reject(new Error("Cancel request"));
    }, timeout);
    pendingByKey.set(requestKey, {
      resolve: (v) => resolve({ source: req.source, action: req.action, data: v }),
      reject,
      timer,
    });
    postToIframe({
      __lx: token,
      type: "request",
      payload: { requestKey, data: req },
    });
  });
}

// ---------------------------------------------------------------- 音频质量映射

/** 内部 Quality → 洛雪音质串（降级链用） */
export function qualityToLx(q: string): "flac" | "320k" | "128k" {
  switch (q) {
    case "master":
    case "lossless":
      return "flac";
    case "high":
      return "320k";
    default:
      return "128k";
  }
}

/** 洛雪音质串 → 内部 Quality */
export function lxToQuality(q: string): "master" | "lossless" | "high" | "standard" {
  switch (q) {
    case "flac24bit":
      return "master";
    case "flac":
      return "lossless";
    case "320k":
      return "high";
    default:
      return "standard";
  }
}

/** 平台 key（内部）→ 洛雪 source key */
export function platformToLxSource(platform: string): string | null {
  switch (platform) {
    case "netease":
      return "wy";
    case "kugou":
      return "kg";
    case "qqmusic":
      return "tx";
    default:
      return null;
  }
}

/** 洛雪 source key → 平台 key（内部） */
export function lxSourceToPlatform(src: string): string | null {
  switch (src) {
    case "wy":
      return "netease";
    case "kg":
      return "kugou";
    case "tx":
      return "qqmusic";
    default:
      return null;
  }
}

// ---------------------------------------------------------------- 运行时引导（全局只做一次）

let startedBoot = false;

/**
 * 应用启动时调用一次：
 * 1. 把 `inited` 声明回传给后端（`sources_set_declared`）；
 * 2. 起了 50ms 轮询定时器：后端 `sources_bridge_poll` 拿到取链请求 → 走 iframe 沙箱
 *    `sendRequestResponse` → `sources_bridge_respond` 回填。
 *
 * 后端 `resolve_track_with` 在启用音源时调 `runtime::call` 阻塞等这里回填。
 */
export async function bootSourcesRuntime(): Promise<void> {
  if (startedBoot) return;
  startedBoot = true;

  // 轮询桥
  window.setInterval(async () => {
    try {
      const polled = await api.sourcesBridgePoll();
      if (!polled) return;
      const [slotId, raw] = polled;
      const run = async () => {
        let ok = true;
        let payload = "";
        try {
          const req = JSON.parse(raw) as ScriptRequest;
          const res = await sendRequest(req);
          payload = JSON.stringify(res);
        } catch (e) {
          ok = false;
          payload = String((e as Error).message || e);
        }
        await api.sourcesBridgeRespond(slotId, ok, payload).catch(() => {});
      };
      // 按 slot 并发处理（并发搜索会同时来多条），不阻塞轮询
      void run();
    } catch {
      // 轮询失败静默（下次再试），不打断前端
    }
  }, 50);

  // 启动当前启用音源
  try {
    const st = await api.sourcesList();
    if (st.activeId) await start(st.activeId);
  } catch (e) {
    console.warn("[sources] 启动音源失败", e);
  }
}

/** 启用/切换/停用后调用：同步运行时到最新 activeId */
export async function syncActiveRuntime(activeId: string | null): Promise<void> {
  if (!activeId) {
    await api.sourcesBridgeCancel().catch(() => {});
    stop();
    await api.sourcesSetDeclared({}).catch(() => {});
    return;
  }
  await start(activeId);
}

/** 设置页用：当前启用音源的状态订阅（含未启动时） */
export function runtimeStatus(): RuntimeStatus {
  return currentStatus();
}

