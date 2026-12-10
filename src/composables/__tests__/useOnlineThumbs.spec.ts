import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  localImagesDetailed: vi.fn(),
  fetchImages: vi.fn(),
  assetUrl: vi.fn((p: string) => `asset://${p}`),
  isNetworkError: { value: false },
}));

vi.mock("../../online/images", () => ({
  localImagesDetailed: (...args: unknown[]) => mocks.localImagesDetailed(...args),
  fetchImages: (...args: unknown[]) => mocks.fetchImages(...args),
  assetUrl: (p: string) => mocks.assetUrl(p),
}));
vi.mock("../../online/networkError", () => ({ isNetworkError: mocks.isNetworkError }));

import { useOnlineThumbs } from "../online/useOnlineThumbs";
import type { OnlineMod } from "../../online/types";

function mod(id: number, thumbnail: string | null = "https://cdn.example/x.jpg"): OnlineMod {
  return { modId: id, thumbnail, origin: "online" } as OnlineMod;
}

describe("useOnlineThumbs 本地缓存优先", () => {
  beforeEach(() => {
    mocks.localImagesDetailed.mockReset();
    mocks.fetchImages.mockReset();
    mocks.localImagesDetailed.mockResolvedValue({});
    mocks.fetchImages.mockResolvedValue({ requested: 0, downloaded: 0, failed: [] });
    mocks.isNetworkError.value = false;
  });

  it("本地查询完成前不把官网 URL 交给 img，避免已缓存封面先走网络", () => {
    const thumbs = useOnlineThumbs();
    const item = mod(1);
    // 尚未 sync：没有本地结果，也不能先返回远程 URL
    expect(thumbs.thumbOf(item)).toBeNull();
    expect(thumbs.isChecked(1)).toBe(false);
  });

  it("本地命中且 URL 一致时不发起封面下载，直接返回本地 asset URL", async () => {
    mocks.localImagesDetailed.mockResolvedValue({
      1: { asset: "asset:///cache/1.jpg", url: "https://cdn.example/1.jpg" },
    });
    const thumbs = useOnlineThumbs();
    await thumbs.syncImages([mod(1, "https://cdn.example/1.jpg")]);

    expect(mocks.localImagesDetailed).toHaveBeenCalledWith([1]);
    expect(thumbs.thumbOf(mod(1))).toBe("asset:///cache/1.jpg");
    expect(mocks.fetchImages).not.toHaveBeenCalled();
  });

  it("旧缓存无边车 URL（legacy）：按命中保留，不强制全部重下", async () => {
    mocks.localImagesDetailed.mockResolvedValue({
      2: { asset: "asset:///cache/2.jpg", url: null },
    });
    const thumbs = useOnlineThumbs();
    await thumbs.syncImages([mod(2, "https://cdn.example/2.jpg")]);

    expect(thumbs.thumbOf(mod(2, "https://cdn.example/2.jpg"))).toBe("asset:///cache/2.jpg");
    expect(mocks.fetchImages).not.toHaveBeenCalled();
  });

  it("缓存 URL 与当前封面失配：旧缓存不冒充新封面，按 miss 用新 URL 排队重下", async () => {
    mocks.localImagesDetailed.mockResolvedValue({
      3: { asset: "asset:///cache/3-old.jpg", url: "https://cdn.example/old.jpg" },
    });
    const thumbs = useOnlineThumbs();
    await thumbs.syncImages([mod(3, "https://cdn.example/new.jpg")]);

    // 失配条目已清出本地映射：不显示旧 asset，改走新 URL 下载
    expect(thumbs.thumbOf(mod(3, "https://cdn.example/new.jpg"))).toBe("https://cdn.example/new.jpg");
    expect(mocks.fetchImages).toHaveBeenCalledTimes(1);
    expect(mocks.fetchImages.mock.calls[0][0]).toEqual([
      { modId: 3, url: "https://cdn.example/new.jpg" },
    ]);
  });

  it("sidecar 匹配已登记的详情封面：即使列表 URL 失效也保留本地缓存", async () => {
    mocks.localImagesDetailed.mockResolvedValue({
      8: { asset: "asset:///cache/8-detail.jpg", url: "https://cdn.example/detail.jpg" },
    });
    const thumbs = useOnlineThumbs();
    thumbs.setDetailCover(8, "https://cdn.example/detail.jpg");
    await thumbs.syncImages([mod(8, "https://cdn.example/stale-list.jpg")]);

    expect(thumbs.thumbOf(mod(8, "https://cdn.example/stale-list.jpg"))).toBe("asset:///cache/8-detail.jpg");
    expect(mocks.fetchImages).not.toHaveBeenCalled();
  });

  it("列表与详情封面都已变更：旧 sidecar 两边都对不上时驱逐并重下", async () => {
    mocks.localImagesDetailed.mockResolvedValue({
      9: { asset: "asset:///cache/9-old.jpg", url: "https://cdn.example/old.jpg" },
    });
    const thumbs = useOnlineThumbs();
    thumbs.setDetailCover(9, "https://cdn.example/detail-new.jpg");
    await thumbs.syncImages([mod(9, "https://cdn.example/list-new.jpg")]);

    expect(thumbs.thumbOf(mod(9, "https://cdn.example/list-new.jpg"))).toBe("https://cdn.example/list-new.jpg");
    expect(mocks.fetchImages).toHaveBeenCalledTimes(1);
    expect(mocks.fetchImages.mock.calls[0][0]).toEqual([
      { modId: 9, url: "https://cdn.example/list-new.jpg" },
    ]);
  });

  it("详情封面登记为空：清除可信来源，旧缓存按失配驱逐", async () => {
    mocks.localImagesDetailed.mockResolvedValue({
      10: { asset: "asset:///cache/10.jpg", url: "https://cdn.example/old.jpg" },
    });
    const thumbs = useOnlineThumbs();
    thumbs.setDetailCover(10, null);
    await thumbs.syncImages([mod(10, "https://cdn.example/new.jpg")]);

    expect(thumbs.thumbOf(mod(10, "https://cdn.example/new.jpg"))).toBe("https://cdn.example/new.jpg");
    expect(mocks.fetchImages).toHaveBeenCalledTimes(1);
  });

  it("本地未命中且查询完成后才允许回退远程 URL，并只排队一次", async () => {
    const thumbs = useOnlineThumbs();
    await thumbs.syncImages([mod(2, "https://cdn.example/2.jpg")]);

    expect(thumbs.thumbOf(mod(2, "https://cdn.example/2.jpg"))).toBe("https://cdn.example/2.jpg");
    expect(mocks.fetchImages).toHaveBeenCalledTimes(1);
    expect(mocks.fetchImages.mock.calls[0][0]).toEqual([
      { modId: 2, url: "https://cdn.example/2.jpg" },
    ]);

    // 同一列表再次同步：requested 去重，不重复发起下载
    await thumbs.syncImages([mod(2, "https://cdn.example/2.jpg")]);
    expect(mocks.fetchImages).toHaveBeenCalledTimes(1);
  });

  it("断网时不回退远程 URL、不排队新下载；已有本地封面仍显示", async () => {
    mocks.isNetworkError.value = true;
    mocks.localImagesDetailed.mockResolvedValue({
      3: { asset: "asset:///cache/3.jpg", url: "https://cdn.example/3.jpg" },
    });
    const thumbs = useOnlineThumbs();
    await thumbs.syncImages([mod(3, "https://cdn.example/3.jpg"), mod(4, "https://cdn.example/4.jpg")]);

    expect(thumbs.thumbOf(mod(3))).toBe("asset:///cache/3.jpg");
    expect(thumbs.thumbOf(mod(4))).toBeNull();
    expect(mocks.fetchImages).not.toHaveBeenCalled();
  });

  it("images-ready 回填本地路径，后续列表刷新不再下载", async () => {
    const thumbs = useOnlineThumbs();
    await thumbs.syncImages([mod(5)]);
    thumbs.applyImages([{ modId: 5, path: "/cache/5.jpg", url: "https://cdn.example/5.jpg" }]);

    expect(thumbs.thumbOf(mod(5))).toBe("asset:///cache/5.jpg");
    mocks.fetchImages.mockClear();
    await thumbs.syncImages([mod(5)]);
    expect(mocks.fetchImages).not.toHaveBeenCalled();
  });

  it("下载失败后释放去重标记，允许下一次同步重试", async () => {
    const thumbs = useOnlineThumbs();
    await thumbs.syncImages([mod(6)]);
    thumbs.markFailed([{ modId: 6 }]);
    await thumbs.syncImages([mod(6)]);
    expect(mocks.fetchImages).toHaveBeenCalledTimes(2);
  });

  it("forgetRequested 作废去重标记：封面 URL 刷新后允许按新 URL 重新排队", async () => {
    const thumbs = useOnlineThumbs();
    await thumbs.syncImages([mod(7, "https://cdn.example/old.jpg")]);
    expect(mocks.fetchImages).toHaveBeenCalledTimes(1);
    // 刷新后再次同步：未作废前命中 requested 去重，作废后重新排队
    thumbs.forgetRequested(7);
    await thumbs.syncImages([mod(7, "https://cdn.example/new.jpg")]);
    expect(mocks.fetchImages).toHaveBeenCalledTimes(2);
    expect(mocks.fetchImages.mock.calls[1][0]).toEqual([
      { modId: 7, url: "https://cdn.example/new.jpg" },
    ]);
  });
});
