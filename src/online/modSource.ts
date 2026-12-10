/**
 * 收藏 / 列表项的真实来源识别 + 封面候选来源（纯函数，零副作用）。
 *
 * 背景：在线页的「我的收藏」是聚合视图，里面既有在线模组，也有本机已安装的副本。
 * 但收藏项过去只有 `modId`，合并 / 筛选 / 排序 / 打开详情之后没人记得它在磁盘上存在，
 * 于是本地副本被当成纯在线模组处理：封面走官网缩略图、刷新走在线下载命令。
 *
 * 规则（不可违反）：
 * 1. 来源由**磁盘事实**（本机安装索引 installed.localIndex）判定，不由当前页面模式判定；
 * 2. 本地来源的封面只允许来自本地文件（模组目录内的封面文件 / 应用图片缓存），
 *    **禁止**回落到官网 URL，也禁止为此排队任何网络请求；
 * 3. 在线来源保持原行为：应用图片缓存优先，缺失才用官网 URL。
 *
 * 封面文件名与 Rust `scan.rs` 的 `THUMB_NAMES` 保持一致，顺序也一致（先官方固定名，后遗留命名）。
 */

/** 与 Rust scan::THUMB_NAMES 对齐（仅模组根目录文件） */
export const LOCAL_COVER_FILE_NAMES = [
  "thumbnail.jpg",
  "thumbnail.jpeg",
  "thumbnail.png",
  "thumbnail.webp",
  "_preview-icon.jpg",
  "_preview-icon.jpeg",
  "_preview-icon.png",
  "_preview-icon.webp",
] as const;

export type ModOrigin = "local" | "online";

/** 是不是可以发网络请求的封面地址（asset: / asset.localhost / data: 都不算） */
export function isRemoteThumbnail(url: string | null | undefined): boolean {
  const text = (url ?? "").trim().toLowerCase();
  return text.startsWith("http://") || text.startsWith("https://");
}

/**
 * 收藏项来源：只要磁盘上有这个模组的安装目录，它就是「本地来源」。
 * 只凭 modId 大小 / 是否命中在线缓存都不能判断，必须传本机安装索引的结果。
 */
export function favoriteOrigin(hasLocalEntry: boolean): ModOrigin {
  return hasLocalEntry ? "local" : "online";
}

function joinPath(root: string, kind: string, folder: string, file: string): string {
  const sep = root.includes("\\") ? "\\" : "/";
  const base = root.endsWith(sep) ? root.slice(0, -1) : root;
  return `${base}${sep}${kind}${sep}${folder}${sep}${file}`;
}

/** 模组目录下所有可能的封面文件绝对路径（按优先级） */
export function localCoverPaths(
  root: string | null | undefined,
  kind: string | null | undefined,
  folderName: string | null | undefined,
): string[] {
  const base = (root ?? "").trim();
  const kindName = (kind ?? "").trim();
  const folder = (folderName ?? "").trim();
  if (!base || !kindName || !folder) return [];
  return LOCAL_COVER_FILE_NAMES.map((name) => joinPath(base, kindName, folder, name));
}

export interface CoverPlanInput {
  origin: ModOrigin;
  /** 模组目录内候选封面（绝对路径，按优先级） */
  localPaths: string[];
  /** 应用图片缓存命中（已是 asset URL） */
  cachedUrl: string | null;
  /** 官网缩略图 URL（主候选） */
  remoteUrl: string | null;
  /**
   * 官网封面备用候选 URL（首选 404 后依次回退，按优先级保序）。
   * 与 `remoteUrl` 去重合并；不引入本地目录路径。
   */
  remoteUrls?: string[];
  /** 绝对路径 → asset URL（由调用方注入 convertFileSrc，保持本模块可纯测） */
  toAssetUrl?: (path: string) => string;
}

export interface CoverPlan {
  /** 依次尝试的封面地址；空数组 = 没有可用封面，界面显示占位 */
  urls: string[];
  /** 是否允许在候选全部失败后回落到官网地址 */
  allowRemote: boolean;
}

