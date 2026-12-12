import { describe, expect, it, vi } from "vitest";
import { mount } from "@vue/test-utils";

/**
 * 通用二次确认弹窗的基础契约（R238-D 补）：
 * 确认 / 取消按钮、`confirmHidden`、`error`、`extra` 插槽的默认行为。
 *
 * 背景：R238 给 ConfirmDialog 增加了可选 `confirmHidden` 与 `extra` 插槽，
 * R238-D 又给 extra 区加了限高滚动。这里守住「不传就不渲染、
 * 其他弹窗的按钮与事件行为不变」，避免迁移专用内容渗进通用模板。
 */

vi.mock("vue-i18n", async (importOriginal) => {
  const actual = await importOriginal<typeof import("vue-i18n")>();
  return {
    ...actual,
    useI18n: () => ({
      t: (key: string) => key,
      locale: { value: "zh" },
    }),
  };
});

import ConfirmDialog from "../ConfirmDialog.vue";

function mountDialog(props: Record<string, unknown> = {}, slots: Record<string, string> = {}) {
  return mount(ConfirmDialog, {
    props: { title: "title", message: "message", ...props },
    slots,
  });
}

describe("ConfirmDialog：通用行为", () => {
  it("默认渲染确认 + 取消两个按钮，并抛出对应事件", async () => {
    const wrapper = mountDialog();
    const actions = wrapper.findAll(".confirm-actions button");
    expect(actions).toHaveLength(2);

    await actions[0].trigger("click");
    await actions[1].trigger("click");
    expect(wrapper.emitted("cancel")).toHaveLength(1);
    expect(wrapper.emitted("confirm")).toHaveLength(1);

    wrapper.unmount();
  });

  it("danger 显式传 true 时确认按钮是红色危险样式", () => {
    const wrapper = mountDialog({ danger: true });
    const actions = wrapper.findAll(".confirm-actions button");
    expect(actions[1].classes()).toContain("danger");
    wrapper.unmount();
  });

  it("不传 extra 插槽时完全不渲染附加区", () => {
    const wrapper = mountDialog();
    expect(wrapper.find(".confirm-extra").exists()).toBe(false);
    wrapper.unmount();
  });

  it("confirmHidden 为真时只留左按钮（迁移冲突场景靠它禁掉确认）", () => {
    const wrapper = mountDialog({ confirmHidden: true, cancelLabel: "common.close" });
    const actions = wrapper.findAll(".confirm-actions button");
    expect(actions).toHaveLength(1);
    expect(actions[0].text()).toBe("common.close");
    wrapper.unmount();
  });

  it("busy 时两个按钮都禁用，且不再响应 Esc", async () => {
    const wrapper = mountDialog({ busy: true });
    wrapper.findAll(".confirm-actions button").forEach((btn) => {
      expect(btn.attributes("disabled")).toBeDefined();
    });
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    expect(wrapper.emitted("cancel")).toBeUndefined();
    wrapper.unmount();
  });

  it("error 与 extra 都给定时同时渲染，extra 内容原样输出", () => {
    const wrapper = mountDialog(
      { error: "boom", detail: "F:\\target" },
      { extra: "<p class='probe'>列表内容</p>" },
    );
    expect(wrapper.find(".confirm-extra").exists()).toBe(true);
    expect(wrapper.find(".probe").text()).toBe("列表内容");
    expect(wrapper.find(".path-error").text()).toBe("boom");
    // detail 仍然按等宽路径块渲染
    expect(wrapper.find(".confirm-detail").text()).toBe("F:\\target");
    wrapper.unmount();
  });
});
