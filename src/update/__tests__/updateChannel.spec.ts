import { describe, expect, it } from "vitest";
import {
  LOCAL_MANIFEST_AUTHORITY_FLAG,
  isLocalManifestAuthorityEnabled,
} from "../updateChannel";

/**
 * 测试构建标记（R209）边界测试
 *
 * 这个模块只有一件事：判断"本次构建是否显式声明了本地清单版本权威"。
 * 因此这里必须钉死两件事：
 * 1. 默认关闭 —— 未设置标记的正式构建永远拿不到 true；
 * 2. 只认显式值 `1` —— 任意其它值都不算开启。
 *
 * 注意：端点地址不参与判定（函数签名里根本没有 endpoint / URL 参数），
 * 所以把 updater endpoint 改成任意非 GitHub 地址都不可能开启该模式。
 */
describe("本地清单版本权威标记（R209）", () => {
  it("未设置构建标记时默认关闭（正式构建行为）", () => {
    // 构建期未注入该变量：默认值必须是 false
    expect(isLocalManifestAuthorityEnabled()).toBe(false);
  });

  it("显式传入 1 才开启", () => {
    expect(isLocalManifestAuthorityEnabled("1")).toBe(true);
    expect(isLocalManifestAuthorityEnabled(" 1 ")).toBe(true);
  });

  it("其它值一律不开启", () => {
    for (const value of ["", "0", "true", "yes", "v1", "10", "local", null]) {
      expect(isLocalManifestAuthorityEnabled(value)).toBe(false);
    }
  });

  it("标记名固定，供构建脚本与文档引用", () => {
    expect(LOCAL_MANIFEST_AUTHORITY_FLAG).toBe("VITE_UPDATE_TEST_LOCAL_MANIFEST");
  });

  it("判定入口不接受 endpoint 地址，无法按非 GitHub 源自动豁免", () => {
    // 参数只有一个可选的标记字符串：即便传入一个本地地址也不构成开启条件
    expect(isLocalManifestAuthorityEnabled("http://127.0.0.1:8787/latest.json")).toBe(false);
    expect(isLocalManifestAuthorityEnabled.length).toBeLessThanOrEqual(1);
  });
});
