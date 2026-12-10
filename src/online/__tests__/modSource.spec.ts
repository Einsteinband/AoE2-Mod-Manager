import { describe, expect, it } from "vitest";
import {
  LOCAL_COVER_FILE_NAMES,
  buildCoverPlan,
  detailCoverCandidates,
  detailGalleryImages,
  detailTopCoverUrl,
  favoriteOrigin,
  galleryImageCount,
  isMultiGallery,
  isRemoteThumbnail,
  localCoverPaths,
  normalizeGalleryImages,
} from "../modSource";

/**
 * 收藏聚合视图的来源识别与封面候选（纯函数）。
 *
 * 这些断言直接对应本次故障：同一个 Workshop ID 既可能是本机已安装副本、
 * 也可能是纯在线条目，来源只能由磁盘事实决定；一旦判为本地来源，
 * 封面候选里不允许出现任何官网 URL（否则就又回去请求服务器了）。
 */
describe("favoriteOrigin", () => {
  it("本机有安装目录 → local", () => {
    expect(favoriteOrigin(true)).toBe("local");
  });

  it("本机没有安装目录 → online", () => {
    expect(favoriteOrigin(false)).toBe("online");
  });
});

describe("localCoverPaths", () => {
  it("候选文件名与 Rust THUMB_NAMES 一致（含遗留 _preview-icon 命名）", () => {
    expect([...LOCAL_COVER_FILE_NAMES]).toEqual([
      "thumbnail.jpg",
      "thumbnail.jpeg",
      "thumbnail.png",
      "thumbnail.webp",
      "_preview-icon.jpg",
      "_preview-icon.jpeg",
      "_preview-icon.png",
      "_preview-icon.webp",
    ]);
  });

  it("Windows 根目录按反斜杠拼接，顺序与候选文件名一致", () => {
    const paths = localCoverPaths("F:\\Games\\AoE2DE", "local", "abewwwe");
    expect(paths).toHaveLength(8);
    expect(paths[0]).toBe("F:\\Games\\AoE2DE\\local\\abewwwe\\thumbnail.jpg");
    expect(paths[4]).toBe("F:\\Games\\AoE2DE\\local\\abewwwe\\_preview-icon.jpg");
  });

  it("根目录结尾带分隔符不会拼出双分隔符", () => {
    const paths = localCoverPaths("F:\\Games\\AoE2DE\\", "subscribed", "x");
    expect(paths[0]).toBe("F:\\Games\\AoE2DE\\subscribed\\x\\thumbnail.jpg");
  });

  it("根目录 / kind / 目录名任一缺失 → 没有候选（不猜路径）", () => {
    expect(localCoverPaths("", "local", "x")).toEqual([]);
    expect(localCoverPaths("F:\\R", "", "x")).toEqual([]);
    expect(localCoverPaths("F:\\R", "local", "  ")).toEqual([]);
    expect(localCoverPaths(null, null, null)).toEqual([]);
  });
});

describe("isRemoteThumbnail", () => {
  it("只把 http(s) 认作网络地址", () => {
    expect(isRemoteThumbnail("https://cdn.example/x.jpg")).toBe(true);
    expect(isRemoteThumbnail("http://cdn.example/x.jpg")).toBe(true);
    expect(isRemoteThumbnail("asset://localhost/F%3A/x.jpg")).toBe(false);
    expect(isRemoteThumbnail("data:image/png;base64,AAA")).toBe(false);
    expect(isRemoteThumbnail(null)).toBe(false);
  });
});

