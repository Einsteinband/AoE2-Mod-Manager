import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { installNativeContextMenuGuard, isInsideCardArea, isInsideEditableArea } from "../contextMenuGuard";

/**
 * 右键守卫的行为契约：
 * - 普通区域右键不产生浏览器默认行为；
 * - 卡片区域（`.mod-card` 根节点及其任意子元素）不被守卫拦截，交给卡片自身链路；
 * - 卸载后不再拦截；非 contextmenu 事件完全不受影响。
 */
function dispatchContextMenu(target: Element): MouseEvent {
  const event = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
  target.dispatchEvent(event);
  return event;
}

describe("installNativeContextMenuGuard", () => {
  let dispose: () => void = () => undefined;
  let root: HTMLElement;

  beforeEach(() => {
    root = document.createElement("div");
    document.body.appendChild(root);
    dispose = installNativeContextMenuGuard(document);
  });

  afterEach(() => {
    dispose();
    root.remove();
  });

  it("blocks the native menu on plain page areas", () => {
    const plain = document.createElement("div");
    const nav = document.createElement("nav");
    const settingsCard = document.createElement("section");
    settingsCard.className = "settings-card";
    root.append(plain, nav, settingsCard);

    for (const el of [plain, nav, settingsCard]) {
      expect(dispatchContextMenu(el).defaultPrevented).toBe(true);
    }
  });

  it("blocks the native menu on ordinary buttons", () => {
    const button = document.createElement("button");
    const link = document.createElement("a");
    root.append(button, link);

    expect(dispatchContextMenu(button).defaultPrevented).toBe(true);
    expect(dispatchContextMenu(link).defaultPrevented).toBe(true);
  });

  it("keeps the native menu on an input, including inside a settings panel", () => {
    const input = document.createElement("input");
    input.type = "text";
    const section = document.createElement("section");
    section.className = "settings-card";
    const wrapped = document.createElement("input");
    wrapped.type = "search";
    section.appendChild(wrapped);
    root.append(input, section);

    expect(dispatchContextMenu(input).defaultPrevented).toBe(false);
    expect(dispatchContextMenu(wrapped).defaultPrevented).toBe(false);
  });

  it("keeps the native menu on a textarea", () => {
    const textarea = document.createElement("textarea");
    root.appendChild(textarea);

    expect(dispatchContextMenu(textarea).defaultPrevented).toBe(false);
  });

  it("keeps the native menu on a password input", () => {
    // 密码框的复制可用状态由 WebView2 原生安全限制决定，守卫只负责放行不拦截；
    // 不可复制时原生菜单项保持禁用，不由守卫强制开放。
    const password = document.createElement("input");
    password.type = "password";
    root.appendChild(password);

    expect(dispatchContextMenu(password).defaultPrevented).toBe(false);
  });

  it("keeps the native option menu on a select", () => {
    const select = document.createElement("select");
    const option = document.createElement("option");
    select.appendChild(option);
    root.appendChild(select);

    expect(dispatchContextMenu(select).defaultPrevented).toBe(false);
    // 点在 select 内部时判定一致
    expect(dispatchContextMenu(option).defaultPrevented).toBe(false);
  });

  it("keeps the native menu on contenteditable and its inner children", () => {
    const editable = document.createElement("div");
    editable.setAttribute("contenteditable", "true");
    const icon = document.createElement("span");
    icon.className = "icon";
    const label = document.createElement("strong");
    label.textContent = "text";
    editable.append(icon, label);
    root.appendChild(editable);

    expect(dispatchContextMenu(editable).defaultPrevented).toBe(false);
    expect(dispatchContextMenu(icon).defaultPrevented).toBe(false);
    expect(dispatchContextMenu(label).defaultPrevented).toBe(false);
  });

  it("treats bare and plaintext-only contenteditable as editable", () => {
    const bare = document.createElement("div");
    bare.setAttribute("contenteditable", "");
    const plain = document.createElement("div");
    plain.setAttribute("contenteditable", "plaintext-only");
    root.append(bare, plain);

    expect(dispatchContextMenu(bare).defaultPrevented).toBe(false);
    expect(dispatchContextMenu(plain).defaultPrevented).toBe(false);
  });

  it("still blocks inside contenteditable=false", () => {
    const editable = document.createElement("div");
    editable.setAttribute("contenteditable", "true");
    const locked = document.createElement("span");
    locked.setAttribute("contenteditable", "false");
    editable.appendChild(locked);
    root.appendChild(editable);

    expect(dispatchContextMenu(locked).defaultPrevented).toBe(true);
  });

  it("keeps the card menu when a card contains an editable control", () => {
    const card = document.createElement("button");
    card.className = "mod-card";
    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    checkbox.className = "card-select";
    card.appendChild(checkbox);
    root.appendChild(card);

    // 卡片真实实现：根节点 preventDefault 并 emit
    let emitted = 0;
    card.addEventListener("contextmenu", (event) => {
      event.preventDefault();
      emitted += 1;
    });

    const event = dispatchContextMenu(checkbox);
    expect(emitted).toBe(1);
    expect(event.defaultPrevented).toBe(true);
  });

  it("leaves the card area to the card's own handler", () => {
    const card = document.createElement("button");
    card.className = "mod-card";
    const img = document.createElement("img");
    const title = document.createElement("span");
    title.className = "card-title";
    title.textContent = "Some mod";
    card.append(img, title);
    root.appendChild(card);

    // 没有卡片自身处理时：守卫不取消默认行为，也不替卡片做决定
    expect(dispatchContextMenu(card).defaultPrevented).toBe(false);
    // 卡片内部不同子元素（图片 / 文本）判定一致
    expect(dispatchContextMenu(img).defaultPrevented).toBe(false);
    expect(dispatchContextMenu(title).defaultPrevented).toBe(false);
  });

  it("does not stop the card's existing context-menu chain", () => {
    const card = document.createElement("button");
    card.className = "mod-card";
    const title = document.createElement("span");
    title.className = "card-title";
    card.appendChild(title);
    root.appendChild(card);

    // 还原卡片真实实现：根节点上 preventDefault 并 emit 自定义菜单
    let emitted = 0;
    card.addEventListener("contextmenu", (event) => {
      event.preventDefault();
      emitted += 1;
    });

    const event = dispatchContextMenu(title);

    expect(emitted).toBe(1);
    expect(event.defaultPrevented).toBe(true);
  });

  it("treats inner controls of a card as part of the card area", () => {
    const card = document.createElement("button");
    card.className = "mod-card";
    const control = document.createElement("button");
    control.className = "card-enable";
    card.appendChild(control);
    root.appendChild(card);

    expect(dispatchContextMenu(control).defaultPrevented).toBe(false);
  });

  it("ignores events outside the card even when the target is nested deeper", () => {
    const panel = document.createElement("div");
    const inner = document.createElement("span");
    panel.appendChild(inner);
    root.appendChild(panel);

    expect(dispatchContextMenu(inner).defaultPrevented).toBe(true);
  });

  it("does not interfere with left click or other events", () => {
    const plain = document.createElement("div");
    root.appendChild(plain);

    const click = new MouseEvent("click", { bubbles: true, cancelable: true });
    plain.dispatchEvent(click);
    expect(click.defaultPrevented).toBe(false);

    const mousedown = new MouseEvent("mousedown", { bubbles: true, cancelable: true, button: 2 });
    plain.dispatchEvent(mousedown);
    expect(mousedown.defaultPrevented).toBe(false);
  });

  it("stops blocking after dispose", () => {
    dispose();
    dispose = () => undefined;

    const plain = document.createElement("div");
    root.appendChild(plain);
    expect(dispatchContextMenu(plain).defaultPrevented).toBe(false);
  });
});