/**
 * 通用的来源判定（两个页面共用同一口径，禁止各处再写一套）：
 * - 显式 `origin` 优先（在线页收藏聚合层写入）；
 * - 没有标记时，`uninstalled === true`（本地页的「已卸载收藏占位」）视为在线来源，
 *   其余磁盘条目视为本地来源。
 */
export function modEntryOrigin(mod: {
  origin?: "local" | "online";
  uninstalled?: boolean;
}): ModOrigin {
  if (mod.origin === "local" || mod.origin === "online") return mod.origin;
  return mod.uninstalled === true ? "online" : "local";
}

/** 在线收藏项的封面候选：只有「应用图片缓存 → 官方缩略图」，永远不掺本地目录路径 */
export function onlineFavoriteCoverUrls(input: {
  cachedUrl: string | null;
  remoteUrl: string | null;
}): string[] {
  return buildCoverPlan({
    origin: "online",
    localPaths: [],
    cachedUrl: input.cachedUrl,
    remoteUrl: input.remoteUrl,
  }).urls;
}

export function buildCoverPlan(input: CoverPlanInput): CoverPlan {
  const toUrl = input.toAssetUrl ?? ((path: string) => path);
  const localUrls = input.localPaths.map((path) => toUrl(path));
  const cached = (input.cachedUrl ?? "").trim();
  if (input.origin === "local") {
    // 本地来源：图片缓存（也在本机磁盘）优先，其次是模组目录里的封面文件；
    // 永远不排官网 URL —— 本地封面缺失时只能走本地封面恢复，不能擅自从服务器取。
    return {
      urls: [...(cached ? [cached] : []), ...localUrls],
      allowRemote: false,
    };
  }
  const remoteCandidates: string[] = [];
  const pushRemote = (value: unknown): void => {
    const text = (typeof value === "string" ? value : "").trim();
    if (text && !remoteCandidates.includes(text)) remoteCandidates.push(text);
  };
  pushRemote(input.remoteUrl);
  for (const value of input.remoteUrls ?? []) pushRemote(value);
  return {
    urls: [...(cached ? [cached] : []), ...remoteCandidates],
    allowRemote: false,
  };
}

/** 裸 `imageName` 拼 CDN 前缀，口径与 Rust `models.rs` 的 `detail_cover_urls` 对齐 */
const DETAIL_COVER_CDN_BASE = "https://cdn.ageofempires.com/aoe-mods/2";

/** 已是绝对地址（http/https/asset/file/data）原样保留，不做 CDN 拼接 */
const ABSOLUTE_URL_RE = /^(https?:|asset:|file:|data:)/i;

/** 官方占位缩略图（与 Rust `is_placeholder_thumbnail` 同口径）：文件名段含 `thumb_` 即判占位 */
function isPlaceholderCover(url: string): boolean {
  const lower = url.trim().replace(/\/+$/, "").toLowerCase();
  if (!lower) return true;
  const name = lower.split("/").pop() ?? lower;
  return name.includes("thumb_");
}

function normalizeDetailCover(raw: unknown, modId: number): string | null {
  if (typeof raw !== "string") return null;
  const text = raw.trim().replace(/^\/+/, "");
  if (!text || isPlaceholderCover(text)) return null;
  if (ABSOLUTE_URL_RE.test(text)) return text;
  const name = text.split("?")[0].replace(/\/+$/, "");
  return name ? `${DETAIL_COVER_CDN_BASE}/${modId}/${name}` : null;
}

/** 去重保序 */
function dedupePreserved(list: string[]): string[] {
  return [...new Set(list)];
}

/**
 * 从官方 Detail 原始 JSON 提取封面备用候选（字段口径与 Rust 侧一致）：
 * `imageUrls[]` 内 → 顶层 `imageThumbnail` / `imageUrl` / `url` / `imageName`；
 * 不带协议的裸文件名按 CDN 前缀 + modId 拼接。首选 404 后由前端依次回退。
 * 注意：这是「封面候选」口径，会收入顶层列表封面；图集口径见 `normalizeGalleryImages`。
 */
