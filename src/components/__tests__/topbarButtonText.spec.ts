/**
 * 隐藏顶部按钮文字：设置项契约 + 两个按钮的渲染行为（文字隐藏、无障碍名称保留）。
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { mount } from "@vue/test-utils";
import { nextTick, ref } from "vue";
import type { ModEntry } from "../../types";

vi.mock("vue-i18n", () => ({
  useI18n: () => ({ t: (key: string) => key }),
}));

const entries = ref<ModEntry[]>([]);
vi.mock("../../favorites/useFavorites", () => ({
  useFavorites: () => ({ entries, scope: ref("all") }),
}));

import FavoritesNav from "../favorites/FavoritesNav.vue";

const app = readFileSync(join("src", "App.vue"), "utf8");
const appearance = readFileSync(join("src", "components", "settings", "AppearanceTab.vue"), "utf8");
const modal = readFileSync(join("src", "components", "SettingsModal.vue"), "utf8");
const favoritesNav = readFileSync(join("src", "components", "favorites", "FavoritesNav.vue"), "utf8");

describe("隐藏顶部按钮文字：设置与持久化契约", () => {
  it("App.vue 持有真值、走 localStorage，并透传给设置弹窗", () => {
    expect(app).toContain('const HIDE_TOPBAR_TEXT_KEY = "aoe2mm.hideTopButtonText";');
    expect(app).toContain("const hideTopButtonText = ref<boolean>(readCachedHideTopbarText());");
    expect(app).toContain("watch(hideTopButtonText, (next) => {");
    expect(app).toContain('v-model:hide-top-button-text="hideTopButtonText"');
  });

  it("默认关闭：未保存过偏好时读回 false", () => {
    expect(app).toMatch(
      /return window\.localStorage\.getItem\(HIDE_TOPBAR_TEXT_KEY\) === "1";/,
    );
  });

  it("设置弹窗与外观页透传该开关", () => {
    expect(modal).toContain('defineModel<boolean>("hideTopButtonText", { default: false })');
    expect(modal).toMatch(/provide\("appearanceSettings"[\s\S]*?hideTopButtonText,/);
    expect(appearance).toContain('hideTopButtonText: { value: boolean };');
    expect(appearance).toContain('v-model="hideTopButtonText"');
    expect(appearance).toContain('t("settingsUi.hideTopBtnTextTitle")');
    expect(appearance).toContain('t("settingsUi.hideTopBtnTextGroupTitle")');
  });

  it("只作用于这两个按钮：不使用全局 CSS 隐藏文字", () => {
    expect(app).toContain('<span v-if="!hideTopButtonText" class="btn-text">');
    expect(app).toContain(":hide-text=\"hideTopButtonText\"");
    expect(favoritesNav).toContain('<span v-if="!props.hideText" class="fav-label">');
    expect(favoritesNav).toContain('<span v-if="!props.hideText" class="fav-count">');
    // 不写 html[data-*] 全局隐藏规则
    expect(app).not.toContain("html[data-hide-top-button-text]");
    expect(favoritesNav).not.toContain("data-hide-top-button-text");
  });

  it("五语都提供分组标题 / 说明 / 开关文案", () => {
    for (const lang of ["zh", "en", "es", "de", "ru"]) {
      const text = readFileSync(join("src", "i18n", "locales", `${lang}.ts`), "utf8");
      expect(text).toMatch(/hideTopBtnTextGroupTitle: "[^"]+"/);
      expect(text).toMatch(/hideTopBtnTextGroupNote: "[^"]+"/);
      expect(text).toMatch(/hideTopBtnTextTitle: "[^"]+"/);
    }
  });
});

describe("收藏按钮：隐藏文字后仍是一个可用的图标按钮", () => {
  beforeEach(() => {
    entries.value = [{ id: "favorite:1" } as ModEntry, { id: "favorite:2" } as ModEntry];
  });

  it("默认显示文字与计数", () => {
    const wrapper = mount(FavoritesNav, { props: { active: false } });
    expect(wrapper.find(".fav-label").text()).toBe("favorites.groupTitle");
    expect(wrapper.find(".fav-count").text()).toBe("2");
    expect(wrapper.find(".fav-nav-root").classes()).not.toContain("is-icon-only");
  });

  it("开启后只留星星图标，提示与无障碍名称不变，点击仍然进入收藏", async () => {
    const wrapper = mount(FavoritesNav, { props: { active: false, hideText: true } });
    await nextTick();

    expect(wrapper.find(".fav-label").exists()).toBe(false);
    expect(wrapper.find(".fav-count").exists()).toBe(false);
    expect(wrapper.find(".fav-star").exists()).toBe(true);
    expect(wrapper.find(".fav-nav-root").classes()).toContain("is-icon-only");
    expect(wrapper.find(".fav-nav-root").attributes("title")).toBe("favorites.navTitle");
    expect(wrapper.find(".fav-nav-root").attributes("aria-label")).toBe("favorites.groupTitle");

    await wrapper.find(".fav-nav-root").trigger("click");
    expect(wrapper.emitted("open-favorites")).toEqual([["all"]]);
  });

  it("隐藏文字仍保留高亮态", () => {
    const wrapper = mount(FavoritesNav, { props: { active: true, hideText: true } });
    expect(wrapper.find(".fav-nav-root").classes()).toContain("active");
    expect(wrapper.find(".fav-nav-root").classes()).toContain("is-icon-only");
  });
});