describe("buildCoverPlan", () => {
  const toAsset = (path: string) => `asset://local/${path}`;

  it("本地来源：缓存 + 本地文件，绝不带官网 URL（即使服务端有缩略图）", () => {
    const plan = buildCoverPlan({
      origin: "local",
      localPaths: ["F:\\R\\local\\abewwwe\\thumbnail.jpg", "F:\\R\\local\\abewwwe\\_preview-icon.jpg"],
      cachedUrl: "asset://local/F%3A/cache/45782.jpg",
      remoteUrl: "https://api.ageofempires.com/thumb/45782.jpg",
      toAssetUrl: toAsset,
    });
    expect(plan.urls).toEqual([
      "asset://local/F%3A/cache/45782.jpg",
      "asset://local/F:\\R\\local\\abewwwe\\thumbnail.jpg",
      "asset://local/F:\\R\\local\\abewwwe\\_preview-icon.jpg",
    ]);
    expect(plan.urls.some((url) => isRemoteThumbnail(url))).toBe(false);
    expect(plan.allowRemote).toBe(false);
  });

  it("本地来源、缓存也没命中：只剩本地文件候选", () => {
    const plan = buildCoverPlan({
      origin: "local",
      localPaths: ["F:\\R\\local\\abewwwe\\thumbnail.png"],
      cachedUrl: null,
      remoteUrl: null,
    });
    expect(plan.urls).toEqual(["F:\\R\\local\\abewwwe\\thumbnail.png"]);
    expect(plan.allowRemote).toBe(false);
  });

  it("在线来源：缓存优先，缺失才用官网缩略图，不掺本地目录路径", () => {
    const plan = buildCoverPlan({
      origin: "online",
      localPaths: ["F:\\R\\local\\abewwwe\\thumbnail.jpg"],
      cachedUrl: null,
      remoteUrl: "https://api.ageofempires.com/thumb/45782.jpg",
    });
    expect(plan.urls).toEqual(["https://api.ageofempires.com/thumb/45782.jpg"]);
    expect(plan.allowRemote).toBe(false);
  });

  it("在线来源：备用候选按优先级接在主候选之后，去重保序，不掺本地路径", () => {
    const plan = buildCoverPlan({
      origin: "online",
      localPaths: [],
      cachedUrl: null,
      remoteUrl: "https://cdn.example/primary.png",
      remoteUrls: ["https://cdn.example/primary.png", "https://cdn.example/fallback.png"],
    });
    expect(plan.urls).toEqual([
      "https://cdn.example/primary.png",
      "https://cdn.example/fallback.png",
    ]);
  });

  it("同一个 Workshop ID：来源不同 → 封面候选完全不同（不靠 ID 猜来源）", () => {
    const remoteUrl = "https://api.ageofempires.com/thumb/45782.jpg";
    const localPaths = ["F:\\R\\local\\abewwwe\\thumbnail.jpg"];
    const local = buildCoverPlan({ origin: favoriteOrigin(true), localPaths, cachedUrl: null, remoteUrl });
    const online = buildCoverPlan({ origin: favoriteOrigin(false), localPaths, cachedUrl: null, remoteUrl });
    expect(local.urls).toEqual(localPaths);
    expect(online.urls).toEqual([remoteUrl]);
  });
});

describe("detailCoverCandidates", () => {
  it("按 imageUrls → imageUrl → url 顺序收集并去重", () => {
    const raw = {
      imageUrl: "https://cdn.example/full.jpg",
      url: "https://cdn.example/raw.png",
      imageUrls: [{ url: "https://cdn.example/array-0.webp" }],
    };
    expect(detailCoverCandidates(raw, 123)).toEqual([
      "https://cdn.example/array-0.webp",
      "https://cdn.example/full.jpg",
      "https://cdn.example/raw.png",
    ]);
  });

  it("裸 imageName 按 CDN 前缀 + modId 拼接", () => {
    const raw = {
      imageThumbnail: "https://cdn.example/thumb-404.webp",
      imageName: "cover-hero.png",
    };
    expect(detailCoverCandidates(raw, 572364)).toEqual([
      "https://cdn.example/thumb-404.webp",
      "https://cdn.ageofempires.com/aoe-mods/2/572364/cover-hero.png",
    ]);
  });

  it("占位缩略图与空值被丢弃；null 原始数据返回空数组", () => {
    const raw = {
      thumbnail: "https://cdn.ageofempires.com/aoe/mods/thumb_",
      imageName: "   ",
    };
    expect(detailCoverCandidates(raw, 7)).toEqual([]);
    expect(detailCoverCandidates(null, 7)).toEqual([]);
    expect(detailCoverCandidates(undefined, 7)).toEqual([]);
  });
});

describe("detailTopCoverUrl", () => {
  it("只取顶层封面，不把 imageUrls 截图条目当封面", () => {
    const raw = {
      thumbnail: "https://cdn.example/top-cover.png",
      imageUrls: [
        { imageName: "https://cdn.example/screenshot-1.jpg" },
        { imageName: "https://cdn.example/screenshot-2.jpg" },
      ],
    };
    expect(detailTopCoverUrl(raw, 604669)).toBe("https://cdn.example/top-cover.png");
  });

  it("占位缩略图与空值返回 null；null 原始数据返回 null", () => {
    const raw = { thumbnail: "https://cdn.ageofempires.com/aoe/mods/thumb_" };
    expect(detailTopCoverUrl(raw, 7)).toBeNull();
    expect(detailTopCoverUrl(null, 7)).toBeNull();
    expect(detailTopCoverUrl(undefined, 7)).toBeNull();
  });
});