export function detailCoverCandidates(
  raw: Record<string, unknown> | null | undefined,
  modId: number,
): string[] {
  if (!raw) return [];
  const out: string[] = [];
  const push = (value: unknown): void => {
    const url = normalizeDetailCover(value, modId);
    if (url && !out.includes(url)) out.push(url);
  };

  const items = Array.isArray(raw.imageUrls) ? raw.imageUrls : [];
  for (const item of items) {
    if (item && typeof item === "object") {
      const record = item as Record<string, unknown>;
      for (const key of ["imageThumbnail", "imageUrl", "url", "imageName"]) {
        push(record[key]);
      }
    }
  }
  for (const key of [
    "imageThumbnail",
    "thumbnail",
    "thumbnailUrl",
    "image",
    "modIcon",
    "imageUrl",
    "url",
  ]) {
    push(raw[key]);
  }
  push(raw.imageName);
  return out;
}

/**
 * 详情顶层封面（只取顶层直出键，不含 `imageUrls[]` 截图条目）。
 * 详情刷新后回填列表 / 索引 thumbnail 用，避免把截图候选写进列表封面。
 */
export function detailTopCoverUrl(
  raw: Record<string, unknown> | null | undefined,
  modId: number,
): string | null {
  if (!raw) return null;
  for (const key of [
    "imageThumbnail",
    "thumbnail",
    "thumbnailUrl",
    "image",
    "modIcon",
    "imageUrl",
    "url",
  ]) {
    const url = normalizeDetailCover(raw[key], modId);
    if (url) return url;
  }
  return null;
}

/**
 * 单条 `imageUrls[]` 条目只取一张图：优先全尺寸键（`imageUrl/url/imageName`），
 * 缺省再退回 `imageThumbnail`。同一条目的全尺寸图与缩略图变体不重复入列。
 */
function pickItemScreenshot(item: unknown, modId: number): string | null {
  if (!item || typeof item !== "object") return null;
  const record = item as Record<string, unknown>;
  let placeholder: string | null = null;
  for (const key of ["imageUrl", "url", "imageName", "imageThumbnail"]) {
    const { url, placeholder: ph } = classifyCover(record[key], modId);
    if (url) return url;
    if (ph && !placeholder) placeholder = ph;
  }
  return placeholder;
}

/**
 * 分类一条封面候选：`url` 为可正常展示的有效图；`placeholder` 为占位缩略图变体
 * （与全尺寸图并存时应被剔除；仅它自己时仍可作为单图兜底）。
 */
function classifyCover(
  raw: unknown,
  modId: number,
): { url: string | null; placeholder: string | null } {
  if (typeof raw !== "string") return { url: null, placeholder: null };
  const text = raw.trim().replace(/^\/+/, "");
  if (!text) return { url: null, placeholder: null };
  const absolute = ABSOLUTE_URL_RE.test(text);
  const name = text.split("?")[0].replace(/\/+$/, "");
  const normalized = absolute ? text : name ? `${DETAIL_COVER_CDN_BASE}/${modId}/${name}` : null;
  if (!normalized) return { url: null, placeholder: null };
  if (isPlaceholderCover(text)) return { url: null, placeholder: normalized };
  return { url: normalized, placeholder: null };
}

/**
 * 图集截图：**只以 API 原始 `imageUrls[]` 为准**计数与取图（Rust 注入的 `images` 已并入顶层
 * 封面，绝不能与 `imageUrls` 取并集，否则单截图会被误判多图、多图会把封面混入图集）。
 * 旧记录（`imageUrls` 缺失 / 非数组）才退回解析 `images` 字符串条目；顶层列表封面
 * （`thumbnail/thumbnailUrl/modIcon` 等）不计入截图。若全部条目都是占位缩略图变体，
 * 保留首张作为单图兜底，不把图集判成 0 张。
 */
