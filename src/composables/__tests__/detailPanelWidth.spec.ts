/**
 * 详情面板宽度偏好：夹取规则、窗口可用宽度约束、localStorage 持久化。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

async function loadModule() {
  vi.resetModules();
  return await import("../detailPanelWidth");
}

describe("详情面板宽度偏好", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it("没有保存记录时返回 null，交给 style.css 的响应式断点", async () => {
    const mod = await loadModule();
    expect(mod.detailPanelWidth.value).toBeNull();
  });

  it("把任意输入夹进最小 / 最大之间，非数字回落到最小宽度", async () => {
    const mod = await loadModule();
    expect(mod.clampDetailPanelWidth(372)).toBe(372);
    expect(mod.clampDetailPanelWidth(120)).toBe(mod.DETAIL_PANEL_MIN_WIDTH);
    expect(mod.clampDetailPanelWidth(2000)).toBe(mod.DETAIL_PANEL_MAX_WIDTH);
    expect(mod.clampDetailPanelWidth("410.6")).toBe(411);
    expect(mod.clampDetailPanelWidth("abc")).toBe(mod.DETAIL_PANEL_MIN_WIDTH);
    expect(mod.clampDetailPanelWidth(null)).toBe(mod.DETAIL_PANEL_MIN_WIDTH);
  });

  it("按窗口可用宽度收窄，绝不溢出；可用宽度不足时优先让位给列表", async () => {
    const mod = await loadModule();
    expect(mod.fitDetailPanelWidth(372, 900)).toBe(372);
    expect(mod.fitDetailPanelWidth(600, 300)).toBe(300);
    expect(mod.fitDetailPanelWidth(600, 200)).toBe(200);
    expect(mod.fitDetailPanelWidth(120, 900)).toBe(mod.DETAIL_PANEL_MIN_WIDTH);
    // 非有限可用宽度（尚未量到布局）时不裁剪
    expect(mod.fitDetailPanelWidth(372, Number.NaN)).toBe(372);
  });

  it("保存后重新载入仍是用户上次的宽度", async () => {
    const mod = await loadModule();
    mod.setDetailPanelWidth(420);
    mod.persistDetailPanelWidth(420);
    expect(window.localStorage.getItem(mod.DETAIL_PANEL_WIDTH_KEY)).toBe("420");

    const reopened = await loadModule();
    expect(reopened.detailPanelWidth.value).toBe(420);
  });

  it("保存时同样夹取边界，历史脏值不会写进存储", async () => {
    const mod = await loadModule();
    mod.persistDetailPanelWidth(9999);
    expect(window.localStorage.getItem(mod.DETAIL_PANEL_WIDTH_KEY)).toBe(String(mod.DETAIL_PANEL_MAX_WIDTH));
    mod.persistDetailPanelWidth(10);
    expect(window.localStorage.getItem(mod.DETAIL_PANEL_WIDTH_KEY)).toBe(String(mod.DETAIL_PANEL_MIN_WIDTH));
  });

  it("读取历史坏值时不崩溃：回落到默认断点行为", async () => {
    window.localStorage.setItem("aoe2mm.detailPanelWidth", "not-a-number");
    const mod = await loadModule();
    expect(mod.detailPanelWidth.value).toBeNull();
  });

  it("写入 null 会清回「跟随断点」状态", async () => {
    const mod = await loadModule();
    mod.setDetailPanelWidth(400);
    expect(mod.detailPanelWidth.value).toBe(400);
    mod.setDetailPanelWidth(null);
    expect(mod.detailPanelWidth.value).toBeNull();
  });
});
