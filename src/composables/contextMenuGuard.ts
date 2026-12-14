/**
 * 应用级浏览器原生右键菜单守卫。
 *
 * 桌面应用不应在普通区域弹出 WebView2 / 浏览器的原生右键菜单，但有两类区域必须
 * 保留各自原有的右键语义：
 *
 * 1. 卡片交互区：`ModCard` / `OnlineModCard` 把 `contextmenu` 监听挂在
 *    `BaseModCard` 根节点 `<button class="mod-card">` 上（Vue 组件未声明该事件时，
 *    监听器作为透传属性落在根元素），由它 `preventDefault` 并 `emit("context-menu")`，
 *    页面层再用 `ContextMenu.vue` 渲染自定义菜单。守卫对这类区域完全不出手。
 * 2. 文本编辑区：`input` / `textarea` / `select` / `contenteditable` 区域需要浏览器
 *    原生的复制、粘贴、剪切、全选等菜单，守卫必须放行。
 * 3. 普通文本选区：非卡片、非编辑区，但当前文档存在非空文本选区时，也要放行原生菜单，
 *    由 WebView2 原生菜单层（R276）只保留“复制”；没有选区的普通区域仍 `preventDefault`。
 *
 * 其余区域（空白页、导航栏、普通按钮、详情面板等）：`preventDefault`，不产生任何
 * 浏览器默认行为。
 *
 * 优先级：卡片优先。卡片区域直接返回，不做任何判定与拦截，卡片原有的
 * `preventDefault + emit` 链路保持不变；如果将来卡片内部出现可编辑控件，仍是卡片
 * 自己的右键菜单说了算（卡片根节点的监听会先于本守卫执行并已 `preventDefault`）。
 *
 * 判定依据是真实 DOM 而不是猜测：
 * - 卡片根节点是 `.mod-card`（`dragSort.ts` 也以 `.mod-card` 作为可拖拽项选择器）；
 * - 可编辑区按元素本身与 `contenteditable` 属性判断，`contenteditable="false"` 会
 *   阻断向上查找，避免把显式禁止编辑的子元素当成可编辑；
 * - 两者都用 `event.composedPath()` 逐级判断，因此区域内部的图标、图片、文本节点、
 *   slot 控件都不会让判定失效。
 *
 * 不使用全局禁用鼠标右键（不改 `pointer-events`、不拦 `mousedown`），也不
 * `stopPropagation`：事件照常冒泡，卡片链路、编辑行为与左键 / 双击 / 拖动 / 滚轮 /
 * 键盘快捷键全部不变。
 */

/** 卡片根节点选择器：与应用实际的卡片底座保持一致 */
const CARD_ROOT_SELECTOR = ".mod-card";

/** 文本编辑类元素：右键需要保留浏览器原生菜单 */
const EDITABLE_ELEMENT_SELECTOR = "input, textarea, select";

function isCardRoot(node: unknown): boolean {
  return node instanceof Element && node.matches(CARD_ROOT_SELECTOR);
}

/**
 * 单个节点是否可编辑：
 * - `input` / `textarea` / `select` 直接算；
 * - `contenteditable` 取值为 `""`、`"true"`、`"plaintext-only"` 都算可编辑，
 *   `"false"` 不算（并且要阻断继续向上查找）。
 */
function editableState(node: Element): "editable" | "blocked" | "none" {
  if (node.matches(EDITABLE_ELEMENT_SELECTOR)) return "editable";
  const value = node.getAttribute("contenteditable");
  if (value === null) return "none";
  if (value.trim().toLowerCase() === "false") return "blocked";
  return "editable";
}

/** 事件路径（或回退的 target 祖先链）上是否存在可编辑区域 */
export function isInsideEditableArea(event: MouseEvent): boolean {
  const path = typeof event.composedPath === "function" ? event.composedPath() : [];
  if (path.length > 0) {
    for (const node of path) {
      if (!(node instanceof Element)) continue;
      const state = editableState(node);
      if (state === "editable") return true;
      if (state === "blocked") return false;
    }
    return false;
  }
  let node: Element | null = event.target instanceof Element ? event.target : null;
  while (node) {
    const state = editableState(node);
    if (state === "editable") return true;
    if (state === "blocked") return false;
    node = node.parentElement;
  }
  return false;
}

/** 事件是否发生在应用设计的卡片交互区域内（含卡片内部任意子元素） */
export function isInsideCardArea(event: MouseEvent): boolean {
  const path = typeof event.composedPath === "function" ? event.composedPath() : [];
  if (path.length > 0) {
    return path.some(isCardRoot);
  }
  // 老环境 / 极少数没有 composedPath 的场景：按 target 向上回溯
  const target = event.target;
  return target instanceof Element && target.closest(CARD_ROOT_SELECTOR) !== null;
}

/**
 * 当前文档是否存在真实、非空（去掉首尾空白后仍有字符）的文本选区。
 *
 * 普通区域选中文字时，守卫不能 `preventDefault`：否则 WebView2 原生菜单根本不会弹出，
 * 也就没有“复制”可用。空白选区（折叠选区或只选中空格）不算，继续屏蔽默认菜单。
 */
export function hasNonEmptyTextSelection(doc: Document): boolean {
  const selection = doc.defaultView?.getSelection();
  if (!selection || selection.isCollapsed) return false;
  return selection.toString().trim().length > 0;
}

/**
 * 安装右键守卫，返回卸载函数。
 * 传入 `doc` 便于单测在受控 document 上验证。
 */
export function installNativeContextMenuGuard(doc: Document = document): () => void {
  function onContextMenu(event: MouseEvent): void {
    // 卡片区域优先：交给卡片自己的 context-menu 链路（它已 preventDefault 并 emit）
    if (isInsideCardArea(event)) return;
    // 文本编辑区：保留浏览器原生复制 / 粘贴 / 剪切 / 全选菜单
    if (isInsideEditableArea(event)) return;
    // 普通区域但有非空文本选区：放行给 WebView2 层过滤（只保留复制），不在此取消默认行为
    if (hasNonEmptyTextSelection(doc)) return;
    event.preventDefault();
  }

  doc.addEventListener("contextmenu", onContextMenu);
  return () => doc.removeEventListener("contextmenu", onContextMenu);
}
