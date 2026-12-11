/**
 * 版本号解析与比较（R211）。
 *
 * 单一来源：GitHub Releases API、updater 的 `latest.json`、`.sig` 的 trusted comment
 * 三处版本写法不保证一致（`v0.6.4` / `0.6.4` / 前后带空格 / `0.6.5-beta.1` / `0.6.5+local`），
 * 任何地方需要比较版本都必须走本模块，不得在别处再写一套解析。
 *
 * 比较规则（与 R210 的 `isNewerVersion()` 行为完全一致，只是可比较大小）：
 * - 只看数字段：`0.6.5`、`1.10.0`；
 * - 忽略 `-` 之后的预发布标识与 `+` 之后的构建元数据；
 * - 缺失段按 0 处理：`1.2` 等于 `1.2.0`；
 * - 任一版本无法解析（空串 / 非数字段 / 负数 / 非整数）一律返回 `null`，
 *   绝不把无法解析的版本当作 0，也不误判为更高或更低；
 * - 纯函数、确定性，不依赖时间、网络或外部库。
 */

/** 版本号归一化：去掉 `v` 前缀、首尾空白并统一小写 */
export function normalizeVersionLabel(value: string | null | undefined): string {
  return (value ?? "").trim().toLowerCase().replace(/^v/, "");
}

/**
 * 把版本号拆成数字段；非法（空 / 非数字 / 负数 / 非整数 / 指数写法）一律返回 null。
 * 只取 `-` 之前的正式段与 `+` 之前的构建段，预发布后缀不参与比较。
 */
function parseVersionSegments(value: string | null | undefined): number[] | null {
  const base = normalizeVersionLabel(value).split("+")[0].split("-")[0].trim();
  if (!base) return null;
  const parts = base.split(".");
  // 只接受纯十进制数字段：`1e2` / `-1` / `0x10` / 空段都不是合法版本
  if (parts.some((part) => !/^\d+$/.test(part))) return null;
  const segments = parts.map((part) => Number(part));
  if (segments.some((n) => !Number.isSafeInteger(n))) return null;
  return segments;
}

/**
 * 比较两个版本号。
 *
 * - `-1`：`a` 小于 `b`
 * - `0`：`a` 等于 `b`（含 `1.2` 与 `1.2.0` 这种缺段写法）
 * - `1`：`a` 大于 `b`
 * - `null`：任意一方无法有效解析
 */
export function compareVersions(
  a: string | null | undefined,
  b: string | null | undefined,
): -1 | 0 | 1 | null {
  const left = parseVersionSegments(a);
  const right = parseVersionSegments(b);
  if (!left || !right) return null;
  const len = Math.max(left.length, right.length);
  for (let i = 0; i < len; i += 1) {
    const x = left[i] ?? 0;
    const y = right[i] ?? 0;
    if (x !== y) return x > y ? 1 : -1;
  }
  return 0;
}

/**
 * `candidate` 是否**严格高于** `current`（R210 起被通知面板用于「清单版本是否真的更新」）。
 *
 * 兼容包装：内部只调用 `compareVersions()`，无法比较或相等一律 `false`
 * （宁可不展示更新入口，也不误报有更新）。
 */
export function isNewerVersion(
  candidate: string | null | undefined,
  current: string | null | undefined,
): boolean {
  return compareVersions(candidate, current) === 1;
}
