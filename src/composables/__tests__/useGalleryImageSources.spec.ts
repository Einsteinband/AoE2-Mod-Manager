import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  localGalleryImages: vi.fn(),
  fetchGalleryImages: vi.fn(),
  assetUrl: vi.fn((p: string) => `asset://${p}`),
  isNetworkError: { value: false },
}));

vi.mock("../../online/images", () => ({
  localGalleryImages: (...args: unknown[]) => mocks.localGalleryImages(...args),
  fetchGalleryImages: (...args: unknown[]) => mocks.fetchGalleryImages(...args),
  assetUrl: (p: string) => mocks.assetUrl(p),
}));
vi.mock("../../online/networkError", () => ({ isNetworkError: mocks.isNetworkError }));

import { useGalleryImageSources } from "../online/useGalleryImageSources";

const MOD = 311654;
const url = (n: number) => `https://cdn.ageofempires.com/aoe-mods/2/${MOD}/shot-${n}.jpg`;

function assetFor(u: string) {
  return `asset:///cache/${MOD}_${u.slice(-8)}.jpg`;
}

describe("useGalleryImageSources 多图：Gallery 缓存优先 + 在线兜底", () => {
  beforeEach(() => {
    mocks.localGalleryImages.mockReset();
    mocks.fetchGalleryImages.mockReset();
    mocks.isNetworkError.value = false;
    // 默认全部未命中
    mocks.localGalleryImages.mockResolvedValue({});
    mocks.fetchGalleryImages.mockResolvedValue(0);
  });

  it("1. 全部缓存命中：5 张都解析为本地 asset，不发起远程下载", async () => {
    const urls = [url(1), url(2), url(3), url(4), url(5)];
    mocks.localGalleryImages.mockResolvedValue(
      Object.fromEntries(urls.map((u) => [u, assetFor(u)])),
    );
    const sources = useGalleryImageSources();

    await sources.sync(MOD, urls);

    const map = sources.sourceMap();
    for (const u of urls) expect(map[u]).toBe(assetFor(u));
    expect(mocks.fetchGalleryImages).not.toHaveBeenCalled();
  });

  it("2. 部分缓存：3 张本地 + 2 张远程，仅未命中的进入后台缓存队列", async () => {
    const cached = [url(1), url(2), url(3)];
    const missing = [url(4), url(5)];
    const urls = [...cached, ...missing];
    mocks.localGalleryImages.mockResolvedValue(
      Object.fromEntries(cached.map((u) => [u, assetFor(u)])),
    );
    const sources = useGalleryImageSources();

    await sources.sync(MOD, urls);

    const map = sources.sourceMap();
    for (const u of cached) expect(map[u]).toBe(assetFor(u));
    for (const u of missing) expect(map[u]).toBe(u);
    expect(mocks.fetchGalleryImages).toHaveBeenCalledTimes(1);
    const queued = mocks.fetchGalleryImages.mock.calls[0][0];
    expect(queued).toEqual(missing.map((u) => ({ modId: MOD, url: u })));
  });

  it("3. 全部未缓存：仍使用远程 URL 正常浏览，并启动后台缓存流程", async () => {
    const urls = [url(1), url(2), url(3)];
    const sources = useGalleryImageSources();

    await sources.sync(MOD, urls);

    const map = sources.sourceMap();
    for (const u of urls) expect(map[u]).toBe(u);
    expect(mocks.fetchGalleryImages).toHaveBeenCalledTimes(1);
    expect(mocks.fetchGalleryImages.mock.calls[0][0]).toEqual(
      urls.map((u) => ({ modId: MOD, url: u })),
    );
  });

  it("4. 缓存写入后再次解析：先 remote，落地回填后变 local；已命中不重复排队", async () => {
    const [u1, u2] = [url(1), url(2)];
    const sources = useGalleryImageSources();

    await sources.sync(MOD, [u1, u2]);
    expect(sources.sourceMap()[u1]).toBe(u1);

    sources.applyReady([{ modId: MOD, url: u1, path: `/cache/${MOD}_x.jpg` }]);
    expect(sources.sourceMap()[u1]).toBe(`asset:///cache/${MOD}_x.jpg`);

    mocks.fetchGalleryImages.mockClear();
    await sources.sync(MOD, [u1, u2]);
    expect(mocks.fetchGalleryImages).not.toHaveBeenCalled();
  });

  it("5. 同一 Mod 的多张图片独立缓存，互不覆盖", async () => {
    const urls = [url(1), url(2), url(3)];
    mocks.localGalleryImages.mockResolvedValue(
      Object.fromEntries(urls.map((u) => [u, assetFor(u)])),
    );
    const sources = useGalleryImageSources();

    await sources.sync(MOD, urls);

    const map = sources.sourceMap();
    expect(new Set(Object.keys(map))).toEqual(new Set(urls));
    for (const u of urls) expect(map[u]).toBe(assetFor(u));
  });

  it("6. URL 变化：新 URL 不错误复用旧图片的本地缓存", async () => {
    const oldUrl = url(1);
    const newUrl = url(1).replace("shot-1", "shot-1-v2");
    mocks.localGalleryImages.mockResolvedValue({ [oldUrl]: assetFor(oldUrl) });
    const sources = useGalleryImageSources();

    await sources.sync(MOD, [oldUrl, newUrl]);

    const map = sources.sourceMap();
    expect(map[oldUrl]).toBe(assetFor(oldUrl));
    expect(map[newUrl]).toBe(newUrl);
  });

  it("7. 缓存损坏/无效：本地查询按 miss 返回，回退远程并重新进入缓存流程", async () => {
    const urls = [url(1), url(2)];
    mocks.localGalleryImages.mockResolvedValue({});
    const sources = useGalleryImageSources();

    await sources.sync(MOD, urls);

    expect(sources.sourceMap()[url(1)]).toBe(url(1));
    expect(mocks.fetchGalleryImages).toHaveBeenCalledTimes(1);
  });

  it("8. 已是本地地址（asset/file/data）直接作为本地图，不查缓存、不排队下载", async () => {
    const passthrough = ["asset:///cache/cover.jpg", "file:///mods/thumbnail.png", "data:image/png;base64,AAA"];
    const sources = useGalleryImageSources();

    await sources.sync(MOD, passthrough);

    const map = sources.sourceMap();
    for (const u of passthrough) expect(map[u]).toBe(u);
    expect(mocks.localGalleryImages).not.toHaveBeenCalled();
    expect(mocks.fetchGalleryImages).not.toHaveBeenCalled();
  });

  it("9. 同一 URL 重复渲染只查询一次、只排队一次", async () => {
    const urls = [url(1), url(2)];
    const sources = useGalleryImageSources();

    await sources.sync(MOD, urls);
    await sources.sync(MOD, urls);

    expect(mocks.localGalleryImages).toHaveBeenCalledTimes(1);
    expect(mocks.fetchGalleryImages).toHaveBeenCalledTimes(1);
  });

  it("10. 后台下载失败释放去重标记，允许下次同步重试；已有本地图不受影响", async () => {
    const urls = [url(1), url(2)];
    const sources = useGalleryImageSources();

    await sources.sync(MOD, urls);
    expect(mocks.fetchGalleryImages).toHaveBeenCalledTimes(1);

    sources.markFailed([{ url: url(1) }]);
    await sources.sync(MOD, urls);
    expect(mocks.fetchGalleryImages).toHaveBeenCalledTimes(2);
  });

  it("11. 断网时不排队新下载；已有本地缓存仍正常显示", async () => {
    mocks.isNetworkError.value = true;
    const cached = url(1);
    const missing = url(2);
    mocks.localGalleryImages.mockResolvedValue({ [cached]: assetFor(cached) });
    const sources = useGalleryImageSources();

    await sources.sync(MOD, [cached, missing]);

    expect(sources.sourceMap()[cached]).toBe(assetFor(cached));
    expect(sources.sourceMap()[missing]).toBe(missing);
    expect(mocks.fetchGalleryImages).not.toHaveBeenCalled();
  });
});

