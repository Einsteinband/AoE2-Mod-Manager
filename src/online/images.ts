/**
 * 本地封面图缓存的前端入口（Rust 侧 images.rs）。
 *
 * 流程：
 * 1. `localImages(ids)` 批量问本地有没有 `<modId>.jpg`；
 * 2. 命中的用 `convertFileSrc` 转成 `http://asset.localhost/...` 直接给 <img>（零网络）；
 * 3. 缺的后台 `fetchImages()`（Rust 后台线程下载，不 await），
 *    下完由 Rust 发 `online://images-ready` 事件推回来，界面再补上。
 */
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface LocalImage {
  modId: number;
  /** 绝对路径（已存在 image_cache 下） */
  path: string;
  /** 本地缓存对应的原始封面 URL；旧缓存无边车元数据时为 null（按命中保留，不强制重下） */
  url: string | null;
}

/** 单张封面下载失败回执（与 Rust images::FailedImage 对齐） */
export interface FailedImage {
  modId: number;
  kind: string;
  message: string;
  status: number | null;
}

export interface ImageTask {
  modId: number;
  url: string;
  /** 手动强制刷新：先删旧缓存再下载；普通批量下载不传（默认 false） */
  force?: boolean;
}

/** 批量查询本地已有封面，返回 modId → asset URL（不含源 URL 比对信息） */
export async function localImages(modIds: number[]): Promise<Record<number, string>> {
  const detailed = await localImagesDetailed(modIds);
  const map: Record<number, string> = {};
  for (const [id, hit] of Object.entries(detailed)) map[Number(id)] = hit.asset;
  return map;
}

/**
 * 批量查询本地已有封面，返回 modId → { asset, url }。
 * `url` 为缓存落地时记录的原始封面 URL；旧缓存无边车元数据时为 null。
 * 前端据此判断缓存是否仍对应当前封面（URL 失配按 miss 重下，不把旧缓存冒充新封面）。
 */
export async function localImagesDetailed(
  modIds: number[],
): Promise<Record<number, { asset: string; url: string | null }>> {
  if (!modIds.length) return {};
  const list = await invoke<LocalImage[]>("online_images_local", { modIds });
  const map: Record<number, { asset: string; url: string | null }> = {};
  for (const item of list) {
    map[item.modId] = { asset: convertFileSrc(item.path), url: item.url ?? null };
  }
  return map;
}

/** 后台补齐缺失封面（立即返回排队数量，不阻塞 UI） */
export function fetchImages(tasks: ImageTask[]): Promise<number> {
  if (!tasks.length) return Promise.resolve(0);
  return invoke<number>("online_images_fetch", { tasks });
}

/** 封面同步结果：复用缓存复制到模组目录，或缓存缺失/损坏时重新下载并写两处 */
export interface CoverSyncOutcome {
  status: "copied-from-cache" | "downloaded";
  bytes: number;
  cachePath: string | null;
  installPath: string | null;
}

/**
 * 把有效封面同步到已安装模组目录的 thumbnail.jpg。
 * 缓存有效 → 复制；缓存缺失/损坏 → 走现有官方下载并同时补应用缓存。
 * 仅对已安装（本地索引有 kind/folderName）的在线模组调用。
 */
export async function syncCoverToInstall(
  modId: number,
  kind: string,
  folderName: string,
  url: string | null,
): Promise<CoverSyncOutcome> {
  return invoke<CoverSyncOutcome>("online_cover_sync", { modId, kind, folderName, url });
}

/** 订阅“封面已落地”事件 */
export function onImagesReady(
  handler: (images: LocalImage[]) => void,
): Promise<UnlistenFn> {
  return listen<LocalImage[]>("online://images-ready", (event) => handler(event.payload ?? []));
}

/** 订阅“封面下载失败”事件（与成功事件分开，供重试流程区分下载失败与加载失败） */
export function onImagesFailed(
  handler: (images: FailedImage[]) => void,
): Promise<UnlistenFn> {
  return listen<FailedImage[]>("online://images-failed", (event) => handler(event.payload ?? []));
}

/** 绝对路径 → asset URL（详情页等直接拿路径的地方用） */
export function assetUrl(path: string): string {
  return convertFileSrc(path);
}

// ---------------- Gallery 图集图片缓存（复用同一目录 / LRU / 原子写 / worker） ----------------

/** Gallery 图集图片查询项：url 为 Detail 归一化后的图片地址 */
export interface GalleryImageQuery {
  modId: number;
  url: string;
}

/** Gallery 图集图片本地命中回执 */
export interface GalleryImageHit {
  modId: number;
  url: string;
  path: string;
}

/** Gallery 图集图片后台下载任务；同一 URL 由后端去重 */
export interface GalleryImageTask {
  modId: number;
  url: string;
  /** 手动强制刷新：先删旧缓存再下载；普通批量不传（默认 false） */
  force?: boolean;
}

/** Gallery 图集图片下载失败回执 */
export interface GalleryImageFailed {
  modId: number;
  url: string;
  kind: string;
  message: string;
  status: number | null;
}

/**
 * 批量查询本地是否已有 Gallery 图片。
 * 返回 `url → asset URL` 映射；未命中的 url 不在结果里，由调用方走远程兜底 + 后台补缓存。
 */
export async function localGalleryImages(
  items: GalleryImageQuery[],
): Promise<Record<string, string>> {
  if (!items.length) return {};
  const hits = await invoke<GalleryImageHit[]>("online_gallery_images_local", { items });
  const map: Record<string, string> = {};
  for (const hit of hits) map[hit.url] = convertFileSrc(hit.path);
  return map;
}

/** 后台补齐缺失的 Gallery 图片（立即返回排队数量，不阻塞 UI） */
export function fetchGalleryImages(tasks: GalleryImageTask[]): Promise<number> {
  if (!tasks.length) return Promise.resolve(0);
  return invoke<number>("online_gallery_images_fetch", { tasks });
}

/** 订阅“Gallery 图片已落地”事件 */
export function onGalleryImagesReady(
  handler: (images: GalleryImageHit[]) => void,
): Promise<UnlistenFn> {
  return listen<GalleryImageHit[]>("online://gallery-images-ready", (event) => handler(event.payload ?? []));
}

/** 订阅“Gallery 图片下载失败”事件 */
export function onGalleryImagesFailed(
  handler: (images: GalleryImageFailed[]) => void,
): Promise<UnlistenFn> {
  return listen<GalleryImageFailed[]>("online://gallery-images-failed", (event) => handler(event.payload ?? []));
}
