/**
 * 索引固定元数据 → 详情页的复用口径（第八十四轮）。
 *
 * 锁死三件事：
 * 1. 详情未回包时，「更新时间」直接显示本地索引已存的 `lastUpdate`，不发详情请求；
 * 2. 详情回包后一律以详情为权威值（索引旧值不覆盖新值）；
 * 3. 详情缺 `lastUpdate` 时回退索引值；两边都没有才留空（面板显示「未提供」）。
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { computed, ref } from "vue";
import type { OnlineMod } from "../../online/types";

vi.mock("vue-i18n", async (importOriginal) => {
  const actual = await importOriginal<typeof import("vue-i18n")>();
  return { ...actual, useI18n: () => ({ t: (key: string) => key }) };
});

const detailCache = { value: null as Record<string, unknown> | null, usable: true };
vi.mock("../../online/cache", () => ({
  readDetailCache: vi.fn(async () => ({
    value: detailCache.value,
    expired: false,
    savedAtMs: 0,
  })),
  usableDetailCache: vi.fn(() => detailCache.usable),
}));

vi.mock("../../online/errors", () => ({
  messageOf: vi.fn((e: unknown) => (e as Error)?.message ?? "err"),
  rawMessageOf: vi.fn(() => "aoe2mm:err:common.unknownError"),
}));

vi.mock("../../format", () => ({
  translateBackendMessage: vi.fn((text: string) => text),
}));

vi.mock("../../online/networkError", async () => {
  const { ref } = await vi.importActual<typeof import("vue")>("vue");
  return {
    isNetworkError: ref(false),
    isNetworkFailure: vi.fn(() => false),
    noteRequestFailure: vi.fn(),
  };
});

// `loadDetail` 现在先查本地索引详情（索引命中即零网络）；这里默认未命中，继续走缓存 / 网络
vi.mock("../../online/service", () => ({
  modDetail: vi.fn(),
  indexDetail: vi.fn(async () => null),
}));

vi.mock("../../online/translation", () => ({
  activeTranslation: vi.fn(() => null),
  canTranslateDescription: vi.fn(() => true),
  hasTranslatableText: vi.fn(() => true),
  currentTargetLanguageName: vi.fn(() => "Chinese"),
  ensureTranslation: vi.fn(),
  isQueued: vi.fn(() => false),
  isShowingOriginal: vi.fn(() => false),
  isTranslating: vi.fn(() => false),
  toggleOriginal: vi.fn(),
  translationErrorKind: vi.fn(() => "generic"),
  translationOf: vi.fn(() => null),
  translatedTitleOf: vi.fn(() => null),
}));

vi.mock("../../sessionState", async () => {
  const { ref } = await vi.importActual<typeof import("vue")>("vue");
  return { sessionPhase: ref("online") };
});

vi.mock("../../userData", () => ({ customNameOf: vi.fn(() => null) }));

import { indexDetail, modDetail } from "../../online/service";
import { useOnlineDetail } from "../online/useOnlineDetail";

const indexDetailMock = vi.mocked(indexDetail);
const modDetailMock = vi.mocked(modDetail);

function makeMod(extra: Partial<OnlineMod> = {}): OnlineMod {
  return {
    modId: 409484,
    title: "Legacy ES Maps",
    creator: "AoE Official",
    thumbnail: null,
    installs: 10,
    installsTruncated: false,
    rating: null,
    modStatus: "Published",
    userInstalled: false,
    userDownloaded: false,
    updateAvailable: false,
    gameTitleId: 2,
    tagIds: [],
    tagNames: [],
    fileSize: null,
    raw: {},
    ...extra,
  };
}

function setup(mod: OnlineMod | null = makeMod()) {
  const selected = ref<OnlineMod | null>(mod);
  const selection = {
    selected,
    selectedId: computed(() => selected.value?.modId ?? null),
    select: (next: OnlineMod | null) => {
      selected.value = next;
    },
  };
  const detail = useOnlineDetail({ selection, showToast: vi.fn() });
  return { detail, selected };
}

beforeEach(() => {
  vi.clearAllMocks();
  detailCache.value = null;
  detailCache.usable = true;
  // 默认「索引里还没有这条详情」：老用例继续走缓存 / 网络链路
  indexDetailMock.mockResolvedValue(null);
});

describe("useOnlineDetail: 索引固定元数据复用", () => {
  it("详情未回包时，更新时间直接取索引已存值（零请求）", () => {
    const { detail } = setup(makeMod({ lastUpdate: "2024-06-01T00:00:00" }));
    expect(detail.detail.value).toBeNull();
    expect(detail.updatedText.value).toContain("2024-06-01");
  });

  it("详情回包后以详情为权威，索引旧值不覆盖", async () => {
    detailCache.value = { lastUpdate: "2026-09-10T00:00:00", createDate: "2024-06-01T00:00:00" };
    const { detail } = setup(
      makeMod({ lastUpdate: "2020-01-01T00:00:00", fileSize: 3_519_815 }),
    );
    await detail.loadDetail(makeMod({ lastUpdate: "2020-01-01T00:00:00" }));

    expect(detail.updatedText.value).toContain("2026-09-10");
    // 发布时间只来自详情（列表/索引都不提供）
    expect(detail.createdText.value).toContain("2024-06-01");
    // 体积：详情缺 modFileSize 时回退索引/列表已带的 fileSize
    expect(detail.sizeText.value).toMatch(/MB/i);
  });

  it("详情缺 lastUpdate 时回退索引值，不显示「未提供」", async () => {
    detailCache.value = { description: "no dates" };
    const { detail } = setup(makeMod({ lastUpdate: "2025-02-03T00:00:00" }));
    await detail.loadDetail(makeMod({ lastUpdate: "2025-02-03T00:00:00" }));
    expect(detail.updatedText.value).toContain("2025-02-03");
  });

  it("两边都没有更新时间时保持 null（由面板显示未提供）", async () => {
    detailCache.value = { description: "no dates" };
    const { detail } = setup(makeMod({ lastUpdate: null }));
    await detail.loadDetail(makeMod({ lastUpdate: null }));
    expect(detail.updatedText.value).toBeNull();
  });

  it("重新打开同一详情，更新时间口径保持一致", async () => {
    detailCache.value = { lastUpdate: "2026-09-10T00:00:00" };
    const mod = makeMod({ lastUpdate: "2020-01-01T00:00:00" });
    const { detail } = setup(mod);

    await detail.loadDetail(mod);
    const first = detail.updatedText.value;
    // 切走再回来：数据层按新选中项重新渲染，仍以详情缓存为准
    detail.resetForSwitch();
    await detail.loadDetail(mod);
    expect(detail.updatedText.value).toBe(first);
  });
});

describe("useOnlineDetail: 详情优先读本地索引", () => {
  it("索引中已有 detail 时直接返回，不调用 modDetail 网络接口", async () => {
    indexDetailMock.mockResolvedValueOnce({
      modId: 409484,
      description: "from local index",
      lastUpdate: "2026-01-02T03:04:05",
    });
    const mod = makeMod({ lastUpdate: "2020-01-01T00:00:00" });
    const { detail } = setup(mod);

    await detail.loadDetail(mod);

    expect(indexDetailMock).toHaveBeenCalledWith(mod.modId);
    // 索引命中即渲染：不读详情缓存、不发网络
    expect(modDetailMock).not.toHaveBeenCalled();
    expect(detail.detail.value?.description).toBe("from local index");
    expect(detail.updatedText.value ?? "").toContain("2026-01-02");
  });
});
