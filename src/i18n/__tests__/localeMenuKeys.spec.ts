import { describe, it, expect } from "vitest";
import zh from "../locales/zh";
import en from "../locales/en";
import es from "../locales/es";
import de from "../locales/de";
import ru from "../locales/ru";

const locales = { zh, en, es, de, ru };

/** 菜单直接复用 / 依赖的既有 key（五语必须齐全） */
const REQUIRED_PATHS = [
  "menu.enable",
  "menu.disable",
  "menu.hide",
  "menu.unhide",
  "menu.hiddenToast",
  "menu.unhiddenToast",
  "menu.ariaLabel",
  "favorites.favorite",
  "favorites.favorited",
  "favorites.rename",
  "favorites.addedToast",
  "favorites.removedToast",
  "favorites.savedToast",
  "detail.openFolder",
  "detail.browseSite",
  "detail.deleteMod",
  "detail.confirmTitle",
  "detail.confirmTool",
  "detail.confirmOfficial",
  "detail.confirmUnknown",
  "detail.confirmLocalOnly",
  "detail.deleteConfirmLabel",
  "detail.downloadInstall",
  "toolbar.sortFileSize",
  "detail.errReveal",
  "detail.errOpenWebsite",
  "detail.errDelete",
  "translate.busy",
  "translate.queued",
  "translate.trigger",
  "translate.showTranslated",
  "translate.showOriginal",
  "translate.notReady",
  "translate.okToast",
  "translate.fromCacheToast",
  "translate.truncated",
  "translate.failNetwork",
  "translate.failBusy",
  "translate.failQuota",
  "translate.failGeneric",
  "online.sortFileSize",
  "settings.onlineSizeSort",
  "settings.onlineSizeSortNote",
  "settings.onlineSizeSortOn",
  "settings.onlineSizeSortOff",
  "online.installLocal",
  "online.reinstallLocal",
  "online.installing",
  "online.downloading",
  "online.offlineBlocked",
  "online.openedBrowser",
  "online.openedInApp",
  "online.openFailed",
  "downloader.enqueued",
  "downloader.alreadyQueued",
  "downloader.addedToast",
  "card.notRegisteredHint",
];

/** 带动态参数的 key：三语占位符必须一致（避免参数静默丢失） */
const PARAM_KEYS = [
  "translate.trigger",
  "translate.showTranslated",
  "translate.truncated",
  "translate.failGeneric",
  "favorites.addedToast",
  "favorites.removedToast",
  "downloader.addedToast",
  "online.openedBrowser",
  "online.openedInApp",
  "online.openFailed",
];

function get(obj: Record<string, unknown>, path: string): unknown {
  return path.split(".").reduce<unknown>((cur, key) => {
    if (cur && typeof cur === "object") return (cur as Record<string, unknown>)[key];
    return undefined;
  }, obj);
}

function paramsOf(text: unknown): string[] {
  if (typeof text !== "string") return [];
  const matches = text.match(/\{(\w+)\}/g) ?? [];
  return matches.map((m) => m.slice(1, -1)).sort();
}

/** R179–R190 官网入口（内置 WebView / 默认浏览器）与图集文案 */
const SITE_GALLERY_PATHS = [
  "settings.websiteOpenMode",
  "settings.websiteOpenModeNote",
  "settings.websiteOpenModeWebview",
  "settings.websiteOpenModeBrowser",
  "detail.browseSiteTitle",
  "online.openedInApp",
  "card.multiImageBadgeHint",
  "index.galleryCount",
  "index.galleryPrev",
  "index.galleryNext",
  "backendErrors.code.webpage.windowFailed",
];

/** R191：索引详情补齐、问题列表与状态栏进度 */
const INDEX_DETAIL_PATHS = [
  "index.localExtraMods",
  "index.listNote",
  "index.invalidNote",
  "index.skippedWarn",
  "index.problemsTitle",
  "index.problemsEmpty",
  "index.problemsSummary",
  "index.problemsCount",
  "index.retry",
  "index.retryAll",
  "index.detailStatusPermanentSkip",
  "index.detailStatusTransient",
  "index.detailStatusLegacy",
  "index.detailStatSuccess",
  "index.detailStatPermanent",
  "index.detailStatTransient",
  "index.detailStatLegacy",
  "index.detailStatPending",
  "index.detailReasonHttp404",
  "index.detailReasonResponseEmpty",
  "index.detailReasonResponseInvalid",
  "index.detailReasonResponseTooLarge",
  "index.detailReasonHttp401",
  "index.detailReasonHttp429",
  "index.detailReasonHttp5xx",
  "index.detailReasonNetwork",
  "index.detailReasonParse",
  "index.detailReasonLegacy",
  "index.detailReasonUnknown",
  "statusbar.detailRunning",
  "statusbar.detailWaiting",
  "statusbar.detailFailed",
];

