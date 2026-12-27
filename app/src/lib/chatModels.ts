// チャットの相手(CLI)ごとのモデルの表と、名前・考える深さの規則。
// 画面にも保存にも触らない(保存と「今の選択」は settings.svelte.ts、CLI への問い合わせは api.ts)

export type ChatProvider = "claude" | "codex" | "gemini";

// Claude = Claude Code(claude)、GPT = Codex CLI(codex)、Gemini = Gemini CLI(gemini)。
// どれもこの PC でログイン済みのものを使う
export const CHAT_PROVIDERS: readonly { value: ChatProvider; label: string; cli: string }[] = [
  { value: "claude", label: "Claude", cli: "Claude Code" },
  { value: "codex", label: "GPT", cli: "Codex CLI" },
  { value: "gemini", label: "Gemini", cli: "Gemini CLI" },
];

export function isChatProvider(v: unknown): v is ChatProvider {
  return CHAT_PROVIDERS.some((p) => p.value === v);
}

/// モデルの選択肢("" は各 CLI の既定)。efforts はそのモデルが受け付ける考える深さ
export interface ChatModelOption {
  value: string;
  label: string;
  note?: string;
  efforts?: readonly string[];
}

/// CLI に尋ねて分かったモデル(Tauri の list_cli_models の返り値)
export interface CliModel {
  id: string;
  label: string;
  description: string;
  /// 選べる考える深さ(CLI が教えてくれるときだけ)
  efforts?: string[];
}

/// 相手ごとの考える深さの全部の段階(どれが使えるか分からないモデルには、これを全部出す)
export const PROVIDER_EFFORTS: Record<ChatProvider, readonly string[]> = {
  claude: ["low", "medium", "high", "xhigh", "max"],
  codex: ["minimal", "low", "medium", "high", "xhigh", "max", "ultra"],
  gemini: ["minimal", "low", "medium", "high"],
};

const CLAUDE_EFFORTS = PROVIDER_EFFORTS.claude;
const GPT_EFFORTS = ["low", "medium", "high", "xhigh", "max", "ultra"] as const;
const GPT_EFFORTS_NO_ULTRA = ["low", "medium", "high", "xhigh", "max"] as const;
const FLASH_EFFORTS = PROVIDER_EFFORTS.gemini;
// Gemini の Pro には「最小」を出さない(auto は Pro も選ぶので同じ)
const PRO_EFFORTS = ["low", "medium", "high"] as const;
const LONG_CONTEXT = "長い文脈(100 万トークン)";

/// はじめから並べておくモデル(新しいもの順)。ここに無いものは、CLI から取得するか名前を入れて足せる。
/// 今の CLI・契約で使えるとは限らない(使えないときは、送ったときに CLI の理由が出る)
export const CHAT_MODELS: Record<ChatProvider, readonly ChatModelOption[]> = {
  claude: [
    { value: "", label: "既定", note: "Claude Code の既定のモデル", efforts: CLAUDE_EFFORTS },
    { value: "opus", label: "Opus", note: "CLI が選ぶ最新", efforts: CLAUDE_EFFORTS },
    { value: "sonnet", label: "Sonnet", note: "CLI が選ぶ最新", efforts: CLAUDE_EFFORTS },
    { value: "fable", label: "Fable", note: "CLI が選ぶ最新", efforts: CLAUDE_EFFORTS },
    { value: "claude-opus-5-6", label: "Opus 5.6", efforts: CLAUDE_EFFORTS },
    { value: "claude-opus-5-6[1m]", label: "Opus 5.6(1M)", note: LONG_CONTEXT, efforts: CLAUDE_EFFORTS },
    { value: "claude-sonnet-5-6", label: "Sonnet 5.6", efforts: CLAUDE_EFFORTS },
    { value: "claude-sonnet-5-6[1m]", label: "Sonnet 5.6(1M)", note: LONG_CONTEXT, efforts: CLAUDE_EFFORTS },
    { value: "claude-fable-5-2", label: "Fable 5.2", efforts: CLAUDE_EFFORTS },
    { value: "claude-haiku-5-5", label: "Haiku 5.5", note: "速くて軽い", efforts: CLAUDE_EFFORTS },
    { value: "claude-opus-5-5", label: "Opus 5.5", efforts: CLAUDE_EFFORTS },
    { value: "claude-opus-5-5[1m]", label: "Opus 5.5(1M)", note: LONG_CONTEXT, efforts: CLAUDE_EFFORTS },
    { value: "claude-sonnet-5-5", label: "Sonnet 5.5", efforts: CLAUDE_EFFORTS },
    { value: "claude-sonnet-5-5[1m]", label: "Sonnet 5.5(1M)", note: LONG_CONTEXT, efforts: CLAUDE_EFFORTS },
    { value: "claude-fable-5-1", label: "Fable 5.1", efforts: CLAUDE_EFFORTS },
    { value: "claude-haiku-4-5", label: "Haiku 4.5", note: "速くて軽い", efforts: CLAUDE_EFFORTS },
  ],
  codex: [
    { value: "", label: "既定", note: "Codex CLI の既定のモデル", efforts: GPT_EFFORTS },
    { value: "gpt-6-astra", label: "GPT-6 Astra", note: "最も高度な作業に", efforts: GPT_EFFORTS },
    { value: "gpt-6-sol", label: "GPT-6 Sol", note: "普段の作業に", efforts: GPT_EFFORTS },
    { value: "gpt-6-luna", label: "GPT-6 Luna", note: "速くて安い", efforts: GPT_EFFORTS_NO_ULTRA },
    { value: "gpt-5.6-sol", label: "GPT-5.6 Sol", note: "前の世代", efforts: GPT_EFFORTS },
    { value: "gpt-5.6-terra", label: "GPT-5.6 Terra", note: "前の世代", efforts: GPT_EFFORTS },
    { value: "gpt-5.6-luna", label: "GPT-5.6 Luna", note: "前の世代・速い", efforts: GPT_EFFORTS_NO_ULTRA },
    { value: "gpt-5.5", label: "GPT-5.5", note: "旧版", efforts: ["low", "medium", "high", "xhigh"] },
  ],
  gemini: [
    { value: "", label: "既定", note: "Gemini CLI の既定のモデル", efforts: PRO_EFFORTS },
    { value: "auto", label: "Auto", note: "指示に合わせて CLI が選ぶ", efforts: PRO_EFFORTS },
    {
      value: "gemini-3.1-pro-preview-customtools",
      label: "Gemini 3.1 Pro",
      note: "最も高度な作業に",
      efforts: PRO_EFFORTS,
    },
    { value: "gemini-3.8-flash", label: "Gemini 3.8 Flash", note: "普段の作業に", efforts: FLASH_EFFORTS },
    { value: "gemini-3-flash-preview", label: "Gemini 3 Flash", note: "前の世代・速い", efforts: FLASH_EFFORTS },
    { value: "gemini-3.5-flash-lite", label: "Gemini 3.5 Flash-Lite", note: "速くて安い", efforts: FLASH_EFFORTS },
    { value: "gemini-2.5-pro", label: "Gemini 2.5 Pro", note: "旧版", efforts: PRO_EFFORTS },
  ],
};

