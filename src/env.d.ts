/// <reference types="vite/client" />

// 仅 dev 构建由 App.vue 在 onMounted 挂载；release 构建 `import.meta.env.DEV` 为 false，
// 该全局钩子不存在。类型只描述开发期调试入口，不构成生产契约。
interface Window {
  __aoe2mmDev?: {
    startLoginForcedPurgeTest: () => void;
  };
}

declare module "*.vue" {
  import type { DefineComponent } from "vue";
  const component: DefineComponent<{}, {}, any>;
  export default component;
}

// 仅用于 Vitest 源码契约测试读取项目文件；运行环境由 Vitest/Node 提供，不新增运行时依赖。
declare module "node:fs" {
  export function readFileSync(path: string, encoding: BufferEncoding): string;
}
declare module "node:path" {
  export function join(...paths: string[]): string;
}
