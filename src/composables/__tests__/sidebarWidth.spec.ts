/**
 * 左侧筛选栏宽度偏好：夹取、可用宽度约束、独立持久化。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

async function loadModules() {
  vi.resetModules();
  const sidebar = await import("../sidebarWidth");
  const detail = await import("../detailPanelWidth");
  return { sidebar, detail };
}

describe("左侧筛选栏宽度偏好", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it("没有保存记录时返回 null，继续沿用 style.css 断点", async () => {
    const { sidebar } = await loadModules();
    expect(sidebar.sidebarWidth.value).toBeNull();
    expect(sidebar.SIDEBAR_WIDTH_KEY).toBe("aoe2mm.sidebarWidth");
  });

  it("夹取在 150–320 之间，脏值回落到最小宽度", async () => {
    const { sidebar } = await loadModules();
    expect(sidebar.clampSidebarWidth(216)).toBe(216);
    expect(sidebar.clampSidebarWidth(90)).toBe(sidebar.SIDEBAR_MIN_WIDTH);
    expect(sidebar.clampSidebarWidth(500)).toBe(sidebar.SIDEBAR_MAX_WIDTH);
    expect(sidebar.clampSidebarWidth("240.4")).toBe(240);
    expect(sidebar.clampSidebarWidth("abc")).toBe(sidebar.SIDEBAR_MIN_WIDTH);
    expect(sidebar.clampSidebarWidth(null)).toBe(sidebar.SIDEBAR_MIN_WIDTH);
  });

  it("按可用宽度收窄：可用不足时优先让位给内容区与详情面板", async () => {
    const { sidebar } = await loadModules();
    expect(sidebar.fitSidebarWidth(300, 900)).toBe(300);
    expect(sidebar.fitSidebarWidth(300, 200)).toBe(200);
    expect(sidebar.fitSidebarWidth(300, 100)).toBe(100);
    expect(sidebar.fitSidebarWidth(80, 900)).toBe(sidebar.SIDEBAR_MIN_WIDTH);
    expect(sidebar.fitSidebarWidth(300, Number.NaN)).toBe(300);
  });

  it("保存后重新载入仍是上次宽度，且只写自己的键", async () => {
    const { sidebar } = await loadModules();
    sidebar.setSidebarWidth(280);
    sidebar.persistSidebarWidth(280);
    expect(window.localStorage.getItem("aoe2mm.sidebarWidth")).toBe("280");
    expect(window.localStorage.getItem("aoe2mm.detailPanelWidth")).toBeNull();

    const reopened = await loadModules();
    expect(reopened.sidebar.sidebarWidth.value).toBe(280);
    expect(reopened.detail.detailPanelWidth.value).toBeNull();
  });

  it("历史无效值不写坏、不崩溃", async () => {
    window.localStorage.setItem("aoe2mm.sidebarWidth", "oops");
    const { sidebar } = await loadModules();
    expect(sidebar.sidebarWidth.value).toBeNull();

    const { sidebar: fresh } = await loadModules();
    fresh.persistSidebarWidth(9999);
    expect(window.localStorage.getItem("aoe2mm.sidebarWidth")).toBe(String(fresh.SIDEBAR_MAX_WIDTH));
  });

  it("左右两个侧栏的状态互相独立", async () => {
    const { sidebar, detail } = await loadModules();
    detail.setDetailPanelWidth(520);
    detail.persistDetailPanelWidth(520);
    sidebar.setSidebarWidth(240);
    sidebar.persistSidebarWidth(240);

    expect(detail.detailPanelWidth.value).toBe(520);
    expect(sidebar.sidebarWidth.value).toBe(240);
    expect(window.localStorage.getItem("aoe2mm.detailPanelWidth")).toBe("520");
    expect(window.localStorage.getItem("aoe2mm.sidebarWidth")).toBe("240");

    sidebar.setSidebarWidth(null);
    expect(sidebar.sidebarWidth.value).toBeNull();
    expect(detail.detailPanelWidth.value).toBe(520);
  });
});