/** R190：应用内更新（NSIS 安装版）面板、AboutTab 预览入口与后端错误码 */
const APP_UPDATE_PATHS = [
  "update.panelTitle",
  "update.changelog",
  "update.currentVersion",
  "update.later",
  "update.updateNow",
  "update.openRelease",
  "update.langZh",
  "update.langEn",
  "update.fallbackOther",
  "update.emptyNotes",
  "update.notesUnavailable",
  "update.notesUnavailableDetail",
  "update.inspectNotice",
  "update.inspectLoadError",
  "update.inspectLoadErrorDetail",
  "update.autoStart",
  "update.autoRetry",
  "update.autoCancel",
  "update.autoHint",
  "update.autoManual",
  "update.autoChecking",
  "update.autoDownloading",
  "update.autoVerifying",
  "update.autoInstalling",
  "update.autoCancelled",
  "update.autoCompleted",
  "update.autoFailed",
  "update.autoProgress",
  "update.autoProgressUnknown",
  "update.autoCancelRequested",
  "settings.previewUpdate",
  "settings.previewClose",
  "settings.clipboardFailed",
  "backendErrors.code.lib.installStatusFailed",
  "backendErrors.code.update.endpointsMissing",
  "backendErrors.code.update.manifestUnavailable",
  "backendErrors.code.update.manifestInvalid",
  "backendErrors.code.update.manifestTargetMissing",
  "backendErrors.code.update.sourceUnavailable",
  "backendErrors.code.update.signatureInvalid",
  "backendErrors.code.update.downloadFailed",
  "backendErrors.code.update.installFailed",
  "backendErrors.code.update.installKindBlocked",
  "backendErrors.code.update.busy",
  "backendErrors.code.update.notAvailable",
  "backendErrors.code.update.unsupportedPlatform",
];

const FEATURE_PATHS = [...SITE_GALLERY_PATHS, ...INDEX_DETAIL_PATHS, ...APP_UPDATE_PATHS];

/** 展开为「叶 key → 文本」，用于跨语言 key 集合比对 */
function leafKeys(tree: unknown, prefix = "", out: string[] = []): string[] {
  if (!tree || typeof tree !== "object") return out;
  for (const [key, value] of Object.entries(tree as Record<string, unknown>)) {
    const path = prefix ? `${prefix}.${key}` : key;
    if (value && typeof value === "object") leafKeys(value, path, out);
    else out.push(path);
  }
  return out;
}

describe("locale menu keys", () => {
  for (const [name, dict] of Object.entries(locales)) {
    it(`${name}: all required paths exist`, () => {
      for (const path of REQUIRED_PATHS) {
        expect(get(dict as Record<string, unknown>, path), path).toBeDefined();
      }
    });

    it(`${name}: parameter placeholders match reference locale`, () => {
      for (const path of PARAM_KEYS) {
        const refParams = paramsOf(get(en as Record<string, unknown>, path));
        const curParams = paramsOf(get(dict as Record<string, unknown>, path));
        expect(curParams, path).toEqual(refParams);
      }
    });
  }
});

describe("locale feature keys", () => {
  for (const [name, dict] of Object.entries(locales)) {
    it(`${name}: 索引补齐 / 应用内更新 / 官网图集文案齐全`, () => {
      for (const path of FEATURE_PATHS) {
        const value = get(dict as Record<string, unknown>, path);
        expect(typeof value, path).toBe("string");
        expect((value as string).trim().length, path).toBeGreaterThan(0);
      }
    });

    it(`${name}: 功能文案占位符与英文基准一致`, () => {
      for (const path of FEATURE_PATHS) {
        const refParams = paramsOf(get(en as Record<string, unknown>, path));
        const curParams = paramsOf(get(dict as Record<string, unknown>, path));
        expect(curParams, path).toEqual(refParams);
      }
    });
  }
});

describe("locale key parity", () => {
  const zhKeys = leafKeys(zh).sort();

  for (const name of ["en", "es", "de", "ru"] as const) {
    it(`${name}: 叶 key 集合与中文完全一致`, () => {
      const keys = leafKeys(locales[name]).sort();
      expect(keys.filter((key) => !zhKeys.includes(key)), `${name} 多出的 key`).toEqual([]);
      expect(zhKeys.filter((key) => !keys.includes(key)), `${name} 缺少的 key`).toEqual([]);
    });
  }
});