describe("detailGalleryImages", () => {
  it("旧记录无 images 字段时，从 imageUrls 解析出全部图集", () => {
    const raw = {
      imageUrls: [
        { imageName: "https://cdn.example/a.jpeg" },
        { imageName: "https://cdn.example/b.jpeg" },
        { imageName: "https://cdn.example/c.jpeg" },
      ],
    };
    expect(detailGalleryImages(raw, 583605)).toEqual([
      "https://cdn.example/a.jpeg",
      "https://cdn.example/b.jpeg",
      "https://cdn.example/c.jpeg",
    ]);
  });

  it("Rust 注入的 images 不参与分流计数：仅按 imageUrls 取图，注入封面不混入图集", () => {
    const raw = {
      images: ["https://cdn.example/a.jpeg", "https://cdn.example/cover.jpeg"],
      imageUrls: [{ imageName: "https://cdn.example/b.jpeg" }],
      thumbnail: "https://cdn.example/cover.jpeg",
    };
    // imageUrls 只有 1 张 → 单图分流到 Cover；注入 images 里的 a 不进图集
    expect(detailGalleryImages(raw, 583605)).toEqual(["https://cdn.example/cover.jpeg"]);
  });

  it("文件名段含 thumb_ 的缩略图被过滤；仅剩单张有效图时按单图分流到 Cover（本入口无兜底封面 → 空）", () => {
    const raw = {
      images: ["https://cdn.example/thumb_abc.jpeg", "https://cdn.example/gallery.jpeg"],
      imageUrls: [
        { imageThumbnail: "https://cdn.example/prefix_thumb_suffix.jpeg" },
        { imageName: "https://cdn.example/gallery.jpeg" },
      ],
    };
    expect(detailGalleryImages(raw, 583605)).toEqual([]);
  });

  it("null / undefined 原始数据返回空数组", () => {
    expect(detailGalleryImages(null, 7)).toEqual([]);
    expect(detailGalleryImages(undefined, 7)).toEqual([]);
  });
});

describe("normalizeGalleryImages 按 API 图片数量分流", () => {
  const A = "https://cdn.example/a.jpeg";
  const B = "https://cdn.example/b.jpeg";
  const D = "https://cdn.example/d.jpeg";
  const C = "https://cdn.example/cover.jpeg";
  const THUMB_A = "https://cdn.example/thumb_a.jpeg";

  it("多图（>=2）：原样返回 API imageUrls，保持原始顺序；注入 images 里的 Cover 不混入图集", () => {
    expect(
      normalizeGalleryImages({ imageUrls: [{ imageName: A }, { imageName: B }] }, 1, C),
    ).toEqual([A, B]);
    // 注入 images 多带一张封面 C：分流与取图都不看 images
    expect(
      normalizeGalleryImages(
        { images: [A, B, C], imageUrls: [{ imageName: A }, { imageName: B }] },
        1,
        C,
      ),
    ).toEqual([A, B]);
    // 顺序严格保持 API 报文顺序，不排序、不去重改名
    expect(
      normalizeGalleryImages(
        { imageUrls: [{ imageName: B }, { imageName: A }, { imageName: D }] },
        1,
        C,
      ),
    ).toEqual([B, A, D]);
  });

  it("单图（===1）：强制使用 Cover，唯一 API 截图不进图集（不触发图集下载 / 缓存）", () => {
    expect(normalizeGalleryImages({ imageUrls: [{ imageName: A }] }, 1, C)).toEqual([C]);
    // Rust 同时把封面注入 images：单图分支丢弃唯一 API 截图，只留 Cover
    const single = normalizeGalleryImages(
      { images: [A, C], imageUrls: [{ imageName: A }] },
      1,
      C,
    );
    expect(single).toEqual([C]);
    expect(single).not.toContain(A);
  });

  it("单图且无 Cover 兜底：不保留 API 这一张，落空（沿用现有无图兜底）", () => {
    expect(normalizeGalleryImages({ imageUrls: [{ imageName: A }] }, 1)).toEqual([]);
  });

  it("0 张：沿用现有封面兜底逻辑", () => {
    expect(normalizeGalleryImages(null, 1, C)).toEqual([C]);
    expect(normalizeGalleryImages({ thumbnail: A }, 1, C)).toEqual([C]);
    expect(normalizeGalleryImages({ imageUrls: [] }, 1)).toEqual([]);
    expect(normalizeGalleryImages(null, 1)).toEqual([]);
  });

  it("占位缩略图变体：与全尺寸图并存时折叠；仅自己时按单图归 Cover", () => {
    expect(
      normalizeGalleryImages(
        { imageUrls: [{ imageName: A }, { imageName: B }, { imageName: THUMB_A }] },
        1,
      ),
    ).toEqual([A, B]);
    expect(normalizeGalleryImages({ imageUrls: [{ imageName: THUMB_A }] }, 1, C)).toEqual([C]);
  });

  it("旧记录兼容：报文没有 imageUrls 字段时，才退回解析 images 字符串条目", () => {
    expect(normalizeGalleryImages({ images: [A, B] }, 1, C)).toEqual([A, B]);
    expect(normalizeGalleryImages({ images: [A] }, 1, C)).toEqual([C]);
  });

  it("58935 五张：最终只含 API 五张，不含封面 e8cc 那张", () => {
    const cover =
      "https://cdn.ageofempires.com/aoe-mods/2/58935/e8cc3da3b0b15eaf7d77b7f23c4e30da68eda6786eb572bb2f753730c5cb53ec.jpg";
    const gallery = [
      "https://cdn.ageofempires.com/aoe-mods/2/58935/134efa7d1637d715670f66a38ec17ad512b8412e3c770a19750c8ed3b1eb60de.jpg",
      "https://cdn.ageofempires.com/aoe-mods/2/58935/0bef338f5e44b2bee7545c062173d0047e13fd5b89ac4f04ab0079bacd465ea6.jpg",
      "https://cdn.ageofempires.com/aoe-mods/2/58935/a39e0fdcebae9b6144c3d407dd811f36c4df03cfa9b98a4d4ecb945831e7eff2.png",
      "https://cdn.ageofempires.com/aoe-mods/2/58935/9a0ade984b67250409bab314419fb263b8055681c9bc25641c3d322ca9367249.jpg",
      "https://cdn.ageofempires.com/aoe-mods/2/58935/33adbae83aa1a19cd55016dffefc1b601cc6fb65f8fb7b413b349a0c41208ee0.jpg",
    ];
    const raw = { imageUrls: gallery.map((url) => ({ imageName: url })) };
    expect(normalizeGalleryImages(raw, 58935, cover)).toEqual(gallery);
    expect(normalizeGalleryImages(raw, 58935, cover)).not.toContain(cover);
  });
});