/// CLI に渡せる名前か(アプリ側の valid_model_name と同じ規則:
/// 英数字で始まり、英数字と . _ - [ ] / : だけ、128 文字まで)
export function validModelName(name: string): boolean {
  return /^[A-Za-z0-9][A-Za-z0-9._\-[\]/:]{0,127}$/.test(name);
}

function perProvider<T>(raw: unknown, pick: (p: ChatProvider, list: unknown[]) => T[]): Record<ChatProvider, T[]> {
  const src = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
  const get = (p: ChatProvider) => pick(p, Array.isArray(src[p]) ? (src[p] as unknown[]) : []);
  return { claude: get("claude"), codex: get("codex"), gemini: get("gemini") };
}

/// 保存してあったものを、相手ごとの名前の一覧に戻す(壊れたもの・重なりは捨てる)
export function loadCustomModels(raw: unknown): Record<ChatProvider, string[]> {
  return perProvider(raw, (_, list) => [
    ...new Set(list.filter((v): v is string => typeof v === "string" && validModelName(v))),
  ]);
}

/// 保存してあった「CLI から取得したモデル」を戻す(取得した直後の一覧も同じ検査を通す)
export function loadCliModels(raw: unknown): Record<ChatProvider, CliModel[]> {
  return perProvider(raw, (p, list) => {
    const out = new Map<string, CliModel>();
    for (const m of list as (Partial<CliModel> | null)[]) {
      const id = m?.id;
      if (!m || typeof id !== "string" || !validModelName(id) || out.has(id)) continue;
      const efforts = Array.isArray(m.efforts) ? m.efforts.filter((e) => PROVIDER_EFFORTS[p].includes(e)) : [];
      out.set(id, {
        id,
        label: typeof m.label === "string" && m.label ? m.label : id,
        description: typeof m.description === "string" ? m.description : "",
        ...(efforts.length > 0 ? { efforts } : {}),
      });
    }
    return [...out.values()];
  });
}

/// 選ぶ所に並べる 3 つの組。同じモデルは 1 度だけ出す(プリセット > 自分で足したもの > CLI から取得したもの)
export interface ChatModelGroups {
  presets: readonly ChatModelOption[];
  cli: CliModel[];
  custom: string[];
}

export function groupModels(provider: ChatProvider, cli: CliModel[], custom: string[]): ChatModelGroups {
  const presets = CHAT_MODELS[provider];
  const isPreset = (id: string) => presets.some((m) => m.value === id);
  const own = custom.filter((id) => !isPreset(id));
  return { presets, cli: cli.filter((m) => !isPreset(m.id) && !own.includes(m.id)), custom: own };
}

export function isListed(g: ChatModelGroups, model: string): boolean {
  return g.presets.some((m) => m.value === model) || g.custom.includes(model) || g.cli.some((m) => m.id === model);
}

/// モデルが受け付ける考える深さ。分からないモデル(自分で足したもの・一覧に無いもの)は、その相手の全部の段階
export function modelEfforts(provider: ChatProvider, g: ChatModelGroups, model: string): readonly string[] {
  return (
    g.presets.find((m) => m.value === model)?.efforts ??
    g.cli.find((m) => m.id === model)?.efforts ??
    PROVIDER_EFFORTS[provider]
  );
}
