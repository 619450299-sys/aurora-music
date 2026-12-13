import { useCallback, useEffect, useState } from "react";
import { AlertTriangle, CheckCircle2, Download, RotateCcw, Upload } from "lucide-react";
import { api } from "@/lib/api";
import type { SnifferRulesInfo } from "@/lib/types";
import { Button } from "./ui/Button";
import { Badge } from "./ui/Badge";

/**
 * 嗅探规则编辑器。
 *
 * 🔴 前端只改配置，请求永远由 Rust 发 —— WebView 直连会被 CORS 拦、
 * CDN 校验 Referer 会 403，而且前端本来就拿不到 Cookie 原文。
 * 所以这里是"编辑 → 后端校验 → 写盘 + 热重载"，不是"前端自己发请求"。
 */
export function SnifferRulesPanel() {
  const [info, setInfo] = useState<SnifferRulesInfo | null>(null);
  const [text, setText] = useState("");
  const [errors, setErrors] = useState<string[]>([]);
  const [msg, setMsg] = useState("");
  const [busy, setBusy] = useState(false);
  const [testPlatform, setTestPlatform] = useState("kugou");
  const [testWord, setTestWord] = useState("");
  const [testResult, setTestResult] = useState("");

  const load = useCallback(() => {
    api
      .snifferRulesGet()
      .then((r) => {
        setInfo(r);
        setText(r.userText || JSON.stringify(r.effective, null, 2));
        setErrors(r.valid ? [] : ["当前规则未通过校验，已回退默认"]);
      })
      .catch((e) => setMsg(`读取规则失败: ${e}`));
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const validate = useCallback(async () => {
    setBusy(true);
    try {
      const r = await api.snifferRulesValidate(text);
      setErrors(r.errors);
      setMsg(r.ok ? "校验通过，可以保存" : "校验失败");
    } catch (e) {
      setMsg(`校验异常: ${e}`);
    } finally {
      setBusy(false);
    }
  }, [text]);

  const save = useCallback(async () => {
    setBusy(true);
    try {
      const check = await api.snifferRulesValidate(text);
      if (!check.ok) {
        setErrors(check.errors);
        setMsg("校验失败，未保存");
        return;
      }
      await api.snifferRulesSet(text);
      setErrors([]);
      setMsg("已保存并立即生效（无需重启）");
      load();
    } catch (e) {
      setMsg(`保存失败: ${e}`);
    } finally {
      setBusy(false);
    }
  }, [text, load]);

  const reset = useCallback(async () => {
    setBusy(true);
    try {
      await api.snifferRulesReset();
      setMsg("已恢复内置默认规则");
      load();
    } catch (e) {
      setMsg(`恢复失败: ${e}`);
    } finally {
      setBusy(false);
    }
  }, [load]);

  const exportFile = useCallback(() => {
    const blob = new Blob([text], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = "aurora-sniffer-rules.json";
    a.click();
    URL.revokeObjectURL(url);
  }, [text]);

  const importFile = useCallback(() => {
    const input = document.createElement("input");
    input.type = "file";
    input.accept = ".json,application/json";
    input.onchange = () => {
      const file = input.files?.[0];
      if (!file) return;
      file
        .text()
        .then(setText)
        .catch((e) => setMsg(`读取文件失败: ${e}`));
    };
    input.click();
  }, []);

  const test = useCallback(async () => {
    if (!testWord.trim()) {
      setMsg("先输入一个测试关键词");
      return;
    }
    setBusy(true);
    try {
      const out = await api.snifferRulesTest(testPlatform, testWord.trim());
      setTestResult(out);
    } catch (e) {
      setMsg(`探测异常: ${e}`);
    } finally {
      setBusy(false);
    }
  }, [testPlatform, testWord]);

  return (
    <div className="space-y-3">
      <div className="rounded-inner border border-white/60 bg-white/40 p-3">
        <div className="flex items-center justify-between">
          <p className="text-[12px] font-semibold text-ink">嗅探规则</p>
          <div className="flex items-center gap-1.5">
            {info?.valid ? (
              <Badge tone="default">内置默认</Badge>
            ) : (
              <Badge tone="danger">规则无效</Badge>
            )}
            {info?.userText && <Badge tone="accent">已覆盖</Badge>}
          </div>
        </div>
        <p className="mt-1 text-[10.5px] leading-relaxed text-ink-3">
          音乐平台的接口地址与参数会随改版失效。改这里的 JSON 就能更新，无需重装软件。
          请求仍由后端发出（浏览器跨域与 Cookie 限制），域名白名单不可修改。
        </p>
      </div>

      <textarea
        value={text}
        onChange={(e) => setText(e.target.value)}
        spellCheck={false}
        className="h-44 w-full resize-none rounded-inner border border-white/60 bg-white/55 p-3 font-mono text-[10.5px] leading-relaxed text-ink outline-none focus:border-accent/50"
        placeholder="粘贴规则 JSON…"
      />

      {errors.length > 0 && (
        <div className="rounded-inner border border-[#F0435C]/30 bg-[#F0435C]/5 p-2.5">
          {errors.map((e, i) => (
            <p key={i} className="flex items-start gap-1.5 text-[10.5px] text-[#B71F35]">
              <AlertTriangle size={12} className="mt-0.5 shrink-0" />
              {e}
            </p>
          ))}
        </div>
      )}

      {msg && (
        <p className="flex items-center gap-1.5 text-[10.5px] text-ink-2">
          <CheckCircle2 size={12} className="shrink-0 text-[#11A67F]" />
          {msg}
        </p>
      )}

      <div className="flex flex-wrap gap-1.5">
        <Button size="sm" variant="ghost" onClick={validate} disabled={busy}>
          校验
        </Button>
        <Button size="sm" onClick={save} disabled={busy}>
          保存并生效
        </Button>
        <Button size="sm" variant="ghost" onClick={reset} disabled={busy}>
          <RotateCcw size={12} /> 恢复默认
        </Button>
        <Button size="sm" variant="ghost" onClick={importFile} disabled={busy}>
          <Upload size={12} /> 导入
        </Button>
        <Button size="sm" variant="ghost" onClick={exportFile} disabled={busy}>
          <Download size={12} /> 导出
        </Button>
      </div>

      <div className="rounded-inner border border-white/60 bg-white/40 p-3">
        <p className="text-[11.5px] font-semibold text-ink-2">测试探测</p>
        <p className="mt-0.5 text-[10px] text-ink-3">改完规则先测一下，确认能拿到结果再下载。</p>
        <div className="mt-2 flex gap-1.5">
          <select
            value={testPlatform}
            onChange={(e) => setTestPlatform(e.target.value)}
            className="rounded-btn border border-white/60 bg-white/60 px-2 text-[11px] text-ink outline-none"
          >
            <option value="netease">网易云</option>
            <option value="kugou">酷狗</option>
            <option value="qqmusic">QQ 音乐</option>
          </select>
          <input
            value={testWord}
            onChange={(e) => setTestWord(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && test()}
            placeholder="歌名关键词"
            className="min-w-0 flex-1 rounded-btn border border-white/60 bg-white/60 px-2.5 py-1.5 text-[11px] text-ink outline-none"
          />
          <Button size="sm" variant="ghost" onClick={test} disabled={busy}>
            测试
          </Button>
        </div>
        {testResult && (
          <pre className="mt-2 max-h-32 overflow-auto whitespace-pre-wrap rounded-btn bg-white/50 p-2 font-mono text-[10px] leading-relaxed text-ink-2">
            {testResult}
          </pre>
        )}
      </div>
    </div>
  );
}