describe("galleryImageCount / isMultiGallery 多图标志口径", () => {
  const A = "https://cdn.example/a.jpeg";
  const B = "https://cdn.example/b.jpeg";
  const C = "https://cdn.example/cover.jpeg";
  const THUMB_A = "https://cdn.example/thumb_a.jpeg";

  it("0 张：null / 空数组 / 仅顶层 Cover 都不计入，判为非多图", () => {
    expect(galleryImageCount(null, 1)).toBe(0);
    expect(galleryImageCount({}, 1)).toBe(0);
    expect(galleryImageCount({ imageUrls: [] }, 1)).toBe(0);
    // 顶层 thumbnail / Cover 不是图集条目，不计入
    expect(galleryImageCount({ thumbnail: C, imageThumbnail: C }, 1)).toBe(0);
    expect(isMultiGallery(null, 1)).toBe(false);
    expect(isMultiGallery({ thumbnail: C }, 1)).toBe(false);
  });

  it("1 张：唯一 API 截图判为非多图；Cover 不重复计入", () => {
    const raw = { imageUrls: [{ imageName: A }], thumbnail: C };
    expect(galleryImageCount(raw, 1)).toBe(1);
    expect(isMultiGallery(raw, 1)).toBe(false);
  });

  it("2 张及以上：判为多图；占位缩略图变体折叠后按有效条目计数", () => {
    const two = { imageUrls: [{ imageName: A }, { imageName: B }] };
    expect(galleryImageCount(two, 1)).toBe(2);
    expect(isMultiGallery(two, 1)).toBe(true);

    const three = { imageUrls: [{ imageName: A }, { imageName: B }, { imageName: THUMB_A }] };
    expect(galleryImageCount(three, 1)).toBe(2);
    expect(isMultiGallery(three, 1)).toBe(true);
  });

  it("注入的 images 封面不与 imageUrls 取并集计数", () => {
    const raw = { images: [A, C], imageUrls: [{ imageName: A }, { imageName: B }] };
    expect(galleryImageCount(raw, 1)).toBe(2);
    expect(isMultiGallery(raw, 1)).toBe(true);
  });

  it("无元数据（raw 缺字段 / 非法类型）：返回 0，绝不猜成多图", () => {
    expect(galleryImageCount({ imageUrls: "not-an-array" }, 1)).toBe(0);
    expect(isMultiGallery({ imageUrls: "not-an-array" }, 1)).toBe(false);
  });
});