function collectGalleryScreenshots(
  raw: Record<string, unknown>,
  modId: number,
): string[] {
  const valid: string[] = [];
  const placeholders: string[] = [];
  const push = (entry: unknown): void => {
    const { url, placeholder } = classifyCover(entry, modId);
    if (url && !valid.includes(url)) valid.push(url);
    if (placeholder && !placeholders.includes(placeholder)) placeholders.push(placeholder);
  };

  const items = Array.isArray(raw.imageUrls) ? raw.imageUrls : null;
  if (items) {
    for (const item of items) {
      const picked = pickItemScreenshot(item, modId);
      if (picked) {
        const { url, placeholder } = classifyCover(picked, modId);
        if (url && !valid.includes(url)) valid.push(url);
        else if (placeholder && !placeholders.includes(placeholder)) placeholders.push(placeholder);
      }
    }
  } else if (Array.isArray(raw.images)) {
    // 兼容旧记录：报文没有 imageUrls 字段时，才直接解析注入的 images 字符串条目
    for (const entry of raw.images) push(entry);
  }

  if (valid.length > 0) return valid;
  return placeholders.slice(0, 1);
}

/**
 * API 原始 Gallery 有效图片数量（与 `normalizeGalleryImages` 同一口径，只数 `imageUrls[]`
 * 有效条目；顶层 Cover / `thumbnail` 不计入）。`raw` 缺失或非法时返回 0，绝不猜成多图。
 */
export function galleryImageCount(
  raw: Record<string, unknown> | null | undefined,
  modId: number,
): number {
  if (!raw) return 0;
  return collectGalleryScreenshots(raw, modId).length;
}

/** 是否为多图 Mod（有效 API 图集 ≥ 2 张）；无元数据时为 false，不显示错误标志。 */
export function isMultiGallery(
  raw: Record<string, unknown> | null | undefined,
  modId: number,
): boolean {
  return galleryImageCount(raw, modId) >= 2;
}

/** 无截图时的单图封面兜底：顶层封面键 → 调用方传入的现有封面（本地文件 / 官方缩略图） */
function collectCoverFallback(
  raw: Record<string, unknown> | null | undefined,
  modId: number,
  fallbackCover?: string | null,
): string[] {
  const out: string[] = [];
  const push = (value: unknown): void => {
    const url = normalizeDetailCover(value, modId);
    if (url && !out.includes(url)) out.push(url);
  };

  if (fallbackCover) push(fallbackCover);
  if (raw) {
    for (const key of [
      "thumbnail",
      "thumbnailUrl",
      "imageThumbnail",
      "image",
      "modIcon",
      "imageUrl",
      "url",
      "imageName",
    ]) {
      push(raw[key]);
    }
  }
  // 兜底只给单张：候选键与传入封面可能是同一图的两种 URL 形式，不拆成多张幻灯片
  return out.slice(0, 1);
}

/**
 * 统一图集归一化结果（三入口共用的唯一图片数组）：
 * - 有效图片：去空、去重、剔除占位缩略图；
 * - 分流只依据 API 原始 `imageUrls[]` 的有效条目数（不判断 Cover / Gallery URL 是否相同、
 *   不做内容或身份比对，也不合并 Rust 注入的 `images`）：
 * - `>= 2` 张：原样返回 API 图集（保持原始顺序），Cover 不插入、不作第一项、不替代任何一张；
 * - `=== 1` 张：强制使用 Cover（调用方传入的现有封面 / 本地封面 asset），丢弃 API 这一张；
 * - `=== 0` 张：沿用现有无图集封面兜底逻辑。
 *
 * UI 的单图 / 多图判定必须只依据本函数返回数组的 `length`。
 */
export function normalizeGalleryImages(
  raw: Record<string, unknown> | null | undefined,
  modId: number,
  fallbackCover?: string | null,
): string[] {
  if (!raw) return fallbackCover ? dedupePreserved(collectCoverFallback(null, modId, fallbackCover)) : [];
  const screenshots = collectGalleryScreenshots(raw, modId);
  if (screenshots.length >= 2) return screenshots;
  // 0 张或 1 张：单图强制用 Cover；单图时丢弃 API 这一张，不为它生成 Gallery 缓存。
  return collectCoverFallback(raw, modId, fallbackCover);
}

/**
 * 图集全量图片（在线详情面板口径，兼容旧调用）。
 * 等价于不带兜底封面的 `normalizeGalleryImages`；旧记录缺 `images` 时仍从 `imageUrls` 解析。
 */
export function detailGalleryImages(
  raw: Record<string, unknown> | null | undefined,
  modId: number,
): string[] {
  return normalizeGalleryImages(raw, modId, null);
}