describe("isInsideEditableArea", () => {
  it("detects inputs, textareas and selects", () => {
    const input = document.createElement("input");
    const password = document.createElement("input");
    password.type = "password";
    const textarea = document.createElement("textarea");
    const select = document.createElement("select");
    document.body.append(input, password, textarea, select);

    for (const el of [input, password, textarea, select]) {
      const event = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
      el.dispatchEvent(event);
      expect(isInsideEditableArea(event)).toBe(true);
    }

    input.remove();
    password.remove();
    textarea.remove();
    select.remove();
  });

  it("detects contenteditable descendants and respects the false cut-off", () => {
    const editable = document.createElement("div");
    editable.setAttribute("contenteditable", "true");
    const child = document.createElement("span");
    const locked = document.createElement("em");
    locked.setAttribute("contenteditable", "false");
    child.appendChild(locked);
    editable.appendChild(child);
    document.body.appendChild(editable);

    const fromChild = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    child.dispatchEvent(fromChild);
    expect(isInsideEditableArea(fromChild)).toBe(true);

    const fromLocked = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    locked.dispatchEvent(fromLocked);
    expect(isInsideEditableArea(fromLocked)).toBe(false);

    editable.remove();
  });

  it("rejects plain areas and ordinary buttons", () => {
    const button = document.createElement("button");
    document.body.appendChild(button);

    const event = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    button.dispatchEvent(event);
    expect(isInsideEditableArea(event)).toBe(false);

    button.remove();
  });
});

describe("isInsideCardArea", () => {
  it("detects the card root and its descendants", () => {
    const card = document.createElement("button");
    card.className = "mod-card";
    const title = document.createElement("span");
    card.appendChild(title);
    document.body.appendChild(card);

    const fromTitle = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    title.dispatchEvent(fromTitle);
    expect(isInsideCardArea(fromTitle)).toBe(true);

    const fromCard = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    card.dispatchEvent(fromCard);
    expect(isInsideCardArea(fromCard)).toBe(true);

    card.remove();
  });

  it("rejects plain areas", () => {
    const plain = document.createElement("div");
    document.body.appendChild(plain);

    const event = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    plain.dispatchEvent(event);
    expect(isInsideCardArea(event)).toBe(false);

    plain.remove();
  });

  it("does not treat lookalike class names as cards", () => {
    const lookalike = document.createElement("div");
    lookalike.className = "mod-card-list";
    document.body.appendChild(lookalike);

    const event = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    lookalike.dispatchEvent(event);
    expect(isInsideCardArea(event)).toBe(false);

    lookalike.remove();
  });
});
