/**
 * 更新通道判定（R209）。
 *
 * 背景：正式构建要求 GitHub Release 版本与 updater 清单版本**严格一致**才允许显示应用内更新入口
 * （R207 的双源闸门，防止清单被替换 / Release 已删除时装错包）。本地真实更新测试没有对应
 * GitHub Release，两个数据源天然不一致，闸门会把测试入口一并挡掉。
 *
 * 解决方式：**只给测试构建**加一个显式的构建标记
 * `VITE_UPDATE_TEST_LOCAL_MANIFEST=1`，置位后本次构建把 updater 清单版本当作唯一权威。
 *
 * 三条硬约束（不要"优化"掉）：
 * 1. 标记必须显式设置，默认关闭：正式构建（`publish.ps1` / `npm run tauri build`）不设置该变量，
 *    行为与 R207 完全一致，仍然执行 GitHub ↔ 清单双源一致性检查；
 * 2. **不做 endpoint 域名自动判定**：把 endpoint 改成任意非 GitHub 地址都不构成开启条件，
 *    否则一次配置改动就能绕过版本一致性校验；
 * 3. 标记只影响"哪个版本号算权威"，不触碰签名验证、`requireSignedVersion`、
 *    Portable / unknown 安装类型闸门。
 */

/** 测试构建标记的构建期变量名（由 build-test-app.ps1 注入，正式构建不设置） */
export const LOCAL_MANIFEST_AUTHORITY_FLAG = "VITE_UPDATE_TEST_LOCAL_MANIFEST";

/** 标记开启时使用的唯一合法值 */
const FLAG_ON = "1";

/**
 * 构建期静态内联的标记值。
 *
 * 这里刻意写成 `import.meta.env.XXX` 的静态属性访问：Vite 在构建时把整个表达式替换成字面量，
 * 生产包里最终是 `false`（未设置）或 `true`（设置了 `=1`），不依赖运行时读环境变量。
 */
const BUILD_FLAG: unknown = import.meta.env.VITE_UPDATE_TEST_LOCAL_MANIFEST;

/**
 * 测试构建的启动指纹。
 *
 * 作用只有一个：让"这个二进制到底是哪条通道"可被外部核对
 * （构建后 `Select-String` 打包产物即可确认标记真的进了包，而不是只写在脚本里）。
 * 正式构建里 BUILD_FLAG 为 undefined，这个分支会被 Vite 直接消掉，不会留下字符串。
 */
const TEST_CHANNEL_BANNER = "[update-channel] local manifest authority enabled (test build)";

/** 读取构建标记（模块内唯一取值点） */
function readBuildFlag(): unknown {
  return BUILD_FLAG;
}

if (readBuildFlag() === FLAG_ON) {
  // 只在测试构建出现；方便排查"为什么这条包能连本地清单"
  console.info(TEST_CHANNEL_BANNER);
}

/**
 * 是否启用「本地清单版本权威」模式。
 *
 * @param override 仅供单测显式注入，生产代码不要传（默认取构建标记）。
 *   传 null / undefined 表示"按构建标记走"，与不传等价。
 */
export function isLocalManifestAuthorityEnabled(override?: string | null): boolean {
  const raw = override === undefined ? readBuildFlag() : override;
  return typeof raw === "string" && raw.trim() === FLAG_ON;
}
