import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  localImages: vi.fn(),
  fetchImages: vi.fn(),
  assetUrl: vi.fn((p: string) => `asset://${p}`),
  isNetworkError: { value: false },
}));

vi.mock("../../online/images", () => ({
  localImages: (...args: unknown[]) => mocks.localImages(...args),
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
    mocks.localImages.mockReset();
    mocks.fetchImages.mockReset();
    mocks.localImages.mockResolvedValue({});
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

  it("本地命中时不发起封面下载，直接返回本地 asset URL", async () => {
    mocks.localImages.mockResolvedValue({ "1": "asset:///cache/1.jpg" });
    const thumbs = useOnlineThumbs();
    await thumbs.syncImages([mod(1, "https://cdn.example/1.jpg")]);

    expect(mocks.localImages).toHaveBeenCalledWith([1]);
    expect(thumbs.thumbOf(mod(1))).toBe("asset:///cache/1.jpg");
    expect(mocks.fetchImages).not.toHaveBeenCalled();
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
    mocks.localImages.mockResolvedValue({ "3": "asset:///cache/3.jpg" });
    const thumbs = useOnlineThumbs();
    await thumbs.syncImages([mod(3), mod(4, "https://cdn.example/4.jpg")]);

    expect(thumbs.thumbOf(mod(3))).toBe("asset:///cache/3.jpg");
    expect(thumbs.thumbOf(mod(4))).toBeNull();
    expect(mocks.fetchImages).not.toHaveBeenCalled();
  });

  it("images-ready 回填本地路径，后续列表刷新不再下载", async () => {
    const thumbs = useOnlineThumbs();
    await thumbs.syncImages([mod(5)]);
    thumbs.applyImages([{ modId: 5, path: "/cache/5.jpg" }]);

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
});