describe("useGalleryImageSources 单图：强制用 Cover，不下载 Gallery 图", () => {
  beforeEach(() => {
    mocks.localGalleryImages.mockReset();
    mocks.fetchGalleryImages.mockReset();
    mocks.isNetworkError.value = false;
    mocks.localGalleryImages.mockResolvedValue({});
    mocks.fetchGalleryImages.mockResolvedValue(0);
  });

  it("12. 唯一远程图即 Cover：已提供封面 asset → 用封面 asset，不查 Gallery 槽、不进 Gallery 队列", async () => {
    const cover = url(1);
    const coverAsset = `asset:///cache/${MOD}.jpg`;
    const sources = useGalleryImageSources();

    await sources.sync(MOD, [cover], { asset: coverAsset });

    expect(sources.sourceMap()[cover]).toBe(coverAsset);
    expect(mocks.localGalleryImages).not.toHaveBeenCalled();
    expect(mocks.fetchGalleryImages).not.toHaveBeenCalled();
  });

  it("13. 封面 asset 未提供：保留远程兜底，不查 Gallery 槽、不下载；封面落地后回填 asset", async () => {
    const cover = url(1);
    const sources = useGalleryImageSources();

    await sources.sync(MOD, [cover], { asset: null });

    expect(sources.sourceMap()[cover]).toBe(cover);
    expect(mocks.localGalleryImages).not.toHaveBeenCalled();
    expect(mocks.fetchGalleryImages).not.toHaveBeenCalled();

    const readyAsset = `asset:///cache/${MOD}.jpg`;
    sources.applyCoverReady(MOD, readyAsset);
    expect(sources.sourceMap()[cover]).toBe(readyAsset);
    expect(sources.resolved[cover].local).toBe(true);
    expect(mocks.fetchGalleryImages).not.toHaveBeenCalled();
  });

  it("13b. 别的模组的封面落地不得改写当前单图条目（按 modId 隔离）", async () => {
    const cover = url(1);
    const sources = useGalleryImageSources();
    await sources.sync(MOD, [cover], { asset: null });
    expect(sources.sourceMap()[cover]).toBe(cover);

    // 列表批量预取时，别的模组的封面会随全局事件一起推过来
    sources.applyCoverReady(MOD + 1, `asset:///cache/${MOD + 1}.jpg`);
    expect(sources.sourceMap()[cover]).toBe(cover);

    // 本模组的封面到达才回填
    sources.applyCoverReady(MOD, `asset:///cache/${MOD}.jpg`);
    expect(sources.sourceMap()[cover]).toBe(`asset:///cache/${MOD}.jpg`);
  });

  it("13c. 切换模组后，上个模组迟到的封面回填不污染新模组的单图条目", async () => {
    const coverA = `https://cdn.example/a-cover.jpg`;
    const coverB = `https://cdn.example/b-cover.jpg`;
    const sources = useGalleryImageSources();

    await sources.sync(MOD, [coverA], { asset: null });
    await sources.sync(MOD + 1, [coverB], { asset: null });

    sources.applyCoverReady(MOD, `asset:///cache/${MOD}.jpg`);
    expect(sources.sourceMap()[coverB]).toBe(coverB);
    expect(sources.sourceMap()[coverA]).toBe(coverA);

    sources.applyCoverReady(MOD + 1, `asset:///cache/${MOD + 1}.jpg`);
    expect(sources.sourceMap()[coverB]).toBe(`asset:///cache/${MOD + 1}.jpg`);
  });

  it("14. Cover 与 API 图 URL 完全不同：单图仍用 Cover，不下载 API 那一张", async () => {
    // 最终数组已经由 normalize 分流为 Cover；这里唯一远程条目即封面，与 API 图 A 无关
    const cover = `https://cdn.example/cover-unrelated.jpg`;
    const sources = useGalleryImageSources();

    await sources.sync(MOD, [cover], { asset: null });

    expect(sources.sourceMap()[cover]).toBe(cover);
    expect(mocks.localGalleryImages).not.toHaveBeenCalled();
    expect(mocks.fetchGalleryImages).not.toHaveBeenCalled();
  });

  it("15. 多图：Cover 不进入 Gallery，三张 API 截图各自走 Gallery 缓存/队列，封面 asset 不替代截图", async () => {
    const shot1 = url(1);
    const shot2 = url(2);
    const shot3 = url(3);
    const coverAsset = `asset:///cache/${MOD}.jpg`;
    mocks.localGalleryImages.mockResolvedValue({ [shot1]: assetFor(shot1) });
    const sources = useGalleryImageSources();

    await sources.sync(MOD, [shot1, shot2, shot3], { asset: coverAsset });

    const map = sources.sourceMap();
    expect(map[shot1]).toBe(assetFor(shot1));
    expect(map[shot2]).toBe(shot2);
    expect(map[shot3]).toBe(shot3);
    const queued = mocks.fetchGalleryImages.mock.calls[0][0];
    expect(queued).toEqual([
      { modId: MOD, url: shot2 },
      { modId: MOD, url: shot3 },
    ]);
  });

  it("16. 多图场景 applyCoverReady 无封面绑定条目，不误回填截图", async () => {
    const shot1 = url(1);
    const shot2 = url(2);
    const sources = useGalleryImageSources();

    await sources.sync(MOD, [shot1, shot2], { asset: null });

    expect(sources.sourceMap()[shot1]).toBe(shot1);
    expect(sources.sourceMap()[shot2]).toBe(shot2);
    sources.applyCoverReady(MOD, `asset:///cache/${MOD}.jpg`);
    expect(sources.sourceMap()[shot1]).toBe(shot1);
    expect(sources.sourceMap()[shot2]).toBe(shot2);
  });
});
